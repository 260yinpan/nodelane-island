//! One test process owns both predefined-key overrides and the real plugin thread.
#[path = "shadow/files.rs"]
mod files;
#[path = "../src/fs_retry.rs"]
mod fs_retry;

use files::Files;
use island_core::{
    activity::{ActivityId, ActivitySnapshot, ChannelPolicy, ExpandedSize, HostCommand},
    layout::{self, CompactKind, Identity, Layout, Monospace, NodeId, Paint, Primitive, Slot},
    view::{CanvasOp, Color, Rect, Size},
};
use island_script::{PluginEvent, PluginHost, PluginSpec, SettingsUpdate, UnloadResult, discover};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0},
        System::Threading::{CreateEventW, WaitForSingleObject},
    },
    core::{Owned, w},
};

// island-script does not enable Win32_System_Registry. These are the SDK signatures
// needed by the fixture; only Key owns handles returned by RegCreateKeyExW.
mod registry {
    use std::{ptr, time::Instant};
    use windows::{
        Win32::{Foundation::WIN32_ERROR, Security::SECURITY_ATTRIBUTES},
        core::{GUID, HSTRING, PCWSTR, link, w},
    };

    type Hkey = isize;
    const HKCU: Hkey = -2147483647;
    const HKLM: Hkey = -2147483646;
    const KEY_ALL_ACCESS: u32 = 0xf003f;
    const REG_CREATED_NEW_KEY: u32 = 1;
    const REG_QWORD: u32 = 11;
    const REG_BINARY: u32 = 3;

    link!("advapi32.dll" "system" fn RegCreateKeyExW(parent: Hkey, path: PCWSTR, reserved: u32,
        class: PCWSTR, options: u32, access: u32, security: *const SECURITY_ATTRIBUTES,
        key: *mut Hkey, disposition: *mut u32) -> WIN32_ERROR);
    link!("advapi32.dll" "system" fn RegOverridePredefKey(root: Hkey, replacement: Hkey) -> WIN32_ERROR);
    link!("advapi32.dll" "system" fn RegSetValueExW(key: Hkey, name: PCWSTR, reserved: u32,
        kind: u32, data: *const u8, size: u32) -> WIN32_ERROR);
    link!("advapi32.dll" "system" fn RegDeleteTreeW(parent: Hkey, path: PCWSTR) -> WIN32_ERROR);
    link!("advapi32.dll" "system" fn RegCloseKey(key: Hkey) -> WIN32_ERROR);

    fn cleanup(operation: &str, status: WIN32_ERROR) {
        if let Err(error) = status.ok() {
            if std::thread::panicking() {
                eprintln!("{operation}: {error}");
            } else {
                panic!("{operation}: {error}");
            }
        }
    }

    pub struct Key(Hkey);

    impl Key {
        fn create(parent: Hkey, path: PCWSTR) -> (Self, u32) {
            let (mut handle, mut disposition) = (0, 0);
            // SAFETY: The caller keeps parent and the terminated path live; both outputs are writable.
            let status = unsafe {
                RegCreateKeyExW(
                    parent,
                    path,
                    0,
                    PCWSTR::null(),
                    0,
                    KEY_ALL_ACCESS,
                    ptr::null(),
                    &mut handle,
                    &mut disposition,
                )
            };
            status.ok().expect("RegCreateKeyExW");
            (Self(handle), disposition)
        }

        pub fn child(&self, path: &str) -> Self {
            Self::create(self.0, PCWSTR(HSTRING::from(path).as_ptr())).0
        }

        pub fn delete_tree(&self, path: &HSTRING) -> WIN32_ERROR {
            // SAFETY: self owns the parent; the terminated subkey name lives across the call.
            unsafe { RegDeleteTreeW(self.0, PCWSTR(path.as_ptr())) }
        }

        fn set(&self, name: PCWSTR, kind: u32, value: u64) -> Instant {
            let data = value.to_le_bytes();
            let start = Instant::now();
            // SAFETY: self owns the open key, name is a wide literal and data has eight bytes.
            unsafe { RegSetValueExW(self.0, name, 0, kind, data.as_ptr(), 8) }
                .ok()
                .expect("RegSetValueExW");
            start
        }

        pub fn start(&self, value: u64) -> Instant {
            self.set(w!("LastUsedTimeStart"), REG_QWORD, value)
        }

        pub fn stop(&self, value: u64) -> Instant {
            self.set(w!("LastUsedTimeStop"), REG_QWORD, value)
        }

        pub fn binary(&self, name: PCWSTR, value: u64) {
            self.set(name, REG_BINARY, value);
        }
    }

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: This handle was returned by a successful create and is closed exactly once.
            cleanup("RegCloseKey", unsafe { RegCloseKey(self.0) });
        }
    }

    pub struct PrivateTree {
        parent: Key,
        name: HSTRING,
        pub root: Key,
    }

    impl PrivateTree {
        pub fn redirect() -> Self {
            let parent = Key::create(HKCU, w!("Software\\IslandTest")).0;
            let name = HSTRING::from(format!("privacy-{:?}", GUID::new().unwrap()));
            let (root, disposition) = Key::create(parent.0, PCWSTR(name.as_ptr()));
            assert_eq!(
                disposition, REG_CREATED_NEW_KEY,
                "private key already exists"
            );
            // Install the cleanup guard before the first process-wide override.
            let tree = Self { parent, name, root };
            for (predefined, name) in [(HKCU, "HKCU"), (HKLM, "HKLM")] {
                let replacement = tree.root.child(name);
                // SAFETY: Both mappings are private to this executable. Windows retains a
                // reference to the replacement after RegOverridePredefKey succeeds.
                unsafe { RegOverridePredefKey(predefined, replacement.0) }
                    .ok()
                    .expect("RegOverridePredefKey");
            }
            tree
        }
    }

    impl Drop for PrivateTree {
        fn drop(&mut self) {
            // SAFETY: Null restores each process mapping. The retained real parent and
            // unique child name restrict deletion to this fixture, even on partial setup.
            let (machine, user) =
                unsafe { (RegOverridePredefKey(HKLM, 0), RegOverridePredefKey(HKCU, 0)) };
            let delete = self.parent.delete_tree(&self.name);
            cleanup("restoring HKLM", machine);
            cleanup("restoring HKCU", user);
            cleanup("deleting private registry tree", delete);
        }
    }
}

const PLUGIN: &str = include_str!("../../../plugins/privacy.lua");
const STORE: &str =
    r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";
const LIMIT: Duration = Duration::from_millis(750);
const MIC: Color = Color::SEMANTIC_WARNING;
const CAM: Color = Color::SEMANTIC_DESTRUCTIVE;

struct Running(PluginHost);

impl Drop for Running {
    fn drop(&mut self) {
        // PluginHost::drop retires asynchronously. Join before restoring the real roots
        // or releasing the readiness event, including when a snapshot assertion panics.
        self.0
            .unload_with_timeout("privacy", Duration::from_secs(10));
    }
}

fn start_plugin(files: &Files, ready: HANDLE) -> (Running, PluginSpec) {
    // Keep the shipped entry intact for discovery. The test-only entry executes that
    // exact chunk with the discovered identity, policy and Settings on a real host.
    let driver = format!(
        r#"
        local ffi = require "ffi"
        ffi.cdef [[
            int __stdcall SetEvent(void *event);
            int __stdcall GetHandleInformation(void *handle, uint32_t *flags);
        ]]
        local flags = ffi.new("uint32_t[1]")
        local events, pending = {{}}, {{}}
        local wait, idle_wakes, idle = island.wait, 0, true
        island.wait = function(handle, callback)
            local ticket = wait(handle, function(...)
                if idle then idle_wakes = idle_wakes + 1 end
                return callback(...)
            end)
            events[#events + 1] = handle
            pending[ticket] = true
            local cancel = ticket.cancel
            ticket.cancel = function(self)
                for _, event in ipairs(events) do
                    assert(ffi.C.GetHandleInformation(event, flags) ~= 0, "event closed before cancellation")
                end
                cancel(self)
                pending[self] = nil
            end
            return ticket
        end
        local function forbidden_timer()
            island.alert {{ id = "fixture-forbidden-timer" }}
            error("privacy registered a timer")
        end
        island.after, island.every = forbidden_timer, forbidden_timer
        local function plugin(...)
{PLUGIN}
        end
        plugin()

        local function signal() assert(ffi.C.SetEvent(ffi.cast("void *", {})) ~= 0) end
        assert(#events == 4, "expected one wait per private capability root")
        island.on("fixture.begin-writes", function()
            assert(idle_wakes == 0, "privacy woke before any registry change")
            idle = false
            signal()
        end)
        island.on("unload", function()
            assert(next(pending) == nil, "privacy left a wait registered")
            for _, event in ipairs(events) do
                assert(ffi.C.GetHandleInformation(event, flags) == 0, "privacy left an event open")
            end
            signal()
        end)
        signal()
    "#,
        ready.0 as usize
    );
    files.entry(Path::new("driver.lua"), "driver", &driver);
    fs::write(files.0.join("plugins/privacy.lua"), PLUGIN).unwrap();
    let [mut driver, plugin] = discover(&files.0)
        .unwrap()
        .plugins
        .try_into()
        .expect("driver and privacy entries");
    assert_eq!(driver.id, "driver");
    assert_eq!(plugin.id, "privacy");
    assert_eq!(plugin.name, "隐私指示");
    assert_eq!(
        plugin.description.as_deref(),
        Some("麦克风与摄像头实时占用隐私指示")
    );
    assert_eq!(plugin.author.as_deref(), Some("Island"));
    assert_eq!((plugin.version.as_str(), plugin.api), ("0.1.0", 1));
    assert_eq!(plugin.settings.len(), 1);
    assert_eq!(plugin.settings["show_app_name"].as_bool(), Some(true));
    assert_eq!(plugin.policy.channels.len(), 1);
    assert_eq!(
        plugin.policy.channels["capture"],
        ChannelPolicy::DEFAULT_ACTIVITY
    );
    driver.id.clone_from(&plugin.id);
    driver.source.clone_from(&plugin.source);
    driver.settings.clone_from(&plugin.settings);
    driver.policy.clone_from(&plugin.policy);
    let mut host = Running(PluginHost::new(&files.0.join("lib")).unwrap());
    // SAFETY: Only the repository plugin and this fixture run in the redirected process.
    unsafe { host.0.load(driver, None) }.unwrap();
    (host, plugin)
}

fn barrier(ready: HANDLE, host: &PluginHost) {
    // SAFETY: The caller owns the auto-reset event until after the plugin exits.
    let result = unsafe { WaitForSingleObject(ready, 10_000) };
    assert_eq!(
        result,
        WAIT_OBJECT_0,
        "plugin initialization/idle barrier: {:?}",
        host.try_recv()
    );
}

fn receive(host: &PluginHost, start: Instant, step: &str) -> HostCommand {
    let command = host.recv_timeout(LIMIT.saturating_sub(start.elapsed()));
    let elapsed = start.elapsed();
    eprintln!("{step}: {elapsed:?}");
    assert!(
        elapsed <= LIMIT,
        "{step} took {elapsed:?} (budget {LIMIT:?})"
    );
    command.unwrap_or_else(|| panic!("{step}: missing host command"))
}

fn texts(layout: &Layout, slot: Slot) -> Vec<&str> {
    layout
        .primitives
        .iter()
        .filter_map(|p| match &p.paint {
            Paint::Text(run) if p.path.slot == slot => Some(run.text.content.as_ref()),
            _ => None,
        })
        .collect()
}

enum Capture<'a> {
    Microphone,
    Camera,
    /// Camera and microphone app labels in their visible column order.
    Both(&'a str, &'a str),
}

fn assert_symbol(p: &Primitive, slot: Slot, name: &str, color: Color, size: f32) {
    let Paint::Symbol(s) = &p.paint else {
        panic!("expected {name} in {slot:?}, got {p:?}")
    };
    assert_eq!(p.path.slot, slot);
    assert_eq!(
        (s.name.as_ref(), s.color, s.size),
        (name, Some(color), Some(size))
    );
}

fn check_minimal(layout: &Layout, name: &str, color: Color, both: bool) {
    assert_eq!(layout.primitives.len(), if both { 2 } else { 1 });
    assert_symbol(
        &layout.primitives[0],
        Slot::Minimal,
        name,
        color,
        if both { 14. } else { 16. },
    );
    if both {
        let Paint::Canvas(dot) = &layout.primitives[1].paint else {
            panic!("missing microphone indicator")
        };
        assert_eq!((dot.width, dot.height), (22., 22.));
        assert_eq!(
            dot.ops.as_ref(),
            &[
                CanvasOp::Rect {
                    rect: Rect::new(14., 14., 8., 8.),
                    corner: 4.,
                    color: Color::ISLAND_BG
                },
                CanvasOp::Rect {
                    rect: Rect::new(15., 15., 6., 6.),
                    corner: 3.,
                    color: MIC
                },
            ]
        );
    }
}

fn check_pills(layout: &Layout, camera: &str, microphone: &str) {
    let backgrounds: Vec<_> = layout
        .primitives
        .iter()
        .filter_map(|p| {
            let Paint::Canvas(c) = &p.paint else {
                return None;
            };
            if p.path.slot != Slot::Bottom || (c.width, c.height) != (165., 38.) {
                return None;
            }
            assert_eq!(
                c.ops.as_ref(),
                &[CanvasOp::Rect {
                    rect: Rect::new(0., 0., 165., 38.),
                    corner: 19.,
                    color: Color::SURFACE_SUBTLE
                }]
            );
            assert_eq!((p.rect.width, p.rect.height), (165., 38.));
            Some(p.rect)
        })
        .collect();
    let [left, right] = backgrounds.as_slice() else {
        panic!("expected two pill backgrounds: {backgrounds:?}")
    };
    assert_eq!((right.x - left.right(), right.y), (10., left.y));
    assert_eq!(
        texts(layout, Slot::Bottom),
        ["摄像头", camera, "麦克风", microphone]
    );
    for (key, value, pill) in [("cam_app", camera, left), ("mic_app", microphone, right)] {
        let text = layout
            .primitives
            .iter()
            .find(|p| p.id == NodeId::Stable(Identity::Key(key.into())))
            .unwrap();
        assert!(matches!(&text.paint, Paint::Text(run) if run.text.content.as_ref() == value));
        assert!(
            text.rect.width > 0. && pill.contains(text.rect.center().0, text.rect.center().1),
            "{key} must be visible inside its own pill: {text:?}"
        );
    }
}

fn check(command: HostCommand, capture: Capture<'_>, compact_app: &str, expanded_app: &str) {
    let HostCommand::Upsert(snapshot) = command else {
        panic!("expected privacy Upsert, got {command:?}")
    };
    let ActivitySnapshot {
        id,
        channel,
        priority,
        accent,
        views,
    } = *snapshot;
    assert_eq!(id, ActivityId::new("privacy", "main"));
    assert_eq!((channel.as_ref(), priority), ("capture", 95));
    let (color, size, subtitle, status, icons): (_, _, _, _, &[_]) = match capture {
        Capture::Microphone => (
            MIC,
            ExpandedSize::S,
            "正在使用麦克风",
            "收音中",
            &[("Mic", MIC)],
        ),
        Capture::Camera => (
            CAM,
            ExpandedSize::S,
            "正在使用摄像头",
            "拍摄中",
            &[("Video", CAM)],
        ),
        Capture::Both(..) => (
            CAM,
            ExpandedSize::M,
            "正在使用摄像头与麦克风",
            "",
            &[("Video", CAM), ("Mic", MIC)],
        ),
    };
    assert_eq!(accent, Some(color));
    assert_eq!(views.expanded.size, size);
    let compact = |anchor| {
        layout::compact(
            &views,
            1280.,
            CompactKind::Single,
            anchor,
            false,
            &Monospace,
        )
    };
    let closed = compact(None);
    assert_eq!(closed.primitives.len(), icons.len() + 1);
    assert_eq!(texts(&closed, Slot::CompactTrailing), [compact_app]);

    let expanded = layout::expanded(&views, size.into(), 1280., false, &Monospace);
    let both = matches!(capture, Capture::Both(..));
    check_minimal(
        &layout::minimal(&views, None, &Monospace),
        icons[0].0,
        color,
        both,
    );
    for (source, &(name, tint)) in closed.primitives.iter().zip(icons) {
        assert_symbol(source, Slot::CompactLeading, name, tint, 16.);
        let target = expanded
            .primitives
            .iter()
            .find(|p| p.id == source.id)
            .unwrap_or_else(|| panic!("missing Expanded target for {name}"));
        let (slot, size) = if both && name == "Mic" {
            (Slot::Trailing, 20.)
        } else {
            (Slot::Leading, 24.)
        };
        assert_symbol(target, slot, name, tint, size);
    }
    let app = NodeId::Stable(Identity::Key("app".into()));
    assert_eq!(closed.primitives.last().unwrap().id, app);
    assert!(expanded.primitives.iter().any(|p| p.id == app
        && p.path.slot == Slot::Center
        && matches!(&p.paint, Paint::Text(run) if run.text.content.as_ref() == expanded_app)));
    assert!(texts(&expanded, Slot::Leading).is_empty());
    assert_eq!(texts(&expanded, Slot::Center), [expanded_app, subtitle]);
    match capture {
        Capture::Both(camera, microphone) => {
            assert_eq!(expanded.size, Size::new(380., 144.));
            assert!(texts(&expanded, Slot::Trailing).is_empty());
            check_pills(&expanded, camera, microphone);
        }
        _ => {
            assert_eq!(expanded.size, Size::new(380., 84.));
            assert_eq!(texts(&expanded, Slot::Trailing), [status]);
            assert!(views.expanded.bottom.is_none());
        }
    }
    assert!(
        compact(Some(&expanded)).primitives.is_empty(),
        "Compact retained a migrated element"
    );
}

fn settings(host: &mut PluginHost, show: bool) -> HostCommand {
    let settings = [("show_app_name".into(), toml::Value::Boolean(show))]
        .into_iter()
        .collect();
    let start = Instant::now();
    // SAFETY: This is the same trusted plugin and temporary directory as at load.
    let result = unsafe { host.update_settings("privacy", settings, None) }.unwrap();
    assert_eq!(
        result,
        SettingsUpdate::Applied,
        "expected a live Settings listener"
    );
    receive(host, start, "Settings")
}

#[test]
fn privacy_tracks_private_consent_changes_and_redacts_live_views() {
    use Capture::{Both, Camera, Microphone};
    let files = Files::new();
    let tree = registry::PrivateTree::redirect();
    let root = |hive: &str, sensor: &str| tree.root.child(&format!(r"{hive}\{STORE}\{sensor}"));
    let user_mic = root("HKCU", "microphone");
    let user_cam = root("HKCU", "webcam");
    let machine_mic = root("HKLM", "microphone");
    let machine_cam = root("HKLM", "webcam");
    let desktop = files
        .0
        .join("Alpha录音.EXE")
        .display()
        .to_string()
        .replace('\\', "#");
    let mic = user_mic.child(&format!(r"NonPackaged\{desktop}"));
    let cam = machine_cam.child("Island.ZuluCam_fixture");
    let shared = machine_mic.child("Island.ZuluCam_fixture");
    let duplicate = user_mic.child("Other.ZuluCam_fixture");
    let third = user_cam.child("Island.Beta_fixture");
    for app in [&mic, &cam, &shared, &duplicate, &third] {
        app.stop(0);
    }

    user_cam.child("Island.MissingStop_fixture").start(10);
    let invalid = machine_cam.child("Island.BinaryStop_fixture");
    invalid.start(10);
    invalid.binary(w!("LastUsedTimeStop"), 0);
    let invalid = machine_mic.child("Island.BinaryStart_fixture");
    invalid.binary(w!("LastUsedTimeStart"), 10);
    invalid.stop(0);
    let zero = user_mic.child("Island.ZeroStart_fixture");
    zero.start(0);
    zero.stop(0);

    // SAFETY: The fixture owns this unnamed auto-reset event across the plugin's lifetime.
    let ready = unsafe { Owned::new(CreateEventW(None, false, false, None).unwrap()) };
    let (mut host, original) = start_plugin(&files, *ready);
    barrier(*ready, &host.0);
    assert_eq!(
        host.0.recv_timeout(Duration::from_millis(100)),
        None,
        "idle plugin emitted output"
    );
    assert!(host.0.send(
        "privacy",
        PluginEvent::Custom {
            name: "fixture.begin-writes".into(),
            payload: None
        }
    ));
    barrier(*ready, &host.0);
    assert_eq!(host.0.try_recv(), None);

    // These adjacent FILETIMEs all round to the same Lua double. Reversing their
    // order exercises both comparisons regardless of registry enumeration order.
    const BASE: u64 = (1 << 55) + 16;
    let next = |start, step| receive(&host.0, start, step);
    check(
        next(mic.start(BASE), "microphone start"),
        Microphone,
        "Alpha录音",
        "Alpha录音",
    );
    check(
        next(cam.start(BASE + 1), "camera start"),
        Both("ZuluCam", "Alpha录音"),
        "ZuluCam +1",
        "ZuluCam、Alpha录音",
    );
    check(
        next(mic.start(BASE + 2), "reverse FILETIME order"),
        Both("ZuluCam", "Alpha录音"),
        "Alpha录音 +1",
        "Alpha录音、ZuluCam",
    );
    check(
        next(shared.start(BASE), "same app on both sensors"),
        Both("ZuluCam", "Alpha录音 +1"),
        "Alpha录音 +1",
        "Alpha录音、ZuluCam",
    );
    check(
        next(duplicate.start(BASE + 3), "newer duplicate in second hive"),
        Both("ZuluCam", "ZuluCam +1"),
        "ZuluCam +1",
        "ZuluCam、Alpha录音",
    );
    check(
        next(third.start(BASE - 1), "third distinct app"),
        Both("ZuluCam +1", "ZuluCam +1"),
        "ZuluCam +2",
        "ZuluCam 等 3 个应用",
    );

    check(
        settings(&mut host.0, false),
        Both("拍摄中", "收音中"),
        "音视频",
        "摄像头与麦克风",
    );
    check(
        settings(&mut host.0, true),
        Both("ZuluCam +1", "ZuluCam +1"),
        "ZuluCam +2",
        "ZuluCam 等 3 个应用",
    );
    let next = |start, step| receive(&host.0, start, step);
    check(
        next(third.stop(BASE + 9), "third app stop"),
        Both("ZuluCam", "ZuluCam +1"),
        "ZuluCam +1",
        "ZuluCam、Alpha录音",
    );
    check(
        next(duplicate.stop(BASE + 9), "duplicate stop"),
        Both("ZuluCam", "Alpha录音 +1"),
        "Alpha录音 +1",
        "Alpha录音、ZuluCam",
    );
    check(
        next(shared.stop(BASE + 9), "shared app stop"),
        Both("ZuluCam", "Alpha录音"),
        "Alpha录音 +1",
        "Alpha录音、ZuluCam",
    );
    check(
        next(mic.stop(BASE + 9), "microphone stop"),
        Camera,
        "ZuluCam",
        "ZuluCam",
    );
    check(
        settings(&mut host.0, false),
        Camera,
        "摄像头",
        "摄像头使用中",
    );
    assert_eq!(
        receive(&host.0, cam.stop(BASE + 9), "camera stop"),
        HostCommand::End(ActivityId::new("privacy", "main"))
    );
    assert_eq!(host.0.unload("privacy"), UnloadResult::Exited);
    // SAFETY: ready is still owned. The unload observer signaled before the thread exited.
    assert_eq!(
        unsafe { WaitForSingleObject(*ready, 0) },
        WAIT_OBJECT_0,
        "expected all four waits cancelled before closing their events"
    );

    // Start the uninstrumented, discovered entry with one active app and missing
    // HKLM capability roots. The initial scan must publish without another write.
    tree.root
        .child("HKLM")
        .delete_tree(&STORE.into())
        .ok()
        .unwrap();
    mic.stop(0);
    // SAFETY: This is the shipped entry, still running with both predefined roots redirected.
    unsafe { host.0.load(original, None) }.unwrap();
    let initial = host
        .0
        .recv_timeout(Duration::from_secs(10))
        .expect("initial microphone snapshot");
    check(initial, Microphone, "Alpha录音", "Alpha录音");
    check(
        settings(&mut host.0, false),
        Microphone,
        "麦克风",
        "麦克风使用中",
    );
    assert_eq!(host.0.unload("privacy"), UnloadResult::Exited);
}
