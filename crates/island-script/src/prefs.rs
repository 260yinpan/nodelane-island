//! Layer 2 registration and execution on the plugin's message-pump thread.
mod channel;
mod config;
mod page;

pub(crate) use channel::{PageSlot, PreviewSlot, Selection};
pub use channel::{PendingPreview, PrefsCapabilities, PrefsSession, PrefsSessionId, PreviewJob};
pub use island_core::prefs::PrefsUpdate;

use crate::{
    GenerationState, PluginSpec,
    discovery::{setting_to_toml, settings_value},
    publication::merge,
    ui,
};
use island_core::{
    activity::InterruptionLevel,
    prefs::{ActionId, PrefsActionEvent, PreviewRequest, PreviewResponse, PreviewUnavailable},
};
use mlua::{AnyUserData, Error, Function, Lua, Result, Table, Value};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};

pub(crate) type ConfigWriter = dyn Fn(&PluginSpec, &str, Option<toml::Value>) -> std::result::Result<toml::Value, String>
    + Send
    + Sync;

pub(crate) struct Preferences {
    callbacks: Table,
    generation: Arc<GenerationState>,
    spec: Rc<RefCell<PluginSpec>>,
    writer: Option<Arc<ConfigWriter>>,
    mounted: RefCell<Option<Rc<Mounted>>>,
}

impl Preferences {
    pub fn install(
        lua: &Lua,
        island: &Table,
        generation: Arc<GenerationState>,
        spec: PluginSpec,
        writer: Option<Arc<ConfigWriter>>,
    ) -> Result<Self> {
        island.raw_set("prefs", page::constructors(lua)?)?;
        let callbacks = lua.create_table()?;
        let registry = callbacks.clone();
        let state = generation.clone();
        island.raw_set(
            "preferences",
            lua.create_function(move |_, spec: Table| {
                let mount: Function = spec.raw_get("mount")?;
                let preview: Option<Function> = spec.raw_get("preview")?;
                registry.raw_set("mount", mount)?;
                if let Some(f) = &preview {
                    registry.raw_set("preview", f)?;
                }
                state.inbox.register_prefs(true, preview.is_some());
                state.diagnostics.changed();
                Ok(())
            })?,
        )?;
        let registry = callbacks.clone();
        let state = generation.clone();
        island.raw_set(
            "preview",
            lua.create_function(move |_, f: Function| {
                registry.raw_set("preview", f)?;
                state.inbox.register_prefs(false, true);
                state.diagnostics.changed();
                Ok(())
            })?,
        )?;
        Ok(Self {
            callbacks,
            generation,
            spec: Rc::new(RefCell::new(spec)),
            writer,
            mounted: RefCell::default(),
        })
    }

    pub fn open(&self, lua: &Lua, island: &Table, id: PrefsSessionId) -> Result<()> {
        let Some(slot) = self.generation.inbox.selected(id) else {
            return Ok(());
        };
        if self
            .mounted
            .borrow()
            .as_ref()
            .is_some_and(|m| m.slot.id == id)
        {
            return Ok(());
        }
        let mount = || -> Result<Option<(Rc<Mounted>, Table)>> {
            if !slot.is_open() {
                return Ok(None);
            }
            let Some(mount) = self.callbacks.raw_get::<Option<Function>>("mount")? else {
                slot.publish(PrefsUpdate::NotImplemented);
                return Ok(None);
            };
            let session = lua.create_table()?;
            session.raw_set("state", lua.create_table()?)?;
            let binding = Rc::new(RefCell::new(std::rc::Weak::<Mounted>::new()));
            let target = binding.clone();
            let lease = Arc::downgrade(&slot);
            let set = lua.create_function(move |lua, (this, patch): (Table, Table)| {
                if !lease.upgrade().is_some_and(|s| s.is_open()) {
                    return Ok(());
                }
                let live = target.borrow().upgrade();
                if let Some(live) = live {
                    let old = live.session.raw_get("state")?;
                    live.render(merge(lua, &old, Some(&patch))?)
                } else {
                    // mount may seed state before returning its view.
                    let initial = this.raw_get("state")?;
                    this.raw_set("state", merge(lua, &initial, Some(&patch))?)
                }
            })?;
            session.raw_set("set", set)?;
            let ctx = config::context(
                lua,
                island,
                &session,
                &slot,
                &self.spec,
                self.writer.as_ref(),
            )?;
            let settings = ctx.raw_get("settings")?;
            let definition: Table = mount.call(ctx)?;
            let initial: Table = session.raw_get("state")?;
            let state = match definition.raw_get::<Option<Table>>("state")? {
                Some(base) => merge(lua, &base, Some(&initial))?,
                None => initial,
            };
            // Even a failed first view can retry from the state supplied by mount.
            session.raw_set("state", &state)?;
            let live = Rc::new(Mounted {
                slot: slot.clone(),
                view: definition.raw_get("view")?,
                definition,
                session,
                settings,
                actions: RefCell::default(),
                rendering: Cell::new(false),
            });
            binding.replace(Rc::downgrade(&live));
            Ok(Some((live, state)))
        };
        if let Some((live, state)) =
            mount().inspect_err(|e| slot.publish(PrefsUpdate::Failed(e.to_string())))?
        {
            *self.mounted.borrow_mut() = Some(live.clone());
            live.render(state)?;
        }
        Ok(())
    }

    pub fn close_revoked(&self) -> Result<()> {
        if self
            .mounted
            .borrow()
            .as_ref()
            .is_some_and(|m| !m.slot.is_open())
        {
            self.close()?;
        }
        Ok(())
    }

    pub fn close(&self) -> Result<()> {
        let old = self.mounted.borrow_mut().take();
        if let Some(old) = old {
            old.actions.borrow_mut().clear();
            let result = old
                .definition
                .raw_get::<Option<Function>>("close")
                .and_then(|close| close.map(|f| f.call::<()>(old.session.clone())).transpose());
            old.session.raw_set("state", Value::Nil)?;
            old.settings.clear()?;
            result?;
        }
        Ok(())
    }

    pub fn settings(&self, settings: toml::Table, merged: &Table) -> Result<()> {
        self.spec.borrow_mut().settings = settings;
        let live = self.mounted.borrow().clone();
        if let Some(live) = live.filter(|m| m.slot.is_open()) {
            live.settings.clear()?;
            merged.for_each(|key: Value, value: Value| live.settings.raw_set(key, value))?;
        }
        Ok(())
    }

    pub fn refresh(&self) -> Result<()> {
        let live = self.mounted.borrow().clone();
        if let Some(live) = live.filter(|m| m.slot.is_open()) {
            live.render(live.session.raw_get("state")?)?;
        }
        Ok(())
    }

    pub fn action(&self, lua: &Lua, id: PrefsSessionId, event: PrefsActionEvent) -> Result<()> {
        let live = self.mounted.borrow().clone();
        let Some(live) = live.filter(|m| m.slot.id == id && m.slot.is_open()) else {
            return Ok(());
        };
        let callback = live.actions.borrow().get(&event.id).cloned();
        if let Some(callback) = callback {
            let payload = event
                .payload
                .as_ref()
                .map(|v| settings_value(lua, &setting_to_toml(v).map_err(Error::external)?))
                .transpose()?;
            callback
                .call::<()>((payload, live.session.clone()))
                .inspect_err(|e| live.slot.publish(PrefsUpdate::Failed(e.to_string())))?;
        }
        Ok(())
    }

    pub fn preview(&self, lua: &Lua, job: PreviewJob) -> Result<()> {
        if !job.try_start() {
            return Ok(());
        }
        let render = || -> Result<Option<PreviewResponse>> {
            let Some(preview) = self.callbacks.raw_get::<Option<Function>>("preview")? else {
                return Ok(None);
            };
            let request = lua.create_table()?;
            match &job.request {
                PreviewRequest::Activity { channel } => {
                    request.raw_set("kind", "activity")?;
                    request.raw_set("channel", channel.as_str())?;
                }
                PreviewRequest::Alert { channel, level } => {
                    request.raw_set("kind", "alert")?;
                    request.raw_set("channel", channel.as_str())?;
                    request.raw_set(
                        "level",
                        match level {
                            InterruptionLevel::Peek => "peek",
                            InterruptionLevel::Banner => "banner",
                            InterruptionLevel::Prominent => "prominent",
                        },
                    )?;
                }
            }
            preview
                .call::<Option<Table>>(request)?
                .map(|t| preview_views(&t))
                .transpose()
        };
        match render() {
            Ok(result) => job.complete(result.ok_or(PreviewUnavailable::NotImplemented)),
            Err(e) => {
                job.complete(Err(PreviewUnavailable::Failed(e.to_string())));
                return Err(e);
            }
        }
        Ok(())
    }
}

/// Both preview surfaces use the Activity converter, including decoded images and all Slots.
fn preview_views(t: &Table) -> Result<PreviewResponse> {
    let (views, _buttons) = ui::views(t.raw_get("view")?)?;
    if [
        &views.compact_leading,
        &views.compact_trailing,
        &views.minimal,
        &views.expanded.leading,
        &views.expanded.center,
        &views.expanded.trailing,
        &views.expanded.bottom,
    ]
    .into_iter()
    .all(Option::is_none)
    {
        return Err(Error::runtime(
            "preview requires an island.ui View in at least one Slot",
        ));
    }
    let accent = t
        .raw_get::<Option<String>>("accent")?
        .as_deref()
        .map(rgb)
        .transpose()?;
    Ok(PreviewResponse { views, accent })
}

fn rgb(s: &str) -> Result<island_core::view::Color> {
    if s.len() != 7 {
        return Err(Error::runtime("expected a #RRGGBB color"));
    }
    ui::color(s)
}

struct Mounted {
    slot: Arc<PageSlot>,
    view: Function,
    session: Table,
    definition: Table,
    settings: Table,
    actions: RefCell<HashMap<ActionId, Function>>,
    rendering: Cell<bool>,
}

impl Mounted {
    fn render(&self, state: Table) -> Result<()> {
        if !self.slot.is_open() {
            return Ok(());
        }
        let previous: Table = self.session.raw_get("state")?;
        if self.rendering.replace(true) {
            return Err(Error::runtime("session:set cannot be called by view"));
        }
        let render = || {
            self.session.raw_set("state", &state)?;
            let root: AnyUserData = self.view.call((state, &self.session))?;
            page::snapshot(root, self.definition.raw_get("actions")?)
        };
        let result = render();
        self.rendering.set(false);
        match result {
            Ok((page, actions)) => {
                self.actions.replace(actions);
                self.slot.publish(PrefsUpdate::Page(Arc::new(page)));
                Ok(())
            }
            Err(e) => {
                self.session.raw_set("state", previous)?;
                self.slot.publish(PrefsUpdate::Failed(e.to_string()));
                Err(e)
            }
        }
    }
}
