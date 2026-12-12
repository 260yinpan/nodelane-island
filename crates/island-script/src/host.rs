use crate::{
    ConfigDiagnostic, DiscoveryError, GenerationState, PluginSpec, discover,
    mailbox::{Outbox, Retirement, Sender, wait_ms},
    prefs::{
        ConfigWriter, PendingPreview, PrefsCapabilities, PrefsSession, PrefsSessionId, PreviewJob,
        Selection,
    },
    pump::Worker,
    watchdog::Watchdog,
};
use island_core::{
    activity::{AlertEndReason, AlertId, HOST_ALERT_CHANNEL, HostCommand, Presentation},
    arbiter::Owner,
    layout::{Identity, NodeId, ViewPath},
    prefs::{PrefsActionEvent, PreviewRequest},
    stage::{Input, StageEvent},
};
use std::{
    collections::HashMap,
    io,
    os::windows::io::{AsRawHandle, BorrowedHandle},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, RwLock, atomic::Ordering},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use thiserror::Error;
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::WaitForSingleObject,
};

#[derive(Debug, Error)]
pub enum HostError {
    #[error(transparent)]
    Discovery(#[from] DiscoveryError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Windows(#[from] windows::core::Error),
    #[error("plugin {0} already has a generation; unload it before loading a successor")]
    AlreadyLoaded(String),
    #[error("unknown plugin {0}")]
    UnknownPlugin(String),
    #[error("all exactly representable IslandPlugin handles have been issued")]
    HandlesExhausted,
}

#[derive(Clone, Debug)]
pub enum PluginEvent {
    Click {
        owner: Owner,
        node: NodeId,
        path: ViewPath,
    },
    AlertEnded(AlertId, u64, AlertEndReason),
    Presentation(Arc<str>, Option<Presentation>),
    /// Complete settings after applying the user's overrides to the Header defaults.
    Settings(toml::Table),
    PrefsOpen(PrefsSessionId),
    PrefsAction(PrefsSessionId, PrefsActionEvent),
    PrefsClose(PrefsSessionId),
    Preview(PreviewJob),
    Custom {
        name: String,
        payload: Option<Vec<u8>>,
    },
    Unload,
}

#[derive(Debug, PartialEq, Eq)]
pub enum UnloadResult {
    Exited,
    Abandoned,
    NotLoaded,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SettingsUpdate {
    Applied,
    /// Apply Input::Reload to the Stage before draining the successor's first snapshots.
    Reloaded(UnloadResult),
}

struct Generation {
    state: Arc<GenerationState>,
    out: Sender,
    thread: JoinHandle<()>,
    native_dir: PathBuf,
}

/// Runs explicitly managed generations and exposes their command mailbox.
/// [`crate::Supervisor`] installs generation-specific DLL directories, watches
/// the configured sources and owns Safe Mode for a production installation.
pub struct PluginHost {
    lib_dir: PathBuf,
    credential_prefix: Arc<str>,
    plugins: Vec<PluginSpec>,
    running: HashMap<String, Generation>,
    pub(crate) out: Arc<Outbox>,
    pub(crate) router: PluginRouter,
    pub(crate) session: Option<Arc<crate::supervisor::Session>>,
    watchdog: Arc<Watchdog>,
    idle_visible: Option<bool>,
}

impl PluginHost {
    /// An empty host. `lib_dir` contains the shipped Lua C modules under `island/`.
    pub fn new(lib_dir: &Path) -> Result<Self, HostError> {
        Self::with_router(lib_dir, PluginRouter::default())
    }

    pub fn with_router(lib_dir: &Path, router: PluginRouter) -> Result<Self, HostError> {
        Ok(Self {
            lib_dir: std::path::absolute(lib_dir)?,
            credential_prefix: "Island".into(),
            plugins: Vec::new(),
            running: HashMap::new(),
            out: Arc::new(Outbox::new()?),
            router,
            session: None,
            watchdog: Watchdog::start()?,
            idle_visible: None,
        })
    }

    /// Initialize LuaLS, discover plugins under `config_dir/plugins` and the configured
    /// additional directories, and asynchronously start each enabled plugin.
    ///
    /// # Safety
    /// All discovered scripts and native modules must be trusted and uphold Rust memory safety.
    pub unsafe fn open(config_dir: &Path, lib_dir: &Path) -> Result<Self, HostError> {
        let mut discovery = discover(config_dir)?;
        let mut host = Self::new(lib_dir)?;
        host.idle_visible = discovery.idle_visible;
        host.router.diagnostics.scanned(&mut discovery);
        for spec in discovery.plugins {
            // SAFETY: open's caller trusts every discovered plugin.
            unsafe { host.load(spec, None)? };
        }
        host.router.diagnostics.scan_complete(true);
        Ok(host)
    }

    /// Use %APPDATA%/Island and the lib directory beside the host executable.
    ///
    /// # Safety
    /// As for [Self::open], the plugin directories and everything loaded from them must be trusted.
    pub unsafe fn open_default() -> Result<Self, HostError> {
        let app_data = std::env::var_os("APPDATA")
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "APPDATA is unavailable"))?;
        let exe = std::env::current_exe()?;
        let lib_dir = exe.with_file_name("lib");
        // SAFETY: The caller trusts the configured default installation.
        unsafe { Self::open(&Path::new(&app_data).join("Island"), &lib_dir) }
    }

    /// Install a discovered policy and start its VM if enabled. Supply the generation's
    /// shadow directory here when native DLLs have been copied. Lua source modules and
    /// image paths always resolve against the original source directory.
    ///
    /// # Safety
    /// The script and modules reachable through its source and native paths must be trusted.
    pub unsafe fn load(
        &mut self,
        spec: PluginSpec,
        native_dir: Option<&Path>,
    ) -> Result<(), HostError> {
        // SAFETY: Inherits the caller's trust in the discovered script and its modules.
        unsafe { self.start_generation(spec, native_dir, None) }
    }

    pub(crate) unsafe fn start_generation(
        &mut self,
        spec: PluginSpec,
        native_dir: Option<&Path>,
        initialized: Option<crate::supervisor::Initialization>,
    ) -> Result<(), HostError> {
        if self.running.contains_key(&spec.id) {
            return Err(HostError::AlreadyLoaded(spec.id));
        }
        if spec.policy.enabled {
            let source_dir = spec.source.parent().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "missing plugin directory")
            })?;
            let native_dir = std::path::absolute(native_dir.unwrap_or(source_dir))?;
            let lib_dir = self.lib_dir.clone();
            let diagnostics = &self.router.diagnostics;
            let state = GenerationState::register(
                &spec.id,
                spec.schema.clone(),
                &self.watchdog,
                diagnostics.remember(&spec),
                diagnostics.clone(),
            )?;
            diagnostics.launch_error(&spec.id, None);
            let out = self.out.sender(state.clone());
            self.watchdog.register(out.clone());
            let worker = Worker::new(
                state.clone(),
                out.clone(),
                self.router.config_writer.clone(),
                self.credential_prefix.clone(),
            );
            let spec = spec.clone();
            let id = spec.id.clone();
            let worker_native_dir = native_dir.clone();
            let session = self.session.clone();
            // Install routing before Lua can send the first snapshot and receive a click.
            self.router.attach(&id, out.clone());
            // The closure owns Worker before spawn. Its Drop unregisters the handle even
            // if thread creation fails or the plugin thread unwinds.
            let thread = thread::Builder::new()
                .name(format!("island-plugin-{id}"))
                .spawn(move || {
                    let _shadow_lease = session.as_ref().map(|s| s.shadow_lease.clone());
                    let _registration = match session
                        .as_ref()
                        .map(|s| s.crash.enter(&spec.id))
                        .transpose()
                    {
                        Ok(registration) => registration,
                        Err(error) => {
                            let message = error.to_string();
                            worker.start_failed(&message);
                            tracing::error!(plugin = %spec.id, %error, "registering plugin thread");
                            return;
                        }
                    };
                    drop(session);
                    worker.run(spec, &worker_native_dir, &lib_dir, initialized);
                })
                .inspect_err(|_| {
                    self.router.detach(&id, Retirement::Unload);
                })?;
            self.running.insert(
                id,
                Generation {
                    state,
                    out,
                    thread,
                    native_dir,
                },
            );
        }
        self.remember(spec);
        Ok(())
    }

    pub(crate) fn remember(&mut self, spec: PluginSpec) {
        self.router.diagnostics.remember(&spec);
        if let Some(old) = self.plugins.iter_mut().find(|p| p.id == spec.id) {
            *old = spec;
        } else {
            self.plugins.push(spec);
        }
    }

    pub(crate) fn forget(&mut self, plugin: &str) {
        self.router.diagnostics.forget(plugin);
        self.plugins.retain(|spec| spec.id != plugin);
    }

    pub(crate) fn retire(&self, plugin: &str, reason: Retirement) {
        if let Some(g) = self.running.get(plugin) {
            g.out.retire_as(reason);
        }
    }

    pub(crate) fn transition<const N: usize>(
        &self,
        plugin: &str,
        reason: Retirement,
        controls: [Input; N],
    ) {
        if let Some(g) = self.running.get(plugin) {
            g.out.transition(reason, controls);
        } else {
            for input in controls {
                self.out.control(input);
            }
        }
    }

    /// Coordinator entry point for merged Settings from the configuration file. A plugin
    /// with a settings listener receives a merged event. Other active plugins restart with
    /// the new table already installed before their top-level code runs.
    ///
    /// # Safety
    /// On replacement, the script and modules must still be trusted. A supplied native
    /// directory belongs to the successor. Otherwise the current directory is reused.
    pub unsafe fn update_settings(
        &mut self,
        plugin: &str,
        settings: toml::Table,
        native_dir: Option<&Path>,
    ) -> Result<SettingsUpdate, HostError> {
        let spec = self
            .plugins
            .iter_mut()
            .find(|p| p.id == plugin)
            .ok_or_else(|| HostError::UnknownPlugin(plugin.into()))?;
        if crate::discovery::same_settings(&spec.settings, &settings) {
            return Ok(SettingsUpdate::Applied);
        }
        let Some(g) = self.running.get(plugin).filter(|g| g.state.is_active()) else {
            spec.settings = settings;
            self.router.diagnostics.remember(spec);
            return Ok(SettingsUpdate::Applied);
        };
        if g.state.settings_listeners.load(Ordering::Acquire) != 0 {
            spec.settings = g.state.deliver_settings(settings, None);
            self.router.diagnostics.remember(spec);
            return Ok(SettingsUpdate::Applied);
        }
        let mut replacement = spec.clone();
        replacement.settings = settings;
        let dir = native_dir.unwrap_or(&g.native_dir).to_owned();
        // SAFETY: The caller trusts this generation's source and native directory.
        unsafe { self.reload(replacement, Some(&dir)) }.map(SettingsUpdate::Reloaded)
    }

    /// Replace a generation after Input::Reload; the Stage owns the Activity grace period.
    /// Disabled replacements retract the plugin's published Activities and Alerts immediately.
    /// The return value tells the coordinator whether the old native directory is still in use.
    ///
    /// # Safety
    /// As for [Self::load], the replacement's source and native modules must be trusted.
    pub unsafe fn reload(
        &mut self,
        spec: PluginSpec,
        native_dir: Option<&Path>,
    ) -> Result<UnloadResult, HostError> {
        let reason = if spec.policy.enabled {
            Retirement::Reload
        } else {
            Retirement::Unload
        };
        let previous = self.stop(&spec.id, Duration::from_secs(1), reason);
        // SAFETY: reload's caller trusts the new plugin generation.
        unsafe { self.load(spec, native_dir)? };
        Ok(previous)
    }

    pub fn plugins(&self) -> &[PluginSpec] {
        &self.plugins
    }
    /// Select an isolated CredMan namespace before loading headless fixtures.
    pub fn with_credential_prefix(mut self, prefix: &str) -> Result<Self, crate::CredentialError> {
        crate::secrets::check_prefix(prefix)?;
        self.credential_prefix = prefix.into();
        Ok(self)
    }
    pub fn diagnostics(&self) -> crate::DiagnosticsSnapshot {
        self.router.diagnostics()
    }

    pub fn router(&self) -> PluginRouter {
        self.router.clone()
    }
    pub fn idle_visible(&self) -> Option<bool> {
        self.idle_visible
    }
    pub fn generation(&self, plugin: &str) -> Option<Arc<GenerationState>> {
        self.running.get(plugin).map(|g| g.state.clone())
    }

    /// Notify a plugin without waiting for its VM. Unload also invalidates its ABI handle
    /// and output, so the coordinator can wait separately using [Self::unload_with_timeout].
    pub fn send(&self, plugin: &str, event: PluginEvent) -> bool {
        self.router.send(plugin, event)
    }

    /// Route core events on the UI thread. Stage separately exposes net Presentation changes.
    pub fn route(&self, event: StageEvent) -> bool {
        self.router.route(event)
    }
}

type DiagnosticHandler = dyn Fn(Arc<str>) + Send + Sync;
type PolicySource = dyn Fn() -> Result<Option<String>, ConfigDiagnostic> + Send + Sync;

/// UI-thread routes. The lifecycle coordinator only holds this lock to replace
/// a sender; file operations, plugin shutdown and Lua run outside it.
#[derive(Clone, Default)]
pub struct PluginRouter {
    routes: Arc<RwLock<HashMap<String, Route>>>,
    pub(crate) diagnostics: Arc<crate::diagnostics::Diagnostics>,
    diagnostic_handler: Arc<OnceLock<Box<DiagnosticHandler>>>,
    config_writer: ConfigWriter,
    pub(crate) policy_source: Option<Arc<PolicySource>>,
    pub(crate) after_scan: Option<Arc<dyn Fn() + Send + Sync>>,
    selection: Selection,
}

#[derive(Default)]
struct Route {
    sender: Option<Sender>,
    visible: HashMap<Arc<str>, Presentation>,
}

impl PluginRouter {
    /// 供所有路由副本共用；回调在 Island UI 线程执行，只能投递打开请求。
    pub fn set_diagnostic_handler(
        &self,
        handler: impl Fn(Arc<str>) + Send + Sync + 'static,
    ) -> bool {
        self.diagnostic_handler.set(Box::new(handler)).is_ok()
    }

    pub(crate) fn presentations(
        &self,
        plugin: &str,
    ) -> (
        Option<Arc<GenerationState>>,
        HashMap<Arc<str>, Presentation>,
    ) {
        self.routes
            .read()
            .expect("plugin routes")
            .get(plugin)
            .map(|r| (r.sender.as_ref().map(Sender::state), r.visible.clone()))
            .unwrap_or_default()
    }
    /// Run the injected schema/writeback operation on the plugin thread. None resets
    /// the override. Return the validated effective value, including on reset.
    pub fn with_config_writer(
        writer: impl Fn(&PluginSpec, &str, Option<toml::Value>) -> Result<toml::Value, String>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        let mut router = Self::default();
        router.set_config_writer(writer);
        router
    }

    /// Install on the router passed to the lifecycle coordinator. Existing Stage-side
    /// clones continue to share routes and the active selection.
    pub fn set_config_writer(
        &mut self,
        writer: impl Fn(&PluginSpec, &str, Option<toml::Value>) -> Result<toml::Value, String>
        + Send
        + Sync
        + 'static,
    ) {
        self.config_writer.edit = Some(Arc::new(writer));
    }

    /// 草稿必须由宿主一次提交，不能降级为多次单键写入。
    pub fn set_draft_writer(
        &mut self,
        writer: impl Fn(crate::PreferenceDraft) -> Result<toml::Table, String> + Send + Sync + 'static,
    ) {
        self.config_writer.commit = Some(Arc::new(writer));
    }

    /// 仅无待应用策略时直接读盘；读取失败保留上次有效配置。成功发布 Header 后再通知写入器重试。
    pub fn set_policy_source(
        &mut self,
        source: impl Fn() -> Result<Option<String>, ConfigDiagnostic> + Send + Sync + 'static,
        after_scan: impl Fn() + Send + Sync + 'static,
    ) {
        self.policy_source = Some(Arc::new(source));
        self.after_scan = Some(Arc::new(after_scan));
    }

    pub fn prefs_capabilities(&self, plugin: &str) -> Option<PrefsCapabilities> {
        self.generation(plugin)
            .filter(|g| g.is_active())
            .map(|g| g.inbox.capabilities())
    }

    /// Switch the preference window to this plugin. None means the plugin is not running.
    pub fn open_preferences(&self, plugin: &str) -> Result<Option<PrefsSession>, HostError> {
        self.selection.open(self.generation(plugin))
    }

    pub fn request_preview(
        &self,
        plugin: &str,
        request: PreviewRequest,
    ) -> Result<PendingPreview, HostError> {
        PendingPreview::request(self.generation(plugin), request)
    }

    fn attach(&self, plugin: &str, sender: Sender) {
        let mut routes = self.routes.write().expect("plugin routes");
        let route = routes.entry(plugin.to_owned()).or_default();
        // A grace-period Activity can keep its Presentation across a VM replacement.
        // Seed the new inbox before the thread starts and before any later Stage event.
        for (id, p) in &route.visible {
            sender.post(PluginEvent::Presentation(id.clone(), Some(*p)));
        }
        route.sender = Some(sender);
        drop(routes);
        self.notify_diagnostics();
    }

    fn detach(&self, plugin: &str, reason: Retirement) {
        let mut routes = self.routes.write().expect("plugin routes");
        match reason {
            Retirement::Unload => {
                routes.remove(plugin);
            }
            Retirement::Reload => {
                if let Some(route) = routes.get_mut(plugin) {
                    route.sender = None;
                }
            }
        }
        drop(routes);
        self.notify_diagnostics();
    }

    pub fn send(&self, plugin: &str, event: PluginEvent) -> bool {
        if let PluginEvent::Presentation(id, value) = &event {
            let mut routes = self.routes.write().expect("plugin routes");
            let Some(route) = routes.get_mut(plugin) else {
                return false;
            };
            let previous = if let Some(p) = value {
                route.visible.insert(id.clone(), *p)
            } else {
                route.visible.remove(id)
            };
            let changed = previous != *value;
            let sent = route.sender.as_ref().is_some_and(|s| s.post(event));
            drop(routes);
            if changed {
                self.notify_diagnostics();
            }
            return sent;
        }
        let sender = self
            .routes
            .read()
            .expect("plugin routes")
            .get(plugin)
            .and_then(|r| r.sender.clone());
        sender.is_some_and(|s| s.post(event))
    }

    pub fn generation(&self, plugin: &str) -> Option<Arc<GenerationState>> {
        self.routes
            .read()
            .expect("plugin routes")
            .get(plugin)
            .and_then(|r| r.sender.as_ref())
            .map(Sender::state)
    }

    pub fn route(&self, event: StageEvent) -> bool {
        match event {
            // 看门狗的 Alert id 只含代次和序号；按钮 Key 固定指向出错插件，换代后仍可定位。
            StageEvent::Click {
                owner: Owner::Alert(id),
                node: NodeId::Stable(Identity::Key(key)),
                ..
            } if id.plugin.as_ref() == HOST_ALERT_CHANNEL => {
                let Some(open) = self.diagnostic_handler.get() else {
                    return false;
                };
                open(key.0);
                true
            }
            StageEvent::Click { owner, node, path } => {
                let plugin = match &owner {
                    Owner::Activity(id) | Owner::Alert(id) => id.plugin.clone(),
                    Owner::Overflow(_) => return false,
                };
                self.send(&plugin, PluginEvent::Click { owner, node, path })
            }
            StageEvent::AlertEnded(id, revision, reason) => {
                let plugin = id.plugin.clone();
                self.send(&plugin, PluginEvent::AlertEnded(id, revision, reason))
            }
            StageEvent::UndeclaredChannel(id) => {
                tracing::warn!(plugin = %id.plugin, channel = %id.channel, "undeclared Channel");
                false
            }
            StageEvent::Placements(groups) => {
                self.set_placements(&groups);
                true
            }
            StageEvent::Menu(_) => false,
        }
    }
}

impl PluginHost {
    /// Manual-reset event. The UI includes it in its wait set and drains available commands.
    pub fn wake_handle(&self) -> BorrowedHandle<'_> {
        self.out.handle()
    }
    pub fn try_recv(&self) -> Option<HostCommand> {
        self.out.try_recv()
    }
    pub fn recv_timeout(&self, timeout: Duration) -> Option<HostCommand> {
        self.out.recv_timeout(timeout)
    }
    pub fn drain(&self) -> Vec<HostCommand> {
        self.out.drain()
    }

    /// On the lifecycle coordinator thread, allow up to one second for unload and lua_close.
    pub fn unload(&mut self, plugin: &str) -> UnloadResult {
        self.unload_with_timeout(plugin, Duration::from_secs(1))
    }

    pub fn unload_with_timeout(&mut self, plugin: &str, timeout: Duration) -> UnloadResult {
        self.stop(plugin, timeout, Retirement::Unload)
    }

    pub(crate) fn stop(
        &mut self,
        plugin: &str,
        timeout: Duration,
        reason: Retirement,
    ) -> UnloadResult {
        let Some(g) = self.running.remove(plugin) else {
            return UnloadResult::NotLoaded;
        };
        self.router.detach(plugin, reason);
        g.out.retire_as(reason);
        let start = Instant::now();
        loop {
            let left = timeout.saturating_sub(start.elapsed());
            // SAFETY: JoinHandle owns this thread handle until the wait finishes. Waiting
            // neither enters Lua nor terminates the plugin's thread.
            let result =
                unsafe { WaitForSingleObject(HANDLE(g.thread.as_raw_handle()), wait_ms(left)) };
            match result {
                WAIT_OBJECT_0 => {
                    if g.thread.join().is_err() {
                        tracing::error!(%plugin, "plugin thread panicked");
                    }
                    if self.session.is_some() {
                        crate::supervisor::remove_shadow(&g.native_dir);
                    }
                    tracing::debug!(%plugin, handle = g.state.handle, "plugin generation exited");
                    return UnloadResult::Exited;
                }
                WAIT_TIMEOUT if start.elapsed() < timeout => continue,
                _ => {
                    g.out.abandon();
                    tracing::warn!(%plugin, handle = g.state.handle, "abandoned plugin generation");
                    return UnloadResult::Abandoned;
                }
            }
        }
    }
}

impl Drop for PluginHost {
    fn drop(&mut self) {
        // Drop may run on the UI thread. Invalidate all generations and let each OS thread
        // run unload and close its own VM; only the explicit coordinator method waits.
        self.out.close();
        self.watchdog.close();
        for g in self.running.values() {
            g.out.retire();
        }
    }
}
