//! Process-lifetime ABI from sdk/include/island.h. The table contains no pointers into a VM.
use crate::{
    PluginEvent,
    mailbox::Inbox,
    shadow::dll_paths,
    watchdog::{self, Watchdog},
};
use mlua::{ExternalResult, Function, LightUserData, Lua, MultiValue, Table, Value};
use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::{CStr, CString, OsStr, OsString, c_char, c_int},
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, LazyLock, RwLock, Weak,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HMODULE},
        System::{
            ApplicationInstallationAndServicing::{
                ACTCTXW, ActivateActCtx, CreateActCtxW, DeactivateActCtx, ReleaseActCtx,
            },
            LibraryLoader::{GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW},
            Threading::GetCurrentThreadId,
        },
    },
    core::{HSTRING, Owned, PCSTR, PCWSTR},
};

static NEXT: AtomicU64 = AtomicU64::new(1);
static ACTIVE: LazyLock<RwLock<HashMap<u64, Arc<GenerationState>>>> =
    LazyLock::new(RwLock::default);
static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

fn execution_time() -> (Instant, u64) {
    let epoch = *EPOCH;
    let now = Instant::now();
    // Reserve zero for a VM that is waiting in its pump or in an official library.
    (now, 1 + (now - epoch).as_millis() as u64)
}

/// Shared observation point for the supervisor. All Lua objects stay on the plugin thread.
pub struct GenerationState {
    pub handle: u64,
    pub thread_id: AtomicU32,
    pub lua_busy_since_ms: AtomicU64,
    pub busy_depth: AtomicU32,
    pub abandoned: AtomicBool,
    pub(crate) settings_listeners: AtomicUsize,
    pub(crate) inbox: Inbox,
    pub(crate) plugin: String,
    active: AtomicBool,
    watchdog: Weak<Watchdog>,
    // Only the owning plugin thread enters dispatch scopes.
    in_dispatch: AtomicBool,
}

impl GenerationState {
    pub(crate) fn register(
        plugin: &str,
        watchdog: &Arc<Watchdog>,
    ) -> Result<Arc<Self>, crate::HostError> {
        let inbox = Inbox::new()?;
        let handle = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < 1 << 53).then_some(n + 1)
            })
            .map_err(|_| crate::HostError::HandlesExhausted)?;
        let state = Arc::new(Self {
            handle,
            plugin: plugin.to_owned(),
            thread_id: 0.into(),
            lua_busy_since_ms: 0.into(),
            busy_depth: 0.into(),
            abandoned: false.into(),
            settings_listeners: 0.into(),
            active: true.into(),
            watchdog: Arc::downgrade(watchdog),
            in_dispatch: false.into(),
            inbox,
        });
        ACTIVE
            .write()
            .expect("generation registry lock")
            .insert(handle, state.clone());
        Ok(state)
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Time spent in this dispatch since its start or the end of its last exempt wait.
    pub fn busy_for(&self) -> Option<Duration> {
        let since = self.lua_busy_since_ms.load(Ordering::Acquire);
        (since != 0).then(|| {
            let (_, now_ms) = execution_time();
            Duration::from_millis(now_ms.saturating_sub(since))
        })
    }

    fn resume_clock(&self) {
        let (start, since) = execution_time();
        self.lua_busy_since_ms.store(since, Ordering::Release);
        if let Some(watchdog) = self.watchdog.upgrade() {
            watchdog.update(self.handle, Some(start + watchdog::LIMIT));
        }
    }

    fn pause_clock(&self) -> bool {
        let running = self.lua_busy_since_ms.swap(0, Ordering::AcqRel) != 0;
        if running && let Some(watchdog) = self.watchdog.upgrade() {
            watchdog.update(self.handle, None);
        }
        running
    }

    pub(crate) fn waiting_for_space<R>(&self, wait: impl FnOnce() -> R) -> R {
        // This wait is host backpressure, not CPU time spent inside Lua. A native
        // busy_begin that already suspended the clock keeps ownership of the pause.
        let running = self.pause_clock();
        let result = wait();
        if running {
            self.resume_clock();
        }
        result
    }

    pub(crate) fn stop(&self) {
        if self.active.swap(false, Ordering::AcqRel) {
            if let Some(watchdog) = self.watchdog.upgrade() {
                watchdog.remove(self.handle);
            }
            self.inbox.unload();
            ACTIVE
                .write()
                .expect("generation registry lock")
                .remove(&self.handle);
        }
    }

    /// Nested callbacks share the timer for one dispatch batch. Returning to the Win32
    /// wait (or leaving top-level code) removes the deadline even on early return.
    pub(crate) fn enter_dispatch(&self) -> impl Drop + '_ {
        struct Dispatch<'a>(Option<&'a GenerationState>);
        impl Drop for Dispatch<'_> {
            fn drop(&mut self) {
                if let Some(state) = self.0 {
                    state.in_dispatch.store(false, Ordering::Relaxed);
                    state.pause_clock();
                    // A Lua error can skip busy_end. Exemptions belong to this batch.
                    state.busy_depth.store(0, Ordering::Release);
                }
            }
        }
        let outermost = !self.in_dispatch.load(Ordering::Relaxed);
        if outermost {
            self.in_dispatch.store(true, Ordering::Relaxed);
            self.resume_clock();
        }
        Dispatch(outermost.then_some(self))
    }

    /// Includes top-level code, callbacks entered by Peek/DispatchMessage, and lua_close.
    pub(crate) fn executing<R>(&self, f: impl FnOnce() -> R) -> R {
        let _dispatch = self.enter_dispatch();
        f()
    }
}

fn lookup(handle: u64) -> Option<Arc<GenerationState>> {
    ACTIVE
        .read()
        .expect("generation registry lock")
        .get(&handle)
        .filter(|g| g.is_active())
        .cloned()
}

#[repr(C)]
pub struct IslandApi {
    pub abi_version: u32,
    pub size: u32,
    pub post: unsafe extern "C" fn(u64, *const c_char, *const c_char, usize) -> c_int,
    pub log: unsafe extern "C" fn(u64, c_int, *const c_char),
    pub busy_begin: extern "C" fn(u64),
    pub busy_end: extern "C" fn(u64),
}

pub static ISLAND_API: IslandApi = IslandApi {
    abi_version: 2,
    size: size_of::<IslandApi>() as u32,
    post,
    log,
    busy_begin,
    busy_end,
};

unsafe extern "C" fn post(
    handle: u64,
    event: *const c_char,
    payload: *const c_char,
    len: usize,
) -> c_int {
    let Some(g) = lookup(handle) else { return -1 };
    if event.is_null() || (payload.is_null() && len != 0) || len > isize::MAX as usize {
        return -1;
    }
    // SAFETY: island.h supplies a terminated event name that stays valid until post returns.
    let Ok(name) = unsafe { CStr::from_ptr(event) }.to_str() else {
        return -1;
    };
    let payload = (!payload.is_null()).then(|| {
        // SAFETY: island.h requires exactly len readable bytes for a non-null payload.
        unsafe { std::slice::from_raw_parts(payload.cast::<u8>(), len) }.to_vec()
    });
    if g.inbox.push(PluginEvent::Custom {
        name: name.into(),
        payload,
    }) {
        0
    } else {
        -1
    }
}

pub(crate) fn write_log(plugin: &str, level: c_int, message: &str) {
    match level {
        0 => tracing::debug!(plugin = %plugin, "{message}"),
        2 => tracing::warn!(plugin = %plugin, "{message}"),
        3 => tracing::error!(plugin = %plugin, "{message}"),
        _ => tracing::info!(plugin = %plugin, "{message}"),
    }
}

unsafe extern "C" fn log(handle: u64, level: c_int, message: *const c_char) {
    if let Some(g) = lookup(handle)
        && !message.is_null()
    {
        // SAFETY: island.h supplies a terminated message, borrowed only during this call.
        let message = unsafe { CStr::from_ptr(message) }.to_string_lossy();
        write_log(&g.plugin, level, &message);
    }
}

extern "C" fn busy_begin(handle: u64) {
    if let Some(g) = current_dispatch(handle)
        && g.busy_depth
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                Some(n.saturating_add(1))
            })
            == Ok(0)
    {
        g.pause_clock();
    }
}

extern "C" fn busy_end(handle: u64) {
    if let Some(g) = current_dispatch(handle)
        && g.busy_depth
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
            == Ok(1)
    {
        g.resume_clock();
    }
}

fn current_dispatch(handle: u64) -> Option<Arc<GenerationState>> {
    lookup(handle).filter(|g| {
        // SAFETY: GetCurrentThreadId takes no arguments and returns the caller's thread ID.
        let caller = unsafe { GetCurrentThreadId() };
        g.thread_id.load(Ordering::Acquire) == caller && g.in_dispatch.load(Ordering::Relaxed)
    })
}

/// A separate Windows loader reference outlives lua_close, including late userdata finalizers.
#[derive(Default)]
pub(crate) struct Modules {
    loaded: RefCell<HashMap<PathBuf, Rc<Module>>>,
    directories: RefCell<HashMap<PathBuf, Rc<Assembly>>>,
}

struct Module {
    library: Owned<HMODULE>,
    context: Rc<Assembly>,
    alias: String,
}

impl Modules {
    fn load(&self, path: &Path, native_root: &Path) -> mlua::Result<Rc<Module>> {
        // Windows resolves the caller's casing to the same file for require and ffi.load.
        let path = fs::canonicalize(path)?;
        if let Some(module) = self.loaded.borrow().get(&path) {
            return Ok(module.clone());
        }
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("missing Native Module directory"))?;
        let leaf = path
            .file_name()
            .ok_or_else(|| io::Error::other("missing Native Module name"))?;
        let mut directories = self.directories.borrow_mut();
        let context =
            if let Some(assembly) = directories.get(dir).filter(|a| a.files.contains_key(leaf)) {
                assembly.clone()
            } else {
                // The low-level PluginHost also accepts a mutable directory and custom package.cpath.
                let assembly = Rc::new(Assembly::new(dir, leaf, native_root)?);
                directories.insert(dir.to_owned(), assembly.clone());
                assembly
            };
        drop(directories);
        let binding = context.files.get(leaf).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Native Module filename is not Unicode",
            )
        })?;
        let wide = HSTRING::from(binding.path.as_path());
        let alias = binding.alias.clone();
        let library = context.with(|| {
            // SAFETY: The trusted plugin requested this module. The absolute W path is terminated
            // and LoadLibraryExW transfers a reference. Static imports use the active assembly.
            unsafe {
                LoadLibraryExW(&wide, None, LOAD_WITH_ALTERED_SEARCH_PATH).map(|h| Owned::new(h))
            }
            .map_err(|e| mlua::Error::runtime(format!("loading {}: {e}", path.display())))
        })?;
        let module = Rc::new(Module {
            library,
            context,
            alias,
        });
        self.loaded.borrow_mut().insert(path, module.clone());
        Ok(module)
    }
}

// LOAD_WITH_ALTERED_SEARCH_PATH finds siblings in a clean process, but Windows can reuse
// another live generation's already-loaded DLL by basename. Side-by-side bindings select
// this directory's copies first. The ASCII alias also lets LuaJIT's stock ffi.load (A API)
// open the exact same Unicode file and return a real FFI library namespace.
struct Assembly {
    handle: HANDLE,
    files: HashMap<OsString, Binding>,
    _files: AssemblyFiles,
}

struct Binding {
    path: PathBuf,
    alias: String,
}

struct AssemblyFiles {
    manifest: PathBuf,
    private_dir: Option<PathBuf>,
    aliases: Vec<PathBuf>,
}

impl Drop for AssemblyFiles {
    fn drop(&mut self) {
        if let Some(dir) = &self.private_dir {
            if let Err(error) = crate::fs_retry::transient(|| fs::remove_dir_all(dir)) {
                tracing::warn!(path = %dir.display(), %error, "removing Native Module aliases");
            }
            return;
        }
        for path in self.aliases.iter().chain([&self.manifest]) {
            if let Err(error) = fs::remove_file(path)
                && error.kind() != io::ErrorKind::NotFound
            {
                tracing::warn!(path = %path.display(), %error, "removing Native Module loader file");
            }
        }
    }
}

impl AssemblyFiles {
    fn create(dir: &Path, native_root: &Path) -> io::Result<(Self, File, String)> {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let read_only = |e: &io::Error| {
            matches!(
                e.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
            )
        };
        loop {
            let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
            let name = format!("Island.Native.{}.{serial}", std::process::id());
            if dir.starts_with(native_root) {
                let manifest = dir.join(format!(".{name}.manifest"));
                match File::create_new(&manifest) {
                    Ok(file) => {
                        return Ok((
                            Self {
                                manifest,
                                private_dir: None,
                                aliases: Vec::new(),
                            },
                            file,
                            name,
                        ));
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) if read_only(&e) => {}
                    Err(e) => return Err(e),
                }
            }
            // Metadata for official libraries also belongs to the calling generation.
            // Only low-level hosts with a read-only or missing native root need system temp.
            let mut private = native_root.join(format!(".{name}"));
            let mut created = fs::create_dir(&private);
            if let Err(e) = &created
                && (read_only(e) || e.kind() == io::ErrorKind::NotFound)
            {
                private = std::env::temp_dir().join(&name);
                created = fs::create_dir(&private);
            }
            match created {
                Ok(()) => {
                    let files = Self {
                        manifest: private.join("assembly.manifest"),
                        private_dir: Some(private),
                        aliases: Vec::new(),
                    };
                    let file = File::create_new(&files.manifest)?;
                    return Ok((files, file, name));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    fn link_or_copy(&mut self, source: &Path, dest: &Path, image: &mut PathBuf) -> io::Result<()> {
        // A hard link preserves the loaded image identity. A read-only caller on another
        // volume or a filesystem without hard links gets a single backing copy for both loaders.
        match fs::hard_link(source, dest) {
            Ok(()) => self.aliases.push(dest.to_owned()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
            Err(_) => {
                let mut input = File::open(source)?;
                let mut output = File::create_new(dest)?;
                self.aliases.push(dest.to_owned());
                io::copy(&mut input, &mut output)?;
                *image = dest.to_owned();
            }
        }
        Ok(())
    }

    fn bind(
        &mut self,
        file: &mut File,
        source: PathBuf,
        filename: &str,
        alias: String,
    ) -> io::Result<Binding> {
        let mut image = source.clone();
        let contains_percent = |p: &Path| p.as_os_str().as_encoded_bytes().contains(&b'%');
        // A writable generation is the base of its own manifest. Both the main image
        // and its imported siblings retain paths under that root for crash attribution.
        let relative = self.private_dir.is_none() || contains_percent(&source);
        let local = if let Some(temp) = &self.private_dir
            && relative
        {
            // SxS expands %VAR% in loadFrom. Relative file entries are always literal.
            let local = temp.join(filename);
            self.link_or_copy(&source, &local, &mut image)?;
            local
        } else {
            source
        };
        // Static imports of lua51.dll must bind to the VM's own DLL.
        if !filename.eq_ignore_ascii_case("lua51.dll") {
            write_binding(file, filename, (!relative).then_some(local.as_path()))?;
        }
        if alias != filename {
            if contains_percent(&local) {
                self.link_or_copy(&local, &local.with_file_name(&alias), &mut image)?;
                write_binding(file, &alias, None)?;
            } else {
                write_binding(file, &alias, Some(&local))?;
            }
        }
        Ok(Binding { path: image, alias })
    }
}

impl Assembly {
    fn new(dir: &Path, requested: &OsStr, native_root: &Path) -> io::Result<Self> {
        let (mut storage, mut file, name) = AssemblyFiles::create(dir, native_root)?;
        writeln!(
            file,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<assemblyIdentity type="win32" name="{name}" version="1.0.0.0"/>"#
        )?;
        let mut files = HashMap::new();
        let mut siblings = dll_paths(dir, false)?;
        if !siblings.iter().any(|p| p.as_os_str() == requested) {
            siblings.push(requested.into());
        }
        for (i, leaf) in siblings.iter().enumerate() {
            let Some(filename) = leaf.to_str() else {
                continue;
            };
            let vm_dll = filename.eq_ignore_ascii_case("lua51.dll");
            if vm_dll && leaf.as_os_str() != requested {
                continue;
            }
            let alias = if filename.is_ascii() && !vm_dll {
                filename.to_owned()
            } else {
                let mut alias = format!(".{name}.{i}.dll");
                while siblings
                    .iter()
                    .any(|p| p.as_os_str().eq_ignore_ascii_case(&alias))
                {
                    alias.insert(0, '_');
                }
                alias
            };
            let binding = storage.bind(&mut file, dir.join(leaf), filename, alias)?;
            files.insert(leaf.as_os_str().to_owned(), binding);
        }
        file.write_all(b"</assembly>")?;
        drop(file);
        let source = HSTRING::from(storage.manifest.as_path());
        let spec = ACTCTXW {
            cbSize: size_of::<ACTCTXW>() as u32,
            lpSource: PCWSTR(source.as_ptr()),
            ..Default::default()
        };
        // SAFETY: The UTF-16 path lives through CreateActCtxW. The manifest and its
        // relative DLL files remain at their recorded paths through lua_close.
        let handle = unsafe { CreateActCtxW(&spec) }.map_err(io::Error::other)?;
        Ok(Self {
            handle,
            files,
            _files: storage,
        })
    }

    fn with<T>(&self, load: impl FnOnce() -> mlua::Result<T>) -> mlua::Result<T> {
        struct Active(usize);
        impl Drop for Active {
            fn drop(&mut self) {
                // SAFETY: Pop the cookie pushed by this call on the same plugin thread.
                let _ = unsafe { DeactivateActCtx(0, self.0) };
            }
        }
        let mut cookie = 0;
        // SAFETY: The context is owned through this scope and the cookie is writable.
        unsafe { ActivateActCtx(Some(self.handle), &mut cookie) }.into_lua_err()?;
        let _active = Active(cookie);
        load()
    }
}

fn write_binding(file: &mut File, name: &str, target: Option<&Path>) -> io::Result<()> {
    fn escape(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }
    write!(file, r#"<file name="{}""#, escape(name))?;
    if let Some(path) = target {
        write!(file, r#" loadFrom="{}""#, escape(&path.to_string_lossy()))?;
    }
    writeln!(file, "/>")
}

impl Drop for Assembly {
    fn drop(&mut self) {
        // SAFETY: A successful CreateActCtxW supplied this reference. All active scopes ended.
        unsafe { ReleaseActCtx(self.handle) };
    }
}

pub(crate) fn install_loaders(
    lua: &Lua,
    dir: &Path,
    lib_dir: &Path,
    modules: &Rc<Modules>,
) -> mlua::Result<()> {
    let package: Table = lua.globals().get("package")?;
    let default_cpath = format!(
        "{};{}",
        dir.join("?.dll").display(),
        lib_dir.join("?.dll").display()
    );
    package.set("cpath", default_cpath.as_str())?;
    let ffi: Table = package.get::<Table>("loaded")?.get("ffi")?;
    let load: Function = ffi.get("load")?;
    let native_dir = dir.to_owned();
    let canonical_dir = fs::canonicalize(dir).unwrap_or_else(|_| native_dir.clone());
    let ffi_root = canonical_dir.clone();
    let ffi_modules = modules.clone();
    ffi.set(
        "load",
        lua.create_function(move |lua, mut args: MultiValue| {
            if let Some(Value::String(name)) = args.front()
                && let Ok(name) = name.to_str()
            {
                let path = Path::new(name.as_ref());
                if path.starts_with(&native_dir)
                    || path.is_absolute()
                        && fs::canonicalize(path).is_ok_and(|p| p.starts_with(&ffi_root))
                {
                    let module = ffi_modules.load(path, &ffi_root)?;
                    args[0] = Value::String(lua.create_string(&module.alias)?);
                    return module.context.with(|| load.call::<Value>(args));
                }
            }
            load.call(args)
        })?,
    )?;

    let loaders: Table = package.get("loaders")?;
    for (index, root) in [(3, false), (4, true)] {
        let original: Function = loaders.raw_get(index)?;
        let package = package.clone();
        let modules = modules.clone();
        let native_root = canonical_dir.clone();
        let roots = [dir.to_owned(), lib_dir.to_owned()];
        let default_cpath = default_cpath.clone();
        loaders.raw_set(
            index,
            lua.create_function(move |lua, name: mlua::LuaString| {
                let Ok(module_name) = name.to_str() else {
                    return original.call::<Value>(name);
                };
                let search = if root {
                    module_name.split_once('.').map(|(root, _)| root)
                } else {
                    Some(module_name.as_ref())
                };
                let Some(search) = search else {
                    return original.call(name);
                };
                let search = search.replace('.', r"\");
                let cpath: mlua::LuaString = package.get("cpath")?;
                let Ok(cpath) = cpath.to_str() else {
                    return original.call(name);
                };
                let path = if cpath.as_ref() == default_cpath {
                    // The host knows both roots, including literal ';' or a verbatim path prefix.
                    let filename = format!("{search}.dll");
                    roots
                        .iter()
                        .map(|dir| dir.join(&filename))
                        .find(|p| p.is_file())
                } else {
                    cpath
                        .split(';')
                        .map(|pattern| PathBuf::from(pattern.replace('?', &search)))
                        .find(|p| p.is_file())
                };
                let Some(path) = path else {
                    return original.call(name);
                };
                let module = modules.load(&path, &native_root)?;
                // Lua 5.1 strips the prefix through the first '-' and translates dots to underscores.
                let suffix = module_name
                    .split_once('-')
                    .map_or(module_name.as_ref(), |(_, suffix)| suffix)
                    .replace('.', "_");
                let symbol = CString::new(format!("luaopen_{suffix}")).into_lua_err()?;
                // SAFETY: The owned module stays mapped through lua_close. A trusted Native Module
                // exports luaopen_* using the C-unwind Lua 5.1 lua_CFunction calling convention.
                unsafe {
                    if let Some(entry) =
                        GetProcAddress(*module.library, PCSTR(symbol.as_ptr().cast()))
                    {
                        let entry = std::mem::transmute::<
                            unsafe extern "system" fn() -> isize,
                            mlua::ffi::lua_CFunction,
                        >(entry);
                        return lua.create_c_function(entry).map(Value::Function);
                    }
                }
                let bytecode = CString::new(format!("luaJIT_BC_{suffix}")).into_lua_err()?;
                // SAFETY: The cached library and the NUL-terminated export name are both live.
                if unsafe { GetProcAddress(*module.library, PCSTR(bytecode.as_ptr().cast())) }.is_some() {
                    return module.context.with(|| original.call(name));
                }
                let path = path.display();
                if root {
                    let detail = format!("\n\tno module '{module_name}' in file '{path}'");
                    Ok(Value::String(lua.create_string(detail)?))
                } else {
                    Err(mlua::Error::runtime(format!(
                        "error loading module '{module_name}' from '{path}': missing luaopen_{suffix}"
                    )))
                }
            })?,
        )?;
    }
    Ok(())
}

pub(crate) fn install(lua: &Lua, island: &Table, dir: &Path, handle: u64) -> mlua::Result<()> {
    let dir = dir.to_owned();
    island.set(
        "native",
        lua.create_function(move |_, path: String| {
            let absolute = std::path::absolute(dir.join(path)).map_err(mlua::Error::external)?;
            Ok(absolute.to_string_lossy().into_owned())
        })?,
    )?;
    island.set(
        "native_handle",
        lua.create_function(move |_, ()| Ok(handle))?,
    )?;
    island.set(
        "native_api",
        lua.create_function(|_, ()| Ok(LightUserData((&raw const ISLAND_API).cast_mut().cast())))?,
    )?;
    // Preserve all pointer bits, including on LuaJIT builds using doubles for Lua numbers.
    let address: Function = lua
        .load(
            r#"
        local ffi = require "ffi"
        return function(h)
            local address = ffi.new("uintptr_t[1]", ffi.cast("uintptr_t", h))
            return ffi.string(address, ffi.sizeof(address))
        end
    "#,
        )
        .eval()?;
    lua.set_named_registry_value("island.handle_bytes", address)
}

pub(crate) fn handle_value(lua: &Lua, value: Value) -> mlua::Result<usize> {
    let invalid =
        || mlua::Error::runtime("expected a Win32 handle (integer, lightuserdata or FFI pointer)");
    match value {
        // Win32 also represents pseudo-handles such as GetCurrentProcess() as signed integers.
        Value::Integer(n) => Ok(n as usize),
        Value::Number(n) if (0.0..(1u64 << 53) as f64).contains(&n) && n.fract() == 0.0 => {
            Ok(n as usize)
        }
        Value::LightUserData(p) => Ok(p.0 as usize),
        Value::Other(_) => {
            let address: Function = lua.named_registry_value("island.handle_bytes")?;
            let bytes = address.call::<mlua::LuaString>(value)?;
            Ok(usize::from_ne_bytes(
                bytes
                    .as_bytes()
                    .as_ref()
                    .try_into()
                    .map_err(|_| invalid())?,
            ))
        }
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::AssemblyFiles;
    use std::{
        fs, io,
        os::windows::fs::OpenOptionsExt,
        thread,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

    #[test]
    fn private_alias_directory_is_removed_after_a_transient_delete_lock() -> io::Result<()> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "Island alias cleanup {}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&dir)?;
        let manifest = dir.join("assembly.manifest");
        let lock = fs::File::options()
            .create_new(true)
            .write(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(&manifest)?;
        assert_eq!(
            fs::remove_file(&manifest).unwrap_err().raw_os_error(),
            Some(32)
        );
        let files = AssemblyFiles {
            manifest,
            private_dir: Some(dir.clone()),
            aliases: Vec::new(),
        };
        thread::scope(|scope| {
            scope.spawn(move || {
                thread::sleep(Duration::from_millis(60));
                drop(lock);
            });
            drop(files);
        });
        assert!(!dir.try_exists()?);
        Ok(())
    }
}
