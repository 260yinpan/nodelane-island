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
fn cancel_and_external_capture_loss_end_the_whole_gesture() {
    for cancel in [
        Input::OutsideDown,
        Input::CaptureLost,
        Input::CancelInteraction,
        Input::Key(NavigationKey::Escape),
    ] {
        let mut h = timers(6, true);
        let card = open(&mut h);
        let p = Point::new(card.right() - 36., card.y + 74.);
        h.input(left_down(p));
        assert!(h.stage.capturing());
        h.input(cancel);
        assert!(!h.stage.selector_open() && !h.stage.pointer_captured());
        h.input(Input::Up(card.midpoint()));
        assert_eq!(h.stage.presentation(&id("T1")), Some(Presentation::Compact));
        assert!(h.stage.drain_events().next().is_none());
    }
}
