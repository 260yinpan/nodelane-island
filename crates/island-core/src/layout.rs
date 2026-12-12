//! Slot-constrained View layout. All rectangles are local to the Blob's top-left.
use crate::{
    activity::{ActivityViews, ExpandedTier},
    view::*,
};
use std::{collections::HashSet, sync::Arc};

/// Measures text with the target style and line limit. The renderer uses the same metrics,
/// wrapping and tail ellipsis inside the resulting layout box.
pub trait TextMeasurer {
    fn measure(&self, text: &str, style: TextStyle, max_width: f32, lines: u8) -> Size;

    /// Leading edge and advance for each character of one untrimmed line. A shaping
    /// backend can obtain these from the same text layout it uses to paint the run.
    /// The fallback measures prefixes so tracking and kerning contribute to advances.
    fn measure_cells(
        &self,
        text: &str,
        style: TextStyle,
        max_width: f32,
    ) -> Option<Vec<(f32, f32)>> {
        if text.contains(['\r', '\n']) || self.measure(text, style, f32::MAX, 1).width > max_width {
            return None;
        }
        let mut x = 0.;
        Some(
            text.char_indices()
                .map(|(i, ch)| {
                    let end = self
                        .measure(&text[..i + ch.len_utf8()], style, f32::MAX, 1)
                        .width;
                    let cell = (x, end - x);
                    x = end;
                    cell
                })
                .collect(),
        )
    }
}

/// Deterministic measurement seam for headless hosts and tests. One cell is one em.
pub struct Monospace;
impl TextMeasurer for Monospace {
    fn measure(&self, text: &str, style: TextStyle, max_width: f32, lines: u8) -> Size {
        let metrics = style.metrics();
        let columns = ((max_width / metrics.size).floor() as usize).max(1);
        let mut rows = 0;
        let mut widest = 0;
        for line in text.split('\n') {
            let len = line.chars().count();
            widest = widest.max(len.min(columns));
            rows += len.max(1).div_ceil(columns);
        }
        Size::new(
            (widest as f32 * metrics.size).min(max_width),
            rows.min(usize::from(lines.max(1))) as f32 * metrics.line_height,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    CompactLeading,
    CompactTrailing,
    Minimal,
    Overflow,
    Leading,
    Center,
    Trailing,
    Bottom,
}

/// The path in the original snapshot, also used for unkeyed Button callbacks.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ViewPath {
    pub slot: Slot,
    pub children: Arc<[usize]>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Identity {
    Key(Key),
    Image(u64),
    Symbol(Arc<str>, Color),
    /// Relative path inside a migrating keyed container.
    Child(Key, Arc<[usize]>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum NodeId {
    Stable(Identity),
    Path(ViewPath),
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextRun {
    pub text: Text,
    /// Per-character leading edge and advance for a single-line numeric run, in DIP.
    pub cells: Arc<[(f32, f32)]>,
}

#[derive(Clone, Debug)]
pub enum Paint {
    Text(TextRun),
    Image(Arc<DecodedImage>),
    Symbol(Symbol),
    Progress(Progress),
    Ring(Progress),
    Canvas(Canvas),
    Button(Option<Color>),
}

impl PartialEq for Paint {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            // Use the immutable texture-cache identity; diff never scans BGRA pixels.
            (Self::Image(a), Self::Image(b)) => {
                (a.source_hash, a.width, a.height) == (b.source_hash, b.width, b.height)
            }
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Symbol(a), Self::Symbol(b)) => a == b,
            (Self::Progress(a), Self::Progress(b)) | (Self::Ring(a), Self::Ring(b)) => a == b,
            (Self::Canvas(a), Self::Canvas(b)) => a == b,
            (Self::Button(a), Self::Button(b)) => a == b,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Primitive {
    pub id: NodeId,
    pub path: ViewPath,
    pub rect: Rect,
    pub radius: f32,
    pub opacity: f32,
    pub paint: Paint,
    pub parent_button: Option<NodeId>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub size: Size,
    pub radius: f32,
    pub primitives: Vec<Primitive>,
    identities: HashSet<Identity>,
    // Automatic identities in paint order and the visible containers that can claim them.
    media: Vec<usize>,
    containers: Vec<(Key, ViewPath)>,
}
impl Layout {
    pub(crate) fn has_keyed_media(&self) -> bool {
        !self.media.is_empty() && !self.containers.is_empty()
    }

    /// Resolve automatic identities against visible keyed subtrees in the other
    /// Presentation. This reuses measured rectangles and cached text runs.
    pub(crate) fn scoped_to(&self, peer: &Layout) -> Option<Self> {
        let containers: Vec<_> = self
            .containers
            .iter()
            .filter(|(key, _)| peer.identities.contains(&Identity::Key(key.clone())))
            .collect();
        if containers.is_empty() {
            return None;
        }
        let mut layout = self.clone();
        layout
            .identities
            .retain(|id| !matches!(id, Identity::Image(_) | Identity::Symbol(..)));
        for &index in &self.media {
            let p = &mut layout.primitives[index];
            // Containers are in preorder. Among ancestors the last match is the nearest.
            let scope = containers.iter().rev().find_map(|(key, path)| {
                if path.slot != p.path.slot {
                    return None;
                }
                p.path
                    .children
                    .strip_prefix(path.children.as_ref())
                    .map(|relative| Identity::Child(key.clone(), relative.into()))
            });
            let id = scope.unwrap_or_else(|| match &p.paint {
                Paint::Image(i) => Identity::Image(i.source_hash),
                Paint::Symbol(s) => {
                    Identity::Symbol(s.name.clone(), s.color.unwrap_or(Color::TEXT_PRIMARY))
                }
                _ => unreachable!("only automatic Image and Symbol identities are recorded"),
            });
            p.id = if layout.identities.insert(id.clone()) {
                NodeId::Stable(id)
            } else {
                NodeId::Path(p.path.clone())
            };
        }
        Some(layout)
    }

    pub fn has_elements(&self) -> bool {
        !self.primitives.is_empty()
    }
    pub fn buttons(&self) -> impl Iterator<Item = &Primitive> {
        self.primitives
            .iter()
            .filter(|p| matches!(p.paint, Paint::Button(_)))
    }
}

/// §1.2. The result is limited to half the actual View size when emitted.
pub fn concentric_radius(outer: f32, inset: f32) -> f32 {
    (outer - inset).max(6.0)
}

#[derive(Clone, Copy)]
enum Axis {
    Horizontal,
    Vertical,
    Overlay,
}
impl Axis {
    fn main(self, s: Size) -> f32 {
        if matches!(self, Self::Vertical) {
            s.height
        } else {
            s.width
        }
    }
    fn cross(self, s: Size) -> f32 {
        if matches!(self, Self::Vertical) {
            s.width
        } else {
            s.height
        }
    }
    fn size(self, main: f32, cross: f32) -> Size {
        if matches!(self, Self::Vertical) {
            Size::new(cross, main)
        } else {
            Size::new(main, cross)
        }
    }
}

struct Node<'a> {
    view: &'a View,
    id: NodeId,
    path: ViewPath,
    children: Vec<Node<'a>>,
    size: Size,
    flex_x: bool,
    flex_y: bool,
}

/// Main-axis allocation shared by width-constrained text measurement and placement.
struct StackSpace {
    axis: Axis,
    gap: f32,
    room: f32,
    ideal: f32,
    flexible: usize,
}
impl StackSpace {
    fn new(children: &[Node<'_>], axis: Axis, length: f32, spacing: f32) -> Self {
        let gaps = children.len().saturating_sub(1) as f32;
        let gap = spacing.max(0.).min(length / gaps.max(1.));
        Self {
            axis,
            gap,
            room: (length - gap * gaps).max(0.),
            ideal: children.iter().map(|c| axis.main(c.size)).sum(),
            flexible: children.iter().filter(|c| c.flex(axis)).count(),
        }
    }
    fn length(&self, c: &Node<'_>) -> f32 {
        let ideal = self.axis.main(c.size);
        if self.ideal > self.room {
            ideal * (self.room / self.ideal)
        } else if c.flex(self.axis) {
            ideal + (self.room - self.ideal) / self.flexible as f32
        } else {
            ideal
        }
    }
}

impl Node<'_> {
    fn flex(&self, axis: Axis) -> bool {
        if matches!(axis, Axis::Vertical) {
            self.flex_y
        } else {
            self.flex_x
        }
    }
    /// Width is now known after distributing flexible space. Remeasure wrapped text
    /// bottom-up before the parent aligns the final block vertically.
    fn fit_width(&mut self, offered: f32, m: &Measure<'_>) {
        let p = self.view.common.padding;
        let outer = if self.flex_x {
            offered
        } else {
            offered.min(self.size.width)
        };
        let width = (outer - p.left.max(0.) - p.right.max(0.)).max(0.);
        let h = match &self.view.kind {
            ViewKind::Text(t) if m.lines(t) > 1 => {
                m.text
                    .measure(&t.content, t.style, width, m.lines(t))
                    .height
            }
            ViewKind::HStack(s) => {
                let space = StackSpace::new(&self.children, Axis::Horizontal, width, s.spacing);
                for c in &mut self.children {
                    c.fit_width(space.length(c), m);
                }
                self.children
                    .iter()
                    .map(|c| c.size.height)
                    .fold(0., f32::max)
            }
            ViewKind::VStack(s) => {
                for c in &mut self.children {
                    c.fit_width(width, m);
                }
                self.children.iter().map(|c| c.size.height).sum::<f32>()
                    + self.children.len().saturating_sub(1) as f32 * s.spacing.max(0.)
            }
            ViewKind::ZStack(_) => {
                for c in &mut self.children {
                    c.fit_width(width, m);
                }
                self.children
                    .iter()
                    .map(|c| c.size.height)
                    .fold(0., f32::max)
            }
            ViewKind::Button { .. } => {
                let c = &mut self.children[0];
                c.fit_width(width, m);
                c.size
                    .height
                    .max(self.size.height - p.top.max(0.) - p.bottom.max(0.))
            }
            _ => return,
        };
        self.size.height = self
            .view
            .common
            .frame
            .height
            .unwrap_or(h + p.top.max(0.) + p.bottom.max(0.))
            .max(0.);
    }
}

struct Measure<'a> {
    text: &'a dyn TextMeasurer,
    tier: Option<ExpandedTier>,
    seen: HashSet<Identity>,
    omit: Option<&'a HashSet<Identity>>,
}
impl<'a> Measure<'a> {
    fn new(
        text: &'a dyn TextMeasurer,
        tier: Option<ExpandedTier>,
        expanded: Option<&'a Layout>,
    ) -> Self {
        Self {
            text,
            tier,
            seen: HashSet::new(),
            omit: expanded.map(|l| &l.identities),
        }
    }
    fn root<'v>(&mut self, view: Option<&'v View>, slot: Slot, width: f32) -> Option<Node<'v>> {
        self.node(view?, slot, &mut Vec::new(), None, Axis::Horizontal, width)
    }

    fn node<'v>(
        &mut self,
        view: &'v View,
        slot: Slot,
        path: &mut Vec<usize>,
        parent_key: Option<(&Key, usize)>,
        parent_axis: Axis,
        width: f32,
    ) -> Option<Node<'v>> {
        let identity = if let Some(key) = &view.common.key {
            Some(Identity::Key(key.clone()))
        } else {
            match &view.kind {
                ViewKind::Image(i) => Some(Identity::Image(i.source.source_hash)),
                ViewKind::Symbol(s) => Some(Identity::Symbol(
                    s.name.clone(),
                    s.color.unwrap_or(Color::TEXT_PRIMARY),
                )),
                _ => parent_key
                    .map(|(key, depth)| Identity::Child(key.clone(), path[depth..].into())),
            }
        };
        let stable = identity.filter(|id| self.seen.insert(id.clone()));
        if stable
            .as_ref()
            .is_some_and(|id| self.omit.is_some_and(|omit| omit.contains(id)))
        {
            return None;
        }
        let parent_key = match &stable {
            Some(Identity::Key(k)) => Some((k, path.len())),
            _ => parent_key,
        };
        let full_path = ViewPath {
            slot,
            children: path.as_slice().into(),
        };
        let p = view.common.padding;
        let frame = view.common.frame;
        let width =
            (frame.width.unwrap_or(width).min(width) - p.left.max(0.) - p.right.max(0.)).max(0.);
        let mut children = Vec::new();
        let mut flex_x = false;
        let mut flex_y = false;
        let top = self.tier.map(tier_metrics).map(|m| m.row);
        let natural = match &view.kind {
            ViewKind::HStack(s) | ViewKind::VStack(s) | ViewKind::ZStack(s) => {
                let axis = match view.kind {
                    ViewKind::HStack(_) => Axis::Horizontal,
                    ViewKind::VStack(_) => Axis::Vertical,
                    _ => Axis::Overlay,
                };
                for (i, child) in s.children.iter().enumerate() {
                    path.push(i);
                    children.extend(self.node(child, slot, path, parent_key, axis, width));
                    path.pop();
                }
                if children.is_empty()
                    || children
                        .iter()
                        .all(|c| matches!(c.view.kind, ViewKind::Spacer { .. }))
                {
                    return None;
                }
                flex_x = children.iter().any(|n| n.flex_x);
                flex_y = children.iter().any(|n| n.flex_y);
                let main = if matches!(axis, Axis::Overlay) {
                    children.iter().map(|n| n.size.width).fold(0., f32::max)
                } else {
                    children.iter().map(|n| axis.main(n.size)).sum::<f32>()
                        + s.spacing.max(0.) * (children.len() - 1) as f32
                };
                axis.size(
                    main,
                    children
                        .iter()
                        .map(|n| axis.cross(n.size))
                        .fold(0., f32::max),
                )
            }
            ViewKind::Spacer { min } => {
                flex_x = !matches!(parent_axis, Axis::Vertical);
                flex_y = matches!(parent_axis, Axis::Vertical);
                parent_axis.size(min.max(0.), 0.)
            }
            ViewKind::Text(t) => self.text.measure(&t.content, t.style, width, self.lines(t)),
            ViewKind::Symbol(s) => square(s.size.unwrap_or(16.0)),
            ViewKind::Image(i) => i.size.unwrap_or_else(|| {
                square(top.unwrap_or(if slot == Slot::Minimal { 22. } else { 20. }))
            }),
            ViewKind::Ring(_) => square(22.0),
            ViewKind::Progress(_) => {
                flex_x = true;
                Size::new(0., if top.is_some() { 6. } else { 4. })
            }
            ViewKind::Canvas(c) => Size::new(c.width, c.height),
            ViewKind::Button { child, .. } => {
                path.push(0);
                children.extend(self.node(child, slot, path, parent_key, parent_axis, width));
                path.pop();
                let inner = children.first()?.size;
                let min = if top.is_some() {
                    if slot == Slot::Bottom { 38. } else { 36. }
                } else {
                    22.
                };
                Size::new(inner.width.max(min), inner.height.max(min))
            }
        };
        let size = Size::new(
            frame
                .width
                .unwrap_or(natural.width + p.left.max(0.) + p.right.max(0.))
                .max(0.),
            frame
                .height
                .unwrap_or(natural.height + p.top.max(0.) + p.bottom.max(0.))
                .max(0.),
        );
        let id = stable
            .map(NodeId::Stable)
            .unwrap_or_else(|| NodeId::Path(full_path.clone()));
        Some(Node {
            view,
            id,
            path: full_path,
            children,
            size,
            flex_x: flex_x && frame.width.is_none(),
            flex_y: flex_y && frame.height.is_none(),
        })
    }

    fn lines(&self, t: &Text) -> u8 {
        if self.tier.is_none() {
            1
        } else {
            t.lines.max(1)
        }
    }

    fn draw(
        &self,
        n: &Node<'_>,
        rect: Rect,
        parent_opacity: f32,
        button: Option<&NodeId>,
        out: &mut Layout,
    ) {
        let p = n.view.common.padding;
        let rect = inset(rect, p);
        let opacity = parent_opacity * n.view.common.opacity.clamp(0., 1.);
        if rect.width <= 0. || rect.height <= 0. {
            return;
        }
        if let NodeId::Stable(id) = &n.id {
            out.identities.insert(id.clone());
            if let Identity::Key(key) = id
                && matches!(
                    n.view.kind,
                    ViewKind::HStack(_)
                        | ViewKind::VStack(_)
                        | ViewKind::ZStack(_)
                        | ViewKind::Button { .. }
                )
            {
                out.containers.push((key.clone(), n.path.clone()));
            }
        }
        let mut radius = 0.;
        let paint = match &n.view.kind {
            ViewKind::HStack(s) | ViewKind::VStack(s) | ViewKind::ZStack(s) => {
                let axis = match n.view.kind {
                    ViewKind::HStack(_) => Axis::Horizontal,
                    ViewKind::VStack(_) => Axis::Vertical,
                    _ => Axis::Overlay,
                };
                let size = Size::new(rect.width, rect.height);
                let length = axis.main(size);
                let space = StackSpace::new(&n.children, axis, length, s.spacing);
                let mut pos = 0.;
                for c in &n.children {
                    let child_rect = if matches!(axis, Axis::Overlay) {
                        aligned(c, rect, s.align, s.align)
                    } else {
                        let main = space.length(c);
                        let cell = match axis {
                            Axis::Vertical => Rect::new(rect.x, rect.y + pos, rect.width, main),
                            _ => Rect::new(rect.x + pos, rect.y, main, rect.height),
                        };
                        pos += main + space.gap;
                        aligned(c, cell, s.align, s.align)
                    };
                    self.draw(c, child_rect, opacity, button, out);
                }
                return;
            }
            ViewKind::Spacer { .. } => return,
            ViewKind::Text(t) => {
                let text = Text {
                    lines: self.lines(t),
                    ..t.clone()
                };
                let cells =
                    if text.transition == Some(ContentTransition::Numeric) && text.lines == 1 {
                        self.text
                            .measure_cells(&text.content, text.style, rect.width)
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                Paint::Text(TextRun {
                    text,
                    cells: cells.into(),
                })
            }
            ViewKind::Image(i) => {
                radius = i.corner.unwrap_or_else(|| match self.tier {
                    Some(ExpandedTier::S) => 14.,
                    Some(ExpandedTier::M | ExpandedTier::L) => 16.,
                    Some(ExpandedTier::Xl) => 20.,
                    None if n.size == square(22.) => concentric_radius(17., 6.),
                    None => 6.,
                });
                Paint::Image(i.source.clone())
            }
            ViewKind::Symbol(s) => Paint::Symbol(s.clone()),
            ViewKind::Canvas(c) => Paint::Canvas(c.clone()),
            ViewKind::Progress(p) => {
                radius = rect.height * 0.5;
                Paint::Progress(*p)
            }
            ViewKind::Ring(p) => {
                radius = rect.width.min(rect.height) * 0.5;
                Paint::Ring(*p)
            }
            ViewKind::Button { accent, .. } => {
                radius = rect.height * 0.5;
                Paint::Button(*accent)
            }
        };
        if n.view.common.key.is_none() && matches!(paint, Paint::Image(_) | Paint::Symbol(_)) {
            out.media.push(out.primitives.len());
        }
        out.primitives.push(Primitive {
            id: n.id.clone(),
            path: n.path.clone(),
            rect,
            radius: radius.clamp(0., rect.width.min(rect.height) * 0.5),
            opacity,
            paint,
            parent_button: button.cloned(),
        });
        if let ViewKind::Button { .. } = n.view.kind {
            let child = &n.children[0];
            self.draw(
                child,
                aligned(child, rect, Align::Center, Align::Center),
                opacity,
                Some(&n.id),
                out,
            );
        }
    }

    fn slot(&self, node: Option<Node<'_>>, rect: Rect, horizontal: Align, out: &mut Layout) {
        if let Some(mut n) = node {
            if self.tier.is_some() {
                n.fit_width(rect.width, self);
            }
            self.draw(
                &n,
                aligned(&n, rect, horizontal, Align::Center),
                1.,
                None,
                out,
            );
        }
    }
}

fn square(side: f32) -> Size {
    Size::new(side, side)
}
fn inset(rect: Rect, p: Insets) -> Rect {
    let x = p.left.clamp(0., rect.width);
    let y = p.top.clamp(0., rect.height);
    Rect::new(
        rect.x + x,
        rect.y + y,
        (rect.width - x - p.right.max(0.)).max(0.),
        (rect.height - y - p.bottom.max(0.)).max(0.),
    )
}

fn aligned(n: &Node<'_>, r: Rect, horizontal: Align, vertical: Align) -> Rect {
    fn offset(a: Align, extra: f32) -> f32 {
        match a {
            Align::Start => 0.,
            Align::Center => extra * 0.5,
            Align::End => extra,
        }
    }
    let w = if n.flex_x {
        r.width
    } else {
        n.size.width.min(r.width)
    };
    let h = if n.flex_y {
        r.height
    } else {
        n.size.height.min(r.height)
    };
    Rect::new(
        r.x + offset(horizontal, r.width - w),
        r.y + offset(vertical, r.height - h),
        w,
        h,
    )
}

fn edge_padding(n: &Node<'_>, leading: bool) -> f32 {
    match &n.view.kind {
        ViewKind::HStack(_) => (if leading {
            n.children.first()
        } else {
            n.children.last()
        })
        .map_or(12., |c| edge_padding(c, leading)),
        ViewKind::Ring(_) => 6.,
        ViewKind::Image(i)
            if n.size.width == n.size.height
                && i.corner.is_some_and(|r| r >= n.size.width * 0.5) =>
        {
            6.
        }
        ViewKind::Image(i) if n.size == square(22.) && i.corner.is_none() => 6.,
        ViewKind::Image(_) if n.size == square(20.) => 10.,
        _ => 12.,
    }
}

fn blank(size: Size, radius: f32) -> Layout {
    Layout {
        size,
        radius,
        ..Layout::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CompactKind {
    Single,
    Segment { first: bool, last: bool },
}

/// Expanded is supplied only for an anchor of the same Activity. An empty layout here is
/// meaningful: the caller uses it to decide whether the anchor can be absorbed.
pub fn compact(
    views: &ActivityViews,
    max_width: f32,
    kind: CompactKind,
    anchor: Option<&Layout>,
    peek: bool,
    text: &dyn TextMeasurer,
) -> Layout {
    let mut m = Measure::new(text, None, anchor);
    let fallback = peek && views.compact_leading.is_none() && views.compact_trailing.is_none();
    let (leading, trailing) = if fallback {
        (
            m.root(views.expanded.leading.as_ref(), Slot::Leading, 132.),
            m.root(views.expanded.center.as_ref(), Slot::Center, 132.),
        )
    } else {
        (
            m.root(views.compact_leading.as_ref(), Slot::CompactLeading, 132.),
            m.root(views.compact_trailing.as_ref(), Slot::CompactTrailing, 132.),
        )
    };
    let slot_width = |n: Option<&Node<'_>>| {
        n.map_or(0., |n| {
            if n.flex_x {
                132.
            } else {
                n.size.width.min(132.)
            }
        })
    };
    let lw = slot_width(leading.as_ref());
    let rw = slot_width(trailing.as_ref());
    let left = leading
        .as_ref()
        .or(trailing.as_ref())
        .map_or(12., |n| edge_padding(n, true));
    let right = trailing
        .as_ref()
        .or(leading.as_ref())
        .map_or(12., |n| edge_padding(n, false));
    let (left, right, gap, min, max, height) = match kind {
        CompactKind::Single => {
            let min = if anchor.is_some() {
                34.
            } else if leading.is_none() && trailing.is_none() {
                216.
            } else {
                168.
            };
            (left, right, 20., min, max_width.min(320.), 34.)
        }
        CompactKind::Segment { first, last } => (
            if first && left == 6. { 2. } else { 8. },
            if last && right == 6. { 2. } else { 8. },
            6.,
            26.,
            max_width,
            26.,
        ),
    };
    let gap = if leading.is_some() && trailing.is_some() {
        gap
    } else {
        0.
    };
    let width = (left + lw + gap + rw + right).max(min).min(max);
    let room = (width - left - gap - right).max(0.);
    let slot_w = |w: f32, other: f32| w.min((room - other.min(room * 0.5)).max(0.));
    let mut out = blank(Size::new(width, height), height * 0.5);
    let tw = slot_w(rw, lw);
    m.slot(
        leading,
        Rect::new(left, (height - 24.) * 0.5, slot_w(lw, rw), 24.),
        Align::Start,
        &mut out,
    );
    m.slot(
        trailing,
        Rect::new(width - right - tw, (height - 24.) * 0.5, tw, 24.),
        Align::End,
        &mut out,
    );
    if anchor.is_some() && !out.has_elements() {
        out.size.width = if kind == CompactKind::Single {
            34.0f32.min(max)
        } else {
            0.
        };
    }
    out
}

pub fn minimal(views: &ActivityViews, anchor: Option<&Layout>, text: &dyn TextMeasurer) -> Layout {
    let mut m = Measure::new(text, None, anchor);
    let node = m.root(views.minimal.as_ref(), Slot::Minimal, 22.);
    let mut out = blank(square(26.), 13.);
    m.slot(node, Rect::new(2., 2., 22., 22.), Align::Center, &mut out);
    out
}

pub(crate) fn more(text: &dyn TextMeasurer) -> Layout {
    // 画布留出热区内的空白，避免分数 DPI 下圆点边缘被裁剪。
    let dots = View::canvas(
        26.,
        26.,
        [7., 13., 19.].map(|x| CanvasOp::Rect {
            rect: Rect::new(x - 1.5, 11.5, 3., 3.),
            corner: 1.5,
            color: Color::TEXT_SECONDARY,
        }),
    );
    let mut m = Measure::new(text, None, None);
    let node = m.root(Some(&dots), Slot::Overflow, 26.);
    let mut out = blank(square(26.), 13.);
    m.slot(node, Rect::new(0., 0., 26., 26.), Align::Center, &mut out);
    out
}

/// 轨道和定位点随实时前景内收，避免按终态宽度绘制时被收起中的轮廓裁断。
pub(crate) fn selector_track(card: Rect) -> (Rect, f32) {
    let y = card.y + card.height * (74. / 84.);
    let bar = Rect::new(card.x + 36., y - 2., (card.width - 72.).max(0.), 4.);
    // 底部留白被压尽前同步淡出轨道与定位点，不能划过副标题。
    let row = selector_row(card.width);
    let opacity = crate::geometry::smoothstep(row.height, row.bottom(), card.height);
    (bar, opacity)
}

pub(crate) fn selector_row(width: f32) -> Rect {
    let spec = tier_metrics(ExpandedTier::S);
    Rect::new(spec.x, spec.y, (width - 2. * spec.x).max(0.), spec.row)
}

pub(crate) fn selector(
    monitor_width: f32,
    title: &str,
    subtitle: &str,
    progress: Option<f32>,
    text: &dyn TextMeasurer,
) -> Layout {
    let tier = ExpandedTier::S;
    let (w, h, r) = tier.dimensions(monitor_width);
    let mut m = Measure::new(text, Some(tier), None);
    let mut out = blank(Size::new(w, h), r);
    let mut lines = vec![View::text(title, TextStyle::Title)];
    if !subtitle.is_empty() {
        lines.push(View::text(subtitle, TextStyle::Subtitle));
    }
    let labels = View::vstack(2., lines);
    let row = selector_row(w);
    let node = m.root(Some(&labels), Slot::Center, row.width);
    m.slot(node, row, Align::Center, &mut out);
    if let Some(t) = progress {
        // 宿主进度条借用空闲的 trailing 路径，不占用插件的 bottom Slot。
        let (track, _) = selector_track(Rect::new(0., 0., w, h));
        let bar = View::progress(t, Some(Color::TEXT_PRIMARY));
        let node = m.root(Some(&bar), Slot::Trailing, track.width);
        m.slot(node, track, Align::Center, &mut out);
    }
    out
}

struct TierMetrics {
    x: f32,
    y: f32,
    row: f32,
    gap: f32,
}
fn tier_metrics(tier: ExpandedTier) -> TierMetrics {
    let (x, y, row, gap) = match tier {
        ExpandedTier::S => (18., 16., 52., 0.),
        ExpandedTier::M => (20., 18., 56., 12.),
        ExpandedTier::L => (20., 18., 56., 14.),
        ExpandedTier::Xl => (24., 20., 64., 16.),
    };
    TierMetrics { x, y, row, gap }
}

pub fn expanded(
    views: &ActivityViews,
    tier: ExpandedTier,
    monitor_width: f32,
    alert: bool,
    text: &dyn TextMeasurer,
) -> Layout {
    let layout = expanded_layout(views, tier, monitor_width, alert, text);
    if layout.has_keyed_media() {
        let source = compact(views, monitor_width, CompactKind::Single, None, alert, text);
        if let Some(scoped) = layout.scoped_to(&source) {
            return scoped;
        }
    }
    layout
}

pub(crate) fn expanded_layout(
    views: &ActivityViews,
    tier: ExpandedTier,
    monitor_width: f32,
    alert: bool,
    text: &dyn TextMeasurer,
) -> Layout {
    let v = &views.expanded;
    let (w, h, r) = tier.dimensions(monitor_width);
    let spec = tier_metrics(tier);
    let x = spec.x.min(w * 0.5);
    let width = w - 2. * x;
    let mut m = Measure::new(text, Some(tier), None);
    let mut out = blank(Size::new(w, h), r);
    let leading = m.root(v.leading.as_ref(), Slot::Leading, spec.row);
    let gap = 12.0f32.min(width * 0.5);
    let room = width - 2. * gap;
    let lw = spec.row.min(room);
    // Reserve the flexible center's 120 DIP minimum while there is room after the leading Slot.
    let max_trailing = (room - lw - 120.).clamp(0., 88.);
    let fallback = alert
        && v.leading.is_none()
        && v.trailing.is_none()
        && v.center.is_none()
        && v.bottom.is_none();
    // Tree order across Slots is leading, center, trailing, bottom.
    let center = m.root(v.center.as_ref(), Slot::Center, (room - lw).max(0.));
    let trailing = m.root(v.trailing.as_ref(), Slot::Trailing, max_trailing);
    let tw = trailing
        .as_ref()
        .map_or(36., |n| n.size.width.clamp(36., 88.))
        .min(max_trailing);
    let center_rect = Rect::new(x + lw + gap, spec.y, (room - lw - tw).max(0.), spec.row);
    m.slot(
        leading,
        Rect::new(x, spec.y, lw, spec.row),
        Align::Center,
        &mut out,
    );
    if fallback {
        // Preserve original snapshot paths for Button callbacks in the synthesized HStack.
        let l = m.root(
            views.compact_leading.as_ref(),
            Slot::CompactLeading,
            center_rect.width,
        );
        let t = m.root(
            views.compact_trailing.as_ref(),
            Slot::CompactTrailing,
            center_rect.width,
        );
        let nodes: Vec<_> = l.into_iter().chain(t).collect();
        let space = StackSpace::new(&nodes, Axis::Horizontal, center_rect.width, 6.);
        let mut x = center_rect.x;
        for n in nodes {
            let width = space.length(&n);
            m.slot(
                Some(n),
                Rect {
                    x,
                    width,
                    ..center_rect
                },
                Align::Start,
                &mut out,
            );
            x += width + space.gap;
        }
    } else {
        m.slot(center, center_rect, Align::Start, &mut out);
    }
    m.slot(
        trailing,
        Rect::new(w - x - tw, spec.y, tw, spec.row),
        Align::End,
        &mut out,
    );
    if tier != ExpandedTier::S {
        let bottom = m.root(v.bottom.as_ref(), Slot::Bottom, width);
        let y = spec.y + spec.row + spec.gap;
        m.slot(
            bottom,
            Rect::new(x, y, width, h - spec.y - y),
            Align::Start,
            &mut out,
        );
    }
    out
}
