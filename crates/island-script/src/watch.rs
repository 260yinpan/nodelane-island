//! Each watched directory has one outstanding ReadDirectoryChangesW. Both completion
//! and cancellation wake its worker; the lifecycle thread sleeps until an edit settles.
use crate::mailbox::{event, signal};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::File,
    io,
    os::windows::{
        ffi::OsStringExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    Storage::FileSystem::{
        FILE_ACTION_MODIFIED, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED,
        FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
        FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, ReadDirectoryChangesW,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Threading::{INFINITE, WaitForMultipleObjects},
    },
};

const DEBOUNCE: Duration = Duration::from_millis(150);

#[derive(Default)]
pub(crate) struct Changes {
    pub paths: BTreeSet<PathBuf>,
    pub overflow: bool,
}

impl Changes {
    fn insert(&mut self, path: PathBuf) {
        if self.paths.len() >= 4096 {
            self.overflow = true;
            self.paths.clear();
        } else if !self.overflow {
            self.paths.insert(path);
        }
    }
}

#[derive(Default)]
struct Pending {
    stop: bool,
    changes: Changes,
    first_edit: Option<Instant>,
    due: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct Notifications {
    pending: Mutex<Pending>,
    wake: Condvar,
}

pub(crate) enum Wake {
    Stop,
    Healthy,
    Saved(Changes),
}

impl Notifications {
    pub fn stop(&self) {
        self.pending.lock().expect("file notifications").stop = true;
        self.wake.notify_one();
    }

    pub fn stopped(&self) -> bool {
        self.pending.lock().expect("file notifications").stop
    }

    fn changed(&self, changes: Changes) {
        if changes.paths.is_empty() && !changes.overflow {
            return;
        }
        let mut p = self.pending.lock().expect("file notifications");
        p.changes.overflow |= changes.overflow;
        for path in changes.paths {
            p.changes.insert(path);
        }
        let now = Instant::now();
        let first = *p.first_edit.get_or_insert(now);
        // Use the trailing edge for a normal save; continuous writes in an unrelated
        // directory cannot indefinitely postpone other plugins' completed saves.
        if p.due
            .replace((now + DEBOUNCE).min(first + Duration::from_millis(225)))
            .is_none()
        {
            self.wake.notify_one();
        }
    }

    pub fn changed_path(&self, path: PathBuf) {
        self.changed(Changes {
            paths: BTreeSet::from([path]),
            ..Changes::default()
        });
    }

    pub fn wait(&self, healthy: Option<Instant>) -> Wake {
        let mut p = self.pending.lock().expect("file notifications");
        loop {
            let now = Instant::now();
            if p.stop {
                return Wake::Stop;
            }
            if healthy.is_some_and(|at| at <= now) {
                return Wake::Healthy;
            }
            if p.due.is_some_and(|at| at <= now) {
                p.due = None;
                p.first_edit = None;
                return Wake::Saved(std::mem::take(&mut p.changes));
            }
            p = match [healthy, p.due].into_iter().flatten().min() {
                None => self.wake.wait(p).expect("file notifications"),
                Some(at) => {
                    self.wake
                        .wait_timeout(p, at - now)
                        .expect("file notifications")
                        .0
                }
            };
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Interest {
    subtree: bool,
    entries: BTreeSet<OsString>,
}

impl Interest {
    fn accepts(&self, path: &Path, modified: bool) -> bool {
        if self.subtree {
            path.components()
                .next()
                .is_some_and(|c| !c.as_os_str().as_encoded_bytes().starts_with(b"."))
        } else {
            (!modified || path.as_os_str().eq_ignore_ascii_case("config.toml"))
                && self
                    .entries
                    .iter()
                    .any(|name| path.as_os_str().eq_ignore_ascii_case(name))
        }
    }
}

#[derive(Default)]
pub(crate) struct WatchSet(BTreeMap<PathBuf, Watch>);

impl WatchSet {
    /// A nonrecursive parent watch also observes replacement of the watched directory
    /// itself. For a missing development directory, watch its nearest existing ancestor.
    pub fn update(
        &mut self,
        config: &Path,
        dirs: &[PathBuf],
        edits: &Changes,
        notifications: &Arc<Notifications>,
    ) -> io::Result<()> {
        let mut plan = BTreeMap::<PathBuf, Interest>::new();
        plan.entry(config.to_owned())
            .or_default()
            .entries
            .insert("config.toml".into());
        for dir in dirs {
            if dir.is_dir() {
                plan.entry(dir.clone()).or_default().subtree = true;
            }
            if let Some(parent) = dir.ancestors().skip(1).find(|p| p.is_dir())
                && let Some(first) = dir
                    .strip_prefix(parent)
                    .ok()
                    .and_then(|p| p.components().next())
            {
                plan.entry(parent.into())
                    .or_default()
                    .entries
                    .insert(first.as_os_str().to_owned());
            }
        }
        self.0.retain(|path, watch| {
            watch.worker.as_ref().is_some_and(|w| !w.is_finished())
                && plan.get(path) == Some(&watch.interest)
                && !edits.paths.iter().any(|edit| path.starts_with(edit))
        });
        for (path, interest) in plan {
            if let std::collections::btree_map::Entry::Vacant(entry) = self.0.entry(path.clone()) {
                match Watch::start(&path, interest, notifications.clone()) {
                    Ok(watch) => {
                        entry.insert(watch);
                    }
                    Err(error) if path != config => {
                        tracing::warn!(path = %path.display(), %error, "watching plugin directory")
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(())
    }
}

struct Watch {
    interest: Interest,
    stop: Arc<OwnedHandle>,
    worker: Option<JoinHandle<()>>,
}

impl Watch {
    fn start(
        path: &Path,
        interest: Interest,
        notifications: Arc<Notifications>,
    ) -> io::Result<Self> {
        let dir = File::options()
            .access_mode(FILE_LIST_DIRECTORY.0)
            .custom_flags((FILE_FLAG_OVERLAPPED | FILE_FLAG_BACKUP_SEMANTICS).0)
            .open(path)?;
        let stop = Arc::new(event(true)?);
        let stopped = stop.clone();
        let root = path.to_owned();
        let filter = interest.clone();
        let (armed, ready) = mpsc::sync_channel(1);
        let worker = thread::Builder::new().name("Island directory changes".into()).spawn(move || {
            let mut armed = Some(armed);
            if let Err(error) = listen(dir, &stopped, &root, &filter, &notifications, &mut armed) {
                tracing::warn!(path = %root.display(), %error, "directory notifications stopped");
                if let Some(armed) = armed {
                    let _ = armed.send(Err(error));
                } else {
                    notifications.changed_path(root);
                }
            }
        })?;
        ready.recv().map_err(io::Error::other)??;
        Ok(Self {
            interest,
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        signal(&self.stop);
        // Only the coordinator drops registrations. Release the directory handle
        // before a replacement watch or an orderly shutdown returns.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn listen(
    dir: File,
    stop: &OwnedHandle,
    root: &Path,
    interest: &Interest,
    notifications: &Notifications,
    armed: &mut Option<mpsc::SyncSender<io::Result<()>>>,
) -> io::Result<()> {
    let complete = event(true)?;
    let handle = HANDLE(dir.as_raw_handle());
    let waits = [
        HANDLE(stop.as_raw_handle()),
        HANDLE(complete.as_raw_handle()),
    ];
    let mut buffer = [0u32; 4096];
    loop {
        let mut op = OVERLAPPED {
            hEvent: waits[1],
            ..Default::default()
        };
        // SAFETY: The directory was opened for overlapped I/O. The DWORD-aligned buffer,
        // operation, and both owned events stay in place through GetOverlappedResult.
        unsafe {
            ReadDirectoryChangesW(
                handle,
                buffer.as_mut_ptr().cast(),
                size_of_val(&buffer) as u32,
                interest.subtree,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_SIZE,
                None,
                Some(&raw mut op),
                None,
            )?;
        }
        if let Some(armed) = armed.take() {
            let _ = armed.send(Ok(()));
        }
        // SAFETY: Both events and the outstanding request remain live throughout the wait.
        let wake = unsafe { WaitForMultipleObjects(&waits, false, INFINITE) };
        let mut bytes = 0;
        if wake.0 != WAIT_OBJECT_0.0 + 1 {
            let error = io::Error::last_os_error();
            // SAFETY: Cancel only our request and wait for terminal completion even on a race
            // with a successful read. Neither its buffer nor OVERLAPPED can go out of scope early.
            unsafe {
                let _ = CancelIoEx(handle, Some(&raw const op));
                let _ = GetOverlappedResult(handle, &raw const op, &mut bytes, true);
            }
            return if wake == WAIT_OBJECT_0 {
                Ok(())
            } else {
                Err(error)
            };
        }
        // SAFETY: This request completed and owns its reported prefix of the initialized buffer.
        unsafe { GetOverlappedResult(handle, &raw const op, &mut bytes, true)? };
        // SAFETY: The DWORD buffer is initialized and may be inspected as bytes after completion.
        let data =
            unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), bytes as usize) };
        notifications.changed(parse_changes(root, interest, data));
    }
}

fn parse_changes(root: &Path, interest: &Interest, mut bytes: &[u8]) -> Changes {
    let mut changes = Changes::default();
    // FILE_NOTIFY_INFORMATION's variable-length name begins after three DWORDs.
    while let Some(header) = bytes.get(..12) {
        let word =
            |i| u32::from_le_bytes(header[i..i + 4].try_into().expect("complete DWORD")) as usize;
        let next = word(0);
        let length = word(8);
        let Some(name) = bytes[12..]
            .get(..length)
            .filter(|s| s.len().is_multiple_of(2))
        else {
            break;
        };
        let units: Vec<_> = name
            .chunks_exact(2)
            .map(|u| u16::from_le_bytes([u[0], u[1]]))
            .collect();
        let relative = PathBuf::from(OsString::from_wide(&units));
        if interest.accepts(&relative, word(4) == FILE_ACTION_MODIFIED.0 as usize) {
            changes.insert(root.join(relative));
        }
        if next == 0 {
            return changes;
        }
        let Some(rest) = bytes.get(next..).filter(|_| next >= 12 + length) else {
            break;
        };
        bytes = rest;
    }
    // Zero bytes means the kernel's change buffer overflowed. Rescan every generation.
    changes.overflow = true;
    changes
}
