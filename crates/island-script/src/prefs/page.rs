//! Interpret the curated vocabulary. Only core values and action keys leave the VM.
mod input;

use super::preview_views;
use input::{bounds, finite, number};
use island_core::prefs::*;
use mlua::{AnyUserData, Error, FromLua, Function, Lua, Result, Table, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicU64, Ordering},
};

// Options and child nodes live in Lua user values, so cycles involving closures are collectable.
struct Element(&'static str);

pub(super) fn constructors(lua: &Lua) -> Result<Table> {
    let p = lua.create_table()?;
    for name in [
        "page",
        "section",
        "row",
        "subview",
        "empty",
        "summary_strip",
        "meter",
        "badge",
        "callout",
        "island_preview",
        "collection",
        "entity_item",
        "template_picker",
        "setting",
        "settings_section",
        "action",
        "secret",
        "range_pair",
        "toggle",
        "slider",
        "number",
        "select",
        "text",
        "tags",
        "color",
    ] {
        p.raw_set(
            name,
            lua.create_function(move |lua, options: Table| {
                let node = lua.create_any_userdata(Element(name))?;
                node.set_user_value(options)?;
                Ok(node)
            })?,
        )?;
    }
    Ok(p)
}

fn options(node: AnyUserData, kind: &str) -> Result<Table> {
    if node.borrow::<Element>()?.0 != kind {
        return Err(Error::runtime(format!("expected p.{kind}")));
    }
    node.user_value()
}

fn list<T: FromLua, R>(t: &Table, key: &str, read: impl FnMut(T) -> Result<R>) -> Result<Vec<R>> {
    match t.raw_get::<Option<Table>>(key)? {
        Some(array) => read_array(array, read),
        None => Ok(Vec::new()),
    }
}

pub(super) fn read_array<T: FromLua, R>(
    array: Table,
    mut read: impl FnMut(T) -> Result<R>,
) -> Result<Vec<R>> {
    let len = array.raw_len();
    let mut count = 0;
    array.for_each(|k: Value, _: Value| {
        if !matches!(k, Value::Integer(i) if i > 0 && i as usize <= len) {
            return Err(Error::runtime("expected a dense array"));
        }
        count += 1;
        Ok(())
    })?;
    if count != len {
        return Err(Error::runtime("expected a dense array"));
    }
    (1..=len).map(|i| read(array.raw_get(i)?)).collect()
}

fn flag(t: &Table, key: &str) -> Result<Option<bool>> {
    match t.raw_get::<Value>(key)? {
        Value::Boolean(b) => Ok(Some(b)),
        Value::Nil => Ok(None),
        _ => Err(Error::runtime(format!("{key} must be boolean"))),
    }
}

fn id(t: &Table, key: &str) -> Result<String> {
    let value: String = t.raw_get(key)?;
    if value.trim().is_empty() {
        return Err(Error::runtime(format!("empty {key}")));
    }
    Ok(value)
}

fn distinct<'a>(ids: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut seen = HashSet::new();
    for id in ids {
        if !seen.insert(id) {
            return Err(Error::runtime(format!("duplicate id: {id}")));
        }
    }
    Ok(())
}

fn tone(t: &Table, key: &str) -> Result<PrefsTone> {
    Ok(match t.raw_get::<Option<String>>(key)?.as_deref() {
        None | Some("neutral") => PrefsTone::Neutral,
        Some("accent") => PrefsTone::Accent,
        Some("positive") => PrefsTone::Positive,
        Some("warning") => PrefsTone::Warning,
        Some("destructive") => PrefsTone::Destructive,
        _ => return Err(Error::runtime("unknown preference tone")),
    })
}

fn icon(t: &Table) -> Result<Option<SymbolId>> {
    t.raw_get::<Option<String>>("icon")?
        .as_deref()
        .map(crate::ui::symbol)
        .transpose()
}

fn badge(t: Table) -> Result<Badge> {
    Ok(Badge {
        text: t.raw_get("text")?,
        tone: tone(&t, "tone")?,
        icon: icon(&t)?,
    })
}

fn meter(t: Table) -> Result<Meter> {
    let value = number(&t, "value")?;
    let max = t
        .raw_get::<Option<Value>>("max")?
        .map(finite)
        .transpose()?
        .unwrap_or(1.);
    let markers = list(&t, "markers", finite)?;
    if max <= 0.
        || !(0. ..=max).contains(&value)
        || markers.iter().any(|m| !(0. ..=max).contains(m))
    {
        return Err(Error::runtime(
            "meter requires max > 0 and value/markers within 0..max",
        ));
    }
    Ok(Meter {
        value,
        max,
        markers,
        text: t.raw_get("text")?,
        sub: t.raw_get("sub")?,
        tone: tone(&t, "tone")?,
    })
}

#[derive(Default)]
pub(super) struct Actions {
    pub callbacks: HashMap<ActionId, Option<Function>>,
    pub on_close: Option<ActionId>,
}

pub(super) fn snapshot(root: AnyUserData, named: Option<Table>) -> Result<(PrefsPage, Actions)> {
    let mut decoder = Decoder {
        named,
        actions: Actions::default(),
        ancestors: HashSet::default(),
    };
    let t = options(root, "page")?;
    let tabs = list(&t, "tabs", |tab: Table| {
        Ok(Subpage {
            id: id(&tab, "id")?,
            title: tab.raw_get("title")?,
            actions: decoder.actions(&tab, "actions")?,
            children: decoder.children(&tab)?,
        })
    })?;
    if !(1..=3).contains(&tabs.len()) {
        return Err(Error::runtime("p.page requires 1 to 3 business tabs"));
    }
    distinct(tabs.iter().map(|t| t.id.as_str()))?;
    let subview = t
        .raw_get::<Option<AnyUserData>>("subview")?
        .map(|v| {
            let t = options(v, "subview")?;
            let on_close = decoder.key(&t, "on_close")?;
            decoder.actions.on_close = Some(on_close.clone());
            Ok::<_, Error>(Subview {
                title: t.raw_get("title")?,
                on_close,
                children: decoder.children(&t)?,
                footer_actions: decoder.actions(&t, "footer_actions")?,
            })
        })
        .transpose()?;
    Ok((PrefsPage { tabs, subview }, decoder.actions))
}

struct Decoder {
    named: Option<Table>,
    actions: Actions,
    ancestors: HashSet<usize>,
}

enum Binding {
    Ordinary { enabled: bool },
    Secret,
}

impl Decoder {
    fn callback(&mut self, t: &Table, field: &str, enabled: bool) -> Result<Option<ActionId>> {
        self.bind(t, field, Binding::Ordinary { enabled })
    }

    fn bind(&mut self, t: &Table, field: &str, binding: Binding) -> Result<Option<ActionId>> {
        let enabled = !matches!(binding, Binding::Ordinary { enabled: false });
        let (key, function) = match t.raw_get::<Value>(field)? {
            Value::Nil => return Ok(None),
            Value::String(name) => {
                let name = name.to_str()?;
                let missing = || Error::runtime(format!("missing preference action {name}"));
                let named = self.named.as_ref().ok_or_else(missing)?;
                let function = named
                    .raw_get::<Option<Function>>(&*name)?
                    .ok_or_else(missing)?;
                let key = match binding {
                    Binding::Secret => ActionId::SecretNamed(name.to_owned()),
                    _ => ActionId::Named(name.to_owned()),
                };
                (key, function)
            }
            Value::Function(f) => {
                // 仅同页启用的取消按钮复用关闭动作。禁用按钮须有独立标记，不能覆盖返回入口。
                if enabled
                    && field == "on_click"
                    && let Some(close @ ActionId::Inline(_)) = &self.actions.on_close
                    && self.actions.callbacks[close].as_ref() == Some(&f)
                {
                    return Ok(Some(close.clone()));
                }
                static NEXT: AtomicU64 = AtomicU64::new(1);
                let id = NEXT
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                    .expect("exhausted all inline preference action keys");
                let key = match binding {
                    Binding::Secret => ActionId::SecretInline(id),
                    _ => ActionId::Inline(id),
                };
                (key, f)
            }
            _ => {
                return Err(Error::runtime(format!(
                    "{field} must be an action name or function"
                )));
            }
        };
        if enabled {
            self.actions.callbacks.insert(key.clone(), Some(function));
        } else if matches!(key, ActionId::Inline(_)) {
            // 保留本页禁用标记，与重建后已失效的内联动作区分。
            self.actions.callbacks.insert(key.clone(), None);
        }
        Ok(Some(key))
    }

    fn key(&mut self, t: &Table, field: &str) -> Result<ActionId> {
        self.callback(t, field, true)?
            .ok_or_else(|| Error::runtime(format!("missing {field}")))
    }

    fn action(&mut self, t: Table) -> Result<Action> {
        let disabled = flag(&t, "disabled")?.unwrap_or(false);
        let loading = flag(&t, "loading")?.unwrap_or(false);
        Ok(Action {
            label: t.raw_get("label")?,
            icon: icon(&t)?,
            style: match t.raw_get::<Option<String>>("style")?.as_deref() {
                Some("primary") => ActionStyle::Primary,
                None | Some("secondary") => ActionStyle::Secondary,
                Some("subtle") => ActionStyle::Subtle,
                Some("destructive") => ActionStyle::Destructive,
                _ => return Err(Error::runtime("unknown action style")),
            },
            disabled,
            loading,
            on_click: self
                .callback(&t, "on_click", !disabled && !loading)?
                .ok_or_else(|| Error::runtime("missing on_click"))?,
        })
    }

    fn actions(&mut self, t: &Table, key: &str) -> Result<Vec<Action>> {
        list(t, key, |v| self.action(options(v, "action")?))
    }

    fn optional_action(&mut self, t: &Table, key: &str) -> Result<Option<Action>> {
        t.raw_get::<Option<AnyUserData>>(key)?
            .map(|v| self.action(options(v, "action")?))
            .transpose()
    }

    fn empty(&mut self, t: Table) -> Result<Empty> {
        Ok(Empty {
            title: t.raw_get("title")?,
            description: t.raw_get("description")?,
            icon: crate::ui::symbol(&t.raw_get::<String>("icon")?)?,
            primary_action: self.optional_action(&t, "primary_action")?,
            quick_picks: self.actions(&t, "quick_picks")?,
        })
    }

    fn entity(&mut self, t: Table) -> Result<EntityItem> {
        Ok(EntityItem {
            id: id(&t, "id")?,
            title: t.raw_get("title")?,
            subtitle: t.raw_get("subtitle")?,
            icon: icon(&t)?,
            badges: list(&t, "badges", |v| badge(options(v, "badge")?))?,
            meter: t
                .raw_get::<Option<AnyUserData>>("meter")?
                .map(|v| meter(options(v, "meter")?))
                .transpose()?,
            status_tone: tone(&t, "status_tone")?,
            enabled: flag(&t, "enabled")?,
            on_toggle: self.callback(&t, "on_toggle", true)?,
            on_edit: self.callback(&t, "on_edit", true)?,
            on_delete: self.callback(&t, "on_delete", true)?,
            quick_actions: self.actions(&t, "quick_actions")?,
        })
    }

    fn children(&mut self, t: &Table) -> Result<Vec<PrefsNode>> {
        list(t, "children", |v| self.node(v))
    }

    fn node(&mut self, node: AnyUserData) -> Result<PrefsNode> {
        let ptr = node.to_pointer() as usize;
        if !self.ancestors.insert(ptr) {
            return Err(Error::runtime("cyclic preference page"));
        }
        let kind = node.borrow::<Element>()?.0;
        let t: Table = node.user_value()?;
        let result = match kind {
            "section" => PrefsNode::Section {
                title: t.raw_get("title")?,
                description: t.raw_get("description")?,
                collapsible: flag(&t, "collapsible")?.unwrap_or(false),
                actions: self.actions(&t, "actions")?,
                children: self.children(&t)?,
            },
            "row" => PrefsNode::Row {
                title: t.raw_get("title")?,
                description: t.raw_get("description")?,
                icon: icon(&t)?,
                badge: t
                    .raw_get::<Option<AnyUserData>>("badge")?
                    .map(|v| badge(options(v, "badge")?))
                    .transpose()?,
                modified: flag(&t, "modified")?.unwrap_or(false),
                on_reset: self.callback(&t, "on_reset", true)?,
                trailing: t
                    .raw_get::<Option<AnyUserData>>("trailing")?
                    .map(|v| self.node(v).map(Box::new))
                    .transpose()?,
            },
            "empty" => PrefsNode::Empty(self.empty(t)?),
            "summary_strip" => {
                let items = list(&t, "items", |item: Table| {
                    Ok(SummaryMetric {
                        label: item.raw_get("label")?,
                        value: item.raw_get("value")?,
                        sub: item.raw_get("sub")?,
                        tone: tone(&item, "tone")?,
                        icon: icon(&item)?,
                    })
                })?;
                if !(2..=4).contains(&items.len()) {
                    return Err(Error::runtime("p.summary_strip requires 2 to 4 metrics"));
                }
                PrefsNode::SummaryStrip(items)
            }
            "meter" => PrefsNode::Meter(meter(t)?),
            "badge" => PrefsNode::Badge(badge(t)?),
            "callout" => PrefsNode::Callout {
                title: t.raw_get("title")?,
                message: t.raw_get("message")?,
                tone: tone(&t, "tone")?,
                action: self.optional_action(&t, "action")?,
            },
            "island_preview" => PrefsNode::IslandPreview(preview_views(&t)?.into()),
            "collection" => {
                let items = list(&t, "items", |v| self.entity(options(v, "entity_item")?))?;
                distinct(items.iter().map(|i| i.id.as_str()))?;
                let reorderable = flag(&t, "reorderable")?.unwrap_or(false);
                let on_reorder = self.callback(&t, "on_reorder", reorderable)?;
                if reorderable && on_reorder.is_none() {
                    return Err(Error::runtime("reorderable collection requires on_reorder"));
                }
                PrefsNode::Collection {
                    items,
                    reorderable,
                    on_reorder,
                    empty: t
                        .raw_get::<Option<AnyUserData>>("empty")?
                        .map(|v| self.empty(options(v, "empty")?))
                        .transpose()?,
                }
            }
            "entity_item" => PrefsNode::EntityItem(Box::new(self.entity(t)?)),
            "template_picker" => {
                let items = list(&t, "items", |item: Table| {
                    Ok(PrefsTemplate {
                        id: id(&item, "id")?,
                        title: item.raw_get("title")?,
                        description: item.raw_get("description")?,
                        icon: icon(&item)?,
                    })
                })?;
                distinct(items.iter().map(|i| i.id.as_str()))?;
                PrefsNode::TemplatePicker {
                    items,
                    on_select: self.key(&t, "on_select")?,
                }
            }
            // 托管项失焦即写，嵌套在草稿内也会绕过保存与取消。
            "setting" | "settings_section" if self.actions.on_close.is_some() => {
                return Err(Error::runtime(
                    "managed Settings cannot be used in p.subview",
                ));
            }
            "setting" => PrefsNode::ManagedSetting {
                key: id(&t, "key")?,
            },
            "settings_section" => PrefsNode::ManagedSettingsSection {
                keys: t
                    .raw_get::<Option<Table>>("keys")?
                    .map(|keys| read_array(keys, Ok))
                    .transpose()?,
                title: t.raw_get("title")?,
            },
            "action" => PrefsNode::Action(self.action(t)?),
            "secret" => PrefsNode::SecretInput {
                label: t.raw_get("label")?,
                has_value: flag(&t, "has_value")?
                    .ok_or_else(|| Error::runtime("missing has_value"))?,
                masked_hint: t.raw_get("masked_hint")?,
                placeholder: t.raw_get("placeholder")?,
                on_change: self
                    .bind(&t, "on_change", Binding::Secret)?
                    .ok_or_else(|| Error::runtime("missing on_change"))?,
                on_clear: self.key(&t, "on_clear")?,
            },
            "range_pair" => {
                let low = number(&t, "low")?;
                let high = number(&t, "high")?;
                if low > high {
                    return Err(Error::runtime("range_pair requires low <= high"));
                }
                PrefsNode::RangePair {
                    low,
                    high,
                    bounds: bounds(&t, low, high)?,
                    on_change: self.key(&t, "on_change")?,
                    on_reset: self.callback(&t, "on_reset", true)?,
                }
            }
            "page" | "subview" => {
                return Err(Error::runtime(
                    "p.page and p.subview cannot be nested in children",
                ));
            }
            _ => PrefsNode::Input {
                label: t.raw_get("label")?,
                field: input::parse(kind, &t)?,
                on_change: self.key(&t, "on_change")?,
            },
        };
        self.ancestors.remove(&ptr);
        Ok(result)
    }
}
