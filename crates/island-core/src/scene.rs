//! Animated Blob contours and their bounded SDF clusters.
use crate::{
    SpringPreset as Preset,
    activity::ActivityId,
    arbiter::Owner,
    geometry::*,
    motion::BoxMotion,
    spring::{Limits, Spring},
    view::{Color, Rect, Size},
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Anchor {
    Primary,
    Minimal,
    Detached(ActivityId),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum BlobId {
    Anchor(Anchor),
    Expanded(Anchor),
}
impl BlobId {
    pub fn anchor(&self) -> &Anchor {
        match self {
            Self::Anchor(a) | Self::Expanded(a) => a,
        }
    }
    pub(crate) fn fullscreen_visible(&self) -> bool {
        matches!(
            self,
            Self::Anchor(Anchor::Primary) | Self::Expanded(Anchor::Primary)
        )
    }
    pub(crate) fn dock(&self) -> bool {
        matches!(self, Self::Anchor(Anchor::Primary | Anchor::Minimal))
    }
    pub(crate) fn detached(&self) -> bool {
        matches!(self, Self::Anchor(Anchor::Detached(_)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub offset_y: f32,
    pub sigma: f32,
    pub opacity: f32,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadows {
    pub key: Shadow,
    pub contact: Shadow,
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
fn shadows(t: f32) -> Shadows {
    let (a, b, t) = if t <= 1. {
        (
            [2., 4., 0.22, 1., 1., 0.16],
            [4., 7., 0.28, 1., 1.5, 0.20],
            t.max(0.),
        )
    } else {
        (
            [4., 7., 0.28, 1., 1.5, 0.20],
            [12., 16., 0.40, 2., 3., 0.25],
            (t - 1.).min(1.),
        )
    };
    let channel = |i| Shadow {
        offset_y: mix(a[i], b[i], t),
        sigma: mix(a[i + 1], b[i + 1], t),
        opacity: mix(a[i + 2], b[i + 2], t),
    };
    Shadows {
        key: channel(0),
        contact: channel(3),
    }
}

#[derive(Clone, Debug)]
pub struct SceneBlob {
    pub id: BlobId,
    pub owner: Option<Owner>,
    pub contour: Contour,
    pub opacity: f32,
    pub shadows: Shadows,
    pub stroke: Color,
    /// Top/bottom opacity of the physical 1px inset stroke.
    pub stroke_alpha: (f32, f32),
    pub interactive: bool,
    /// Changes when local View content needs repainting, independent of Blob translation.
    pub content_revision: u64,
    pub z: (u8, u64),
}

#[derive(Clone, Copy, Debug, Default)]
struct Bridge {
    connected: bool,
    // A connected pair admitted to the cluster shares a silhouette even at k=0.
    joined: bool,
    k: Spring,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Presence {
    Live,
    Absorbed,
    Retiring,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DockMotion {
    Resting,
    Stretching,
    Flying,
}

pub(crate) struct Body {
    pub id: BlobId,
    pub owner: Option<Owner>,
    pub geom: BoxMotion,
    pub shape: Preset,
    pub position: Preset,
    pub exponent: Spring,
    pub scale: Spring,
    pub scale_x: Spring,
    pub outline: Spring,
    pub shadow: Spring,
    pub opacity: Spring,
    pub hidden: Spring,
    pub nudge: Spring,
    pub micro: Preset,
    pub presence: Presence,
    pub wait_shape: Option<std::time::Duration>,
    pub stroke: Option<Color>,
    pub z: (u8, u64),
    pub dock_motion: DockMotion,
    pub in_expansion: bool,
    pub dirty: bool,
    pub content_revision: u64,
    bridges: [Bridge; 2],
}

impl Body {
    pub fn new(id: BlobId, geom: BoxMotion, shadow: f32) -> Self {
        Self {
            id,
            owner: None,
            geom,
            shape: Preset::MORPH_RETARGET,
            position: Preset::MORPH_RETARGET,
            exponent: Spring::new(2.),
            scale: Spring::new(1.),
            scale_x: Spring::new(1.),
            outline: Spring::new(0.),
            shadow: Spring::new(shadow),
            opacity: Spring::new(1.),
            hidden: Spring::new(1.),
            nudge: Spring::new(0.),
            micro: Preset::MICRO,
            presence: Presence::Live,
            wait_shape: None,
            stroke: None,
            z: (0, 0),
            dock_motion: DockMotion::Resting,
            in_expansion: false,
            dirty: true,
            content_revision: 0,
            bridges: [Bridge::default(); 2],
        }
    }

    pub fn transform(&self, reduced: bool) -> (Point, f32, f32) {
        let mut center = self.geom.center();
        let visibility = self.hidden.value.clamp(0., 1.);
        if !matches!(
            self.id,
            BlobId::Anchor(Anchor::Detached(_)) | BlobId::Expanded(Anchor::Detached(_))
        ) {
            center.y -= (1. - visibility) * 24.;
        }
        if reduced {
            (center, 1., 1.)
        } else {
            center.x += self.nudge.value;
            let s = self.scale.value * mix(0.88, 1., visibility);
            (center, s * self.scale_x.value, s)
        }
    }

    pub fn contour(&self, reduced: bool) -> Contour {
        let (center, sx, sy) = self.transform(reduced);
        let size = Size::new(
            self.geom.width.value.max(0.) * sx,
            self.geom.height.value.max(0.) * sy,
        );
        let mut c = Contour::new(
            Rect::around(center, size),
            (self.geom.radius.value * sy).max(0.),
            self.exponent.value.max(2.),
        );
        c.blob.morph = (self.shadow.value - 1.).clamp(0., 1.);
        c.blob.hover = self.outline.value.clamp(0., 1.);
        c
    }

    pub fn transform_velocity(&self, reduced: bool) -> (Point, f32, f32) {
        let mut v = Point::new(self.geom.x.velocity(), self.geom.y.velocity());
        let rate = if (0. ..=1.).contains(&self.hidden.value) {
            self.hidden.velocity()
        } else {
            0.
        };
        if !matches!(
            self.id,
            BlobId::Anchor(Anchor::Detached(_)) | BlobId::Expanded(Anchor::Detached(_))
        ) {
            v.y += 24. * rate;
        }
        if reduced {
            return (v, 0., 0.);
        }
        v.x += self.nudge.velocity();
        let reveal = mix(0.88, 1., self.hidden.value.clamp(0., 1.));
        let sy = self.scale.velocity() * reveal + self.scale.value * 0.12 * rate;
        (
            v,
            sy * self.scale_x.value + self.scale.value * reveal * self.scale_x.velocity(),
            sy,
        )
    }

    pub fn snapshot(&self, reduced: bool) -> Option<SceneBlob> {
        let opacity = (self.opacity.value * self.hidden.value).clamp(0., 1.);
        // A reappearing absorbed anchor already owns the returning content. Its
        // fill can still be transparent while the cluster clips that content.
        if opacity == 0. && (self.hidden.value <= 0. || self.opacity.target == 0.) {
            return None;
        }
        let hover = self.outline.value.clamp(0., 1.);
        Some(SceneBlob {
            id: self.id.clone(),
            owner: self.owner.clone(),
            contour: self.contour(reduced),
            opacity,
            shadows: shadows(self.shadow.value),
            stroke: self.stroke.unwrap_or(Color::TEXT_PRIMARY),
            stroke_alpha: if self.stroke.is_some() {
                (0.60, 0.30)
            } else {
                (mix(0.18, 0.24, hover), mix(0.08, 0.12, hover))
            },
            z: self.z,
            content_revision: self.content_revision,
            interactive: self.presence == Presence::Live && self.hidden.target != 0.,
        })
    }

    pub fn advance(&mut self, dt: f32, reduced: bool, now: std::time::Duration) {
        let shape = if reduced {
            Preset::REDUCED_MORPH
        } else {
            self.shape
        };
        let position = if reduced && self.position != Preset::DRAG {
            shape
        } else {
            self.position
        };
        if self.wait_shape.is_none_or(|at| at <= now) {
            let shape_dt = self
                .wait_shape
                .take()
                .map_or(dt, |at| dt.min(now.saturating_sub(at).as_secs_f32()));
            self.geom.advance(shape_dt, shape, position);
            self.exponent.advance(shape_dt, shape, Limits::NORMALIZED);
        }
        let micro = if reduced {
            Preset::REDUCED_MICRO
        } else {
            self.micro
        };
        self.outline.advance(dt, micro, Limits::NORMALIZED);
        if reduced {
            self.scale.snap(1.);
            self.scale_x.snap(1.);
            self.nudge.snap(0.);
        } else {
            self.scale.advance(
                dt,
                if self.presence == Presence::Retiring {
                    Preset::CONTENT
                } else {
                    micro
                },
                Limits::NORMALIZED,
            );
            self.scale_x
                .advance(dt, Preset::IDLE_PULSE, Limits::NORMALIZED);
            self.nudge.advance(dt, Preset::WHEEL, Limits::DIP);
            if self.scale_x.target > 1. && self.scale_x.value >= self.scale_x.target {
                self.scale_x.target = 1.;
            }
            if self.nudge.target != 0.
                && self.nudge.value * self.nudge.target.signum() >= self.nudge.target.abs()
            {
                self.nudge.target = 0.;
            }
        }
        self.shadow.advance(
            dt,
            if self.dock_motion == DockMotion::Stretching {
                micro
            } else {
                shape
            },
            Limits::NORMALIZED,
        );
        self.opacity.advance(
            dt,
            if reduced {
                Preset::REDUCED_CONTENT
            } else if self.presence == Presence::Retiring && self.id.detached() {
                Preset::CONTENT
            } else {
                shape
            },
            Limits::NORMALIZED,
        );
        self.hidden.advance(
            dt,
            if reduced {
                Preset::REDUCED_MORPH
            } else if self.hidden.target == 0. {
                Preset::CONTENT
            } else {
                Preset::HIDDEN_REVEAL
            },
            Limits::NORMALIZED,
        );
    }

    pub fn connected(&self) -> bool {
        self.bridges.iter().any(|b| b.connected)
    }
    pub fn coupled_to_dock(&self) -> bool {
        self.bridges
            .iter()
            .any(|b| b.joined || b.k.value > 0. || !b.k.is_settled())
    }
    pub fn settled(&self) -> bool {
        (self.wait_shape.is_some() || self.geom.settled() && self.exponent.is_settled())
            && [
                &self.scale,
                &self.scale_x,
                &self.shadow,
                &self.opacity,
                &self.outline,
                &self.hidden,
                &self.nudge,
            ]
            .into_iter()
            .all(Spring::is_settled)
            && self.bridges.iter().all(|b| b.k.is_settled())
    }
}

pub(crate) fn bridges(bodies: &mut [Body], reduced: bool, dt: f32) {
    let dock = [Anchor::Primary, Anchor::Minimal].map(|a| {
        bodies
            .iter()
            .find(|b| b.id == BlobId::Anchor(a.clone()) && b.presence == Presence::Live)
            .map(|b| b.contour(reduced))
    });
    // Keep every existing liquid bridge until its spring rests. Two Dock Blobs
    // and their expansion can appear at any time, so only admit new bridges
    // in the other five slots. Drag hit testing still uses the contour gap.
    let occupied = bodies.iter().filter(|b| b.coupled_to_dock()).count();
    let mut free = (MAX_CLUSTER_BLOBS - 3).saturating_sub(occupied);
    for body in bodies.iter_mut().filter(|b| b.id.detached()) {
        let mut admitted = body.coupled_to_dock();
        let moving = body.contour(reduced);
        for (bridge, other) in body.bridges.iter_mut().zip(dock) {
            let Some(other) = other else {
                bridge.connected = false;
                bridge.joined = false;
                bridge.k.snap(0.);
                continue;
            };
            let target = match body.dock_motion {
                DockMotion::Stretching => {
                    stretch(contour_gap(moving, other), &mut bridge.connected)
                }
                DockMotion::Flying => {
                    let g = contour_gap(moving, other);
                    bridge.connected = g <= 6.5;
                    k_meta(g)
                }
                DockMotion::Resting => {
                    bridge.connected = false;
                    0.
                }
            };
            if reduced {
                bridge.joined = false;
                bridge.k.snap(0.);
            } else {
                if !admitted && (bridge.connected || target > 0.) && free > 0 {
                    admitted = true;
                    free -= 1;
                }
                bridge.joined = admitted && bridge.connected;
                bridge.k.target = if admitted { target } else { 0. };
                bridge.k.advance(dt, Preset::MICRO, Limits::DIP);
            }
        }
    }
}

pub const MAX_CLUSTER_BLOBS: usize = 8;
#[derive(Clone, Copy, Debug, Default)]
pub struct Coupling {
    /// Local slots in Cluster::blobs(), in paint order.
    pub a: u8,
    pub b: u8,
    pub k: f32,
}

#[derive(Debug, Clone)]
pub struct Cluster {
    pub bounds: Rect,
    /// Geometry and offscreen content have no active springs in this cluster.
    pub settled: bool,
    /// Submit this cluster on this frame, including the final settled sample.
    pub dirty: bool,
    indices: [usize; MAX_CLUSTER_BLOBS],
    count: usize,
    links: [Coupling; MAX_CLUSTER_BLOBS * (MAX_CLUSTER_BLOBS - 1) / 2],
    nlinks: usize,
}
impl Cluster {
    /// Fold connected pairs in order. A zero-width edge uses the exact union. Each operation combines the fields
    /// at slots a and b and stores the result at b, the component's higher Z slot.
    pub fn folds(&self) -> impl Iterator<Item = Coupling> + '_ {
        let mut roots = std::array::from_fn::<_, MAX_CLUSTER_BLOBS, _>(|i| i as u8);
        self.couplings().iter().filter_map(move |edge| {
            let left = roots[usize::from(edge.a)];
            let right = roots[usize::from(edge.b)];
            if left == right {
                return None;
            }
            let (a, b) = (left.min(right), left.max(right));
            for root in &mut roots {
                if *root == a {
                    *root = b;
                }
            }
            Some(Coupling { a, b, k: edge.k })
        })
    }

    /// Resolve the highest interactive Blob at p, including liquid bridges.
    pub fn hit<'a>(&self, blobs: &'a [SceneBlob], p: Point) -> Option<&'a SceneBlob> {
        if self.nlinks == 0 {
            return self
                .blobs()
                .iter()
                .rev()
                .map(|&i| &blobs[i])
                .find(|b| b.interactive && b.contour.sdf(p) <= 0.);
        }
        let mut fields = [0.; MAX_CLUSTER_BLOBS];
        let mut nearest = [0; MAX_CLUSTER_BLOBS];
        let mut inside = [None; MAX_CLUSTER_BLOBS];
        let mut roots = 0u8;
        for (slot, &i) in self.blobs().iter().enumerate() {
            let b = &blobs[i];
            fields[slot] = b.contour.sdf(p);
            nearest[slot] = slot;
            inside[slot] = (b.interactive && fields[slot] <= 0.).then_some(slot);
            roots |= 1 << slot;
        }
        let raw = fields;
        for fold in self.folds() {
            let (a, b) = (usize::from(fold.a), usize::from(fold.b));
            fields[b] = smooth_min(fields[a], fields[b], fold.k);
            roots &= !(1 << a);
            inside[b] = inside[b].max(inside[a]);
            if raw[nearest[a]] < raw[nearest[b]] {
                nearest[b] = nearest[a];
            }
        }
        for slot in (0..self.count).rev() {
            if roots & (1 << slot) != 0 && fields[slot] <= 0. {
                let b = &blobs[self.indices[inside[slot].unwrap_or(nearest[slot])]];
                if b.interactive {
                    return Some(b);
                }
            }
        }
        None
    }
    pub fn blobs(&self) -> &[usize] {
        &self.indices[..self.count]
    }
    pub fn couplings(&self) -> &[Coupling] {
        &self.links[..self.nlinks]
    }
    pub fn bucket(&self, scale: f32) -> (u32, u32) {
        (
            bucket_pixels(self.bounds.width, scale),
            bucket_pixels(self.bounds.height, scale),
        )
    }
    fn new() -> Self {
        Self {
            bounds: Rect::default(),
            settled: true,
            dirty: false,
            indices: [0; MAX_CLUSTER_BLOBS],
            count: 0,
            links: [Coupling::default(); 28],
            nlinks: 0,
        }
    }
    fn push(&mut self, i: usize) {
        debug_assert!(self.count < MAX_CLUSTER_BLOBS);
        let slot = self.blobs().partition_point(|&j| j < i);
        self.indices.copy_within(slot..self.count, slot + 1);
        self.indices[slot] = i;
        for link in &mut self.links[..self.nlinks] {
            link.a += u8::from(usize::from(link.a) >= slot);
            link.b += u8::from(usize::from(link.b) >= slot);
        }
        self.count += 1;
    }
    fn couple(&mut self, a: usize, b: usize, k: f32) {
        if self.nlinks < self.links.len()
            && let (Ok(a), Ok(b)) = (
                self.blobs().binary_search(&a),
                self.blobs().binary_search(&b),
            )
        {
            self.links[self.nlinks] = Coupling {
                a: a.min(b) as u8,
                b: a.max(b) as u8,
                // A spring may overshoot zero. Its sampled width is a length.
                k: k.max(0.),
            };
            self.nlinks += 1;
        }
    }
}

#[derive(Debug, Default)]
pub struct Frame {
    /// Low to high Z. Unconnected overlapping Blobs retain their own silhouettes.
    pub blobs: Vec<SceneBlob>,
    pub clusters: Vec<Cluster>,
}

impl Frame {
    pub(crate) fn rebuild(
        &mut self,
        bodies: &[Body],
        viewport: Viewport,
        reduced: bool,
        fullscreen_alert: bool,
    ) {
        self.blobs.clear();
        self.blobs.extend(
            bodies
                .iter()
                .filter(|b| !fullscreen_alert || b.id.fullscreen_visible())
                .filter_map(|b| b.snapshot(reduced)),
        );
        self.blobs.sort_unstable_by_key(|b| b.z);
        self.clusters.clear();
        self.clusters.push(Cluster::new());
        let dock = [Anchor::Primary, Anchor::Minimal].map(|a| {
            self.blobs
                .iter()
                .position(|b| b.id == BlobId::Anchor(a.clone()))
        });
        for i in dock.into_iter().flatten() {
            self.clusters[0].push(i);
        }
        if let [Some(a), Some(b)] = dock
            && !reduced
        {
            let layout_contour = |i: usize| {
                let body = bodies
                    .iter()
                    .find(|body| body.id == self.blobs[i].id)
                    .expect("frame Blob has a Body");
                Contour::new(
                    body.geom.rect(),
                    body.geom.radius.value.max(0.),
                    body.exponent.value.max(2.),
                )
            };
            let k = k_meta(contour_gap(layout_contour(a), layout_contour(b)));
            if k > 0. {
                self.clusters[0].couple(a, b, k);
            }
        }

        // A new drag can begin while the previous fill is still returning.
        // Reserve the visible expansion's slot before assigning flights.
        let attached_to_dock = self.blobs.iter().any(|b| match &b.id {
            BlobId::Expanded(Anchor::Primary | Anchor::Minimal) => b.interactive,
            BlobId::Expanded(a @ Anchor::Detached(_)) if b.interactive => bodies
                .iter()
                .any(|body| body.id == BlobId::Anchor(a.clone()) && body.coupled_to_dock()),
            _ => false,
        });
        let dock_limit = MAX_CLUSTER_BLOBS - usize::from(attached_to_dock);
        for (i, b) in self
            .blobs
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, b)| b.id.detached())
        {
            let body = bodies
                .iter()
                .find(|body| body.id == b.id)
                .expect("frame Blob has a Body");
            let coupled = body
                .bridges
                .iter()
                .zip(dock)
                .any(|(bridge, j)| j.is_some() && (bridge.joined || bridge.k.value > 0.));
            if coupled && self.clusters[0].count < dock_limit {
                let cluster = &mut self.clusters[0];
                cluster.push(i);
                for (bridge, j) in body.bridges.iter().zip(dock) {
                    if let Some(j) = j
                        && (bridge.joined || bridge.k.value > 0.)
                    {
                        cluster.couple(i, j, bridge.k.value);
                    }
                }
            } else {
                let mut own = Cluster::new();
                own.push(i);
                self.clusters.push(own);
            }
        }

        // After a change of anchor the old fill retracts simultaneously. It
        // can use a spare slot on its old surface after assigning the live expansion.
        for (i, b) in self.blobs.iter().enumerate().rev() {
            let BlobId::Expanded(a) = &b.id else {
                continue;
            };
            let anchor = self
                .blobs
                .iter()
                .position(|b| b.id == BlobId::Anchor(a.clone()));
            let group = anchor
                .and_then(|j| self.clusters.iter().position(|c| c.blobs().contains(&j)))
                .or_else(|| matches!(a, Anchor::Primary | Anchor::Minimal).then_some(0));
            if let Some(group) = group
                && self.clusters[group].count < MAX_CLUSTER_BLOBS
            {
                let c = &mut self.clusters[group];
                c.push(i);
                if let Some(j) = anchor
                    && !reduced
                {
                    c.couple(
                        i,
                        j,
                        k_attach(contour_gap(b.contour, self.blobs[j].contour)),
                    );
                }
            } else {
                let mut own = Cluster::new();
                own.push(i);
                self.clusters.push(own);
            }
        }
        self.clusters.retain(|c| c.count != 0);
        for c in &mut self.clusters {
            let bounds = c
                .blobs()
                .iter()
                .map(|&i| self.blobs[i].contour.rect())
                .reduce(Rect::union)
                .expect("empty clusters were removed");
            c.bounds = bleed_bounds(bounds, viewport.monitor.y);
        }
        self.clusters
            .sort_unstable_by_key(|c| c.indices[c.count - 1]);
    }

    /// Liquid bridges participate in input with the same polynomial as the renderer.
    pub fn hit(&self, p: Point) -> Option<&SceneBlob> {
        self.clusters
            .iter()
            .rev()
            .find_map(|c| c.hit(&self.blobs, p))
    }
}
