//! The island.media Lua C module for Windows Global System Media Transport Controls.

mod callbacks;
mod lua;
mod media;
mod runtime;
mod watch;

use callbacks::Callbacks;
use lua::{Host, Lua};
use media::{Command, Session, State};
use runtime::{Apartment, Event, Wait};
use std::{
    ffi::{CStr, CString, c_int},
    sync::Arc,
};
use watch::{Snapshot, Worker};
use windows::{
    Win32::Foundation::E_FAIL,
    core::{Error, Result},
};

const CLOSED: &str = "media module is closed";

struct Module {
    host: Option<Host>,
    worker: Option<Worker>,
}

impl Module {
    fn query<T>(&self, run: impl FnOnce(Option<Session>, &Wait) -> Result<T>) -> Result<T> {
        let _busy = self.host.map(Host::busy);
        let _apartment = Apartment::for_query()?;
        let callbacks = Callbacks::new()?;
        let stop = Event::new(true)?;
        let wait = Wait::new(&callbacks, &stop);
        let session = media::session(&media::manager(&wait)?)?;
        let result = run(session, &wait)?;
        wait.check()?;
        Ok(result)
    }

    fn current(&self) -> Snapshot {
        if let Some(snapshot) = self.worker.as_ref().and_then(Worker::cached) {
            return snapshot;
        }
        let value = self
            .query(|session, wait| session.map(|s| media::snapshot(&s, wait, None)).transpose());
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

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_media(lua: Lua) -> c_int {
    lua.open(&[
        (c"current", current),
        (c"watch", watch),
        (c"play", play),
        (c"pause", pause),
        (c"toggle", toggle),
        (c"next", next),
        (c"previous", previous),
        (c"seek", seek),
    ])
}

extern "C-unwind" fn current(lua: Lua) -> c_int {
    let Some(snapshot) = lua.with_module(|m| m.current()) else {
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
        m.query(|session, wait| {
            let s = session.ok_or_else(|| Error::new(E_FAIL, "no current media session"))?;
            media::control(&s, command, wait)
        })
    });
    if matches!(result, Some(Ok(true))) {
        lua.boolean(true);
        return 1;
    }
    lua.boolean(false);
    match result {
        Some(Err(e)) => lua.bytes(e.to_string().as_bytes()),
        Some(_) => lua.bytes(b"media session declined the command"),
        None => lua.bytes(CLOSED.as_bytes()),
    }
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
