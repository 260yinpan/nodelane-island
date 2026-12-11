//! Process-lifetime ABI from sdk/include/island.h. The table contains no pointers into a VM.
use crate::{PluginEvent, mailbox::Inbox};
use mlua::{Function, LightUserData, Lua, Table, Value};
use std::{
    collections::HashMap,
    ffi::{CStr, c_char, c_int},
    path::Path,
    sync::{
        Arc, LazyLock, RwLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

static NEXT: AtomicU64 = AtomicU64::new(1);
static ACTIVE: LazyLock<RwLock<HashMap<u64, Arc<GenerationState>>>> =
    LazyLock::new(RwLock::default);
static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

fn now_ms() -> u64 {
    // Reserve zero for a VM that is waiting in its pump or in an official library.
    1 + EPOCH.elapsed().as_millis() as u64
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
}

impl GenerationState {
    pub(crate) fn register(plugin: &str) -> Result<Arc<Self>, crate::HostError> {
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

    /// Duration in the current Lua or FFI call, excluding registered blocking waits.
    pub fn busy_for(&self) -> Option<Duration> {
        let since = self.lua_busy_since_ms.load(Ordering::Acquire);
        (since != 0).then(|| Duration::from_millis(now_ms().saturating_sub(since)))
    }

    pub(crate) fn waiting_for_space<R>(&self, wait: impl FnOnce() -> R) -> R {
        // This wait is host backpressure, not CPU time spent inside Lua. A native
        // busy_begin that already suspended the clock keeps ownership of the pause.
        let running = self.lua_busy_since_ms.swap(0, Ordering::AcqRel) != 0;
        let result = wait();
        if running {
            self.lua_busy_since_ms.store(now_ms(), Ordering::Release);
        }
        result
    }

    pub(crate) fn stop(&self) {
        if self.active.swap(false, Ordering::AcqRel) {
            self.inbox.unload();
            ACTIVE
                .write()
                .expect("generation registry lock")
                .remove(&self.handle);
        }
    }

    /// Includes top-level code, callbacks entered by Peek/DispatchMessage, and lua_close.
    pub(crate) fn executing<R>(&self, f: impl FnOnce() -> R) -> R {
        struct Idle<'a>(&'a AtomicU64);
        impl Drop for Idle<'_> {
            fn drop(&mut self) {
                self.0.store(0, Ordering::Release);
            }
        }
        let _idle = Idle(&self.lua_busy_since_ms);
        if self.busy_depth.load(Ordering::Acquire) == 0 {
            self.lua_busy_since_ms.store(now_ms(), Ordering::Release);
        }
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
    if let Some(g) = lookup(handle) {
        g.busy_depth
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                Some(n.saturating_add(1))
            })
            .expect("update always supplies a depth");
        g.lua_busy_since_ms.store(0, Ordering::Release);
    }
}

extern "C" fn busy_end(handle: u64) {
    if let Some(g) = lookup(handle)
        && g.busy_depth
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
            == Ok(1)
    {
        g.lua_busy_since_ms.store(now_ms(), Ordering::Release);
    }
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
