use super::support::*;
use island_core::activity::{ActivityId, ChannelPolicy, HostCommand, InterruptionLevel, Residency};
use island_script::{PluginHost, discover};
use std::{
    fs,
    path::Path,
    time::{Duration, SystemTime},
};

pub(super) fn entry(id: &str, sections: &str, body: &str) -> String {
    format!(
        "--[[\n==IslandPlugin==\n@id {id}\n@name Test\n@version 1\n@api 1\n==/IslandPlugin==\n{sections}]]\n{body}"
    )
}

fn write_entry(path: &Path, id: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, entry(id, "", "")).unwrap();
}

#[test]
fn installs_luals_restores_stale_files_and_preserves_identical_files() {
    let f = Fixture::new();
    let root = f.dir.join("first launch");
    let plugins = root.join("plugins");
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/lua");
    let files = [
        "island.d.lua",
        "island/presentation.lua",
        "island/http.d.lua",
        "island/process.d.lua",
        "island/utf8.d.lua",
        "island/media.d.lua",
        "island/power.d.lua",
        "island/devices.d.lua",
    ];
    let found = discover(&root).unwrap();
    assert!(found.plugins.is_empty());
    assert_eq!(found.idle_visible, None);

    let luarc = plugins.join(".luarc.json");
    let config = fs::read_to_string(&luarc).unwrap();
    let compact: String = config.split_whitespace().collect();
    assert!(compact.contains(r#""runtime.version":"LuaJIT""#));
    assert!(compact.contains(r#""workspace.library":[".island"]"#));
    assert!(compact.contains(r#""workspace.checkThirdParty":false"#));
    let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let mut paths = vec![luarc.clone()];
    for name in files {
        let path = plugins.join(".island").join(name);
        assert_eq!(fs::read(&path).unwrap(), fs::read(sdk.join(name)).unwrap());
        paths.push(path);
    }
    for path in &paths {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
    }
    discover(&root).unwrap();
    for path in &paths {
        assert_eq!(
            path.metadata().unwrap().modified().unwrap(),
            stamp,
            "{path:?}"
        );
    }

    let custom = b"{\r\n  \"diagnostics.globals\": [\"local_api\"]\r\n}\r\n";
    fs::write(&luarc, custom).unwrap();
    let http = plugins.join(".island/island/http.d.lua");
    fs::write(&http, "-- stale").unwrap();
    assert!(discover(&root).unwrap().luals_synced);
    assert_eq!(fs::read(luarc).unwrap(), custom);
    assert_eq!(
        fs::read(http).unwrap(),
        fs::read(sdk.join("island/http.d.lua")).unwrap()
    );
}

#[test]
fn scans_only_entries_in_each_root_and_keeps_the_first_valid_id() {
    let f = Fixture::new();
    let default = f.dir.join("plugins");
    let relative = f.dir.join("开发目录");
    let absolute = f.dir.join("absolute dir");
    write_entry(&default.join("b.lua"), "dup");
    fs::write(
        default.join("a.lua"),
        entry("dup", "", "").replace(
            "@name Test",
            "@name Test\n@author\n@description -- optional",
        ),
    )
    .unwrap();
    write_entry(&default.join(".hidden.LUA"), "dot-file");
    write_entry(&default.join(".hidden/init.lua"), "dot-dir");
    write_entry(&default.join("helpers/nested.lua"), "nested");
    write_entry(&default.join("helper.txt"), "non-lua");
    write_entry(&relative.join("aa.lua"), "dup");
    write_entry(&relative.join("some dir/init.lua"), "directory");
    write_entry(&relative.join("some dir/helper.lua"), "non-entry");
    write_entry(&absolute.join("one.LUA"), "absolute");
    let absolute_value = toml::Value::String(absolute.to_str().unwrap().into());
    fs::write(
        f.dir.join("config.toml"),
        format!("plugin_dirs = ['missing', '开发目录', {absolute_value}, 'plugins']\n"),
    )
    .unwrap();

    let found = discover(&f.dir).unwrap();
    assert_eq!(found.plugins.len(), 3, "{:?}", found.plugins);
    assert_eq!(found.rejected.len(), 2);
    for (diagnostic, rejected) in found
        .rejected
        .iter()
        .zip([default.join("b.lua"), relative.join("aa.lua")])
    {
        assert_eq!(diagnostic.path, rejected);
        assert_eq!(diagnostic.line, Some(3));
        assert!(diagnostic.reason.contains("duplicate @id"));
        assert!(
            diagnostic
                .reason
                .contains(default.join("a.lua").to_str().unwrap())
        );
        assert!(!diagnostic.retains_source(&diagnostic.path));
    }
    for (id, source) in [
        ("dup", default.join("a.lua")),
        ("directory", relative.join("some dir/init.lua")),
        ("absolute", absolute.join("one.LUA")),
    ] {
        let plugin = found.plugins.iter().find(|p| p.id == id).unwrap();
        assert!(plugin.source.is_absolute());
        assert!(plugin.author.is_none() && plugin.description.is_none());
        assert_eq!(
            plugin.source.canonicalize().unwrap(),
            source.canonicalize().unwrap()
        );
        assert_eq!(plugin.policy.channels.len(), 2);
        assert!(plugin.schema.is_empty());
        assert_eq!(plugin.policy.channel_meta["default"].label, None);
        assert_eq!(plugin.policy.channel_meta["alert"].description, None);
        assert_eq!(
            plugin.policy.channels["default"],
            ChannelPolicy::DEFAULT_ACTIVITY
        );
        assert_eq!(
            plugin.policy.channels["alert"],
            ChannelPolicy::DEFAULT_ALERT
        );
    }
    for dir in [relative, absolute] {
        assert!(!dir.join(".island").exists());
        assert!(!dir.join(".luarc.json").exists());
    }
}

#[test]
fn merges_settings_and_channel_overrides_and_starts_with_the_discovered_source() {
    let f = Fixture::new();
    let source = f.dir.join("plugins/test.lua");
    let script = r##"#!luajit
-- annotations before the first block comment, including --[[ in plain text
--[==[
==IslandPlugin==
@id p--2       -- trailing metadata comment
@api 1         -- API major version
@name 名称 ]] ]=]
@author 测试作者
@version 0.2.1
@description text--with-dashes
@icon assets/icon.png
==/IslandPlugin==
==Channels==
[live]
kind = "activity"
resident = "on_demand"
label = "状态"
description = "显示当前状态"
[message]
kind = "alert"
level = "peek"
==/Channels==
==Settings==
[caption]
type = "custom"
label = "Caption"
default = """first
==/Settings==
last"""
[enabled]
type = "text"
label = "Enabled"
default = "plugin setting"
[rows]
type = "custom"
label = "Rows"
default = [ { n = 1 }, { n = 2 } ]
[stamp]
type = "custom"
label = "Stamp"
default = 2001-02-03T04:05:06Z
[limit]
type = "number"
label = "Limit"
default = 9223372036854775807
[options]
type = "custom"
label = "Options"
default = { color = "#123456", width = 99 }
[extra]
type = "toggle"
label = "Extra"
default = false
==/Settings==
]==]
local s = island.settings
assert(s.enabled == "plugin setting" and s.priority == nil and s.channels == nil)
assert(s.options.width == 0.5 and s.options.color == "#123456")
assert(#s.rows == 1 and s.rows[1].n == 5 and s.rows[1].flag == false)
assert(s.stamp == "2001-02-03T04:05:06Z" and s.limit == 9223372036854775807LL)
assert(s.caption == "first\n==/Settings==\nlast" and s.extra == true and s.unknown == nil)
island.activity { id = "original" }
"##;
    fs::write(&source, format!("\u{feff}{}", script.replace('\n', "\r\n"))).unwrap();
    fs::write(
        f.dir.join("config.toml"),
        r#"
idle_visible = false
monitor_policy = "primary"
reduced_motion = "system"
[plugins.p--2]
enabled = true
priority = 80
[plugins.p--2.channels.live]
resident = "off"
[plugins.p--2.channels.message]
level = "prominent"
enabled = false
break_fullscreen = true
[plugins.p--2.settings]
options.width = 0.5
rows = [ { n = 5, flag = false } ]
extra = true
unknown = "private"
"#,
    )
    .unwrap();

    let mut found = discover(&f.dir).unwrap();
    assert_eq!(found.idle_visible, Some(false));
    assert_eq!(found.monitor_policy, island_core::MonitorPolicy::Primary);
    assert_eq!(
        found.reduced_motion,
        island_core::ReducedMotionPolicy::System
    );
    assert_eq!(found.plugins.len(), 1);
    let plugin = found.plugins.pop().unwrap();
    assert_eq!(plugin.id, "p--2");
    assert_eq!(plugin.name, "名称 ]] ]=]");
    assert_eq!(plugin.version, "0.2.1");
    assert_eq!(plugin.api, 1);
    assert_eq!(plugin.author.as_deref(), Some("测试作者"));
    assert_eq!(plugin.description.as_deref(), Some("text--with-dashes"));
    assert_eq!(
        plugin.icon,
        Some(island_core::prefs::PluginIcon::Asset(
            "assets/icon.png".into()
        ))
    );
    assert_eq!(
        plugin.policy.channel_meta["live"].label.as_deref(),
        Some("状态")
    );
    assert_eq!(
        plugin.policy.channel_meta["live"].description.as_deref(),
        Some("显示当前状态")
    );
    assert_eq!(plugin.policy.channel_meta["message"].label, None);
    assert_eq!(plugin.policy.priority, Some(80));
    assert_eq!(plugin.policy.channels.len(), 2);
    assert_eq!(
        plugin.policy.channels["live"],
        ChannelPolicy::Activity {
            resident: Residency::OnDemand
        }
    );
    assert_eq!(
        plugin.policy.channels["message"],
        ChannelPolicy::Alert {
            level: InterruptionLevel::Peek,
            enabled: true
        }
    );
    assert_eq!(
        plugin.policy.overrides["live"].resident,
        Some(Residency::Off)
    );
    let channel = plugin.policy.overrides["message"];
    assert_eq!(channel.level, Some(InterruptionLevel::Prominent));
    assert_eq!(channel.enabled, Some(false));
    assert_eq!(channel.break_fullscreen, Some(true));

    fs::write(source, "island.activity { id = 'replaced' }").unwrap();
    let mut host = PluginHost::new(&f.dir.join("lib")).unwrap();
    // SAFETY: The discovered source only inspects fixture Settings and publishes an Activity.
    unsafe { host.load(plugin, None) }.unwrap();
    match next(&host) {
        HostCommand::Upsert(snapshot) => {
            assert_eq!(snapshot.id, ActivityId::new("p--2", "original"))
        }
        other => panic!("expected Activity from the discovered source, got {other:?}"),
    }
}

#[test]
fn rejects_bad_headers_without_executing_them_and_continues_with_other_plugins() {
    let f = Fixture::new();
    let plugins = f.dir.join("plugins");
    let marker = f.dir.join("unexpected-execution");
    let body = format!(
        "assert(io.open([==[{}]==], 'wb')):close()",
        marker.display()
    );
    let valid = entry("rejected", "", &body);
    for (case, invalid) in [
        ("no-header", body.clone()),
        ("second-block", format!("--[[ license ]]\n{valid}")),
        ("after-code", format!("local ignored = 1\n{valid}")),
        ("in-string", format!("local ignored = [==[{valid}]==]")),
        ("unterminated", valid.replace("--[[", "--[=[")),
        ("no-name", valid.replace("@name Test\n", "")),
        (
            "blank-name",
            valid.replace("@name Test", "@name   -- no name"),
        ),
        ("no-version", valid.replace("@version 1\n", "")),
        ("blank-version", valid.replace("@version 1", "@version \t")),
        ("bad-id", valid.replace("@id rejected", "@id Bad_ID")),
        ("reserved-id", valid.replace("@id rejected", "@id host")),
        (
            "duplicate-field",
            valid.replace("@api 1", "@id duplicate\n@api 1"),
        ),
        ("no-api", valid.replace("@api 1\n", "")),
        ("old-api", valid.replace("@api 1", "@api 0")),
        ("future-api", valid.replace("@api 1", "@api 2")),
        (
            "bad-end",
            valid.replace("==/IslandPlugin==", "==IslandPlugin=="),
        ),
        (
            "bad-settings",
            entry("rejected", "==Settings==\na =\n==/Settings==\n", &body),
        ),
        (
            "open-settings",
            entry("rejected", "==Settings==\na = 1\n", &body),
        ),
        (
            "duplicate-section",
            entry(
                "rejected",
                &"==Settings==\n==/Settings==\n".repeat(2),
                &body,
            ),
        ),
        (
            "reserved-channel",
            entry(
                "rejected",
                "==Channels==\n[host]\nkind='alert'\n==/Channels==\n",
                &body,
            ),
        ),
        (
            "duplicate-channel",
            entry(
                "rejected",
                "==Channels==\n[c]\nkind='alert'\n[c]\nkind='activity'\n==/Channels==\n",
                &body,
            ),
        ),
        (
            "unknown-kind",
            entry(
                "rejected",
                "==Channels==\n[c]\nkind='other'\n==/Channels==\n",
                &body,
            ),
        ),
        (
            "bad-level",
            entry(
                "rejected",
                "==Channels==\n[c]\nkind='alert'\nlevel='loud'\n==/Channels==\n",
                &body,
            ),
        ),
    ] {
        fs::write(plugins.join(format!("{case}.lua")), invalid).unwrap();
    }
    f.plugin("disabled", &body);
    f.plugin("bad-config", &body);
    f.plugin("healthy", "island.activity { id = 'ready' }");
    fs::write(
        f.dir.join("config.toml"),
        "[plugins.disabled]\nenabled = false\n[plugins.bad-config]\npriority = 'high'\n",
    )
    .unwrap();

    let found = discover(&f.dir).unwrap();
    assert_eq!(found.plugins.len(), 2, "{:?}", found.plugins);
    let config_error = found
        .rejected
        .iter()
        .find(|e| e.path == f.dir.join("config.toml"))
        .unwrap();
    assert_eq!(config_error.line, Some(4), "{config_error:?}");
    assert!(config_error.reason.contains("bad-config"));
    assert!(config_error.retains_source(&plugins.join("bad-config.lua")));
    assert!(
        !found
            .plugins
            .iter()
            .find(|p| p.id == "disabled")
            .unwrap()
            .policy
            .enabled
    );
    assert!(!marker.exists());
    let host = f.start();
    match next(&host) {
        HostCommand::Upsert(snapshot) => {
            assert_eq!(snapshot.id, ActivityId::new("healthy", "ready"))
        }
        other => panic!("expected the healthy plugin's Activity, got {other:?}"),
    }
    drop(host);
    assert!(!marker.exists(), "a skipped or disabled plugin ran");
}

#[test]
fn clamps_priority_across_the_toml_integer_range() {
    let f = Fixture::new();
    let cases = [
        ("negative", i64::MIN, 0),
        ("zero", 0, 0),
        ("hundred", 100, 100),
        ("above", 101, 100),
        ("large", i64::MAX, 100),
    ];
    let mut config = String::new();
    for (id, value, _) in cases {
        use std::fmt::Write;
        f.plugin(id, "");
        writeln!(config, "[plugins.{id}]\npriority = {value}").unwrap();
    }
    fs::write(f.dir.join("config.toml"), config).unwrap();
    let found = discover(&f.dir).unwrap();
    assert_eq!(found.plugins.len(), cases.len());
    for (id, _, expected) in cases {
        let plugin = found.plugins.iter().find(|p| p.id == id).unwrap();
        assert_eq!(plugin.policy.priority, Some(expected), "{id}");
    }
}

#[test]
fn malformed_global_configuration_reports_its_path() {
    let f = Fixture::new();
    let path = f.dir.join("config.toml");
    for invalid in [
        "plugin_dirs = [",
        "monitor_policy = 1",
        "reduced_motion = 'auto'",
        "fullscreen_hide = 'false'",
    ] {
        fs::write(&path, invalid).unwrap();
        let error = discover(&f.dir).unwrap_err();
        assert!(error.to_string().contains("config.toml"), "{error}");
    }
}
