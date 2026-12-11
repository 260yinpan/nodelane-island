//! Safe Mode persistence and thread registration for the single-instance host.
mod filter;
mod image;
#[cfg(test)]
mod tests;

use island_core::activity::HOST_ALERT_CHANNEL;
use std::{
    cell::Cell,
    fs::{self, File},
    io::{self, Read, Seek, Write},
    marker::PhantomData,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicPtr, Ordering},
    },
};
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{FILE_FLAG_WRITE_THROUGH, FILE_SHARE_READ, FlushFileBuffers, WriteFile},
    System::{
        Diagnostics::Debug::LPTOP_LEVEL_EXCEPTION_FILTER,
        Threading::{CreateEventW, GetCurrentThreadId},
    },
};

const MAX_THREADS: usize = 256;
const CRASHED: &str = "crashed.plugin";
const INITIALIZING: &str = "initializing.plugin";

// Native const TLS on Windows x64. A new OS thread cannot inherit the old
// thread's table index even if Windows gives it the same thread ID.
thread_local! { static THREAD_SLOT: Cell<Option<usize>> = const { Cell::new(None) }; }

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id != HOST_ALERT_CHANNEL
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn line(id: &str) -> io::Result<String> {
    if !valid_id(id) || id.len() >= u32::MAX as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid plugin ID for Safe Mode",
        ));
    }
    let mut line = id.to_owned();
    line.push('\n');
    Ok(line)
}

fn record_file(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_WRITE_THROUGH.0)
        .open(path)
}

fn read_record(mut file: &File) -> io::Result<Option<String>> {
    file.rewind()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes
        .strip_suffix(b"\n")
        .and_then(|s| str::from_utf8(s).ok())
        .filter(|id| valid_id(id))
        .map(str::to_owned))
}

struct Binding {
    tid: u32,
    line: String,
}

struct Target {
    state_dir: PathBuf,
    shadow: image::ShadowRoot,
    crash: File,
    initializing: Mutex<File>,
    recorded: AtomicBool,
    threads: [AtomicPtr<Binding>; MAX_THREADS],
    released: OwnedHandle,
}

impl Target {
    fn new(state_dir: PathBuf, shadow: image::ShadowRoot) -> io::Result<Self> {
        // SAFETY: The unnamed auto-reset event is owned and closed exactly once.
        let released =
            unsafe { OwnedHandle::from_raw_handle(CreateEventW(None, false, false, None)?.0) };
        Ok(Self {
            crash: record_file(&state_dir.join(CRASHED))?,
            initializing: Mutex::new(record_file(&state_dir.join(INITIALIZING))?),
            state_dir,
            shadow,
            released,
            recorded: AtomicBool::new(false),
            threads: [const { AtomicPtr::new(ptr::null_mut()) }; MAX_THREADS],
        })
    }

    // An abandoned thread can still fault during a same-process restart. An
    // unpublished write stays in the file for the next session to consume.
    fn consume(&self, fresh: bool) -> io::Result<Option<String>> {
        let init = self
            .initializing
            .lock()
            .expect("initialization record lock");
        let pending = read_record(&init)?;
        let completed = fresh || self.recorded.load(Ordering::Acquire);
        let crash = if completed {
            read_record(&self.crash)?
        } else {
            None
        };
        // Clear weaker evidence first. An interrupted open cannot replace a
        // known crash with the ID of an unrelated plugin that was starting.
        init.set_len(0)?;
        if completed {
            (&self.crash).rewind()?;
            self.crash.set_len(0)?;
            self.recorded.store(false, Ordering::Release);
        }
        Ok(crash.or(pending))
    }

    fn record_thread(&self) {
        let Some(index) = THREAD_SLOT.try_with(Cell::get).ok().flatten() else {
            return;
        };
        let Some(slot) = self.threads.get(index) else {
            return;
        };
        // SAFETY: Only the registering thread obtains this TLS index, clears the
        // slot, and drops its Binding. It cannot do so during its own filter.
        let Some(binding) = (unsafe { slot.load(Ordering::Acquire).as_ref() }) else {
            return;
        };
        // SAFETY: Reads the calling OS thread's ID without acquiring a handle.
        if binding.tid == unsafe { GetCurrentThreadId() } {
            self.write_crash(binding.line.as_bytes());
        }
    }

    fn write_crash(&self, line: &[u8]) {
        if self.recorded.load(Ordering::Acquire) {
            return;
        }
        let handle = HANDLE(self.crash.as_raw_handle());
        let mut written = 0;
        // SAFETY: The filter pins this synchronous handle and is the only crash
        // writer. Both forms of line fit a DWORD and have a final LF, so partial
        // writes cannot be read as another plugin. Both buffers outlive the call.
        unsafe {
            let _ = WriteFile(handle, Some(line), Some(&mut written), None);
            let _ = FlushFileBuffers(handle);
        }
        self.recorded.store(true, Ordering::Release);
    }
}

struct Installed {
    target: Arc<Target>,
    supervised: bool,
    previous: LPTOP_LEVEL_EXCEPTION_FILTER,
}
static PROCESS: Mutex<Option<Installed>> = Mutex::new(None);

fn retire(process: &mut Option<Installed>) {
    if let Some(host) = process
        && !host.supervised
        && host
            .target
            .threads
            .iter()
            .all(|s| s.load(Ordering::Acquire).is_null())
    {
        filter::uninstall(&host.target, host.previous);
        *process = None;
    }
}

/// The process permits one supervisor. An abandoned generation keeps its own
/// state and shadow roots registered until it exits or the process terminates.
pub struct CrashState {
    target: Arc<Target>,
    suspect: Option<String>,
}

impl CrashState {
    /// Consume both records once. A second live supervisor, or a different root
    /// while an abandoned generation is still registered, gets `AlreadyExists`.
    pub fn open(state_dir: &Path, shadow_root: &Path) -> io::Result<Self> {
        let busy = || {
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Safe Mode filter already in use",
            )
        };
        let mut process = PROCESS.lock().expect("Safe Mode installation lock");
        if let Some(host) = process.as_mut() {
            if host.supervised
                || !fs::canonicalize(state_dir).is_ok_and(|p| p == host.target.state_dir)
                || !host.target.shadow.matches_directory(shadow_root)
            {
                return Err(busy());
            }
            let suspect = host.target.consume(false)?;
            host.supervised = true;
            return Ok(Self {
                target: host.target.clone(),
                suspect,
            });
        }
        fs::create_dir_all(state_dir)?;
        let state_dir = fs::canonicalize(state_dir)?;
        let shadow = image::ShadowRoot::new(shadow_root)?;
        let target = Arc::new(Target::new(state_dir, shadow)?);
        let suspect = target.consume(true)?;
        let previous = filter::install(&target);
        *process = Some(Installed {
            target: target.clone(),
            supervised: true,
            previous,
        });
        Ok(Self { target, suspect })
    }

    pub fn suspect(&self) -> Option<&str> {
        self.suspect.as_deref()
    }

    pub fn mark_initializing(&self, id: &str) -> io::Result<()> {
        self.write_initializing(line(id)?.as_bytes())
    }

    /// All entry points returned. Keep the health-window marker until five
    /// seconds have elapsed, without naming an already initialized sibling.
    pub fn awaiting_health(&self) -> io::Result<()> {
        self.write_initializing(b"\n")
    }

    fn write_initializing(&self, record: &[u8]) -> io::Result<()> {
        let mut file = self
            .target
            .initializing
            .lock()
            .expect("initialization record lock");
        file.set_len(0)?;
        file.rewind()?;
        file.write_all(record)?;
        file.sync_data()
    }

    pub fn clear_initializing(&self) -> io::Result<()> {
        self.target
            .initializing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_len(0)
    }

    /// Call on the plugin thread before entering Lua. The guard owns its data
    /// independently of the supervisor and remains valid through unload and lua_close.
    pub fn enter(&self, id: &str) -> io::Result<ThreadRegistration> {
        if THREAD_SLOT.get().is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "plugin thread already registered",
            ));
        }
        // SAFETY: Queries the calling OS thread only.
        let tid = unsafe { GetCurrentThreadId() };
        let binding = Arc::new(Binding {
            tid,
            line: line(id)?,
        });
        let pointer = Arc::as_ptr(&binding).cast_mut();
        let index = self
            .target
            .threads
            .iter()
            .position(|slot| {
                slot.compare_exchange(
                    ptr::null_mut(),
                    pointer,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                )
                .is_ok()
            })
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::StorageFull, "Safe Mode thread table full")
            })?;
        THREAD_SLOT.set(Some(index));
        Ok(ThreadRegistration {
            target: self.target.clone(),
            index,
            _binding: binding,
            owner_thread: PhantomData,
        })
    }
}

impl Drop for CrashState {
    fn drop(&mut self) {
        let mut process = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(error) = self.clear_initializing() {
            tracing::error!(%error, "clearing the Safe Mode initialization record on shutdown");
        }
        if let Some(host) = process.as_mut() {
            host.supervised = false;
        }
        retire(&mut process);
    }
}

#[must_use = "keep the registration alive until the plugin thread has closed its VM"]
pub struct ThreadRegistration {
    target: Arc<Target>,
    index: usize,
    _binding: Arc<Binding>,
    owner_thread: PhantomData<Rc<()>>,
}

impl Drop for ThreadRegistration {
    fn drop(&mut self) {
        // Withdraw the pointer while its Binding is still live, even during unwinding.
        THREAD_SLOT.set(None);
        self.target.threads[self.index].store(ptr::null_mut(), Ordering::Release);
        let mut process = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
        retire(&mut process);
    }
}
