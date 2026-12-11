use island_core::{
    Stage,
    activity::{
        ActivityId, ActivitySnapshot, ActivityViews, ChannelPolicy, DetachedGroup, HostCommand,
        Placement, Residency,
    },
    arbiter::{Owner, PluginPolicy},
    geometry::Viewport,
    layout::{Monospace, Paint},
    scene::{Anchor, BlobId, Segment, SegmentKind},
    stage::{Gesture, Input},
    view::{Rect, TextStyle, View},
};
use std::time::Duration;

const DOCK: BlobId = BlobId::Anchor(Anchor::Dock);

fn viewport(width: f32) -> Viewport {
    Viewport {
        monitor: Rect::new(0., 0., 1920., 1080.),
        work: Rect::new(0., 0., width, 1040.),
    }
}

fn id(rank: u8) -> ActivityId {
    ActivityId::new(&format!("subscriber-{rank}"), "active")
}

struct Host {
    stage: Stage<Monospace>,
    now: Duration,
}

impl Host {
    fn new(width: f32) -> Self {
        Self {
            stage: Stage::new(viewport(width), false, Monospace),
            now: Duration::ZERO,
        }
    }
    fn input(&mut self, input: Input) {
        self.stage.handle(input, self.now);
    }
    fn tick(&mut self, ms: u64) {
        let dt = Duration::from_millis(ms);
        self.now += dt;
        self.stage.advance(dt.as_secs_f32(), self.now);
    }
    fn settle(&mut self) {
        for _ in 0..160 {
            self.tick(10);
        }
        assert!(self.stage.is_settled());
    }
    fn publish(&mut self, rank: u8, width: f32) {
        self.publish_views(
            rank,
            ActivityViews {
                compact_leading: Some(View::canvas(width, 16., vec![])),
                minimal: Some(View::ring(0.5, None)),
                ..Default::default()
            },
        );
    }
    fn publish_views(&mut self, rank: u8, views: ActivityViews) {
        self.input(Input::Command(HostCommand::Upsert(Box::new(
            ActivitySnapshot {
                id: id(rank),
                channel: "default".into(),
                priority: rank,
                accent: None,
                views,
            },
        ))));
    }
    fn dock(&self) -> Rect {
        self.stage
            .frame()
            .blobs
            .iter()
            .find(|b| b.id == DOCK)
            .unwrap()
            .contour
            .rect()
    }
    fn member(&self, rank: u8) -> Segment<'_> {
        self.stage
            .segments(&DOCK)
            .find(|s| *s.owner == Owner::Activity(id(rank)))
            .unwrap()
    }
    fn kinds(&self) -> Vec<SegmentKind> {
        self.stage.segments(&DOCK).map(|s| s.kind).collect()
    }
}

#[test]
fn budgets_use_work_area_and_switch_to_density_only_when_full_width_exceeds_the_limit() {
    for (work, dock, detached) in [
        (1920., 1632., 1824.),
        (608., 320., 512.),
        (400., 320., 304.),
        (300., 236., 240.),
        (200., 168., 184.),
        (160., 168., 168.),
    ] {
        let v = viewport(work);
        assert_eq!((v.dock_limit(), v.detached_limit()), (dock, detached));
    }
    let mut h = Host::new(652.);
    for rank in 1..=3 {
        h.publish(rank, 100.);
    }
    h.settle();
    assert_eq!(h.kinds(), [SegmentKind::Compact; 3]);
    assert_eq!(h.dock().width, 364.);
    h.input(Input::Viewport(viewport(651.)));
    h.settle();
    assert_eq!(
        h.kinds(),
        [
            SegmentKind::Compact,
            SegmentKind::Compact,
            SegmentKind::Minimal
        ]
    );
    assert_eq!(h.member(1).kind, SegmentKind::Minimal);
    assert_eq!(h.dock().width, 274.);
    // Effective plugin Priority also controls density when the membership stays constant.
    h.input(Input::Configure(
        id(1).plugin,
        PluginPolicy {
            priority: Some(100),
            ..Default::default()
        },
    ));
    h.settle();
    assert_eq!(h.member(2).kind, SegmentKind::Minimal);
    assert_eq!(h.member(1).kind, SegmentKind::Compact);
}

#[test]
fn twelve_full_segments_share_one_sdf_with_concentric_frames_and_twenty_dip_black_gaps() {
    let mut h = Host::new(1920.);
    for rank in 1..=12 {
        h.publish(rank, 100.);
    }
    h.settle();
    let frame = h.stage.frame();
    assert_eq!((frame.clusters.len(), frame.blobs.len()), (1, 1));
    let capsule = frame.blobs[0].contour;
    assert_eq!(
        (
            capsule.blob.height,
            capsule.blob.radius,
            capsule.blob.exponent
        ),
        (34., 17., 2.)
    );
    let slots: Vec<_> = h.stage.segments(&DOCK).collect();
    assert_eq!(slots.len(), 12);
    assert!(slots.iter().all(|s| s.kind == SegmentKind::Compact
        && s.surface_alpha == 0.
        && s.rect.height == 26.
        && s.rect.y == capsule.rect().y + 4.));
    assert_eq!(slots[0].rect.x - capsule.rect().x, 4.);
    assert_eq!(
        capsule.rect().right() - slots.last().unwrap().rect.right(),
        4.
    );
    assert!(
        slots
            .windows(2)
            .all(|pair| pair[1].rect.x - pair[0].rect.right() == 4.)
    );
    let mut ink = Vec::new();
    h.stage.draw_commands(|cmd| {
        if matches!(cmd.paint, Paint::Canvas(_)) {
            ink.push(cmd.rect)
        }
    });
    ink.sort_by(|a, b| a.x.total_cmp(&b.x));
    assert_eq!(ink.len(), 12);
    assert!(
        ink.windows(2)
            .all(|pair| pair[1].x - pair[0].right() == 20.)
    );
}

#[test]
fn detached_group_uses_its_own_budget_with_the_same_priority_rule_and_concentric_frames() {
    let mut h = Host::new(386.);
    let members: Vec<_> = (1..=3).map(id).collect();
    h.input(Input::Restore(DetachedGroup {
        members: members.clone(),
        placement: Placement::clamped(0.5, 0.6),
    }));
    for rank in 1..=3 {
        h.publish(rank, 84.);
    }
    h.settle();
    assert_eq!(h.dock().width, 96.);
    let anchor = h.stage.anchor_for(&members[0]).unwrap();
    assert!(matches!(anchor, Anchor::Detached(_)));
    let b = BlobId::Anchor(anchor);
    let slots: Vec<_> = h.stage.segments(&b).collect();
    assert_eq!(
        slots.iter().map(|s| s.owner.clone()).collect::<Vec<_>>(),
        members.into_iter().map(Owner::Activity).collect::<Vec<_>>()
    );
    assert_eq!(
        slots.iter().map(|s| s.kind).collect::<Vec<_>>(),
        [
            SegmentKind::Minimal,
            SegmentKind::Compact,
            SegmentKind::Compact
        ]
    );
    assert_eq!(slots[0].rect.width, 26.);
    assert_eq!(slots[0].rect.height, 26.);
    assert_eq!(h.stage.frame().blobs.len(), 2);
}

#[test]
fn hover_debounces_once_then_redirects_and_opens_a_minimal_segment_without_scaling_the_capsule() {
    let mut h = Host::new(400.);
    for rank in 1..=3 {
        h.publish(rank, 100.);
    }
    h.settle();
    let resting = h.dock();
    let first = h.member(3).rect.midpoint();
    h.input(Input::Move(first));
    h.tick(79);
    assert_eq!(h.member(3).surface_alpha, 0.);
    h.tick(1);
    h.settle();
    assert!((h.member(3).surface_alpha - 41. / 255.).abs() < 0.0001);
    assert_eq!(h.dock(), resting);
    let small = h.member(1).rect;
    assert_eq!(small.width, 26.);
    h.input(Input::Move(small.midpoint()));
    h.tick(5);
    assert!(h.member(1).surface_alpha > 0.);
    assert!(h.member(3).surface_alpha < 41. / 255.);
    assert!(h.member(1).rect.width > 26. && h.member(1).rect.width < 116.);
    h.settle();
    assert_eq!(h.member(1).kind, SegmentKind::Compact);
    assert_eq!(h.member(1).rect.width, 116.);
    assert_eq!(h.member(2).kind, SegmentKind::Minimal);
    assert_eq!(h.dock(), resting);
    let p = h.member(1).rect.midpoint();
    h.input(Input::Down(p, Gesture::Left));
    h.settle();
    assert!((h.member(1).scale - 0.96).abs() < 0.0001);
    assert!((h.member(1).surface_alpha - 56. / 255.).abs() < 0.0001);
    assert_eq!(h.member(2).scale, 1.);
    assert_eq!(h.dock(), resting);
}

#[test]
fn overflow_count_uses_metric_and_wheel_cycles_the_only_full_seat_through_all_members() {
    let mut h = Host::new(232.);
    for rank in 1..=6 {
        h.publish(rank, 100.);
    }
    h.settle();
    let mut presented = std::collections::BTreeSet::new();
    for _ in 0..6 {
        let segments: Vec<_> = h.stage.segments(&DOCK).collect();
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].kind, SegmentKind::Compact);
        let Owner::Activity(id) = segments[0].owner else {
            panic!("full seat belongs to an Activity")
        };
        presented.insert(id.clone());
        assert_eq!(segments[1].kind, SegmentKind::Overflow(5));
        let wheel = segments[1].rect.midpoint();
        let mut metric = false;
        h.stage.draw_commands(|c| {
            if let Paint::Text(run) = c.paint {
                metric |= run.text.content.as_ref() == "+5" && run.text.style == TextStyle::Metric;
            }
        });
        assert!(metric);
        assert!(h.dock().width <= 168.);
        h.input(Input::Wheel {
            point: wheel,
            delta: 120,
        });
        h.settle();
    }
    assert_eq!(presented.len(), 6);
}

#[test]
fn restoring_a_wider_work_area_preserves_the_detached_groups_saved_member_order_after_overflow() {
    let mut h = Host::new(200.);
    let members: Vec<_> = (1..=6).map(id).collect();
    h.input(Input::Restore(DetachedGroup {
        members: members.clone(),
        placement: Placement::clamped(0.5, 0.6),
    }));
    for rank in 1..=6 {
        h.publish(rank, 100.);
    }
    h.settle();
    let blob = BlobId::Anchor(h.stage.anchor_for(&members[0]).unwrap());
    let overflow = h
        .stage
        .segments(&blob)
        .find(|s| matches!(s.kind, SegmentKind::Overflow(_)))
        .unwrap()
        .rect
        .midpoint();
    h.input(Input::Wheel {
        point: overflow,
        delta: 120,
    });
    h.settle();
    h.input(Input::Viewport(viewport(1920.)));
    h.settle();
    let visible: Vec<_> = h
        .stage
        .segments(&blob)
        .map(|s| {
            assert_eq!(s.kind, SegmentKind::Compact);
            s.owner.clone()
        })
        .collect();
    assert_eq!(
        visible,
        members.into_iter().map(Owner::Activity).collect::<Vec<_>>()
    );
}

#[test]
fn a_circle_next_to_the_overflow_counter_keeps_the_interior_padding() {
    let mut h = Host::new(200.);
    let members: Vec<_> = (1..=6).map(id).collect();
    h.input(Input::Restore(DetachedGroup {
        members: members.clone(),
        placement: Placement::clamped(0.5, 0.6),
    }));
    for rank in 1..=6 {
        h.publish_views(
            rank,
            ActivityViews {
                compact_leading: Some(View::canvas(84., 16., vec![])),
                compact_trailing: Some(View::ring(0.75, None)),
                minimal: Some(View::symbol("Clock")),
                ..Default::default()
            },
        );
    }
    h.settle();
    let blob = BlobId::Anchor(h.stage.anchor_for(&members[0]).unwrap());
    let slots: Vec<_> = h.stage.segments(&blob).collect();
    assert_eq!(slots.len(), 2);
    assert_eq!(*slots[0].owner, Owner::Activity(id(6)));
    assert_eq!(slots[1].kind, SegmentKind::Overflow(5));
    let mut ring = None;
    h.stage.draw_commands(|c| {
        if c.blob == &blob && matches!(c.paint, Paint::Ring(_)) {
            ring = Some(c.rect)
        }
    });
    assert_eq!(slots[0].rect.right() - ring.unwrap().right(), 8.);
}

#[test]
fn an_on_demand_activity_summoned_into_an_overflowing_dock_gets_a_visible_seat() {
    let mut h = Host::new(232.);
    let mut policy = PluginPolicy::default();
    policy.channels.insert(
        "default".into(),
        ChannelPolicy::Activity {
            resident: Residency::OnDemand,
        },
    );
    h.input(Input::Configure(id(1).plugin, policy));
    for rank in 1..=6 {
        h.publish(rank, 100.);
    }
    h.settle();
    let temporary = Owner::Activity(id(1));
    assert!(!h.stage.arbiter().decision().dock.contains(&temporary));
    let wheel = h.stage.segments(&DOCK).last().unwrap().rect.midpoint();
    h.input(Input::Wheel {
        point: wheel,
        delta: 120,
    });
    h.settle();
    assert!(h.stage.arbiter().decision().dock.contains(&temporary));
    assert!(
        h.stage
            .segments(&DOCK)
            .any(|s| *s.owner == temporary && !matches!(s.kind, SegmentKind::Overflow(_)))
    );
}

#[test]
fn clicking_minimal_before_hover_migrates_its_visible_view_and_preserves_its_neighbors() {
    let mut h = Host::new(651.);
    for rank in 1..=3 {
        let metric = View::ring(0.5, None).key("meter");
        h.publish_views(
            rank,
            ActivityViews {
                compact_leading: Some(View::canvas(100., 16., vec![])),
                minimal: Some(metric.clone()),
                expanded: island_core::activity::ExpandedViews {
                    center: Some(metric),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
    }
    h.settle();
    let before = h.kinds();
    assert_eq!(h.member(1).kind, SegmentKind::Minimal);
    let at = h.member(1).rect.midpoint();
    h.input(Input::Down(at, Gesture::Left));
    h.input(Input::Up(at));
    h.settle();
    assert_eq!(
        h.stage.arbiter().decision().expanded,
        Some(Owner::Activity(id(1)))
    );
    assert_eq!(h.kinds(), before);
    assert_eq!(h.member(1).rect.width, 0.);
    let mut rings = Vec::new();
    h.stage.draw_commands(|c| {
        if *c.owner == Owner::Activity(id(1)) && matches!(c.paint, Paint::Ring(_)) {
            rings.push(*c.blob);
        }
    });
    assert_eq!(rings, [BlobId::Expanded(Anchor::Dock)]);
}
