mod preferences;

use crate::{
    logging::Log,
    placement::Store,
    single_instance::{self, Listener, Primary},
    tray,
};
use anyhow::{Context, Result};
use island_core::{
    activity::ChannelId,
    stage::{Input, MenuAction, StageEvent},
};
use island_script::{PluginEvent, PluginRouter, Supervisor};
use island_win::{InputSender, NotificationIcon, Options};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Weak, mpsc},
    thread,
};

pub(crate) fn run(stats: bool) -> Result<()> {
    let Some(mut primary) = single_instance::acquire()? else {
        return Ok(());
    };
    run_host(stats, Some(&mut primary))
}

/// Exercise the installed plugin runtime against the automation fixture's AppData.
pub(crate) fn self_test(root: &Path) -> Result<()> {
    for (variable, subdir) in [("APPDATA", "roaming"), ("LOCALAPPDATA", "local")] {
        anyhow::ensure!(
            std::env::var_os(variable).as_deref() == Some(root.join(subdir).as_os_str()),
            "{variable} must point to the plugin fixture's {subdir} directory"
        );
    }
    run_host(false, None)
}

fn run_host(stats: bool, primary: Option<&mut Primary>) -> Result<()> {
    let routes = PluginRouter::default();
    let skip_global_hotkey = primary.is_none();
    run_services(primary, routes.clone(), |connect| {
        run_stage(stats, skip_global_hotkey, routes, connect)
    })
}

struct StageConnection {
    ready: mpsc::SyncSender<(InputSender, mpsc::Receiver<()>)>,
    menu: mpsc::Sender<MenuAction>,
}

fn run_services(
    primary: Option<&mut Primary>,
    plugins: PluginRouter,
    stage: impl FnOnce(StageConnection) -> Result<(), island_win::Error>,
) -> Result<()> {
    let (ready, input) = mpsc::sync_channel::<(InputSender, mpsc::Receiver<()>)>(1);
    // Only user menu selections enter this channel. Stage can enqueue one even if the
    // bounded UI input queue is full. The startup thread sleeps until a selection arrives.
    let (menu, actions) = mpsc::channel();
    // The writer outlives both the UI and its startup thread, including failed connections.
    let mut log = None;
    let result = thread::scope(|scope| {
        let writer = &mut log;
        let startup = thread::Builder::new()
            .name("Island startup".into())
            .spawn_scoped(scope, move || -> Result<_> {
                let logging = std::env::var_os("LOCALAPPDATA")
                    .context("LOCALAPPDATA missing")
                    .and_then(|local| Log::start(&PathBuf::from(local).join("Island/logs")))
                    .map(|log| *writer = Some(log));
                let (out, loaded) = input.recv()?;
                logging.inspect_err(|_| {
                    let _ = out.quit();
                })?;
                let services = Services::start(primary, plugins, &out, loaded);
                let runtime = services.runtime.as_ref().ok().map(|(s, _)| s.as_ref());
                for action in actions {
                    if let Err(error) = dispatch_menu(action, &services.controls, runtime) {
                        services.controls.report(error);
                    }
                }
                Ok(services)
            })?;
        let ui = stage(StageConnection { ready, menu });
        let services = startup
            .join()
            .map_err(|_| anyhow::anyhow!("plugin startup panicked"))?;
        let shutdown = services.and_then(Services::shutdown);
        ui?;
        shutdown
    });
    let Some(log) = log else { return result };
    if let Err(error) = &result {
        tracing::error!(%error, "Island host stopped");
    }
    let flushed = log.finish();
    result?;
    Ok(flushed?)
}

fn run_stage(
    stats: bool,
    skip_global_hotkey: bool,
    routes: PluginRouter,
    connect: StageConnection,
) -> Result<(), island_win::Error> {
    let presentation_routes = routes.clone();
    island_win::run(
        Options {
            stats,
            skip_global_hotkey,
            presentations: Some(&mut |id, value| {
                presentation_routes.send(&id.plugin, PluginEvent::Presentation(id.id, value));
            }),
            ..Default::default()
        },
        move |out| {
            let placements = routes.clone();
            let (store, loaded) =
                Store::start(out.clone(), move |groups| placements.set_placements(groups))?;
            connect
                .ready
                .send((out, loaded))
                .map_err(|_| island_win::Error::Check("plugin startup stopped"))?;
            Ok(move |event| match event {
                StageEvent::Placements(groups) => store.update(groups),
                StageEvent::Menu(action) => {
                    let _ = connect.menu.send(action);
                }
                other => {
                    routes.route(other);
                }
            })
        },
    )
}

struct Services<'a> {
    controls: Arc<tray::Tray>,
    tray: Result<Option<(Listener<'a>, NotificationIcon)>>,
    runtime: Result<(Arc<Supervisor>, preferences::Writers)>,
}

impl<'a> Services<'a> {
    fn start(
        primary: Option<&'a mut Primary>,
        plugins: PluginRouter,
        out: &InputSender,
        loaded: mpsc::Receiver<()>,
    ) -> Self {
        let runtime = (|| -> Result<_> {
            let exe = std::env::current_exe()?;
            prepare_development_libs(exe.parent().context("missing executable directory")?)?;
            loaded.recv()?;
            let (plugins, writers) = preferences::connect(plugins)?;
            let out = out.clone();
            let supervisor = Supervisor::installed(plugins, move |input| out.send(input).is_ok())?;
            Ok((Arc::new(supervisor), writers))
        })()
        .inspect_err(|error| {
            let message = format!("插件运行时启动失败：{error}");
            let _ = out.send(Input::Hotkey(Default::default()));
            let _ = out.send(Input::Command(island_script::host_banner(
                "runtime-start",
                &message,
            )));
        });
        let supervisor = runtime.as_ref().ok().map(|(s, _)| Arc::downgrade(s));
        let controls = Arc::new(tray::Tray::new(out.clone()));
        let tray = primary
            .map(|primary| -> Result<_> {
                let icon = tray::start(controls.clone(), tray::Mode::Installed, move || {
                    supervisor
                        .as_ref()
                        .and_then(Weak::upgrade)
                        .context("插件运行时尚未启动，无法重载")?
                        .reload_all();
                    Ok(())
                })?;
                let activate = icon.activation();
                let listener = primary.listen(move || {
                    if let Err(error) = activate.activate() {
                        tracing::warn!(%error, "activating Island");
                    }
                })?;
                Ok((listener, icon))
            })
            .transpose()
            .inspect_err(|error| {
                tracing::error!(%error, "starting resident controls");
                let _ = out.quit();
            });
        Self {
            controls,
            tray,
            runtime,
        }
    }

    fn shutdown(self) -> Result<()> {
        // The Stage receiver has disconnected. Stop callbacks before retiring generations.
        let tray = self.tray.and_then(|tray| {
            if let Some((listener, icon)) = tray {
                drop(listener);
                icon.stop()?;
            }
            Ok(())
        });
        let runtime = self.runtime.and_then(|(runtime, writers)| {
            let supervisor =
                Arc::into_inner(runtime).context("tray reload callback is still running")?;
            let stopped = supervisor.shutdown();
            writers.config.flush()?;
            Ok(stopped?)
        });
        tray?;
        runtime
    }
}

pub(crate) fn dispatch_menu(
    action: MenuAction,
    controls: &tray::Tray,
    runtime: Option<&Supervisor>,
) -> Result<()> {
    let supervisor = || runtime.context("插件运行时尚未启动");
    match action {
        MenuAction::Preferences(target) => open_preferences(controls, target.as_ref())?,
        MenuAction::SetResidency(channel, resident) => {
            supervisor()?.set_residency(channel, resident)
        }
        MenuAction::DisableAlerts(channel) => supervisor()?.disable_alerts(channel),
        MenuAction::ReloadPlugin(plugin) => supervisor()?.reload_plugin(plugin),
        MenuAction::ReloadAll => supervisor()?.reload_all(),
        MenuAction::HideIdle => match runtime {
            Some(supervisor) => supervisor.hide_idle(),
            None => controls.hide_idle()?,
        },
        MenuAction::HideIsland => controls.set_paused(true)?,
    }
    Ok(())
}

pub(crate) fn open_preferences(tray: &tray::Tray, target: Option<&ChannelId>) -> Result<()> {
    tray.set_paused(false)?;
    const MESSAGE: &str = "Island 插件与偏好窗口将在后续波次接入";
    match target {
        Some(ChannelId { plugin, channel }) => tray.banner(
            &format!("open-preferences/{plugin}/{channel}"),
            &format!("{MESSAGE}（插件 {plugin} · Channel {channel}）"),
        ),
        None => tray.banner("open-preferences", MESSAGE),
    }
}

fn prepare_development_libs(profile: &Path) -> io::Result<()> {
    if !profile.join("deps").is_dir() {
        return Ok(());
    }
    let lib = profile.join("lib/island");
    // cargo test also builds the official libraries with --target, in the
    // corresponding target/<triple>/<profile> output directory.
    let triple = "x86_64-pc-windows-msvc";
    let sibling = profile
        .parent()
        .zip(profile.file_name())
        .and_then(|(target, name)| {
            if target.ends_with(triple) {
                target.parent().map(|root| root.join(name))
            } else {
                Some(target.join(triple).join(name))
            }
        });
    for name in ["utf8", "http", "process", "media", "power", "devices"] {
        let installed = lib.join(format!("{name}.dll"));
        let managed = lib.join(format!(".cargo-{name}"));
        let was_managed = managed.is_file();
        if installed.is_file() && !was_managed {
            continue;
        }
        let file = format!("island_{name}.dll");
        let Some(source) = std::iter::once(profile)
            .chain(sibling.as_deref())
            .flat_map(|dir| [dir.join(&file), dir.join("deps").join(&file)])
            .find(|p| p.is_file())
        else {
            continue;
        };
        if installed.is_file() && fs::read(&installed)? == fs::read(&source)? {
            continue;
        }
        fs::create_dir_all(&lib)?;
        let temp = installed.with_extension(format!("{}.tmp", std::process::id()));
        fs::copy(source, &temp)
            .and_then(|_| {
                if !was_managed {
                    fs::File::create_new(&managed)?;
                }
                let publish = fs::rename(&temp, installed);
                if publish.is_err() && !was_managed {
                    fs::remove_file(managed)?;
                }
                publish
            })
            .inspect_err(|_| {
                let _ = fs::remove_file(&temp);
            })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_early_stage_failure_is_logged_and_the_writer_is_closed() -> Result<()> {
        use std::{env, os::windows::fs::OpenOptionsExt, process::Command};
        const FIXTURE: &str = "ISLAND_TEST_STARTUP_LOG";
        const FAILURE: &str = "test UI failed before connecting";
        if let Some(dir) = env::var_os(FIXTURE) {
            assert_eq!(env::var_os("LOCALAPPDATA").as_ref(), Some(&dir));
            let error = run_services(None, PluginRouter::default(), |_| {
                Err(island_win::Error::Check(FAILURE))
            })
            .unwrap_err();
            assert_eq!(error.to_string(), FAILURE);
            fs::File::options()
                .read(true)
                .share_mode(0)
                .open(Path::new(&dir).join("Island/logs/island.log"))?;
            return Ok(());
        }

        // A fresh process isolates the global tracing subscriber and LOCALAPPDATA.
        let dir = env::temp_dir().join(format!("Island startup log {}", std::process::id()));
        fs::create_dir(&dir)?;
        let child = Command::new(env::current_exe()?)
            .args([
                "--exact",
                "plugins::tests::an_early_stage_failure_is_logged_and_the_writer_is_closed",
            ])
            .env(FIXTURE, &dir)
            .env("LOCALAPPDATA", &dir)
            .output();
        let log = fs::read_to_string(dir.join("Island/logs/island.log"));
        fs::remove_dir_all(dir)?;
        let child = child?;
        assert!(child.status.success(), "{child:?}");
        assert!(log?.contains(FAILURE));
        Ok(())
    }

    #[test]
    fn cargo_libraries_follow_the_executable_profile_and_keep_unmanaged_files() -> io::Result<()> {
        let root =
            std::env::temp_dir().join(format!("Island development libs {}", std::process::id()));
        for name in ["debug", "release"] {
            let implicit = root.join(name);
            let explicit = root.join("x86_64-pc-windows-msvc").join(name);
            fs::create_dir_all(implicit.join("deps"))?;
            fs::create_dir_all(explicit.join("deps"))?;
            for module in ["process", "media", "power", "devices"] {
                fs::write(implicit.join(format!("deps/island_{module}.dll")), module)?;
            }
            fs::write(explicit.join("island_utf8.dll"), name)?;
            fs::write(explicit.join("deps/island_http.dll"), b"http")?;
            for profile in [&implicit, &explicit] {
                let lib = profile.join("lib/island");
                fs::create_dir_all(&lib)?;
                fs::write(lib.join("http.dll"), b"installed")?;
                prepare_development_libs(profile)?;
                for module in ["process", "media", "power", "devices"] {
                    let installed = fs::read_to_string(lib.join(format!("{module}.dll")))?;
                    assert_eq!(installed, module);
                    assert!(lib.join(format!(".cargo-{module}")).is_file());
                }
                assert_eq!(fs::read_to_string(lib.join("utf8.dll"))?, name);
                assert!(lib.join(".cargo-utf8").is_file());
                assert_eq!(fs::read(lib.join("http.dll"))?, b"installed");
                assert!(!lib.join(".cargo-http").exists());
            }
            fs::write(implicit.join("deps/island_process.dll"), b"rebuilt")?;
            prepare_development_libs(&explicit)?;
            assert_eq!(
                fs::read(explicit.join("lib/island/process.dll"))?,
                b"rebuilt"
            );
        }
        fs::remove_dir_all(root)
    }

    #[test]
    fn an_installed_host_ignores_cargo_named_files_without_a_deps_directory() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("Island distribution {}", std::process::id()));
        let profile = root.join("release");
        fs::create_dir_all(&profile)?;
        for name in ["utf8", "http", "process", "media", "power", "devices"] {
            fs::write(profile.join(format!("island_{name}.dll")), b"unrelated")?;
        }
        prepare_development_libs(&profile)?;
        assert!(!profile.join("lib").exists());
        fs::remove_dir_all(root)
    }

    #[test]
    fn a_failed_deployment_preserves_ownership_and_can_be_retried() -> io::Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let profile =
            std::env::temp_dir().join(format!("Island failed deployment {}", std::process::id()));
        fs::create_dir_all(profile.join("deps"))?;
        prepare_development_libs(&profile)?;
        assert!(!profile.join("lib").exists());
        let lib = profile.join("lib/island");
        let installed = lib.join("utf8.dll");
        let managed = lib.join(".cargo-utf8");
        let source = profile.join("island_utf8.dll");
        fs::write(&source, b"cargo")?;
        let lock = fs::File::options().read(true).share_mode(0).open(&source)?;
        assert!(prepare_development_libs(&profile).is_err());
        assert_eq!(lib.read_dir()?.count(), 0);
        drop(lock);

        fs::create_dir_all(&managed)?;
        assert!(prepare_development_libs(&profile).is_err());
        assert!(!installed.try_exists()?);
        assert_eq!(lib.read_dir()?.count(), 1);
        fs::remove_dir(&managed)?;
        prepare_development_libs(&profile)?;
        assert!(managed.is_file());
        assert_eq!(fs::read(&installed)?, b"cargo");

        fs::remove_file(&installed)?;
        fs::create_dir(&installed)?;
        assert!(prepare_development_libs(&profile).is_err());
        assert!(managed.is_file());
        fs::remove_file(&managed)?;
        assert!(prepare_development_libs(&profile).is_err());
        assert_eq!(lib.read_dir()?.count(), 1);
        fs::remove_dir(&installed)?;
        fs::write(&installed, b"shipped")?;
        prepare_development_libs(&profile)?;
        assert_eq!(fs::read(installed)?, b"shipped");
        fs::remove_dir_all(profile)
    }
}
