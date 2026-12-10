//! Key diff and interruptible offscreen content. Layout runs only when a target changes.
use crate::{
    SpringPreset as Preset,
    arbiter::Owner,
    digits::Digits,
    geometry::Point,
    layout::{Layout, NodeId, Paint, Primitive, Slot, ViewPath},
    motion::{BoxMotion, scaled, translated},
    scene::{BlobId, Body, Presence},
    spring::{Limits, Spring},
    view::{ContentTransition, Rect, Size},
};
use std::{collections::HashSet, sync::Arc, time::Duration};

/// Draw in screen DIP, then mask by the owning cluster's SDF coverage. Cached text
/// uses layout_size and the target style, including during a font-size migration.
#[derive(Clone, Debug)]
pub struct DrawCommand<'a> {
    pub blob: &'a BlobId,
    pub owner: &'a Owner,
    pub node: &'a NodeId,
    pub path: &'a ViewPath,
    pub paint: &'a Paint,
    pub rect: Rect,
    pub radius: f32,
    pub layout_size: Size,
    pub opacity: f32,
    pub scale: f32,
    pub blur: f32,
    pub progress: Option<f32>,
    /// Animated Button background, 0 = subtle, 1 = hover, 2 = pressed.
    pub button_feedback: f32,
    pub interactive: bool,
    /// A numeric glyph substitutes for the full run. The vertical mask fades over
    /// the top and bottom 4 DIP inside digit_window.
    pub glyph: Option<char>,
    pub digit_window: Option<Rect>,
}

impl DrawCommand<'_> {
    /// Vertical edge mask at a screen-space ordinate, including during a rolling reversal.
    pub fn digit_opacity(&self, y: f32) -> f32 {
        self.digit_window
            .map_or(1., |r| ((y - r.y).min(r.bottom() - y) / 4.).clamp(0., 1.))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Effect {
    Activity,
    Expanded,
    Blur,
    Fade,
    Reduced,
}
impl Effect {
    fn values(self, enter: bool) -> (f32, f32, Preset, u64) {
        match (self, enter) {
            (Self::Activity, true) => (0.88, 6., Preset::CONTENT, 60),
            (Self::Activity, false) => (0.90, 4., Preset::CONTENT_EXIT, 0),
            (Self::Expanded, true) => (0.86, 0., Preset::CONTENT, 50),
            (Self::Expanded, false) => (1., 0., Preset::EXPAND_FADEOUT, 0),
            (Self::Blur, true) => (0.94, 6., Preset::CONTENT, 40),
            (Self::Blur, false) => (0.94, 6., Preset::BLUR_EXIT, 0),
            (Self::Fade, true) => (0.86, 0., Preset::CONTENT, 0),
            (Self::Fade, false) => (0.86, 0., Preset::CONTENT_EXIT, 0),
            (Self::Reduced, _) => (1., 0., Preset::REDUCED_CONTENT, 0),
        }
    }
}

/// Reduced-motion migration has just one drawable representation. Switch its
/// layout at zero opacity, then fade in at the final screen position.
struct Handoff {
    blob: BlobId,
    item: Primitive,
    local: Rect,
}

struct Track {
    blob: BlobId,
    owner: Owner,
    item: Primitive,
    geom: BoxMotion,
    morph: Preset,
    alpha: Spring,
    scale: Spring,
    blur: Spring, // normalized to the 6 DIP maximum
    font_scale: Spring,
    progress: Spring,
    effect: Preset,
    start: Option<Duration>,
    digits: Digits,
    feedback: Spring,
    button_scale: Spring,
    live: bool,
    seen: bool,
    handoff: Option<Box<Handoff>>,
    fixed_center: Option<Point>,
    at_destination: bool,
    migrating: bool,
}
fn value(p: &Paint) -> f32 {
    match p {
        Paint::Progress(p) | Paint::Ring(p) => p.value.clamp(0., 1.),
        _ => 0.,
    }
}
fn digits(p: &Paint, reduced: bool) -> Digits {
    match p {
        Paint::Text(t) if !reduced => Digits::new(t),
        _ => Digits::default(),
    }
}

impl Track {
    fn center(&self, body: &Body, reduced: bool) -> Point {
        self.fixed_center.unwrap_or_else(|| {
            if self.at_destination && !body.stretching && body.z.0 != 1 {
                body.geom.target_rect().midpoint()
            } else {
                body.transform(reduced).0
            }
        })
    }
    fn new(
        blob: &BlobId,
        owner: &Owner,
        p: &Primitive,
        local: Rect,
        fx: Effect,
        now: Duration,
    ) -> Self {
        let (scale, blur, effect, delay) = fx.values(true);
        Self {
            blob: blob.clone(),
            owner: owner.clone(),
            item: p.clone(),
            geom: BoxMotion::new(local, p.radius),
            morph: Preset::MORPH_RETARGET,
            alpha: Spring::with_velocity(0., p.opacity, 0.),
            scale: Spring::with_velocity(scale, 1., 0.),
            blur: Spring::with_velocity(blur / 6., 0., 0.),
            font_scale: Spring::new(1.),
            progress: Spring::new(value(&p.paint)),
            effect,
            start: (delay > 0).then(|| now.saturating_add(Duration::from_millis(delay))),
            digits: digits(&p.paint, fx == Effect::Reduced),
            feedback: Spring::new(0.),
            button_scale: Spring::new(1.),
            live: true,
            seen: true,
            handoff: None,
            fixed_center: None,
            at_destination: fx == Effect::Reduced,
            migrating: false,
        }
    }
    fn exit(&mut self, fx: Effect) {
        let (scale, blur, effect, _) = fx.values(false);
        self.alpha.target = 0.;
        self.scale.target = scale;
        self.blur.target = blur / 6.;
        self.effect = effect;
        self.start = None;
        self.live = false;
        self.handoff = None;
    }
    fn rebase(&mut self, old: &Body, new: &Body, reduced: bool) {
        let (src, sx, sy) = old.transform(reduced);
        let (dst, dx, dy) = new.transform(reduced);
        let (sv, svx, svy) = old.transform_velocity(reduced);
        let (dv, dvx, dvy) = new.transform_velocity(reduced);
        // Equate screen position and its derivative on both sides of the
        // parent change: screen = origin + scale * local.
        for (s, origin, velocity, from, to, from_rate, to_rate) in [
            (
                &mut self.geom.x,
                src.x - dst.x,
                sv.x - dv.x,
                sx,
                dx,
                svx,
                dvx,
            ),
            (
                &mut self.geom.y,
                src.y - dst.y,
                sv.y - dv.y,
                sy,
                dy,
                svy,
                dvy,
            ),
            (&mut self.geom.width, 0., 0., sx, dx, svx, dvx),
            (&mut self.geom.height, 0., 0., sy, dy, svy, dvy),
            (&mut self.geom.radius, 0., 0., sy, dy, svy, dvy),
            (&mut self.font_scale, 0., 0., sy, dy, svy, dvy),
        ] {
            let local = (origin + s.value * from) / to;
            let speed =
                (velocity + s.value * from_rate + s.velocity() * from - local * to_rate) / to;
            *s = Spring::with_velocity(local, s.target, speed);
        }
    }
    fn advance(&mut self, dt: f32, now: Duration, reduced: bool) {
        let morph = if reduced {
            Preset::REDUCED_MORPH
        } else {
            self.morph
        };
        self.geom.advance(dt, morph, morph);
        self.font_scale.advance(dt, morph, Limits::NORMALIZED);
        self.progress.advance(
            dt,
            if reduced {
                Preset::REDUCED_CONTENT
            } else {
                Preset::CONTENT
            },
            Limits::NORMALIZED,
        );
        let micro = if reduced {
            Preset::REDUCED_MICRO
        } else if self.feedback.target == 2. {
            Preset::BUTTON_PRESS
        } else {
            Preset::MICRO
        };
        self.feedback.advance(dt, micro, Limits::NORMALIZED);
        self.button_scale.advance(dt, micro, Limits::NORMALIZED);
        self.digits.advance(dt);
        if self.start.is_some_and(|at| now < at) {
            return;
        }
        let dt = self
            .start
            .take()
            .map_or(dt, |at| dt.min(now.saturating_sub(at).as_secs_f32()));
        for s in [&mut self.alpha, &mut self.scale, &mut self.blur] {
            s.advance(dt, self.effect, Limits::NORMALIZED);
        }
        if self.alpha.value == 0.
            && self.alpha.is_settled()
            && let Some(next) = self.handoff.take()
        {
            self.geom = BoxMotion::new(next.local, next.item.radius);
            self.alpha.target = next.item.opacity;
            self.progress.snap(value(&next.item.paint));
            self.item = next.item;
            self.blob = next.blob;
            self.fixed_center = None;
            self.at_destination = true;
        }
    }
    fn settled(&self) -> bool {
        self.handoff.is_none()
            && self.geom.settled()
            && self.digits.settled()
            && [
                &self.font_scale,
                &self.progress,
                &self.feedback,
                &self.button_scale,
            ]
            .into_iter()
            .all(Spring::is_settled)
            && (self.start.is_some()
                || [&self.alpha, &self.scale, &self.blur]
                    .into_iter()
                    .all(Spring::is_settled))
    }
}

pub(crate) type ContentPlan = (BlobId, Owner, Arc<Layout>);
#[derive(Default)]
pub(crate) struct Content {
    tracks: Vec<Track>,
}

impl Content {
    pub fn freeze_centers(&mut self, bodies: &[Body]) {
        for t in &mut self.tracks {
            if let Some(b) = bodies.iter().find(|b| b.id == t.blob) {
                t.fixed_center = Some(t.center(b, true));
            }
        }
    }
    pub fn sync(
        &mut self,
        plans: &[ContentPlan],
        bodies: &[Body],
        now: Duration,
        reduced: bool,
        blur_dock: bool,
    ) {
        let owners: HashSet<_> = self
            .tracks
            .iter()
            .filter(|t| t.live)
            .map(|t| t.owner.clone())
            .collect();
        let new_owners: HashSet<_> = plans.iter().map(|(_, owner, _)| owner.clone()).collect();
        for t in &mut self.tracks {
            t.seen = false;
        }
        // Moving existing tracks into paint order also preserves stack Z order after keyed reorders.
        let mut next = Vec::new();
        for (blob, owner, layout) in plans {
            for p in &layout.primitives {
                let local = translated(p.rect, -layout.size.width * 0.5, -layout.size.height * 0.5);
                let same = |t: &Track| {
                    !t.seen
                        && t.owner == *owner
                        && t.item.id == p.id
                        && (t.blob == *blob
                            || matches!(owner, Owner::Activity(_))
                                && (matches!(p.id, NodeId::Stable(_)) || t.item.path == p.path))
                };
                let index = self
                    .tracks
                    .iter()
                    .position(|t| same(t) && t.live)
                    .or_else(|| {
                        self.tracks
                            .iter()
                            .position(|t| same(t) && t.item.paint == p.paint)
                    });
                let mut fx = if reduced {
                    Effect::Reduced
                } else if blur_dock && blob.dock() {
                    Effect::Blur
                } else if matches!(blob, BlobId::Expanded(_)) {
                    Effect::Expanded
                } else if owners.contains(owner) {
                    Effect::Fade
                } else {
                    Effect::Activity
                };
                if let Some(index) = index {
                    let t = &mut self.tracks[index];
                    let moved = t.blob != *blob;
                    let changed = p.paint != t.item.paint;
                    let rolling =
                        if let (Paint::Text(a), Paint::Text(b)) = (&t.item.paint, &p.paint) {
                            !reduced
                                && !a.cells.is_empty()
                                && !b.cells.is_empty()
                                && a.text.style == b.text.style
                        } else {
                            false
                        };
                    let progress = matches!(
                        (&t.item.paint, &p.paint),
                        (Paint::Progress(_), Paint::Progress(_)) | (Paint::Ring(_), Paint::Ring(_))
                    );
                    let migration = moved
                        && (matches!(t.blob, BlobId::Expanded(_))
                            || matches!(blob, BlobId::Expanded(_)));
                    let minimal_switch = !migration
                        && (t.item.path.slot == Slot::Minimal) != (p.path.slot == Slot::Minimal);
                    let replacement = changed && !rolling && !progress && !moved || minimal_switch;
                    if replacement {
                        fx = if reduced {
                            Effect::Reduced
                        } else if minimal_switch {
                            Effect::Fade
                        } else if let Paint::Text(run) = &p.paint {
                            if run.text.transition == Some(ContentTransition::Fade) {
                                Effect::Fade
                            } else {
                                Effect::Blur
                            }
                        } else {
                            Effect::Fade
                        };
                    }
                    if reduced && migration {
                        let mut t = self.tracks.swap_remove(index);
                        t.migrating = true;
                        if t.fixed_center.is_none()
                            && let Some(body) = bodies.iter().find(|b| b.id == t.blob)
                        {
                            t.fixed_center = Some(if t.at_destination {
                                body.geom.target_rect().midpoint()
                            } else {
                                body.transform(true).0
                            });
                        }
                        t.alpha.target = 0.;
                        t.effect = Preset::REDUCED_CONTENT;
                        t.start = None;
                        t.handoff = Some(Box::new(Handoff {
                            blob: blob.clone(),
                            item: p.clone(),
                            local,
                        }));
                        t.seen = true;
                        t.live = true;
                        self.tracks
                            .retain(|layer| layer.owner != *owner || layer.item.id != p.id);
                        next.push(t);
                        continue;
                    }
                    if replacement {
                        t.exit(fx);
                        t.seen = true;
                        // A → B → A reverses the existing A layer at its live velocity.
                        if let Some(i) = self.tracks.iter().position(|t| {
                            same(t) && !t.live && t.blob == *blob && t.item.paint == p.paint
                        }) {
                            let mut returning = self.tracks.swap_remove(i);
                            returning.geom.target(local, p.radius);
                            returning.item = p.clone();
                            returning.fixed_center = None;
                            returning.alpha.target = p.opacity;
                            returning.scale.target = 1.;
                            returning.blur.target = 0.;
                            returning.start = None;
                            returning.effect = fx.values(true).2;
                            returning.live = true;
                            next.push(returning);
                        } else {
                            next.push(Track::new(blob, owner, p, local, fx, now));
                        }
                        continue;
                    } else {
                        let mut t = self.tracks.swap_remove(index);
                        t.handoff = None;
                        t.fixed_center = None;
                        if moved {
                            t.migrating = migration;
                            self.tracks
                                .retain(|layer| layer.owner != *owner || layer.item.id != p.id);
                            if let (Some(old), Some(new)) = (
                                bodies.iter().find(|b| b.id == t.blob),
                                bodies.iter().find(|b| b.id == *blob),
                            ) {
                                t.rebase(old, new, reduced);
                            }
                            t.morph = if !migration {
                                Preset::MORPH_MERGE
                            } else if matches!(blob, BlobId::Expanded(_)) {
                                Preset::MORPH_EXPAND
                            } else {
                                Preset::MORPH_COLLAPSE
                            };
                            if let (Paint::Text(a), Paint::Text(b)) = (&t.item.paint, &p.paint) {
                                let ratio =
                                    a.text.style.metrics().size / b.text.style.metrics().size;
                                t.font_scale = Spring::with_velocity(
                                    t.font_scale.value * ratio,
                                    1.,
                                    t.font_scale.velocity() * ratio,
                                );
                            }
                            t.blob = blob.clone();
                        } else if let Some(body) = bodies.iter().find(|b| b.id == *blob) {
                            t.morph = body.shape;
                        }
                        if rolling
                            && changed
                            && let (Paint::Text(a), Paint::Text(b)) = (&t.item.paint, &p.paint)
                        {
                            t.digits.update(a, b);
                        } else if changed {
                            t.digits = digits(&p.paint, reduced);
                        }
                        t.geom.target(local, p.radius);
                        if reduced {
                            t.geom = BoxMotion::new(local, p.radius);
                        }
                        if !reduced
                            || moved && !migration
                            || bodies.iter().any(|b| b.id == *blob && b.stretching)
                        {
                            t.at_destination = false;
                        }
                        t.progress.target = value(&p.paint);
                        t.item = p.clone();
                        if !t.live {
                            t.effect = if reduced {
                                Preset::REDUCED_CONTENT
                            } else {
                                Preset::CONTENT
                            };
                            t.start = None;
                        }
                        t.alpha.target = p.opacity;
                        t.scale.target = 1.;
                        t.blur.target = 0.;
                        t.live = true;
                        t.seen = true;
                        next.push(t);
                        continue;
                    }
                }
                next.push(Track::new(blob, owner, p, local, fx, now));
            }
        }
        for t in &mut self.tracks {
            if !t.live {
                continue;
            }
            let fx = if reduced {
                Effect::Reduced
            } else if blur_dock && t.blob.dock() {
                Effect::Blur
            } else if matches!(t.blob, BlobId::Expanded(_)) {
                if plans
                    .iter()
                    .any(|(id, o, _)| id == &t.blob && o != &t.owner)
                {
                    Effect::Blur
                } else {
                    Effect::Expanded
                }
            } else if new_owners.contains(&t.owner) {
                Effect::Fade
            } else {
                Effect::Activity
            };
            t.exit(fx);
        }
        self.tracks.append(&mut next);
    }

    pub fn reduce(&mut self, reduced: bool) {
        for t in &mut self.tracks {
            if reduced {
                t.font_scale.snap(1.);
                t.scale.snap(1.);
                t.blur.snap(0.);
                t.button_scale.snap(1.);
                t.effect = Preset::REDUCED_CONTENT;
                t.start = None;
                t.geom = BoxMotion::new(t.geom.target_rect(), t.geom.radius.target);
                t.at_destination = true;
                t.digits.columns.clear();
            } else {
                t.handoff = None;
                t.fixed_center = None;
                t.at_destination = false;
                t.digits = digits(&t.item.paint, false);
            }
        }
    }
    pub fn feedback(
        &mut self,
        hover: Option<(&BlobId, &NodeId)>,
        press: Option<(&BlobId, &NodeId)>,
        reduced: bool,
    ) {
        for t in self
            .tracks
            .iter_mut()
            .filter(|t| matches!(t.item.paint, Paint::Button))
        {
            let id = Some((&t.blob, &t.item.id));
            t.feedback.target = if t.live && id == press {
                2.
            } else if t.live && id == hover {
                1.
            } else {
                0.
            };
            t.button_scale.target = if t.feedback.target == 2. && !reduced {
                0.94
            } else {
                1.
            };
        }
    }
    pub fn deadline(&self) -> Option<Duration> {
        self.tracks.iter().filter_map(|t| t.start).min()
    }
    pub fn settled(&self) -> bool {
        self.tracks.iter().all(Track::settled)
    }
    pub fn advance(&mut self, dt: f32, now: Duration, reduced: bool) {
        for t in &mut self.tracks {
            t.advance(dt, now, reduced);
        }
        self.tracks
            .retain(|t| t.live || t.alpha.value != 0. || !t.alpha.is_settled());
    }

    pub fn draw<'a>(
        &'a self,
        body: &'a Body,
        reduced: bool,
        mut draw: impl FnMut(DrawCommand<'a>),
    ) {
        let (_, sx, sy) = body.transform(reduced);
        for t in self.tracks.iter().filter(|t| t.blob == body.id) {
            let center = t.center(body, reduced);
            let fill = if t.migrating { 1. } else { body.opacity.value };
            let alpha = (fill * body.hidden.value * t.alpha.value).clamp(0., 1.);
            if alpha <= 0. {
                continue;
            }
            let local = t.geom.rect();
            let mut rect = Rect::new(
                center.x + local.x * sx,
                center.y + local.y * sy,
                local.width * sx,
                local.height * sy,
            );
            let mut ancestor = t.item.parent_button.as_ref();
            let mut inherited_scale = 1.;
            while let Some(parent) = ancestor
                && let Some(b) = self.tracks.iter().find(|b| {
                    b.blob == t.blob && b.owner == t.owner && b.item.id == *parent && b.live
                })
            {
                let c = b.geom.center();
                rect = scaled(
                    rect,
                    Point::new(center.x + c.x * sx, center.y + c.y * sy),
                    b.button_scale.value,
                );
                inherited_scale *= b.button_scale.value;
                ancestor = b.item.parent_button.as_ref();
            }
            let scale = t.scale.value * t.button_scale.value;
            let rect = scaled(rect, rect.midpoint(), scale);
            let cmd = DrawCommand {
                blob: &body.id,
                owner: &t.owner,
                node: &t.item.id,
                path: &t.item.path,
                paint: &t.item.paint,
                rect,
                radius: t.geom.radius.value * sy * scale * inherited_scale,
                opacity: alpha,
                scale: t.font_scale.value * scale * sy * inherited_scale,
                blur: t.blur.value.clamp(0., 1.) * 6.,
                layout_size: Size::new(t.item.rect.width, t.item.rect.height),
                progress: matches!(t.item.paint, Paint::Progress(_) | Paint::Ring(_))
                    .then(|| t.progress.value.clamp(0., 1.)),
                button_feedback: t.feedback.value.clamp(0., 2.),
                interactive: t.live
                    && t.handoff.is_none()
                    && body.presence == Presence::Live
                    && body.hidden.target > 0.,
                glyph: None,
                digit_window: None,
            };
            if t.digits.columns.is_empty() {
                draw(cmd);
                continue;
            }
            let cell_scale = cmd.scale;
            let left = rect.midpoint().x - t.item.rect.width * cell_scale * 0.5;
            for col in &t.digits.columns {
                let window = Rect::new(
                    left + col.x * cell_scale,
                    rect.y,
                    col.width * cell_scale,
                    rect.height,
                );
                for g in [col.back, col.front].into_iter().flatten() {
                    let offset = g.offset.value;
                    draw(DrawCommand {
                        glyph: Some(g.ch),
                        rect: translated(window, 0., offset * sy),
                        digit_window: (g.ch.is_ascii_digit()
                            && (col.back.is_some() || !g.offset.is_settled()))
                        .then_some(window),
                        blur: cmd.blur.max((offset.abs() / 12.).min(1.) * 2.),
                        ..cmd.clone()
                    });
                }
            }
        }
    }
}
