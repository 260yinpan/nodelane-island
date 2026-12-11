//! Read-only observations. The reader never enters a VM or waits for the lifecycle thread.
use crate::{GenerationState, PluginRouter, PluginSpec, RejectedEntry};
use island_core::{
    activity::{ActivityId, DetachedGroup, HostCommand, Presentation},
    prefs::PluginHealth,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, RwLock, Weak,
        atomic::{AtomicU64, Ordering},
        mpsc::SyncSender,
    },
    time::SystemTime,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Warning,
    Error,
}

#[derive(Clone, Debug)]
pub struct PluginLogEntry {
    pub time: SystemTime,
    pub generation: Option<u64>,
    pub level: LogLevel,
    pub message: Arc<str>,
}

#[derive(Clone, Debug)]
pub struct ActivityStatus {
    pub id: Arc<str>,
    pub channel: Arc<str>,
    pub presentation: Option<Presentation>,
    pub detached: bool,
}

#[derive(Clone, Debug)]
pub struct PluginDiagnostics {
    pub spec: Arc<PluginSpec>,
    pub generation: Option<u64>,
    pub health: PluginHealth,
    pub listens_to_settings: bool,
    pub activities: Vec<ActivityStatus>,
    pub recent_log: Vec<PluginLogEntry>,
    /// Last observed default, including the previous session. None means not yet observed.
    pub reported_priority: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigDiagnostic {
    pub path: PathBuf,
    pub line: Option<usize>,
    pub reason: String,
}

#[derive(Clone, Debug, Default)]
pub struct DiagnosticsSnapshot {
    pub plugins: Vec<PluginDiagnostics>,
    pub rejected: Vec<RejectedEntry>,
    /// The watcher retains the last valid configuration while this is present.
    pub config_error: Option<ConfigDiagnostic>,
}

impl RejectedEntry {
    pub fn health(&self) -> PluginHealth {
        PluginHealth::Unloaded {
            path: self.path.clone(),
            reason: self.reason.as_str().into(),
        }
    }
}

#[derive(Default)]
pub(crate) struct History {
    log: Mutex<VecDeque<PluginLogEntry>>,
    pub abandoned: AtomicU64,
}

impl History {
    pub fn record(&self, generation: Option<u64>, level: LogLevel, message: &str) {
        const CAPACITY: usize = 32;
        let mut log = self.log.lock().expect("plugin log");
        if log.len() == CAPACITY {
            log.pop_front();
        }
        log.push_back(PluginLogEntry {
            time: SystemTime::now(),
            generation,
            level,
            message: (&message[..message.floor_char_boundary(4096)]).into(),
        });
    }
}

#[derive(Default)]
pub(crate) struct Observations {
    pub watchdog_hits: AtomicU64,
    pub fatal: OnceLock<Arc<str>>,
    activities: Mutex<BTreeMap<Arc<str>, Arc<str>>>,
}

impl Observations {
    pub fn published(&self, command: &HostCommand) {
        match command {
            HostCommand::Upsert(a) => {
                self.activities
                    .lock()
                    .expect("published Activities")
                    .insert(a.id.id.clone(), a.channel.clone());
            }
            HostCommand::End(id) => {
                self.activities
                    .lock()
                    .expect("published Activities")
                    .remove(&id.id);
            }
            _ => {}
        }
    }
}

#[derive(Clone)]
struct Entry {
    spec: Arc<PluginSpec>,
    history: Arc<History>,
    launch_error: Option<Arc<str>>,
}

#[derive(Default)]
struct Catalog {
    entries: BTreeMap<String, Entry>,
    rejected: Vec<RejectedEntry>,
    config_error: Option<ConfigDiagnostic>,
    quarantine: Option<(String, PluginHealth)>,
}

#[derive(Default)]
pub(crate) struct Diagnostics {
    catalog: RwLock<Catalog>,
    priorities: RwLock<BTreeMap<String, u8>>,
    detached: RwLock<BTreeSet<ActivityId>>,
    priority_wake: OnceLock<Weak<SyncSender<()>>>,
}

impl Diagnostics {
    pub fn remember(&self, spec: &PluginSpec) -> Arc<History> {
        let mut catalog = self.catalog.write().expect("plugin catalog");
        let entry = catalog
            .entries
            .entry(spec.id.clone())
            .and_modify(|entry| entry.spec = Arc::new(spec.clone()))
            .or_insert_with(|| Entry {
                spec: Arc::new(spec.clone()),
                history: Arc::default(),
                launch_error: None,
            });
        entry.history.clone()
    }

    pub fn forget(&self, plugin: &str) {
        self.catalog
            .write()
            .expect("plugin catalog")
            .entries
            .remove(plugin);
    }

    pub fn launch_error(&self, plugin: &str, error: Option<Arc<str>>) {
        if let Some(entry) = self
            .catalog
            .write()
            .expect("plugin catalog")
            .entries
            .get_mut(plugin)
        {
            if let Some(e) = &error {
                entry.history.record(None, LogLevel::Error, e);
            }
            entry.launch_error = error;
        }
    }

    pub fn scanned(&self, entries: Vec<RejectedEntry>) {
        let mut catalog = self.catalog.write().expect("plugin catalog");
        catalog.rejected = entries;
        catalog.config_error = None;
    }

    pub fn config_error(&self, error: ConfigDiagnostic) {
        self.catalog.write().expect("plugin catalog").config_error = Some(error);
    }

    pub fn quarantine(&self, suspect: Option<(String, PluginHealth)>) {
        self.catalog.write().expect("plugin catalog").quarantine = suspect;
    }
    pub fn is_quarantined(&self, id: &str) -> bool {
        let catalog = self.catalog.read().expect("plugin catalog");
        catalog
            .quarantine
            .as_ref()
            .is_some_and(|(plugin, _)| plugin == id)
            && catalog
                .entries
                .get(id)
                .is_some_and(|e| e.spec.policy.enabled)
    }
    pub fn reported(&self, state: &GenerationState, priority: u8) {
        let wake = self.priority_wake.get().and_then(Weak::upgrade);
        let mut priorities = self.priorities.write().expect("reported Priorities");
        if !state.is_active() || priorities.get(&state.plugin) == Some(&priority) {
            return;
        }
        priorities.insert(state.plugin.clone(), priority);
        drop(priorities);
        if let Some(wake) = wake {
            let _ = wake.try_send(());
        }
    }
}

impl PluginRouter {
    pub fn plugin_spec(&self, id: &str) -> Option<Arc<PluginSpec>> {
        self.diagnostics
            .catalog
            .read()
            .expect("plugin catalog")
            .entries
            .get(id)
            .map(|e| e.spec.clone())
    }

    pub fn report_config_error(&self, error: ConfigDiagnostic) {
        self.diagnostics.config_error(error);
    }

    /// Revalidate a delayed write against the listening generation's own Header. A reload
    /// during validation can retire this inbox, but cannot redirect this event to its successor.
    pub fn update_live_settings(
        &self,
        plugin: &str,
        overrides: &toml::Table,
        touched: &[String],
    ) -> Result<(), island_core::prefs::ValidationError> {
        if let Some(g) = self.generation(plugin)
            && g.is_active()
            && g.settings_listeners.load(Ordering::Acquire) != 0
        {
            let values = crate::discovery::validate_edits(
                &g.schema,
                overrides,
                touched.iter().map(String::as_str),
            )?;
            g.deliver_settings(&values);
        }
        Ok(())
    }
    pub fn diagnostics(&self) -> DiagnosticsSnapshot {
        let (entries, quarantine, rejected, config_error) = {
            let c = self.diagnostics.catalog.read().expect("plugin catalog");
            (
                c.entries.values().cloned().collect::<Vec<_>>(),
                c.quarantine.clone(),
                c.rejected.clone(),
                c.config_error.clone(),
            )
        };
        let plugins = entries
            .into_iter()
            .map(|entry| {
                let id = &entry.spec.id;
                let (generation, visible) = self.presentations(id);
                let log: Vec<_> = entry
                    .history
                    .log
                    .lock()
                    .expect("plugin log")
                    .iter()
                    .cloned()
                    .collect();
                let current = generation.as_deref();
                let active = current.filter(|g| g.is_active());
                let activities = active
                    .map(|g| {
                        let detached = self
                            .diagnostics
                            .detached
                            .read()
                            .expect("Detached Blob members");
                        g.observations
                            .activities
                            .lock()
                            .expect("published Activities")
                            .iter()
                            .map(|(local, channel)| ActivityStatus {
                                id: local.clone(),
                                channel: channel.clone(),
                                detached: detached.contains(&ActivityId::new(id, local)),
                                presentation: visible.get(local).copied(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let health = if !entry.spec.policy.enabled {
                    PluginHealth::Disabled
                } else if let Some((_, health)) =
                    quarantine.as_ref().filter(|(plugin, _)| plugin == id)
                {
                    health.clone()
                } else {
                    health(current, &entry, &log)
                };
                let reported_priority = self
                    .diagnostics
                    .priorities
                    .read()
                    .expect("reported Priorities")
                    .get(id)
                    .copied();
                PluginDiagnostics {
                    spec: entry.spec,
                    health,
                    activities,
                    reported_priority,
                    recent_log: log,
                    generation: current.map(|g| g.handle),
                    listens_to_settings: active
                        .is_some_and(|g| g.settings_listeners.load(Ordering::Acquire) > 0),
                }
            })
            .collect();
        DiagnosticsSnapshot {
            plugins,
            rejected,
            config_error,
        }
    }

    /// Supply the remembered defaults before starting the installed plugins.
    pub fn restore_priorities(&self, priorities: BTreeMap<String, u8>) {
        *self
            .diagnostics
            .priorities
            .write()
            .expect("reported Priorities") = priorities;
    }

    /// Wake a background reader on change. The publisher never waits for the reader.
    pub fn on_reported_priority(&self, wake: &Arc<SyncSender<()>>) -> bool {
        self.diagnostics
            .priority_wake
            .set(Arc::downgrade(wake))
            .is_ok()
    }

    /// Take the latest complete observation, even when the wake came from a retired generation.
    pub fn reported_priorities(&self) -> BTreeMap<String, u8> {
        self.diagnostics
            .priorities
            .read()
            .expect("reported Priorities")
            .clone()
    }

    pub fn set_placements(&self, groups: &[DetachedGroup]) {
        let members = groups
            .iter()
            .flat_map(|g| g.members.iter().cloned())
            .collect();
        *self
            .diagnostics
            .detached
            .write()
            .expect("Detached Blob members") = members;
    }
}

fn health(
    generation: Option<&GenerationState>,
    entry: &Entry,
    log: &[PluginLogEntry],
) -> PluginHealth {
    let fatal = generation
        .and_then(|g| g.observations.fatal.get())
        .or_else(|| {
            entry
                .launch_error
                .as_ref()
                .filter(|_| generation.is_none_or(|g| !g.is_active()))
        });
    if let Some(error) = fatal {
        return PluginHealth::Fatal {
            error: error.clone(),
        };
    }
    let Some(g) = generation else {
        return PluginHealth::Disabled;
    };
    if !g.is_active() {
        return PluginHealth::Fatal {
            error: "插件线程已退出".into(),
        };
    }
    let recent_errors = log
        .iter()
        .filter(|l| {
            l.level == LogLevel::Error
                && (l.generation == Some(g.handle)
                    || l.generation.is_none() && entry.launch_error.is_some())
        })
        .count();
    let watchdog_hits = g.observations.watchdog_hits.load(Ordering::Acquire);
    let abandoned_generations = entry.history.abandoned.load(Ordering::Acquire);
    if (recent_errors, watchdog_hits, abandoned_generations) == (0, 0, 0) {
        PluginHealth::Running
    } else {
        PluginHealth::Warning {
            recent_errors,
            watchdog_hits,
            abandoned_generations,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watchdog::Watchdog;
    use std::sync::mpsc;

    #[test]
    fn a_delayed_priority_notification_reads_the_successor_and_ignores_a_retired_report() {
        let router = PluginRouter::default();
        let watchdog = Watchdog::start().unwrap();
        let start = || {
            GenerationState::register(
                "clock",
                Default::default(),
                &watchdog,
                Arc::default(),
                router.diagnostics.clone(),
            )
            .unwrap()
        };
        let (wake, changes) = mpsc::sync_channel(1);
        let wake = Arc::new(wake);
        assert!(router.on_reported_priority(&wake));
        let old = start();
        router.diagnostics.reported(&old, 10);
        old.stop();
        let new = start();
        router.diagnostics.reported(&new, 80);
        changes.try_recv().unwrap();
        router.diagnostics.reported(&old, 5);
        assert!(matches!(changes.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert_eq!(
            router.reported_priorities(),
            BTreeMap::from([("clock".into(), 80)])
        );
        new.stop();
    }
}
