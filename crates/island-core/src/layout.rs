//! Slot-constrained View layout. All rectangles are local to the Blob's top-left.
use crate::{
    activity::{ActivityViews, ExpandedTier, Presentation},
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

impl Slot {
    pub fn presentation(self) -> Presentation {
        match self {
            Slot::CompactLeading | Slot::CompactTrailing | Slot::Overflow => Presentation::Compact,
            Slot::Minimal => Presentation::Minimal,
            Slot::Leading | Slot::Center | Slot::Trailing | Slot::Bottom => Presentation::Expanded,
        }
    }
}

/// 快照中的原始路径，未指定 Key 的交互控件据此解析回调。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ViewPath {
    pub slot: Slot,
    pub children: Arc<[usize]>,
    pub generation: u64,
}

impl ViewPath {
    /// 同一代、同一呈现内可按 Key 重排；重载接管外观时不能接管旧点击。
    pub fn same_scope(&self, other: &Self) -> bool {
        self.generation == other.generation && self.slot.presentation() == other.slot.presentation()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Identity {
    Key(Key),
    /// 未指定 Key 的后代按相对路径随最近的带 Key 容器迁移。
    Child(Key, Arc<[usize]>),
    /// 分段选择按组和选项的 Key 路由，不能与作者的普通按钮 Key 碰撞。
    Choice(Key, Key),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Toggle {
    pub value: bool,
    pub color: Option<Color>,
    pub interactive: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub label: Arc<str>,
    pub selected: bool,
    pub disabled: bool,
}

#[derive(Clone, Debug)]
pub enum Paint {
    Text(TextRun),
    Image(Arc<DecodedImage>, ImageFit),
    Symbol(Symbol),
    Progress(Progress),
    ProgressBar(ProgressBar),
    Slider(Progress),
    /// None 随宿主翻页进度采样；独立指示器由插件给定目标页。
    PageIndicator {
        index: Option<u8>,
        count: u8,
    },
    Toggle(Toggle),
    Segmented(Progress, usize),
    Choice(Choice),
    Ring(Ring),
    Spinner(Option<Color>),
    Series(Series),
    Canvas(Canvas),
    Button(Option<Color>),
}

impl PartialEq for Paint {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            // 预缩放尺寸只区分 GPU 纹理；同源同模式换清晰度时续接几何弹簧，不淡换或扫描像素。
            (Self::Image(a, fit), Self::Image(b, other_fit)) => {
                fit == other_fit && a.source_hash == b.source_hash
            }
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Symbol(a), Self::Symbol(b)) => a == b,
            (Self::ProgressBar(a), Self::ProgressBar(b)) => a == b,
            (Self::Progress(a), Self::Progress(b)) | (Self::Slider(a), Self::Slider(b)) => a == b,
            (Self::Ring(a), Self::Ring(b)) => a == b,
            (Self::Toggle(a), Self::Toggle(b)) => a == b,
            (Self::Segmented(a, n), Self::Segmented(b, m)) => a == b && n == m,
            (Self::Choice(a), Self::Choice(b)) => a == b,
            (Self::Series(a), Self::Series(b)) => a == b,
            (Self::Canvas(a), Self::Canvas(b)) => a == b,
            (Self::Button(a), Self::Button(b)) | (Self::Spinner(a), Self::Spinner(b)) => a == b,
            (
                Self::PageIndicator { index: a, count: n },
                Self::PageIndicator { index: b, count: m },
            ) => a == b && n == m,
            _ => false,
        }
    }
}

impl Paint {
    pub(crate) fn button(&self) -> bool {
        matches!(self, Self::Button(_)) || matches!(self, Self::Choice(o) if !o.disabled)
    }

    pub(crate) fn interactive(&self) -> bool {
        self.button() || matches!(self, Self::Slider(_)) || self.toggle_request().is_some()
    }

    // 取本次命中的快照值，不能用弹簧的中间位置或事件送达时的状态推断方向。
    pub(crate) fn toggle_request(&self) -> Option<bool> {
        match self {
            Self::Toggle(t) if t.interactive => Some(!t.value),
            _ => None,
        }
    }

    // 滑块与层叠通知使用相同的 20 DIP 命中高度，不撑开原有进度行。
    pub(crate) fn control_bounds(&self, rect: Rect, radius: f32) -> (Rect, f32) {
        if matches!(self, Self::Slider(_)) {
            let height = rect.height.max(20.);
            (
                Rect::new(rect.x, rect.center().1 - height * 0.5, rect.width, height),
                height * 0.5,
            )
        } else {
            (rect, radius)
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
    pub page: Option<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PagerLayout {
    pub node: NodeId,
    pub path: ViewPath,
    pub pages: Vec<NodeId>,
    pub viewport: Rect,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub size: Size,
    pub radius: f32,
    pub primitives: Vec<Primitive>,
    pub(crate) pager: Option<Arc<PagerLayout>>,
    // 只记录实际排入 Slot 的 Key，避免在锚点上省略被裁掉的目标。
    keys: HashSet<Key>,
}
impl Layout {
    pub fn has_elements(&self) -> bool {
        !self.primitives.is_empty()
    }
    pub fn buttons(&self) -> impl Iterator<Item = &Primitive> {
        self.primitives.iter().filter(|p| p.paint.button())
    }
}

/// 命中、焦点和共用强调底使用同一内框；位置按首末两个选项间的行程归一化。
pub fn segmented_cell(rect: Rect, count: usize, position: f32, scale: f32) -> Rect {
    let inner = rect.outset(-(3. * scale).min(rect.width.min(rect.height) * 0.5));
    let width = inner.width / count as f32;
    Rect::new(
        inner.x + (inner.width - width) * position,
        inner.y,
        width,
        inner.height,
    )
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
            ViewKind::ZStack(_) | ViewKind::Pager { .. } => {
                for c in &mut self.children {
                    c.fit_width(width, m);
                }
                self.children
                    .iter()
                    .map(|c| c.size.height)
                    .fold(0., f32::max)
            }
            ViewKind::Ring(r) => {
                if let Some(child) = self.children.first_mut() {
                    let side = width.min(self.size.height - p.top.max(0.) - p.bottom.max(0.));
                    child.fit_width((side - 2. * r.ring.stroke(side)).max(0.), m);
                }
                return;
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
    in_button: bool,
    seen: HashSet<Key>,
    omit: Option<&'a HashSet<Key>>,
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
            in_button: false,
            seen: HashSet::new(),
            omit: expanded.map(|l| &l.keys),
        }
    }
    fn root<'v>(&mut self, view: Option<&'v View>, slot: Slot, width: f32) -> Option<Node<'v>> {
        self.node(view?, slot, &mut Vec::new(), None, Axis::Horizontal, width)
    }

    // 迁走的子树不参与测量，但其 Key 仍占原树序，避免重复按钮误接隐藏按钮的回调。
    fn reserve_descendants(&mut self, view: &View) {
        for child in view.children() {
            self.seen.extend(child.common.key.iter().cloned());
            self.reserve_descendants(child);
        }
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
        // 与按钮路由一致：同一 Presentation 内只有树序首个 Key 有稳定身份。
        let stable = match &view.common.key {
            Some(key) if self.seen.insert(key.clone()) => {
                if self.omit.is_some_and(|keys| keys.contains(key)) {
                    self.reserve_descendants(view);
                    return None;
                }
                Some(Identity::Key(key.clone()))
            }
            Some(_) => None,
            None => {
                parent_key.map(|(key, depth)| Identity::Child(key.clone(), path[depth..].into()))
            }
        };
        let parent_key = match &stable {
            Some(Identity::Key(k)) => Some((k, path.len())),
            _ => parent_key,
        };
        let full_path = ViewPath {
            slot,
            children: path.as_slice().into(),
            generation: match view.kind {
                ViewKind::Button { generation, .. }
                | ViewKind::Slider { generation, .. }
                | ViewKind::Segmented { generation, .. }
                | ViewKind::Pager { generation, .. }
                | ViewKind::Toggle { generation, .. } => generation,
                _ => 0,
            },
        };
        let p = view.common.padding;
        let frame = view.common.frame;
        let width = match frame.width {
            Width::Fixed(w) => w.min(width),
            _ => width,
        };
        let width = (width - p.left.max(0.) - p.right.max(0.)).max(0.);
        let mut children = Vec::new();
        let mut flex_x = false;
        let mut flex_y = false;
        let top = self.tier.map(tier_metrics).map(|m| m.row);
        let natural = match &view.kind {
            ViewKind::Pager { pages, .. } => {
                // 所有页共用一份空间预算，翻页时不再测字，也不改变相邻 Slot。
                if top.is_none() || !path.is_empty() {
                    return None;
                }
                for (i, page) in pages.iter().take(MAX_PAGES.into()).enumerate() {
                    path.push(i);
                    children.extend(self.node(page, slot, path, parent_key, Axis::Overlay, width));
                    path.pop();
                }
                children.first()?;
                flex_x = children.iter().any(|n| n.flex_x);
                flex_y = children.len() > 1 || children.iter().any(|n| n.flex_y);
                Size::new(
                    children.iter().map(|n| n.size.width).fold(0., f32::max),
                    children.iter().map(|n| n.size.height).fold(0., f32::max),
                )
            }
            ViewKind::PageIndicator { index, count } => {
                if !(2..=MAX_PAGES).contains(count) || index >= count {
                    return None;
                }
                indicator_size(*count)
            }
            ViewKind::HStack(_)
            | ViewKind::VStack(_)
            | ViewKind::ZStack(_)
            | ViewKind::AvatarGroup(_) => {
                let (axis, spacing) = match &view.kind {
                    ViewKind::HStack(s) => (Axis::Horizontal, s.spacing),
                    ViewKind::VStack(s) => (Axis::Vertical, s.spacing),
                    _ => (Axis::Overlay, 0.),
                };
                for (i, child) in view.children().iter().enumerate() {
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
                let main = if matches!(view.kind, ViewKind::AvatarGroup(_)) {
                    children[0].size.width * avatar_span(children.len())
                } else if matches!(axis, Axis::Overlay) {
                    children.iter().map(|n| n.size.width).fold(0., f32::max)
                } else {
                    children.iter().map(|n| axis.main(n.size)).sum::<f32>()
                        + spacing.max(0.) * (children.len() - 1) as f32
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
            ViewKind::Symbol(s) if s.badge.is_none() => square(s.size.unwrap_or(16.)),
            ViewKind::Image(Image {
                size: Some(size), ..
            }) => *size,
            ViewKind::Image(_) | ViewKind::Symbol(_) => {
                square(top.unwrap_or(if slot == Slot::Minimal { 22. } else { 20. }))
            }
            ViewKind::Ring(r) => {
                // 同 ZStack 居中叠放，但中心不能撑大表盘，增删中心也不能改变环的 Key。
                if let Some(center) = &r.center {
                    path.push(0);
                    children.extend(self.node(
                        center,
                        slot,
                        path,
                        parent_key,
                        Axis::Overlay,
                        width,
                    ));
                    path.pop();
                }
                square(22.)
            }
            ViewKind::Spinner { size: None, .. } => square(22.),
            ViewKind::Spinner { size: Some(s), .. } => square(*s),
            ViewKind::Toggle { .. } => toggle_size(slot),
            ViewKind::Progress(_) | ViewKind::ProgressBar(_) | ViewKind::Slider { .. } => {
                flex_x = true;
                Size::new(0., if top.is_some() { 6. } else { 4. })
            }
            ViewKind::Segmented { value, options, .. } => {
                let selected = options.iter().find(|o| o.key == *value)?;
                // 按钮内按只读标签的自然宽度排版，避免弹性列把文字挤到左侧。
                if top.is_some() && !self.in_button {
                    flex_x = true;
                    Size::new(0., if slot == Slot::Bottom { 38. } else { 36. })
                } else {
                    self.text
                        .measure(&selected.label, TextStyle::Label, width, 1)
                }
            }
            ViewKind::Series(s) => {
                if s.samples.len() < 2 {
                    return None;
                }
                let width = match s.kind {
                    SeriesKind::Equalizer => (s.samples.len() as f32 * 5.).min(132.),
                    SeriesKind::Waveform | SeriesKind::Sparkline => 80.,
                };
                Size::new(width, if top.is_some() { 32. } else { 18. })
            }
            ViewKind::Canvas(c) => Size::new(c.width, c.height),
            ViewKind::Button { child, .. } => {
                path.push(0);
                let nested = std::mem::replace(&mut self.in_button, true);
                children.extend(self.node(child, slot, path, parent_key, parent_axis, width));
                self.in_button = nested;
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
        // fill 以零为基宽参与栈分配，长文案不会挤占相邻列。
        let (width, flex_x) = match frame.width {
            Width::Intrinsic | Width::Fit => (
                natural.width + p.left.max(0.) + p.right.max(0.),
                flex_x && frame.width != Width::Fit,
            ),
            Width::Fixed(w) => (w, false),
            Width::Fill => (0., true),
        };
        let size = Size::new(
            width.max(0.),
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
            flex_x,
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
        let mut rect = inset(rect, p);
        let opacity = parent_opacity * n.view.common.opacity.clamp(0., 1.);
        if rect.width <= 0. || rect.height <= 0. {
            return;
        }
        if let NodeId::Stable(Identity::Key(key)) = &n.id
            && !matches!(n.view.kind, ViewKind::Pager { .. })
        {
            out.keys.insert(key.clone());
        }
        let mut radius = 0.;
        let cover_radius = || match self.tier {
            Some(ExpandedTier::S) => 14.,
            Some(ExpandedTier::M | ExpandedTier::L) => 16.,
            Some(ExpandedTier::Xl) => 20.,
            None if n.size == square(22.) => concentric_radius(17., 6.),
            None => 6.,
        };
        let paint = match &n.view.kind {
            ViewKind::Pager { .. } => {
                if opacity <= 0. || out.pager.is_some() {
                    return;
                }
                let align = match n.path.slot {
                    Slot::Leading => Align::Center,
                    Slot::Trailing => Align::End,
                    _ => Align::Start,
                };
                let count = n.children.len() as u8;
                // 只有固定内容参与锚点迁移。预排的隐藏页不能抢走 Compact 的同名元素。
                let keys = std::mem::take(&mut out.keys);
                for (index, child) in n.children.iter().enumerate() {
                    let start = out.primitives.len();
                    self.draw(
                        child,
                        aligned(child, rect, align, Align::Center),
                        opacity,
                        None,
                        out,
                    );
                    for item in &mut out.primitives[start..] {
                        item.page = Some(index as u8);
                    }
                }
                out.keys = keys;
                out.pager = Some(Arc::new(PagerLayout {
                    node: n.id.clone(),
                    path: n.path.clone(),
                    pages: n.children.iter().map(|c| c.id.clone()).collect(),
                    viewport: Rect::new(
                        rect.x - out.size.width * 0.5,
                        rect.y - out.size.height * 0.5,
                        rect.width,
                        rect.height,
                    ),
                }));
                if count == 1 {
                    return;
                }
                // 只占用展开体原有右内边距，给滑块端点和按钮焦点环留出空间。
                let size = indicator_size(count);
                let height = size.height.min(out.size.height - 32.);
                rect = Rect::new(
                    out.size.width - 11.,
                    (out.size.height - height) * 0.5,
                    size.width,
                    height,
                );
                Paint::PageIndicator { index: None, count }
            }
            ViewKind::PageIndicator { index, count } => Paint::PageIndicator {
                index: Some(*index),
                count: *count,
            },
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
                radius = i.corner.unwrap_or_else(cover_radius);
                Paint::Image(i.source.clone(), i.fit)
            }
            ViewKind::AvatarGroup(_) => {
                // Slot 收窄时整体等比缩小，不能逐个削宽变成椭圆或裁掉队尾。
                let span = avatar_span(n.children.len());
                let side = n.children[0]
                    .size
                    .width
                    .min(rect.height)
                    .min(rect.width / span);
                let (cx, cy) = rect.center();
                let mut x = cx - side * span * 0.5;
                for child in &n.children {
                    let circle = Rect::new(x, cy - side * 0.5, side, side);
                    self.draw(child, circle, opacity, button, out);
                    x += side * AVATAR_STEP;
                }
                return;
            }
            ViewKind::Symbol(s) => {
                let mut symbol = s.clone();
                let glyph = if symbol.badge.is_some() {
                    radius = cover_radius();
                    match self.tier {
                        Some(ExpandedTier::Xl) => 28.,
                        Some(_) => 24.,
                        None => 16.,
                    }
                } else {
                    16.
                };
                symbol.size = Some(s.size.unwrap_or(glyph).min(rect.width).min(rect.height));
                Paint::Symbol(symbol)
            }
            ViewKind::Series(s) => Paint::Series(s.clone()),
            ViewKind::Canvas(c) => Paint::Canvas(c.clone()),
            ViewKind::Toggle { value, color, .. } => {
                // 窄 Slot 等比收小，宽 frame 只留白，避免端盖相交或把开关拉成长条。
                let size = toggle_size(n.path.slot);
                let scale = (rect.width / size.width)
                    .min(rect.height / size.height)
                    .min(1.);
                rect = Rect::around(
                    rect.midpoint(),
                    Size::new(size.width * scale, size.height * scale),
                );
                radius = rect.height * 0.5;
                Paint::Toggle(Toggle {
                    value: *value,
                    color: *color,
                    interactive: self.tier.is_some() && button.is_none() && opacity > 0.,
                })
            }
            ViewKind::Segmented {
                value,
                options,
                color,
                ..
            } => {
                let Some(selected) = options.iter().position(|o| o.key == *value) else {
                    return;
                };
                // 锚点和按钮内只显示当前标签，独立操作必须有稳定的组 Key。
                if let NodeId::Stable(Identity::Key(group)) = &n.id
                    && self.tier.is_some()
                    && button.is_none()
                    && (2..=4).contains(&options.len())
                {
                    let count = options.len();
                    let position = |i: usize| i as f32 / (count - 1) as f32;
                    let progress = Progress {
                        value: position(selected),
                        color: *color,
                    };
                    let mut push = |id, rect: Rect, paint| {
                        if rect.width > 0. && rect.height > 0. {
                            out.primitives.push(Primitive {
                                id,
                                path: n.path.clone(),
                                rect,
                                radius: rect.width.min(rect.height) * 0.5,
                                opacity,
                                paint,
                                parent_button: None,
                                page: None,
                            });
                        }
                    };
                    push(n.id.clone(), rect, Paint::Segmented(progress, count));
                    for (i, option) in options.iter().enumerate() {
                        push(
                            NodeId::Stable(Identity::Choice(group.clone(), option.key.clone())),
                            segmented_cell(rect, count, position(i), 1.),
                            Paint::Choice(Choice {
                                label: option.label.clone(),
                                selected: i == selected,
                                disabled: option.disabled || opacity == 0.,
                            }),
                        );
                    }
                    return;
                }
                Paint::Text(TextRun {
                    text: Text {
                        content: options[selected].label.clone(),
                        style: TextStyle::Label,
                        color: None,
                        lines: 1,
                        transition: None,
                    },
                    cells: Arc::default(),
                })
            }
            ViewKind::ProgressBar(p) => {
                radius = rect.height * 0.5;
                Paint::ProgressBar(*p)
            }
            ViewKind::Progress(p) | ViewKind::Slider { progress: p, .. } => {
                radius = rect.height * 0.5;
                // 锚点保留拖出手势；按钮内的进度也不能截走外层动作。
                if n.path.slot.presentation() == Presentation::Expanded
                    && button.is_none()
                    && matches!(n.view.kind, ViewKind::Slider { .. })
                {
                    Paint::Slider(*p)
                } else {
                    Paint::Progress(*p)
                }
            }
            ViewKind::Ring(p) => {
                radius = rect.width.min(rect.height) * 0.5;
                Paint::Ring(p.ring)
            }
            ViewKind::Spinner { color, .. } => {
                radius = rect.width.min(rect.height) * 0.5;
                Paint::Spinner(*color)
            }
            ViewKind::Button { accent, .. } => {
                radius = rect.height * 0.5;
                Paint::Button(*accent)
            }
        };
        out.primitives.push(Primitive {
            id: n.id.clone(),
            path: n.path.clone(),
            rect,
            radius: radius.clamp(0., rect.width.min(rect.height) * 0.5),
            opacity,
            paint,
            parent_button: button.cloned(),
            page: None,
        });
        if let Some(child) = n.children.first() {
            let (bounds, parent) = match &n.view.kind {
                ViewKind::Button { .. } => (rect, Some(&n.id)),
                ViewKind::Ring(r) => {
                    let inner = (radius - r.ring.stroke(2. * radius)).max(0.);
                    let (x, y) = rect.center();
                    (
                        Rect::new(x - inner, y - inner, 2. * inner, 2. * inner),
                        button,
                    )
                }
                // 分页器已经绘制各页，此处只追加页码，不能再次绘制第一页。
                ViewKind::Pager { .. } => return,
                _ => unreachable!("栈已绘制完子树，其他叶节点没有子节点"),
            };
            self.draw(
                child,
                aligned(child, bounds, Align::Center, Align::Center),
                opacity,
                parent,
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

fn indicator_size(count: u8) -> Size {
    Size::new(4., 12. + 9. * f32::from(count - 1))
}

// 直径 22 DIP 时相邻圆心相距 16 DIP。
const AVATAR_STEP: f32 = 16. / 22.;

fn avatar_span(count: usize) -> f32 {
    1. + AVATAR_STEP * (count - 1) as f32
}

fn square(side: f32) -> Size {
    Size::new(side, side)
}
fn toggle_size(slot: Slot) -> Size {
    match slot.presentation() {
        Presentation::Expanded => Size::new(44., 26.),
        Presentation::Compact => Size::new(34., 20.),
        Presentation::Minimal => Size::new(22., 13.),
    }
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
        ViewKind::Ring(_) | ViewKind::AvatarGroup(_) | ViewKind::Spinner { .. } => 6.,
        ViewKind::Image(i)
            if n.size.width == n.size.height
                && i.corner.is_some_and(|r| r >= n.size.width * 0.5) =>
        {
            6.
        }
        ViewKind::Image(Image { corner: None, .. })
        | ViewKind::Symbol(Symbol { badge: Some(_), .. })
            if n.size == square(22.) =>
        {
            6.
        }
        ViewKind::Image(_) | ViewKind::Symbol(Symbol { badge: Some(_), .. })
            if n.size == square(20.) =>
        {
            10.
        }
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
    text: &dyn TextMeasurer,
) -> Layout {
    let mut m = Measure::new(text, None, anchor);
    let leading = m.root(views.compact_leading.as_ref(), Slot::CompactLeading, 132.);
    let trailing = m.root(views.compact_trailing.as_ref(), Slot::CompactTrailing, 132.);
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
    // Tree order across Slots is leading, center, trailing, bottom.
    let center = m.root(v.center.as_ref(), Slot::Center, (room - lw).max(0.));
    let trailing = m.root(v.trailing.as_ref(), Slot::Trailing, max_trailing);
    let tw = trailing
        .as_ref()
        .map_or(36., |n| {
            if n.flex_x {
                88.
            } else {
                n.size.width.clamp(36., 88.)
            }
        })
        .min(max_trailing);
    let center_rect = Rect::new(x + lw + gap, spec.y, (room - lw - tw).max(0.), spec.row);
    m.slot(
        leading,
        Rect::new(x, spec.y, lw, spec.row),
        Align::Center,
        &mut out,
    );
    m.slot(center, center_rect, Align::Start, &mut out);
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
