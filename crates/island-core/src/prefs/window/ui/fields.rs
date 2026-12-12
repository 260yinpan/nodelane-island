//! 两层偏好共用宿主控件、原生 EDIT 草稿和校验；动态输入只向原会话投递动作。
mod numeric;
mod page;
mod settings;

use super::*;
use crate::prefs::{
    Action as Button, ActionId, Badge, Empty, EntityItem, Meter, Number, PrefsActionEvent,
    PrefsInput, PrefsNode, PrefsTag, SelectOption, SelectStyle, SelectValue, SettingSpec,
    SettingType, SettingValue as Value, TagItemType,
};
use numeric::{Scale, number, parse_number};
use std::{collections::HashSet, sync::Weak};

#[derive(Default)]
pub(super) struct State {
    collapsed: HashSet<u64>,
    dropdown: Option<u64>,
    number_tags: HashSet<u64>,
    previews: HashMap<u64, Presentation>,
    preview_page: Weak<PrefsPage>,
    views: HashMap<u64, Arc<PreviewResponse>>,
    settings: HashMap<String, Pending>,
    inputs: HashMap<u64, Value>,
    service_error: Option<Arc<str>>,
    session_error: Option<Arc<str>>,
    errors: HashMap<u64, String>,
    sliding: Option<(u64, Scale)>,
    moving: Option<Moving>,
}

// 绘制早于命令派发；防抖期间还可能只收到部分中间值。待确认层与可撤销的 EDIT 草稿分开。
struct Pending {
    earlier: Vec<Value>,
    latest: Value,
}

impl State {
    pub(super) fn cancel_drag(&mut self) {
        self.sliding = None;
        self.moving = None;
    }

    fn reconcile(&mut self, snapshot: &Snapshot, plugin: &Plugin) {
        // 一条横幅跨帧只处理一次；重试又失败时，即使没有中间清空帧，也能识别新事件。
        fn new_failure(seen: &mut Option<Arc<str>>, next: Option<&Arc<str>>) -> bool {
            if let (Some(old), Some(new)) = (seen.as_ref(), next)
                && Arc::ptr_eq(old, new)
            {
                return false;
            }
            *seen = next.cloned();
            next.is_some()
        }
        let failed = new_failure(&mut self.service_error, snapshot.error.as_ref());
        let rejected = new_failure(
            &mut self.session_error,
            snapshot.session.as_ref().and_then(|s| s.error.as_ref()),
        );
        if snapshot.config_error.is_some() || failed {
            self.settings.clear();
            self.inputs.clear();
            self.cancel_drag();
            return;
        }
        if rejected {
            self.inputs.clear();
        }
        self.settings.retain(|key, pending| {
            let Some(current) = plugin.settings.get(key) else {
                return false;
            };
            if current == &pending.latest {
                return false;
            }
            // 与任何在途值都不同的是外改；交还快照，尚在输入的草稿由公共 EDIT 展示「采用」。
            let Some(index) = pending.earlier.iter().position(|v| v == current) else {
                return false;
            };
            pending.earlier.drain(..index);
            true
        });
    }

    fn submitted(&mut self, snapshot: &Snapshot, b: &Binding, value: Option<&Value>) {
        if let Some((plugin, key)) = b.source.managed(snapshot) {
            let Some(spec) = plugin.schema.get(key) else {
                return;
            };
            if matches!(
                spec.kind,
                SettingType::SecretRef { .. } | SettingType::Custom
            ) {
                return;
            }
            let next = value.unwrap_or(&spec.default);
            let current = plugin.settings.get(key).unwrap_or(&spec.default);
            if let Some(pending) = self.settings.get_mut(key) {
                if next != &pending.latest {
                    pending
                        .earlier
                        .push(std::mem::replace(&mut pending.latest, next.clone()));
                }
            } else if next != current {
                self.settings.insert(
                    key.into(),
                    Pending {
                        earlier: vec![current.clone()],
                        latest: next.clone(),
                    },
                );
            }
        } else if let Some(value) = value {
            self.inputs.insert(b.id, value.clone());
        } else {
            self.inputs.remove(&b.id);
        }
    }

    fn pending(&self, b: &Binding) -> Option<&Value> {
        match &b.source {
            Source::Managed(_, key, _) => self.settings.get(key).map(|p| &p.latest),
            Source::Callback(..) => self.inputs.get(&b.id),
        }
    }

    fn scale(&self, b: &Binding, mut scale: Scale) -> Scale {
        match self.pending(b) {
            Some(Value::Table(pair)) => {
                if let (Some(low), Some(high)) = (
                    pair.get("low").and_then(Value::as_number),
                    pair.get("high").and_then(Value::as_number),
                ) {
                    scale.low = low;
                    scale.high = Some(high);
                }
            }
            Some(v) if let Some(n) = v.as_number() => scale.low = n,
            _ => {}
        }
        scale
    }
}

#[derive(Clone)]
enum Source {
    Managed(Arc<str>, String, Option<String>),
    Callback(u64, ActionId),
}

impl Source {
    fn managed<'a>(&'a self, snapshot: &'a Snapshot) -> Option<(&'a Plugin, &'a str)> {
        let Self::Managed(id, key, _) = self else {
            return None;
        };
        let plugin = snapshot.plugins.iter().find(|p| p.id == *id)?;
        Some((plugin, key))
    }

    fn command(self, value: Option<Value>) -> Command {
        match self {
            Self::Managed(plugin, key, _) => Command::Setting { plugin, key, value },
            Self::Callback(session, id) => Command::Action {
                session,
                event: PrefsActionEvent { id, payload: value },
            },
        }
    }

    fn secret(self, value: Option<String>) -> Command {
        match self {
            Self::Managed(plugin, key, slot) => Command::Secret {
                plugin,
                key,
                value,
                // WatchSet 通知尚在路上时，后台也须能辨别窗口实际显示的是哪一个槽。
                expected_slot: slot.expect("仅解析出有效槽名后才绑定凭据输入框"),
            },
            source => source.command(value.map(Value::String)),
        }
    }

    fn validate(
        &self,
        snapshot: &Snapshot,
        state: &State,
        value: Option<&Value>,
    ) -> Result<(), String> {
        let Self::Managed(..) = self else {
            return Ok(());
        };
        let (plugin, key) = self.managed(snapshot).ok_or("插件已卸载")?;
        let spec = plugin.schema.get(key).ok_or("设置声明已更改")?;
        let value = value.unwrap_or(&spec.default);
        if let Err(e) = spec.validate_value(key, value) {
            return Err(match &spec.kind {
                SettingType::Tags { max_items, .. } if e.reason == "tags exceed max_items" => {
                    format!("最多可添加 {} 项", max_items.unwrap_or_default())
                }
                SettingType::Tags { .. } if e.reason == "duplicate tag" => "标签已存在".into(),
                SettingType::Tags { .. } => "请检查标签的类型和数值范围".into(),
                SettingType::Text {
                    max_length: Some(max),
                    ..
                } if e.reason == "text exceeds max_length" => {
                    format!("最多可输入 {max} 个字符")
                }
                SettingType::Text { .. } => "输入格式不符".into(),
                SettingType::Color { .. } => "请输入 #RRGGBB 颜色值".into(),
                _ => e.reason,
            });
        }
        if matches!(spec.kind, SettingType::Number(_) | SettingType::Slider(_))
            && plugin.schema.related_keys(key).len() > 1
        {
            // 单项复原也可能与另一端的用户覆盖冲突，不能连带覆盖其他键。
            let mut proposed = plugin.settings.clone();
            for (name, pending) in &state.settings {
                proposed.insert(name.clone(), pending.latest.clone());
            }
            proposed.insert(key.into(), value.clone());
            if let Err(e) = plugin.schema.validate(&proposed) {
                let Some(other) = e.related else {
                    return Err(e.reason);
                };
                let label = |k: &str| {
                    plugin
                        .schema
                        .get(k)
                        .map_or_else(|| k.to_owned(), |s| s.label.clone())
                };
                let rule = if e.field == "lte" {
                    "不能高于"
                } else {
                    "不能低于"
                };
                return Err(format!("{}{}{}", label(&e.key), rule, label(&other)));
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
struct Binding {
    id: u64,
    source: Source,
}

impl Binding {
    fn set(&self, value: Value) -> Act {
        Change::Set(self.clone(), Some(value)).act()
    }
}

#[derive(Clone)]
enum Entry {
    Text,
    Color,
    Number(Scale, bool),
    Tag(Arc<[Value]>, TagItemType),
    Secret,
}

impl Entry {
    fn parse(self, text: String) -> Result<Value, String> {
        match self {
            Self::Number(scale, upper) => scale.edit(&text, upper),
            Self::Color if color(&text).is_none() => Err("请输入 #RRGGBB 颜色值".into()),
            Self::Tag(values, item_type) => {
                let item = match item_type {
                    TagItemType::Int => {
                        Value::Integer(text.trim().parse().map_err(|_| "请输入整数")?)
                    }
                    TagItemType::Float => numeric::value(parse_number(&text)?),
                    TagItemType::String => Value::String(text),
                };
                let mut items = values.to_vec();
                items.push(item);
                Ok(Value::Array(items))
            }
            Self::Secret => unreachable!("凭据只经一次性提交路径传递"),
            Self::Text | Self::Color => Ok(Value::String(text)),
        }
    }
}

fn color(s: &str) -> Option<Color> {
    let hex = s.strip_prefix('#')?;
    if hex.len() != 6 || !hex.as_bytes().iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok().map(Color::rgb)
}

fn hex(c: Color) -> String {
    format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b)
}

struct Moving {
    id: u64,
    from: usize,
    to: usize,
    dx: f32,
    dy: f32,
}

#[derive(Clone)]
pub(super) struct Action(Change);

impl Action {
    pub(super) fn allowed(&self, locked: bool) -> bool {
        !locked || matches!(self.0, Change::Fold | Change::Preview(..))
    }

    pub(super) fn inline_session(&self) -> Option<u64> {
        let binding = match &self.0 {
            Change::Set(b, _)
            | Change::ClearSecret(b)
            | Change::Slide(b, _)
            | Change::Step(b, ..)
            | Change::Remove(b, ..)
            | Change::Reorder(b, ..) => b,
            _ => return None,
        };
        match binding.source {
            Source::Callback(session, ActionId::Inline(_)) => Some(session),
            _ => None,
        }
    }
}

#[derive(Clone)]
enum Change {
    Fold,
    Dropdown,
    NumberTags(u64, bool),
    Preview(u64, Presentation),
    Set(Binding, Option<Value>),
    ClearSecret(Binding),
    Edit(Binding, Entry),
    Slide(Binding, Scale),
    Step(Binding, Scale, i64),
    Remove(Binding, usize, Arc<[Value]>),
    Reorder(Binding, usize, Arc<[(Rect, Value)]>),
}

impl Change {
    fn act(self) -> Act {
        Act::Field(Action(self))
    }
}

impl Ui {
    pub(super) fn field_dismiss(&mut self, hit: Option<u64>) {
        if hit != self.fields.dropdown {
            self.fields.dropdown = None;
        }
    }

    pub(super) fn field_escape(&mut self, snapshot: &Snapshot) -> bool {
        if self.fields.dropdown.take().is_some() {
            return true;
        }
        if let Some(s) = &snapshot.session
            && self.selected.as_ref() == Some(&s.plugin)
            && let Some(sub) = s.page.as_ref().and_then(|p| p.subview.as_ref())
        {
            self.send(Source::Callback(s.id, sub.on_close.clone()).command(None));
            return true;
        }
        false
    }

    pub(super) fn field(&mut self, snapshot: &Snapshot, hit: u64, action: Action, event: Event) {
        if !action.allowed(self.locked) {
            // 外改可能在拖动期间进入写保护，释放捕获后不得残留旧位置。
            self.fields.cancel_drag();
            return;
        }
        match (action.0, event) {
            (Change::Fold, Event::Click) => {
                let was_closed = self.fields.collapsed.remove(&hit);
                if !was_closed {
                    self.fields.collapsed.insert(hit);
                }
            }
            (Change::Dropdown, Event::Click) => {
                self.fields.dropdown = (self.fields.dropdown != Some(hit)).then_some(hit);
            }
            (Change::NumberTags(key, enabled), Event::Click) => {
                if enabled {
                    self.fields.number_tags.insert(key);
                } else {
                    self.fields.number_tags.remove(&key);
                }
            }
            (Change::Preview(key, presentation), Event::Click) => {
                self.fields.previews.insert(key, presentation);
            }
            (Change::Set(binding, value), Event::Click) => {
                if self.fields.dropdown == Some(binding.id) {
                    self.focus = Some(binding.id);
                }
                self.fields.dropdown = None;
                self.submit(snapshot, binding, value, hit);
            }
            (Change::ClearSecret(b), Event::Click) => {
                self.fields.errors.remove(&b.id);
                self.clear_edit(b.id);
                self.send(b.source.secret(None));
            }
            (Change::Edit(b, _), Event::Cancel) => {
                self.fields.errors.remove(&b.id);
            }
            (Change::Edit(b, entry), event) => {
                self.edit_field(snapshot, hit, b, entry, event);
            }
            (Change::Step(b, scale, delta), Event::Click) => {
                // 同一批消息内能先失焦提交，再点步进键，不能使用上帧预先算好的结果。
                let scale = self.fields.scale(&b, scale);
                let next = scale.step(delta, false, &b.source, snapshot, &self.fields);
                if next.low != scale.low {
                    self.submit(snapshot, b, Some(next.payload()), hit);
                }
            }
            (Change::Slide(_, scale), event) => {
                // 拖动使用按下时的游标和量程，回调却必须属于当前页；条件隐藏后不再投递。
                let Some(Hit {
                    act: Act::Field(Action(Change::Slide(b, _))),
                    ..
                }) = self.hits.iter().find(|h| h.id == hit)
                else {
                    self.fields.sliding = None;
                    return;
                };
                let b = b.clone();
                let (next, done) = match event {
                    Event::Drag {
                        start,
                        at,
                        rect,
                        done,
                    } => {
                        let fraction = |x: f32| (x - rect.x) / rect.width.max(1.);
                        (
                            scale.drag(
                                fraction(start.0),
                                fraction(at.0),
                                &b.source,
                                snapshot,
                                &self.fields,
                            ),
                            done,
                        )
                    }
                    Event::Key { vk, modifiers } => {
                        let delta = if matches!(vk, 0x25 | 0x28) { -1 } else { 1 };
                        (
                            self.fields.scale(&b, scale).step(
                                delta,
                                modifiers & 4 != 0,
                                &b.source,
                                snapshot,
                                &self.fields,
                            ),
                            true,
                        )
                    }
                    Event::Cancel => {
                        self.fields.sliding = None;
                        return;
                    }
                    _ => return,
                };
                let previous = self.fields.sliding.take().filter(|(key, _)| *key == b.id);
                self.fields.sliding = (!done).then_some((b.id, next));
                // 未监听 settings 的插件只在松手时热重载。内联回调随页面重建失效，也只提交终值。
                let live = match &b.source {
                    Source::Managed(..) => b
                        .source
                        .managed(snapshot)
                        .is_some_and(|(p, _)| p.listens_to_settings),
                    Source::Callback(_, change) => matches!(change, ActionId::Named(_)),
                };
                let last = previous
                    .filter(|_| live)
                    .map_or_else(|| self.fields.scale(&b, scale), |(_, v)| v);
                if (done || live) && (last.low != next.low || last.high != next.high) {
                    self.submit(snapshot, b, Some(next.payload()), hit);
                }
            }
            (Change::Reorder(_, from, slots), event) => {
                // 同一会话可能在拖动中重建页面。沿用旧序列做定位，但只调用当前回调；
                // 外改已换掉列表时放弃这次拖动，不能用旧数组覆盖新数据。
                self.fields.moving = None;
                let Some(Hit {
                    act: Act::Field(Action(Change::Reorder(b, _, current))),
                    ..
                }) = self.hits.iter().find(|h| h.id == hit)
                else {
                    return;
                };
                // 按下抓手导致失焦追加时，仍按初始几何定位；其余外部重排会使旧槽位失效。
                let appended = matches!(self.fields.pending(b), Some(Value::Array(items))
                    if items.len() > slots.len() && items.iter().eq(current.iter().map(|s| &s.1)));
                if !Arc::ptr_eq(&slots, current)
                    && !appended
                    && !slots.iter().map(|s| &s.1).eq(current.iter().map(|s| &s.1))
                {
                    return;
                }
                self.reorder_field(snapshot, b.clone(), from, &slots, event);
            }
            (Change::Remove(b, index, items), Event::Click) => {
                // 按下删除键触发标签输入框失焦，保留该次新增项；列表已重排则旧下标失效。
                let mut items = match self.fields.pending(&b) {
                    Some(Value::Array(latest)) if latest.get(index) == items.get(index) => {
                        latest.clone()
                    }
                    Some(Value::Array(_)) => return,
                    _ => items.to_vec(),
                };
                items.remove(index);
                self.submit(snapshot, b, Some(Value::Array(items)), hit);
            }
            _ => {}
        }
    }

    fn edit_field(
        &mut self,
        snapshot: &Snapshot,
        hit: u64,
        b: Binding,
        entry: Entry,
        event: Event,
    ) {
        let commit = matches!(event, Event::Commit(_));
        let (Event::Change(text) | Event::Commit(text)) = event else {
            return;
        };
        if matches!(entry, Entry::Secret) {
            if !commit {
                return;
            }
            self.fields.errors.remove(&b.id);
            // 空密码框失焦不能清掉已保存凭据；只接受用户显式点击「清除」。
            if !text.is_empty() {
                if text.len() > 2560 {
                    self.fields
                        .errors
                        .insert(b.id, "凭据不能超过 2560 字节".into());
                    return;
                }
                self.send(b.source.secret(Some(text)));
            }
            self.clear_edit(hit);
            return;
        }
        if matches!(entry, Entry::Tag(..)) && text.is_empty() {
            self.fields.errors.remove(&b.id);
            if commit {
                self.clear_edit(hit)
            }
            return;
        }
        let entry = match entry {
            Entry::Number(scale, upper) => Entry::Number(self.fields.scale(&b, scale), upper),
            Entry::Tag(items, kind) => match self.fields.pending(&b) {
                Some(Value::Array(values)) => Entry::Tag(values.as_slice().into(), kind),
                _ => Entry::Tag(items, kind),
            },
            other => other,
        };
        match entry.parse(text) {
            Ok(v) if commit => self.submit(snapshot, b, Some(v), hit),
            result => {
                match result.and_then(|v| b.source.validate(snapshot, &self.fields, Some(&v))) {
                    Ok(()) => {
                        self.fields.errors.remove(&b.id);
                    }
                    Err(e) => {
                        self.fields.errors.insert(b.id, e);
                    }
                }
            }
        }
    }

    fn submit(&mut self, snapshot: &Snapshot, b: Binding, value: Option<Value>, hit: u64) {
        if let Err(error) = b.source.validate(snapshot, &self.fields, value.as_ref()) {
            self.fields.errors.insert(b.id, error);
            return;
        }
        self.fields.errors.remove(&b.id);
        self.fields.submitted(snapshot, &b, value.as_ref());
        self.clear_edit(hit);
        self.clear_edit(b.id);
        if value.is_none() {
            self.clear_edit(id((b.id, "high")));
        }
        self.send(b.source.command(value));
    }

    fn reorder_field(
        &mut self,
        snapshot: &Snapshot,
        b: Binding,
        from: usize,
        slots: &[(Rect, Value)],
        event: Event,
    ) {
        let to = match event {
            Event::Drag {
                start, at, done, ..
            } => {
                // 目标由按下时的稳定槽位决定；不能再命中让位动画中的其他项。
                let distance = |r: Rect| {
                    let dx = at.0 - at.0.clamp(r.x, r.right());
                    let dy = at.1 - at.1.clamp(r.y, r.bottom());
                    dx * dx + dy * dy
                };
                let to = slots
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| distance(a.0).total_cmp(&distance(b.0)))
                    .map_or(from, |(i, _)| i);
                if !done {
                    self.fields.moving = Some(Moving {
                        id: b.id,
                        from,
                        to,
                        dx: at.0 - start.0,
                        dy: at.1 - start.1,
                    });
                    return;
                }
                to
            }
            Event::Key {
                vk: 0x25 | 0x26, ..
            } => from.saturating_sub(1),
            Event::Key { .. } => from + 1,
            _ => return,
        };
        if from != to && to < slots.len() {
            let mut values: Vec<_> = match self.fields.pending(&b) {
                Some(Value::Array(latest))
                    if latest.get(from) == Some(&slots[from].1)
                        && latest.get(to) == Some(&slots[to].1) =>
                {
                    latest.clone()
                }
                Some(Value::Array(_)) => return,
                _ => slots.iter().map(|(_, v)| v.clone()).collect(),
            };
            let moved = values.remove(from);
            values.insert(to, moved);
            let key = b.id;
            self.submit(snapshot, b, Some(Value::Array(values)), key);
        }
    }
}

impl Layout<'_> {
    fn callback(&self, action: &ActionId) -> Source {
        let session = self
            .snapshot
            .session
            .as_ref()
            .expect("动态构件来自当前会话");
        Source::Callback(session.id, action.clone())
    }

    fn invoke(&self, action: &ActionId, payload: Option<Value>) -> Act {
        Act::Send(self.callback(action).command(payload))
    }

    fn field_error(&mut self, key: u64) {
        if let Some(message) = self.ui.fields.errors.get(&key).cloned() {
            self.caption(&message, self.c.danger);
        }
    }

    fn moved_slot(
        &mut self,
        key: u64,
        index: usize,
        slots: &[(Rect, Value)],
        motion_key: u64,
    ) -> Rect {
        let origin = slots[0].0;
        let mut r = slots[index].0;
        if let Some(m) = &self.ui.fields.moving
            && m.id == key
            && m.from < slots.len()
            && m.to < slots.len()
        {
            if index == m.from {
                r.x = (r.x + m.dx).clamp(self.x, (self.x + self.w - r.width).max(self.x));
                r.y += m.dy;
                return r;
            }
            if r.width == self.w {
                // 单列实体允许高度不同，让位距离由被拖出的项决定。
                let gap = slots[m.from].0.height + 4.;
                if m.from < index && index <= m.to {
                    r.y -= gap;
                } else if m.to <= index && index < m.from {
                    r.y += gap;
                }
            } else if m.from < index && index <= m.to {
                r = slots[index - 1].0;
            } else if m.to <= index && index < m.from {
                r = slots[index + 1].0;
            }
        }
        // 相对于列表而非视口推进弹簧，滚动时不引入额外位移。
        r.x = origin.x + self.reorder_motion(id((motion_key, "x")), r.x - origin.x);
        r.y = origin.y + self.reorder_motion(id((motion_key, "y")), r.y - origin.y);
        r
    }
}
