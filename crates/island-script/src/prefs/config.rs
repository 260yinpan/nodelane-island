use super::{ConfigWriter, PageSlot};
use crate::{
    GenerationState, PluginSpec,
    discovery::{settings_table, settings_value},
};
use mlua::{Error, Lua, Result, Table, Value};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::{Arc, Weak},
};

fn check_open(slot: &Weak<PageSlot>) -> Result<Arc<GenerationState>> {
    slot.upgrade()
        .and_then(|s| s.open_generation())
        .ok_or_else(|| Error::runtime("preference session is closed"))
}

pub(super) fn context(
    lua: &Lua,
    island: &Table,
    session: &Table,
    slot: &Arc<PageSlot>,
    spec: &Rc<RefCell<PluginSpec>>,
    writer: Option<&Arc<ConfigWriter>>,
) -> Result<Table> {
    let ctx = lua.create_table()?;
    ctx.raw_set("session", session)?;
    let settings = settings_table(lua, &spec.borrow().settings)?;
    ctx.raw_set("settings", &settings)?;
    ctx.raw_set("secrets", island.raw_get::<Value>("secrets")?)?;
    let config = lua.create_table()?;
    let get_slot = Arc::downgrade(slot);
    let get_spec = spec.clone();
    config.raw_set(
        "get",
        lua.create_function(move |lua, key: String| {
            check_open(&get_slot)?;
            let effective = get_spec.borrow().settings.get(&key).cloned();
            effective
                .as_ref()
                .map(|v| settings_value(lua, v))
                .transpose()
        })?,
    )?;
    for (name, reset) in [("set", false), ("reset", true)] {
        let slot = Arc::downgrade(slot);
        let spec = spec.clone();
        let writer = writer.cloned();
        let settings = settings.clone();
        config.raw_set(
            name,
            lua.create_function(move |lua, (key, value): (String, Value)| {
                check_open(&slot)?;
                let writer = writer
                    .as_ref()
                    .ok_or_else(|| Error::runtime("configuration writeback is unavailable"))?;
                let intent = if reset {
                    None
                } else {
                    let effective = spec.borrow().settings.get(&key).cloned();
                    Some(to_toml(lua, value, effective.as_ref(), &mut Vec::new())?)
                };
                let generation = check_open(&slot)?;
                let effective = generation
                    .waiting_for_space(|| writer(&spec.borrow(), &key, intent))
                    .map_err(Error::runtime)?;
                let value = settings_value(lua, &effective)?;
                spec.borrow_mut().settings.insert(key.clone(), effective);
                settings.raw_set(key, &value)?;
                Ok(value)
            })?,
        )?;
    }
    ctx.raw_set("config", config)?;
    Ok(ctx)
}

/// Empty Lua tables and integral Lua numbers need the existing TOML type to round-trip.
fn to_toml(
    lua: &Lua,
    value: Value,
    hint: Option<&toml::Value>,
    ancestors: &mut Vec<Table>,
) -> Result<toml::Value> {
    use toml::Value as Toml;
    match value {
        Value::Boolean(b) => Ok(Toml::Boolean(b)),
        Value::Integer(i) if matches!(hint, Some(Toml::Float(_))) => Ok(Toml::Float(i as f64)),
        Value::Integer(i) => Ok(Toml::Integer(i)),
        Value::Number(n) => Ok(Toml::Float(n)),
        Value::String(s) => {
            let s = s.to_str()?;
            if matches!(hint, Some(Toml::Datetime(_)))
                && let Ok(date) = s.parse()
            {
                Ok(Toml::Datetime(date))
            } else {
                Ok(Toml::String(s.to_owned()))
            }
        }
        Value::Other(_) => {
            // settings_value uses LuaJIT int64_t for TOML integers outside f64 precision.
            let exact: Option<String> = lua
                .load(
                    r#"
                local v = ...
                local ffi = require "ffi"
                if ffi.istype("int64_t", v) or ffi.istype("uint64_t", v) then
                    return tostring(v)
                end
            "#,
                )
                .call(value)?;
            exact
                .as_deref()
                .and_then(|s| s.trim_end_matches(['U', 'L']).parse().ok())
                .map(Toml::Integer)
                .ok_or_else(|| Error::runtime("expected an exact TOML integer"))
        }
        Value::Table(t) => {
            if ancestors.iter().any(|a| a.to_pointer() == t.to_pointer()) {
                return Err(Error::runtime("cyclic configuration value"));
            }
            ancestors.push(t.clone());
            let mut fields = toml::Table::new();
            let mut items = BTreeMap::new();
            t.for_each(|key: Value, value| {
                match key {
                    Value::String(s) if items.is_empty() => {
                        let key = s.to_str()?;
                        let child = hint.and_then(|h| h.get(&*key));
                        fields.insert(key.to_owned(), to_toml(lua, value, child, ancestors)?);
                    }
                    Value::Integer(i) if i > 0 && fields.is_empty() => {
                        let child = hint.and_then(|h| h.get(i as usize - 1));
                        items.insert(i, to_toml(lua, value, child, ancestors)?);
                    }
                    _ => {
                        return Err(Error::runtime(
                            "expected a string-keyed table or a dense array",
                        ));
                    }
                }
                Ok(())
            })?;
            ancestors.pop();
            if items.is_empty() && (!fields.is_empty() || !matches!(hint, Some(Toml::Array(_)))) {
                Ok(Toml::Table(fields))
            } else if items.keys().copied().eq(1..=items.len() as i64) {
                Ok(Toml::Array(items.into_values().collect()))
            } else {
                Err(Error::runtime("configuration arrays must be dense"))
            }
        }
        _ => Err(Error::runtime("expected a TOML configuration value")),
    }
}
