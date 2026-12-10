use super::*;

fn advance_by(h: &mut Host, by: Duration) {
    h.now += by;
    h.stage.advance(by.as_secs_f32(), h.now);
}

fn primary_rect(h: &Host) -> Rect {
    h.blob(&BlobId::Anchor(Anchor::Primary)).contour.rect()
}

fn coupling(h: &Host, a: &BlobId, b: &BlobId) -> Option<f32> {
    let frame = h.stage.frame();
    for cluster in &frame.clusters {
        for pair in cluster.couplings() {
            let [left, right] =
                [pair.a, pair.b].map(|i| &frame.blobs[cluster.blobs()[usize::from(i)]].id);
            if (left == a && right == b) || (left == b && right == a) {
                return Some(pair.k);
            }
        }
    }
    None
}

fn keyed_snapshot(name: &str, priority: u8) -> ActivitySnapshot {
    let mut a = snapshot(name, priority);
    a.views.compact_leading = Some(View::text("a", TextStyle::Label).key("element"));
    a.views.minimal = Some(View::text("a", TextStyle::Label).key("element"));
    a.views.expanded.center = Some(View::text("a", TextStyle::Title).key("element"));
    a
}

fn element(h: &Host, owner: &ActivityId) -> (BlobId, Rect) {
    let mut elements = Vec::new();
    h.stage.draw_commands(|c| {
        if c.owner == &Owner::Activity(owner.clone())
            && c.node == &NodeId::Stable(Identity::Key("element".into()))
            && c.opacity > 0.
        {
            elements.push((c.blob.clone(), c.rect));
        }
    });
    assert_eq!(
        elements.len(),
        1,
        "visible migration instances for {owner:?}"
    );
    elements.pop().unwrap()
}

fn enable_prominent(h: &mut Host) {
    let mut p = PluginPolicy::default();
    p.channels.insert(
        "urgent".into(),
        ChannelPolicy::Alert {
            level: InterruptionLevel::Prominent,
            enabled: true,
        },
    );
    p.overrides.insert(
        "urgent".into(),
        ChannelOverride {
            break_fullscreen: Some(true),
            ..ChannelOverride::default()
        },
    );
    h.input(Input::Configure("test".into(), p));
}

#[test]
fn compact_waits_twenty_ms_for_idle_and_a_new_activity_cancels_that_shrink() {
    let mut h = Host::new(false);
    h.upsert(snapshot("first", 1));
    h.ticks(180);
    let original = primary_rect(&h);
    let wait = Duration::from_millis(20);
    h.input(Input::Command(HostCommand::End(id("first"))));
    assert_eq!(h.stage.next_deadline(), Some(h.now + wait));
    advance_by(&mut h, Duration::from_millis(19));
    assert_eq!(primary_rect(&h), original);
    h.upsert(snapshot("replacement", 1));
    for _ in 0..180 {
        h.tick();
        assert_eq!(primary_rect(&h), original);
    }
    h.input(Input::Command(HostCommand::End(id("replacement"))));
    assert_eq!(h.stage.next_deadline(), Some(h.now + wait));
    advance_by(&mut h, wait);
    assert_eq!(primary_rect(&h), original);
    h.tick();
    assert!(primary_rect(&h).width < original.width);
    h.ticks(180);
    assert_eq!(primary_rect(&h).width, 96.);
    assert_eq!(primary_rect(&h).height, 24.);
    assert!(h.stage.is_settled());
    assert_eq!(h.stage.next_deadline(), None);
    assert_eq!(h.ticks(180), 0);
}

#[test]
fn expanding_either_dock_anchor_leaves_its_sibling_stationary_and_uncoupled_to_expanded() {
    for (anchor, sibling) in [
        (Anchor::Primary, Anchor::Minimal),
        (Anchor::Minimal, Anchor::Primary),
    ] {
        let mut h = Host::new(false);
        h.upsert(keyed_snapshot("main", 2));
        h.upsert(keyed_snapshot("second", 1));
        h.ticks(180);
        let anchor_id = BlobId::Anchor(anchor.clone());
        let sibling_id = BlobId::Anchor(sibling);
        let expanded_id = BlobId::Expanded(anchor.clone());
        let center = h.center(anchor);
        let sibling_rect = h.blob(&sibling_id).contour.rect();
        h.click(center);
        for _ in 0..200 {
            h.tick();
            assert_eq!(h.blob(&anchor_id).contour.center, center);
            assert_eq!(h.blob(&sibling_id).contour.rect(), sibling_rect);
            assert_eq!(
                coupling(&h, &expanded_id, &sibling_id).unwrap_or_default(),
                0.
            );
        }
        let circle = h.blob(&anchor_id);
        assert!(circle.interactive);
        assert_eq!(circle.opacity, 1.);
        assert_eq!(
            (
                circle.contour.blob.width,
                circle.contour.blob.height,
                circle.contour.blob.radius
            ),
            (34., 34., 17.)
        );
        near(
            contour_gap(circle.contour, h.blob(&expanded_id).contour),
            6.,
        );
        assert_eq!(coupling(&h, &expanded_id, &anchor_id), Some(20.));
    }
}

#[test]
fn switching_anchors_collapses_the_old_blob_and_returns_each_migration_to_its_own_activity() {
    for destination in [Anchor::Minimal, Anchor::Detached(id("second"))] {
        let mut h = Host::new(false);
        let main = id("main");
        let second = id("second");
        if matches!(destination, Anchor::Detached(_)) {
            h.input(Input::Restore(second.clone(), Placement::clamped(0.8, 0.5)));
        }
        h.upsert(keyed_snapshot("main", 2));
        h.upsert(keyed_snapshot("second", 1));
        h.ticks(240);
        let compact = element(&h, &main);
        h.click(h.center(Anchor::Primary));
        h.ticks(200);
        let old = BlobId::Expanded(Anchor::Primary);
        assert_eq!(element(&h, &main).0, old);
        let initial_source = h.blob(&old).contour.rect();
        let new_source = h.blob(&BlobId::Anchor(destination.clone())).contour.rect();
        let new = BlobId::Expanded(destination);
        let before_main = element(&h, &main).1.midpoint();
        let before_second = element(&h, &second).1.midpoint();
        h.click(new_source.midpoint());
        assert_eq!(
            h.stage.arbiter().decision().expanded,
            Some(Owner::Activity(second.clone()))
        );
        assert_eq!(h.blob(&new).contour.rect(), new_source);
        assert!(!h.blob(&old).interactive);
        assert!(element(&h, &main).1.midpoint().distance(before_main) < 0.01);
        assert!(element(&h, &second).1.midpoint().distance(before_second) < 0.01);
        h.ticks(3);
        assert!(h.blob(&old).contour.rect().width < initial_source.width);
        assert!(h.blob(&new).contour.rect().width > new_source.width);
        for _ in 0..200 {
            h.tick();
            element(&h, &main);
            element(&h, &second);
        }
        assert!(h.stage.frame().blobs.iter().all(|b| b.id != old));
        assert_eq!(element(&h, &main), compact);
        assert_eq!(element(&h, &second).0, new);
    }
}

#[test]
fn dock_alerts_keep_a_short_resident_in_full_compact_and_prominent_does_not_restore_user_expansion()
{
    for channel in ["alert", "urgent"] {
        let mut h = Host::new(false);
        enable_prominent(&mut h);
        h.upsert(keyed_snapshot("short", 1));
        h.ticks(180);
        let compact = primary_rect(&h);
        assert_eq!(compact.width, 168.);
        if channel == "urgent" {
            h.click(compact.midpoint());
            h.ticks(180);
            assert!(
                h.stage
                    .frame()
                    .blobs
                    .iter()
                    .all(|b| b.id != BlobId::Anchor(Anchor::Primary))
            );
        }
        h.input(alert("incoming", channel));
        for _ in 0..180 {
            h.tick();
            if channel == "alert" {
                assert_eq!(primary_rect(&h), compact);
            }
        }
        let anchor = h.blob(&BlobId::Anchor(Anchor::Primary));
        assert_eq!(anchor.contour.rect(), compact);
        assert!(anchor.interactive);
        assert_eq!(anchor.opacity, 1.);
        assert_eq!(anchor.owner, Some(Owner::Activity(id("short"))));
        near(
            contour_gap(
                anchor.contour,
                h.blob(&BlobId::Expanded(Anchor::Primary)).contour,
            ),
            6.,
        );
        h.click(anchor.contour.center);
        assert!(h.stage.arbiter().decision().expanded.is_none());
        h.ticks(180);
        assert!(h.stage.arbiter().decision().expanded.is_none());
        assert_eq!(
            h.stage.drain_events().collect::<Vec<_>>(),
            [StageEvent::AlertEnded(id("incoming"), AlertEndReason::User)]
        );
    }
}

#[test]
fn clicking_another_blob_queues_the_banner_with_remaining_stay_then_its_anchor_dismisses_it() {
    let mut h = Host::new(true);
    h.upsert(snapshot("main", 2));
    h.upsert(snapshot("second", 1));
    h.ticks(180);
    h.input(alert("first", "alert"));
    h.input(alert("other", "alert"));
    h.ticks(100);
    let remaining = h.stage.arbiter().next_deadline().unwrap() - h.now;
    h.click(h.center(Anchor::Minimal));
    assert_eq!(
        h.stage.arbiter().decision().expanded,
        Some(Owner::Activity(id("second")))
    );
    assert!(h.stage.drain_events().next().is_none());
    h.ticks(180);
    h.input(Input::OutsideDown);
    assert_eq!(
        h.stage.arbiter().decision().expanded,
        Some(Owner::Alert(id("first")))
    );
    assert_eq!(h.stage.arbiter().next_deadline(), Some(h.now + remaining));
    h.ticks(100);
    h.click(h.center(Anchor::Primary));
    assert_eq!(
        h.stage.arbiter().decision().expanded,
        Some(Owner::Alert(id("other")))
    );
    assert_eq!(
        h.stage.drain_events().collect::<Vec<_>>(),
        [StageEvent::AlertEnded(id("first"), AlertEndReason::User)]
    );
}

fn assert_fullscreen_frame(h: &Host, active: &ActivityId) {
    assert_eq!(
        h.stage.arbiter().decision().expanded,
        Some(Owner::Alert(active.clone()))
    );
    for b in &h.stage.frame().blobs {
        assert!(
            matches!(
                b.id,
                BlobId::Anchor(Anchor::Primary) | BlobId::Expanded(Anchor::Primary)
            ),
            "unexpected fullscreen Blob {:?} at {:?}",
            b.id,
            h.now
        );
        if matches!(b.id, BlobId::Expanded(_)) {
            assert_eq!(b.owner, Some(Owner::Alert(active.clone())));
        }
    }
    h.stage.draw_commands(|cmd| {
        if *cmd.blob == BlobId::Anchor(Anchor::Primary) {
            assert_eq!(*cmd.owner, Owner::Activity(id("main")));
        } else {
            assert_eq!(*cmd.blob, BlobId::Expanded(Anchor::Primary));
            assert_eq!(
                *cmd.owner,
                Owner::Alert(active.clone()),
                "old content leaked at {:?}",
                h.now
            );
        }
    });
}

#[test]
fn hidden_prominents_expose_only_the_current_content_even_across_an_interrupted_hide() {
    for originally_open in [
        None,
        Some(Anchor::Primary),
        Some(Anchor::Detached(id("parked"))),
    ] {
        let mut h = Host::new(false);
        enable_prominent(&mut h);
        h.input(Input::Restore(id("parked"), Placement::clamped(0.75, 0.6)));
        h.upsert(snapshot("parked", 1));
        h.upsert(snapshot("main", 2));
        h.ticks(240);
        let expires = originally_open.is_none();
        let queued = originally_open != Some(Anchor::Primary);
        if let Some(anchor) = originally_open {
            h.click(h.center(anchor));
            h.ticks(180);
            h.input(Input::Hidden(true));
            h.tick();
        } else {
            h.input(Input::Hidden(true));
            h.ticks(180);
        }
        h.input(alert("first", "urgent"));
        if queued {
            h.input(alert("second", "urgent"));
        }
        for _ in 0..180 {
            h.tick();
            assert_fullscreen_frame(&h, &id("first"));
        }
        assert_eq!(h.blob(&BlobId::Expanded(Anchor::Primary)).opacity, 1.);
        if expires {
            let left = h.stage.arbiter().next_deadline().unwrap() - h.now;
            advance_by(&mut h, left);
        } else {
            h.input(Input::OutsideDown);
        }
        if !queued {
            assert!(h.stage.arbiter().decision().expanded.is_none());
            h.tick();
            h.input(alert("second", "urgent"));
        }
        assert_eq!(
            h.stage.arbiter().decision().expanded,
            Some(Owner::Alert(id("second")))
        );
        for _ in 0..180 {
            h.tick();
            assert_fullscreen_frame(&h, &id("second"));
        }
        assert_eq!(h.blob(&BlobId::Expanded(Anchor::Primary)).opacity, 1.);
        h.input(Input::OutsideDown);
        h.ticks(180);
        assert!(h.stage.frame().blobs.is_empty() && h.stage.is_settled());
        assert_eq!(h.stage.next_deadline(), None);
    }
}

#[test]
fn updating_a_hidden_detached_blob_during_a_settled_prominent_preserves_its_deadline_and_placement()
{
    for reduced in [false, true] {
        let mut h = Host::new(reduced);
        enable_prominent(&mut h);
        let placement = Placement::clamped(0.25, 0.7);
        let mut parked = snapshot("parked", 1);
        let detached = BlobId::Anchor(Anchor::Detached(parked.id.clone()));
        h.input(Input::Restore(parked.id.clone(), placement));
        h.upsert(parked.clone());
        h.upsert(snapshot("main", 2));
        h.ticks(240);
        let original = h.blob(&detached).contour.center;
        let original_width = h.blob(&detached).contour.blob.width;
        assert_eq!(original, viewport().restore(placement));

        h.input(Input::Hidden(true));
        h.ticks(180);
        let active = id("prominent");
        let deadline = Some(h.now + Duration::from_secs(30));
        h.input(alert("prominent", "urgent"));
        h.ticks(240);
        assert_fullscreen_frame(&h, &active);
        assert_eq!(h.stage.frame().blobs.len(), 2);
        assert!(h.stage.is_settled());
        assert_eq!(h.stage.next_deadline(), deadline);
        assert_eq!(h.ticks(4), 0);

        let latest = "latest";
        parked.views.compact_leading =
            Some(View::text(latest, TextStyle::Label).frame(Some(132.), None));
        parked.views.compact_trailing = Some(View::symbol("Clock"));
        h.upsert(parked);
        assert!(h.stage.is_settled());
        assert_eq!(h.ticks(180), 0, "hidden snapshot update requested a frame");
        assert!(h.stage.is_settled());
        assert_fullscreen_frame(&h, &active);
        assert_eq!(h.stage.next_deadline(), deadline);
        assert_eq!(h.stage.arbiter().next_deadline(), deadline);

        h.input(Input::Hidden(false));
        h.ticks(240);
        assert_eq!(h.blob(&detached).contour.center, original);
        assert!(h.blob(&detached).contour.blob.width > original_width);
        let mut texts = Vec::new();
        h.stage.draw_commands(|cmd| {
            if cmd.blob == &detached
                && let Paint::Text(run) = cmd.paint
            {
                texts.push(run.text.content.as_ref());
            }
        });
        assert_eq!(texts, [latest]);
        assert!(
            h.stage
                .drain_events()
                .all(|e| !matches!(e, StageEvent::Placement(_, _)))
        );
    }
}

fn manual_policy() -> PluginPolicy {
    let mut p = PluginPolicy::default();
    p.channels.insert(
        "manual".into(),
        ChannelPolicy::Activity {
            resident: Residency::OnDemand,
        },
    );
    p
}

fn wheel(h: &mut Host) {
    let primary = h.center(Anchor::Primary);
    h.input(Input::Wheel {
        point: primary,
        delta: 120,
    });
}

#[test]
fn on_demand_remains_expanded_while_pointer_is_in_expanded_with_or_without_an_absorbed_anchor() {
    for absorbed in [false, true] {
        let mut h = Host::new(true);
        let mut a = if absorbed {
            keyed_snapshot("manual", 1)
        } else {
            snapshot("manual", 1)
        };
        a.channel = "manual".into();
        h.input(Input::Configure("test".into(), manual_policy()));
        h.upsert(a);
        h.click(h.center(Anchor::Primary));
        h.ticks(180);
        h.click(h.center(Anchor::Primary));
        h.ticks(180);
        assert_eq!(
            h.stage
                .frame()
                .blobs
                .iter()
                .all(|b| b.id != BlobId::Anchor(Anchor::Primary)),
            absorbed
        );
        let center = h.blob(&BlobId::Expanded(Anchor::Primary)).contour.center;
        h.input(Input::Move(center));
        h.ticks(600);
        assert_eq!(
            h.stage.arbiter().decision().primary,
            Some(Owner::Activity(id("manual")))
        );
        assert_eq!(
            h.stage.arbiter().decision().expanded,
            Some(Owner::Activity(id("manual")))
        );
        assert_eq!(h.stage.next_deadline(), None);
    }
}

#[test]
fn a_second_wheel_notch_releases_the_only_on_demand_activity_to_idle() {
    let mut h = Host::new(true);
    h.input(Input::Configure("test".into(), manual_policy()));
    let mut a = snapshot("manual", 2);
    a.channel = "manual".into();
    h.upsert(a);
    wheel(&mut h);
    assert_eq!(
        h.stage.arbiter().decision().primary,
        Some(Owner::Activity(id("manual")))
    );
    h.ticks(26);
    wheel(&mut h);
    assert!(h.stage.arbiter().decision().primary.is_none());
    h.ticks(180);
    near(primary_rect(&h).width, 96.);
}

#[test]
fn a_higher_priority_always_activity_wins_over_a_wheel_selection_on_arrival_or_policy_change() {
    for (channel, reconfigure) in [
        ("default", false),
        ("manual", false),
        ("default", true),
        ("manual", true),
    ] {
        let mut h = Host::new(true);
        h.input(Input::Configure("test".into(), manual_policy()));
        h.upsert(snapshot("initial", 70));
        let mut second = snapshot("next", 60);
        second.channel = channel.into();
        h.upsert(second);
        let fresh = ActivityId::new("other", "new");
        let mut candidate = snapshot("new", if reconfigure { 1 } else { 90 });
        candidate.id = fresh.clone();
        if reconfigure {
            h.upsert(candidate.clone());
        }
        h.ticks(180);
        wheel(&mut h);
        assert_eq!(
            h.stage.arbiter().decision().primary,
            Some(Owner::Activity(id("next")))
        );
        if reconfigure {
            h.input(Input::Configure(
                "other".into(),
                PluginPolicy {
                    priority: Some(90),
                    ..PluginPolicy::default()
                },
            ));
        } else {
            h.upsert(candidate);
        }
        assert_eq!(
            h.stage.arbiter().decision().primary,
            Some(Owner::Activity(fresh))
        );
    }
}

fn drift_click(h: &mut Host, at: Point) {
    let hit = h.stage.hit_test(at).expect("click starts inside a Blob");
    h.input(Input::Down(at));
    for dx in [2., 4., 5.] {
        let p = Point::new(at.x + dx, at.y);
        assert_eq!(h.stage.hit_test(p).as_ref(), Some(&hit));
        h.input(Input::Move(p));
        assert!(!h.stage.capturing());
    }
    h.input(Input::Up(Point::new(at.x + 5., at.y)));
}

#[test]
fn five_dip_pointer_drift_on_ineligible_drag_targets_still_clicks() {
    let mut h = Host::new(true);
    let mut p = manual_policy();
    p.channels.insert(
        "brief".into(),
        ChannelPolicy::Alert {
            level: InterruptionLevel::Peek,
            enabled: true,
        },
    );
    h.input(Input::Configure("test".into(), p));
    let mut a = snapshot("manual", 2);
    a.channel = "manual".into();
    a.views.expanded.center = Some(View::button(View::symbol("Next")).key("button"));
    h.upsert(a);
    let idle = h.center(Anchor::Primary);
    drift_click(&mut h, idle);
    assert_eq!(
        h.stage.arbiter().decision().primary,
        Some(Owner::Activity(id("manual")))
    );
    h.ticks(180);
    h.click(h.center(Anchor::Primary));
    h.ticks(180);
    let mut button = None;
    h.stage.draw_commands(|d| {
        if matches!(d.paint, Paint::Button(_)) {
            button = Some(d.rect.midpoint());
        }
    });
    drift_click(&mut h, button.expect("button is visible"));
    assert!(
        matches!(h.stage.drain_events().next(),Some(StageEvent::Click{owner:Owner::Activity(owner),..}) if owner==id("manual"))
    );
    let anchor = h.center(Anchor::Primary);
    drift_click(&mut h, anchor);
    assert!(h.stage.arbiter().decision().expanded.is_none());
    h.input(alert("peek", "brief"));
    h.ticks(80);
    let peek = h.center(Anchor::Primary);
    drift_click(&mut h, peek);
    assert_eq!(
        h.stage.drain_events().collect::<Vec<_>>(),
        [StageEvent::AlertEnded(id("peek"), AlertEndReason::User)]
    );
}

#[test]
fn leave_cancels_pending_hover_clears_active_hover_and_starts_dock_return() {
    let mut h = Host::new(false);
    let p = h.center(Anchor::Primary);
    h.input(Input::Move(p));
    assert_eq!(
        h.stage.next_deadline(),
        Some(h.now + Duration::from_millis(80))
    );
    h.input(Input::Leave);
    assert_eq!(h.stage.next_deadline(), None);
    h.ticks(180);
    near(
        h.blob(&BlobId::Anchor(Anchor::Primary)).contour.blob.hover,
        0.,
    );
    h.input(Input::Move(p));
    h.ticks(180);
    near(
        h.blob(&BlobId::Anchor(Anchor::Primary)).contour.blob.hover,
        1.,
    );
    h.input(Input::Leave);
    h.ticks(180);
    near(
        h.blob(&BlobId::Anchor(Anchor::Primary)).contour.blob.hover,
        0.,
    );
    h.input(Input::Configure("test".into(), manual_policy()));
    let mut a = snapshot("manual", 1);
    a.channel = "manual".into();
    h.upsert(a);
    h.click(h.center(Anchor::Primary));
    h.ticks(180);
    h.input(Input::Leave);
    let due = h.now + Duration::from_secs(3);
    assert_eq!(h.stage.next_deadline(), Some(due));
    h.stage.expire(due);
    assert!(h.stage.arbiter().decision().primary.is_none());
}

#[test]
fn leave_resumes_banner_stay_and_starts_exact_user_collapse_only_once() {
    let mut h = Host::new(true);
    h.upsert(snapshot("live", 1));
    h.ticks(180);
    let start = h.now;
    h.input(alert("banner", "alert"));
    h.ticks(150);
    let expanded = h.blob(&BlobId::Expanded(Anchor::Primary)).contour.center;
    let remaining = start + Duration::from_secs(3) - h.now;
    h.input(Input::Move(expanded));
    h.ticks(500);
    assert_eq!(h.stage.arbiter().next_deadline(), None);
    h.input(Input::Leave);
    assert_eq!(h.stage.next_deadline(), Some(h.now + remaining));
    h.input(Input::Command(HostCommand::Dismiss(id("banner"))));
    h.ticks(180);
    h.click(h.center(Anchor::Primary));
    h.ticks(180);
    let expanded = h.blob(&BlobId::Expanded(Anchor::Primary)).contour.center;
    h.input(Input::Move(expanded));
    h.input(Input::Leave);
    let until = h.now + Duration::from_millis(450);
    assert_eq!(h.stage.next_deadline(), Some(until));
    h.ticks(10);
    h.input(Input::Leave);
    assert_eq!(h.stage.next_deadline(), Some(until));
    h.input(Input::Move(expanded));
    assert_eq!(h.stage.next_deadline(), None);
    h.input(Input::Leave);
    advance_by(&mut h, Duration::from_millis(449));
    assert_eq!(
        h.stage.arbiter().decision().expanded,
        Some(Owner::Activity(id("live")))
    );
    advance_by(&mut h, Duration::from_millis(1));
    assert!(h.stage.arbiter().decision().expanded.is_none());
}

#[test]
fn restoring_a_high_priority_activity_directly_to_its_placement_preserves_the_dock_selection() {
    for enable_existing in [false, true] {
        let mut h = Host::new(true);
        h.upsert(snapshot("higher", 10));
        h.upsert(snapshot("lower", 5));
        let mut parked = snapshot("parked", 100);
        parked.id = ActivityId::new("other", "parked");
        h.input(Input::Restore(
            parked.id.clone(),
            Placement::clamped(0.3, 0.7),
        ));
        if enable_existing {
            h.input(Input::Configure(
                "other".into(),
                PluginPolicy {
                    enabled: false,
                    ..PluginPolicy::default()
                },
            ));
            h.upsert(parked.clone());
        }
        h.ticks(180);
        wheel(&mut h);
        let selected = Some(Owner::Activity(id("lower")));
        assert_eq!(h.stage.arbiter().decision().primary, selected);
        if enable_existing {
            h.input(Input::Configure("other".into(), PluginPolicy::default()));
        } else {
            h.upsert(parked);
        }
        assert_eq!(h.stage.arbiter().decision().primary, selected);
        h.ticks(200);
        assert_eq!(h.stage.arbiter().decision().primary, selected);
        assert_eq!(h.detached().count(), 1);
    }
}

#[test]
fn hovering_a_full_width_primary_preserves_the_dock_layout_gap() {
    let mut h = Host::new(false);
    let mut wide = snapshot("wide", 2);
    wide.views.compact_leading = Some(View::progress(0.4, None));
    wide.views.compact_trailing = Some(View::progress(0.6, None));
    h.upsert(wide);
    h.upsert(snapshot("second", 1));
    h.ticks(180);
    near(
        h.blob(&BlobId::Anchor(Anchor::Primary)).contour.blob.width,
        280.,
    );
    h.input(Input::Move(h.center(Anchor::Primary)));
    h.ticks(180);
    let frame = h.stage.frame();
    let primary = h.blob(&BlobId::Anchor(Anchor::Primary)).contour;
    let minimal = h.blob(&BlobId::Anchor(Anchor::Minimal)).contour;
    near(primary.blob.width, 280. * 1.025);
    assert!(contour_gap(primary, minimal) < 9.5);
    assert!(frame.clusters.iter().all(|c| c.couplings().is_empty()));
}

#[test]
fn moving_between_expanded_buttons_keeps_only_the_initial_hover_delay() {
    let mut h = Host::new(false);
    let mut item = snapshot("actions", 1);
    item.views.expanded.bottom = Some(View::hstack(
        10.,
        vec![
            View::button(View::text("Left", TextStyle::Label)).key("left"),
            View::button(View::text("Right", TextStyle::Label)).key("right"),
        ],
    ));
    h.upsert(item);
    h.ticks(180);
    h.click(h.center(Anchor::Primary));
    h.ticks(180);
    h.input(Input::Leave);
    let buttons = |h: &Host| {
        let mut buttons = Vec::new();
        h.stage.draw_commands(|cmd| {
            if cmd.interactive && matches!(cmd.paint, Paint::Button(_)) {
                buttons.push((cmd.rect.midpoint(), cmd.button_feedback));
            }
        });
        buttons
    };
    let first = buttons(&h);
    assert_eq!(first.len(), 2);
    h.input(Input::Move(first[0].0));
    let entered = h.now;
    assert_eq!(
        h.stage.next_deadline(),
        Some(entered + Duration::from_millis(80))
    );
    advance_by(&mut h, Duration::from_millis(35));
    h.input(Input::Move(first[1].0));
    assert_eq!(
        h.stage.next_deadline(),
        Some(entered + Duration::from_millis(80))
    );
    near(buttons(&h)[1].1, 0.);
    h.ticks(180);
    near(buttons(&h)[1].1, 1.);
    h.input(Input::Move(first[0].0));
    assert!(h.stage.next_deadline().is_none());
    h.tick();
    let feedback = buttons(&h);
    assert!(feedback[0].1 > 0. && feedback[1].1 < 1.);
}

#[test]
fn deep_overlap_joins_only_the_attached_or_dragged_pair_until_reduced_motion() {
    let mut h = Host::new(false);
    h.upsert(snapshot("first", 2));
    h.upsert(snapshot("second", 1));
    h.ticks(180);
    let primary = BlobId::Anchor(Anchor::Primary);
    let expanded = BlobId::Expanded(Anchor::Primary);
    let link = |h: &Host, partner: &BlobId| {
        h.stage.frame().clusters.iter().find_map(|c| {
            c.couplings().iter().find_map(|edge| {
                let ids =
                    [edge.a, edge.b].map(|i| &h.stage.frame().blobs[c.blobs()[usize::from(i)]].id);
                (ids.contains(&&primary) && ids.contains(&partner)).then_some(edge.k)
            })
        })
    };
    h.click(h.center(Anchor::Primary));
    h.tick();
    assert!(contour_gap(h.blob(&primary).contour, h.blob(&expanded).contour) <= -24.);
    assert_eq!(link(&h, &expanded), Some(0.));
    h.input(Input::ReducedMotion(true));
    h.tick();
    assert_eq!(link(&h, &expanded), None);
    h.input(Input::OutsideDown);
    h.input(Input::ReducedMotion(false));
    h.ticks(180);
    let start = h.center(Anchor::Primary);
    h.begin_drag(Anchor::Primary, Point::new(start.x, start.y + 4.));
    h.tick();
    let lifted = BlobId::Anchor(Anchor::Detached(id("first")));
    assert!(contour_gap(h.blob(&primary).contour, h.blob(&lifted).contour) <= -24.);
    assert_eq!(link(&h, &lifted), Some(0.));
    h.input(Input::ReducedMotion(true));
    h.tick();
    assert_eq!(link(&h, &lifted), None);
}
