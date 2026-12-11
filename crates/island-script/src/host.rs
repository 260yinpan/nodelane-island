use crate::{
    DiscoveryError, GenerationState, PluginSpec, discover,
    mailbox::{Outbox, Retirement, Sender, wait_ms},
    pump::Worker,
};
use island_core::{
    activity::{AlertEndReason, AlertId, HostCommand, Presentation},
    arbiter::Owner,
    layout::{NodeId, ViewPath},
    stage::StageEvent,
};
use std::{
    collections::HashMap,
    io,
    os::windows::io::{AsRawHandle, BorrowedHandle},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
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
    AlertEnded(AlertId, AlertEndReason),
    Presentation(Arc<str>, Option<Presentation>),
    /// Complete settings after applying the user's overrides to the Header defaults.
    Settings(toml::Table),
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

pub struct PluginHost {
    lib_dir: PathBuf,
    plugins: Vec<PluginSpec>,
    running: HashMap<String, Generation>,
    out: Arc<Outbox>,
    idle_visible: Option<bool>,
}

impl PluginHost {
    /// An empty host. `lib_dir` contains the shipped Lua C modules under `island/`.
    pub fn new(lib_dir: &Path) -> Result<Self, HostError> {
        Ok(Self {
            lib_dir: std::path::absolute(lib_dir)?,
            plugins: Vec::new(),
            running: HashMap::new(),
            out: Arc::new(Outbox::new()?),
            idle_visible: None,
        })
    }

    /// Initialize LuaLS, discover plugins under `config_dir/plugins` and the configured
    /// additional directories, and asynchronously start each enabled plugin.
    ///
    /// # Safety
    /// All discovered scripts and native modules must be trusted and uphold Rust memory safety.
    pub unsafe fn open(config_dir: &Path, lib_dir: &Path) -> Result<Self, HostError> {
        let discovery = discover(config_dir)?;
        let mut host = Self::new(lib_dir)?;
        host.idle_visible = discovery.idle_visible;
        for spec in discovery.plugins {
            // SAFETY: open's caller trusts every discovered plugin.
            unsafe { host.load(spec, None)? };
        }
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
        if self.running.contains_key(&spec.id) {
            return Err(HostError::AlreadyLoaded(spec.id));
        }
        if spec.policy.enabled {
            let source_dir = spec.source.parent().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "missing plugin directory")
            })?;
            let native_dir = std::path::absolute(native_dir.unwrap_or(source_dir))?;
            let lib_dir = self.lib_dir.clone();
            let state = GenerationState::register(&spec.id)?;
            let out = self.out.sender(state.clone());
            let worker = Worker::new(state.clone(), out.clone());
            let spec = spec.clone();
            let id = spec.id.clone();
            let worker_native_dir = native_dir.clone();
            // The closure owns Worker before spawn. Its Drop unregisters the handle even
            // if thread creation fails or the plugin thread unwinds.
            let thread = thread::Builder::new()
                .name(format!("island-plugin-{id}"))
                .spawn(move || worker.run(&spec, &worker_native_dir, &lib_dir))?;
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
        if let Some(old) = self.plugins.iter_mut().find(|p| p.id == spec.id) {
            *old = spec;
        } else {
            self.plugins.push(spec);
        }
        Ok(())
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
        if spec.settings == settings {
            return Ok(SettingsUpdate::Applied);
        }
        let Some(g) = self.running.get(plugin).filter(|g| g.state.is_active()) else {
            spec.settings = settings;
            return Ok(SettingsUpdate::Applied);
        };
        if g.state.settings_listeners.load(Ordering::Acquire) != 0 {
            g.state.inbox.push(PluginEvent::Settings(settings.clone()));
            spec.settings = settings;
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
    pub fn idle_visible(&self) -> Option<bool> {
        self.idle_visible
    }
    pub fn generation(&self, plugin: &str) -> Option<Arc<GenerationState>> {
        self.running.get(plugin).map(|g| g.state.clone())
    }

    /// Notify a plugin without waiting for its VM. Unload also invalidates its ABI handle
    /// and output, so the coordinator can wait separately using [Self::unload_with_timeout].
    pub fn send(&self, plugin: &str, event: PluginEvent) -> bool {
        let Some(g) = self.running.get(plugin) else {
            return false;
        };
        if matches!(event, PluginEvent::Unload) {
            g.out.retire();
            return true;
        }
        if let PluginEvent::AlertEnded(id, _) = &event {
            self.out.alert_ended(g.state.handle, id);
        }
        g.state.is_active() && g.state.inbox.push(event)
    }

    /// Route core events on the UI thread. Stage separately exposes net Presentation changes.
    pub fn route(&self, event: StageEvent) -> bool {
        match event {
            StageEvent::Click { owner, node, path } => {
                let plugin = match &owner {
                    Owner::Activity(id) | Owner::Alert(id) => id.plugin.clone(),
                    Owner::Overflow(_) => return false,
                };
                self.send(&plugin, PluginEvent::Click { owner, node, path })
            }
            StageEvent::AlertEnded(id, reason) => {
                let plugin = id.plugin.clone();
                self.send(&plugin, PluginEvent::AlertEnded(id, reason))
            }
            StageEvent::UndeclaredChannel(id) => {
                tracing::warn!(plugin = %id.plugin, channel = %id.channel, "undeclared Channel");
                false
            }
            StageEvent::Placements(_) => false,
        }
    }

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

    fn stop(&mut self, plugin: &str, timeout: Duration, reason: Retirement) -> UnloadResult {
        let Some(g) = self.running.remove(plugin) else {
            return UnloadResult::NotLoaded;
        };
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
        for g in self.running.values() {
            g.out.retire();
        }
    }
}
