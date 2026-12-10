//! UI-thread entry point. Commands, pointer input and deadlines use one monotonic
//! clock. After handling input, call advance; present only when it returns true.
mod composition;
mod parking;
mod pointer;

use crate::{
    COLLAPSE_DELAY, HOVER_DELAY, LEAVE_MARGIN, SpringPreset as Preset,
    activity::*,
    arbiter::{Arbiter, Notice, Owner, PluginPolicy, PreviousRank},
    content::{Content, ContentPlan, DrawCommand},
    geometry::{Point, Viewport, contour_gap},
    layout::{self, Layout, NodeId, Paint, TextMeasurer, ViewPath},
    motion::BoxMotion,
    placement::clamp_placement,
    scene::{self, Anchor, BlobId, Body, Cluster, DockMotion, Frame, Presence},
    view::{Color, Rect, Size},
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::Duration,
};

#[derive(Clone, Debug)]
pub enum Input {
    Command(HostCommand),
    Configure(Arc<str>, PluginPolicy),
    Reload(Arc<str>),
    Unload(Arc<str>),
    /// A previously persisted Placement, including before the first Upsert.
    Restore(ActivityId, Placement),
    Viewport(Viewport),
    ReducedMotion(bool),
    /// Confirmed Hidden context (also suitable for manual hiding).
    Hidden(bool),
    /// Unconfirmed fullscreen edge. Opposite edges inside 150 ms cancel.
    Fullscreen(bool),
    IdleVisible(bool),
    Move(Point),
    /// The pointer left the input window (WM_MOUSELEAVE).
    Leave,
    Down(Point),
    Up(Point),
    CaptureLost,
    OutsideDown,
    Wheel {
        point: Point,
        delta: i32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum StageEvent {
    AlertEnded(AlertId, AlertEndReason),
    UndeclaredChannel(ChannelId),
    Click {
        owner: Owner,
        node: NodeId,
        path: ViewPath,
    },
    Placement(ActivityId, Option<Placement>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Form {
    Compact(bool),
    Minimal,
    Expanded(ExpandedTier),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum LayoutPeer {
    None,
    Match(Form),
    Omit(ExpandedTier),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct LayoutKey {
    owner: Owner,
    form: Form,
    peer: LayoutPeer,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flight {
    Queued,
    Restoring,
    Parked,
    Release,
    Drag,
}
struct Park {
    reservation: u64,
    requested: Option<(Viewport, Placement)>,
    flight: Flight,
    order: u64,
    center: Point,
    size: Size,
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub blob: BlobId,
    pub owner: Option<Owner>,
    /// Stable callback identity and its path in the most recent snapshot.
    pub button: Option<(NodeId, ViewPath)>,
}
impl PartialEq for Hit {
    fn eq(&self, other: &Self) -> bool {
        self.blob == other.blob
            && self.owner == other.owner
            && self.button.as_ref().map(|b| &b.0) == other.button.as_ref().map(|b| &b.0)
    }
}
struct Press {
    hit: Hit,
    clickable: bool,
    origin: Point,
    grab: Point,
}
struct Drag {
    id: ActivityId,
    grab: Point,
    minimal: bool,
    primary_width: f32,
}

#[derive(PartialEq)]
struct Target {
    id: BlobId,
    owner: Option<Owner>,
    layout: Arc<Layout>,
    rect: Rect,
    absorbed: bool,
    anchor: bool,
    z: (u8, u64),
    stroke: Option<Color>,
    accent: Color,
}

pub struct Stage<M> {
    measurer: M,
    viewport: Viewport,
    arbiter: Arbiter,
    reduced: bool,
    idle_visible: bool,
    cache: HashMap<LayoutKey, Arc<Layout>>,
    placements: BTreeMap<ActivityId, Placement>,
    parks: BTreeMap<ActivityId, Park>,
    order: u64,
    bodies: Vec<Body>,
    content: Content,
    frame: Frame,
    events: Vec<StageEvent>,
    cursor: Option<Point>,
    hover: Option<Hit>,
    hover_at: Option<Duration>,
    pressed: Option<Press>,
    drag: Option<Drag>,
    collapse_at: Option<Duration>,
    entered_expanded: bool,
    fullscreen_at: Option<(Duration, bool)>,
    wheel_delta: i64,
    dirty: bool,
    last_targets: Vec<Target>,
    last_dual: bool,
    now: Duration,
}

impl<M: TextMeasurer> Stage<M> {
    pub fn new(viewport: Viewport, reduced_motion: bool, measurer: M) -> Self {
        let mut s = Self {
            measurer,
            viewport,
            arbiter: Arbiter::default(),
            reduced: reduced_motion,
            idle_visible: true,
            cache: HashMap::new(),
            placements: BTreeMap::new(),
            parks: BTreeMap::new(),
            order: 0,
            bodies: Vec::new(),
            content: Content::default(),
            frame: Frame::default(),
            events: Vec::new(),
            cursor: None,
            hover: None,
            hover_at: None,
            pressed: None,
            drag: None,
            collapse_at: None,
            entered_expanded: false,
            fullscreen_at: None,
            wheel_delta: 0,
            dirty: true,
            last_targets: Vec::new(),
            last_dual: false,
            now: Duration::ZERO,
        };
        s.sync(false);
        s
    }
    pub fn arbiter(&self) -> &Arbiter {
        &self.arbiter
    }
    pub fn frame(&self) -> &Frame {
        &self.frame
    }
    pub fn drain_events(&mut self) -> impl Iterator<Item = StageEvent> + '_ {
        self.events.drain(..)
    }
    pub fn capturing(&self) -> bool {
        self.drag.is_some()
    }
    pub fn draw_commands<'a>(&'a self, mut draw: impl FnMut(DrawCommand<'a>)) {
        for b in &self.frame.blobs {
            if let Some(body) = self.body(&b.id) {
                self.content.draw(body, self.reduced, &mut draw);
            }
        }
    }
    /// Draw just this frame's cluster, from its lowest to highest Z slot.
    pub fn draw_cluster<'a>(&'a self, cluster: &Cluster, mut draw: impl FnMut(DrawCommand<'a>)) {
        for &i in cluster.blobs() {
            if let Some(body) = self.frame.blobs.get(i).and_then(|b| self.body(&b.id)) {
                self.content.draw(body, self.reduced, &mut draw);
            }
        }
    }
    fn body(&self, id: &BlobId) -> Option<&Body> {
        self.bodies.iter().find(|b| &b.id == id)
    }
    fn body_mut(&mut self, id: &BlobId) -> Option<&mut Body> {
        self.bodies.iter_mut().find(|b| &b.id == id)
    }

    pub fn handle(&mut self, input: Input, now: Duration) {
        self.expire(now);
        let now = self.now;
        match input {
            Input::Command(command) => {
                let owner = match &command {
                    HostCommand::Upsert(a) => Owner::Activity(a.id.clone()),
                    HostCommand::End(id) => Owner::Activity(id.clone()),
                    HostCommand::Alert(a) => Owner::Alert(a.id.clone()),
                    HostCommand::Dismiss(id) => Owner::Alert(id.clone()),
                };
                self.cache.retain(|k, _| k.owner != owner);
                if self.concealed() {
                    self.content.forget_owner(&owner);
                }
                if let HostCommand::Upsert(snapshot) = command {
                    let previous = self.arbiter.upsert(snapshot);
                    self.update_parking(&[previous]);
                } else {
                    self.arbiter.command(command, now);
                    self.update_parking(&[]);
                }
                self.sync(false);
            }
            Input::Configure(plugin, p) => {
                let changed = self.arbiter.apply_policy(plugin, p);
                self.update_parking(&changed);
                self.sync(false);
            }
            Input::Unload(plugin) => {
                self.arbiter.unload(&plugin, now);
                self.update_parking(&[]);
                self.sync(false);
            }
            Input::Reload(plugin) => {
                self.arbiter.reload(&plugin, now);
                self.sync(false);
            }
            Input::Restore(id, placement) => {
                self.placements.insert(id, placement);
                self.update_parking(&[]);
                self.sync(false);
            }
            Input::Viewport(viewport) => {
                if self.viewport.monitor.y != viewport.monitor.y {
                    // The top bleed can change even when every target stays in place.
                    for body in &mut self.bodies {
                        body.dirty = true;
                    }
                    self.dirty = true;
                }
                self.viewport = viewport;
                self.cache.clear();
                self.update_parking(&[]);
                self.sync(false);
            }
            Input::ReducedMotion(reduced) => {
                if self.reduced != reduced {
                    self.reduced = reduced;
                    self.last_targets.clear();
                    self.content.reduce(reduced, &self.bodies);
                    self.sync(false);
                }
            }
            Input::Hidden(hidden) => {
                self.fullscreen_at = None;
                self.hide(hidden);
            }
            Input::Fullscreen(full) => {
                if full == self.arbiter.hidden() {
                    self.fullscreen_at = None;
                } else if self.fullscreen_at.is_none_or(|(_, h)| h != full) {
                    self.fullscreen_at =
                        Some((now.saturating_add(Duration::from_millis(150)), full));
                }
            }
            Input::IdleVisible(visible) => {
                if self.idle_visible != visible {
                    self.last_targets.clear();
                }
                self.idle_visible = visible;
                self.sync(false);
            }
            Input::Move(p) => self.pointer_move(p),
            Input::Leave => self.leave(),
            Input::Down(p) => {
                self.pointer_move(p);
                if let Some(hit) = self.hit_test(p) {
                    let c = self.body(&hit.blob).map_or(p, |b| b.geom.center());
                    self.pressed = Some(Press {
                        hit,
                        clickable: true,
                        origin: p,
                        grab: Point::new(p.x - c.x, p.y - c.y),
                    });
                    self.feedback();
                } else {
                    self.close();
                }
            }
            Input::Up(p) => {
                self.pointer_move(p);
                self.release(true);
            }
            Input::CaptureLost => self.release(false),
            Input::OutsideDown => {
                self.leave();
                self.close();
            }
            Input::Wheel { point, delta } => {
                self.pointer_move(point);
                if self.drag.is_none() && self.hit_test(point).is_some_and(|h| h.blob.dock()) {
                    self.wheel_delta += i64::from(delta);
                    if self.wheel_delta.abs() >= 120 {
                        let reverse = self.wheel_delta < 0;
                        self.wheel_delta %= 120;
                        let before = self.arbiter.decision().primary.clone();
                        self.arbiter.rotate(reverse, now);
                        if before != self.arbiter.decision().primary {
                            if !self.reduced
                                && let Some(b) = self.body_mut(&BlobId::Anchor(Anchor::Primary))
                            {
                                b.nudge.target = if reverse { -6. } else { 6. };
                            }
                            self.sync(true);
                        }
                    }
                }
            }
        }
        self.collect_notices();
    }

    fn collect_notices(&mut self) {
        self.events
            .extend(self.arbiter.drain_notices().map(|n| match n {
                Notice::AlertEnded(id, r) => StageEvent::AlertEnded(id, r),
                Notice::UndeclaredChannel(c) => StageEvent::UndeclaredChannel(c),
            }));
    }
    fn hide(&mut self, hidden: bool) {
        if self.arbiter.hidden() != hidden {
            self.last_targets.clear();
        }
        if hidden {
            self.release(false);
            self.hover = None;
            self.hover_at = None;
            self.collapse_at = None;
            self.pressed = None;
        }
        self.arbiter.set_hidden(hidden, self.now);
        self.sync(false);
    }
    fn close(&mut self) {
        self.pressed = None;
        self.collapse_at = None;
        self.arbiter.close(self.now);
        self.sync(false);
    }
    fn animation_start(&self) -> Option<Duration> {
        if self.concealed() {
            return None;
        }
        self.content
            .deadline(self.arbiter.hidden())
            .into_iter()
            .chain(
                self.bodies
                    .iter()
                    .filter(|b| !self.arbiter.hidden() || b.id.fullscreen_visible())
                    .filter_map(|b| b.wait_shape),
            )
            .min()
    }

    pub fn next_deadline(&self) -> Option<Duration> {
        [
            self.arbiter.next_deadline(),
            self.animation_start().filter(|at| *at > self.now),
            // An empty Expanded surface has no hover paint. Remember its entry time for
            // the next Button without waking the UI solely to clear the debounce.
            self.hover_at.filter(|_| {
                self.hover
                    .as_ref()
                    .is_some_and(|h| h.button.is_some() || !matches!(h.blob, BlobId::Expanded(_)))
            }),
            self.collapse_at,
            self.fullscreen_at.map(|(at, _)| at),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub fn expire(&mut self, now: Duration) {
        self.now = self.now.max(now);
        let now = self.now;
        if self.arbiter.next_deadline().is_some_and(|at| at <= now) {
            self.arbiter.expire(now);
            self.update_parking(&[]);
            self.sync(false);
        }
        if let Some((at, full)) = self.fullscreen_at
            && at <= now
        {
            self.fullscreen_at = None;
            self.hide(full);
        }
        if self.collapse_at.is_some_and(|at| at <= now) {
            self.collapse_at = None;
            if !self.cursor.is_some_and(|p| self.within_expanded(p)) {
                self.close();
            }
        }
        if self.hover_at.is_some_and(|at| at <= now) {
            self.hover_at = None;
            self.track_pointer();
            self.feedback();
        }
    }

    fn concealed(&self) -> bool {
        self.arbiter.hidden() && self.arbiter.decision().expanded.is_none()
    }

    fn rebuild_frame(&mut self) {
        // A split or a disappearing Blob changes the old surface too. Carry its
        // pending paint to the surviving members before rebuilding the cluster list.
        for cluster in &self.frame.clusters {
            if cluster.blobs().len() > 1
                && cluster
                    .blobs()
                    .iter()
                    .any(|&i| self.body(&self.frame.blobs[i].id).is_none_or(|b| b.dirty))
            {
                for &i in cluster.blobs() {
                    if let Some(b) = self
                        .bodies
                        .iter_mut()
                        .find(|b| b.id == self.frame.blobs[i].id)
                    {
                        b.dirty = true;
                    }
                }
            }
        }
        let fullscreen_alert = self.arbiter.hidden() && self.arbiter.decision().expanded.is_some();
        self.frame
            .rebuild(&self.bodies, self.viewport, self.reduced, fullscreen_alert);
        let concealed = self.concealed();
        for c in &mut self.frame.clusters {
            let mut settled = true;
            let mut dirty = false;
            for &i in c.blobs() {
                let id = &self.frame.blobs[i].id;
                let b = self
                    .bodies
                    .iter()
                    .find(|b| &b.id == id)
                    .expect("frame Blob has a Body");
                settled &= if concealed {
                    b.hidden.is_settled()
                } else {
                    b.settled() && self.content.blob_settled(id, self.now)
                };
                dirty |= b.dirty;
            }
            c.settled = settled;
            c.dirty = dirty || !settled;
        }
    }

    /// Settled motion can coexist with a one-shot deadline (e.g. a paused layout before entry).
    pub fn is_settled(&self) -> bool {
        if self.concealed() {
            return self.bodies.iter().all(|b| b.hidden.is_settled());
        }
        self.animation_start().is_none_or(|at| at > self.now)
            && self.content.settled(self.arbiter.hidden())
            && self
                .bodies
                .iter()
                .filter(|b| !self.arbiter.hidden() || b.id.fullscreen_visible())
                .all(Body::settled)
    }

    /// Returns true exactly when the host has a frame to present. No allocation or
    /// text measurement is needed to sample a frame of an established animation.
    pub fn advance(&mut self, dt: f32, now: Duration) -> bool {
        self.expire(now);
        if !self.dirty && self.is_settled() {
            return false;
        }
        for b in &mut self.bodies {
            let content_moving = !self.content.blob_settled(&b.id, self.now);
            if content_moving {
                b.content_revision = b.content_revision.wrapping_add(1);
            }
            b.dirty |= !b.settled() || content_moving;
            b.advance(dt, self.reduced, self.now);
        }
        self.content
            .advance(dt, self.now, self.reduced, &self.bodies);
        scene::bridges(&mut self.bodies, self.reduced, dt);
        self.bodies
            .retain(|b| b.presence != Presence::Retiring || !b.settled() || b.opacity.value != 0.);
        self.finish_flights();
        if self.concealed() && self.bodies.iter().all(|b| b.hidden.is_settled()) {
            self.discard_expansion();
        }
        self.rebuild_frame();
        for b in &mut self.bodies {
            b.dirty = false;
        }
        self.track_pointer();
        self.dirty = false;
        true
    }
}
