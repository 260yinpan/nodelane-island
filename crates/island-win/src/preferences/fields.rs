//! 两层偏好共用 GPUI 输入与提交边界。未提交的文本只属于编辑器，已发送的值等快照确认。
mod controls;
mod numeric;
mod page;
#[cfg(test)]
mod tests;

use super::{Colors, Panel, button, caption, card, column, heading, key, row, shell::focus_target};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputContentType, InputEvent, InputState},
    slider::{Slider, SliderEvent, SliderState, SliderValue},
    switch::Switch,
};
use island_core::{
    prefs::{
        Action as PrefsAction, ActionId, ActionStyle, Badge, EntityItem, Meter, Number,
        NumberBounds, NumericConstraints, PrefsActionEvent, PrefsInput, PrefsNode, PrefsPage,
        PrefsTag, PrefsTone, SelectOption, SelectStyle, SelectValue, SettingType,
        SettingValue as Value, TagItemType,
        window::{Command, Open, Plugin, SecretSlot, Session, Snapshot},
    },
    view::{Color, SymbolId},
};
use numeric::{Scale, Track};
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    mem::{self, discriminant},
    sync::{Arc, Weak},
};

#[derive(Default)]
pub(super) struct Fields {
    scope: u64,
    page: Weak<PrefsPage>,
    collapsed: HashSet<u64>,
    number_tags: HashSet<u64>,
    pub(super) visible: HashSet<u64>,
    edits: HashMap<u64, Edit>,
    tracks: HashMap<u64, Track>,
    errors: HashMap<u64, String>,
    settings: HashMap<Arc<str>, HashMap<String, Pending>>,
    inputs: HashMap<u64, Value>,
    failure: Option<Arc<str>>,
    rejection: Option<Arc<str>>,
    blurred: bool,
    confirm: bool,
}

// 连续编辑可能合并，也可能改回原值；按序号确认，每个键只保留最后一次输入。
struct Pending {
    serial: u64,
    latest: Value,
}

#[derive(Clone)]
enum Source {
    Managed(Arc<str>, String, Option<SecretSlot>),
    Action(u64, ActionId),
}

#[derive(Clone)]
struct Binding {
    id: u64,
    source: Source,
}

impl Binding {
    fn action(id: u64, session: &Session, action: &ActionId) -> Self {
        Self {
            id,
            source: Source::Action(session.id, action.clone()),
        }
    }

    fn managed<'a>(&'a self, snapshot: &'a Snapshot) -> Option<(&'a Plugin, &'a str)> {
        let Source::Managed(id, name, slot) = &self.source else {
            return None;
        };
        let plugin = snapshot.plugins.iter().find(|p| p.id == *id)?;
        let spec = plugin.schema.get(name)?;
        let value = plugin.settings.get(name).unwrap_or(&spec.default);
        (slot.as_ref().is_none_or(|s| s.origin == plugin.origin)
            && spec.secret_slot(name, value) == slot.as_ref().map(|s| s.name.as_str()))
        .then_some((plugin, name))
    }

    fn edit_id(&self, upper: bool) -> u64 {
        if upper {
            key((self.id, "high"))
        } else {
            self.id
        }
    }

    fn command(&self, value: Option<Value>) -> Command {
        match &self.source {
            Source::Managed(plugin, key, _) => Command::Setting {
                plugin: plugin.clone(),
                key: key.clone(),
                value,
            },
            Source::Action(session, id) => Command::Action {
                session: *session,
                event: PrefsActionEvent {
                    id: id.clone(),
                    payload: value,
                },
            },
        }
    }

    fn secret(&self, value: Option<String>) -> Command {
        match &self.source {
            Source::Managed(plugin, key, slot) => Command::Secret {
                plugin: plugin.clone(),
                key: key.clone(),
                expected_slot: slot.clone().expect("只为有效凭据槽绑定密钥输入框"),
                value,
            },
            Source::Action(..) => self.command(value.map(Value::String)),
        }
    }
}

struct Edit {
    state: Entity<InputState>,
    group: FocusHandle,
    _events: [Subscription; 2],
    binding: Binding,
    kind: Entry,
    original: String,
    dirty: bool,
}

enum Entry {
    Text,
    Color,
    Number(Scale, bool),
    Tag(Arc<[Value]>, TagItemType),
    Secret,
}

impl Edit {
    fn clear(&mut self, window: &mut Window, cx: &mut App) {
        self.dirty = false;
        if matches!(self.kind, Entry::Secret | Entry::Tag(..)) {
            // set_value 同时清空撤销历史，避免 Ctrl+Z 恢复已发送的凭据。
            self.state
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
    }

    fn parse(&self, text: String, fields: &Fields) -> Result<Value, String> {
        match &self.kind {
            Entry::Number(scale, upper) => scale
                .with_value(fields.pending(&self.binding))
                .edit(&text, *upper),
            Entry::Color if color(&text).is_none() => Err("请输入 #RRGGBB 颜色值".into()),
            Entry::Tag(items, kind) => {
                let item = match kind {
                    TagItemType::Int => {
                        Value::Integer(text.trim().parse().map_err(|_| "请输入整数")?)
                    }
                    TagItemType::Float => numeric::value(numeric::parse(&text)?),
                    TagItemType::String => Value::String(text),
                };
                let mut values = fields.items(&self.binding, items).to_vec();
                values.push(item);
                Ok(Value::Array(values))
            }
            Entry::Text | Entry::Color => Ok(Value::String(text)),
            Entry::Secret => unreachable!("凭据不进入普通值与待确认层"),
        }
    }
}

fn color(text: &str) -> Option<Color> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok().map(Color::rgb)
}

impl Fields {
    pub(super) fn revoke_secrets(
        &mut self,
        snapshot: &Snapshot,
        window: &mut Window,
        cx: &mut App,
    ) {
        // 最小化时两次刷新之间可能没有排版。声明撤下、换槽或写保护一到达就销毁旧凭据。
        self.edits.retain(|id, edit| {
            if matches!(edit.kind, Entry::Secret)
                && (snapshot.config_error.is_some()
                    || matches!(edit.binding.source, Source::Managed(..))
                        && edit.binding.managed(snapshot).is_none())
            {
                edit.clear(window, cx);
                self.errors.remove(id);
                return false;
            }
            true
        });
    }

    pub(super) fn acknowledge(&mut self, through: u64) {
        self.settings.retain(|_, entries| {
            entries.retain(|_, pending| pending.serial > through);
            !entries.is_empty()
        });
    }

    fn reset_page(&mut self) {
        // 已提交的托管项属于插件而非页面；另一子页的关联约束仍要读到它。
        *self = Self {
            settings: mem::take(&mut self.settings),
            ..Self::default()
        };
    }

    fn begin(&mut self, scope: u64, snapshot: &Snapshot, session: Option<&Session>) {
        // 相同错误文案也可能是另一次拒绝；同一横幅只回滚一次，允许就地重试。
        fn failed(last: &mut Option<Arc<str>>, next: Option<&Arc<str>>) -> bool {
            let changed =
                next.is_some_and(|n| last.as_ref().is_none_or(|old| !Arc::ptr_eq(old, n)));
            *last = next.cloned();
            changed
        }
        if self.scope != scope {
            self.scope = scope;
            self.collapsed.clear();
            self.number_tags.clear();
            self.errors.clear();
        }
        let page = session
            .and_then(|s| s.page.as_ref())
            .map(Arc::downgrade)
            .unwrap_or_default();
        if !self.page.ptr_eq(&page) {
            self.page = page;
            // 动态页由插件控制，新页可能已规范化输入；未提交的同名草稿独立保留。
            self.inputs.clear();
            self.blurred = false;
            self.confirm = false;
        }
        if failed(&mut self.rejection, session.and_then(|s| s.error.as_ref())) {
            self.inputs.clear();
            self.tracks.clear();
        }
        if snapshot.config_error.is_some() {
            self.settings.clear();
        }
        if failed(&mut self.failure, snapshot.error.as_ref()) || snapshot.config_error.is_some() {
            self.inputs.clear();
            self.tracks.retain(|_, track| !track.dragging());
        }
    }

    pub(super) fn finish(&mut self, window: &mut Window, cx: &mut App) {
        self.edits.retain(|id, edit| {
            let keep = self.visible.contains(id);
            if !keep && matches!(edit.kind, Entry::Secret) {
                edit.clear(window, cx);
            }
            keep
        });
        self.tracks.retain(|id, _| self.visible.contains(id));
        self.errors.retain(|id, _| self.visible.contains(id));
        self.number_tags.retain(|id| self.visible.contains(id));
    }

    fn setting(&self, plugin: &str, name: &str) -> Option<&Value> {
        Some(&self.settings.get(plugin)?.get(name)?.latest)
    }

    fn pending(&self, b: &Binding) -> Option<&Value> {
        match &b.source {
            Source::Managed(id, name, _) => self.setting(id, name),
            Source::Action(..) => self.inputs.get(&b.id),
        }
    }

    fn items<'a>(&'a self, b: &Binding, items: &'a [Value]) -> &'a [Value] {
        match self.pending(b) {
            Some(Value::Array(latest)) => latest,
            _ => items,
        }
    }

    fn submitted(&mut self, snapshot: &Snapshot, b: &Binding, value: Option<Value>, serial: u64) {
        if let Some((plugin, name)) = b.managed(snapshot) {
            let Some(spec) = plugin.schema.get(name) else {
                return;
            };
            if matches!(
                spec.kind,
                SettingType::SecretRef { .. } | SettingType::Custom
            ) {
                return;
            }
            let latest = value.unwrap_or_else(|| spec.default.clone());
            self.settings
                .entry(plugin.id.clone())
                .or_default()
                .insert(name.into(), Pending { serial, latest });
        } else if let Some(v) = value {
            self.inputs.insert(b.id, v);
        } else {
            self.inputs.remove(&b.id);
        }
    }

    fn peer_value(&self, plugin: &Plugin, key: &str) -> Option<Number> {
        self.setting(&plugin.id, key)
            .or_else(|| plugin.settings.get(key))?
            .as_number()
    }

    fn validate(
        &self,
        snapshot: &Snapshot,
        b: &Binding,
        value: Option<&Value>,
    ) -> Result<(), String> {
        if matches!(b.source, Source::Action(..)) {
            return Ok(());
        }
        let (plugin, name) = b.managed(snapshot).ok_or("插件已卸载")?;
        let spec = plugin.schema.get(name).ok_or("设置声明已更改")?;
        let value = value.unwrap_or(&spec.default);
        if let Err(e) = spec.validate_value(name, value) {
            return Err(match (&spec.kind, e.reason.as_str()) {
                (
                    SettingType::Tags {
                        max_items: Some(max),
                        ..
                    },
                    "tags exceed max_items",
                ) => format!("最多可添加 {max} 项"),
                (SettingType::Tags { .. }, "duplicate tag") => "标签已存在".into(),
                (SettingType::Tags { .. }, _) => "请检查标签的类型和数值范围".into(),
                (
                    SettingType::Text {
                        max_length: Some(max),
                        ..
                    },
                    "text exceeds max_length",
                ) => format!("最多可输入 {max} 个字符"),
                (SettingType::Text { .. }, _) => "输入格式不符".into(),
                (SettingType::Color { .. }, _) => "请输入 #RRGGBB 颜色值".into(),
                _ => e.reason,
            });
        }
        if let Some(n) = value.as_number() {
            // 每次按键只读关联端的在途值；写入线程仍按最新 Header 校验整批 Settings。
            for (peer, invalid) in plugin.schema.numeric_peers(name) {
                let other = self.peer_value(plugin, peer).ok_or("关联设置已更改")?;
                if n.partial_cmp(&other) == Some(invalid) {
                    let label = &plugin
                        .schema
                        .get(peer)
                        .expect("关联键已经 Header 校验")
                        .label;
                    let rule = if invalid == Ordering::Greater {
                        "不能高于"
                    } else {
                        "不能低于"
                    };
                    return Err(format!("{}{rule}{label}", spec.label));
                }
            }
        }
        Ok(())
    }
}

impl Panel {
    fn field_current(&self, b: &Binding) -> bool {
        if self.snapshot.config_error.is_some() {
            return false;
        }
        match &b.source {
            Source::Action(session, _) => self.snapshot.session.as_ref().is_some_and(|s| {
                *session == s.id
                    && s.page
                        .as_ref()
                        .is_some_and(|p| self.fields.page.ptr_eq(&Arc::downgrade(p)))
            }),
            Source::Managed(..) => b.managed(&self.snapshot).is_some(),
        }
    }

    fn discard(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = self.fields.edits.get_mut(&id) {
            edit.clear(window, cx);
        }
        self.fields.errors.remove(&id);
        cx.notify();
    }

    fn submit(&mut self, b: &Binding, value: Option<Value>, cx: &mut Context<Self>) {
        if !self.field_current(b) {
            return;
        }
        if let Err(e) = self.fields.validate(&self.snapshot, b, value.as_ref()) {
            self.fields.errors.insert(b.id, e);
        } else {
            match self.service.send(b.command(value.clone())) {
                Ok(serial) => {
                    self.fields.errors.remove(&b.id);
                    self.fields.submitted(&self.snapshot, b, value, serial);
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        cx.notify();
    }

    fn edit_event(
        &mut self,
        id: u64,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let commit = !matches!(event, InputEvent::Change);
        if !commit && let Some(edit) = self.fields.edits.get_mut(&id) {
            edit.dirty = true;
        }
        let Some(edit) = self.fields.edits.get(&id) else {
            return;
        };
        if !edit.dirty || edit.state.read(cx).is_composing() || !self.field_current(&edit.binding) {
            return;
        }
        let b = edit.binding.clone();
        let text = edit.state.read(cx).text();
        let secret = matches!(edit.kind, Entry::Secret);
        let parsed = if (secret || matches!(edit.kind, Entry::Tag(..))) && text.len() == 0 {
            // 空框失焦不会删除既有凭据，只有显式「清除」能发出删除命令。
            self.discard(id, window, cx);
            return;
        } else if secret {
            if text.len() > 2560 {
                Err("凭据不能超过 2560 字节".to_owned())
            } else {
                Ok(None)
            }
        } else {
            edit.parse(text.to_string(), &self.fields)
                .and_then(|value| {
                    self.fields.validate(&self.snapshot, &b, Some(&value))?;
                    Ok(Some(value))
                })
        };
        match parsed {
            Err(message) => {
                self.fields.errors.insert(id, message);
            }
            Ok(value) if commit => {
                // 密钥只在提交时取出一次，不进原值、待确认值、诊断或通用设置命令。
                let command = if secret {
                    b.secret(Some(text.to_string()))
                } else {
                    b.command(value.clone())
                };
                match self.service.send(command) {
                    Ok(serial) => {
                        // 只有成功入队的失焦动作才可能让同次点击的内联回调失效。
                        self.fields.blurred |= matches!(event, InputEvent::Blur)
                            && matches!(b.source, Source::Action(..));
                        if !secret {
                            self.fields.submitted(&self.snapshot, &b, value, serial);
                        }
                        self.discard(id, window, cx);
                    }
                    Err(error) => {
                        self.fields.errors.insert(id, error.to_string());
                    }
                }
            }
            Ok(_) => {
                self.fields.errors.remove(&id);
            }
        }
        cx.notify();
    }

    fn blur_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // GPUI Button 按下不抢焦点；保存、步进和排序也必须先接收当前编辑。
        if let Some((&id, edit)) = self
            .fields
            .edits
            .iter()
            .find(|(_, edit)| edit.group.contains_focused(window, cx))
        {
            // IME 预编辑不触发 Change，不能让后续动作拿着上次的值提前保存。
            if edit.state.read(cx).is_composing() {
                return false;
            }
            self.edit_event(id, &InputEvent::Blur, window, cx);
            if self.fields.edits[&id].dirty {
                return false;
            }
        }
        true
    }

    fn prepare(&mut self, b: &Binding, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.field_current(b) || !self.blur_field(window, cx) {
            return false;
        }
        // Tab 已离开错误字段时也不能拿插件里的旧草稿执行保存。
        if matches!(b.source, Source::Action(..)) && self.fields.edits.values().any(|e| e.dirty) {
            return false;
        }
        // on_change 可能同步重建页面，使同次点击的内联动作失效。
        self.fields.confirm = mem::take(&mut self.fields.blurred)
            && matches!(b.source, Source::Action(_, ActionId::Inline(_)));
        cx.notify();
        !self.fields.confirm
    }

    pub(super) fn commit_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_drag(cx);
        let dirty: Vec<_> = self
            .fields
            .edits
            .iter()
            .filter_map(|(&id, e)| e.dirty.then_some(id))
            .collect();
        for id in dirty {
            self.edit_event(id, &InputEvent::Blur, window, cx);
        }
        self.discard_fields(window, cx);
    }

    pub(super) fn discard_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fields.visible.clear();
        self.fields.finish(window, cx);
        self.fields.reset_page();
    }
}

struct Form<'a, 'cx> {
    panel: &'a mut Panel,
    plugin: &'a Plugin,
    window: &'a mut Window,
    cx: &'a mut Context<'cx, Panel>,
}

impl Form<'_, '_> {
    fn locked(&self) -> bool {
        self.panel.snapshot.config_error.is_some()
    }

    fn edit(
        &mut self,
        b: &Binding,
        kind: Entry,
        value: String,
        placeholder: &str,
        label: &str,
    ) -> Div {
        let c = self.panel.colors;
        let locked = self.locked();
        let secret = matches!(kind, Entry::Secret);
        let id = b.edit_id(matches!(kind, Entry::Number(_, true)));
        let fields = &mut self.panel.fields;
        fields.visible.insert(id);
        let edit = fields.edits.entry(id).or_insert_with(|| {
            let group = self.cx.focus_handle();
            let state = self.cx.new(|cx| {
                InputState::new(self.window, cx)
                    .masked(secret)
                    .placeholder(placeholder.to_owned())
                    .default_value(value.clone())
            });
            let events = self.cx.subscribe_in(
                &state,
                self.window,
                move |panel, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change | InputEvent::PressEnter { .. } => {
                        panel.edit_event(id, event, window, cx)
                    }
                    _ => {}
                },
            );
            // 输入框与「采用」属于同一个焦点组，Tab 进入按钮不能提前写回草稿。
            let blur = self
                .cx
                .on_focus_out(&group, self.window, move |panel, _, window, cx| {
                    panel.edit_event(id, &InputEvent::Blur, window, cx)
                });
            Edit {
                state,
                group,
                _events: [events, blur],
                binding: b.clone(),
                kind: Entry::Text,
                original: value.clone(),
                dirty: false,
            }
        });
        edit.kind = kind;
        let state = edit.state.read(self.cx);
        if state.presentation().placeholder().as_str() != placeholder {
            edit.state.update(self.cx, |input, cx| {
                input.set_placeholder(placeholder.to_owned(), self.window, cx)
            });
        }
        let state = edit.state.read(self.cx);
        if !secret && !state.is_composing() {
            let same = state.text() == value.as_str();
            if !edit.dirty || same {
                if edit.dirty {
                    fields.errors.remove(&id);
                }
                edit.dirty = false;
                edit.original.clone_from(&value);
                if !same {
                    edit.state.update(self.cx, |state, cx| {
                        state.set_value(value.clone(), self.window, cx)
                    });
                }
            }
        }
        let conflict = !secret && !matches!(edit.kind, Entry::Tag(..)) && edit.original != value;
        let input = Input::new(&edit.state)
            .aria_label(label.to_owned())
            .disabled(locked)
            .when(secret, |input| {
                input.content_type(InputContentType::Password)
            });
        focus_target(column())
            .flex_1()
            .min_w_0()
            .track_focus(&edit.group)
            .on_action(self.cx.listener(
                move |panel, _: &gpui_component::input::Escape, window, cx| {
                    panel.discard(id, window, cx);
                    // 只退出本次编辑；清空窗口焦点会让下一次 Esc 到不了页面的返回处理。
                    panel.focus.focus(window, cx);
                    cx.stop_propagation();
                },
            ))
            .child(input)
            .when(conflict, |el| {
                let focus = edit.state.focus_handle(self.cx);
                el.child(
                    row()
                        .flex_wrap()
                        .child(caption(c, format!("外部已更新为 {value}")).text_color(c.warning))
                        .child(
                            button(key((id, "adopt")), "采用").on_click(self.cx.listener(
                                move |panel, _, window, cx| {
                                    panel.discard(id, window, cx);
                                    focus.focus(window, cx);
                                },
                            )),
                        ),
                )
            })
            .children(
                fields
                    .errors
                    .get(&id)
                    .map(|message| caption(c, message.clone()).text_color(c.danger)),
            )
    }
}
