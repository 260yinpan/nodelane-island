use island_core::activity::{ActivityId, DetachedGroup, Placement};
use island_core::stage::Input;
use island_win::{Error, InputSender};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
};

#[derive(Serialize, Deserialize)]
struct FileState {
    placement: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Entry {
    Group {
        members: Vec<Member>,
        fx: f32,
        fy: f32,
    },
    Single {
        plugin: String,
        id: String,
        fx: f32,
        fy: f32,
    },
}

#[derive(Serialize, Deserialize)]
struct Member {
    plugin: String,
    id: String,
}

fn load(path: &Path) -> io::Result<Vec<DetachedGroup>> {
    let source = match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result?,
    };
    let state: FileState =
        toml::from_str(&source).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut seen = HashSet::new();
    state
        .placement
        .into_iter()
        .map(|entry| {
            let (members, fx, fy) = match entry {
                Entry::Group { members, fx, fy } => (members, fx, fy),
                Entry::Single { plugin, id, fx, fy } => (vec![Member { plugin, id }], fx, fy),
            };
            let members: Vec<_> = members
                .into_iter()
                .map(|m| ActivityId::new(&m.plugin, &m.id))
                .collect();
            if !fx.is_finite()
                || !fy.is_finite()
                || members.is_empty()
                || members.iter().any(|id| !seen.insert(id.clone()))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid or duplicate Placement",
                ));
            }
            Ok(DetachedGroup {
                members,
                placement: Placement::clamped(fx, fy),
            })
        })
        .collect()
}

fn save(path: &Path, groups: &[DetachedGroup]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Placement has no directory"))?;
    fs::create_dir_all(parent)?;
    let state = FileState {
        placement: groups
            .iter()
            .map(|g| Entry::Group {
                members: g
                    .members
                    .iter()
                    .map(|id| Member {
                        plugin: id.plugin.to_string(),
                        id: id.id.to_string(),
                    })
                    .collect(),
                fx: g.placement.fx,
                fy: g.placement.fy,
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
    pending: Arc<Mutex<Option<Vec<DetachedGroup>>>>,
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
        Self::open(path, move |group| out.send(Input::Restore(group)))
    }

    fn open(
        path: PathBuf,
        mut restore: impl FnMut(DetachedGroup) -> Result<(), Error> + Send + 'static,
    ) -> io::Result<(Self, Receiver<()>)> {
        let (wake, rx) = mpsc::sync_channel(1);
        let (ready, loaded) = mpsc::sync_channel(1);
        let pending = Arc::new(Mutex::new(None::<Vec<DetachedGroup>>));
        let shared = pending.clone();
        let worker = thread::Builder::new()
            .name("Island Placement".into())
            .spawn(move || {
                let result = (|| -> Result<(), Error> {
                    let positions = load(&path).unwrap_or_else(|error| {
                        tracing::warn!(%error, path = %path.display(), "loading Placement, starting with an empty table");
                        Vec::new()
                    });
                    for group in positions {
                        restore(group)?;
                    }
                    let _ = ready.send(());
                    while rx.recv().is_ok() {
                        // Never hold the UI-facing lock while serializing or touching the disk.
                        let Some(positions) = shared.lock().expect("short Placement handoff").take() else {
                            continue;
                        };
                        if let Err(e) = save(&path, &positions) {
                            tracing::error!(%e, "writing Placement");
                        }
                    }
                    Ok(())
                })();
                if let Err(e) = result {
                    tracing::error!(%e, "loading Placement");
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
    pub fn update(&self, groups: Vec<DetachedGroup>) {
        *self.pending.lock().expect("short Placement handoff") = Some(groups);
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
    fn grouped_placement_survives_restart_and_replaces_a_corrupt_file() -> io::Result<()> {
        let dir =
            std::env::temp_dir().join(format!("Island-group-placement-{}", std::process::id()));
        fs::create_dir_all(&dir)?;
        let path = dir.join("placement.toml");
        fs::write(&path, "[[unclosed")?;
        let (store, ready) = Store::open(path.clone(), |_| panic!("corrupt state restored"))?;
        ready.recv().map_err(io::Error::other)?;
        let group = DetachedGroup {
            members: vec![
                ActivityId::new("a.b", "引号 \""),
                ActivityId::new("another", "one"),
            ],
            placement: Placement::clamped(0.73, 0.51),
        };
        store.update(vec![]);
        store.update(vec![group.clone()]);
        drop(store);
        let (tx, rx) = mpsc::channel();
        let (store, ready) = Store::open(path.clone(), move |g| {
            tx.send(g)
                .map_err(|_| Error::Check("restore receiver closed"))
        })?;
        ready.recv().map_err(io::Error::other)?;
        assert_eq!(rx.try_recv().unwrap(), group);
        store.update(vec![]);
        drop(store);
        assert!(load(&path)?.is_empty());
        assert!(save(&dir, &[]).is_err());
        assert!(
            !dir.with_extension(format!("{}.tmp", std::process::id()))
                .exists()
        );
        fs::remove_file(path)?;
        fs::remove_dir(dir)
    }

    #[test]
    fn legacy_single_entry_upgrades_and_duplicate_members_are_invalid() -> io::Result<()> {
        let path = std::env::temp_dir().join(format!(
            "Island-legacy-placement-{}.toml",
            std::process::id()
        ));
        fs::write(
            &path,
            "[[placement]]\nplugin='demo'\nid='old'\nfx=0.25\nfy=0.75\n",
        )?;
        let groups = load(&path)?;
        assert_eq!(
            groups,
            vec![DetachedGroup {
                members: vec![ActivityId::new("demo", "old")],
                placement: Placement::clamped(0.25, 0.75)
            }]
        );
        save(&path, &groups)?;
        assert!(fs::read_to_string(&path)?.contains("members"));
        assert_eq!(load(&path)?, groups);
        save(&path, &[groups[0].clone(), groups[0].clone()])?;
        assert_eq!(load(&path).unwrap_err().kind(), io::ErrorKind::InvalidData);
        fs::remove_file(path)
    }
}
