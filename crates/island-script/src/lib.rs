//! Headless host for trusted Island plugins. Discovery and lifecycle management run off
//! the UI thread. The UI routes Stage events, waits for output, and consumes snapshots.

mod crash;
mod discovery;
mod fs_retry;
mod host;
mod mailbox;
mod native;
mod publication;
mod pump;
mod shadow;
mod subscriptions;
mod supervisor;
mod ui;
mod watch;
mod watchdog;

pub use discovery::{Discovery, DiscoveryError, PluginSpec, discover};
pub use host::{HostError, PluginEvent, PluginHost, PluginRouter, SettingsUpdate, UnloadResult};
pub use mailbox::host_banner;
pub use native::{GenerationState, ISLAND_API, IslandApi};
pub use supervisor::{RuntimePaths, Supervisor};

use mlua::{Lua, LuaOptions, StdLib};

/// Creates a VM on the calling thread with all LuaJIT libraries, including FFI.
///
/// # Safety
/// Only run trusted code that upholds Rust's memory safety, including any native modules it loads.
pub unsafe fn trusted_vm() -> Lua {
    // SAFETY: The caller takes responsibility for code loaded into this VM.
    unsafe { Lua::unsafe_new_with(StdLib::ALL, LuaOptions::default()) }
}

/// Returns the version reported by the linked LuaJIT DLL.
pub fn verify_runtime() -> mlua::Result<String> {
    // SAFETY: The VM only reads LuaJIT's built-in version string on this thread.
    unsafe { trusted_vm() }.load("return jit.version").eval()
}
