//! Drive the shipped timer through discovery, its plugin thread, and the host's View layout.
#[path = "shadow/files.rs"]
mod files;
#[path = "../src/fs_retry.rs"]
mod fs_retry;
#[path = "common/preview.rs"]
mod preview;

use files::Files;
use island_core::{
    activity::{
        ActivityId, ActivitySnapshot, ActivityViews, AlertEndReason, AlertSnapshot, ChannelPolicy,
        ExpandedSize, HostCommand,
    },
    arbiter::Owner,
    layout::{self, CompactKind, Identity, Layout, Monospace, NodeId, Paint, Primitive, Slot},
    stage::StageEvent,
    view::{Color, ContentTransition, Progress, Rect, Size, Text, TextStyle, View, ViewKind},
};
use island_script::{PluginHost, SettingsUpdate, UnloadResult};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_secs(8);
const WIDTH: f32 = 1920.;
const TIMER_SOURCE: &str = include_str!("../../../plugins/timer.lua");

fn open(settings: &str) -> (Files, PluginHost) {
    let files = Files::in_temp("Island timer");
    let plugins = files.0.join("plugins");
    fs::create_dir(&plugins).unwrap();
    fs::write(plugins.join("timer.lua"), TIMER_SOURCE).unwrap();
    if !settings.is_empty() {
        fs::write(
            files.0.join("config.toml"),
            format!("[plugins.timer.settings]\n{settings}"),
        )
        .unwrap();
    }
    // SAFETY: The only entry in this installation is the unmodified official timer.
    let host = unsafe { PluginHost::open(&files.0, &files.0.join("lib")) }.unwrap();
    (files, host)
}

#[track_caller]
fn receive(host: &PluginHost, deadline: Instant, expected: &str) -> HostCommand {
    deadline
        .checked_duration_since(Instant::now())
        .and_then(|left| host.recv_timeout(left))
        .unwrap_or_else(|| panic!("timed out waiting for {expected}"))
}

#[track_caller]
fn assert_quiet(host: &PluginHost, state: &str) {
    // Observe more than a whole production tick after receiving the state change.
    assert_eq!(
        host.recv_timeout(Duration::from_millis(1500)),
        None,
        "{state}"
    );
}

fn expanded(views: &ActivityViews, alert: bool) -> Layout {
    layout::expanded(views, views.expanded.size.into(), WIDTH, alert, &Monospace)
}

#[track_caller]
fn keyed<'a>(layout: &'a Layout, key: &str) -> &'a Primitive {
    let id = NodeId::Stable(Identity::Key(key.into()));
    layout
        .primitives
        .iter()
        .find(|p| p.id == id)
        .unwrap_or_else(|| panic!("missing Key {key}"))
}

#[track_caller]
fn text(p: &Primitive) -> &Text {
    let Paint::Text(run) = &p.paint else {
        panic!("expected text for {:?}", p.id)
    };
    &run.text
}

#[track_caller]
fn button_label<'a>(layout: &'a Layout, key: &str) -> &'a str {
    let id = &keyed(layout, key).id;
    layout
        .primitives
        .iter()
        .find_map(|p| match &p.paint {
            Paint::Text(run) if p.parent_button.as_ref() == Some(id) => {
                Some(run.text.content.as_ref())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing label for button {key}"))
}

#[track_caller]
fn assert_buttons(layout: &Layout, expected: &[&str]) {
    let mut keys: Vec<_> = layout
        .buttons()
        .map(|p| match &p.id {
            NodeId::Stable(Identity::Key(key)) => key.0.as_ref(),
            id => panic!("expected a keyed button, got {id:?}"),
        })
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, expected);
}

#[track_caller]
fn click(host: &PluginHost, owner: Owner, layout: &Layout, key: &str) {
    let button = keyed(layout, key);
    assert!(
        matches!(button.paint, Paint::Button(_)),
        "{key} must be clickable"
    );
    assert!(host.route(StageEvent::Click {
        owner,
        node: button.id.clone(),
        path: button.path.clone()
    }));
}

struct Timer {
    snapshot: Box<ActivitySnapshot>,
    layout: Layout,
}

impl Timer {
    fn new(snapshot: Box<ActivitySnapshot>) -> Self {
        assert_eq!(snapshot.id, ActivityId::new("timer", "timer"));
        assert_eq!(
            (snapshot.channel.as_ref(), snapshot.priority),
            ("timer", 80)
        );
        assert_eq!(snapshot.views.expanded.size, ExpandedSize::M);
        Self {
            layout: expanded(&snapshot.views, false),
            snapshot,
        }
    }

    fn text(&self, key: &str) -> &str {
        &text(keyed(&self.layout, key)).content
    }

    fn compact_time(&self) -> &str {
        let compact = self.snapshot.views.compact_trailing.as_ref().unwrap();
        let ViewKind::Text(time) = &compact.kind else {
            panic!("expected Compact time")
        };
        &time.content
    }

    fn click(&self, host: &PluginHost, key: &str) {
        click(
            host,
            Owner::Activity(self.snapshot.id.clone()),
            &self.layout,
            key,
        );
    }

    fn assert_preset(&self, minutes: &str, left: &str) {
        assert_eq!(self.text("left"), left);
        assert_eq!(self.text("preset_val"), format!("{minutes}m"));
        assert_eq!(self.text("sub"), format!("{minutes} 分钟预设"));
        assert_eq!(button_label(&self.layout, "toggle"), "开始");
        assert_buttons(&self.layout, &["add", "preset", "toggle"]);
    }
}

fn wait_timer(host: &PluginHost, expected: &str, accept: impl Fn(&Timer) -> bool) -> Timer {
    let deadline = Instant::now() + WAIT;
    loop {
        let command = receive(host, deadline, expected);
        let HostCommand::Upsert(snapshot) = command else {
            panic!("expected {expected}, got {command:?}")
        };
        let timer = Timer::new(snapshot);
        if accept(&timer) {
            return timer;
        }
    }
}

fn next_timer(host: &PluginHost) -> Timer {
    wait_timer(host, "timer Activity", |_| true)
}

fn apply_settings(host: &mut PluginHost, settings: toml::Table) {
    // SAFETY: Each host contains only the timer loaded by this test suite.
    let update = unsafe { host.update_settings("timer", settings, None) }.unwrap();
    assert_eq!(update, SettingsUpdate::Applied);
}

fn update_settings(host: &mut PluginHost, settings: toml::Table) -> Timer {
    apply_settings(host, settings);
    next_timer(host)
}

fn assert_columns(layout: &Layout, reset: &Primitive) {
    let width = (340. - 2. * 10.) / 3.;
    for (i, p) in [keyed(layout, "toggle"), reset, keyed(layout, "add")]
        .into_iter()
        .enumerate()
    {
        assert_eq!(p.path.slot, Slot::Bottom);
        assert!((p.rect.width - width).abs() < 0.001, "{:?}", p.rect);
        assert!(
            (p.rect.x - (20. + i as f32 * (width + 10.))).abs() < 0.001,
            "{:?}",
            p.rect
        );
        assert_eq!((p.rect.y, p.rect.height), (87., 38.));
    }
}

fn ring(layout: &Layout) -> Progress {
    let Paint::Ring(progress) = keyed(layout, "ring").paint else {
        panic!("expected ring")
    };
    progress
}

#[test]
fn discovery_initial_layout_and_migration() {
    let (_files, mut host) = open("");
    let [spec] = host.plugins() else {
        panic!("expected exactly the official timer")
    };
    assert_eq!(spec.id, "timer");
    assert_eq!(spec.name, "计时器");
    assert_eq!((spec.version.as_str(), spec.api), ("0.1.0", 1));
    assert_eq!(spec.author.as_deref(), Some("Island"));
    assert_eq!(
        spec.description.as_deref(),
        Some("常驻倒计时、预设切换、快捷加时与到期提醒")
    );
    assert_eq!(
        spec.settings,
        toml::toml! {
            minutes = 25
            presets = [5, 15, 25, 45]
            step_seconds = 60
            accent = "#FF9F0A"
        }
    );
    assert_eq!(spec.policy.channels.len(), 2);
    assert_eq!(
        spec.policy.channels["timer"],
        ChannelPolicy::DEFAULT_ACTIVITY
    );
    assert_eq!(spec.policy.channels["done"], ChannelPolicy::DEFAULT_ALERT);

    let timer = next_timer(&host);
    preview::check(&host, "timer", "timer", "正在倒计时");
    preview::check(&host, "timer", "done", "计时结束");
    let views = &timer.snapshot.views;
    let expanded = &timer.layout;
    let accent = Color::rgb(0xff9f0a);
    assert_eq!(timer.snapshot.accent, Some(accent));
    assert_eq!(expanded.size, Size::new(380., 144.));
    let compact = layout::compact(views, WIDTH, CompactKind::Single, None, false, &Monospace);
    let minimal = layout::minimal(views, None, &Monospace);
    let icon = NodeId::Stable(Identity::Symbol("Timer".into(), accent));
    for (layout, slot, frame, glyph_side) in [
        (&minimal, Slot::Minimal, Rect::new(2., 2., 22., 22.), 14.),
        (expanded, Slot::Leading, Rect::new(24., 22., 48., 48.), 20.),
    ] {
        let dial = keyed(layout, "ring");
        assert_eq!((dial.path.slot, dial.rect), (slot, frame));
        let progress = ring(layout);
        assert_eq!((progress.value, progress.color), (0., Some(accent)));
        let glyph = layout
            .primitives
            .iter()
            .find(|p| p.id == icon)
            .expect("Timer symbol");
        assert_eq!(glyph.path.slot, slot);
        assert_eq!(
            (glyph.rect.width, glyph.rect.height),
            (glyph_side, glyph_side)
        );
        assert_eq!(glyph.rect.center(), frame.center());
    }
    assert!(
        compact
            .primitives
            .iter()
            .any(|p| p.id == icon && p.path.slot == Slot::CompactLeading)
    );
    for (layout, slot, style) in [
        (&compact, Slot::CompactTrailing, TextStyle::Metric),
        (expanded, Slot::Center, TextStyle::Kpi),
    ] {
        let left = keyed(layout, "left");
        assert_eq!(left.path.slot, slot);
        let t = text(left);
        assert_eq!(
            (t.content.as_ref(), t.style, t.transition),
            ("25:00", style, Some(ContentTransition::Numeric))
        );
    }
    let anchor = layout::compact(
        views,
        WIDTH,
        CompactKind::Single,
        Some(expanded),
        false,
        &Monospace,
    );
    assert!(
        anchor.primitives.is_empty(),
        "both the Timer symbol and left text must migrate"
    );
    assert!(
        layout::minimal(views, Some(expanded), &Monospace)
            .primitives
            .is_empty(),
        "both the ring and Timer symbol must migrate"
    );

    timer.assert_preset("25", "25:00");
    let preset = keyed(expanded, "preset");
    assert_eq!(
        (preset.path.slot, preset.rect),
        (Slot::Trailing, Rect::new(288., 28., 72., 36.))
    );
    for key in ["left", "sub"] {
        let line = keyed(expanded, key);
        assert_eq!((line.path.slot, line.rect.x), (Slot::Center, 88.));
    }
    assert_eq!(button_label(expanded, "add"), "+1 分钟");
    let reset = expanded
        .primitives
        .iter()
        .find(|p| {
            matches!(&p.id, NodeId::Stable(Identity::Child(k, _)) if k.0.as_ref() == "reset_off")
                && matches!(p.paint, Paint::Canvas(_))
        })
        .expect("static reset_off background");
    assert!(reset.parent_button.is_none());
    assert_columns(expanded, reset);
    assert_quiet(&host, "initial full preset");
    assert_eq!(host.unload("timer"), UnloadResult::Exited);
}

#[test]
fn presets_wrap_and_hot_settings_change_the_time_controls_and_accent() {
    let (_files, mut host) = open("");
    let mut timer = next_timer(&host);
    for (minutes, time) in [
        ("45", "45:00"),
        ("5", "05:00"),
        ("15", "15:00"),
        ("25", "25:00"),
    ] {
        timer.click(&host, "preset");
        timer = next_timer(&host);
        timer.assert_preset(minutes, time);
    }
    let settings = toml::toml! {
        minutes = 61.25
        presets = [8.3, 3]
        step_seconds = 7
        accent = "#64D2FF"
    };
    timer = update_settings(&mut host, settings);
    let accent = Some(Color::rgb(0x64d2ff));
    assert_eq!(timer.snapshot.accent, accent);
    assert_eq!(ring(&timer.layout).color, accent);
    assert_eq!(keyed(&timer.layout, "toggle").paint, Paint::Button(accent));
    assert_eq!(button_label(&timer.layout, "add"), "+7 秒");
    timer.assert_preset("61.25", "1:01:15");
    timer.click(&host, "add");
    let added = next_timer(&host);
    assert_eq!(added.text("left"), "1:01:22");
    // left == total again, but both are now greater than the selected preset.
    assert_eq!(ring(&added.layout).value, 0.);
    assert_columns(&added.layout, keyed(&added.layout, "reset"));
    added.click(&host, "reset");
    timer = next_timer(&host);
    timer.assert_preset("61.25", "1:01:15");
    // 8.3 minutes is 498 seconds, even though the binary product is just above 498.
    for (minutes, time) in [("8.3", "08:18"), ("3", "03:00"), ("8.3", "08:18")] {
        timer.click(&host, "preset");
        timer = next_timer(&host);
        timer.assert_preset(minutes, time);
    }
    assert_eq!(host.unload("timer"), UnloadResult::Exited);
}

#[test]
fn invalid_startup_settings_use_defaults_and_empty_presets_use_minutes() {
    let (_files, mut host) =
        open("minutes = 9223372036854775807\nstep_seconds = {}\npresets = false\naccent = 42");
    let initial = next_timer(&host);
    initial.assert_preset("25", "25:00");
    assert_eq!(button_label(&initial.layout, "add"), "+1 分钟");
    assert_eq!(initial.snapshot.accent, Some(Color::rgb(0xff9f0a)));
    initial.click(&host, "preset");
    next_timer(&host).assert_preset("45", "45:00");

    let fixed = update_settings(
        &mut host,
        toml::toml! {
            minutes = 0
            step_seconds = 0
            presets = []
            accent = "#64D2FF"
        },
    );
    fixed.assert_preset("0", "00:00");
    assert_eq!(button_label(&fixed.layout, "add"), "+1 秒");
    fixed.click(&host, "add");
    let added = next_timer(&host);
    assert_eq!(added.text("left"), "00:01");
    added.click(&host, "preset");
    next_timer(&host).assert_preset("0", "00:00");
    assert_eq!(host.unload("timer"), UnloadResult::Exited);
}

#[test]
fn settings_can_publish_the_activity_after_its_first_publication_fails() {
    let files = Files::new();
    files.entry(
        Path::new("timer.lua"),
        "timer",
        &format!(
            "local activity = island.activity
             island.activity = function()
               island.activity = activity
               error('first publication failed')
             end
             {TIMER_SOURCE}"
        ),
    );
    // SAFETY: Only the official timer and the test's one-shot Lua error run in this VM.
    let mut host = unsafe { PluginHost::open(&files.0, &files.0.join("lib")) }.unwrap();
    let HostCommand::Alert(error) = receive(&host, Instant::now() + WAIT, "initial publish error")
    else {
        panic!("expected a host error Alert")
    };
    assert_eq!(error.id, ActivityId::new("host", "timer"));
    let mut settings = host.plugins()[0].settings.clone();
    settings.insert("minutes".into(), 2.into());
    update_settings(&mut host, settings).assert_preset("2", "02:00");
    assert_eq!(host.unload("timer"), UnloadResult::Exited);
}

#[test]
fn a_large_finite_step_still_allows_a_one_second_tick() {
    let (_files, mut host) = open("minutes = -0.0\nstep_seconds = 9223372036854775807");
    let zero = next_timer(&host);
    zero.assert_preset("0", "00:00");
    zero.click(&host, "add");
    let added = next_timer(&host);
    // 2^53 - 1 seconds, the largest safe integer in a Lua number.
    assert_eq!(added.compact_time(), "2501999792983:36:31");
    added.click(&host, "toggle");
    let tick = wait_timer(&host, "decrement after a large step", |t| {
        t.compact_time() < added.compact_time()
    });
    assert_eq!(tick.text("sub"), "正在倒计时");
    assert_eq!(host.unload("timer"), UnloadResult::Exited);
}

#[test]
fn presets_cycle_in_first_seen_order_after_clamping() {
    let (_files, mut host) = open("");
    next_timer(&host);
    // Exercise the plugin's own defensive handling through a low-level Settings event.
    let mut raw = host.plugins()[0].settings.clone();
    raw.extend(
        "minutes = -3\nstep_seconds = -7\n\
        presets = [-9223372036854775808, 2, 0, -1, '2', 0.5, inf, -inf, nan, 'bad', true]"
            .parse::<toml::Table>()
            .unwrap(),
    );
    let mut timer = update_settings(&mut host, raw);
    timer.assert_preset("0", "00:00");
    assert_eq!(button_label(&timer.layout, "add"), "+1 秒");
    // A malformed replacement must keep the previously normalized sequence.
    let mut settings = host.plugins()[0].settings.clone();
    settings.insert("presets".into(), toml::toml! { work = 25 }.into());
    timer = update_settings(&mut host, settings);
    for (minutes, time) in [("2", "02:00"), ("0.5", "00:30"), ("0", "00:00")] {
        timer.click(&host, "preset");
        timer = next_timer(&host);
        timer.assert_preset(minutes, time);
    }
    assert_eq!(host.unload("timer"), UnloadResult::Exited);
}

#[test]
fn dark_accents_are_legible_in_the_activity_and_its_views() {
    let (_files, mut host) = open("");
    next_timer(&host);
    let green = Color::rgb(0x003300).guarded_accent();
    for (raw, expected) in [
        ("#000022", Color::rgb(0x000022).guarded_accent()),
        ("#00330000", green),
        ("#00330080", green),
        // The transparent orange fails on black, so its corrected lightness must also reach 58%.
        ("#FF9F0A00", Color::rgb(0xffab29)),
    ] {
        let mut settings = host.plugins()[0].settings.clone();
        settings.insert("accent".into(), raw.into());
        let timer = update_settings(&mut host, settings);
        let accent = Some(expected);
        assert_eq!(timer.snapshot.accent, accent);
        assert_eq!(ring(&timer.layout).color, accent);
        assert_eq!(keyed(&timer.layout, "toggle").paint, Paint::Button(accent));
    }
    assert_eq!(host.unload("timer"), UnloadResult::Exited);
}

#[test]
fn running_timer_keeps_ticking_through_invalid_and_corrected_settings() {
    let (_files, mut host) = open("minutes = 1\nstep_seconds = 7\naccent = '#64D2FF'");
    next_timer(&host).click(&host, "toggle");
    let running = next_timer(&host);
    assert_eq!(running.text("sub"), "正在倒计时");

    apply_settings(
        &mut host,
        toml::toml! {
            minutes = false
            step_seconds = 2.5
            presets = "bad"
            accent = "#12345G"
        },
    );
    // The new step label distinguishes this Settings event from any queued tick.
    let edited = wait_timer(&host, "rounded step after the invalid edit", |t| {
        button_label(&t.layout, "add") == "+3 秒"
    });
    let tick = wait_timer(&host, "tick after the invalid edit", |t| {
        t.text("left") < edited.text("left")
    });
    assert_eq!(tick.text("sub"), "正在倒计时");
    assert_eq!(tick.text("preset_val"), "1m");
    assert_eq!(ring(&tick.layout).color, Some(Color::rgb(0x64d2ff)));

    apply_settings(
        &mut host,
        toml::toml! {
            minutes = "2"
            step_seconds = "8"
            presets = []
            accent = "#30D158"
        },
    );
    let fixed = wait_timer(&host, "corrected running Activity", |t| {
        button_label(&t.layout, "add") == "+8 秒"
    });
    assert_eq!(fixed.text("sub"), "正在倒计时");
    assert_eq!(fixed.text("preset_val"), "1m");
    assert!(fixed.text("left") <= tick.text("left"));
    assert_eq!(ring(&fixed.layout).color, Some(Color::rgb(0x30d158)));
    let tick = wait_timer(&host, "tick after the corrected edit", |t| {
        t.text("left") < fixed.text("left")
    });
    tick.click(&host, "preset");
    wait_timer(&host, "corrected default preset", |t| {
        t.text("preset_val") == "2m"
    })
    .assert_preset("2", "02:00");
    assert_eq!(host.unload("timer"), UnloadResult::Exited);
}

#[test]
fn running_timer_pauses_resumes_adds_and_resets() {
    let (_files, mut host) = open("minutes = 0.25\nstep_seconds = 1");
    let initial = next_timer(&host);
    assert_eq!(initial.text("left"), "00:15");
    let start = Instant::now();
    initial.click(&host, "toggle");
    let running = next_timer(&host);
    assert_eq!(running.text("sub"), "正在倒计时");
    assert_eq!(button_label(&running.layout, "toggle"), "暂停");
    assert_buttons(&running.layout, &["add", "preset", "reset", "toggle"]);
    let tick = wait_timer(&host, "a decrement", |t| t.text("left") < "00:15");
    assert!(
        start.elapsed() >= Duration::from_secs(1),
        "first tick arrived early"
    );
    if tick.text("left") == "00:14" {
        wait_timer(&host, "two elapsed seconds", |t| t.text("left") < "00:14");
    }
    tick.click(&host, "toggle");
    let paused = wait_timer(&host, "paused Activity", |t| t.text("sub") == "已暂停");
    assert_eq!(button_label(&paused.layout, "toggle"), "继续");
    let left: u8 = paused
        .text("left")
        .strip_prefix("00:")
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..15).contains(&left));
    let progress = 1. - f32::from(left) / 15.;
    let minimal = layout::minimal(&paused.snapshot.views, None, &Monospace);
    assert!((ring(&paused.layout).value - progress).abs() < 0.00001);
    assert_eq!(ring(&paused.layout), ring(&minimal));
    assert_quiet(&host, "paused");

    paused.click(&host, "add");
    let topped_up = next_timer(&host);
    assert_eq!(topped_up.text("left"), format!("00:{:02}", left + 1));
    let progress = 1. - f32::from(left + 1) / 15.;
    assert!((ring(&topped_up.layout).value - progress).abs() < 0.00001);

    let mut settings = host.plugins()[0].settings.clone();
    settings.insert("minutes".into(), 10.into());
    settings.insert("step_seconds".into(), 60.into());
    let updated = update_settings(&mut host, settings);
    assert_eq!(updated.text("left"), topped_up.text("left"));
    assert_eq!(updated.text("preset_val"), "0.25m");
    assert_eq!(updated.text("sub"), "已暂停");
    assert_eq!(ring(&updated.layout), ring(&topped_up.layout));
    updated.click(&host, "toggle");
    let resumed = next_timer(&host);
    assert_eq!(resumed.text("sub"), "正在倒计时");
    assert!(resumed.text("left") <= topped_up.text("left"));
    let tick = wait_timer(&host, "decrement after resume", |t| {
        t.text("left") < topped_up.text("left")
    });
    tick.click(&host, "add");
    let added = wait_timer(&host, "one minute added while running", |t| {
        t.text("left").starts_with("01:")
    });
    assert_eq!(added.text("sub"), "正在倒计时");
    added.click(&host, "reset");
    let reset = wait_timer(&host, "reset Activity", |t| {
        t.text("sub") == "0.25 分钟预设"
    });
    reset.assert_preset("0.25", "00:15");
    assert_quiet(&host, "reset while running");

    reset.click(&host, "toggle");
    let running = next_timer(&host);
    assert_eq!(running.text("sub"), "正在倒计时");
    running.click(&host, "preset");
    let selected = wait_timer(&host, "new preset", |t| t.text("preset_val") == "5m");
    selected.assert_preset("5", "05:00");
    assert_quiet(&host, "switched preset while running");
    selected.click(&host, "toggle");
    let ticking = wait_timer(&host, "first tick of the new preset", |t| {
        t.text("left") < "05:00"
    });
    assert_eq!(ticking.text("sub"), "正在倒计时");
    assert_eq!(host.unload("timer"), UnloadResult::Exited);
}

fn wait_done(host: &PluginHost) -> Box<AlertSnapshot> {
    // Expiry publishes two distinct subjects. The outbox can coalesce earlier running updates.
    let deadline = Instant::now() + WAIT;
    let mut reset = false;
    let mut done = None;
    loop {
        match receive(host, deadline, "reset Activity and done Alert") {
            HostCommand::Upsert(snapshot) => {
                let timer = Timer::new(snapshot);
                if timer.text("sub") == "正在倒计时" {
                    assert_eq!(button_label(&timer.layout, "toggle"), "暂停");
                } else {
                    timer.assert_preset("0.05", "00:03");
                    reset = true;
                }
            }
            HostCommand::Alert(alert) => {
                assert_eq!(alert.id, ActivityId::new("timer", "done"));
                assert_eq!(alert.channel.as_ref(), "done");
                assert_eq!(alert.duration, Some(Duration::from_secs(4)));
                assert_eq!(alert.accent, Some(Color::rgb(0x30d158)));
                assert_eq!(alert.views.expanded.size, ExpandedSize::S);
                assert!(done.replace(alert).is_none(), "duplicate done Alert");
            }
            other => panic!("unexpected command at expiry: {other:?}"),
        }
        if reset && let Some(alert) = done {
            return alert;
        }
    }
}

#[test]
fn expiry_resets_and_done_actions_restart_or_acknowledge() {
    // In LuaJIT, 0.05 * 60 is exactly three whole seconds.
    let (_files, mut host) = open("minutes = 0.05");
    let timer = next_timer(&host);
    timer.assert_preset("0.05", "00:03");
    timer.click(&host, "toggle");
    let first = wait_done(&host);
    let layout = expanded(&first.views, true);
    assert_eq!(layout.size, Size::new(380., 84.));
    let badge = layout
        .primitives
        .iter()
        .find(|p| p.path.slot == Slot::Leading && matches!(p.paint, Paint::Canvas(_)))
        .expect("done badge background");
    assert_eq!(badge.rect, Rect::new(18., 16., 52., 52.));
    let lines: Vec<_> = layout
        .primitives
        .iter()
        .filter(|p| p.path.slot == Slot::Center)
        .map(|p| (text(p).content.as_ref(), p.rect.x))
        .collect();
    assert_eq!(lines, [("计时结束", 82.), ("0.05 分钟预设", 82.)]);
    assert_buttons(&layout, &["ack", "again"]);
    for (key, x) in [("again", 282.), ("ack", 326.)] {
        let button = keyed(&layout, key);
        assert_eq!(button.path.slot, Slot::Trailing);
        assert_eq!(button.rect, Rect::new(x, 24., 36., 36.));
        assert_eq!(button.radius, 18.);
    }
    assert_quiet(&host, "expired with done Alert visible");

    let mut settings = host.plugins()[0].settings.clone();
    settings.insert("accent".into(), "#64D2FF".into());
    update_settings(&mut host, settings).assert_preset("0.05", "00:03");
    let HostCommand::Alert(updated) = receive(&host, Instant::now() + WAIT, "updated done Alert")
    else {
        panic!("expected done Alert after changing its Bell color")
    };
    assert_eq!(updated.id, first.id);
    assert!(updated.revision > first.revision);
    assert_eq!(
        updated.views.compact_leading,
        Some(View::symbol_with(
            "Bell",
            Some(16.),
            Some(Color::rgb(0x64d2ff))
        ))
    );
    let started = Instant::now();
    click(
        &host,
        Owner::Alert(updated.id.clone()),
        &expanded(&updated.views, true),
        "again",
    );
    assert_eq!(
        receive(&host, Instant::now() + WAIT, "dismiss after again"),
        HostCommand::Dismiss(first.id.clone())
    );
    let second = wait_done(&host);
    assert!(started.elapsed() >= Duration::from_secs(3));
    assert!(second.revision > updated.revision);
    click(
        &host,
        Owner::Alert(second.id.clone()),
        &expanded(&second.views, true),
        "ack",
    );
    assert_eq!(
        receive(&host, Instant::now() + WAIT, "dismiss after ack"),
        HostCommand::Dismiss(second.id)
    );
    assert_quiet(&host, "expired and acknowledged");
    assert_eq!(host.unload("timer"), UnloadResult::Exited);
}

#[test]
fn zero_length_round_finishes_immediately_and_timeout_retires_the_alert() {
    let (_files, mut host) = open("minutes = 0");
    let idle = next_timer(&host);
    idle.assert_preset("0", "00:00");
    idle.click(&host, "toggle");
    next_timer(&host).assert_preset("0", "00:00");
    let HostCommand::Alert(done) = receive(&host, Instant::now() + WAIT, "zero-length round")
    else {
        panic!("expected immediate completion")
    };
    assert_eq!(done.id, ActivityId::new("timer", "done"));
    assert!(host.route(StageEvent::AlertEnded(
        done.id,
        done.revision,
        AlertEndReason::Timeout
    )));
    let mut settings = host.plugins()[0].settings.clone();
    settings.insert("accent".into(), "#64D2FF".into());
    update_settings(&mut host, settings).assert_preset("0", "00:00");
    assert_quiet(&host, "done Alert already timed out");
    assert_eq!(host.unload("timer"), UnloadResult::Exited);
}
