//! The island.media Lua C module for Windows Global System Media Transport Controls.

mod callbacks;
mod lua;
mod media;
mod runtime;
mod watch;

use callbacks::Callbacks;
use lua::{Host, Lua};
use media::{Command, State};
use runtime::{Apartment, Wait};
use std::{
    ffi::{CStr, CString, c_int},
    sync::Arc,
};
use watch::{Snapshot, Worker};
use windows::core::Result;

const CLOSED: &str = "media module is closed";

struct Module {
    host: Option<Host>,
    worker: Option<Worker>,
    callbacks: Option<Callbacks>,
    send_command: fn(Command, &Wait) -> Result<Option<bool>>,
}

impl Module {
    fn new(host: Option<Host>) -> Self {
        Self {
            host,
            worker: None,
            callbacks: None,
            send_command: media::control,
        }
    }

    fn query<T>(&mut self, run: impl FnOnce(&Wait) -> Result<T>) -> Result<T> {
        let _busy = self.host.map(Host::busy);
        let _apartment = Apartment::for_query()?;
        let callbacks = match &mut self.callbacks {
            Some(callbacks) => callbacks,
            None => self.callbacks.insert(Callbacks::new()?),
        };
        let wait = Wait::new(callbacks, None);
        let result = run(&wait)?;
        wait.check()?;
        Ok(result)
    }

    fn current(&mut self, fetch: impl FnOnce(&Wait) -> Result<Option<State>>) -> Snapshot {
        if let Some(snapshot) = self.worker.as_ref().and_then(Worker::cached) {
            return snapshot;
        }
        let value = self.query(fetch);
        if value.is_ok()
            && let Some(worker) = &self.worker
        {
            worker.retry_listen();
        }
        Arc::new(value.map_err(|e| e.to_string()))
    }

    fn watch(&mut self, event: CString) -> std::result::Result<(), String> {
        let host = self.host.ok_or("missing Island native API")?;
        match &self.worker {
            Some(worker) => worker.add(event),
            None => self.worker = Some(Worker::start(host, event).map_err(|e| e.to_string())?),
        }
        Ok(())
    }

    fn cancel(&mut self, event: &CStr) {
        if self.worker.as_ref().is_some_and(|w| w.remove(event)) {
            let _busy = self.host.map(Host::busy);
            self.worker.take();
        }
    }
}

const FUNCTIONS: &[(&CStr, lua::Function)] = &[
    (c"current", current),
    (c"watch", watch),
    (c"play", play),
    (c"pause", pause),
    (c"toggle", toggle),
    (c"next", next),
    (c"previous", previous),
    (c"seek", seek),
];

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_media(lua: Lua) -> c_int {
    let host = match lua.host() {
        Ok(host) => host,
        Err(message) => return lua.error(message),
    };
    lua.open(Module::new(host), FUNCTIONS)
}

extern "C-unwind" fn current(lua: Lua) -> c_int {
    let Some(snapshot) = lua.with_module(|m| m.current(media::current)) else {
        return lua.failure(CLOSED);
    };
    match snapshot.as_ref() {
        Err(message) => return lua.failure(message),
        Ok(None) => lua.nil(),
        Ok(Some(state)) => push_state(lua, state),
    }
    1
}

fn push_state(lua: Lua, state: &State) {
    lua.table(15);
    for (key, value) in [
        (c"app_id", state.track.app_id.as_str()),
        (c"title", state.track.title.as_str()),
        (c"artist", state.track.artist.as_str()),
        (c"album", state.track.album.as_str()),
        (c"status", state.status),
    ] {
        lua.bytes(value.as_bytes());
        lua.set(key);
    }
    if let Some(cover) = &state.track.cover {
        lua.bytes(cover);
        lua.set(c"cover");
    }
    lua.number(state.position());
    lua.set(c"position");
    lua.number(state.duration());
    lua.set(c"duration");
    for (name, value) in [
        (c"playing", state.status == "playing"),
        (c"can_play", state.can_play),
        (c"can_pause", state.can_pause),
        (c"can_toggle", state.can_toggle),
        (c"can_next", state.can_next),
        (c"can_previous", state.can_previous),
        (c"can_seek", state.can_seek),
    ] {
        lua.boolean(value);
        lua.set(name);
    }
}

extern "C-unwind" fn watch(lua: Lua) -> c_int {
    let name = match lua.event() {
        Ok(name) => name,
        Err(e) => return lua.error(e),
    };
    let sub = lua.subscription(&name);
    let result = lua
        .with_module(|m| m.watch(name))
        .unwrap_or_else(|| Err(CLOSED.into()));
    if let Err(message) = result {
        lua.unanchor(sub);
        return lua.failure(&message);
    }
    1
}

fn control(lua: Lua, command: Command) -> c_int {
    let result = lua.with_module(|m| {
        let send = m.send_command;
        m.query(|wait| send(command, wait))
    });
    let message = match result {
        Some(Ok(Some(true))) => {
            lua.boolean(true);
            return 1;
        }
        Some(Ok(Some(false))) => "media session declined the command",
        Some(Ok(None)) => "no current media session",
        Some(Err(ref error)) => &error.to_string(),
        None => CLOSED,
    };
    lua.boolean(false);
    lua.bytes(message.as_bytes());
    2
}

extern "C-unwind" fn play(lua: Lua) -> c_int {
    control(lua, Command::Play)
}
extern "C-unwind" fn pause(lua: Lua) -> c_int {
    control(lua, Command::Pause)
}
extern "C-unwind" fn toggle(lua: Lua) -> c_int {
    control(lua, Command::Toggle)
}
extern "C-unwind" fn next(lua: Lua) -> c_int {
    control(lua, Command::Next)
}
extern "C-unwind" fn previous(lua: Lua) -> c_int {
    control(lua, Command::Previous)
}
extern "C-unwind" fn seek(lua: Lua) -> c_int {
    match lua.seconds() {
        Ok(seconds) => control(lua, Command::Seek(seconds)),
        Err(message) => lua.error(message),
    }
}
