use island_core::{
    Stage,
    activity::{ActivityId, ActivitySnapshot, ActivityViews, HostCommand, Placement},
    geometry::{
        Contour, Point, Viewport, bleed_bounds, bucket_pixels, contour_gap, k_attach, k_meta,
        smooth_min, stretch,
    },
    layout::Monospace,
    placement::clamp_placement,
    scene::{Anchor, BlobId},
    stage::Input,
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
            assert_eq!(cluster.bounds, bleed_bounds(union, viewport.monitor.y));
            for link in cluster.couplings() {
                observed_bridge = true;
                assert!(link.k > 0. && indices.contains(&link.a) && indices.contains(&link.b));
                let ids = [&frame.blobs[link.a].id, &frame.blobs[link.b].id];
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
