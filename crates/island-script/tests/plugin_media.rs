//! Run the distributed media plugin in its own VM and lay out its published Views.
#[path = "shadow/official_libs.rs"]
mod official_libs;
#[path = "common/preview.rs"]
mod preview;
#[allow(
    dead_code,
    reason = "shared runtime support also builds native test modules"
)]
#[path = "runtime/support.rs"]
mod support;

use island_core::{
    activity::{ActivityId, ActivitySnapshot, ChannelPolicy, HostCommand, Presentation},
    arbiter::Owner,
    layout::{self, CompactKind, Identity, Layout, Monospace, NodeId, Paint, Primitive, Slot},
    stage::StageEvent,
    view::{CanvasOp, Color, Rect, Size, View, ViewKind},
};
use island_script::{PluginEvent, PluginHost, SettingsUpdate, UnloadResult, discover};
use std::{
    collections::BTreeMap,
    fs,
    time::{Duration, Instant},
};
use support::{Fixture, Gate};
use windows::{Win32::System::LibraryLoader::GetModuleHandleW, core::HSTRING};

fn plugin_files() -> Fixture {
    let files = Fixture::new();
    fs::write(
        files.dir.join("plugins/media.lua"),
        include_bytes!("../../../plugins/media.lua"),
    )
    .unwrap();
    files
}

fn install_libraries(files: &Fixture) {
    let lib = files.dir.join("lib/island");
    fs::create_dir_all(&lib).unwrap();
    for (name, artifact) in official_libs::artifacts() {
        if matches!(name, "media" | "utf8") {
            fs::copy(artifact, lib.join(format!("{name}.dll"))).unwrap();
        }
    }
}

#[test]
fn discover_reads_the_official_media_header_settings_and_channel() {
    let files = plugin_files();
    let [spec] = discover(&files.dir).unwrap().plugins.try_into().unwrap();
    assert_eq!(spec.source, files.dir.join("plugins/media.lua"));
    assert_eq!(spec.id, "media");
    assert_eq!(spec.name, "正在播放");
    assert_eq!(
        spec.description.as_deref(),
        Some("系统媒体会话曲目状态与播控")
    );
    assert_eq!(spec.version, "0.1.0");
    assert_eq!(spec.author.as_deref(), Some("Island"));
    assert_eq!(spec.api, 1);
    assert_eq!(
        spec.settings,
        toml::Table::from_iter([
            ("accent".into(), "#30D158".into()),
            ("show_progress".into(), true.into()),
        ])
    );
    assert_eq!(
        spec.policy.channels,
        BTreeMap::from([("playback".into(), ChannelPolicy::DEFAULT_ACTIVITY)])
    );
}

#[test]
fn original_plugin_loads_and_releases_the_distributed_media_dll() {
    let files = plugin_files();
    install_libraries(&files);
    // Keep the distributed source and both native loaders intact. A directory entry
    // with the same Header acknowledges return from the plugin even without a session.
    let entry = files.dir.join("plugins/media");
    fs::create_dir(&entry).unwrap();
    fs::rename(files.dir.join("plugins/media.lua"), entry.join("media.lua")).unwrap();
    let (header, _) = include_str!("../../../plugins/media.lua")
        .split_once("]]")
        .unwrap();
    fs::write(entry.join("init.lua"), format!(
        "{header}]]\nrequire 'media'\nisland.activity {{ id = 'fixture-ready', channel = 'playback' }}\n"
    )).unwrap();
    let dll = HSTRING::from(files.dir.join("lib/island/media.dll").as_path());
    let loaded = || {
        // SAFETY: Query by absolute path without taking or releasing a loader reference.
        unsafe { GetModuleHandleW(&dll) }.is_ok()
    };
    let mut host = files.start();
    let deadline = Instant::now() + Duration::from_secs(10);
    let check_output = |command| match command {
        HostCommand::Upsert(s) => assert_eq!(s.id, playback_id()),
        HostCommand::End(id) => assert_eq!(id, playback_id()),
        other => panic!("unexpected command during startup: {other:?}"),
    };
    loop {
        let command = host
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the distributed plugin did not finish starting");
        if matches!(&command, HostCommand::Upsert(s) if s.id == ActivityId::new("media", "fixture-ready"))
        {
            break;
        }
        check_output(command);
    }
    assert!(
        loaded(),
        "the plugin did not load its distributed media.dll"
    );
    host.drain().into_iter().for_each(check_output);
    assert_eq!(host.unload("media"), UnloadResult::Exited);
    assert!(!loaded(), "the generation retained media.dll after unload");
    for command in host.drain() {
        assert!(matches!(command, HostCommand::End(_)), "{command:?}");
    }
}

// Only this temporary package.path module differs from the distribution. The watch
// posts through island.h. Virtual time dispatches the original timer callback on
// the real plugin thread, independently of the test runner's scheduling latency.
const MEDIA_MODULE: &str = r##"
local ffi = require "ffi"
ffi.cdef [[
    typedef struct {
        uint32_t abi_version, size;
        int (*post)(uint64_t, const char *, const char *, size_t);
    } FixtureApiPrefix;
    int SetEvent(void *);
]]
local api = ffi.cast("const FixtureApiPrefix *", island.native_api())
local handle = island.native_handle()
local function post(event) assert(api.post(handle, event, nil, 0) == 0) end
local function record(line)
    local file = assert(io.open(island.native("fixture.log"), "ab"))
    assert(file:write(line, "\n"))
    assert(file:close())
end

island.on("fixture.sync", function() post("fixture.ack") end)
island.on("fixture.ack", function()
    assert(ffi.C.SetEvent(ffi.cast("void *", GATE_HANDLE)) ~= 0)
end)
local warn = island.log.warn
island.log.warn = function(...)
    local args = {}
    for i = 1, select("#", ...) do args[i] = tostring(select(i, ...)) end
    record("warn " .. table.concat(args, " "))
    return warn(...)
end
if VIRTUAL_CLOCK then
    island.every = function(ms, callback)
        record("every " .. ms)
        local elapsed = 0
        local sub = island.on("fixture.advance", function(delta)
            elapsed = elapsed + tonumber(delta)
            if elapsed >= ms then
                elapsed = 0
                callback()
            end
        end)
        local cancel = sub.cancel
        function sub:cancel()
            cancel(self)
            self.cancel = cancel
            record("cancel")
        end
        return sub
    end
end

-- A 1 x 1 opaque red RGBA PNG.
local png = string.char(
    137,80,78,71,13,10,26,10,0,0,0,13,73,72,68,82,0,0,0,1,0,0,0,1,8,6,0,0,0,
    31,21,196,137,0,0,0,13,73,68,65,84,120,156,99,248,207,192,240,31,0,5,0,1,
    255,137,153,61,29,0,0,0,0,73,69,78,68,174,66,96,130)
local scenario, position, watched = "INITIAL_SESSION", 64, nil
island.on("fixture.session", function(name)
    scenario = name
    position = name == "last" and 124.25 or 64
    if watched then post(watched) end
end)
island.on("fixture.position", function(value) position = assert(tonumber(value)) end)

local media = {}
function media.watch(event)
    watched = event or "island.media"
    record("watch " .. watched)
    post(watched)
    return {cancel = function()
        watched = nil
        record("unwatch")
    end}
end
function media.current()
    if scenario == "absent" then return nil end
    if scenario == "error" then return nil, "fixture media read failed" end
    local playing = scenario ~= "paused" and scenario ~= "closed"
    local unnamed = scenario == "untitled" or scenario == "album_only"
    return {
        title = unnamed and "" or scenario:match("^track:(.+)$") or "夜航",
        artist = unnamed and "" or "林声", album = scenario == "untitled" and "" or "潮汐",
        app_id = "fixture.player", playing = playing,
        status = playing and "playing" or (scenario == "closed" and "closed" or "paused"),
        cover = scenario == "png" and png or (scenario == "corrupt" and "bad PNG" or nil),
        position = position, duration = scenario == "live" and 0 or (scenario == "last" and 125.5 or 125),
        can_play = true, can_pause = scenario ~= "no_toggle", can_toggle = scenario ~= "no_toggle",
        can_previous = scenario ~= "no_previous", can_next = scenario ~= "no_next", can_seek = false,
    }
end
for _, name in ipairs({"previous", "toggle", "next", "play", "pause", "seek"}) do
    media[name] = function() record("control " .. name); return true end
end
return media
"##;

struct Playback {
    host: PluginHost,
    files: Fixture,
    ack: Gate,
}

enum Clock {
    Virtual,
    Host,
}

impl Playback {
    fn start() -> Self {
        let playback = Self::with_session("absent", Clock::Virtual, "");
        assert_eq!(playback.host.try_recv(), None, "absent session at startup");
        playback
    }

    fn with_session(initial: &str, clock: Clock, config: &str) -> Self {
        let files = plugin_files();
        install_libraries(&files);
        fs::write(files.dir.join("config.toml"), config).unwrap();
        let module = files.dir.join("plugins/island");
        fs::create_dir(&module).unwrap();
        let ack = Gate::new();
        fs::write(
            module.join("media.lua"),
            MEDIA_MODULE
                .replace("GATE_HANDLE", &ack.raw().to_string())
                .replace("INITIAL_SESSION", initial)
                .replace(
                    "VIRTUAL_CLOCK",
                    match clock {
                        Clock::Virtual => "true",
                        Clock::Host => "false",
                    },
                ),
        )
        .unwrap();
        fs::write(files.dir.join("plugins/fixture.log"), "").unwrap();
        let playback = Self {
            host: files.start(),
            files,
            ack,
        };
        playback.sync();
        playback
    }

    fn send(&self, event: &str, payload: Option<&str>) {
        assert!(self.host.send(
            "media",
            PluginEvent::Custom {
                name: event.into(),
                payload: payload.map(|s| s.as_bytes().to_vec()),
            }
        ));
    }

    fn sync(&self) {
        // If a fixture command itself posted island.media, its callbacks precede the ack.
        self.send("fixture.sync", None);
        self.ack.wait();
    }

    fn session(&self, scenario: &str) {
        self.send("fixture.session", Some(scenario));
        self.sync();
    }

    fn present(&self, presentation: Option<Presentation>) {
        assert!(self.host.send(
            "media",
            PluginEvent::Presentation("playback".into(), presentation)
        ));
        self.sync();
    }

    fn click(&self, layout: &Layout, key: &str) {
        let button = primitive(layout, key);
        assert!(matches!(button.paint, Paint::Button(_)), "{key}");
        assert!(self.host.route(StageEvent::Click {
            owner: Owner::Activity(playback_id()),
            node: button.id.clone(),
            path: button.path.clone(),
        }));
        self.sync();
    }

    fn settings(&mut self, accent: impl Into<toml::Value>, show_progress: impl Into<toml::Value>) {
        let settings = toml::Table::from_iter([
            ("accent".into(), accent.into()),
            ("show_progress".into(), show_progress.into()),
        ]);
        // SAFETY: The original entry and its test-local modules remain trusted on reload.
        let result = unsafe { self.host.update_settings("media", settings, None) }.unwrap();
        assert_eq!(
            result,
            SettingsUpdate::Applied,
            "Settings must apply to the live generation"
        );
        self.sync();
    }

    fn advance(&self, millis: u32) {
        self.send("fixture.advance", Some(&millis.to_string()));
        self.sync();
    }

    fn second(&self) {
        self.advance(1000);
    }

    fn snapshot(&self) -> ActivitySnapshot {
        let [command] = self.host.drain().try_into().expect("one playback command");
        upsert(command)
    }

    fn trace(&self) -> String {
        fs::read_to_string(self.files.dir.join("plugins/fixture.log")).unwrap()
    }

    fn assert_timers(&self, expected: usize) {
        let trace = self.trace();
        let mut active = 0;
        for line in trace.lines() {
            if let Some(period) = line.strip_prefix("every ") {
                assert_eq!(period, "1000", "{trace}");
                assert_eq!(active, 0, "overlapping timers:\n{trace}");
                active += 1;
            } else if line == "cancel" {
                assert_eq!(active, 1, "{trace}");
                active -= 1;
            }
        }
        assert_eq!(active, expected, "{trace}");
    }

    fn drain_transition(&self) {
        // A Presentation or Settings change can publish an immediate playback snapshot.
        for command in self.host.drain() {
            upsert(command);
        }
    }

    fn assert_quiet(&self) {
        self.assert_timers(0);
        self.drain_transition();
        for _ in 0..3 {
            self.second();
            assert_eq!(self.host.try_recv(), None);
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        // Join before the borrowed Win32 event and temporary module go out of scope.
        self.host.unload("media");
    }
}

fn playback_id() -> ActivityId {
    ActivityId::new("media", "playback")
}

fn upsert(command: HostCommand) -> ActivitySnapshot {
    let HostCommand::Upsert(s) = command else {
        panic!("expected playback Upsert, got {command:?}")
    };
    assert_eq!(s.id, playback_id());
    assert_eq!((&*s.channel, s.priority), ("playback", 70));
    *s
}

fn compact(s: &ActivitySnapshot, expanded: Option<&Layout>) -> Layout {
    layout::compact(
        &s.views,
        1280.,
        CompactKind::Single,
        expanded,
        false,
        &Monospace,
    )
}

fn expanded(s: &ActivitySnapshot) -> Layout {
    layout::expanded(
        &s.views,
        s.views.expanded.size.into(),
        1280.,
        false,
        &Monospace,
    )
}

fn primitive<'a>(layout: &'a Layout, key: &str) -> &'a Primitive {
    let id = NodeId::Stable(Identity::Key(key.into()));
    layout
        .primitives
        .iter()
        .find(|p| p.id == id)
        .unwrap_or_else(|| panic!("missing Key {key}"))
}

fn near(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() < 0.001,
        "expected {expected}, got {actual}"
    );
}

fn has_text(layout: &Layout, content: &str) -> bool {
    layout
        .primitives
        .iter()
        .any(|p| matches!(&p.paint, Paint::Text(run) if run.text.content.as_ref() == content))
}

fn progress(layout: &Layout) -> Option<f32> {
    layout.primitives.iter().find_map(|p| match p.paint {
        Paint::Progress(value) => Some(value.value),
        _ => None,
    })
}

fn assert_timeline(layout: &Layout, elapsed: u32, total: u32) {
    assert_eq!(layout.size, Size::new(380., 204.));
    for seconds in [elapsed, total] {
        assert!(
            has_text(layout, &format!("{}:{:02}", seconds / 60, seconds % 60)),
            "missing timestamp for {seconds} seconds"
        );
    }
    near(
        progress(layout).expect("visible progress"),
        elapsed as f32 / total as f32,
    );
}

fn assert_folded(snapshot: &ActivitySnapshot, can_expand_details: bool) -> Layout {
    let layout = expanded(snapshot);
    assert_eq!(layout.size, Size::new(380., 144.));
    assert_eq!(progress(&layout), None);
    assert!(compact(snapshot, Some(&layout)).primitives.is_empty());
    let toggle = NodeId::Stable(Identity::Key("toggle_details".into()));
    assert_eq!(
        layout.primitives.iter().any(|p| p.id == toggle),
        can_expand_details
    );
    layout
}

#[test]
fn decoded_and_fallback_covers_keep_their_size_and_migrate_with_the_title_and_spectrum() {
    let p = Playback::start();
    // Alternate from valid bytes to both types of fallback in the same Activity.
    for (scenario, title, artist) in [
        ("png", "夜航", "林声"),
        ("album_only", "正在播放", "潮汐"),
        ("png", "夜航", "林声"),
        ("corrupt", "夜航", "林声"),
        ("untitled", "正在播放", "未知艺术家"),
        ("png", "夜航", "林声"),
    ] {
        p.session(scenario);
        let snapshot = p.snapshot();
        let single = compact(&snapshot, None);
        let minimal = layout::minimal(&snapshot.views, None, &Monospace);
        let large = expanded(&snapshot);
        assert_eq!(single.size, Size::new(168., 34.));
        assert_eq!(minimal.size, Size::new(26., 26.));
        assert_timeline(&large, 64, 125);
        assert!(has_text(&large, artist));
        for (layout, image_side, radius, glyph_side) in [
            (&single, 20., 6., 16.),
            (&minimal, 22., 11., 16.),
            (&large, 56., 16., 24.),
        ] {
            if scenario == "png" {
                let cover = primitive(layout, "cover");
                let Paint::Image(image) = &cover.paint else {
                    panic!("expected decoded cover")
                };
                assert_eq!(
                    (cover.rect.width, cover.rect.height, cover.radius),
                    (image_side, image_side, radius)
                );
                assert_eq!(&image.bgra[..4], &[0, 0, 255, 255]);
            } else {
                assert!(
                    !layout
                        .primitives
                        .iter()
                        .any(|p| matches!(p.paint, Paint::Image(_)))
                );
                let icon = primitive(layout, "cover_icon");
                assert!(matches!(&icon.paint, Paint::Symbol(s) if &*s.name == "Music"));
                assert_eq!(
                    (icon.rect.width, icon.rect.height),
                    (glyph_side, glyph_side)
                );
            }
        }
        for layout in [&single, &large] {
            assert!(
                matches!(&primitive(layout, "title").paint, Paint::Text(t) if &*t.text.content == title)
            );
            assert!(matches!(
                primitive(layout, "spectrum").paint,
                Paint::Canvas(_)
            ));
        }
        assert!(
            compact(&snapshot, Some(&large)).primitives.is_empty(),
            "{scenario}"
        );
    }
}

fn bars(layout: &Layout, expected_color: Color) -> [f32; 7] {
    let spectrum = primitive(layout, "spectrum");
    let Paint::Canvas(canvas) = &spectrum.paint else {
        panic!("expected a spectrum Canvas")
    };
    assert_eq!((spectrum.rect.width, spectrum.rect.height), (26., 22.));
    assert_eq!((canvas.width, canvas.height), (26., 22.));
    let mut bars: Vec<_> = canvas
        .ops
        .iter()
        .map(|op| {
            let CanvasOp::Rect {
                rect,
                color,
                corner,
            } = op
            else {
                panic!("expected a spectrum bar")
            };
            assert_eq!((*color, *corner), (expected_color, 1.));
            *rect
        })
        .collect();
    assert_eq!(bars.len(), 7);
    bars.sort_by(|a, b| a.x.total_cmp(&b.x));
    std::array::from_fn(|i| {
        let rect = bars[i];
        assert_eq!((rect.x, rect.width), (i as f32 * 4., 2.));
        assert!(rect.height > 0. && rect.height <= 22.);
        near(rect.center().1, 11.);
        rect.height
    })
}

#[test]
fn spectrum_is_repeatable_per_track_and_flat_while_paused() {
    let p = Playback::start();
    p.session("plain");
    let initial = p.snapshot();
    let cycle = [6., 14., 10., 20., 12., 16., 8.].repeat(2);
    let playing = |layout: &Layout| {
        let heights = bars(layout, Color::SEMANTIC_POSITIVE);
        assert!(
            cycle.windows(7).any(|rotation| rotation == heights),
            "{heights:?}"
        );
        heights
    };
    let first = playing(&compact(&initial, None));
    assert_eq!(first, playing(&expanded(&initial)));
    let mut varied = false;
    for title in ["A", "B", "C", "D", "E", "F", "G", "H"] {
        p.session(&format!("track:{title}"));
        varied |= playing(&compact(&p.snapshot(), None)) != first;
    }
    assert!(varied, "every track had the same spectrum");
    p.session("paused");
    let paused = p.snapshot();
    assert_eq!(bars(&compact(&paused, None), Color::TEXT_TERTIARY), [4.; 7]);
    assert_eq!(bars(&expanded(&paused), Color::TEXT_TERTIARY), [4.; 7]);
    p.session("plain");
    assert_eq!(playing(&compact(&p.snapshot(), None)), first);
}

fn keyed_view<'a>(view: &'a View, key: &str) -> Option<&'a View> {
    if view.common.key.as_ref().is_some_and(|k| &*k.0 == key) {
        return Some(view);
    }
    match &view.kind {
        ViewKind::HStack(s) | ViewKind::VStack(s) | ViewKind::ZStack(s) => {
            s.children.iter().find_map(|v| keyed_view(v, key))
        }
        ViewKind::Button { child, .. } => keyed_view(child, key),
        _ => None,
    }
}

#[test]
fn transport_controls_route_to_media_and_disabled_columns_keep_their_geometry() {
    let p = Playback::start();
    p.session("plain");
    p.present(Some(Presentation::Expanded));
    let enabled = expanded(&p.snapshot());
    let column = (340. - 2. * 10.) / 3.;
    for (i, key) in ["prev", "play", "next"].into_iter().enumerate() {
        let button = primitive(&enabled, key);
        assert_eq!(button.path.slot, Slot::Bottom);
        near(button.rect.width, column);
        near(button.rect.x, 20. + i as f32 * (column + 10.));
        assert_eq!(button.rect.height, 38.);
        p.click(&enabled, key);
    }
    let commands = || {
        p.trace()
            .lines()
            .filter_map(|s| s.strip_prefix("control ").map(str::to_owned))
            .collect::<Vec<_>>()
    };
    assert_eq!(commands(), ["previous", "toggle", "next"]);
    for (scenario, key, glyph) in [
        ("no_previous", "prev", "Previous"),
        ("no_toggle", "play", "Pause"),
        ("no_next", "next", "Next"),
    ] {
        p.session(scenario);
        let snapshot = p.snapshot();
        let layout = expanded(&snapshot);
        let center = primitive(&enabled, key).rect.center();
        assert!(
            !layout
                .buttons()
                .any(|p| p.rect.contains(center.0, center.1)),
            "{key} still clickable"
        );
        let symbol = layout
            .primitives
            .iter()
            .find(|p| {
                matches!(&p.paint, Paint::Symbol(s)
            if &*s.name == glyph && s.color == Some(Color::ICON_DISABLED))
            })
            .expect("disabled glyph");
        assert!(symbol.parent_button.is_none());
        near(symbol.rect.center().0, center.0);
        near(symbol.rect.center().1, center.1);
        for other in ["prev", "play", "next"].into_iter().filter(|k| *k != key) {
            assert!(matches!(primitive(&layout, other).paint, Paint::Button(_)));
            assert_eq!(
                primitive(&layout, other).rect,
                primitive(&enabled, other).rect
            );
        }
        if key == "prev" {
            // A container does not necessarily emit its own Primitive.
            let off =
                keyed_view(snapshot.views.expanded.bottom.as_ref().unwrap(), "prev_off").unwrap();
            assert!(!matches!(off.kind, ViewKind::Button { .. }));
            near(off.common.frame.width.unwrap(), column);
            assert_eq!(off.common.frame.height, Some(38.));
            assert!(
                !layout
                    .buttons()
                    .any(|p| p.id == NodeId::Stable(Identity::Key("prev_off".into())))
            );
        }
        // A click already in flight from the previous layout must not run its old callback.
        p.click(&enabled, key);
        assert_eq!(commands(), ["previous", "toggle", "next"]);
    }
}

#[test]
fn progress_steps_only_in_expanded_and_resynchronizes_after_being_hidden() {
    let p = Playback::start();
    p.session("plain");
    assert_timeline(&expanded(&p.snapshot()), 64, 125);
    p.assert_quiet();
    for hidden in [
        Some(Presentation::Compact),
        Some(Presentation::Minimal),
        None,
    ] {
        p.present(Some(Presentation::Expanded));
        p.assert_timers(1);
        p.present(hidden);
        p.assert_quiet();
    }
    p.send("fixture.position", Some("79"));
    p.present(Some(Presentation::Expanded));
    assert_timeline(&expanded(&p.snapshot()), 79, 125);
    p.present(Some(Presentation::Expanded));
    p.assert_timers(1);
    for elapsed in [80, 81] {
        p.second();
        assert_timeline(&expanded(&p.snapshot()), elapsed, 125);
        p.assert_timers(1);
    }
    p.session("paused");
    assert_timeline(&expanded(&p.snapshot()), 64, 125);
    p.assert_quiet();
    p.session("plain");
    p.assert_timers(1);
    p.session("live");
    assert_folded(&p.snapshot(), false);
    p.assert_quiet();
}

#[test]
fn expanded_presentation_survives_an_absent_or_replaced_session() {
    let p = Playback::start();
    // During reload the host can replay the retained Presentation before media is ready.
    p.present(Some(Presentation::Expanded));
    p.assert_quiet();
    p.session("plain");
    assert_timeline(&expanded(&p.snapshot()), 64, 125);
    p.assert_timers(1);

    // The Stage hasn't consumed End yet. Upsert for the same id replaces it in the
    // real mailbox, so the Stage stays Expanded and sends no new Presentation.
    p.session("absent");
    p.assert_timers(0);
    p.session("png");
    let replacement = expanded(&p.snapshot());
    assert!(matches!(
        primitive(&replacement, "cover").paint,
        Paint::Image(_)
    ));
    p.assert_timers(1);
    p.second();
    assert_timeline(&expanded(&p.snapshot()), 65, 125);

    p.session("closed");
    assert_eq!(p.host.drain(), [HostCommand::End(playback_id())]);
    p.present(None);
    p.session("plain");
    p.snapshot();
    p.assert_quiet();
}

#[test]
fn fresh_timeline_sample_restarts_the_full_tick_interval() {
    let p = Playback::start();
    p.session("plain");
    p.present(Some(Presentation::Expanded));
    assert_timeline(&expanded(&p.snapshot()), 64, 125);
    p.advance(920);
    assert_eq!(p.host.try_recv(), None);

    p.send("fixture.position", Some("90"));
    p.send("island.media", None);
    p.sync();
    assert_timeline(&expanded(&p.snapshot()), 90, 125);
    p.assert_timers(1);
    for millis in [80, 919] {
        p.advance(millis);
        assert_eq!(p.host.try_recv(), None, "tick fired early after seek");
    }
    p.advance(1);
    assert_timeline(&expanded(&p.snapshot()), 91, 125);
}

fn wait_for_host_tick(host: &PluginHost, initial: u32, started: Instant) {
    let deadline = started + Duration::from_secs(5);
    loop {
        let command = host
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("real timer did not advance the Expanded timeline");
        let layout = expanded(&upsert(command));
        let elapsed = (progress(&layout).expect("visible progress") * 125.).round() as u32;
        assert_timeline(&layout, elapsed, 125);
        // The initial refresh can precede the first tick. A late reader can see merged ticks.
        assert!(
            (u64::from(initial)..=u64::from(initial) + started.elapsed().as_secs())
                .contains(&u64::from(elapsed))
        );
        if elapsed > initial {
            return;
        }
    }
}

#[test]
fn expanded_host_timer_resumes_across_reload_and_goes_quiet_in_compact() {
    let mut p = Playback::with_session("plain", Clock::Host, "");
    assert_timeline(&expanded(&p.snapshot()), 64, 125);
    // The current VM advances from 63 to 64. Its successor samples 64 at startup.
    p.send("fixture.position", Some("63"));
    let started = Instant::now();
    p.present(Some(Presentation::Expanded));
    wait_for_host_tick(&p.host, 63, started);

    let spec = p.host.plugins()[0].clone();
    let started = Instant::now();
    // SAFETY: Both generations load the same trusted media plugin and fixture modules.
    let previous = unsafe { p.host.reload(spec, None) }.unwrap();
    assert_eq!(previous, UnloadResult::Exited);
    // The router replays Expanded to the successor without another Stage event.
    wait_for_host_tick(&p.host, 64, started);
    p.present(Some(Presentation::Compact));
    p.drain_transition();
    assert!(
        p.host.recv_timeout(Duration::from_millis(1250)).is_none(),
        "Compact received another command after its Presentation callback"
    );
}

#[test]
fn details_button_and_live_settings_control_the_timeline_and_accent() {
    let mut p = Playback::start();
    preview::check(&p.host, "media", "playback", "海岸线");
    p.session("plain");
    p.present(Some(Presentation::Expanded));
    let large = expanded(&p.snapshot());
    let toggle = primitive(&large, "toggle_details");
    assert_eq!(toggle.path.slot, Slot::Trailing);
    assert_eq!((toggle.rect.width, toggle.rect.height), (36., 36.));
    p.assert_timers(1);
    p.click(&large, "toggle_details");
    let folded = assert_folded(&p.snapshot(), true);
    p.assert_quiet();
    p.send("fixture.position", Some("71"));
    p.click(&folded, "toggle_details");
    assert_timeline(&expanded(&p.snapshot()), 71, 125);
    p.assert_timers(1);

    p.settings("#FF9F0A80", false);
    let changed = p.snapshot();
    let folded = assert_folded(&changed, false);
    let amber = Color::SEMANTIC_WARNING;
    assert_eq!(changed.accent, Some(amber));
    bars(&compact(&changed, None), amber);
    let badge = CanvasOp::Rect {
        rect: Rect::new(0., 0., 56., 56.),
        corner: 16.,
        color: amber.with_alpha(0.2),
    };
    assert!(
        folded
            .primitives
            .iter()
            .any(|p| p.path.slot == Slot::Leading
                && matches!(&p.paint, Paint::Canvas(c) if c.ops.contains(&badge)))
    );
    p.assert_quiet();
    p.send("fixture.position", Some("88"));
    p.settings("#30D158", true);
    let restored = p.snapshot();
    assert_timeline(&expanded(&restored), 88, 125);
    assert_eq!(restored.accent, Some(Color::SEMANTIC_POSITIVE));
    p.assert_timers(1);
}

#[test]
fn invalid_settings_warn_and_keep_the_expanded_timeline_running() {
    let mut p = Playback::with_session(
        "plain",
        Clock::Virtual,
        "[plugins.media.settings]\naccent = 42\nshow_progress = 'false'\n",
    );
    let assert_defaults = |p: &Playback, elapsed, warnings| {
        // snapshot() requires a single playback Upsert, so a host error banner also fails the test.
        let snapshot = p.snapshot();
        assert_eq!(snapshot.accent, Some(Color::SEMANTIC_POSITIVE));
        assert_timeline(&expanded(&snapshot), elapsed, 125);
        let trace = p.trace();
        for field in ["accent", "show_progress"] {
            assert_eq!(
                trace
                    .lines()
                    .filter(|s| s.starts_with("warn ") && s.contains(field))
                    .count(),
                warnings,
                "{trace}"
            );
        }
    };
    let diagnostics = &p.host.plugins()[0].settings_diagnostics;
    assert!(diagnostics.iter().any(|d| d.key == "accent"));
    assert!(diagnostics.iter().any(|d| d.key == "show_progress"));
    assert_defaults(&p, 64, 0);
    p.assert_timers(0);
    p.present(Some(Presentation::Expanded));
    p.second();
    assert_defaults(&p, 65, 0);

    p.settings("#FF9F0A", true);
    assert_eq!(p.snapshot().accent, Some(Color::SEMANTIC_WARNING));
    for (i, invalid) in ["#FF9F0Axx", "#FF9F0A8"].into_iter().enumerate() {
        let elapsed = 65 + i as u32;
        p.advance(920);
        assert_eq!(p.host.try_recv(), None);
        p.settings(invalid, 0);
        assert_defaults(&p, elapsed, 1 + i);
        p.advance(80);
        assert_defaults(&p, elapsed + 1, 1 + i);
    }
    p.assert_timers(1);
}

#[test]
fn accents_match_the_host_guardrail_in_the_published_views() {
    let mut p = Playback::start();
    p.session("plain");
    // Include byte rounding at 58% lightness and a color at the f32 contrast threshold.
    for rgb in [0x102870, 0x0000ff, 0x000000, 0x007e1f, 0x458301] {
        p.settings(format!("#{rgb:06x}"), true);
        let snapshot = p.snapshot();
        let accent = snapshot.accent.unwrap();
        assert_eq!(accent, Color::rgb(rgb).guarded_accent(), "#{rgb:06x}");
        assert!(accent.contrast_on_black() >= 4.5);
        let large = expanded(&snapshot);
        bars(&compact(&snapshot, None), accent);
        assert!(matches!(&primitive(&large, "cover_icon").paint,
            Paint::Symbol(s) if s.color == Some(accent)));
        assert!(matches!(primitive(&large, "bar").paint,
            Paint::Progress(p) if p.color == Some(accent)));
        assert_eq!(primitive(&large, "play").paint, Paint::Button(Some(accent)));
    }
}

#[test]
fn absent_closed_and_failed_sessions_end_playback_and_unload_cancels_subscriptions() {
    let mut p = Playback::with_session("error", Clock::Virtual, "");
    assert!(p.trace().lines().any(|s| s == "watch island.media"));
    assert_eq!(
        p.host.try_recv(),
        None,
        "failed initial read published an Activity"
    );
    let warnings = || {
        p.trace()
            .lines()
            .filter(|s| s.starts_with("warn ") && s.contains("fixture media read failed"))
            .count()
    };
    assert_eq!(warnings(), 1);
    p.session("error");
    assert_eq!(p.host.try_recv(), None);
    assert_eq!(warnings(), 1, "the same read failure was logged again");
    p.assert_quiet();
    for scenario in ["absent", "closed", "error"] {
        p.session("plain");
        p.present(Some(Presentation::Expanded));
        p.snapshot();
        p.assert_timers(1);
        p.session(scenario);
        assert_eq!(p.host.drain(), [HostCommand::End(playback_id())]);
        p.assert_quiet();
        p.present(None);
    }
    assert_eq!(
        warnings(),
        2,
        "a new read failure after recovery must warn again"
    );
    p.session("plain");
    p.present(Some(Presentation::Expanded));
    p.snapshot();
    p.assert_timers(1);
    let before_unload = p.trace();
    assert_eq!(p.host.unload("media"), UnloadResult::Exited);
    p.assert_timers(0);
    assert!(
        p.trace()
            .strip_prefix(&before_unload)
            .unwrap()
            .lines()
            .any(|s| s == "unwatch"),
        "unload did not cancel the media watch"
    );
    assert_eq!(p.host.drain(), [HostCommand::End(playback_id())]);
}

#[test]
fn final_fractional_second_fills_the_bar_and_stops_the_timer() {
    let p = Playback::start();
    p.session("last");
    p.present(Some(Presentation::Expanded));
    assert!(has_text(&expanded(&p.snapshot()), "2:04"));
    p.assert_timers(1);
    p.second();
    let last = expanded(&p.snapshot());
    assert!(has_text(&last, "2:05") && !has_text(&last, "2:04"));
    near(progress(&last).unwrap(), 125.25 / 125.5);
    p.second();
    assert_eq!(progress(&expanded(&p.snapshot())), Some(1.));
    p.assert_quiet();
}
