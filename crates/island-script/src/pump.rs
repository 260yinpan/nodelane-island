use crate::{
    GenerationState, PluginEvent, PluginSpec,
    discovery::settings_table,
    mailbox::{Sender, diagnostic_banner},
    native,
    prefs::{ConfigWriter, Preferences},
    publication::{self, Publications},
    subscriptions::Subscriptions,
    trusted_vm, ui,
};
use mlua::{Function, IntoLuaMulti, Lua, MultiValue, Table};
use std::{
    cell::Cell,
    ops::ControlFlow,
    path::Path,
    rc::Rc,
    sync::{Arc, atomic::Ordering},
    time::Instant,
};
use windows::Win32::{
    Foundation::{WAIT_ABANDONED_0, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
        Threading::GetCurrentThreadId,
    },
    UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_NOREMOVE,
        PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage, WM_QUIT,
    },
};

type Flow = ControlFlow<()>;

pub(crate) struct Apartment;
impl Apartment {
    pub(crate) fn new() -> windows::core::Result<Self> {
        // SAFETY: This freshly spawned OS thread owns its COM initialization through Drop.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: This runs once on the initialized thread, after Lua and its WIC objects drop.
        unsafe { CoUninitialize() };
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ErrorAlert {
    None,
    Recoverable,
    Disabled,
}

pub(crate) struct Worker {
    credential_prefix: Arc<str>,
    state: Arc<GenerationState>,
    out: Sender,
    error_alert: Cell<ErrorAlert>,
    config_writer: ConfigWriter,
}

impl Worker {
    pub fn start_failed(&self, message: &str) {
        let _ = self.state.observations.fatal.set(message.into());
        let _ = self.report(mlua::Error::runtime(message));
    }
    pub fn new(
        state: Arc<GenerationState>,
        out: Sender,
        config_writer: ConfigWriter,
        credential_prefix: Arc<str>,
    ) -> Self {
        Self {
            credential_prefix,
            state,
            out,
            error_alert: Cell::new(ErrorAlert::None),
            config_writer,
        }
    }

    pub fn run(
        &self,
        spec: PluginSpec,
        native_dir: &Path,
        lib_dir: &Path,
        initialized: Option<crate::supervisor::Initialization>,
    ) {
        let _com = match Apartment::new() {
            Ok(com) => com,
            Err(e) => {
                let _ = self.state.observations.fatal.set(e.to_string().into());
                let _ = self.report(mlua::Error::external(e));
                return;
            }
        };
        // SAFETY: Peek initializes this thread's queue; MSG is writable. Publish the ID only
        // after PostThreadMessageW can reach it.
        unsafe {
            let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE);
            self.state
                .thread_id
                .store(GetCurrentThreadId(), Ordering::Release);
        }
        if !self.state.is_active() {
            return;
        }
        // A module first requested by a finalizer also stays loaded until lua_close returns.
        let modules = Rc::new(native::Modules::default());
        // SAFETY: PluginHost's loader requires trusted plugins and native modules. Only this
        // OS thread enters, owns and closes this generation's VM.
        let lua = unsafe { trusted_vm() };
        if let Err(e) = self.run_vm(&lua, spec, native_dir, lib_dir, initialized, &modules) {
            let _ = self.state.observations.fatal.set(e.to_string().into());
            let _ = self.report(e);
        }
        self.out.retire();
        self.state.executing(|| {
            drop(lua);
            drop(modules);
        });
    }

    fn run_vm(
        &self,
        lua: &Lua,
        spec: PluginSpec,
        native_dir: &Path,
        lib_dir: &Path,
        initialized: Option<crate::supervisor::Initialization>,
        modules: &Rc<native::Modules>,
    ) -> mlua::Result<()> {
        let source_dir = spec
            .source
            .parent()
            .expect("discovered entry has a directory");
        let package: Table = lua.globals().get("package")?;
        // 只注册加载器：未使用呈现令牌的 VM 不编译 Lua 源码，也无需额外搜索路径。
        package.get::<Table>("preload")?.set(
            "island.presentation",
            lua.create_function(|lua, ()| {
                lua.load(include_str!("../../../sdk/lua/island/presentation.lua"))
                    .set_name("@island/presentation.lua")
                    .eval::<Table>()
            })?,
        )?;
        native::install_loaders(lua, package, source_dir, native_dir, lib_dir, modules)?;
        let island = lua.create_table()?;
        island.set("settings", settings_table(lua, &spec.settings)?)?;
        install_log(lua, &island, &self.state)?;
        let credentials = crate::Credentials::with_prefix(&self.credential_prefix, &spec.id)
            .map_err(mlua::Error::external)?;
        island.set("secrets", crate::secrets::table(lua, credentials.clone())?)?;
        native::install(lua, &island, native_dir, self.state.handle)?;
        let subs = Subscriptions::install(lua, &island, self.state.clone())?;
        island.set("ui", ui::install(lua, source_dir, self.state.handle)?)?;
        let publications = publication::install(lua, &island, &spec.id, self.out.clone())?;
        let script = spec.script.clone();
        let name = format!("@{}", spec.source.display());
        let prefs = Preferences::install(
            lua,
            &island,
            self.state.clone(),
            spec,
            self.config_writer.clone(),
            credentials,
        )?;
        lua.globals().set("island", &island)?;

        let pump = Pump {
            worker: self,
            lua,
            island,
            subs: &subs,
            publications,
            prefs,
        };
        let run = self.state.is_active()
            && self
                .call(|| {
                    lua.load(script.trim_start_matches('\u{feff}'))
                        .set_name(name)
                        .exec()
                })
                .is_continue();
        self.state.inbox.initialized();
        drop(initialized);
        if run && let Err(e) = pump.run() {
            let _ = self.state.observations.fatal.set(e.to_string().into());
            let _ = self.report(e);
        }
        self.out.retire();
        let _ = self.call(|| pump.prefs.close());
        // Native workers must have the opportunity to stop before lua_close unloads their DLL.
        for id in subs.listeners("unload") {
            if let Some(f) = subs.callback(id) {
                let _ = self.call(|| f.call(()));
            }
        }
        Ok(())
    }

    fn report(&self, error: mlua::Error) -> Flow {
        let message = error.to_string();
        let plugin = &self.state.plugin;
        native::write_log(&self.state, 3, &message);
        if message.contains("C++ exception") {
            let _ = self.state.observations.fatal.set(message.as_str().into());
            self.out.retire();
            if self.error_alert.replace(ErrorAlert::Disabled) != ErrorAlert::Disabled {
                self.out.send(diagnostic_banner(
                    plugin,
                    plugin,
                    &format!("已停用本代插件 {plugin}。{message}"),
                ));
            }
            return Flow::Break(());
        }
        if self.error_alert.get() == ErrorAlert::None {
            self.error_alert.set(ErrorAlert::Recoverable);
            self.out.send(diagnostic_banner(
                plugin,
                plugin,
                &format!("{plugin}: {message}"),
            ));
        }
        Flow::Continue(())
    }

    fn call(&self, f: impl FnOnce() -> mlua::Result<()>) -> Flow {
        match self.state.executing(f) {
            Ok(()) => Flow::Continue(()),
            Err(e) => self.report(e),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.out.retire();
    }
}

struct Pump<'a> {
    worker: &'a Worker,
    lua: &'a Lua,
    island: Table,
    subs: &'a Subscriptions,
    publications: Publications,
    prefs: Preferences,
}

impl Pump<'_> {
    fn run(&self) -> mlua::Result<()> {
        let state = &self.worker.state;
        let mut last_wait = None;
        while state.is_active() {
            let (handles, ids, timeout) = self.subs.wait_set(state.inbox.handle(), last_wait);
            // SAFETY: All handles are owned by the inbox or this thread's registrations.
            // No callback mutates the registrations during this non-alertable wait.
            let result = unsafe {
                MsgWaitForMultipleObjectsEx(
                    Some(&handles),
                    timeout,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                )
            };
            if result == WAIT_FAILED {
                return Err(mlua::Error::external(windows::core::Error::from_thread()));
            }
            if !state.is_active() {
                break;
            }
            let _dispatch = state.enter_dispatch();
            // The OS may return abandoned ownership for a registered mutex as well.
            let index = if result.0 >= WAIT_ABANDONED_0.0 && result != WAIT_TIMEOUT {
                result.0 - WAIT_ABANDONED_0.0
            } else {
                result.0 - WAIT_OBJECT_0.0
            };
            if let Some(&id) = ids.get(index as usize) {
                last_wait = Some(id);
                if let Some(f) = self.subs.callback(id)
                    && self.worker.call(|| f.call(())).is_break()
                {
                    break;
                }
            }
            // Service every ready source class even under continuous native events or messages.
            for _ in 0..state.inbox.batch_len() {
                if !state.is_active() {
                    return Ok(());
                }
                let Some(event) = state.inbox.pop() else {
                    break;
                };
                let flow = match self.dispatch(event) {
                    Ok(flow) => flow,
                    Err(e) => self.worker.report(e),
                };
                if flow.is_break() {
                    return Ok(());
                }
            }
            state.inbox.finish_batch();
            if self.messages().is_break() {
                break;
            }
            for id in self.subs.due(Instant::now()) {
                if !state.is_active() {
                    return Ok(());
                }
                if let Some(f) = self.subs.fire_timer(id)
                    && self.worker.call(|| f.call(())).is_break()
                {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn messages(&self) -> Flow {
        // A continuously refilled Windows queue must still yield to timers, input and unload.
        for _ in 0..64 {
            if !self.worker.state.is_active() {
                return Flow::Break(());
            }
            let message = self.worker.state.executing(|| {
                let mut msg = MSG::default();
                // SAFETY: Peek, Translate and Dispatch use the same initialized MSG on the
                // thread that owns all target windows and FFI callbacks.
                unsafe {
                    if !PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        return None;
                    }
                    if msg.message != WM_QUIT {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                Some(msg.message)
            });
            match message {
                None => break,
                Some(WM_QUIT) => return Flow::Break(()),
                _ => (),
            }
        }
        Flow::Continue(())
    }

    fn emit(&self, name: &str, args: impl IntoLuaMulti + Clone) -> Flow {
        for id in self.subs.listeners(name) {
            if !self.worker.state.is_active() {
                return Flow::Break(());
            }
            if let Some(f) = self.subs.callback(id) {
                self.worker.call(|| f.call(args.clone()))?;
            }
        }
        Flow::Continue(())
    }

    fn dispatch(&self, event: PluginEvent) -> mlua::Result<Flow> {
        Ok(match event {
            PluginEvent::Custom { name, payload } => {
                // Allocating an argument can run a plugin's Lua finalizer, too.
                let payload = payload
                    .map(|b| self.worker.state.executing(|| self.lua.create_string(b)))
                    .transpose()?;
                self.emit(&name, payload)
            }
            PluginEvent::Presentation(id, p) => {
                self.emit("presentation", (&*id, p.map(|p| p.as_str())))
            }
            PluginEvent::Settings(settings) => {
                let t = self.worker.state.executing(|| -> mlua::Result<Table> {
                    let t = settings_table(self.lua, &settings)?;
                    self.island.raw_set("settings", &t)?;
                    Ok(t)
                })?;
                self.prefs.settings(settings, &t)?;
                match self.emit("settings", t) {
                    Flow::Continue(()) => {
                        self.worker
                            .state
                            .observations
                            .settings_revision
                            .fetch_add(1, Ordering::Release);
                        self.worker.state.diagnostics.changed();
                        self.worker.call(|| self.prefs.refresh())
                    }
                    flow => flow,
                }
            }
            PluginEvent::PrefsOpen(id) => match self.worker.call(|| self.prefs.close_revoked()) {
                Flow::Continue(()) => self
                    .worker
                    .call(|| self.prefs.open(self.lua, &self.island, id)),
                flow => flow,
            },
            PluginEvent::PrefsAction(id, action) => {
                self.worker.call(|| self.prefs.action(self.lua, id, action))
            }
            PluginEvent::PrefsClose(_) => self.worker.call(|| self.prefs.close_revoked()),
            PluginEvent::Preview(job) => self.worker.call(|| self.prefs.preview(self.lua, job)),
            PluginEvent::Click { owner, node, path } => self
                .worker
                .call(|| self.publications.click(&owner, &node, &path)),
            PluginEvent::AlertEnded(id, revision, reason) => self
                .worker
                .call(|| self.publications.ended(&id, revision, reason)),
            PluginEvent::Unload => Flow::Break(()),
        })
    }
}

fn install_log(lua: &Lua, island: &Table, state: &Arc<GenerationState>) -> mlua::Result<()> {
    let log = lua.create_table()?;
    let tostring: Function = lua.globals().get("tostring")?;
    for (level, name) in ["debug", "info", "warn", "error"].into_iter().enumerate() {
        let state = state.clone();
        let tostring = tostring.clone();
        let f = lua.create_function(move |_, args: MultiValue| {
            let mut parts = Vec::with_capacity(args.len());
            for arg in args {
                parts.push(tostring.call::<mlua::LuaString>(arg)?.to_string_lossy());
            }
            native::write_log(&state, level as i32, &parts.join("\t"));
            Ok(())
        })?;
        if name == "info" {
            lua.globals().set("print", &f)?;
        }
        log.set(name, f)?;
    }
    island.set("log", log)
}
