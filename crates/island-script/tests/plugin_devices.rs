//! The shipped devices Plugin, from Header discovery through the snapshots placed by the host.
#[allow(dead_code)]
#[path = "runtime/support.rs"]
mod support;

use island_core::{
    activity::{AlertId, AlertSnapshot, ChannelPolicy, HostCommand, InterruptionLevel},
    layout::{self, CompactKind, Layout, Monospace, Paint, Primitive, Slot},
    view::{CanvasOp, Color, Rect, Size},
};
use island_script::{PluginEvent, PluginHost, SettingsUpdate, UnloadResult, discover};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};
use support::{Fixture, Gate};
use windows::{Win32::System::LibraryLoader::GetModuleHandleW, core::HSTRING};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn installation() -> Fixture {
    let files = Fixture::new();
    fs::copy(
        workspace().join("plugins/devices.lua"),
        files.dir.join("plugins/devices.lua"),
    )
    .unwrap();
    files
}

fn install_devices_dll(files: &Fixture) -> PathBuf {
    // Standalone cargo test builds no distribution DLL. Pin the artifact to this worktree.
    let target = workspace().join("target");
    let triple = "x86_64-pc-windows-msvc";
    let exe = std::env::current_exe().unwrap();
    let profile = exe.ancestors().nth(2).expect("Cargo profile directory");
    let name = profile.file_name().unwrap().to_str().unwrap();
    let build = Command::new(env!("CARGO"))
        .current_dir(workspace())
        .args(["build", "--locked", "--lib", "-p", "island-devices"])
        .args(["--profile", if name == "debug" { "dev" } else { name }])
        .args(["--target", triple, "--target-dir"])
        .arg(&target)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let lib = files.dir.join("lib/island");
    fs::create_dir_all(&lib).unwrap();
    let dll = lib.join("devices.dll");
    fs::copy(
        target.join(triple).join(name).join("island_devices.dll"),
        &dll,
    )
    .unwrap();
    dll
}

#[test]
fn distributed_plugin_declares_two_alert_channels_and_starts_silently() {
    let files = installation();
    let plugins = discover(&files.dir).unwrap().plugins;
    let [spec] = &plugins[..] else {
        panic!("expected just the devices Plugin")
    };
    assert_eq!(spec.id, "devices");
    assert_eq!(spec.policy.channels.len(), 2);
    for (name, level) in [
        ("connected", InterruptionLevel::Banner),
        ("disconnected", InterruptionLevel::Peek),
    ] {
        assert_eq!(
            spec.policy.channels[name],
            ChannelPolicy::Alert {
                level,
                enabled: true
            }
        );
    }
    let dll = HSTRING::from(
        install_devices_dll(&files)
            .canonicalize()
            .unwrap()
            .as_path(),
    );
    let mut host = files.start();

    // A hidden Presentation leaves no entry in the router. The pump drops the last strong
    // reference after dispatch, so a slow native enumeration cannot masquerade as silence.
    let id: Arc<str> = "startup-probe".into();
    let pending = Arc::downgrade(&id);
    assert!(host.send("devices", PluginEvent::Presentation(id, None)));
    let deadline = Instant::now() + Duration::from_secs(15);
    while pending.strong_count() != 0 {
        assert_eq!(host.recv_timeout(Duration::from_millis(10)), None);
        assert!(
            Instant::now() < deadline,
            "devices never returned to its message pump"
        );
    }
    assert!(host.generation("devices").unwrap().is_active());
    // SAFETY: Query the exact installed module without taking a second loader reference.
    unsafe { GetModuleHandleW(&dll) }.unwrap();
    update_settings(&mut host, "#FFD60A", false);
    assert_eq!(host.recv_timeout(Duration::from_millis(300)), None);
    assert_eq!(host.unload("devices"), UnloadResult::Exited);
}

fn update_settings(host: &mut PluginHost, accent: &str, show_disconnected: bool) {
    let mut settings = host.plugins()[0].settings.clone();
    settings.insert("accent".into(), accent.into());
    settings.insert("show_disconnected".into(), show_disconnected.into());
    // SAFETY: Only the copied workspace Plugin and the modules installed by this test are reachable.
    let result = unsafe { host.update_settings("devices", settings, None) }.unwrap();
    assert_eq!(
        result,
        SettingsUpdate::Applied,
        "Settings must apply in the running VM"
    );
}

// Only require("island.devices") is substituted. Keep the real inbox, timer handles,
// publication registry and layout. The call trace survives retirement of the host outbox.
const MODULE: &str = r#"
local ffi = require "ffi"
ffi.cdef [[ int SetEvent(void*); unsigned long WaitForSingleObject(void*, unsigned long); ]]
local function signal() assert(ffi.C.SetEvent(ffi.cast("void*", ready)) ~= 0) end
local after = island.after
island.on("fixture.settled", function() after(251, signal) end)
island.on("fixture.hold", function()
  signal()
  assert(ffi.C.WaitForSingleObject(ffi.cast("void*", resume), 5000) == 0)
end)

local trace = island.native("calls.txt")
local function record(line)
  -- UCRT's N flag keeps a concurrent DLL build from inheriting the trace handle.
  local file = assert(io.open(trace, "abN"))
  assert(file:write(line, "\n"))
  assert(file:close())
end
local function row(id, online, kind)
  kind = kind or id
  return { id="endpoint/" .. id, kind=kind, name=kind .. " wireless peripheral with a long display name",
           bluetooth=true, connected=online }
end
local data = { rows={row("known", true, "phone"), row("headphones", false)}, events={} }
if list_error then data.rows = nil end
island.on("fixture.data", function(code)
  assert(loadstring("local s, row = ...\n" .. code, "@fixture.data"))(data, row)
end)

island.after = function(ms, fn)
  record("after " .. ms)
  local pending = true
  local timer = after(ms, function() pending = false; record("fire"); fn() end)
  local cancel = timer.cancel
  function timer:cancel()
    if pending then pending = false; record("cancel timer") end
    cancel(self)
  end
  return timer
end
local every, warn = island.every, island.log.warn
island.every = function(...) record("every"); return every(...) end
island.log.warn = function(...) record(table.concat({...}, " ")); warn(...) end
return {
  list = function()
    record("list")
    if not data.rows then return nil, "fixture list failure" end
    return data.rows
  end,
  watch = function(event)
    record("watch " .. (event or "island.devices"))
    if watch_error then return nil, "fixture watch failure" end
    return { cancel = function() record("cancel watch") end }
  end,
  poll = function()
    record("poll")
    local events = data.events
    data.events = {}
    for _, e in ipairs(events) do e.action = e.connected and "connected" or "disconnected" end
    return events
  end,
}
"#;

struct Devices {
    host: PluginHost,
    files: Fixture,
    ready: Gate,
    resume: Gate,
}

enum Startup {
    Ready,
    WatchError,
    ListError,
}

impl Devices {
    fn new(startup: Startup) -> Self {
        let files = installation();
        let (ready, resume) = (Gate::new(), Gate::new());
        let module = files.dir.join("plugins/island");
        fs::create_dir(&module).unwrap();
        fs::write(
            module.join("devices.lua"),
            format!(
                "local ready, resume, watch_error, list_error = {}, {}, {}, {}\n{MODULE}",
                ready.raw(),
                resume.raw(),
                matches!(startup, Startup::WatchError),
                matches!(startup, Startup::ListError),
            ),
        )
        .unwrap();
        Self {
            host: files.start(),
            files,
            ready,
            resume,
        }
    }

    fn post(&self, name: &str, payload: Option<&str>) {
        assert!(self.host.send(
            "devices",
            PluginEvent::Custom {
                name: name.into(),
                payload: payload.map(|s| s.as_bytes().to_vec()),
            }
        ));
    }

    fn data(&self, lua: &str) {
        self.post("fixture.data", Some(lua));
    }

    fn changed(&self, lua: &str) {
        self.data(lua);
        self.post("island.devices", None);
    }

    // Deliver the burst in one inbox batch, then hold the pump before any due timers.
    fn hold_after_events(&self, enqueue: impl FnOnce()) {
        self.post("fixture.hold", None);
        self.ready.wait();
        enqueue();
        self.post("fixture.hold", None);
        self.resume.open();
        self.ready.wait();
        assert_eq!(
            self.host.drain(),
            [],
            "published before the debounce timer fired"
        );
    }

    fn settled(&self) -> Vec<HostCommand> {
        self.post("fixture.settled", None);
        self.ready.wait();
        self.host.drain()
    }

    fn trace(&self) -> String {
        fs::read_to_string(self.files.dir.join("plugins/calls.txt")).unwrap()
    }
}

impl Drop for Devices {
    fn drop(&mut self) {
        // Release a held callback on assertion failure before its borrowed HANDLEs go away.
        self.resume.open();
        self.host.unload("devices");
    }
}

const KINDS: [(&str, &str, &str); 7] = [
    ("headphones", "Headphones", "耳机"),
    ("speaker", "Volume", "音频输出"),
    ("microphone", "Mic", "音频输入"),
    ("phone", "Phone", "手机音频"),
    ("camera", "Video", "视频设备"),
    ("bluetooth", "Bluetooth", "蓝牙设备"),
    ("unrecognized", "Bluetooth", "蓝牙设备"),
];

fn device_id(device: &str) -> AlertId {
    AlertId::new("devices", &format!("device:endpoint/{device}"))
}

fn alert<'a>(commands: &'a [HostCommand], device: &str, channel: &str) -> &'a AlertSnapshot {
    let id = device_id(device);
    let snapshot = commands
        .iter()
        .find_map(|cmd| match cmd {
            HostCommand::Alert(a) if a.id == id => Some(a.as_ref()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing {id:?} in {commands:?}"));
    assert_eq!(snapshot.channel.as_ref(), channel);
    assert_eq!(snapshot.duration, Some(Duration::from_secs(3)));
    assert_eq!(snapshot.ttl, Duration::from_secs(10));
    snapshot
}

fn placed(layout: &Layout, slot: Slot) -> impl Iterator<Item = &Primitive> {
    layout
        .primitives
        .iter()
        .filter(move |p| p.path.slot == slot)
}

fn text(layout: &Layout, slot: Slot, expected: &str) -> Option<Color> {
    placed(layout, slot)
        .find_map(|p| match &p.paint {
            Paint::Text(run) if run.text.content.as_ref() == expected => Some(run.text.color),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing {expected:?} in {slot:?}: {layout:?}"))
}

fn symbol(layout: &Layout, slot: Slot, name: &str) -> Option<Color> {
    placed(layout, slot)
        .find_map(|p| match &p.paint {
            Paint::Symbol(s) if s.name.as_ref() == name => Some(s.color),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing symbol {name} in {slot:?}: {layout:?}"))
}

fn layouts(a: &AlertSnapshot) -> (Layout, Layout) {
    let v = &a.views;
    let compact = layout::compact(v, 320., CompactKind::Single, None, true, &Monospace);
    let expanded = layout::expanded(v, v.expanded.size.into(), 1920., true, &Monospace);
    assert_eq!(expanded.size, Size::new(380., 84.));
    for l in [&compact, &expanded] {
        for p in &l.primitives {
            let r = p.rect;
            assert!(
                r.x >= 0.
                    && r.y >= 0.
                    && r.width > 0.
                    && r.height > 0.
                    && r.right() <= l.size.width + 0.001
                    && r.bottom() <= l.size.height + 0.001,
                "{p:?}"
            );
        }
    }
    let span = |slot| {
        let mut rects = placed(&compact, slot).map(|p| p.rect);
        let first = rects
            .next()
            .expect("both Compact Slots have visible content");
        let (left, right) = rects.fold((first.x, first.right()), |(l, r), p| {
            (l.min(p.x), r.max(p.right()))
        });
        assert!(
            right - left <= 132.001,
            "{slot:?} spans {left}..{right} DIP"
        );
        (left, right)
    };
    assert!(span(Slot::CompactTrailing).0 - span(Slot::CompactLeading).1 >= 19.999);
    (compact, expanded)
}

fn check_battery(compact: &Layout, expanded: &Layout, percent: u8, color: Color) {
    let label = format!("{percent}%");
    assert_eq!(
        text(compact, Slot::CompactTrailing, &label),
        Some(Color::SEMANTIC_POSITIVE)
    );
    text(expanded, Slot::Trailing, &label);
    let rings: Vec<_> = placed(expanded, Slot::Trailing)
        .filter_map(|p| match p.paint {
            Paint::Ring(r) => Some((r.value, r.color, p.rect.width, p.rect.height)),
            _ => None,
        })
        .collect();
    assert_eq!(rings, [(f32::from(percent) / 100., Some(color), 22., 22.)]);
}

#[test]
fn both_presentations_place_the_device_kind_name_status_and_settled_battery() {
    let devices = Devices::new(Startup::Ready);
    let rows = |online| {
        KINDS
            .map(|(id, _, _)| format!("row('{id}', {online})"))
            .join(",")
    };
    for online in [true, false] {
        let channel = if online { "connected" } else { "disconnected" };
        devices.hold_after_events(|| {
            devices.changed(&format!("s.events = {{{}}}", rows(online)));
            // The event carries no battery. Only the later snapshot has it. A disconnected
            // device may remain in list() with connected=false, or disappear altogether.
            devices.data(&format!("s.rows = {{{}}}", rows(online)));
            devices.data(if online {
                "s.rows[1].battery = 85; s.rows[2].battery = 15"
            } else {
                "table.remove(s.rows, 1)"
            });
        });
        devices.resume.open();
        let commands = devices.settled();
        assert_eq!(commands.len(), KINDS.len(), "{commands:?}");
        for (id, icon, label) in KINDS {
            let a = alert(&commands, id, channel);
            let (compact, expanded) = layouts(a);
            let name = format!("{id} wireless peripheral with a long display name");
            for (l, slot) in [(&compact, Slot::CompactLeading), (&expanded, Slot::Leading)] {
                symbol(l, slot, icon);
            }
            text(&compact, Slot::CompactLeading, &name);
            text(&expanded, Slot::Center, &name);
            let subtitle = if online {
                format!("已连接 · {label}")
            } else {
                format!("{label}已断开连接")
            };
            text(&expanded, Slot::Center, &subtitle);
            let battery = match (online, id) {
                (true, "headphones") => Some((85, Color::SEMANTIC_POSITIVE)),
                (true, "speaker") => Some((15, Color::SEMANTIC_WARNING)),
                _ => None,
            };
            if let Some((percent, color)) = battery {
                check_battery(&compact, &expanded, percent, color);
            } else {
                assert!(
                    !placed(&expanded, Slot::Trailing).any(|p| matches!(p.paint, Paint::Ring(_)))
                );
                text(
                    &compact,
                    Slot::CompactTrailing,
                    if online { "已连接" } else { "已断开" },
                );
                if online {
                    symbol(&expanded, Slot::Trailing, "Check");
                }
            }
        }
    }
}

#[test]
fn bursts_rearm_only_the_same_device_and_idle_does_no_work() {
    let devices = Devices::new(Startup::Ready);
    assert_eq!(devices.settled(), []);
    assert_eq!(devices.trace(), "list\nwatch island.devices\n");
    devices.hold_after_events(|| {
        // Both phones share their kind and display name. Only their endpoint ids differ.
        devices
            .changed("s.rows = {}; s.events = {row('known', false, 'phone'), row('phone', true)}");
        devices.changed("s.events = {row('known', true, 'phone'), row('ghost', true)}");
        devices.data("s.rows = {row('known', true, 'phone'), row('phone', true)}");
    });
    devices.resume.open();
    let commands = devices.settled();
    assert_eq!(commands.len(), 1, "{commands:?}");
    alert(&commands, "phone", "connected");
    let trace = devices.trace();
    let count = |call| trace.lines().filter(|line| *line == call).count();
    assert_eq!(count("poll"), 2);
    assert_eq!(count("after 250"), 4);
    assert_eq!(count("cancel timer"), 1);
    assert_eq!(count("fire"), 3);
    assert_eq!(count("list"), 4);
    assert_eq!(count("every"), 0);
    assert_eq!(devices.settled(), []);
    assert_eq!(
        devices.trace(),
        trace,
        "idle Plugin continued accessing devices"
    );
}

#[test]
fn settings_suppress_disconnect_dismiss_the_old_alert_and_recolor_the_next_connection() {
    let mut devices = Devices::new(Startup::Ready);
    devices.changed("s.rows = {row('headphones', true)}; s.events = {row('headphones', true)}");
    let commands = devices.settled();
    assert_eq!(commands.len(), 1);
    assert_eq!(
        alert(&commands, "headphones", "connected").accent,
        Some(Color::ACCENT_DEFAULT)
    );

    update_settings(&mut devices.host, "#FFD60A", false);
    // Even a stale connected event must settle to the retained disconnected row.
    devices.changed("s.rows = {row('headphones', false)}; s.events = {row('headphones', true)}");
    assert_eq!(
        devices.settled(),
        [HostCommand::Dismiss(device_id("headphones"))]
    );

    devices.hold_after_events(|| {
        devices.changed("s.events = {row('headphones', true)}");
        devices.data("s.rows = {row('headphones', true)}; s.rows[1].battery = 15");
    });
    devices.resume.open();
    let commands = devices.settled();
    assert_eq!(commands.len(), 1);
    let a = alert(&commands, "headphones", "connected");
    let accent = Some(Color::rgba(0xFFD6_0AFF));
    assert_eq!(a.accent, accent);
    let (compact, expanded) = layouts(a);
    assert_eq!(symbol(&compact, Slot::CompactLeading, "Headphones"), accent);
    assert_eq!(symbol(&expanded, Slot::Leading, "Headphones"), accent);
    let fill = CanvasOp::Rect {
        rect: Rect::new(0., 0., 52., 52.),
        corner: 14.,
        color: Color::rgba(0xFFD6_0A33),
    };
    assert!(
        placed(&expanded, Slot::Leading)
            .any(|p| matches!(&p.paint, Paint::Canvas(c) if c.ops.contains(&fill))),
        "missing 20% accent fill on the recolored badge"
    );
    check_battery(&compact, &expanded, 15, Color::SEMANTIC_WARNING);
}

#[test]
fn unload_cancels_the_native_watch_and_each_outstanding_timer() {
    let mut devices = Devices::new(Startup::Ready);
    devices.hold_after_events(|| {
        devices.changed("s.events = {row('speaker', true), row('camera', true)}");
    });
    // The pump has armed both timers and cannot dispatch either before retirement.
    assert!(devices.host.send("devices", PluginEvent::Unload));
    devices.resume.open();
    assert_eq!(devices.host.unload("devices"), UnloadResult::Exited);
    let trace = devices.trace();
    let (setup, cleanup) = trace.split_once("after 250\nafter 250\n").expect(&trace);
    assert_eq!(setup, "list\nwatch island.devices\npoll\n");
    let mut cancellations: Vec<_> = cleanup.lines().collect();
    cancellations.sort_unstable();
    assert_eq!(
        cancellations,
        ["cancel timer", "cancel timer", "cancel watch"]
    );
    assert_eq!(devices.host.drain(), []);
}

#[test]
fn watch_failure_is_reported_and_leaves_the_plugin_quiet() {
    let mut devices = Devices::new(Startup::WatchError);
    devices.changed("s.rows = {row('camera', true)}; s.events = {row('camera', true)}");
    assert_eq!(devices.settled(), []);
    let trace = devices.trace();
    let warning = trace
        .strip_prefix("list\nwatch island.devices\n")
        .expect(&trace);
    assert_eq!(warning.lines().count(), 1, "{warning}");
    assert!(warning.contains("fixture watch failure"), "{warning}");
    assert!(devices.host.generation("devices").unwrap().is_active());
    assert_eq!(devices.host.unload("devices"), UnloadResult::Exited);
    assert_eq!(devices.trace(), trace);
}

#[test]
fn a_failed_list_preserves_the_first_real_change_and_last_known_state() {
    let devices = Devices::new(Startup::ListError);
    // Only the phone changed after watch started. The camera was already online.
    devices.changed(
        "s.rows = {row('camera', true), row('phone', true)}; s.events = {row('phone', true)}",
    );
    let commands = devices.settled();
    assert_eq!(commands.len(), 1);
    alert(&commands, "phone", "connected");

    devices.changed("s.rows = nil; s.events = {row('phone', false)}");
    assert_eq!(devices.settled(), []);
    assert_eq!(devices.trace().matches("fixture list failure").count(), 2);

    devices.changed("s.rows = {}; s.events = {row('phone', false)}");
    let commands = devices.settled();
    assert_eq!(commands.len(), 1);
    alert(&commands, "phone", "disconnected");
}
