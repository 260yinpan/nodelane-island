use island_core::{
    Stage,
    activity::{
        ActivityId, ActivitySnapshot, ActivityViews, ExpandedViews, HostCommand, Placement,
    },
    geometry::{
        Contour, Point, Viewport, bleed_bounds, bucket_pixels, contour_gap, k_attach, k_meta,
        smooth_min, stretch,
    },
    layout::Monospace,
    placement::clamp_placement,
    scene::{Anchor, BlobId, SceneBlob},
    stage::{Input, StageEvent},
    view::{Rect, Size, TextStyle, View},
};
use std::time::{Duration, Instant};

fn near(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 0.002, "{actual} vs {expected}");
}

fn shape(x: f32, y: f32, width: f32, height: f32, radius: f32, exponent: f32) -> Contour {
    Contour::new(
        Rect::around(Point::new(x, y), Size::new(width, height)),
        radius,
        exponent,
    )
}

#[test]
fn signed_gap_covers_capsule_spines_corners_and_deep_containment() {
    let compact = shape(0., 0., 168., 34., 17., 2.);
    for (x, y, expected) in [
        (0., 0., -34.),
        (67., 0., -34.),
        (97., 40., 16.), // 30-40-50 diagonal measured from the right spine endpoint.
        (101., 0., 0.),
        (107.5, 0., 6.5),
        (113., 0., 12.),
        (0., 40., 6.),
    ] {
        let minimal = shape(x, y, 34., 34., 17., 2.);
        near(contour_gap(compact, minimal), expected);
        near(contour_gap(minimal, compact), expected);
    }
    let expanded = shape(0., 0., 380., 204., 38., 3.6);
    near(contour_gap(expanded, compact), -34.);
}

#[test]
fn unlike_corner_exponents_and_inset_level_sets_match_the_minimax_definition() {
    let minimal = |d| shape(d, d, 34., 34., 17., 2.);
    let concentric = shape(0., 0., 84., 84., 36., 3.6);
    // On the diagonal, the two contours' t-levels extend to
    // 6 + (36+t)/2^(1/3.6) and (17+t)/sqrt(2), respectively.
    let c = 2.0f32.powf(-1. / 3.6);
    let e = std::f32::consts::FRAC_1_SQRT_2;
    for t in [-14., -5., 0., 3., 19.] {
        let d = 6. + (36. + t) * c + (17. + t) * e;
        near(contour_gap(concentric, minimal(d)), 2. * t);
        near(contour_gap(minimal(d), concentric), 2. * t);
    }
    // Below the 3 DIP corner radius the inner t-level of the first contour is a square.
    let inset = shape(0., 0., 80., 80., 3., 3.6);
    for t in [-16., -10., -4.] {
        let d = 40. + t + (17. + t) * e;
        near(contour_gap(inset, minimal(d)), 2. * t);
    }
}

#[test]
fn asymmetric_minimax_matches_an_independent_common_support_plane() {
    // Place t-level sets in contact at a prescribed normal. Convexity then gives
    // an exact minimax witness without using either contour_gap's solver or a grid.
    let support = |half: Point, r: f32, exponent: f32, level: f32, normal: Point| {
        let dual = exponent / (exponent - 1.);
        let norm = (normal.x.powf(dual) + normal.y.powf(dual)).powf(1. / dual);
        let axis = |h: f32, n: f32| {
            h - r + (r + level).min(0.) + (r + level).max(0.) * (n / norm).powf(dual - 1.)
        };
        Point::new(axis(half.x, normal.x), axis(half.y, normal.y))
    };
    for normal in [
        Point::new(1., 0.13),
        Point::new(0.7, 1.),
        Point::new(0.02, 1.),
    ] {
        for level in [-24., -10., -2., 0., 3., 27.] {
            let a = shape(0., 0., 250., 120., 18., 3.6);
            let extent_a = support(Point::new(125., 60.), 18., 3.6, level, normal);
            let extent_b = support(Point::new(42., 31.), 29., 2.15, level, normal);
            let b = shape(
                extent_a.x + extent_b.x,
                extent_a.y + extent_b.y,
                84.,
                62.,
                29.,
                2.15,
            );
            near(contour_gap(a, b), 2. * level);
            near(contour_gap(b, a), 2. * level);
        }
    }
}

#[test]
fn drag_hysteresis_and_direct_dock_coupling_have_distinct_thresholds() {
    assert_eq!((k_meta(6.), k_meta(7.75), k_meta(9.5)), (14., 7., 0.));
    assert_eq!(
        (k_attach(-24.), k_attach(-16.), k_attach(-8.)),
        (0., 10., 20.)
    );
    assert_eq!(smooth_min(3., 3., k_attach(6.)), -2.);
    assert_eq!(smooth_min(6., 6., 24.), 0.);
    assert_eq!(smooth_min(2., 5., 0.), 2.);
    let mut connected = false;
    for (gap, expected_connection, target) in [
        (13., false, 0.),
        (6.5, true, 24.),
        (11.999, true, 24.),
        (12., false, 0.),
        (9.5, false, 0.),
        (-8., true, 24.),
        (-16., true, 12.),
        (-24., true, 0.),
    ] {
        near(stretch(gap, &mut connected), target);
        assert_eq!(connected, expected_connection);
    }
}

fn viewport() -> Viewport {
    let work = Rect::new(0., 0., 800., 600.);
    Viewport {
        monitor: work,
        work,
    }
}

#[test]
fn placement_projects_the_entire_capsule_out_of_the_dock_and_into_the_work_area() {
    let v = viewport();
    let size = Size::new(168., 34.);
    assert_eq!(v.dock_zone(), Rect::new(222., -8., 356., 66.));
    for (input, expected) in [
        (Point::new(-20., -30.), Point::new(92., 25.)),
        (Point::new(900., 700.), Point::new(708., 575.)),
        (Point::new(400., 59.), Point::new(400., 75.)),
        (Point::new(200., 300.), Point::new(200., 300.)),
    ] {
        assert_eq!(clamp_placement(v, input, size, &[]), Some(expected));
    }
    assert_eq!(
        clamp_placement(v, v.dock(), Size::new(800., 34.), &[]),
        None
    );
    let v = Viewport {
        monitor: Rect::new(-830., -40., 830., 640.),
        work: Rect::new(-830., 0., 830., 600.),
    };
    let p = Point::new(-207.5, 300.);
    assert_eq!(v.placement(p), Placement::clamped(0.75, 0.5));
    assert_eq!(v.restore(v.placement(p)), p);
}

#[test]
fn placement_uses_the_nearest_feasible_intersection_of_two_rounded_boundaries() {
    let size = Size::new(168., 34.);
    let wanted = Point::new(400., 300.);
    let obstacles = [240., 560.].map(|x| Rect::around(Point::new(x, 300.), size));
    // The forbidden center regions have 134 DIP half-spines and 50 DIP end caps.
    // Their intersecting arcs are the nearest points satisfying both constraints.
    for order in [obstacles, [obstacles[1], obstacles[0]]] {
        let result = clamp_placement(viewport(), wanted, size, &order).unwrap();
        near(result.x, 400.);
        near(
            result.distance(wanted),
            (50.0f32.powi(2) - 26.0f32.powi(2)).sqrt(),
        );
        for rect in order {
            near(
                contour_gap(
                    Contour::new(Rect::around(result, size), 17., 2.),
                    Contour::new(rect, 17., 2.),
                ),
                16.,
            );
        }
        assert_eq!(
            clamp_placement(viewport(), result, size, &order),
            Some(result)
        );
    }
}

#[test]
fn attachment_flips_clamps_and_keeps_absorbed_top_edges() {
    let v = viewport();
    let size = Size::new(380., 144.);
    assert_eq!(
        v.expanded_rect(Rect::new(0., 8., 34., 34.), size, false),
        Rect::new(8., 48., 380., 144.)
    );
    assert_eq!(
        v.expanded_rect(Rect::new(748., 510., 34., 34.), size, false),
        Rect::new(412., 360., 380., 144.)
    );
    assert_eq!(
        v.expanded_rect(Rect::new(300., 240., 100., 34.), size, true),
        Rect::new(160., 240., 380., 144.)
    );
    let parked = Rect::new(300., 240., 100., 34.);
    let dock = Rect::new(300., 8., 100., 34.);
    assert_eq!(bleed_bounds(parked, 0.), parked.outset(48.));
    assert_eq!(bleed_bounds(dock, 0.), Rect::new(252., 0., 196., 90.));
    assert_eq!(bucket_pixels(128., 1.5), 192);
    assert_eq!(bucket_pixels(128.01, 1.5), 256);
}

#[test]
fn frames_partition_all_blobs_and_only_couple_eligible_pairs() {
    let viewport = Viewport {
        monitor: Rect::new(0., 0., 1920., 1080.),
        work: Rect::new(0., 0., 1920., 1040.),
    };
    let mut stage = Stage::new(viewport, false, Monospace);
    for i in 0..14 {
        let id = ActivityId::new("qa", &i.to_string());
        if i < 12 {
            let p = Point::new(150. + (i % 4) as f32 * 490., 200. + (i / 4) as f32 * 280.);
            stage.handle(
                Input::Restore(id.clone(), viewport.placement(p)),
                Duration::ZERO,
            );
        }
        let snapshot = ActivitySnapshot {
            id,
            channel: "default".into(),
            priority: 1,
            accent: None,
            views: ActivityViews::default(),
        };
        stage.handle(
            Input::Command(HostCommand::Upsert(Box::new(snapshot))),
            Duration::ZERO,
        );
    }
    let mut observed_bridge = false;
    for tick in 1..=1200 {
        let now = Duration::from_secs_f64(f64::from(tick) / 240.);
        stage.advance(1. / 240., now);
        let frame = stage.frame();
        let mut assigned = vec![false; frame.blobs.len()];
        for cluster in &frame.clusters {
            let indices = cluster.blobs();
            assert!((1..=8).contains(&indices.len()));
            assert!(indices.windows(2).all(|pair| pair[0] < pair[1]));
            let union = indices
                .iter()
                .map(|&i| {
                    assert!(!std::mem::replace(&mut assigned[i], true));
                    frame.blobs[i].contour.rect()
                })
                .reduce(Rect::union)
                .unwrap();
            let expected = bleed_bounds(union, viewport.monitor.y);
            near(cluster.bounds.x, expected.x);
            near(cluster.bounds.y, expected.y);
            near(cluster.bounds.width, expected.width);
            near(cluster.bounds.height, expected.height);
            for link in cluster.couplings() {
                observed_bridge |= link.k > 0.;
                let (a, b): (u8, u8) = (link.a, link.b);
                assert!(link.k >= 0. && a < b && usize::from(b) < indices.len());
                let ids = [a, b].map(|local| &frame.blobs[indices[usize::from(local)]].id);
                assert!(
                    ids.iter()
                        .any(|id| matches!(id, BlobId::Anchor(Anchor::Primary | Anchor::Minimal)))
                );
            }
        }
        assert!(assigned.into_iter().all(|b| b));
    }
    assert!(observed_bridge && stage.is_settled());
    let frame = stage.frame();
    assert_eq!((frame.blobs.len(), frame.clusters.len()), (14, 13));
    assert!(frame.clusters.iter().all(|c| c.couplings().is_empty()));
    assert!(frame.clusters.iter().any(|c| c.blobs().len() == 2));
    assert_eq!(stage.next_deadline(), None);
}

#[test]
fn sixteen_detached_blobs_move_together_and_idle_presents_stay_at_zero() {
    let monitor = Rect::new(0., 0., 1920., 1080.); // DIP for 4K at 200%.
    let viewport = Viewport {
        monitor,
        work: Rect::new(0., 0., 1920., 1040.),
    };
    let mut stage = Stage::new(viewport, false, Monospace);
    for i in 0..16 {
        let id = ActivityId::new("qa", &i.to_string());
        let placement =
            Placement::clamped(0.1 + (i % 4) as f32 * 0.25, 0.17 + (i / 4) as f32 * 0.21);
        stage.handle(Input::Restore(id.clone(), placement), Duration::ZERO);
        let views = ActivityViews {
            compact_leading: Some(View::hstack(
                6.,
                vec![
                    View::symbol("Clock"),
                    View::text("13:59", TextStyle::Metric),
                ],
            )),
            compact_trailing: Some(View::ring(0.5, None)),
            ..ActivityViews::default()
        };
        let snapshot = ActivitySnapshot {
            id,
            channel: "default".into(),
            priority: 1,
            accent: None,
            views,
        };
        stage.handle(
            Input::Command(HostCommand::Upsert(Box::new(snapshot))),
            Duration::ZERO,
        );
    }
    let dt = 1. / 240.;
    let mut ticks = 0;
    let now = |tick| Duration::from_secs_f64(f64::from(tick) / 240.);
    while !stage.is_settled() {
        ticks += 1;
        assert!(ticks < 4800);
        stage.advance(dt, now(ticks));
    }
    let centers = |s: &Stage<Monospace>| {
        s.frame()
            .blobs
            .iter()
            .filter_map(|b| match &b.id {
                BlobId::Anchor(Anchor::Detached(id)) => Some((id.clone(), b.contour.center)),
                _ => None,
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before = centers(&stage);
    assert_eq!(before.len(), 16);
    let smaller = Viewport {
        monitor,
        work: Rect::new(0., 0., 1800., 980.),
    };
    let mut samples = Vec::new();
    for v in [smaller, viewport, smaller, viewport] {
        stage.handle(Input::Viewport(v), now(ticks));
        let target_placement = before[&ActivityId::new("qa", "0")];
        while !stage.is_settled() {
            ticks += 1;
            assert!(ticks < 9600);
            let start = Instant::now();
            let dirty = stage.advance(dt, now(ticks));
            let mut draws = 0;
            stage.draw_commands(|cmd| {
                std::hint::black_box(cmd);
                draws += 1;
            });
            samples.push(start.elapsed());
            assert!(dirty && draws == 48);
            if samples.len() == 1 {
                let moving = centers(&stage);
                assert!(before.iter().all(|(id, center)| moving[id] != *center));
            }
        }
        if v == viewport {
            assert_eq!(
                centers(&stage)[&ActivityId::new("qa", "0")],
                target_placement
            );
        }
    }
    assert!(samples.len() > 100);
    assert_eq!(stage.next_deadline(), None);
    let asleep_at = now(ticks);
    let idle_frames = (1..=600)
        .filter(|&s| stage.advance(dt, asleep_at + Duration::from_secs(s)))
        .count();
    assert_eq!(idle_frames, 0);
    samples.sort_unstable();
    let p99 = samples[(samples.len() * 99).div_ceil(100) - 1];
    eprintln!(
        "Detached=16, draws/frame=48, frequency=240 Hz, moving frames={}, advance+draw p99={p99:?}, frames in 600s simulated idle={idle_frames}",
        samples.len()
    );
}

#[test]
fn two_rounded_obstacles_keep_their_nearest_intersection_at_4k_coordinates() {
    let monitor = Rect::new(0., 0., 3840., 2160.);
    let v = Viewport {
        monitor,
        work: monitor,
    };
    let size = Size::new(168., 34.);
    for i in 0..40 {
        let middle = Point::new(3000.2 + i as f32 * 13.7, 1671.1 + i as f32 * 1.7);
        let x = 20.5 + 0.47 * i as f32;
        let y = 3.3 + 0.04 * i as f32;
        let obstacles = [-1., 1.].map(|s| {
            Rect::around(
                Point::new(middle.x + s * (134. + x), middle.y + s * y),
                size,
            )
        });
        // Radius 50 at the ends of the two 134 DIP half-spines, tilted center line.
        let half = x.hypot(y);
        let height = (50. * 50. - half * half).sqrt();
        let expected = Point::new(middle.x + height * y / half, middle.y - height * x / half);
        let wanted = Point::new(middle.x, middle.y - 0.5);
        let actual = clamp_placement(v, wanted, size, &obstacles).unwrap();
        near(actual.distance(expected), 0.);
        for obstacle in obstacles {
            near(
                contour_gap(
                    Contour::new(Rect::around(actual, size), 17., 2.),
                    Contour::new(obstacle, 17., 2.),
                ),
                16.,
            );
        }
    }
}

struct GeometryHost {
    stage: Stage<Monospace>,
    now: Duration,
}

impl GeometryHost {
    fn new() -> Self {
        Self {
            stage: Stage::new(viewport(), false, Monospace),
            now: Duration::ZERO,
        }
    }
    fn handle(&mut self, input: Input) {
        self.stage.handle(input, self.now);
    }
    fn step(&mut self, ms: u64) {
        let elapsed = Duration::from_millis(ms);
        self.now += elapsed;
        self.stage.advance(elapsed.as_secs_f32(), self.now);
    }
    fn settle(&mut self) {
        for _ in 0..250 {
            self.step(5);
        }
        assert!(self.stage.is_settled());
    }
    fn publish(&mut self, id: &ActivityId, value: f32) {
        self.handle(Input::Command(HostCommand::Upsert(Box::new(
            ActivitySnapshot {
                id: id.clone(),
                priority: 10,
                channel: "default".into(),
                accent: None,
                views: ActivityViews {
                    compact_leading: Some(View::progress(value, None).key("progress")),
                    minimal: Some(View::symbol("Play")),
                    expanded: ExpandedViews {
                        center: Some(View::text("expanded", TextStyle::Title)),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            },
        ))));
    }
    fn blob(&self, id: &BlobId) -> &SceneBlob {
        self.stage
            .frame()
            .blobs
            .iter()
            .find(|b| &b.id == id)
            .unwrap()
    }
    fn bridge(&self, id: &BlobId) -> Option<f32> {
        let frame = self.stage.frame();
        for cluster in &frame.clusters {
            for link in cluster.couplings() {
                let [a, b] =
                    [link.a, link.b].map(|n| &frame.blobs[cluster.blobs()[usize::from(n)]].id);
                if (a == id && b == &BlobId::Anchor(Anchor::Primary))
                    || (b == id && a == &BlobId::Anchor(Anchor::Primary))
                {
                    return Some(link.k);
                }
            }
        }
        None
    }
    fn approach(&mut self) -> (ActivityId, BlobId, Point) {
        let id = ActivityId::new("qa", "dragged");
        let detached = BlobId::Anchor(Anchor::Detached(id.clone()));
        self.handle(Input::Restore(id.clone(), Placement::clamped(0.5, 0.6)));
        self.publish(&id, 0.5);
        self.settle();
        self.handle(Input::Down(self.blob(&detached).contour.center));
        // From outside the Dock, stop within the 6.5 DIP reattachment gap.
        let near = Point::new(viewport().dock().x, 55.);
        self.handle(Input::Move(near));
        self.settle();
        assert!(self.stage.capturing());
        assert!((self.bridge(&detached).unwrap() - 24.).abs() < 0.002);
        (id, detached, near)
    }
}

#[test]
fn rejoining_the_dock_retains_the_coupled_contours_while_the_blob_flies_home() {
    let mut h = GeometryHost::new();
    let (id, detached, near) = h.approach();
    let before = h.blob(&detached).contour.center;
    h.handle(Input::Up(near));
    let events: Vec<_> = h.stage.drain_events().collect();
    assert!(events.contains(&StageEvent::Placement(id, None)));
    for _ in 0..5 {
        h.step(4);
        assert!(h.bridge(&detached).is_some_and(|k| k > 0.));
    }
    assert!(h.blob(&detached).contour.center.y < before.y);
    h.settle();
    assert!(h.stage.frame().blobs.iter().all(|b| b.id != detached));
}

#[test]
fn dragging_a_stretched_bridge_back_to_deep_overlap_keeps_a_nonnegative_union_edge() {
    let mut h = GeometryHost::new();
    let (_, lifted, _) = h.approach();
    h.handle(Input::Move(viewport().dock()));
    for _ in 0..750 {
        h.step(1);
        let k = h
            .bridge(&lifted)
            .expect("held Blob stays connected to the Dock");
        assert!(k >= 0., "negative union width during spring overshoot: {k}");
    }
    assert_eq!(h.bridge(&lifted), Some(0.));
}

#[test]
fn breaking_the_bridge_keeps_the_residual_coupling_after_release() {
    let mut h = GeometryHost::new();
    let (id, detached, contact) = h.approach();
    h.handle(Input::Move(Point::new(contact.x, 190.)));
    let mut crossed = false;
    for _ in 0..120 {
        h.step(1);
        let primary = h.blob(&BlobId::Anchor(Anchor::Primary)).contour;
        if contour_gap(primary, h.blob(&detached).contour) >= 12. {
            crossed = true;
            break;
        }
    }
    assert!(crossed);
    let before = h.bridge(&detached).unwrap();
    h.handle(Input::CaptureLost);
    assert!(
        h.stage
            .drain_events()
            .any(|e| matches!(e,StageEvent::Placement(who,Some(_)) if who == id))
    );
    near(h.bridge(&detached).unwrap(), before);
    h.step(20);
    assert!(h.bridge(&detached).is_some_and(|k| k > 0. && k < before));
    h.settle();
    assert!(h.bridge(&detached).is_none());
}

#[test]
fn dirty_and_settled_and_drawing_belong_to_each_individual_cluster() {
    let mut h = GeometryHost::new();
    let a = ActivityId::new("qa", "left");
    let b = ActivityId::new("qa", "right");
    for (id, x) in [(&a, 0.25), (&b, 0.75)] {
        h.handle(Input::Restore(id.clone(), Placement::clamped(x, 0.5)));
        h.publish(id, 0.0);
    }
    h.settle();
    h.publish(&a, 1.);
    let mut previous = 0.;
    let mut animated = false;
    for _ in 0..220 {
        h.step(5);
        let frame = h.stage.frame();
        let mut total_draws = 0;
        for cluster in &frame.clusters {
            let mut sampled = None;
            h.stage.draw_cluster(cluster, |cmd| {
                assert!(
                    cluster
                        .blobs()
                        .iter()
                        .any(|&i| &frame.blobs[i].id == cmd.blob)
                );
                assert!(sampled.is_none(), "one progress per Detached Blob");
                sampled = Some((cmd.owner.clone(), cmd.progress.unwrap()));
                total_draws += 1;
            });
            if let Some((owner, value)) = sampled
                && owner == island_core::arbiter::Owner::Activity(a.clone())
            {
                if value != previous {
                    assert!(cluster.dirty);
                }
                if value > 0. && value < 1. {
                    animated = true;
                    assert!(!cluster.settled);
                }
                previous = value;
            } else {
                assert!(
                    cluster.settled && !cluster.dirty,
                    "unchanged Dock or Detached surface"
                );
            }
        }
        let mut global = 0;
        h.stage.draw_commands(|_| global += 1);
        assert_eq!((total_draws, global), (2, 2));
    }
    assert!(animated && previous == 1. && h.stage.is_settled());
}

#[test]
fn full_dock_cluster_handles_releases_during_an_expansion_and_four_restores() {
    let mut h = GeometryHost::new();
    h.publish(&ActivityId::new("qa", "one"), 0.5);
    h.publish(&ActivityId::new("qa", "two"), 0.5);
    let spare_id = ActivityId::new("qa", "next-drag");
    let spare = BlobId::Anchor(Anchor::Detached(spare_id.clone()));
    h.handle(Input::Restore(
        spare_id.clone(),
        viewport().placement(Point::new(428., 75.)),
    ));
    h.publish(&spare_id, 0.5);
    let id = ActivityId::new("qa", "held");
    let held = BlobId::Anchor(Anchor::Detached(id.clone()));
    h.handle(Input::Restore(id.clone(), Placement::clamped(0.5, 0.7)));
    h.publish(&id, 0.5);
    h.settle();
    h.handle(Input::Down(h.blob(&held).contour.center));
    let home = Point::new(378., 60.);
    h.handle(Input::Move(home));
    h.settle();
    assert!(h.stage.capturing() && h.bridge(&held).unwrap() > 0.);
    for (i, (x, y)) in [
        (0.18, 0.5),
        (0.47, 0.5),
        (0.75, 0.5),
        (0.51, 0.7),
        (0.20, 0.75),
    ]
    .into_iter()
    .enumerate()
    {
        let restored = ActivityId::new("qa", &format!("restore{i}"));
        h.handle(Input::Restore(restored.clone(), Placement::clamped(x, y)));
        h.publish(&restored, 0.5);
    }
    h.handle(Input::Command(HostCommand::Alert(Box::new(
        island_core::activity::AlertSnapshot::new(
            ActivityId::new("qa", "banner"),
            ActivityViews::default(),
        ),
    ))));
    let mut full = false;
    for _ in 0..400 {
        h.step(2);
        let frame = h.stage.frame();
        let mut visited = vec![false; frame.blobs.len()];
        for c in &frame.clusters {
            assert!(c.blobs().len() <= 8);
            for &i in c.blobs() {
                assert!(!std::mem::replace(&mut visited[i], true));
            }
            for link in c.couplings() {
                assert!(link.a < link.b && usize::from(link.b) < c.blobs().len() && link.k >= 0.);
            }
        }
        assert!(visited.iter().all(|seen| *seen));
        if let (Some(anchor), Some(expanded)) = (
            frame
                .blobs
                .iter()
                .position(|b| b.id == BlobId::Anchor(Anchor::Primary)),
            frame
                .blobs
                .iter()
                .position(|b| b.id == BlobId::Expanded(Anchor::Primary)),
        ) {
            assert!(
                frame
                    .clusters
                    .iter()
                    .any(|c| c.blobs().contains(&anchor) && c.blobs().contains(&expanded)),
                "the live expansion must share its anchor's surface"
            );
        }
        if !full && frame.clusters.iter().any(|c| c.blobs().len() == 8) {
            full = true;
            h.handle(Input::Up(home));
            assert!(h.bridge(&held).is_some_and(|k| k > 0.));
            // Pick up another already parked Blob while the previous one still
            // flies home and all four restoration springs are in flight.
            let center = h.blob(&spare).contour.center;
            h.handle(Input::Down(center));
            h.handle(Input::Move(Point::new(home.x, 47.)));
            assert!(h.stage.capturing());
        }
    }
    assert!(
        full,
        "expected two Dock Blobs, expansion, four restores and one drag"
    );
}
