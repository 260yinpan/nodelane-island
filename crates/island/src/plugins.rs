mod edits;
mod preferences;
mod window;

#[cfg(any(debug_assertions, feature = "dev-tools"))]
pub(crate) use window::demo_preferences;

use crate::{
    logging::Log,
    placement::Store,
    single_instance::{self, Listener, Primary},
    tray,
};
use anyhow::{Context, Result};
use island_core::{
    activity::ActivityId,
    prefs::window::{ChannelEdit, Target},
    stage::{Input, MenuAction, StageEvent},
};
use island_script::{PluginEvent, PluginRouter, Supervisor};
use island_win::{InputSender, NotificationIcon, Options, preferences::Preferences};
#[cfg(any(test, debug_assertions, feature = "dev-tools"))]
use std::{fs, io, path::Path};
use std::{
    sync::{Arc, Weak, mpsc},
    thread,
};

pub(crate) fn run(stats: bool) -> Result<()> {
    let Some(mut primary) = single_instance::acquire()? else {
        return Ok(());
    };
    run_host(stats, Some(&mut primary))
}

/// 仅在夹具的隔离目录中绕过单实例与全局快捷键。
#[cfg(any(debug_assertions, feature = "dev-tools"))]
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
    #[cfg(any(debug_assertions, feature = "dev-tools"))]
    let skip_global_hotkey = primary.is_none();
    run_services(primary, routes.clone(), move |connect| {
        let mut present = |id: ActivityId, value| {
            routes.send(&id.plugin, PluginEvent::Presentation(id.id, value));
        };
        let mut options = Options {
            stats,
            #[cfg(any(debug_assertions, feature = "dev-tools"))]
            skip_global_hotkey,
            ..Default::default()
        };
        options.presentations = Some(&mut present);
        run_stage(options, routes.clone(), connect)
    })
}

struct StageConnection {
    ready: mpsc::SyncSender<(InputSender, mpsc::Receiver<()>)>,
    menu: mpsc::Sender<Request>,
}

enum Request {
    Menu(MenuAction),
    Diagnostic(Arc<str>),
}

fn run_services(
    primary: Option<&mut Primary>,
    plugins: PluginRouter,
    stage: impl FnOnce(StageConnection) -> Result<(), island_win::Error>,
) -> Result<()> {
    let (ready, input) = mpsc::sync_channel::<(InputSender, mpsc::Receiver<()>)>(1);
    // 仅接收用户菜单和诊断点击；即使反向 UI 输入队列已满，Stage 也不等待。
    let (menu, actions) = mpsc::channel();
    // The writer outlives both the UI and its startup thread, including failed connections.
    let mut log = None;
    let result = thread::scope(|scope| {
        let writer = &mut log;
        let startup = thread::Builder::new()
            .name("Island startup".into())
            .spawn_scoped(scope, move || -> Result<_> {
                let diagnostics = plugins.clone();
                *writer = Log::start(move || diagnostics.notify_diagnostics());
                let (out, loaded) = input.recv()?;
                let services = Services::start(primary, plugins, &out, loaded);
                for action in actions {
                    if let Err(error) = services.dispatch(action) {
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
    options: Options<'_>,
    routes: PluginRouter,
    connect: StageConnection,
) -> Result<(), island_win::Error> {
    let menu = Arc::new(connect.menu);
    // 路由由运行时共享，只有 Stage 持有发送端。否则退出时启动线程将等不到断开。
    let requests = Arc::downgrade(&menu);
    if !routes.set_diagnostic_handler(move |id| {
        if let Some(requests) = requests.upgrade() {
            let _ = requests.send(Request::Diagnostic(id));
        }
    }) {
        return Err(island_win::Error::Check(
            "diagnostic handler already installed",
        ));
    }
    island_win::run(options, move |out| {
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
                let _ = menu.send(Request::Menu(action));
            }
            other => {
                routes.route(other);
            }
        })
    })
}

struct Services<'a> {
    controls: Arc<tray::Tray>,
    tray: Result<Option<(Listener<'a>, NotificationIcon)>>,
    window: Arc<Preferences>,
    runtime: Result<Arc<Runtime>>,
}

struct Runtime {
    routes: PluginRouter,
    supervisor: Supervisor,
    writers: preferences::Writers,
}

impl<'a> Services<'a> {
    fn start(
        primary: Option<&'a mut Primary>,
        plugins: PluginRouter,
        out: &InputSender,
        loaded: mpsc::Receiver<()>,
    ) -> Self {
        let runtime = (|| -> Result<_> {
            #[cfg(any(debug_assertions, feature = "dev-tools"))]
            {
                let exe = std::env::current_exe()?;
                prepare_development_libs(exe.parent().context("missing executable directory")?)?;
            }
            loaded.recv()?;
            let (routes, writers) = preferences::connect(plugins)?;
            let out = out.clone();
            let supervisor =
                Supervisor::installed(routes.clone(), move |input| out.send(input).is_ok())?;
            Ok(Arc::new(Runtime {
                routes,
                supervisor,
                writers,
            }))
        })()
        .inspect_err(|error| {
            let message = format!("插件运行时启动失败：{error}");
            let _ = out.send(Input::Hotkey(Default::default()));
            let _ = out.send(Input::Command(island_script::diagnostic_banner(
                "runtime-start",
                "",
                &message,
            )));
        });
        let source = runtime.as_ref().ok().map(Arc::downgrade);
        let controls = Arc::new(tray::Tray::new(out.clone()));
        let window = window::installed(controls.clone(), &runtime);
        let tray = primary
            .map(|primary| -> Result<_> {
                let icon = tray::start(
                    controls.clone(),
                    tray::Mode::Installed,
                    window.clone(),
                    move || {
                        source
                            .as_ref()
                            .and_then(Weak::upgrade)
                            .context("插件运行时尚未启动，无法重载")?
                            .supervisor
                            .reload_all();
                        Ok(())
                    },
                )?;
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
            window,
            runtime,
        }
    }

    fn dispatch(&self, request: Request) -> Result<()> {
        let action = match request {
            Request::Diagnostic(id) => {
                let target = if id.is_empty() {
                    Target::Home
                } else {
                    Target::Diagnostic(id)
                };
                return Ok(self.window.open(target)?);
            }
            Request::Menu(action) => action,
        };
        let runtime = || self.runtime.as_deref().ok().context("插件运行时尚未启动");
        match action {
            MenuAction::Preferences(channel) => {
                self.window
                    .open(channel.map_or(Target::Home, Target::Channel))?;
            }
            MenuAction::SetResidency(channel, resident) => {
                runtime()?.channel(&channel, ChannelEdit::Resident(resident))?
            }
            MenuAction::DisableAlerts(channel) => {
                runtime()?.channel(&channel, ChannelEdit::Enabled(false))?
            }
            MenuAction::ReloadPlugin(plugin) => runtime()?.supervisor.reload_plugin(plugin),
            MenuAction::ReloadAll => runtime()?.supervisor.reload_all(),
            MenuAction::HideIdle => runtime()?.idle_visible(false)?,
            MenuAction::HideIsland => {
                self.controls.set_paused(true)?;
                self.window.refresh();
            }
        }
        Ok(())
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
        // 窗口线程先撤销会话并释放运行时引用，再执行插件的 unload 回调、清空写队列。
        let window = self.window.shutdown();
        let runtime = self.runtime.and_then(|runtime| {
            let runtime =
                Arc::into_inner(runtime).context("preference service is still running")?;
            let stopped = runtime.supervisor.shutdown();
            runtime.writers.config.flush()?;
            Ok(stopped?)
        });
        tray?;
        window?;
        runtime
    }
}

// 正式宿主只读包内 lib/island；仅开发构建从 Cargo 产物更新有托管标记的副本。
#[cfg(any(test, debug_assertions, feature = "dev-tools"))]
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
    use std::{env, os::windows::fs::OpenOptionsExt, path::PathBuf, process};

    // 只有子进程能访问安装目录，隔离 AppData、全局日志订阅和插件运行时。
    pub(super) fn isolated_installation() -> Result<Option<PathBuf>> {
        const ROOT: &str = "ISLAND_HOST_TEST_ROOT";
        if let Some(root) = env::var_os(ROOT).map(PathBuf::from) {
            assert_eq!(root.parent(), Some(env::temp_dir().as_path()));
            for (key, subdir) in [("APPDATA", "roaming"), ("LOCALAPPDATA", "local")] {
                assert_eq!(env::var_os(key), Some(root.join(subdir).into()), "{key}");
            }
            assert!(root.read_dir()?.next().is_none(), "隔离目录必须为空");
            let dir = root.join("roaming/Island");
            fs::create_dir_all(dir.join("plugins"))?;
            return Ok(Some(dir));
        }

        let test = thread::current();
        let name = test.name().context("缺少 libtest 测试名")?;
        let root = env::temp_dir().join(format!(
            "Island {} {}",
            process::id(),
            name.replace("::", ".")
        ));
        let mut child = process::Command::new(env::current_exe()?);
        fs::create_dir(&root)?;
        let output = child
            .args(["--exact", name, "--test-threads=1"])
            .env(ROOT, &root)
            .env("APPDATA", root.join("roaming"))
            .env("LOCALAPPDATA", root.join("local"))
            .output();
        // libtest 零匹配也返回成功；新目录必须由子用例实际创建。
        let ran = root.join("roaming").is_dir();
        let cleanup = fs::remove_dir_all(root);
        let output = output?;
        assert!(
            output.status.success() && ran,
            "{name} ({}):\n{}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        cleanup?;
        Ok(None)
    }

    pub(super) fn start_runtime(
        send: impl FnMut(Input) -> bool + Send + 'static,
    ) -> Result<Runtime> {
        let (routes, writers) = preferences::connect(PluginRouter::default())?;
        let supervisor = Supervisor::installed(routes.clone(), send)?;
        Ok(Runtime {
            routes,
            supervisor,
            writers,
        })
    }

    #[test]
    fn an_early_stage_failure_is_logged_and_the_writer_is_closed() -> Result<()> {
        const FAILURE: &str = "test UI failed before connecting";
        if isolated_installation()?.is_none() {
            return Ok(());
        }
        let error = run_services(None, PluginRouter::default(), |_| {
            Err(island_win::Error::Check(FAILURE))
        })
        .unwrap_err();
        assert_eq!(error.to_string(), FAILURE);
        let dir = PathBuf::from(env::var_os("LOCALAPPDATA").unwrap());
        let log = fs::File::options()
            .read(true)
            .share_mode(0)
            .open(dir.join("Island/logs/island.log"))?;
        assert!(io::read_to_string(log)?.contains(FAILURE));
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
