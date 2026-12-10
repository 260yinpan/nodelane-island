//! Minimum-displacement projection of a Compact capsule's center (§2.6).
use crate::{
    geometry::{Point, Viewport},
    view::{Rect, Size},
};

#[derive(Clone, Copy)]
struct Obstacle {
    spine: Rect,
    radius: f32,
}
impl Obstacle {
    fn distance(self, p: Point) -> f32 {
        let nearest = Point::new(
            p.x.clamp(self.spine.x, self.spine.right()),
            p.y.clamp(self.spine.y, self.spine.bottom()),
        );
        nearest.distance(p) - self.radius
    }
    fn boundary(self, edges: &mut Vec<Edge>) {
        let r = self.spine;
        let d = self.radius;
        edges.extend([
            Edge::H(r.y - d, r.x, r.right()),
            Edge::H(r.bottom() + d, r.x, r.right()),
            Edge::V(r.x - d, r.y, r.bottom()),
            Edge::V(r.right() + d, r.y, r.bottom()),
        ]);
        if d > 0. {
            for x in [r.x, r.right()] {
                for y in [r.y, r.bottom()] {
                    edges.push(Edge::Circle(Point::new(x, y), d));
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Edge {
    H(f32, f32, f32),
    V(f32, f32, f32),
    Circle(Point, f32),
}
impl Edge {
    fn project(self, p: Point, mut test: impl FnMut(Point)) {
        match self {
            Self::H(y, a, b) => {
                for x in [a, p.x.clamp(a, b), b] {
                    test(Point::new(x, y));
                }
            }
            Self::V(x, a, b) => {
                for y in [a, p.y.clamp(a, b), b] {
                    test(Point::new(x, y));
                }
            }
            Self::Circle(c, r) => {
                let length = c.distance(p);
                if length > 0. {
                    test(Point::new(
                        c.x + (p.x - c.x) * r / length,
                        c.y + (p.y - c.y) * r / length,
                    ));
                }
            }
        }
    }
    fn intersect(self, other: Self, mut test: impl FnMut(Point)) {
        match (self, other) {
            (Self::V(x, a, b), Self::H(y, c, d)) | (Self::H(y, c, d), Self::V(x, a, b))
                if (a..=b).contains(&y) && (c..=d).contains(&x) =>
            {
                test(Point::new(x, y))
            }
            (Self::Circle(c, r), Self::H(y, a, b)) | (Self::H(y, a, b), Self::Circle(c, r)) => {
                let dy = y - c.y;
                let dx = (r * r - dy * dy).sqrt();
                for x in [c.x - dx, c.x + dx] {
                    if (a..=b).contains(&x) {
                        test(Point::new(x, y));
                    }
                }
            }
            (Self::Circle(c, r), Self::V(x, a, b)) | (Self::V(x, a, b), Self::Circle(c, r)) => {
                let dx = x - c.x;
                let dy = (r * r - dx * dx).sqrt();
                for y in [c.y - dy, c.y + dy] {
                    if (a..=b).contains(&y) {
                        test(Point::new(x, y));
                    }
                }
            }
            (Self::Circle(c, r), Self::Circle(b, s)) => {
                let d = c.distance(b);
                if d == 0. || d > r + s || d < (r - s).abs() {
                    return;
                }
                let u = (r * r - s * s + d * d) / (2. * d);
                let v = (r * r - u * u).max(0.).sqrt();
                let dx = (b.x - c.x) / d;
                let dy = (b.y - c.y) / d;
                for v in [v, -v] {
                    test(Point::new(c.x + dx * u - dy * v, c.y + dy * u + dx * v));
                }
            }
            _ => {}
        }
    }
}

fn closest(p: Point, work: Rect, obstacles: &[Obstacle]) -> Option<Point> {
    let feasible = |c: Point| {
        work.contains(c.x, c.y)
            && obstacles.iter().all(|o|
        // A boundary intersection rounded to the nearest representable screen DIP.
        o.distance(c)>=-f32::EPSILON*c.x.abs().max(c.y.abs()).max(o.radius))
    };
    if feasible(p) {
        return Some(p);
    }
    let mut best = None;
    let mut distance = f32::INFINITY;
    let mut consider = |c: Point| {
        let d = p.distance(c);
        if d < distance && feasible(c) {
            distance = d;
            best = Some(c);
        }
    };
    // A nearest feasible point is a projection onto a boundary or an intersection
    // of two boundaries. Independent successive push-outs can cycle in a tight corner.
    let mut edges = Vec::new();
    Obstacle {
        spine: work,
        radius: 0.,
    }
    .boundary(&mut edges);
    for o in obstacles {
        o.boundary(&mut edges);
    }
    for (i, e) in edges.iter().enumerate() {
        e.project(p, &mut consider);
        for other in &edges[..i] {
            e.intersect(*other, &mut consider);
        }
    }
    best
}

/// None means the work area has no feasible resting place. Callers can keep the
/// Activity in the Dock and retry its saved Placement on the next topology change.
pub fn clamp_placement(
    viewport: Viewport,
    wanted: Point,
    size: Size,
    stationary: &[Rect],
) -> Option<Point> {
    let half_x = size.width * 0.5;
    let half_y = size.height * 0.5;
    let work = viewport.work.outset(-8.);
    let allowed = Rect::new(
        work.x + half_x,
        work.y + half_y,
        work.width - size.width,
        work.height - size.height,
    );
    if allowed.width < 0. || allowed.height < 0. {
        return None;
    }
    let inside = Point::new(
        wanted.x.clamp(allowed.x, allowed.right()),
        wanted.y.clamp(allowed.y, allowed.bottom()),
    );
    let r = half_x.min(half_y);
    let expand = |rect: Rect, x: f32, y: f32| {
        Rect::new(
            rect.x - x,
            rect.y - y,
            rect.width + 2. * x,
            rect.height + 2. * y,
        )
    };
    let mut obstacles = vec![Obstacle {
        spine: expand(viewport.dock_zone(), half_x - r, half_y - r),
        radius: r,
    }];
    let outside = closest(inside, allowed, &obstacles)?;
    for rect in stationary {
        let other = rect.width.min(rect.height) * 0.5;
        obstacles.push(Obstacle {
            spine: expand(
                Rect::around(rect.midpoint(), Size::new(0., 0.)),
                half_x - r + rect.width * 0.5 - other,
                half_y - r + rect.height * 0.5 - other,
            ),
            radius: r + other + 16.,
        });
    }
    closest(outside, allowed, &obstacles)
}
