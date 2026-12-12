//! Production lifecycle. File I/O and timed joins run on the coordinator. A
//! separate outbox consumer continues forwarding healthy snapshots during a join.
use crate::{
    HostError, PluginHost, PluginRouter, PluginSpec,
    crash::CrashState,
    discovery::discover_watching,
    mailbox::Retirement,
    shadow,
    watch::{Change, Changes, Notifications, Wake, WatchSet},
};
use island_core::{
    HotkeyConfig, MonitorPolicy,
    activity::{
        ChannelId, ChannelPolicy, DEFAULT_ACTIVITY_CHANNEL, DEFAULT_ALERT_CHANNEL, Residency,
    },
    arbiter::{ChannelOverride, PluginPolicy},
    stage::{Input, ReducedMotionPolicy},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak, atomic::Ordering, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub struct RuntimePaths {
    pub config_dir: PathBuf,
    pub lib_dir: PathBuf,
    pub state_dir: PathBuf,
    /// A dedicated directory containing only Island's plugin generations.
    pub shadow_root: PathBuf,
}

#[derive(Default)]
struct Initializers {
    pending: Vec<Arc<str>>,
    started: usize,
    retry: Option<Arc<str>>,
}

pub(crate) struct Session {
    pub crash: CrashState,
    // Ordered by entry into top-level code. None closes the one-shot health window.
    initializing: Mutex<Option<Initializers>>,
    // An abandoned thread retains this lease. Even a second supervisor in the
    // same process must not sweep its generation while it might still be in Lua.
    pub shadow_lease: Arc<File>,
}

impl Session {
    fn open(paths: &RuntimePaths) -> Result<Self, HostError> {
        fs::create_dir_all(&paths.shadow_root)?;
        fs::create_dir_all(&paths.state_dir)?;
        let lease = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(paths.shadow_root.join(".session"))?;
        let crash = CrashState::open(&paths.state_dir, &paths.shadow_root)?;
        for entry in fs::read_dir(&paths.shadow_root)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                remove_shadow(&entry.path());
            }
        }
        Ok(Self {
            crash,
            initializing: Mutex::new(Some(Initializers::default())),
            shadow_lease: Arc::new(lease),
        })
    }

    fn begin(self: &Arc<Self>, id: &str, ready: mpsc::Sender<()>) -> io::Result<Initialization> {
        let mut initializing = self.initializing.lock().expect("startup markers");
        self.crash.mark_initializing(id)?;
        let batch = initializing.get_or_insert_with(Initializers::default);
        let id: Arc<str> = id.into();
        batch.pending.push(id.clone());
        batch.started += 1;
        Ok(Initialization {
            session: Arc::downgrade(self),
            id,
            ready,
        })
    }

    fn finished(&self, id: &str) -> io::Result<()> {
        let mut initializing = self.initializing.lock().expect("startup markers");
        if let Some(batch) = &mut *initializing {
            let current = batch.pending.last().is_some_and(|last| &**last == id);
            batch.pending.retain(|pending| &**pending != id);
            if current {
                return match batch.pending.last().or(batch.retry.as_ref()) {
                    // begin already persisted this retry. Keep its marker continuously
                    // readable until the new five-second health window expires.
                    Some(marker) if marker.as_ref() == id => Ok(()),
                    Some(other) => self.crash.mark_initializing(other),
                    // Preserve the sole startup candidate through the five-second window.
                    None if batch.started == 1 => Ok(()),
                    None => self.crash.awaiting_health(),
                };
            }
        }
        Ok(())
    }

    fn healthy(&self) -> io::Result<()> {
        let mut initializing = self.initializing.lock().expect("startup markers");
        *initializing = None;
        self.crash.clear_initializing()
    }
}

/// Dropped on return from top-level Lua, including errors and failed starts.
pub(crate) struct Initialization {
    session: Weak<Session>,
    id: Arc<str>,
    ready: mpsc::Sender<()>,
}

impl Drop for Initialization {
    fn drop(&mut self) {
        if let Some(session) = self.session.upgrade()
            && let Err(error) = session.finished(&self.id)
        {
            tracing::error!(plugin = %self.id, %error, "recording completed plugin initialization");
        }
        let _ = self.ready.send(());
    }
}

pub(crate) fn remove_shadow(dir: &Path) {
    if let Err(error) = crate::fs_retry::transient(|| fs::remove_dir_all(dir))
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(path = %dir.display(), %error, "removing retired shadow directory");
    }
}

pub struct Supervisor {
    router: PluginRouter,
    notifications: Arc<Notifications>,
    worker: Option<JoinHandle<Result<(), HostError>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChannelEdit {
    Residency(Residency),
    AlertsEnabled(bool),
}

impl ChannelEdit {
    fn accepts(self, policy: &PluginPolicy, name: &str) -> bool {
        match self {
            Self::Residency(_) => {
                name == DEFAULT_ACTIVITY_CHANNEL
                    || matches!(
                        policy.channels.get(name),
                        Some(ChannelPolicy::Activity { .. })
                    )
            }
            Self::AlertsEnabled(_) => {
                name == DEFAULT_ALERT_CHANNEL
                    || matches!(policy.channels.get(name), Some(ChannelPolicy::Alert { .. }))
            }
        }
    }

    fn field(self, policy: &PluginPolicy, name: &str) -> Option<Self> {
        let value = policy.overrides.get(name)?;
        match self {
            Self::Residency(_) => value.resident.map(Self::Residency),
            Self::AlertsEnabled(_) => value.enabled.map(Self::AlertsEnabled),
        }
    }

    fn apply(self, value: &mut ChannelOverride) {
        match self {
            Self::Residency(resident) => value.resident = Some(resident),
            Self::AlertsEnabled(enabled) => value.enabled = Some(enabled),
        }
    }
}

impl Supervisor {
    /// Launch the trusted per-user installation described by the Island plugin contract.
    pub fn installed(
        router: PluginRouter,
        send: impl FnMut(Input) -> bool + Send + 'static,
    ) -> io::Result<Self> {
        let app_dir = |var| {
            std::env::var_os(var)
                .map(|v| PathBuf::from(v).join("Island"))
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{var} missing")))
        };
        let local = app_dir("LOCALAPPDATA")?;
        let paths = RuntimePaths {
            config_dir: app_dir("APPDATA")?,
            lib_dir: std::env::current_exe()?.with_file_name("lib"),
            state_dir: local.join("state"),
            shadow_root: local.join("shadow"),
        };
        Self::spawn(paths, router, send)
    }

    /// Start a headless supervisor with the same lifecycle as the desktop installation.
    /// Return false from the sink when the Stage disconnects.
    ///
    /// # Safety
    /// All scripts and modules in the configured paths, including future edits, must
    /// be trusted. The supervisor owns and cleans every generation under shadow_root.
    pub unsafe fn start(
        paths: RuntimePaths,
        router: PluginRouter,
        send: impl FnMut(Input) -> bool + Send + 'static,
    ) -> io::Result<Self> {
        Self::spawn(paths, router, send)
    }

    fn spawn(
        paths: RuntimePaths,
        router: PluginRouter,
        send: impl FnMut(Input) -> bool + Send + 'static,
    ) -> io::Result<Self> {
        let notifications = Arc::new(Notifications::default());
        let changes = notifications.clone();
        let (armed, started) = mpsc::channel();
        let routes = router.clone();
        let worker = thread::Builder::new()
            .name("Island plugin lifecycle".into())
            .spawn(move || {
                supervise(paths, router, send, changes, armed).inspect_err(|error| {
                    tracing::error!(%error, "plugin supervisor stopped");
                })
            })?;
        // Desktop startup calls from its bootstrap thread. Only the initial OS
        // handles and directory watches must be ready before returning success.
        if started.recv().is_err() {
            return Err(match worker.join() {
                Ok(Err(error)) => io::Error::other(error),
                _ => io::Error::other("plugin supervisor stopped during startup"),
            });
        }
        Ok(Self {
            router: routes,
            notifications,
            worker: Some(worker),
        })
    }

    /// Rediscover plugins and replace every enabled generation on the lifecycle thread.
    pub fn reload_all(&self) {
        self.notifications.reload_all();
    }

    /// 应用写入器已接受的策略与目录顺序，避免重载未受影响的 VM。
    pub fn refresh_preferences(&self) {
        self.notifications.refresh_preferences();
    }

    pub fn diagnostics(&self) -> crate::DiagnosticsSnapshot {
        self.router.diagnostics()
    }

    /// Queue a retry on the lifecycle thread. Only the current session's suspect can be released.
    pub fn clear_safe_mode_and_reload(&self, plugin_id: &str) -> bool {
        if self.router.diagnostics.is_quarantined(plugin_id) {
            self.notifications.retry(plugin_id);
            true
        } else {
            false
        }
    }

    /// Rediscover the selected plugin before retiring its current generation.
    pub fn reload_plugin(&self, plugin: impl Into<Arc<str>>) {
        self.notifications.reload_plugin(plugin.into());
    }

    /// Session preferences share the configuration delivery path with file edits.
    pub fn set_residency(&self, channel: ChannelId, resident: Residency) {
        self.notifications
            .set_channel(channel, ChannelEdit::Residency(resident));
    }

    pub fn disable_alerts(&self, channel: ChannelId) {
        self.notifications
            .set_channel(channel, ChannelEdit::AlertsEnabled(false));
    }

    pub fn hide_idle(&self) {
        self.notifications.hide_idle();
    }

    /// Call after disconnecting the UI receiver, so a producer waiting for space can exit.
    pub fn shutdown(mut self) -> Result<(), HostError> {
        self.notifications.stop();
        self.worker
            .take()
            .expect("supervisor owns its worker")
            .join()
            .map_err(|_| io::Error::other("plugin supervisor panicked"))?
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.notifications.stop();
    }
}

fn supervise(
    paths: RuntimePaths,
    router: PluginRouter,
    send: impl FnMut(Input) -> bool + Send + 'static,
    changes: Arc<Notifications>,
    armed: mpsc::Sender<()>,
) -> Result<(), HostError> {
    let session = Arc::new(Session::open(&paths)?);
    let mut host = PluginHost::with_router(&paths.lib_dir, router)?;
    host.session = Some(session.clone());
    let out = host.out.clone();
    let disconnected = changes.clone();
    let forward = thread::Builder::new()
        .name("Island plugin output".into())
        .spawn(move || {
            out.forward(send);
            disconnected.stop();
        })?;
    let mut coordinator = Coordinator {
        host,
        paths,
        session,
        changes,
        watches: WatchSet::default(),
        deferred: Changes::default(),
        reload_all: false,
        reload_plugins: BTreeSet::new(),
        channel_edits: BTreeMap::new(),
        generation: 0,
        idle_visible: None,
        monitor_policy: None,
        reduced_motion: None,
        fullscreen_hide: None,
        hotkey: None,
    };
    let result = coordinator.run(armed);
    coordinator.stop();
    drop(coordinator);
    forward
        .join()
        .map_err(|_| io::Error::other("plugin output panicked"))?;
    result
}

struct Coordinator {
    host: PluginHost,
    session: Arc<Session>,
    paths: RuntimePaths,
    watches: WatchSet,
    changes: Arc<Notifications>,
    // A failed discovery keeps the last configuration and all edits since it was read.
    deferred: Changes,
    reload_all: bool,
    reload_plugins: BTreeSet<Arc<str>>,
    channel_edits: BTreeMap<Arc<str>, BTreeMap<Arc<str>, ChannelEdit>>,
    generation: u64,
    // The initial scan and an explicit return to the default can both reveal the Idle Dock.
    idle_visible: Option<Option<bool>>,
    monitor_policy: Option<MonitorPolicy>,
    reduced_motion: Option<ReducedMotionPolicy>,
    fullscreen_hide: Option<bool>,
    hotkey: Option<HotkeyConfig>,
}

impl Coordinator {
    fn run(&mut self, armed: mpsc::Sender<()>) -> Result<(), HostError> {
        let config = std::path::absolute(&self.paths.config_dir)?;
        self.paths.config_dir = config.clone();
        fs::create_dir_all(config.join("plugins"))?;
        self.watches.update(
            &config,
            &[config.join("plugins")],
            &self.deferred,
            &self.changes,
        )?;
        let _ = armed.send(());
        self.host
            .router
            .diagnostics
            .quarantine(self.session.crash.quarantine());
        if let Some(id) = self.session.crash.suspect() {
            tracing::warn!(plugin = id, "Safe Mode disabled plugin for this session");
            self.host
                .out
                .control(Input::Command(crate::diagnostic_banner(
                    &format!("safe-mode/{id}"),
                    id,
                    &format!("Safe Mode 已停用插件 {id}"),
                )));
        }
        self.rescan(true, true);
        let mut healthy = self
            .session
            .initializing
            .lock()
            .expect("startup markers")
            .as_ref()
            .filter(|batch| batch.started > 0)
            .map(|_| Instant::now() + Duration::from_secs(5));
        loop {
            match self.changes.wait(healthy) {
                Wake::Stop => return Ok(()),
                Wake::Retry(id) => {
                    let Some(spec) = self
                        .host
                        .plugins()
                        .iter()
                        .find(|p| p.id == id && p.policy.enabled)
                        .cloned()
                    else {
                        continue;
                    };
                    if self.session.crash.release(&id) {
                        self.host.router.diagnostics.quarantine(None);
                        self.session
                            .initializing
                            .lock()
                            .expect("startup markers")
                            .get_or_insert_with(Initializers::default)
                            .retry = Some(id.as_str().into());
                        if let Err(error) =
                            self.apply(spec, &Changes::default(), true, true, Instant::now())
                        {
                            self.launch_error(&id, &error);
                        }
                        healthy = Some(Instant::now() + Duration::from_secs(5));
                    }
                }
                Wake::Healthy => {
                    self.session.healthy()?;
                    healthy = None;
                }
                Wake::Rescan {
                    changes,
                    preferences,
                    reload_all,
                    mut reload_plugins,
                } => {
                    self.deferred.merge(changes);
                    self.reload_all |= reload_all;
                    self.reload_plugins.append(&mut reload_plugins);
                    self.rescan(false, preferences);
                }
                Wake::Display {
                    channels,
                    hide_idle,
                } => {
                    if hide_idle {
                        // A rejected first config still leaves the default visible Idle Dock.
                        self.idle_visible.get_or_insert(None);
                        self.host.out.control(Input::IdleVisible(false));
                    }
                    for (channel, edit) in channels {
                        self.set_channel(channel, edit);
                    }
                }
            }
        }
    }

    fn rescan(&mut self, startup: bool, preferences: bool) {
        let started = Instant::now();
        self.host.router.diagnostics.scan_complete(false);
        let config = &self.paths.config_dir;
        let result = self
            .host
            .router
            .policy_source
            .as_ref()
            .map_or(Ok(None), |read| read())
            .and_then(|pending| {
                discover_watching(config, pending, |dirs| {
                    self.watches
                        .update(config, dirs, &self.deferred, &self.changes)
                })
                .map_err(|error| (&error).into())
            });
        let mut found = match result {
            Ok(found) => found,
            Err(error) => {
                tracing::warn!(error = %error.reason, "keeping last plugin configuration");
                self.host.router.report_config_error(error);
                self.host.router.diagnostics.scan_complete(true);
                self.update_hotkey(None, false);
                return;
            }
        };
        let edits = std::mem::take(&mut self.deferred);
        let config_changed = preferences
            || self.reload_all
            || edits.affects(|p, _| {
                p.parent() == Some(config)
                    && p.file_name()
                        .is_some_and(|n| n.eq_ignore_ascii_case("config.toml"))
            });
        let hotkey = found
            .hotkey
            .as_ref()
            .inspect_err(|error| {
                if config_changed || self.hotkey.is_none() {
                    tracing::warn!(%error, "keeping last valid keyboard shortcut");
                }
            })
            .ok()
            .copied();
        self.update_hotkey(hotkey, config_changed);
        if self.idle_visible != Some(found.idle_visible) {
            self.host
                .out
                .control(Input::IdleVisible(found.idle_visible.unwrap_or(true)));
            self.idle_visible = Some(found.idle_visible);
        }
        if self.monitor_policy != Some(found.monitor_policy) {
            self.host
                .out
                .control(Input::MonitorPolicy(found.monitor_policy));
            self.monitor_policy = Some(found.monitor_policy);
        }
        if self.reduced_motion != Some(found.reduced_motion) {
            self.host
                .out
                .control(Input::ReducedMotionPolicy(found.reduced_motion));
            self.reduced_motion = Some(found.reduced_motion);
        }
        if self.fullscreen_hide != Some(found.fullscreen_hide) {
            self.host
                .out
                .control(Input::FullscreenHide(found.fullscreen_hide));
            self.fullscreen_hide = Some(found.fullscreen_hide);
        }
        let removed: Vec<_> = self
            .host
            .plugins()
            .iter()
            .filter(|p| {
                !found.plugins.iter().any(|new| new.id == p.id)
                    && !found
                        .rejected
                        .iter()
                        .any(|entry| entry.retains_source(&p.source))
            })
            .map(|p| p.id.clone())
            .collect();
        for id in removed {
            self.unload(&id);
            self.host.forget(&id);
            self.channel_edits.remove(id.as_str());
        }
        self.host.router.diagnostics.scanned(&mut found);
        for spec in found.plugins {
            if self.changes.stopped() {
                break;
            }
            let id = spec.id.clone();
            self.host.router.diagnostics.remember(&spec);
            if let Err(error) = self.apply(spec, &edits, config_changed, startup, started) {
                self.launch_error(&id, &error);
                tracing::warn!(plugin = %id, %error, "updating plugin generation");
            }
        }
        self.reload_all = false;
        self.reload_plugins.clear();
        self.host.router.diagnostics.scan_complete(true);
        if let Some(done) = &self.host.router.after_scan {
            done();
        }
    }

    fn launch_error(&self, id: &str, error: &HostError) {
        self.host
            .router
            .diagnostics
            .launch_error(id, Some(error.to_string().into()));
        self.host
            .out
            .control(Input::Command(crate::diagnostic_banner(
                id,
                id,
                &format!("插件 {id} 启动失败：{error}"),
            )));
    }

    fn update_hotkey(&mut self, requested: Option<HotkeyConfig>, config_changed: bool) {
        let hotkey = requested.or(self.hotkey).unwrap_or_default();
        // 注册冲突时 Win32 仍持有旧键。保存配置或重载全部时重发有效请求，由 Win32 按实际绑定去重。
        let retry = config_changed && requested.is_some_and(|c| c.enabled);
        if self.hotkey != Some(hotkey) || retry {
            self.host.out.control(Input::Hotkey(hotkey));
            self.hotkey = Some(hotkey);
        }
    }

    fn set_channel(&mut self, channel: ChannelId, edit: ChannelEdit) {
        let Some(spec) = self
            .host
            .plugins()
            .iter()
            .find(|p| p.id == channel.plugin.as_ref())
        else {
            return;
        };
        if spec.policy.enabled && edit.accepts(&spec.policy, &channel.channel) {
            self.channel_edits
                .entry(channel.plugin)
                .or_default()
                .insert(channel.channel, edit);
            self.host.out.control(self.policy(spec));
        }
    }

    fn policy(&self, spec: &PluginSpec) -> Input {
        let mut policy = spec.policy.clone();
        // Safe Mode 只覆盖发往舞台的策略，菜单操作也不能解除本次隔离。
        policy.enabled &= self.session.crash.suspect() != Some(&spec.id);
        if let Some(edits) = self.channel_edits.get(spec.id.as_str()) {
            for (name, edit) in edits {
                edit.apply(policy.overrides.entry(name.clone()).or_default());
            }
        }
        Input::Configure(spec.id.as_str().into(), policy)
    }

    fn apply(
        &mut self,
        mut spec: PluginSpec,
        edits: &Changes,
        config_changed: bool,
        startup: bool,
        scan_start: Instant,
    ) -> Result<(), HostError> {
        let old = self.host.plugins().iter().find(|p| p.id == spec.id);
        if let Some(edits) = self.channel_edits.get_mut(spec.id.as_str()) {
            // Unrelated saves and VM replacements retain a menu choice. An external
            // edit to that field or a new Channel declaration takes precedence.
            edits.retain(|name, edit| {
                old.is_some_and(|old| {
                    old.policy.channels.get(name) == spec.policy.channels.get(name)
                        && edit.field(&old.policy, name) == edit.field(&spec.policy, name)
                })
            });
        }
        let running = self.host.generation(&spec.id);
        if !spec.policy.enabled || self.session.crash.suspect() == Some(&spec.id) {
            let publish_policy = config_changed || old.is_none();
            if running.is_some() {
                self.unload(&spec.id);
            }
            if publish_policy {
                self.host.out.control(self.policy(&spec));
            }
            self.host.remember(spec);
            return Ok(());
        }
        let source_changed = self.reload_all
            || self.reload_plugins.contains(spec.id.as_str())
            || old.is_none_or(|p| p.source != spec.source || p.script != spec.script)
            || touched(&spec, edits);
        let settings_changed = old.is_some_and(|p| p.settings != spec.settings)
            || config_changed
                && running.as_ref().is_some_and(|g| {
                    g.delivered_settings
                        .lock()
                        .expect("delivered Settings")
                        .as_ref()
                        .is_some_and(|(_, s)| s != &spec.settings)
                });
        let listener = running
            .as_ref()
            .is_some_and(|g| g.is_active() && g.settings_listeners.load(Ordering::Acquire) > 0);
        if running.is_some() && !source_changed && (!settings_changed || listener) {
            if config_changed {
                self.host.out.control(self.policy(&spec));
            }
            if settings_changed && let Some(g) = &running {
                spec.settings = g.deliver_settings(spec.settings, Some(scan_start));
            }
            self.host.remember(spec);
            return Ok(());
        }

        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(HostError::HandlesExhausted)?;
        let dir = shadow::prepare(
            &self.paths.shadow_root,
            &spec,
            self.generation,
            spec.directory_plugin,
        )
        .inspect_err(|error| {
            if error.kind() == io::ErrorKind::InvalidData
                && fs::read_to_string(&spec.source).is_ok_and(|s| s != spec.script.as_ref())
            {
                // A second save raced discovery. Reparse its Header before touching
                // the old generation; a permanently invalid image never schedules a retry.
                self.changes.changed_path(spec.source.clone());
            }
        })?;
        let (ready, initialized) = mpsc::channel();
        let id = spec.id.clone();
        let result = (|| {
            let init = if startup {
                Some(self.session.begin(&spec.id, ready)?)
            } else {
                None
            };
            if running.is_some() {
                self.host.transition(
                    &spec.id,
                    Retirement::Reload,
                    [self.policy(&spec), Input::Reload(spec.id.as_str().into())],
                );
                self.host
                    .stop(&spec.id, Duration::from_secs(1), Retirement::Reload);
            } else {
                self.host.out.control(self.policy(&spec));
            }
            // SAFETY: The installed or explicitly trusted runtime paths supply this
            // generation's source, modules and subsequent edits. Lua stays on its thread.
            unsafe { self.host.start_generation(spec, Some(&dir), init) }
        })();
        if result.is_err() {
            remove_shadow(&dir);
        } else {
            tracing::info!(plugin = %id, generation = self.generation, "plugin generation started");
            if startup {
                // Mark plugins in execution order. A stuck top-level chunk must not keep
                // healthy siblings from starting; the wait has one deadline and no polling.
                let _ = initialized.recv_timeout(Duration::from_secs(1));
            }
        }
        result
    }

    fn unload(&mut self, id: &str) {
        self.host
            .transition(id, Retirement::Unload, [Input::Unload(id.into())]);
        self.host.unload(id);
    }

    fn stop(&mut self) {
        let ids: Vec<_> = self.host.plugins().iter().map(|p| p.id.clone()).collect();
        for id in &ids {
            self.host.retire(id, Retirement::Unload);
        }
        for id in ids {
            self.host.unload(&id);
        }
        if let Err(error) = self.session.healthy() {
            tracing::error!(%error, "clearing plugin initialization on orderly shutdown");
        }
    }
}

fn touched(spec: &PluginSpec, edits: &Changes) -> bool {
    let dir = spec
        .source
        .parent()
        .expect("discovered entry has a directory");
    edits.affects(|path, change| {
        // Writes below a watched directory also change its own timestamp.
        if path == spec.source || change == Change::Entry && spec.source.starts_with(path) {
            return true;
        }
        if spec.directory_plugin {
            path.starts_with(dir)
                && match path.extension() {
                    Some(ext) => ext.eq_ignore_ascii_case("lua") || ext.eq_ignore_ascii_case("dll"),
                    None => change == Change::Entry,
                }
        } else {
            path.parent() == Some(dir)
                && path
                    .file_name()
                    .is_some_and(|n| !n.as_encoded_bytes().starts_with(b"."))
                && path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("dll"))
        }
    })
}
