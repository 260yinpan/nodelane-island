//! Only the test DLL loaded by island-script's lib_media integration test exports this opener.
use super::*;
use crate::{
    FUNCTIONS,
    media::{Command, tests::state},
    push_state,
    runtime::Wait,
};
use std::{cell::Cell, sync::Arc};
use windows::{Win32::Foundation::E_UNEXPECTED, core::Error};

thread_local! {
    static SESSION: Cell<Option<(Host, Command, Option<bool>)>> = const { Cell::new(None) };
}

fn send(command: Command, _: &Wait) -> windows::core::Result<Option<bool>> {
    let (host, expected, response) = SESSION.get().expect("fixture session installed");
    if command != expected || !host.post(c"fixture.command") {
        return Err(Error::new(E_UNEXPECTED, "unexpected fixture command"));
    }
    Ok(response)
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_media_fixture(lua: Lua) -> c_int {
    if lua.kind(1) != STRING || lua.kind(2) != STRING {
        return lua.error(c"expected fixture command and outcome");
    }
    let expected = match lua.string(1).as_slice() {
        b"play" => Command::Play,
        b"pause" => Command::Pause,
        b"toggle" => Command::Toggle,
        b"next" => Command::Next,
        b"previous" => Command::Previous,
        b"seek" => Command::Seek(1.25),
        _ => return lua.error(c"unknown fixture command"),
    };
    let response = match lua.string(2).as_slice() {
        b"accepted" => Some(true),
        b"declined" => Some(false),
        b"absent" => None,
        _ => return lua.error(c"unknown fixture outcome"),
    };
    let Ok(Some(host)) = lua.host() else {
        return lua.error(c"expected fixture host");
    };
    SESSION.set(Some((host, expected, response)));
    let module = Module {
        send_command: send,
        ..Module::new(Some(host))
    };
    lua.open(module, FUNCTIONS);
    let playing = matches!(
        expected,
        Command::Play | Command::Toggle | Command::Previous
    );
    let mut s = state(if playing { "playing" } else { "paused" }, 12_500_000, 0);
    if !playing {
        Arc::get_mut(&mut s.track)
            .expect("fixture owns its track")
            .cover = None;
    }
    s.can_play = expected == Command::Play;
    s.can_pause = expected == Command::Pause;
    s.can_toggle = expected == Command::Toggle;
    s.can_next = expected == Command::Next;
    s.can_previous = expected == Command::Previous;
    s.can_seek = matches!(expected, Command::Seek(_));
    push_state(lua, &s);
    2
}
