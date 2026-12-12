// 夹具需绕开桌面单实例，Release 实测请显式开启 dev-tools。
#![cfg(any(debug_assertions, feature = "dev-tools"))]

#[path = "../../island-script/tests/shadow/official_libs.rs"]
mod official_libs;
use std::{
    fs,
    io::{self, BufRead, BufReader},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[test]
fn default_host_delivers_presentations_and_closes_the_plugin_on_its_thread() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("Island desktop plugins {}", std::process::id()));
    let plugins = root.join("roaming/Island/plugins");
    fs::create_dir_all(&plugins)?;
    // This fixture asserts Compact callbacks from the production host on any desktop.
    fs::write(
        root.join("roaming/Island/config.toml"),
        "fullscreen_hide = false",
    )?;
    // Start from a fresh Cargo output, so an earlier run cannot supply lib/island.
    let exe = Path::new(env!("CARGO_BIN_EXE_island"));
    let profile = root.join(exe.parent().unwrap().file_name().unwrap());
    let deps = profile.join("deps");
    fs::create_dir_all(&deps)?;
    assert!(!profile.join("lib").try_exists()?);
    fs::copy(exe, profile.join("island.exe"))?;
    fs::copy(exe.with_file_name("lua51.dll"), profile.join("lua51.dll"))?;
    for (name, source) in official_libs::artifacts() {
        fs::copy(source, deps.join(format!("island_{name}.dll")))?;
    }
    let source = plugins.join("desktop.lua");
    let script = r#"--[[
==IslandPlugin==
@id desktop
@name Desktop
@version 1
@api 1
==/IslandPlugin==
]]
assert(require("island.utf8").len("岛") == 1)
assert(type(require("island.http").get) == "function")
assert(type(require("island.process").run) == "function")
assert(type(require("island.media").current) == "function")
assert(type(require("island.power").status) == "function")
assert(type(require("island.devices").list) == "function")
local ffi = require "ffi"
ffi.cdef [[
    void *FindWindowExA(void*, void*, const char*, const char*);
    unsigned long GetWindowThreadProcessId(void*, unsigned long*);
    unsigned long GetCurrentProcessId(void);
    int PostMessageA(void*, unsigned int, uintptr_t, intptr_t);
]]
local user = ffi.load("user32")
local successor = false
island.on("unload", function() island.log.info("desktop-unloaded") end)
island.on("presentation", function(id, presentation)
    assert(id == "main" and presentation == "compact")
    if not successor then
        island.log.info("desktop-initial-presentation")
        io.stdout:write("desktop-ready\n")
        io.stdout:flush()
        return
    end
    island.log.info("desktop-presented")
    -- Close only this fixture's own input window, including on a developer's desktop.
    local hwnd, pid = nil, ffi.new("unsigned long[1]")
    repeat
        hwnd = user.FindWindowExA(nil, hwnd, "Island.Blob", "Island input")
        assert(hwnd ~= nil)
        user.GetWindowThreadProcessId(hwnd, pid)
    until pid[0] == ffi.C.GetCurrentProcessId()
    assert(user.PostMessageA(hwnd, 0x0010, 0, 0) ~= 0)
end)
island.activity {view=function() return {compact={leading=island.ui.text("Island")}} end}
"#;
    fs::write(&source, script)?;
    let mut child = Command::new(profile.join("island.exe"))
        .arg("--self-test-plugins")
        .arg(&root)
        .env("APPDATA", root.join("roaming"))
        .env("LOCALAPPDATA", root.join("local"))
        .stdout(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().expect("piped Island test output");
    let (ready, events) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line == "desktop-ready" {
                let _ = ready.send(());
            }
        }
    });
    let until = Instant::now() + Duration::from_secs(12);
    let log_path = root.join("local/Island/logs/island.log");
    let mut reloaded = false;
    loop {
        match events.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(()) if !reloaded => {
                fs::write(
                    &source,
                    script.replace("local successor = false", "local successor = true"),
                )?;
                reloaded = true;
            }
            Ok(()) => (),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                child.kill()?;
                break;
            }
        }
    }
    let result = child.wait()?.success();
    reader.join().expect("Island test output reader");
    let log = fs::read_to_string(log_path).unwrap_or_default();
    assert!(
        reloaded
            && result
            && log.contains("desktop-initial-presentation")
            && log.contains("desktop-presented")
            && log.matches("desktop-unloaded").count() == 2,
        "{log}"
    );
    assert_eq!(
        fs::read_dir(root.join("local/Island/shadow/desktop"))?.count(),
        0
    );
    for (name, _) in official_libs::artifacts() {
        assert!(profile.join(format!("lib/island/.cargo-{name}")).is_file());
    }
    fs::remove_dir_all(root)
}
