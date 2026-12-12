use crate::{
    config_writer::{ConfigWriter, SyntaxError},
    runtime_state,
};
use anyhow::{Context, Result, ensure};
use island_script::{ConfigDiagnostic, PluginRouter, setting_to_toml};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
};

pub(super) struct Writers {
    pub(super) config: Arc<ConfigWriter>,
    _priorities: PriorityStore,
}

struct PriorityStore {
    wake: Option<Arc<SyncSender<()>>>,
    worker: Option<JoinHandle<()>>,
}

impl PriorityStore {
    fn start(
        router: &PluginRouter,
        mut persist: impl FnMut(BTreeMap<String, u8>) + Send + 'static,
    ) -> Result<Self> {
        let (wake, changes) = mpsc::sync_channel(1);
        let wake = Arc::new(wake);
        let source = router.clone();
        let worker = thread::Builder::new()
            .name("Island Priority cache".into())
            .spawn(move || {
                for () in changes {
                    persist(source.reported_priorities());
                }
            })?;
        let installed = router.on_reported_priority(&wake);
        let store = Self {
            wake: Some(wake),
            worker: Some(worker),
        };
        ensure!(installed, "Priority cache already connected");
        Ok(store)
    }
}

impl Drop for PriorityStore {
    fn drop(&mut self) {
        // The router borrows the sender weakly. Closing it drains the final pending wake.
        self.wake.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Connect the installed host's writers on the startup thread and drain both at shutdown.
pub(super) fn connect(mut router: PluginRouter) -> Result<(PluginRouter, Writers)> {
    let config = PathBuf::from(std::env::var_os("APPDATA").context("APPDATA missing")?)
        .join("Island/config.toml");
    let priorities = runtime_state::priorities_path()?;
    let unreadable = match runtime_state::load_priorities(&priorities) {
        Ok(reported) => {
            router.restore_priorities(reported);
            false
        }
        Err(error) => {
            tracing::warn!(%error, "reading last reported Priorities");
            error.is::<std::io::Error>()
        }
    };
    let priorities = PriorityStore::start(&router, move |snapshot| {
        // If a lock prevented startup from reading the baseline, the snapshot lacks offline
        // plugins. Merge it with the readable cache so their last observations survive.
        let saved = if unreadable {
            runtime_state::save_priorities(
                &priorities,
                snapshot.iter().map(|(id, &p)| (id.as_str(), p)),
            )
            .map(drop)
        } else {
            runtime_state::save_snapshot(&priorities, snapshot)
        };
        if let Err(error) = saved {
            tracing::warn!(%error, "writing last reported Priorities");
        }
    })?;
    let config = install_writer(&mut router, config)?;
    Ok((
        router,
        Writers {
            config,
            _priorities: priorities,
        },
    ))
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
    let errors = router.clone();
    let writer = Arc::new(ConfigWriter::start_with_router(
        router.clone(),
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
            errors.report_writer_error(Some(format!("{error:#}")));
        },
    )?);
    let source = Arc::downgrade(&writer);
    router.set_policy_source(move || {
        // 语法错时回到原文件，让发现流程保留错误行号与上次有效配置。
        source.upgrade()?.policy_source().unwrap_or_else(|error| {
            tracing::warn!(%error, "reading pending display policy");
            None
        })
    });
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
    use island_script::{PluginEvent, Supervisor};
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
    fn priority_worker_coalesces_concurrent_reports_and_drains_the_successor_snapshot() -> Result<()>
    {
        const CASE: &str =
            "priority_worker_coalesces_concurrent_reports_and_drains_the_successor_snapshot";
        let Some(dir) = isolated_installation(CASE)? else {
            return Ok(());
        };
        let plugins = dir.join("plugins");
        fs::create_dir_all(&plugins)?;
        let script = |id: &str, body: &str| {
            format!(
                "--[[\n==IslandPlugin==\n@id {id}\n@name {id}\n@version 1\n@api 1\n==/IslandPlugin==\n]]\n{body}"
            )
        };
        let mut expected = BTreeMap::from([("offline".to_owned(), 50)]);
        for n in 0..5 {
            let id = format!("plugin-{n}");
            let priority = 60 + n;
            let body = format!(
                r#"
                island.on("sample", function()
                    for p = 1, 20 do island.activity {{id="sample", priority=p}} end
                    island.activity {{id="done", priority={priority}}}
                end)
                island.activity {{id="ready", priority=1}}
            "#
            );
            fs::write(plugins.join(format!("{id}.lua")), script(&id, &body))?;
            expected.insert(id, priority);
        }
        let router = PluginRouter::default();
        router.restore_priorities(BTreeMap::from([("offline".into(), 50)]));
        let path = runtime_state::priorities_path()?;
        let target = path.clone();
        let (enter, entered) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        let (write, written) = mpsc::channel();
        let mut first = Some((enter, release));
        let store = PriorityStore::start(&router, move |snapshot| {
            if let Some((enter, release)) = first.take() {
                enter.send(()).unwrap();
                release.recv_timeout(Duration::from_secs(10)).unwrap();
            }
            runtime_state::save_snapshot(&target, snapshot).unwrap();
            write.send(()).unwrap();
        })?;
        let (tx, rx) = mpsc::channel();
        let supervisor =
            Supervisor::installed(router.clone(), move |event| tx.send(event).is_ok())?;
        let wait_all = |marker: &str| -> Result<()> {
            let end = Instant::now() + Duration::from_secs(5);
            let mut seen = std::collections::BTreeSet::new();
            while seen.len() < 5 {
                if let Input::Command(HostCommand::Upsert(a)) =
                    rx.recv_timeout(end.saturating_duration_since(Instant::now()))?
                    && a.id.id.as_ref() == marker
                {
                    seen.insert(a.id.plugin.clone());
                }
            }
            Ok(())
        };
        entered.recv_timeout(Duration::from_secs(5))?;
        wait_all("ready")?;
        for n in 0..5 {
            assert!(router.send(
                &format!("plugin-{n}"),
                PluginEvent::Custom {
                    name: "sample".into(),
                    payload: None
                }
            ));
        }
        wait_all("done")?;
        let old = router.generation("plugin-0").unwrap();
        fs::write(
            plugins.join("plugin-0.lua"),
            script(
                "plugin-0",
                "island.activity {id='replacement', priority=97}",
            ),
        )?;
        wait_activity(&rx, "replacement")?;
        assert!(!old.is_active());
        expected.insert("plugin-0".into(), 97);
        assert_eq!(router.reported_priorities(), expected);
        assert!(!path.exists());
        supervisor.shutdown()?;
        resume.send(())?;
        drop(store);
        assert_eq!(written.try_iter().count(), 2);
        assert_eq!(runtime_state::load_priorities(&path)?, expected);
        Ok(())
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
        let (router, writers) = connect(PluginRouter::default())?;
        let (tx, rx) = mpsc::channel();
        let supervisor = Supervisor::installed(router.clone(), move |i| tx.send(i).is_ok())?;
        wait_activity(&rx, "ready")?;

        // Pin the old file until the real watcher has scanned the changed Header, even on
        // a slow machine where that scan could outlast the disk debounce.
        let pinned = fs::File::options().read(true).share_mode(1).open(&config)?;
        for id in ["first", "second", "third"] {
            writers
                .config
                .set_setting(id, "amount", &5.into(), Some(&12.into()))?;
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
        writers.config.flush()?;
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
    fn accepted_policy_reaches_stage_and_directory_watches_before_disk_flush() -> Result<()> {
        let Some(dir) = isolated_installation(
            "accepted_policy_reaches_stage_and_directory_watches_before_disk_flush",
        )?
        else {
            return Ok(());
        };
        let path = dir.join("config.toml");
        let source = "# user notes\n[plugins.first]\npriority = 8\n";
        fs::create_dir_all(dir.join("plugins"))?;
        fs::create_dir(dir.join("extra"))?;
        fs::write(&path, source)?;
        for (folder, id) in [("plugins", "first"), ("extra", "second")] {
            fs::write(
                dir.join(format!("{folder}/{id}.lua")),
                format!(
                    "--[[\n==IslandPlugin==\n@id {id}\n@name {id}\n@version 1\n@api 1\n==/IslandPlugin==\n]]\nisland.activity {{id='{id}'}}"
                ),
            )?;
        }
        let (router, writers) = connect(PluginRouter::default())?;
        let (tx, rx) = mpsc::channel();
        let supervisor = Supervisor::installed(router.clone(), move |i| tx.send(i).is_ok())?;
        wait_activity(&rx, "first")?;
        // 固定文件使 400 ms 到期也不能替换，证明重扫消费的是内存策略。
        let pinned = fs::File::options().read(true).share_mode(1).open(&path)?;
        use crate::config_writer::ConfigEdit;
        writers.config.submit(vec![
            ConfigEdit::new(&["plugins", "first", "enabled"], None, Some(&false.into())),
            ConfigEdit::new(&["plugins", "first", "priority"], None, Some(&42.into())),
            ConfigEdit::new(&["idle_visible"], None, Some(&false.into())),
            ConfigEdit::new(
                &["plugin_dirs"],
                None,
                Some(&toml::Value::Array(vec!["extra".into()])),
            ),
        ])?;
        supervisor.refresh_preferences();
        wait_activity(&rx, "second")?;
        assert_eq!(fs::read_to_string(&path)?, source);
        assert!(router.generation("first").is_none());
        assert!(!supervisor.diagnostics().globals.idle_visible);
        assert_eq!(
            router.plugin_spec("first").unwrap().policy.priority,
            Some(42)
        );
        assert_eq!(
            writers.config.overrides()?["plugins"]["first"]["priority"].as_integer(),
            Some(42)
        );
        drop(pinned);
        writers.config.flush()?;
        let saved = fs::read_to_string(&path)?;
        assert!(saved.starts_with("# user notes"));
        assert_eq!(saved.parse::<toml::Table>()?, writers.config.overrides()?);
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
        let cache = runtime_state::priorities_path()?;
        runtime_state::save_priorities(&cache, [("offline", 41)])?;
        let locked = fs::File::options().read(true).share_mode(0).open(&cache)?;
        let (routes, writers) = connect(PluginRouter::default())?;
        drop(locked);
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
        writers.config.flush()?;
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
        writers.config.flush()?;
        let restored = fs::read_to_string(&file)?;
        assert!(restored.contains("# repaired") && restored.contains("# note"));
        assert!(restored.parse::<toml::Table>()?.is_empty());
        assert_eq!(routes.generation("roundtrip").unwrap().handle, generation);
        drop(session);
        supervisor.shutdown()?;
        drop(writers);
        assert_eq!(
            runtime_state::load_priorities(&cache)?,
            BTreeMap::from([("offline".into(), 41), ("roundtrip".into(), 24)])
        );
        Ok(())
    }
}
