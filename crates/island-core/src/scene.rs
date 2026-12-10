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
    pub z: (u8, u64),
}

#[derive(Clone, Copy, Debug, Default)]
struct Bridge {
    connected: bool,
    k: Spring,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Presence {
    Live,
    Absorbed,
    Retiring,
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
    pub stretching: bool,
    pub highlighted: bool,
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
            stretching: false,
            highlighted: false,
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
            if self.stretching { micro } else { shape },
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
    for body in bodies.iter_mut().filter(|b| b.id.detached()) {
        let moving = body.contour(reduced);
        for (bridge, other) in body.bridges.iter_mut().zip(dock) {
            if body.stretching
                && let Some(other) = other
            {
                let g = contour_gap(moving, other);
                bridge.k.target = stretch(g, &mut bridge.connected);
            } else {
                bridge.connected = false;
                bridge.k.target = 0.;
            }
            if reduced || other.is_none() || !body.stretching {
                bridge.k.snap(0.);
            } else {
                bridge.k.advance(dt, Preset::MICRO, Limits::DIP);
            }
        }
    }
}

pub const MAX_CLUSTER_BLOBS: usize = 8;
#[derive(Clone, Copy, Debug, Default)]
pub struct Coupling {
    /// Indices into Frame.blobs, in paint order.
    pub a: usize,
    pub b: usize,
    pub k: f32,
}

#[derive(Debug, Clone)]
pub struct Cluster {
    pub bounds: Rect,
    indices: [usize; MAX_CLUSTER_BLOBS],
    count: usize,
    links: [Coupling; MAX_CLUSTER_BLOBS * (MAX_CLUSTER_BLOBS - 1) / 2],
    nlinks: usize,
}
impl Cluster {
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
            indices: [0; MAX_CLUSTER_BLOBS],
            count: 0,
            links: [Coupling::default(); 28],
            nlinks: 0,
        }
    }
    fn push(&mut self, i: usize, rect: Rect) {
        self.bounds = if self.count == 0 {
            rect
        } else {
            self.bounds.union(rect)
        };
        self.indices[self.count] = i;
        self.count += 1;
    }
    fn couple(&mut self, a: usize, b: usize, k: f32) {
        if k > 0. {
            self.links[self.nlinks] = Coupling {
                a: a.min(b),
                b: a.max(b),
                k,
            };
            self.nlinks += 1;
        }
    }
}

#[derive(Debug, Default)]
pub struct Frame {
    /// Low to high Z. A zero-coupling overlap is painted as separate shapes.
    pub blobs: Vec<SceneBlob>,
    pub clusters: Vec<Cluster>,
}

impl Frame {
    pub(crate) fn rebuild(&mut self, bodies: &[Body], viewport: Viewport, reduced: bool) {
        self.blobs.clear();
        self.blobs
            .extend(bodies.iter().filter_map(|b| b.snapshot(reduced)));
        self.blobs.sort_unstable_by_key(|b| b.z);
        self.clusters.clear();
        self.clusters.push(Cluster::new());
        let dock = [Anchor::Primary, Anchor::Minimal].map(|a| {
            self.blobs
                .iter()
                .position(|b| b.id == BlobId::Anchor(a.clone()))
        });
        for i in dock.into_iter().flatten() {
            self.clusters[0].push(i, self.blobs[i].contour.rect());
        }
        if let [Some(a), Some(b)] = dock
            && !reduced
        {
            self.clusters[0].couple(
                a,
                b,
                k_meta(contour_gap(self.blobs[a].contour, self.blobs[b].contour)),
            );
        }

        // The Dock needs at most two resting Blobs, four restores, one drag,
        // and the single active expansion. Always keep every live liquid bridge.
        for (i, b) in self
            .blobs
            .iter()
            .enumerate()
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
                .any(|(bridge, j)| j.is_some() && bridge.k.value > 0.);
            if coupled {
                let cluster = &mut self.clusters[0];
                cluster.push(i, b.contour.rect());
                for (bridge, j) in body.bridges.iter().zip(dock) {
                    if let Some(j) = j {
                        cluster.couple(i, j, bridge.k.value);
                    }
                }
            } else {
                let mut own = Cluster::new();
                own.push(i, b.contour.rect());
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
                c.push(i, b.contour.rect());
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
                own.push(i, b.contour.rect());
                self.clusters.push(own);
            }
        }
        self.clusters.retain(|c| c.count != 0);
        for c in &mut self.clusters {
            c.indices[..c.count].sort_unstable();
            c.bounds = bleed_bounds(c.bounds, viewport.monitor.y);
        }
        self.clusters
            .sort_unstable_by_key(|c| c.indices[c.count - 1]);
    }

    /// Liquid bridges participate in input with the same polynomial as the renderer.
    pub fn hit(&self, p: Point) -> Option<&SceneBlob> {
        self.blobs.iter().enumerate().rev().find_map(|(i, b)| {
            if !b.interactive {
                return None;
            }
            let d = b.contour.sdf(p);
            if d <= 0. {
                return Some(b);
            }
            self.clusters
                .iter()
                .flat_map(Cluster::couplings)
                .filter(|c| c.a == i || c.b == i)
                .find_map(|c| {
                    let other = &self.blobs[if c.a == i { c.b } else { c.a }];
                    let other_d = other.contour.sdf(p);
                    (d <= other_d && smooth_min(d, other_d, c.k) <= 0.).then_some(b)
                })
        })
    }
}
