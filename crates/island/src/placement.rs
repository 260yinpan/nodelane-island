use island_core::activity::{ActivityId, Placement};
use island_core::stage::Input;
use island_win::{Error, InputSender};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
};

type Changes = BTreeMap<ActivityId, Option<Placement>>;
type Positions = BTreeMap<ActivityId, Placement>;

#[derive(Default, Serialize, Deserialize)]
struct FileState {
    #[serde(default)]
    placement: Vec<Entry>,
}
#[derive(Serialize, Deserialize)]
struct Entry {
    plugin: String,
    id: String,
    fx: f32,
    fy: f32,
}

fn load(path: &Path) -> io::Result<Positions> {
    let source = match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Positions::new()),
        result => result?,
    };
    let state: FileState = toml::from_str(&source).map_err(io::Error::other)?;
    state
        .placement
        .into_iter()
        .map(|entry| {
            if !entry.fx.is_finite() || !entry.fy.is_finite() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "nonfinite Placement",
                ));
            }
            Ok((
                ActivityId::new(&entry.plugin, &entry.id),
                Placement::clamped(entry.fx, entry.fy),
            ))
        })
        .collect()
}

fn save(path: &Path, positions: &Positions) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Placement has no directory"))?;
    fs::create_dir_all(parent)?;
    let state = FileState {
        placement: positions
            .iter()
            .map(|(id, p)| Entry {
                plugin: id.plugin.to_string(),
                id: id.id.to_string(),
                fx: p.fx,
                fy: p.fy,
            })
            .collect(),
    };
    let bytes = toml::to_string(&state).map_err(io::Error::other)?;
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = (|| {
        let mut file = File::create(&temporary)?;
        file.write_all(bytes.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

pub struct Store {
    pending: Arc<Mutex<Changes>>,
    wake: Option<SyncSender<()>>,
    worker: Option<JoinHandle<()>>,
}
impl Store {
    pub fn start(out: InputSender) -> io::Result<(Self, Receiver<()>)> {
        let path = PathBuf::from(
            std::env::var_os("LOCALAPPDATA")
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA missing"))?,
        )
        .join("Island/state/placement.toml");
        Self::open(path, move |id, p| out.send(Input::Restore(id, p)))
    }

    fn open(
        path: PathBuf,
        mut restore: impl FnMut(ActivityId, Placement) -> Result<(), Error> + Send + 'static,
    ) -> io::Result<(Self, Receiver<()>)> {
        let (wake, rx) = mpsc::sync_channel(1);
        let (ready, loaded) = mpsc::sync_channel(1);
        let pending = Arc::new(Mutex::new(Changes::new()));
        let shared = pending.clone();
        let worker = thread::Builder::new()
            .name("Island Placement".into())
            .spawn(move || {
                let result = (|| -> Result<(), Error> {
                    let mut positions = load(&path).unwrap_or_else(|error| {
                        tracing::warn!(%error, path = %path.display(), "loading Placement, starting with an empty table");
                        Positions::new()
                    });
                    for (id, &p) in &positions {
                        restore(id.clone(), p)?;
                    }
                    let _ = ready.send(());
                    while rx.recv().is_ok() {
                        // Never hold the UI-facing lock while serializing or touching the disk.
                        let changes = std::mem::take(
                            &mut *shared
                                .lock()
                                .expect("Placement worker owns no panicking lock scope"),
                        );
                        if changes.is_empty() {
                            continue;
                        }
                        for (id, p) in changes {
                            if let Some(p) = p {
                                positions.insert(id, p);
                            } else {
                                positions.remove(&id);
                            }
                        }
                        if let Err(e) = save(&path, &positions) {
                            tracing::error!(%e,"writing Placement");
                        }
                    }
                    Ok(())
                })();
                if let Err(e) = result {
                    tracing::error!(%e,"loading Placement");
                }
            })?;
        Ok((
            Self {
                pending,
                wake: Some(wake),
                worker: Some(worker),
            },
            loaded,
        ))
    }
    pub fn update(&self, id: ActivityId, p: Option<Placement>) {
        self.pending
            .lock()
            .expect("short Placement handoff")
            .insert(id, p);
        if let Some(wake) = &self.wake {
            let _ = wake.try_send(());
        }
    }
}
impl Drop for Store {
    fn drop(&mut self) {
        self.wake.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn corrupt_file_recovers_on_the_next_placement() -> io::Result<()> {
        let dir =
            std::env::temp_dir().join(format!("Island-corrupt-placement-{}", std::process::id()));
        fs::create_dir_all(&dir)?;
        let path = dir.join("placement.toml");
        fs::write(&path, "[[unclosed")?;
        let (store, ready) = Store::open(path.clone(), |_, _| panic!("corrupt state restored"))?;
        ready.recv().map_err(io::Error::other)?;
        let id = ActivityId::new("fixture", "parked");
        let p = Placement::clamped(0.2, 0.8);
        store.update(id.clone(), Some(p));
        drop(store);
        assert_eq!(load(&path)?, Positions::from([(id, p)]));
        assert!(save(&dir, &Positions::new()).is_err());
        assert!(
            !dir.with_extension(format!("{}.tmp", std::process::id()))
                .exists()
        );
        fs::remove_file(path)?;
        fs::remove_dir(dir)
    }
    #[test]
    fn worker_flushes_latest_placement_and_restores_it_after_restart() -> io::Result<()> {
        let dir =
            std::env::temp_dir().join(format!("Island-placement-worker-{}", std::process::id()));
        let path = dir.join("placement.toml");
        let id = ActivityId::new("demo", "parked");
        let other = ActivityId::new("demo", "fused");
        let latest = Placement::clamped(0.73, 0.51);
        let (store, loaded) = Store::open(path.clone(), |_, _| Ok(()))?;
        loaded.recv().map_err(io::Error::other)?;
        store.update(other.clone(), Some(latest));
        for i in 0..100 {
            store.update(id.clone(), Some(Placement::clamped(i as f32 / 100., 0.5)));
        }
        store.update(id.clone(), Some(latest));
        store.update(other, None);
        drop(store);
        let (tx, rx) = mpsc::channel();
        let (store, loaded) = Store::open(path.clone(), move |id, p| {
            tx.send((id, p))
                .map_err(|_| Error::Check("test restore receiver closed"))
        })?;
        loaded.recv().map_err(io::Error::other)?;
        drop(store);
        assert_eq!(rx.into_iter().collect::<Vec<_>>(), vec![(id, latest)]);
        fs::remove_file(path)?;
        fs::remove_dir(dir)
    }

    #[test]
    fn replacement_fusion_and_escaped_identity_round_trip() -> io::Result<()> {
        let dir =
            std::env::temp_dir().join(format!("Island-placement-test-{}", std::process::id()));
        let path = dir.join("placement.toml");
        let id = ActivityId::new("a.b", "quote \" / 中文");
        let mut positions = Positions::from([(id.clone(), Placement::clamped(0.25, 0.75))]);
        save(&path, &positions)?;
        assert_eq!(load(&path)?, positions);
        positions.remove(&id);
        save(&path, &positions)?;
        assert!(load(&path)?.is_empty());
        fs::remove_file(path)?;
        fs::remove_dir(dir)
    }
}
