use super::*;
use island_core::{
    activity::{ON_DEMAND_LEAVE_DELAY, Presentation},
    stage::NavigationKey,
};

const DOCK: BlobId = BlobId::Anchor(Anchor::Dock);
const CARD: BlobId = BlobId::Expanded(Anchor::Dock);

fn policy() -> PluginPolicy {
    let mut p = PluginPolicy {
        name: Some("时钟".into()),
        ..Default::default()
    };
    p.channels.insert(
        "timer".into(),
        ChannelPolicy::Activity {
            resident: Residency::OnDemand,
        },
    );
    p.channel_meta.insert(
        "timer".into(),
        island_core::prefs::ChannelMeta {
            label: Some("计时".into()),
            description: None,
        },
    );
    p
}

fn timer(n: u8) -> ActivitySnapshot {
    let mut a = snapshot(&format!("T{n}"), 100 - n);
    a.channel = "timer".into();
    a
}

fn timers(count: u8, reduced: bool) -> Host {
    let mut h = Host::new(reduced);
    h.input(Input::Configure("test".into(), policy()));
    for i in 1..=count {
        h.upsert(timer(i));
    }
    h.ticks(180);
    assert_eq!(h.stage.segments(&DOCK).count(), 0);
    h.click(h.center(Anchor::Dock));
    h.ticks(180);
    h
}

fn entry(h: &Host) -> Rect {
    h.stage
        .segments(&DOCK)
        .find(|s| s.kind == SegmentKind::Selector)
        .unwrap()
        .rect
}

fn open(h: &mut Host) -> Rect {
    h.click(entry(h).midpoint());
    assert!(h.stage.selector_open());
    assert!(!h.stage.menu_open() && !h.stage.navigating() && !h.stage.can_navigate());
    h.ticks(180);
    h.blob(&CARD).contour.rect()
}

fn labels(h: &Host) -> Vec<String> {
    let mut out = vec![];
    h.stage.draw_commands(|cmd| {
        if *cmd.blob == CARD
            && let Paint::Text(run) = cmd.paint
        {
            assert_eq!(*cmd.owner, Owner::Overflow(Anchor::Dock));
            out.push(run.text.content.to_string());
        }
    });
    out
}

#[test]
fn two_five_and_twenty_share_one_attached_expansion_and_only_the_front_can_confirm() {
    for (n, reduced) in [(2, false), (5, true), (20, false), (20, true)] {
        let mut h = timers(n, reduced);
        let rect = entry(&h);
        let dock = h.blob(&DOCK).contour.rect();
        assert!((168. ..=320.).contains(&dock.width));
        near(dock.right() - rect.right(), 4.);
        near(rect.x, h.segment("T1").rect.right() + 4.);
        near(rect.width, 26.);
        near(rect.height, 26.);
        let card = open(&mut h);
        assert_eq!(h.stage.frame().blobs.len(), 2);
        near(card.width, 380.);
        near(card.height, 84.);
        near(card.midpoint().x, rect.midpoint().x);
        near(card.y, dock.bottom() + 6.);
        assert_eq!(h.blob(&CARD).stack_depth, (n - 1).min(2));
        near(h.blob(&CARD).stack_reveal, 1.);
        assert!(
            h.stage
                .hit_test(Point::new(card.midpoint().x, card.bottom() + 3.))
                .is_none()
        );
        let edges = h.stage.frame().clusters[0].couplings();
        if reduced {
            assert!(edges.is_empty());
        } else {
            near(edges[0].k, 20.);
        }
        assert_eq!(labels(&h), ["计时", "时钟 · T2"]);
        let mut track = None;
        h.stage.draw_commands(|cmd| {
            if *cmd.blob == CARD
                && let Some(progress) = cmd.progress
            {
                near(cmd.rect.x, card.x + 36.);
                near(cmd.rect.right(), card.right() - 36.);
                near(cmd.rect.midpoint().y, card.y + 74.);
                near(cmd.rect.height, 4.);
                track = Some(progress);
            }
        });
        assert_eq!(track, (n >= 6).then_some(1. / 19.));
        assert!(h.stage.is_settled() && h.stage.next_deadline().is_none());
        assert_eq!(h.ticks(144 * 4), 0);
        h.input(Input::Key(NavigationKey::Enter));
        assert_eq!(h.stage.presentation(&id("T2")), None);
        h.click(card.midpoint());
        assert_eq!(h.stage.presentation(&id("T2")), Some(Presentation::Compact));
        assert!(h.stage.arbiter().decision().expanded.is_none());
        assert!(h.stage.drain_events().next().is_none());
        assert_eq!(
            h.stage.arbiter().next_deadline(),
            Some(h.now + ON_DEMAND_LEAVE_DELAY)
        );
    }
}

#[test]
fn wheel_accumulates_one_detent_per_throttle_interval_and_wraps_in_both_directions() {
    let mut h = timers(5, false);
    let card = open(&mut h);
    let wheel = |delta| Input::Wheel {
        point: card.midpoint(),
        delta,
    };
    h.input(wheel(-60));
    h.ticks(24);
    assert_eq!(labels(&h)[1], "时钟 · T2");
    h.input(wheel(-60));
    h.ticks(10);
    assert!(h.blob(&CARD).stack_reveal < 1.);
    h.input(wheel(-120));
    h.ticks(180);
    assert_eq!(labels(&h)[1], "时钟 · T1");
    for (delta, name) in [(-120, "T5"), (120, "T1")] {
        h.input(wheel(delta));
        h.ticks(180);
        assert_eq!(labels(&h)[1], format!("时钟 · {name}"));
        assert_eq!(card, h.blob(&CARD).contour.rect());
    }
    h.click(card.midpoint());
    assert!(!h.stage.selector_open());
    assert_eq!(h.stage.presentation(&id("T1")), Some(Presentation::Compact));
}

#[test]
fn scrubbing_interrupts_a_turn_and_shows_only_the_current_labels_on_every_frame() {
    for reduced in [false, true] {
        let mut h = timers(20, reduced);
        // 最后一项与插件同名，切到单行时必须同时清掉原副标题。
        let mut p = policy();
        p.channels.insert("时钟".into(), p.channels["timer"]);
        h.input(Input::Configure("test".into(), p));
        let mut last = timer(20);
        last.channel = "时钟".into();
        h.upsert(last);
        let card = open(&mut h);
        let at = |n: u8| {
            Point::new(
                card.x + 36. + (card.width - 72.) * f32::from(n - 1) / 19.,
                card.y + 74.,
            )
        };
        h.input(Input::Wheel {
            point: card.midpoint(),
            delta: 120,
        });
        h.tick();
        // 在滚轮刚切到的同一项按下，再连续跨项、反向，不能等过渡结束才读到名称。
        h.input(left_down(at(3)));
        for n in [3, 4, 5, 18, 7, 20, 1] {
            h.input(Input::Move(at(n)));
            h.tick();
            if n == 20 {
                assert_eq!(labels(&h), ["时钟"]);
            } else {
                assert_eq!(labels(&h), ["计时", &format!("时钟 · T{n}")]);
            }
            h.stage.draw_commands(|cmd| {
                if *cmd.blob == CARD && matches!(cmd.paint, Paint::Text(_)) {
                    near(cmd.opacity, 1.);
                    near(cmd.blur, 0.);
                    near(cmd.scale, 1.);
                    assert!(cmd.interactive);
                }
            });
        }
        h.input(Input::Up(at(1)));
        h.ticks(180);
        assert_eq!(labels(&h), ["计时", "时钟 · T1"]);
        assert_eq!(h.ticks(144), 0);
    }
}

#[test]
fn scrubbing_across_and_beyond_both_ends_never_selects_or_tears_out_on_release() {
    let mut h = timers(20, false);
    let card = open(&mut h);
    let p = Point::new(card.midpoint().x, card.y + 74.);
    h.input(left_down(p));
    assert!(h.stage.pointer_captured() && h.stage.capturing());
    h.ticks(180);
    assert_eq!(labels(&h)[1], "时钟 · T11");
    let end = Point::new(card.right() + 10., card.bottom() + 150.);
    for (to, label) in [(Point::new(card.x, end.y), "T1"), (end, "T20")] {
        h.input(Input::Move(to));
        h.ticks(180);
        assert_eq!(labels(&h)[1], format!("时钟 · {label}"));
        assert!(h.stage.next_deadline().is_none() && h.stage.capturing());
    }
    h.input(Input::Up(end));
    assert!(!h.stage.pointer_captured());
    assert!(h.stage.collapse_deadline().is_some());
    assert_eq!(h.stage.presentation(&id("T1")), Some(Presentation::Compact));
    h.click(card.midpoint());
    assert_eq!(
        h.stage.presentation(&id("T20")),
        Some(Presentation::Compact)
    );
    assert!(h.stage.drain_events().next().is_none());
}

#[test]
fn a_fading_track_cannot_confirm_the_preview_after_the_sixth_item_ends() {
    for reduced in [false, true] {
        let mut h = timers(6, reduced);
        let card = open(&mut h);
        let point = Point::new(card.midpoint().x, card.y + 74.);
        h.input(Input::Command(HostCommand::End(id("T6"))));
        h.tick();
        let mut fading = false;
        h.stage.draw_commands(|cmd| {
            if *cmd.blob == CARD && cmd.progress.is_some() && cmd.opacity > 0. {
                assert!(!cmd.interactive);
                fading = true;
            }
        });
        assert!(fading);
        h.input(left_down(point));
        assert!(!h.stage.pointer_captured());
        h.input(Input::Up(point));
        assert!(h.stage.selector_open());
        assert_eq!(h.stage.presentation(&id("T1")), Some(Presentation::Compact));
        h.ticks(180);
        h.click(point);
        assert_eq!(h.stage.presentation(&id("T2")), Some(Presentation::Compact));
    }
}

#[test]
fn cancel_and_external_capture_loss_end_the_whole_gesture() {
    for cancel in [
        Input::OutsideDown,
        Input::CaptureLost,
        Input::CancelInteraction,
        Input::Key(NavigationKey::Escape),
        Input::Hidden(true),
    ] {
        let mut h = timers(6, true);
        let card = open(&mut h);
        let p = Point::new(card.right() - 36., card.y + 74.);
        h.input(left_down(p));
        assert!(h.stage.capturing());
        h.input(cancel);
        assert!(!h.stage.selector_open() && !h.stage.pointer_captured());
        h.input(Input::Up(card.midpoint()));
        if h.stage.concealed() {
            h.input(Input::Hidden(false));
            assert!(h.stage.arbiter().decision().dock.is_empty());
        } else {
            assert_eq!(h.stage.presentation(&id("T1")), Some(Presentation::Compact));
        }
        assert!(h.stage.drain_events().next().is_none());
    }
}

#[test]
fn threshold_cancels_only_the_click_and_the_body_can_still_expand_or_tear_out() {
    let mut h = timers(2, false);
    let p = entry(&h).midpoint();
    h.input(left_down(p));
    h.input(Input::Up(Point::new(p.x + 4., p.y)));
    assert!(!h.stage.selector_open() && !h.stage.pointer_captured());
    h.input(left_down(p));
    h.input(Input::Up(Point::new(p.x + 3.99, p.y)));
    h.ticks(180);
    let q = h.blob(&CARD).contour.center;
    h.input(left_down(q));
    h.input(Input::Move(Point::new(q.x + 4., q.y)));
    h.input(Input::Up(q));
    assert!(h.stage.selector_open() && !h.stage.capturing());
    h.click(h.segment_center("T1"));
    assert_eq!(
        h.stage.presentation(&id("T1")),
        Some(Presentation::Expanded)
    );
    assert_eq!(h.stage.segments(&DOCK).count(), 1);
    h.input(Input::OutsideDown);
    h.ticks(180);
    open(&mut h);
    h.input(left_down(h.segment_center("T1")));
    let to = Point::new(420., 360.);
    h.input(Input::Move(to));
    assert!(!h.stage.selector_open() && h.stage.capturing());
    h.ticks(180);
    h.input(Input::Up(to));
    assert!(matches!(h.anchor("T1"), Anchor::Detached(_)));
    h.ticks(180);
    h.click(h.center(Anchor::Dock));
    assert_eq!(h.stage.presentation(&id("T2")), Some(Presentation::Compact));
    assert_eq!(h.stage.segments(&DOCK).count(), 1);
}

#[test]
fn leaving_the_reading_margin_starts_one_collapse_then_a_new_return_delay() {
    let mut h = timers(5, true);
    let card = open(&mut h);
    let inside = Point::new(card.midpoint().x, card.bottom() + 11.99);
    let outside = Point::new(inside.x, card.bottom() + 12.01);
    assert!(h.stage.keeps_user_expansion(inside));
    assert!(!h.stage.keeps_user_expansion(outside));
    h.stage.sample_pointer(Some(outside), h.now);
    let deadline = h.now + Duration::from_millis(450);
    assert_eq!(h.stage.collapse_deadline(), Some(deadline));
    assert!(h.stage.arbiter().next_deadline().is_none());
    h.now = deadline;
    h.stage.sample_pointer(Some(inside), h.now);
    assert!(h.stage.selector_open() && h.stage.collapse_deadline().is_none());
    h.stage.sample_pointer(None, h.now);
    h.now += Duration::from_millis(450);
    h.stage.expire(h.now);
    assert!(!h.stage.selector_open());
    assert_eq!(
        h.stage.arbiter().next_deadline(),
        Some(h.now + ON_DEMAND_LEAVE_DELAY)
    );
    h.input(Input::Move(entry(&h).midpoint()));
    h.ticks(144 * 4);
    assert_eq!(h.stage.presentation(&id("T1")), Some(Presentation::Compact));
    h.input(Input::Leave);
    h.now += ON_DEMAND_LEAVE_DELAY;
    h.stage.expire(h.now);
    assert!(h.stage.arbiter().decision().dock.is_empty());
}

#[test]
fn cancelling_a_scrub_on_an_unchanged_first_item_restores_the_leave_deadline() {
    let mut h = timers(6, true);
    let card = open(&mut h);
    h.input(left_down(Point::new(card.x + 36., card.y + 74.)));
    h.input(Input::Move(Point::new(card.x, card.bottom() + 80.)));
    h.ticks(180);
    assert!(h.stage.capturing() && h.stage.collapse_deadline().is_none());
    h.upsert(timer(7));
    assert!(h.stage.selector_open() && !h.stage.pointer_captured());
    assert_eq!(
        h.stage.collapse_deadline(),
        Some(h.now + Duration::from_millis(450))
    );
}

#[test]
fn reordering_keeps_the_original_preview_and_invalidates_old_pressed_content() {
    let mut h = timers(6, false);
    let card = open(&mut h);
    let p = card.midpoint();
    h.input(left_down(p));
    let mut newest = timer(6);
    newest.priority = timer(2).priority;
    h.upsert(newest);
    assert!(h.stage.selector_open() && !h.stage.pointer_captured());
    h.upsert(timer(2));
    h.input(Input::Up(p));
    h.ticks(180);
    assert_eq!(labels(&h)[1], "时钟 · T2");
    h.input(left_down(p));
    h.input(Input::Wheel {
        point: p,
        delta: -120,
    });
    h.input(Input::Up(p));
    h.ticks(180);
    assert_eq!(labels(&h)[1], "时钟 · T6");
    h.input(left_down(p));
    h.input(Input::Command(HostCommand::End(id("T6"))));
    assert!(!h.stage.selector_open() && !h.stage.pointer_captured());
    h.input(Input::Up(h.segment_center("T1")));
    assert_eq!(h.stage.presentation(&id("T1")), Some(Presentation::Compact));
    assert!(h.stage.drain_events().next().is_none());
    h.ticks(180);
    open(&mut h);
    h.input(Input::Command(HostCommand::End(id("T1"))));
    assert!(!h.stage.selector_open());
    assert!(h.stage.arbiter().decision().dock.is_empty());
}

#[test]
fn replacing_a_user_expansion_or_being_preempted_does_not_restore_the_previous_owner() {
    let mut h = timers(6, false);
    let mut policy = policy();
    policy.channels.insert(
        "urgent".into(),
        ChannelPolicy::Alert {
            level: InterruptionLevel::Prominent,
            enabled: true,
        },
    );
    h.input(Input::Configure("test".into(), policy));
    h.upsert(snapshot("resident", 0));
    h.ticks(180);
    h.click(h.segment_center("resident"));
    h.ticks(180);
    assert_eq!(
        h.stage.presentation(&id("resident")),
        Some(Presentation::Expanded)
    );
    let card = open(&mut h);
    assert_eq!(
        h.stage.presentation(&id("resident")),
        Some(Presentation::Compact)
    );
    h.input(Input::Key(NavigationKey::Escape));
    assert!(h.stage.arbiter().decision().expanded.is_none());
    for start in [card.midpoint(), Point::new(card.midpoint().x, card.y + 74.)] {
        h.ticks(180);
        open(&mut h);
        h.input(left_down(start));
        assert!(h.stage.pointer_captured());
        h.input(alert("incoming", "urgent"));
        assert!(!h.stage.pointer_captured() && !h.stage.selector_open());
        h.input(Input::Up(card.midpoint()));
        assert_eq!(
            h.stage.arbiter().decision().expanded,
            Some(Owner::Alert(id("incoming")))
        );
        h.input(Input::Command(HostCommand::Dismiss(id("incoming"))));
        assert!(h.stage.arbiter().decision().expanded.is_none());
        assert_eq!(h.stage.presentation(&id("T1")), Some(Presentation::Compact));
        h.input(Input::Move(entry(&h).midpoint()));
    }
}

#[test]
fn banners_keep_their_original_stay_and_ttl_while_the_user_is_browsing() {
    let mut h = timers(5, true);
    h.input(alert("first", "alert"));
    h.ticks(144);
    let remaining = h.stage.arbiter().next_deadline().unwrap() - h.now;
    open(&mut h);
    let Input::Command(HostCommand::Alert(mut later)) = alert("later", "alert") else {
        unreachable!()
    };
    later.ttl = Duration::from_secs(1);
    h.input(Input::Command(HostCommand::Alert(later)));
    h.ticks(180);
    assert!(h.stage.selector_open());
    assert_eq!(
        h.stage.drain_events().collect::<Vec<_>>(),
        [StageEvent::AlertEnded(
            id("later"),
            0,
            AlertEndReason::Expired
        )]
    );
    h.input(Input::OutsideDown);
    assert_eq!(
        h.stage.arbiter().decision().expanded,
        Some(Owner::Alert(id("first")))
    );
    assert_eq!(h.stage.arbiter().next_deadline(), Some(h.now + remaining));
}

#[test]
fn eliding_an_id_equal_to_the_plugin_or_channel_must_not_make_two_choices_identical() {
    let mut h = Host::new(true);
    let mut p = policy();
    p.name = Some("clock".into());
    p.channel_meta.clear();
    h.input(Input::Configure("test".into(), p));
    for (rank, name) in ["clock", "timer"].into_iter().enumerate() {
        let mut a = timer(rank as u8);
        a.id = id(name);
        h.upsert(a);
    }
    h.ticks(180);
    h.click(h.center(Anchor::Dock));
    h.ticks(180);
    let point = open(&mut h).midpoint();
    assert_eq!(labels(&h), ["timer", "clock · test/timer"]);
    h.input(Input::Wheel { point, delta: 120 });
    h.ticks(180);
    assert_eq!(labels(&h), ["timer", "clock · test/clock"]);
}

#[test]
fn final_labels_distinguish_literal_slashes_and_multiple_differences_after_a_long_prefix() {
    use island_core::layout::TextMeasurer;
    for (width, prefix, suffixes) in [
        (800., "", &["clock", "timer", "test/timer"][..]),
        (
            232.,
            "项目工作日历每日任务",
            &["甲组早场", "甲组晚场", "乙组早场", "乙组晚场"][..],
        ),
        (
            232.,
            "workday-tasks/",
            &[
                "groupA-morning-meeting-early",
                "groupA-morning-meeting-late",
                "groupB-morning-meeting-early",
                "groupB-morning-meeting-late",
            ][..],
        ),
    ] {
        let mut h = Host::new(true);
        let work = Rect::new(0., 0., width, 360.);
        h.input(Input::Viewport(Viewport {
            monitor: work,
            work,
        }));
        let mut p = policy();
        p.name = Some("clock".into());
        p.channel_meta.clear();
        h.input(Input::Configure("test".into(), p));
        for (rank, suffix) in suffixes.iter().enumerate() {
            let mut a = timer(rank as u8);
            a.id = id(&format!("{}{suffix}", prefix.repeat(4)));
            h.upsert(a);
        }
        h.ticks(180);
        h.click(h.center(Anchor::Dock));
        h.ticks(180);
        let card = open(&mut h);
        let mut distinct = std::collections::HashSet::new();
        for _ in suffixes {
            let lines = labels(&h);
            assert!(
                Monospace
                    .measure(&lines[1], TextStyle::Subtitle, f32::MAX, 1)
                    .width
                    <= card.width - 36.
            );
            assert!(distinct.insert(lines.clone()), "{lines:?}");
            h.input(Input::Wheel {
                point: card.midpoint(),
                delta: 120,
            });
            h.ticks(180);
        }
    }
}

#[test]
fn long_names_keep_distinguishing_text_and_missing_channel_labels_use_the_id() {
    let mut h = timers(2, true);
    let work = Rect::new(0., 0., 232., 360.);
    h.input(Input::Viewport(Viewport {
        monitor: work,
        work,
    }));
    let mut p = policy();
    p.name = Some("很长的时钟插件名称".repeat(5).into());
    p.channel_meta.clear();
    h.input(Input::Configure("test".into(), p.clone()));
    h.ticks(180);
    let card = open(&mut h);
    let names = labels(&h);
    assert_eq!(names[0], "timer");
    assert!(names[1].ends_with("… · T2"), "{names:?}");
    p.name = Some("timer".into());
    h.input(Input::Configure("test".into(), p));
    h.ticks(180);
    assert_eq!(labels(&h), ["timer", "T2"]);
    for (i, name) in ["早", "晚"].into_iter().enumerate() {
        let mut a = timer(3 + i as u8);
        a.id = id(&format!("{}{}场", "活动".repeat(32), name));
        h.upsert(a);
    }
    for name in ["早场", "晚场"] {
        h.input(Input::Wheel {
            point: card.midpoint(),
            delta: 120,
        });
        h.ticks(180);
        let names = labels(&h);
        assert!(names[1].ends_with(&format!("…{name}")), "{names:?}");
    }
}
