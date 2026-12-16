use super::*;
use island_core::{
    DockEdge, DockPosition, MinimalThreshold,
    activity::Presentation,
    stage::{MenuAction, NavigationKey},
};

fn dock_drop(h: &mut Host) -> (DockEdge, u16) {
    let mut events = h.stage.drain_events();
    let Some(StageEvent::Menu(MenuAction::DockPosition(DockPosition::Custom { edge, offset }))) =
        events.next()
    else {
        panic!("Dock 松手应保存边和比例");
    };
    assert!(events.next().is_none());
    (edge, offset)
}

fn vertical(name: &str, priority: u8) -> ActivitySnapshot {
    let mut s = snapshot(name, priority);
    s.views.compact_vertical = Some(View::vstack(
        4.,
        vec![
            View::symbol("Timer").key("timer"),
            View::text("25", TextStyle::Metric),
        ],
    ));
    s
}

fn short_side() -> Host {
    let mut h = Host::new(true);
    let work = Rect::new(0., 0., 800., 240.);
    h.input(Input::Viewport(Viewport {
        monitor: work,
        work,
    }));
    h.input(Input::DockPosition(DockPosition::RightCenter));
    h
}

#[test]
fn side_overflow_stays_reachable_when_focus_leaves_the_expanded_slot() {
    let mut h = short_side();
    for (name, priority) in [("first", 3), ("second", 2), ("last", 1)] {
        let mut s = snapshot(name, priority);
        s.views.compact_vertical = Some(View::symbol("Timer").frame(None, Some(128.)));
        s.views.minimal = None;
        h.upsert(s);
    }
    h.ticks(180);
    h.click(h.segment_center("first"));
    h.ticks(180);
    h.input(Input::Wheel {
        point: h.segment_center("first"),
        delta: 120,
    });
    h.ticks(180);
    let more = h.stage.segments(&DOCK).last().unwrap();
    assert_eq!(more.kind, SegmentKind::Overflow(1));
    let dock = h.blob(&DOCK).contour.rect();
    assert!(dock.y >= 48. && dock.bottom() <= 232., "{dock:?}");
    assert_eq!(
        h.stage
            .hit_test(more.rect.midpoint())
            .unwrap()
            .owner
            .as_ref(),
        Some(more.owner)
    );
}

#[test]
fn xl_reflows_after_tearing_off_a_side_dock_and_returning_without_an_upsert() {
    let mut h = short_side();
    let mut s = vertical("timer", 1);
    s.views.expanded.size = island_core::activity::ExpandedSize::Xl;
    h.upsert(s);
    let open = |h: &mut Host| {
        h.ticks(180);
        h.click(h.segment_center("timer"));
        h.ticks(180);
        h.blob(&BlobId::Expanded(h.anchor("timer"))).contour.rect()
    };
    near(open(&mut h).height, 224.);
    h.input(Input::OutsideDown);
    h.ticks(180);
    h.input(left_down(h.segment_center("timer")));
    h.input(Input::Up(Point::new(400., 120.)));
    let card = open(&mut h);
    near(card.height, 184.);
    near(
        h.detached().next().unwrap().contour.rect().y,
        card.bottom() + 6.,
    );
    h.input(Input::ReturnMembers(vec![id("timer")]));
    near(open(&mut h).height, 224.);
}

#[test]
fn side_fallback_readout_and_expansion_keep_the_other_slots_still() {
    for (pos, reduced) in [
        (DockPosition::LeftCenter, false),
        (DockPosition::RightCenter, true),
    ] {
        let mut h = Host::new(reduced);
        h.input(Input::DockPosition(pos));
        h.upsert(vertical("timer", 3));
        h.upsert(snapshot("minimal", 2));
        let mut icon = snapshot("icon", 1);
        icon.views.minimal = None;
        icon.views.plugin_icon = Some(View::symbol("Music").key("plugin"));
        h.upsert(icon);
        h.ticks(180);
        let dock = h.blob(&DOCK).contour.rect();
        near(dock.width, 34.);
        let top = h.segment_center("timer");
        let mid = h.segment_center("minimal");
        let bottom = h.segment_center("icon");
        assert!(top.y < mid.y && mid.y < bottom.y);
        assert_eq!(
            h.stage.presentation(&id("timer")),
            Some(Presentation::Compact)
        );
        assert_eq!(
            h.stage.presentation(&id("icon")),
            Some(Presentation::Minimal)
        );
        let mut slots = Vec::new();
        h.stage.draw_commands(|c| slots.push(c.path.slot));
        assert!(slots.contains(&Slot::CompactVertical));
        assert_eq!(slots.iter().filter(|&&s| s == Slot::Minimal).count(), 2);
        h.input(Input::Move(mid));
        h.ticks(180);
        let readout = h.blob(&CARD).contour.rect();
        assert_eq!(
            h.stage.presentation(&id("minimal")),
            Some(Presentation::Compact)
        );
        near(readout.height, 34.);
        near(readout.midpoint().y, mid.y);
        let inward = |r: Rect| {
            if pos == DockPosition::LeftCenter {
                near(r.x, dock.right() + 6.);
            } else {
                near(r.right(), dock.x - 6.);
            }
        };
        inward(readout);
        let sign = (readout.midpoint().x - mid.x).signum();
        for i in 1..=32 {
            h.stage
                .sample_pointer(Some(Point::new(mid.x + sign * i as f32, mid.y)), h.now);
            h.tick();
            assert_eq!(
                h.stage.reading_owner(),
                Some(&Owner::Activity(id("minimal")))
            );
        }
        h.input(Input::Move(readout.midpoint()));
        h.ticks(60);
        h.input(left_down(readout.midpoint()));
        h.upsert(vertical("timer", 3));
        h.input(Input::Up(readout.midpoint()));
        h.ticks(180);
        assert_eq!(
            h.stage.presentation(&id("minimal")),
            Some(Presentation::Expanded)
        );
        inward(h.blob(&CARD).contour.rect());
        near(h.segment_center("timer").y, top.y);
        near(h.segment_center("icon").y, bottom.y);
        assert_eq!(h.ticks(10), 0);
    }
}

#[test]
fn dock_whole_drag_saves_on_release_only_and_cancel_restores_idle() {
    let work = viewport().work;
    let mut h = Host::new(false);
    h.ticks(180);
    let start = h.center(Anchor::Dock);
    let right = Point::new(work.right() - 8., work.y + work.height * 0.35);
    h.input(Input::Down(start, Gesture::Right));
    h.input(Input::Move(right));
    h.ticks(180);
    assert!(h.stage.capturing() && h.stage.needs_escape());
    assert!(h.stage.drain_events().next().is_none());
    near(h.center(Anchor::Dock).x, work.right() - 8. - 12.);
    h.input(Input::CancelInteraction);
    h.ticks(180);
    assert!(!h.stage.capturing());
    near(h.center(Anchor::Dock).distance(start), 0.);
    for (gesture, p, edge, offset) in [
        (Gesture::Right, right, DockEdge::Right, 3500),
        (
            Gesture::AltLeft,
            Point::new(start.x, work.bottom() - 180.),
            DockEdge::Bottom,
            5000,
        ),
    ] {
        h.input(Input::Down(h.center(Anchor::Dock), gesture));
        h.input(Input::Up(p));
        h.ticks(180);
        assert!(!h.stage.menu_open());
        assert_eq!(dock_drop(&mut h), (edge, offset));
        assert_eq!(h.detached().count(), 0);
    }
}

#[test]
fn releasing_near_a_corner_keeps_only_the_eight_dip_switch_margin() {
    let work = viewport().work;
    for (x, expected) in [(34., DockEdge::Left), (39., DockEdge::Top)] {
        let mut h = Host::new(true);
        h.input(Input::DockPosition(DockPosition::LeftCenter));
        h.ticks(180);
        h.input(Input::Down(h.center(Anchor::Dock), Gesture::Right));
        h.input(Input::Up(Point::new(work.x + x, work.y + 26.)));
        assert_eq!(dock_drop(&mut h).0, expected);
    }
}

#[test]
fn a_full_edge_falls_back_to_free_parking_instead_of_merging() {
    let mut h = Host::new(true);
    let work = Rect::new(0., 0., 800., 192.);
    h.input(Input::Viewport(Viewport {
        monitor: work,
        work,
    }));
    // 两条 52 DIP 胶囊之间还剩 72 DIP：松手时两侧净距 10，不融合也放不下。
    for (name, fy) in [("upper", 0.), ("lower", 1.)] {
        h.input(restore(
            id(name),
            Placement {
                edge: Some(DockEdge::Left),
                ..Placement::clamped(0., fy)
            },
        ));
        h.upsert(snapshot(name, 1));
    }
    h.input(restore(id("moving"), Placement::clamped(0.5, 0.5)));
    h.upsert(snapshot("moving", 1));
    h.ticks(240);
    h.input(left_down(h.segment_center("moving")));
    h.input(Input::Up(Point::new(10., 96.)));
    h.ticks(180);
    assert_eq!(h.detached().count(), 3);
    let rect = h.blob(&BlobId::Anchor(h.anchor("moving"))).contour.rect();
    near(rect.height, 34.);
    assert!(matches!(
        h.stage.drain_events().next(),
        Some(StageEvent::Placements(groups)) if groups.iter()
            .any(|g| g.members == [id("moving")] && g.placement.edge.is_none())
    ));
}

#[test]
fn dock_drag_uses_pointer_screen_for_snap_and_keeps_monitor_policy() {
    let mut h = Host::new(false);
    let (a, b) = (viewport(), small_monitor());
    h.stage.set_desktop(a, [(1, a), (2, b)], h.now);
    h.ticks(180);
    let point = Point::new(b.work.x + 3., b.work.y + b.work.height * 0.35);
    h.input(Input::Down(h.center(Anchor::Dock), Gesture::Right));
    h.input(Input::Move(point));
    assert!(
        b.work
            .contains(h.center(Anchor::Dock).x, h.center(Anchor::Dock).y)
    );
    h.input(Input::Up(point));
    near(h.center(Anchor::Dock).x, a.work.x + 20.);
    near(h.center(Anchor::Dock).y, a.work.y + a.work.height * 0.35);
    assert_eq!(dock_drop(&mut h), (DockEdge::Left, 3500));
}

#[test]
fn side_minimal_and_icon_survive_tearing_while_the_bridge_is_connected() {
    let mut icon = snapshot("item", 1);
    icon.views.minimal = None;
    icon.views.plugin_icon = Some(View::symbol("Clock"));
    for (s, x) in [(icon, 41.), (vertical("item", 1), 30.)] {
        let mut h = Host::new(true);
        h.input(Input::DockPosition(DockPosition::LeftCenter));
        h.input(Input::MinimalThreshold(MinimalThreshold::fixed(5).unwrap()));
        h.upsert(s);
        h.upsert(snapshot("resident", 2));
        h.ticks(180);
        assert_eq!(h.segment("item").kind, SegmentKind::Minimal);
        let p = h.segment_center("item");
        h.input(left_down(p));
        h.input(Input::Move(Point::new(viewport().work.x + x, p.y)));
        h.ticks(180);
        let mut found = false;
        h.stage.draw_commands(|cmd| {
            found |= cmd.owner == &Owner::Activity(id("item")) && cmd.path.slot == Slot::Minimal;
        });
        assert!(found, "{x}");
    }
}

#[test]
fn fast_tear_out_does_not_reuse_the_source_bridge_and_avoids_dock_along_the_edge() {
    let mut h = Host::new(true);
    h.upsert(snapshot("resident", 2));
    h.upsert(snapshot("fast", 1));
    h.ticks(180);
    let work = viewport().work;
    h.input(left_down(h.segment_center("fast")));
    h.input(Input::Up(Point::new(work.x + 4., work.midpoint().y)));
    h.ticks(180);
    let parked = h.anchor("fast");
    assert!(matches!(parked, Anchor::Detached(_)));
    near(h.center(parked).x, work.x + 25.);
    h.input(Input::DockPosition(DockPosition::LeftCenter));
    h.ticks(180);
    near(h.center(parked).x, work.x + 25.);
    assert!((h.center(parked).y - work.midpoint().y).abs() >= 68.);
    h.input(Input::DockPosition(DockPosition::TopCenter));
    h.ticks(180);
    near(h.center(parked).y, work.midpoint().y);
}

#[test]
fn detached_snap_hysteresis_restore_and_merge_along_target_y() {
    let mut h = Host::new(true);
    let work = viewport().work;
    let members = [("first", 3), ("last", 2), ("free", 1)];
    for (name, priority) in members {
        h.upsert(snapshot(name, priority));
    }
    h.ticks(180);
    let edge = |x| Point::new(work.x + x, work.midpoint().y);
    h.input(left_down(h.segment_center("free")));
    for (distance, side) in [
        (25., false),
        (24., true),
        (40., true),
        (41., false),
        (10., true),
    ] {
        h.input(Input::Move(edge(distance)));
        h.ticks(180);
        let r = h.detached().next().unwrap().contour.rect();
        if side {
            near(r.width, 34.);
            near(r.height, 52.);
            near(r.x, work.x + 8.);
        } else {
            near(r.height, 34.);
        }
    }
    h.input(Input::Up(edge(10.)));
    h.ticks(180);
    let saved = h.take_placement();
    assert_eq!(saved.placement.edge, Some(DockEdge::Left));
    near(saved.placement.fy, 0.5);
    let mut h = Host::new(false);
    h.input(Input::Restore(saved));
    h.input(Input::DockPosition(DockPosition::RightCenter));
    for (name, priority) in members {
        h.upsert(snapshot(name, priority));
    }
    h.ticks(180);
    near(h.segment_center("free").x, work.x + 25.);
    let to = h.segment_center("last");
    let p = Point::new(work.right() - 15., to.y - 6.);
    h.begin_drag(h.anchor("free"), work.midpoint());
    h.ticks(180);
    h.input(Input::Move(p));
    h.ticks(180);
    h.input(Input::Up(p));
    h.ticks(180);
    assert_eq!(h.anchor("free"), Anchor::Dock);
    assert!(h.segment_center("first").y < h.segment_center("free").y);
    assert!(h.segment_center("free").y < h.segment_center("last").y);
}

#[test]
fn height_budget_and_vertical_navigation_are_independent_of_horizontal_width() {
    let mut h = Host::new(true);
    h.input(Input::DockPosition(DockPosition::LeftCenter));
    h.input(Input::MinimalThreshold(
        MinimalThreshold::fixed(30).unwrap(),
    ));
    for (i, name) in ["a", "b", "c", "d", "e", "f", "g"].into_iter().enumerate() {
        h.upsert(vertical(name, 90 - i as u8));
    }
    h.ticks(180);
    assert_eq!(h.segment("a").kind, SegmentKind::Compact);
    assert_eq!(h.segment("g").kind, SegmentKind::Minimal);
    assert!(h.blob(&DOCK).contour.blob.height <= 300.);
    h.input(Input::BeginNavigation);
    h.input(Input::Key(NavigationKey::Down));
    h.input(Input::Key(NavigationKey::Enter));
    h.ticks(180);
    assert_eq!(h.stage.presentation(&id("b")), Some(Presentation::Expanded));
}
