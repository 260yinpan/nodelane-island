use island_core::{
    Stage, TextMeasurer,
    activity::*,
    arbiter::Owner,
    geometry::{Point, Viewport},
    layout::{Identity, Monospace, NodeId, Paint},
    scene::{Anchor, BlobId},
    stage::Input,
    view::{ContentTransition as Transition, Rect, Size, TextStyle, View},
};
use std::{cell::Cell, rc::Rc, time::Duration};

struct Counting(Rc<Cell<usize>>);
impl TextMeasurer for Counting {
    fn measure(&self, t: &str, s: TextStyle, w: f32, l: u8) -> Size {
        self.0.set(self.0.get() + 1);
        Monospace.measure(t, s, w, l)
    }
}
struct Host {
    stage: Stage<Counting>,
    measured: Rc<Cell<usize>>,
    now: u64,
}
#[derive(Debug)]
struct Sample {
    blob: BlobId,
    owner: Owner,
    text: String,
    rect: Rect,
    alpha: f32,
    scale: f32,
    blur: f32,
    glyph: Option<char>,
    window: Option<Rect>,
    button: f32,
}

impl Host {
    fn new(reduced: bool) -> Self {
        let screen = Rect::new(0., 0., 1280., 720.);
        let measured = Rc::new(Cell::new(0));
        Self {
            stage: Stage::new(
                Viewport {
                    monitor: screen,
                    work: screen,
                },
                reduced,
                Counting(measured.clone()),
            ),
            measured,
            now: 0,
        }
    }
    fn input(&mut self, input: Input) {
        self.stage.handle(input, Duration::from_millis(self.now));
    }
    fn tick(&mut self, ms: u64) -> bool {
        self.now += ms;
        self.stage
            .advance(ms as f32 / 1000., Duration::from_millis(self.now))
    }
    fn settle(&mut self) {
        for _ in 0..150 {
            self.tick(10);
        }
        assert!(self.stage.is_settled());
    }
    fn update(&mut self, name: &str, value: &str, effect: Transition) {
        let keyed = |style| View::text_with(value, style, None, Some(effect)).key("value");
        self.input(Input::Command(HostCommand::Upsert(Box::new(
            ActivitySnapshot {
                id: ActivityId::new("sample", name),
                channel: "default".into(),
                accent: None,
                priority: 0,
                views: ActivityViews {
                    compact_leading: Some(keyed(TextStyle::Metric)),
                    compact_trailing: Some(View::symbol("Clock")),
                    expanded: ExpandedViews {
                        center: Some(keyed(TextStyle::Kpi)),
                        bottom: Some(View::button(View::symbol("Next")).key("action")),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            },
        ))));
    }
    fn samples(&self, key: &str) -> Vec<Sample> {
        let mut out = Vec::new();
        self.stage.draw_commands(|c| {
            if c.node == &NodeId::Stable(Identity::Key(key.into())) {
                out.push(Sample {
                    blob: c.blob.clone(),
                    owner: c.owner.clone(),
                    rect: c.rect,
                    text: match c.paint {
                        Paint::Text(r) => r.text.content.to_string(),
                        _ => String::new(),
                    },
                    alpha: c.opacity,
                    scale: c.scale,
                    blur: c.blur,
                    glyph: c.glyph,
                    window: c.digit_window,
                    button: c.button_feedback,
                });
            }
        });
        out
    }
    fn primary_center(&self) -> Point {
        self.stage
            .frame()
            .blobs
            .iter()
            .find(|b| b.id == BlobId::Anchor(Anchor::Primary))
            .unwrap()
            .contour
            .center
    }
    fn open(&mut self) {
        let p = self.primary_center();
        self.input(Input::Down(p));
        self.input(Input::Up(p));
    }
}
fn near(a: f32, b: f32) {
    assert!((a - b).abs() < 0.002, "{a} vs {b}");
}

#[test]
fn activity_and_expanded_delays_are_one_shot_and_do_not_measure_on_frames() {
    let mut h = Host::new(false);
    h.update("a", "12", Transition::Blur);
    assert_eq!(h.stage.next_deadline(), Some(Duration::from_millis(60)));
    h.tick(50);
    h.tick(10);
    assert!(h.samples("value").is_empty());
    let count = h.measured.get();
    h.tick(1);
    let first = &h.samples("value")[0];
    assert!(first.alpha > 0. && first.alpha < 0.01);
    assert!(first.scale >= 0.88 && first.scale < 0.90 && first.blur > 5.);
    h.settle();
    assert_eq!(h.measured.get(), count);
    h.open();
    let count = h.measured.get();
    h.tick(49);
    assert!(h.samples("action").is_empty());
    h.tick(2);
    assert!(h.samples("action")[0].alpha > 0.);
    h.settle();
    assert_eq!(h.measured.get(), count);
    h.input(Input::OutsideDown);
    h.tick(10);
    let fading = h.samples("action")[0].alpha;
    assert!(fading > 0. && fading < 1.);
    h.settle();
    assert!(h.samples("action").is_empty());
    h.input(Input::Command(HostCommand::End(ActivityId::new(
        "sample", "a",
    ))));
    h.tick(10);
    let exiting = &h.samples("value")[0];
    assert!(exiting.alpha < 1. && exiting.blur > 0. && exiting.scale < 1.);
    h.settle();
    assert!(!h.tick(600_000));
    assert_eq!(h.stage.next_deadline(), None);
}

#[test]
fn numeric_rolls_only_changed_columns_in_the_direction_of_the_whole_value() {
    let mut h = Host::new(false);
    h.update("a", "109", Transition::Numeric);
    h.settle();
    h.update("a", "110", Transition::Numeric);
    let samples = h.samples("value");
    assert_eq!(samples.len(), 5);
    let old = samples.iter().find(|s| s.glyph == Some('9')).unwrap();
    near(old.rect.y, old.window.unwrap().y);
    assert!(samples.iter().any(|s| s.glyph == Some('0')
        && (s.rect.y - s.window.unwrap().y - 12.).abs() < 0.002
        && s.blur == 2.));
    h.tick(16);
    let samples = h.samples("value");
    let old = samples.iter().find(|s| s.glyph == Some('9')).unwrap();
    assert!(old.rect.y < old.window.unwrap().y && old.blur > 0.);
    assert_eq!(
        samples
            .iter()
            .filter(|s| s.glyph == Some('1') && s.window.is_none() && s.blur == 0.)
            .count(),
        1
    );
    // Reverse before the previous roll settles, then supersede it again. No third layer queues up.
    for value in ["108", "107", "106", "105"] {
        h.update("a", value, Transition::Numeric);
        assert!(h.samples("value").len() <= 6);
        h.tick(10);
    }
    let samples = h.samples("value");
    let latest = samples.iter().find(|s| s.glyph == Some('5')).unwrap();
    assert!(latest.rect.y < latest.window.unwrap().y);
    h.settle();
    assert_eq!(h.samples("value").len(), 3);
    assert!(h.samples("value").iter().all(|s| s.blur == 0.));
}

#[test]
fn blur_crossfade_and_interrupted_font_migration_have_one_live_screen_instance() {
    let mut h = Host::new(false);
    h.update("a", "old", Transition::Blur);
    h.settle();
    h.update("a", "new", Transition::Blur);
    h.tick(39);
    assert!(h.samples("value").iter().all(|s| s.text == "old"));
    h.tick(11);
    let samples = h.samples("value");
    assert_eq!(samples.len(), 2);
    let before = samples.iter().find(|s| s.text == "new").unwrap();
    assert!(before.alpha > 0. && before.scale < 1. && before.blur > 0.);
    h.open();
    let samples = h.samples("value");
    assert_eq!(samples.len(), 1);
    let after = &samples[0];
    near(after.rect.midpoint().x, before.rect.midpoint().x);
    near(after.rect.midpoint().y, before.rect.midpoint().y);
    near(after.scale, before.scale * 13. / 24.);
    for _ in 0..5 {
        h.tick(10);
        assert_eq!(h.samples("value").len(), 1);
    }
    let before = h.samples("value")[0].rect;
    h.input(Input::OutsideDown);
    let after = h.samples("value")[0].rect;
    near(after.midpoint().x, before.midpoint().x);
    near(after.midpoint().y, before.midpoint().y);
    for _ in 0..80 {
        h.tick(10);
        assert_eq!(h.samples("value").len(), 1);
    }
    assert!(h.stage.is_settled());
}

#[test]
fn reduced_migration_fades_at_two_stationary_positions_and_disables_digit_effects() {
    let mut h = Host::new(true);
    h.update("a", "123", Transition::Numeric);
    h.settle();
    let src = h.samples("value")[0].rect;
    h.open();
    let mut destination = None;
    for _ in 0..100 {
        h.tick(10);
        let samples = h.samples("value");
        assert!(samples.len() <= 1);
        if let Some(s) = samples.first() {
            assert!(s.glyph.is_none() && s.blur == 0. && s.scale == 1.);
            if matches!(s.blob, BlobId::Expanded(_)) {
                assert_eq!(*destination.get_or_insert(s.rect), s.rect);
            } else {
                assert_eq!(src, s.rect);
            }
        }
    }
    assert!(destination.unwrap().y > src.y);
    assert!(
        h.stage
            .frame()
            .clusters
            .iter()
            .all(|c| c.couplings().is_empty())
    );
    h.update("a", "120", Transition::Numeric);
    h.tick(10);
    assert_eq!(h.samples("value").len(), 2);
    assert!(
        h.samples("value")
            .iter()
            .all(|s| s.glyph.is_none() && s.blur == 0. && s.scale == 1.)
    );
}

#[test]
fn replacing_an_activity_never_migrates_its_key_to_the_next_activity() {
    let mut h = Host::new(false);
    h.update("first", "same", Transition::Fade);
    h.settle();
    h.update("second", "same", Transition::Fade);
    h.tick(30);
    let first = Owner::Activity(ActivityId::new("sample", "first"));
    let samples = h.samples("value");
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].owner, first);
    assert!(samples[0].alpha < 1.);
    h.tick(40);
    assert_eq!(h.samples("value").len(), 2);
    h.settle();
    assert_eq!(
        h.samples("value")[0].owner,
        Owner::Activity(ActivityId::new("sample", "second"))
    );
}

#[test]
fn fade_scales_around_center_and_button_feedback_is_sampled_from_the_same_geometry() {
    let mut h = Host::new(false);
    h.update("a", "one", Transition::Fade);
    h.settle();
    h.update("a", "two", Transition::Fade);
    h.tick(1);
    let samples = h.samples("value");
    assert_eq!(samples.len(), 2);
    near(samples[0].rect.midpoint().x, samples[1].rect.midpoint().x);
    assert!((samples[1].scale - 0.86).abs() < 0.001);
    assert!(samples.iter().all(|s| s.blur == 0.));
    h.open();
    h.settle();
    let button = h.samples("action")[0].rect;
    h.input(Input::Move(button.midpoint()));
    h.settle();
    near(h.samples("action")[0].button, 1.);
    h.input(Input::Down(button.midpoint()));
    h.settle();
    let hit = &h.samples("action")[0];
    near(hit.button, 2.);
    near(hit.rect.width, button.width * 0.94);
    assert_eq!(hit.rect.midpoint(), button.midpoint());
    h.input(Input::ReducedMotion(true));
    h.settle();
    near(h.samples("action")[0].rect.width, button.width);
}

#[test]
fn reversing_a_blur_before_settle_reuses_the_returning_layer() {
    let mut h = Host::new(false);
    h.update("a", "AAA", Transition::Blur);
    h.settle();
    h.update("a", "BBB", Transition::Blur);
    h.tick(40);
    h.tick(40);
    let alpha = h
        .samples("value")
        .into_iter()
        .find(|s| s.text == "AAA")
        .unwrap()
        .alpha;
    h.update("a", "AAA", Transition::Blur);
    let samples = h.samples("value");
    assert_eq!(samples.len(), 2);
    near(
        samples.iter().find(|s| s.text == "AAA").unwrap().alpha,
        alpha,
    );
    h.tick(50);
    assert_eq!(h.samples("value").len(), 2);
    h.settle();
    assert_eq!(h.samples("value")[0].text, "AAA");
}

#[test]
fn absorbed_anchor_reappears_under_the_returning_content() {
    for reduced in [false, true] {
        let mut h = Host::new(reduced);
        let value = |style| Some(View::text("x", style).key("value"));
        h.input(Input::Command(HostCommand::Upsert(Box::new(
            ActivitySnapshot {
                id: ActivityId::new("sample", "a"),
                priority: 0,
                channel: "default".into(),
                accent: None,
                views: ActivityViews {
                    compact_leading: value(TextStyle::Label),
                    expanded: ExpandedViews {
                        center: value(TextStyle::Title),
                        bottom: Some(
                            View::text("only in Expanded", TextStyle::Caption).key("bottom"),
                        ),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            },
        ))));
        h.settle();
        h.open();
        h.settle();
        assert_eq!(h.stage.frame().blobs.len(), 1);
        let before = h.samples("value")[0].rect;
        let bottom = h.samples("bottom")[0].rect;
        h.input(Input::OutsideDown);
        let samples = h.samples("value");
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].alpha, 1.);
        near(before.midpoint().y, samples[0].rect.midpoint().y);
        if reduced {
            assert_eq!(h.samples("bottom")[0].rect, bottom);
            h.tick(10);
            assert_eq!(h.samples("value")[0].rect, before);
            assert_eq!(h.samples("bottom")[0].rect, bottom);
        }
        h.settle();
        assert_eq!(h.samples("value")[0].blob, BlobId::Anchor(Anchor::Primary));
    }
}

#[test]
fn immediate_timeout_cannot_leave_a_stale_expanded_blob_after_pointer_reconciliation() {
    let mut h = Host::new(false);
    h.input(Input::Move(Point::new(10., 600.)));
    let mut alert = AlertSnapshot::new(ActivityId::new("sample", "zero"), ActivityViews::default());
    alert.duration = Some(Duration::ZERO);
    h.input(Input::Command(HostCommand::Alert(Box::new(alert))));
    h.settle();
    assert!(h.stage.arbiter().decision().expanded.is_none());
    assert!(
        h.stage
            .frame()
            .blobs
            .iter()
            .all(|b| !matches!(b.id, BlobId::Expanded(_)))
    );
    assert_eq!(h.stage.next_deadline(), None);
}

#[test]
fn narrow_work_area_constrains_the_xl_layout_before_positioning_it() {
    use island_core::arbiter::{ChannelOverride, PluginPolicy};
    let mut h = Host::new(false);
    h.input(Input::Viewport(Viewport {
        monitor: Rect::new(0., 0., 500., 800.),
        work: Rect::new(48., 0., 452., 800.),
    }));
    let mut policy = PluginPolicy::default();
    policy.overrides.insert(
        "alert".into(),
        ChannelOverride {
            level: Some(InterruptionLevel::Prominent),
            ..Default::default()
        },
    );
    h.input(Input::Configure("sample".into(), policy));
    h.input(Input::Command(HostCommand::Alert(Box::new(
        AlertSnapshot::new(ActivityId::new("sample", "x"), ActivityViews::default()),
    ))));
    h.settle();
    let rect = h
        .stage
        .frame()
        .blobs
        .iter()
        .find(|b| matches!(b.id, BlobId::Expanded(_)))
        .unwrap()
        .contour
        .rect();
    assert_eq!((rect.x, rect.right()), (56., 492.));
}
