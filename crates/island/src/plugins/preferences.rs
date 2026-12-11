use crate::{
    config_writer::{ConfigWriter, SyntaxError},
    runtime_state,
};
use anyhow::{Context, Result, ensure};
use island_script::{ConfigDiagnostic, PluginRouter, setting_to_toml};
use std::{path::PathBuf, sync::Arc};

/// Connect the installed host's writer and volatile Priority cache on the startup thread.
pub(super) fn connect(mut router: PluginRouter) -> Result<(PluginRouter, Arc<ConfigWriter>)> {
    let config = PathBuf::from(std::env::var_os("APPDATA").context("APPDATA missing")?)
        .join("Island/config.toml");
    let priorities = runtime_state::priorities_path()?;
    match runtime_state::load_priorities(&priorities) {
        Ok(reported) => router.restore_priorities(reported),
        Err(error) => tracing::warn!(%error, "reading last reported Priorities"),
    }
    ensure!(
        router.on_reported_priority(move |id, priority| {
            if let Err(error) = runtime_state::save_priorities(&priorities, [(id, priority)]) {
                tracing::warn!(plugin = id, %error, "writing last reported Priority");
            }
        }),
        "Priority cache already connected"
    );
    let writer = install_writer(&mut router, config)?;
    Ok((router, writer))
}

fn install_writer(router: &mut PluginRouter, config: PathBuf) -> Result<Arc<ConfigWriter>> {
    let catalog = router.clone();
    let live = router.clone();
    let diagnostics = router.clone();
    let config_path = config.clone();
    let report_syntax = move |error: &anyhow::Error| {
        if let Some(error) = error.downcast_ref::<SyntaxError>() {
            diagnostics.report_config_error(ConfigDiagnostic {
                path: config_path.clone(),
                line: Some(error.line),
                reason: error.to_string(),
            });
        }
    };
    let async_error = report_syntax.clone();
    let writer = Arc::new(ConfigWriter::start(
        config,
        move |plugin, overrides, touched| {
            let spec = catalog
                .plugin_spec(plugin)
                .context("plugin is no longer installed")?;
            Ok(spec.validate_setting_edits(overrides, touched)?)
        },
        move |plugin, snapshot| {
            if let Err(error) =
                live.update_live_settings(plugin, &snapshot.overrides, &snapshot.touched)
            {
                tracing::warn!(plugin, %error, "skipped Settings for a replaced plugin generation");
            }
        },
        move |error| {
            tracing::error!(%error, "saving preference overrides");
            async_error(&error);
        },
    )?);
    // Revoking the installation also revokes writeback from an abandoned generation.
    let target = Arc::downgrade(&writer);
    router.set_config_writer(move |spec, key, value| {
        let setting = spec
            .schema
            .get(key)
            .ok_or_else(|| format!("undeclared Settings key {key:?}"))?;
        let default = setting_to_toml(&setting.default).map_err(|e| e.to_string())?;
        target
            .upgrade()
            .ok_or("preference writer has stopped")?
            .set_setting(&spec.id, key, &default, value.as_ref())
            .inspect_err(&report_syntax)
            .map_err(|e| format!("{e:#}"))
    });
    Ok(writer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use island_core::{activity::HostCommand, prefs::ActionId, stage::Input};
    use island_script::Supervisor;
    use std::{
        fs,
        os::windows::fs::OpenOptionsExt,
        process::Command,
        sync::mpsc,
        time::{Duration, Instant},
    };

    fn isolated_installation(case: &str) -> Result<Option<PathBuf>> {
        const CHILD: &str = "ISLAND_PREFS_TEST_ROOT";
        if let Some(root) = std::env::var_os(CHILD) {
            return Ok(Some(PathBuf::from(root).join("roaming/Island")));
        }
        let root = std::env::temp_dir().join(format!("Island {case} {}", std::process::id()));
        fs::create_dir(&root)?;
        let child = Command::new(std::env::current_exe()?)
            .args(["--exact", &format!("plugins::preferences::tests::{case}")])
            .env(CHILD, &root)
            .env("APPDATA", root.join("roaming"))
            .env("LOCALAPPDATA", root.join("local"))
            .output();
        fs::remove_dir_all(root)?;
        let child = child?;
        assert!(
            child.status.success(),
            "{}{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
        Ok(None)
    }

    fn wait_activity(rx: &mpsc::Receiver<Input>, id: &str) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let input = rx.recv_timeout(end.saturating_duration_since(Instant::now()))?;
            if let Input::Command(HostCommand::Upsert(a)) = input
                && a.id.id.as_ref() == id
            {
                return Ok(());
            }
        }
    }

    #[test]
    fn removing_a_header_key_during_debounce_keeps_other_plugins_edits() -> Result<()> {
        let Some(dir) = isolated_installation(
            "removing_a_header_key_during_debounce_keeps_other_plugins_edits",
        )?
        else {
            return Ok(());
        };
        fs::create_dir_all(dir.join("plugins"))?;
        let config = dir.join("config.toml");
        fs::write(
            &config,
            "[plugins.first]\nenabled=false\n[plugins.second]\nenabled=false\n[plugins.third]\nenabled=false\n[plugins.third.settings]\nlegacy = true # manual\n",
        )?;
        let entry = |id: &str, settings: &str| {
            format!(
                "--[[\n==IslandPlugin==\n@id {id}\n@name {id}\n@version 1\n@api 1\n==/IslandPlugin==\n{settings}]]\n"
            )
        };
        let amount = |n: u8| {
            format!(
                "==Settings==\namount={{type='number',default={n},label='数量'}}\n==/Settings==\n"
            )
        };
        for id in ["first", "second", "third"] {
            fs::write(dir.join(format!("plugins/{id}.lua")), entry(id, &amount(5)))?;
        }
        let witness = dir.join("plugins/witness.lua");
        let marker = |id: &str| entry("witness", "") + &format!("island.activity {{id='{id}'}}");
        fs::write(&witness, marker("ready"))?;
        let (router, writer) = connect(PluginRouter::default())?;
        let (tx, rx) = mpsc::channel();
        let supervisor = Supervisor::installed(router.clone(), move |i| tx.send(i).is_ok())?;
        wait_activity(&rx, "ready")?;

        // Pin the old file until the real watcher has scanned the changed Header, even on
        // a slow machine where that scan could outlast the disk debounce.
        let pinned = fs::File::options().read(true).share_mode(1).open(&config)?;
        for id in ["first", "second", "third"] {
            writer.set_setting(id, "amount", &5.into(), Some(&12.into()))?;
        }
        fs::write(dir.join("plugins/first.lua"), entry("first", ""))?;
        fs::write(dir.join("plugins/third.lua"), entry("third", &amount(12)))?;
        fs::write(witness, marker("rescanned"))?;
        wait_activity(&rx, "rescanned")?;
        assert!(router.plugin_spec("first").unwrap().schema.is_empty());
        assert_eq!(
            router.plugin_spec("third").unwrap().settings["amount"].as_integer(),
            Some(12)
        );
        drop(pinned);
        writer.flush()?;
        let source = fs::read_to_string(&config)?;
        assert!(source.contains("legacy = true # manual"));
        let saved: toml::Table = source.parse()?;
        assert!(saved["plugins"]["first"].get("settings").is_none());
        assert!(
            saved["plugins"]["third"]["settings"]
                .get("amount")
                .is_none()
        );
        assert_eq!(
            saved["plugins"]["second"]["settings"]["amount"].as_integer(),
            Some(12)
        );
        assert!(router.diagnostics().config_error.is_none());
        supervisor.shutdown()?;
        Ok(())
    }

    #[test]
    fn installed_session_writes_overrides_tracks_external_edits_and_remembers_priority()
    -> Result<()> {
        let Some(dir) = isolated_installation(
            "installed_session_writes_overrides_tracks_external_edits_and_remembers_priority",
        )?
        else {
            return Ok(());
        };
        let file = dir.join("config.toml");
        fs::create_dir_all(dir.join("plugins"))?;
        fs::write(&file, "# hand edited\r\n")?;
        fs::write(
            dir.join("plugins/roundtrip.lua"),
            r#"--[[
==IslandPlugin==
@id roundtrip
@name Round trip
@version 1
@api 1
==/IslandPlugin==
==Settings==
amount = { type="number", label="数量", default=5, min=1, max=99 }
==/Settings==
]]
local function ack(id) island.activity { id=id, priority=24 } end
island.on("settings", function(settings) ack("live-" .. settings.amount) end)
island.preferences {
  mount = function(ctx)
    local p = island.prefs
    return {
      actions = {
        edit = function(v)
          local ok, amount = pcall(ctx.config.set, "amount", v)
          if ok then assert(amount == v) else ack("refused") end
        end,
        reset = function() assert(ctx.config.reset("amount") == 5) end,
      },
      view = function()
        ack("mounted")
        return p.page { tabs = {{id="main", title="偏好", children={
          p.action {label="保存", on_click="edit"}, p.action {label="复原", on_click="reset"},
        }}} }
      end,
    }
  end,
}
ack("ready")
"#,
        )?;
        let (routes, writer) = connect(PluginRouter::default())?;
        let (tx, rx) = mpsc::channel();
        let supervisor = Supervisor::installed(routes.clone(), move |i| tx.send(i).is_ok())?;
        let wait = |id: &str| wait_activity(&rx, id);
        wait("ready")?;
        let stale = routes
            .update_live_settings("roundtrip", &toml::Table::new(), &["removed".into()])
            .unwrap_err();
        assert_eq!(stale.key, "removed");
        let session = routes
            .open_preferences("roundtrip")?
            .context("fixture not running")?;
        wait("mounted")?;
        let generation = routes.generation("roundtrip").unwrap().handle;
        let edit = |value| {
            session.action(
                ActionId::Named("edit".into()),
                Some(island_core::prefs::SettingValue::Integer(value)),
            )
        };
        assert!(edit(12));
        wait("live-12")?;
        writer.flush()?;
        let saved = fs::read_to_string(&file)?;
        assert!(saved.starts_with("# hand edited\r\n"));
        assert_eq!(
            saved.parse::<toml::Table>()?["plugins"]["roundtrip"]["settings"]["amount"]
                .as_integer(),
            Some(12)
        );

        let broken = "# repairing\r\n[plugins.roundtrip\r\n";
        fs::write(&file, broken)?;
        assert!(edit(16));
        wait("refused")?;
        let error = supervisor
            .diagnostics()
            .config_error
            .context("missing write protection")?;
        assert_eq!(error.path, file);
        assert_eq!(error.line, Some(2));
        assert_eq!(fs::read(&file)?, broken.as_bytes());
        fs::write(
            &file,
            "# repaired\r\n[plugins.roundtrip.settings]\r\namount = 18 # note\r\n",
        )?;
        wait("live-18")?;
        assert!(supervisor.diagnostics().config_error.is_none());
        assert!(session.action(ActionId::Named("reset".into()), None));
        wait("live-5")?;
        writer.flush()?;
        let restored = fs::read_to_string(&file)?;
        assert!(restored.contains("# repaired") && restored.contains("# note"));
        assert!(restored.parse::<toml::Table>()?.is_empty());
        assert_eq!(routes.generation("roundtrip").unwrap().handle, generation);
        drop(session);
        supervisor.shutdown()?;
        assert_eq!(
            runtime_state::load_priorities(&runtime_state::priorities_path()?)?["roundtrip"],
            24
        );
        Ok(())
    }
}
