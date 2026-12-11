//! Exercise the shipped battery plugin on its own LuaJIT thread.
#[path = "shadow/official_libs.rs"]
mod official_libs;
#[allow(dead_code)]
#[path = "runtime/support.rs"]
mod support;

use island_core::{
    activity::{
        ActivityId, ActivityViews, AlertEndReason, AlertSnapshot, BANNER_DURATION, ChannelPolicy,
        DEFAULT_ALERT_TTL, ExpandedSize, ExpandedTier, HostCommand, InterruptionLevel, Residency,
    },
    arbiter::Owner,
    layout::{self, CompactKind, Identity, Layout, Monospace, NodeId, Paint, Primitive, Slot},
    stage::StageEvent,
    view::{Color, Rect, ViewKind},
};
use island_script::{PluginEvent, PluginHost, SettingsUpdate, UnloadResult, discover};
use std::fs;
use support::{Fixture, next};

fn fixture() -> Fixture {
    let f = Fixture::new();
    fs::write(
        f.dir.join("plugins/battery.lua"),
        include_bytes!("../../../plugins/battery.lua"),
    )
    .unwrap();
    f
}

fn id(local: &str) -> ActivityId {
    ActivityId::new("battery", local)
}

#[test]
fn discovers_the_header_and_runs_with_the_shipped_power_dll() {
    let f = fixture();
    let [battery] = discover(&f.dir).unwrap().plugins.try_into().unwrap();
    assert_eq!(battery.id, "battery");
    assert_eq!((battery.name.as_str(), battery.api), ("电池", 1));
    assert_eq!(battery.version, "0.1.0");
    assert_eq!(battery.author.as_deref(), Some("Island"));
    assert!(battery.description.is_some_and(|s| !s.trim().is_empty()));
    assert_eq!(battery.settings["low"].as_integer(), Some(20));
    assert_eq!(battery.settings["critical"].as_integer(), Some(10));
    let level = ChannelPolicy::Activity {
        resident: Residency::OnDemand,
    };
    let enabled = |level| ChannelPolicy::Alert {
        level,
        enabled: true,
    };
    let channels = [
        ("level".into(), level),
        ("charging".into(), enabled(InterruptionLevel::Peek)),
        ("low".into(), enabled(InterruptionLevel::Banner)),
        ("critical".into(), enabled(InterruptionLevel::Prominent)),
    ];
    assert_eq!(battery.policy.channels, channels.into());

    let (_, dll) = official_libs::artifacts()
        .find(|(name, _)| *name == "power")
        .unwrap();
    let lib = f.dir.join("lib");
    fs::create_dir_all(lib.join("island")).unwrap();
    fs::copy(dll, lib.join("island/power.dll")).unwrap();

    // A machine without a battery publishes nothing. The outer test chunk acknowledges
    // completion of the unchanged shipped file, in the same VM that owns its watch.
    let runner = Fixture::new();
    runner.plugin(
        "battery",
        r#"
        dofile(island.native("battery.lua"))
        assert(debug.getinfo(assert(package.loaded["island.power"]).status, "S").what == "C")
        island.activity { id = "test-receipt" }
    "#,
    );
    let [mut entry] = discover(&runner.dir).unwrap().plugins.try_into().unwrap();
    entry.settings = battery.settings;
    entry.policy = battery.policy;
    let mut host = PluginHost::new(&lib).unwrap();
    // SAFETY: Both directories contain only the shipped script, the test and the workspace DLL.
    unsafe { host.load(entry, battery.source.parent()) }.unwrap();
    through_receipt(&host);
    unload(&mut host);
}

fn through_receipt(host: &PluginHost) -> Vec<HostCommand> {
    let mut commands = Vec::new();
    loop {
        match next(host) {
            HostCommand::Upsert(s) if s.id == id("test-receipt") => return commands,
            HostCommand::Alert(a) if a.id.plugin.as_ref() == "host" => {
                panic!("plugin error: {a:?}")
            }
            command => commands.push(command),
        }
    }
}

fn unload(host: &mut PluginHost) {
    assert_eq!(host.unload("battery"), UnloadResult::Exited);
    for cmd in host.drain() {
        assert!(
            !matches!(&cmd, HostCommand::Alert(a) if a.id.plugin.as_ref() == "host"),
            "{cmd:?}"
        );
    }
}

// Each sample is consumed only on the watched event. A separate FIFO event publishes
// the receipt after all preceding callbacks, including ones that publish nothing.
const POWER: &str = r#"
    local sample = INITIAL_SAMPLE
    local watched
    island.on("test.sample", function(value) sample = value end)
    island.on("test.sync", function()
        assert(watched, "power watch is inactive")
        island.activity { id = "test-receipt" }
    end)
    return {
        status = function()
            if sample == "error" then return nil, "power status unavailable" end
            local supply, pct, seconds = sample:match("^(%S+)%s*(%S*)%s*(%S*)$")
            local present, ac = supply ~= "absent", supply == "ac"
            return { has_battery = present, plugged = ac, charging = ac, saver = false,
                status = not present and "not_present" or ac and "charging" or "discharging",
                percent = tonumber(pct), remaining_seconds = tonumber(seconds) }
        end,
        watch = function(event)
            assert(event == nil or event == "island.power")
            watched = true
            return { cancel = function()
                local marker = assert(io.open(island.native("cancelled"), "ab"))
                assert(marker:write("cancel\n"))
                assert(marker:close())
                watched = nil
            end }
        end,
    }
"#;

struct Battery {
    host: PluginHost,
    files: Fixture,
}

#[derive(Debug, PartialEq)]
enum Change<'a> {
    Alert(&'a str),
    Dismiss(&'a str),
    EndLevel,
}
use Change::{Alert, Dismiss, EndLevel};

impl Battery {
    fn start(initial: &str) -> (Self, Vec<HostCommand>) {
        let files = fixture();
        let island = files.dir.join("plugins/island");
        fs::create_dir(&island).unwrap();
        fs::write(
            island.join("power.lua"),
            POWER.replace("INITIAL_SAMPLE", &format!("{initial:?}")),
        )
        .unwrap();
        let b = Self {
            host: files.start(),
            files,
        };
        let startup = b.sync(&[]);
        (b, startup)
    }

    fn send(&self, name: &str, value: Option<&str>) {
        assert!(self.host.send(
            "battery",
            PluginEvent::Custom {
                name: name.into(),
                payload: value.map(|s| s.as_bytes().to_vec())
            }
        ));
    }

    #[track_caller]
    fn sync(&self, expected: &[Change<'_>]) -> Vec<HostCommand> {
        self.send("test.sync", None);
        let commands = through_receipt(&self.host);
        let changes: Vec<_> = commands
            .iter()
            .filter_map(|cmd| match cmd {
                HostCommand::Upsert(s) => {
                    assert_eq!(s.id, id("level"));
                    assert_eq!((s.channel.as_ref(), s.priority), ("level", 30));
                    None
                }
                HostCommand::End(key) => {
                    assert_eq!(*key, id("level"));
                    Some(EndLevel)
                }
                HostCommand::Alert(s) => {
                    assert_eq!(s.id, id(&s.channel));
                    Some(Alert(&s.channel))
                }
                HostCommand::Dismiss(key) => {
                    assert_eq!(key.plugin.as_ref(), "battery");
                    Some(Dismiss(&key.id))
                }
            })
            .collect();
        assert_eq!(changes, expected);
        commands
    }

    #[track_caller]
    fn sample(&self, value: &str, expected: &[Change<'_>]) -> Vec<HostCommand> {
        self.send("test.sample", Some(value));
        self.send("island.power", None);
        self.sync(expected)
    }

    fn end(&self, alert: AlertSnapshot, reason: AlertEndReason) {
        let ended = StageEvent::AlertEnded(alert.id, alert.revision, reason);
        assert!(self.host.route(ended));
        self.sync(&[]);
    }

    fn settings(&mut self, low: i64, critical: i64, changes: &[Change<'_>]) -> Vec<HostCommand> {
        let settings = toml::Table::from_iter([
            ("low".into(), low.into()),
            ("critical".into(), critical.into()),
        ]);
        // SAFETY: A replacement would load only this fixture's trusted script and module.
        let update = unsafe { self.host.update_settings("battery", settings, None) }.unwrap();
        assert_eq!(update, SettingsUpdate::Applied);
        self.sync(changes)
    }

    fn unload(mut self) {
        let marker = self.files.dir.join("plugins/cancelled");
        assert!(!marker.exists(), "watch was cancelled before unload");
        unload(&mut self.host);
        assert_eq!(fs::read(marker).unwrap(), b"cancel\n");
    }
}

fn compact(views: &ActivityViews, anchor: Option<&Layout>) -> Layout {
    layout::compact(views, 1920., CompactKind::Single, anchor, false, &Monospace)
}

#[track_caller]
fn text_at<'a>(layout: &'a Layout, slot: Slot, value: &str) -> &'a Primitive {
    layout
        .primitives
        .iter()
        .find(|p| {
            p.path.slot == slot
                && matches!(&p.paint, Paint::Text(t) if t.text.content.as_ref() == value)
        })
        .unwrap_or_else(|| panic!("missing {value:?} in {slot:?}"))
}

fn alert(commands: Vec<HostCommand>, pct: u8) -> AlertSnapshot {
    let a = commands
        .into_iter()
        .find_map(|cmd| match cmd {
            HostCommand::Alert(s) => Some(*s),
            _ => None,
        })
        .expect("battery Alert");
    text_at(
        &compact(&a.views, None),
        Slot::CompactTrailing,
        &format!("{pct}%"),
    );
    // Disable the Compact fallback to require a real Expanded View, even for peek.
    let panel = layout::expanded(
        &a.views,
        a.views.expanded.size.into(),
        1920.,
        false,
        &Monospace,
    );
    assert!(panel.has_elements());
    if a.channel.as_ref() == "low" {
        text_at(&panel, Slot::Center, &format!("剩余 {pct}%"));
        assert_eq!(
            (a.duration, a.ttl),
            (Some(BANNER_DURATION), DEFAULT_ALERT_TTL)
        );
        assert_eq!(a.accent, Some(Color::SEMANTIC_WARNING));
    }
    a
}

fn check_level(commands: &[HostCommand]) {
    let [HostCommand::Upsert(s)] = commands else {
        panic!("expected only the level Activity, got {commands:?}")
    };
    assert_eq!(s.views.expanded.size, ExpandedSize::M);
    let source = compact(&s.views, None);
    assert!(
        source
            .primitives
            .iter()
            .any(|p| p.path.slot == Slot::CompactLeading && matches!(p.paint, Paint::Symbol(_)))
    );
    text_at(&source, Slot::CompactTrailing, "80%");
    let panel = layout::expanded(&s.views, ExpandedTier::M, 1920., false, &Monospace);
    assert!(compact(&s.views, Some(&panel)).primitives.is_empty());
}

fn dismiss_button(a: &AlertSnapshot) -> StageEvent {
    assert_eq!(a.views.expanded.size, ExpandedSize::L);
    let trailing = a
        .views
        .expanded
        .trailing
        .as_ref()
        .expect("critical trailing Slot");
    let ViewKind::Text(metric) = &trailing.kind else {
        panic!("critical percentage")
    };
    assert_eq!(
        (&*metric.content, metric.color),
        ("8%", Some(Color::SEMANTIC_DESTRUCTIVE))
    );
    let panel = layout::expanded(&a.views, ExpandedTier::Xl, 1920., true, &Monospace);
    assert!(panel.primitives.iter().any(|p| p.path.slot == Slot::Leading
        && matches!(p.paint, Paint::Canvas(_))
        && p.rect == Rect::new(24., 20., 64., 64.)));
    assert!(panel.primitives.iter().any(|p| p.path.slot == Slot::Bottom
        && matches!(p.paint, Paint::Progress(_))
        && p.rect == Rect::new(24., 100., 432., 6.)));
    let button = panel
        .buttons()
        .find(|b| b.id == NodeId::Stable(Identity::Key("dismiss".into())))
        .expect("critical dismiss button");
    assert_eq!(button.rect, Rect::new(24., 202., 432., 38.));
    assert_eq!(
        text_at(&panel, Slot::Bottom, "知道了")
            .parent_button
            .as_ref(),
        Some(&button.id)
    );
    text_at(&panel, Slot::Bottom, "请保存正在处理的工作");
    StageEvent::Click {
        owner: Owner::Alert(a.id.clone()),
        node: button.id.clone(),
        path: button.path.clone(),
    }
}

#[test]
fn absent_or_unknown_battery_is_silent_and_withdraws_existing_publications() {
    let (b, startup) = Battery::start("absent 20");
    assert!(startup.is_empty());
    assert!(b.sample("dc ?", &[]).is_empty());
    check_level(&b.sample("dc 80", &[]));
    let low = alert(b.sample("dc 20", &[Alert("low")]), 20);
    assert!(b.sample("error", &[]).is_empty());
    let recovered = alert(b.sample("dc 19", &[Alert("low")]), 19);
    assert_eq!(recovered.id, low.id);
    b.sample("absent 19", &[EndLevel, Dismiss("low")]);
    b.sample("dc 80", &[]);
    b.sample("dc 10", &[Alert("critical")]);
    b.sample("dc ?", &[EndLevel, Dismiss("critical")]);
    assert!(b.sample("dc ?", &[]).is_empty());
    b.unload();
}

#[test]
fn low_rearms_at_23_and_critical_can_be_acknowledged_by_its_layout_key() {
    let (b, startup) = Battery::start("ac 80");
    check_level(&startup);
    b.sample("dc 80", &[]);
    let first = alert(b.sample("dc 20", &[Alert("low")]), 20);
    let updated = alert(b.sample("dc 19", &[Alert("low")]), 19);
    assert_eq!(first.id, updated.id);
    assert_ne!(first.revision, updated.revision);
    b.end(updated, AlertEndReason::Timeout);
    for sample in ["dc 18", "dc 21", "dc 20", "dc 22", "dc 20", "dc 23"] {
        b.sample(sample, &[]);
    }
    b.sample("dc 20", &[Alert("low")]);
    b.sample("dc 21", &[]);
    b.sample("dc 23", &[]);
    let first = alert(
        b.sample("dc 10 300", &[Dismiss("low"), Alert("critical")]),
        10,
    );
    let panel = layout::expanded(&first.views, ExpandedTier::Xl, 1920., true, &Monospace);
    text_at(&panel, Slot::Bottom, "预计剩余 5 分钟");
    let updated = alert(b.sample("dc 8", &[Alert("critical")]), 8);
    assert_eq!(first.id, updated.id);
    assert_ne!(first.revision, updated.revision);
    assert!(b.host.route(dismiss_button(&updated)));
    b.sync(&[Dismiss("critical")]);
    b.sample("dc 7", &[]);

    let charging = alert(b.sample("ac 7", &[Alert("charging")]), 7);
    b.end(charging, AlertEndReason::Suppressed);
    b.sample("ac 8", &[]);
    b.sample("dc 8", &[Alert("critical")]);
    b.sample("ac 8", &[Dismiss("critical"), Alert("charging")]);
    b.sample("dc 20", &[Dismiss("charging"), Alert("low")]);
    b.sample("ac 20", &[Dismiss("low"), Alert("charging")]);
    b.unload();
}

#[test]
fn live_settings_reclassify_the_current_sample_and_move_the_critical_rearm_boundary() {
    let (mut b, _) = Battery::start("dc 80");
    let low = alert(b.sample("dc 20", &[Alert("low")]), 20);
    b.sample("dc 21", &[]);
    let updated = alert(b.settings(25, 10, &[Alert("low")]), 21);
    assert_eq!(low.id, updated.id);
    let critical = alert(b.settings(25, 21, &[Dismiss("low"), Alert("critical")]), 21);
    b.end(critical, AlertEndReason::Timeout);
    for sample in ["dc 20", "dc 23", "dc 21", "dc 24"] {
        b.sample(sample, &[]);
    }
    b.sample("dc 21", &[Alert("critical")]);
    b.unload();
}

#[test]
fn lowering_a_threshold_withdraws_the_alert_and_preserves_hysteresis() {
    let (mut b, _) = Battery::start("dc 80");
    b.sample("dc 10", &[Alert("critical")]);
    b.settings(20, 8, &[Dismiss("critical"), Alert("low")]);
    b.sample("dc 8", &[Dismiss("low")]);
    b.sample("dc 11", &[]);
    b.sample("dc 8", &[Alert("critical")]);
    b.sample("dc ?", &[EndLevel, Dismiss("critical")]);
    let restored = b.sample("dc 7", &[]);
    assert!(matches!(restored.as_slice(), [HostCommand::Upsert(_)]));

    b.sample("dc 23", &[]);
    b.sample("dc 20", &[Alert("low")]);
    b.settings(18, 8, &[Dismiss("low")]);
    b.sample("dc 18", &[]);
    b.unload();
}
