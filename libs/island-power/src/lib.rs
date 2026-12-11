//! LuaJIT Official Library for Windows power snapshots and change notifications.

// The windows interface/implement macros refer to the bindings by this crate name.
extern crate self as windows_core;
use windows::core::*;

mod lua;
mod status;
mod watch;
