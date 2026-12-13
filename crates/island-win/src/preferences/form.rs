//! 表单只持有编辑中的草稿和未确认的写入；插件与配置的生效值来自快照。
mod controls;
mod nodes;
mod number;

use super::{Panel, ui::*};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, WindowExt,
    input::{InputContentType, InputEvent, InputState, NumberInput, NumberInputEvent, StepAction},
};
use island_core::{
    prefs::{
        ActionId, Number, PrefsActionEvent, PrefsPage, SettingType, SettingValue as Value,
        TagItemType,
        window::{Command, Plugin, SecretSlot, Session, Snapshot},
    },
    view::Color,
};
use number::{Scale, Track};
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    mem::{self, discriminant},
    sync::{Arc, Weak},
};

#[derive(Default)]
pub(super) struct Fields {
    pub(super) visible: HashSet<u64>,
    scope: u64,
    page: Weak<PrefsPage>,
    disclosures: HashSet<u64>,
    number_tags: HashSet<u64>,
    edits: HashMap<u64, Edit>,
    tracks: HashMap<u64, Track>,
    errors: HashMap<u64, String>,
    settings: HashMap<Arc<str>, HashMap<String, Pending>>,
    inputs: HashMap<u64, Pending>,
    reply_through: u64,
    failure: Option<Arc<str>>,
    rejection: Option<Arc<str>>,
    blurred: bool,
    confirm: bool,
}

struct Pending {
    serial: u64,
    latest: Value,
}

#[derive(Clone, Hash)]
enum Source {
    Managed(Arc<str>, String, Option<SecretSlot>),
    Action(u64, ActionId),
}

#[derive(Clone, Hash)]
struct Binding {
    id: u64,
    source: Source,
}

impl Binding {
    fn valid(&self, snapshot: &Snapshot, page: &Weak<PrefsPage>) -> bool {
        if snapshot.config_error.is_some() {
            return false;
        }
        // 快照已换页而排版还没开始时，旧页面嵌入的托管项也不能再写回。
        let session = snapshot.session.as_ref();
        let current = session
            .and_then(|s| s.page.as_ref())
            .is_some_and(|p| page.ptr_eq(&Arc::downgrade(p)));
        match &self.source {
            Source::Managed(..) => {
                (current || page.ptr_eq(&Weak::new())) && self.managed(snapshot).is_some()
            }
            Source::Action(id, _) => current && session.is_some_and(|s| s.id == *id),
        }
    }

    fn managed<'a>(&'a self, snapshot: &'a Snapshot) -> Option<(&'a Plugin, &'a str)> {
        let Source::Managed(id, name, slot) = &self.source else {
            return None;
        };
        let plugin = snapshot.plugins.iter().find(|p| p.id == *id)?;
        let spec = plugin.schema.get(name)?;
        let value = plugin.settings.get(name).unwrap_or(&spec.default);
        // 凭据只属于打开编辑器时的来源与槽，迟到的失焦不能改写新槽。
        (slot.as_ref().is_none_or(|s| s.origin == plugin.origin)
            && spec.secret_slot(name, value) == slot.as_ref().map(|s| s.name.as_str()))
        .then_some((plugin, name))
    }

    fn edit_id(&self, upper: bool) -> u64 {
        if upper {
            key((self.id, "upper"))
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
                expected_slot: slot.clone().expect("凭据输入只绑定有效槽"),
                value,
            },
            Source::Action(..) => self.command(value.map(Value::String)),
        }
    }
}

impl Fields {
    fn bind(&mut self, id: u64, source: Source) -> Binding {
        // 一行的输入、复原、清除动作可以共用编辑器，只有当前显示的动作能提交。
        let binding = Binding { id, source };
        self.visible.insert(key(&binding));
        binding
    }

    fn current(&self, snapshot: &Snapshot, b: &Binding) -> bool {
        self.visible.contains(&key(b)) && b.valid(snapshot, &self.page)
    }

    fn edit_target(&mut self, id: u64, event: &InputEvent, cx: &App) -> Option<Binding> {
        let edit = self.edits.get_mut(&id)?;
        edit.dirty |= matches!(event, InputEvent::Change);
        (edit.dirty && !edit.state.read(cx).is_composing()).then(|| edit.binding.clone())
    }

    pub(super) fn acknowledge(&mut self, through: u64) {
        // 同一键可被合并或改回原值。只有处理到最后一次提交的快照才能接管显示。
        self.settings.retain(|_, entries| {
            entries.retain(|_, pending| pending.serial > through);
            !entries.is_empty()
        });
    }

    pub(super) fn revoke_secrets(&mut self, snapshot: &Snapshot, w: &mut Window, cx: &mut App) {
        // 最小化时可能连续换槽或换账号；动态凭据即使动作同名也只属于原页面。
        self.edits.retain(|id, edit| {
            if !matches!(edit.kind, Entry::Secret) {
                return true;
            }
            let valid = edit.binding.valid(snapshot, &self.page);
            if !valid {
                edit.clear(w, cx);
                self.errors.remove(id);
            }
            valid
        });
    }

    fn reset_page(&mut self) {
        // 切换子页后，另一端的数值约束仍须看到同一插件尚未确认的写入。
        *self = Self {
            settings: mem::take(&mut self.settings),
            ..Self::default()
        };
    }

    fn begin(&mut self, scope: u64, snapshot: &Snapshot, session: Option<&Session>, received: u64) {
        // 相同错误文案也可能是第二次拒绝；同一失败事件只回滚一次。
        fn failed(last: &mut Option<Arc<str>>, next: Option<&Arc<str>>) -> bool {
            let new = next.is_some_and(|e| last.as_ref().is_none_or(|old| !Arc::ptr_eq(old, e)));
            *last = next.cloned();
            new
        }
        if self.scope != scope {
            self.scope = scope;
            self.confirm = false;
            self.blurred = false;
            self.inputs.clear();
            self.disclosures.clear();
            self.number_tags.clear();
            self.errors.clear();
        }
        let page = session
            .and_then(|s| s.page.as_ref())
            .map(Arc::downgrade)
            .unwrap_or_default();
        let changed = !self.page.ptr_eq(&page);
        if changed {
            self.page = page;
            self.blurred = false;
        }
        let rejected = failed(&mut self.rejection, session.and_then(|s| s.error.as_ref()));
        let failure = failed(&mut self.failure, snapshot.error.as_ref());
        // 页面、拒绝和空闲回执可分批到达。没有发布新页的会话草稿保留本地值。
        if changed || rejected || failure {
            self.reply_through = received;
        }
        if rejected {
            self.tracks.clear();
        } else if failure || snapshot.config_error.is_some() {
            self.tracks.retain(|_, track| !track.dragging());
        }
        if snapshot.config_error.is_some() {
            self.settings.clear();
            self.inputs.clear();
        } else if !snapshot.actions_pending {
            // 序号只确认转交；插件排空动作后才用回包接管对应字段，保留更晚的提交。
            self.inputs
                .retain(|_, pending| pending.serial > self.reply_through);
        }
    }

    fn clear_editors(&mut self, w: &mut Window, cx: &mut App) {
        self.visible.clear();
        self.finish(w, cx);
    }

    pub(super) fn finish(&mut self, w: &mut Window, cx: &mut App) {
        self.edits.retain(|id, edit| {
            let keep = self.visible.contains(id);
            if !keep && matches!(edit.kind, Entry::Secret) {
                edit.clear(w, cx);
            }
            keep
        });
        self.tracks.retain(|id, _| self.visible.contains(id));
        self.errors.retain(|id, _| self.visible.contains(id));
        self.disclosures.retain(|id| self.visible.contains(id));
        self.number_tags.retain(|id| self.visible.contains(id));
    }

    fn setting(&self, plugin: &str, name: &str) -> Option<&Value> {
        Some(&self.settings.get(plugin)?.get(name)?.latest)
    }

    fn pending(&self, b: &Binding) -> Option<&Value> {
        match &b.source {
            Source::Managed(id, name, _) => self.setting(id, name),
            Source::Action(..) => self.inputs.get(&b.id).map(|p| &p.latest),
        }
    }

    fn items<'a>(&'a self, b: &Binding, items: &'a [Value]) -> &'a [Value] {
        match self.pending(b) {
            Some(Value::Array(latest)) => latest,
            _ => items,
        }
    }

    fn submitted(&mut self, snapshot: &Snapshot, b: &Binding, value: Option<Value>, serial: u64) {
        match &b.source {
            Source::Managed(..) => {
                let Some((plugin, name)) = b.managed(snapshot) else {
                    return;
                };
                let spec = plugin.schema.get(name).expect("已核对设置声明");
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
            }
            Source::Action(..) => {
                if let Some(latest) = value {
                    self.inputs.insert(b.id, Pending { serial, latest });
                } else {
                    self.inputs.remove(&b.id);
                }
            }
        }
    }

    fn peer_value(&self, plugin: &Plugin, name: &str) -> Option<Number> {
        self.setting(&plugin.id, name)
            .or_else(|| plugin.settings.get(name))
            .or_else(|| plugin.schema.get(name).map(|spec| &spec.default))?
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
        let (plugin, name) = b.managed(snapshot).ok_or("设置已移除或更改")?;
        let spec = plugin.schema.get(name).expect("已核对设置声明");
        let value = value.unwrap_or(&spec.default);
        if let Err(e) = spec.validate_value(name, value) {
            return Err(match (&spec.kind, e.reason.as_str()) {
                (
                    SettingType::Tags {
                        max_items: Some(max),
                        ..
                    },
                    "tags exceed max_items",
                ) => {
                    format!("最多可添加 {max} 项")
                }
                (SettingType::Tags { .. }, "duplicate tag") => "标签已存在".into(),
                (SettingType::Tags { .. }, _) => "请检查标签的类型和数值范围".into(),
                (
                    SettingType::Text {
                        max_length: Some(max),
                        ..
                    },
                    "text exceeds max_length",
                ) => {
                    format!("最多可输入 {max} 个字符")
                }
                (SettingType::Text { .. }, _) => "输入格式不符".into(),
                (SettingType::Color { .. }, _) => "请输入 #RRGGBB 颜色值".into(),
                _ => e.reason,
            });
        }
        if let Some(n) = value.as_number() {
            for (peer, invalid) in plugin.schema.numeric_peers(name) {
                let other = self.peer_value(plugin, peer).ok_or("关联设置已更改")?;
                if n.partial_cmp(&other) == Some(invalid) {
                    let label = &plugin
                        .schema
                        .get(peer)
                        .expect("关联键已通过 Header 校验")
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

struct Edit {
    state: Entity<InputState>,
    group: FocusHandle,
    _events: [Subscription; 2],
    _step: Option<Subscription>,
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

impl Entry {
    fn input(&self, w: &mut Window, cx: &mut Context<InputState>) -> InputState {
        let mut state = InputState::new(w, cx).masked(matches!(self, Self::Secret));
        if matches!(self, Self::Number(..)) {
            // gpui-base 默认直接按 1 改文本；关闭后按钮和方向键才统一发 Step。
            state.set_step(None, w, cx);
        }
        state
    }
}

fn parse_color(text: &str) -> Option<Color> {
    let rgb = text.strip_prefix('#')?;
    if rgb.len() != 6 || !rgb.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(rgb, 16).ok().map(Color::rgb)
}

impl Edit {
    fn clear(&mut self, w: &mut Window, cx: &mut App) {
        self.dirty = false;
        if matches!(self.kind, Entry::Secret | Entry::Tag(..)) {
            // set_value 同时清空撤销栈，避免 Ctrl+Z 恢复凭据。
            self.state
                .update(cx, |state, cx| state.set_value("", w, cx));
        }
    }

    fn parse(&self, text: String, fields: &Fields) -> Result<Value, String> {
        match &self.kind {
            Entry::Number(scale, upper) => scale
                .with_value(fields.pending(&self.binding))
                .edit(&text, *upper),
            Entry::Color if parse_color(&text).is_none() => Err("请输入 #RRGGBB 颜色值".into()),
            Entry::Text | Entry::Color => Ok(Value::String(text)),
            Entry::Tag(items, kind) => {
                let item = match kind {
                    TagItemType::Int => {
                        Value::Integer(text.trim().parse().map_err(|_| "请输入整数")?)
                    }
                    TagItemType::Float => number::value(number::parse(&text)?),
                    TagItemType::String => Value::String(text),
                };
                let mut values = fields.items(&self.binding, items).to_vec();
                values.push(item);
                Ok(Value::Array(values))
            }
            Entry::Secret => unreachable!("凭据不进入普通值"),
        }
    }
}

impl Panel {
    fn discard(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = self.fields.edits.get_mut(&id) {
            edit.clear(w, cx);
        }
        self.fields.errors.remove(&id);
        cx.notify();
    }

    fn enqueue(&mut self, b: &Binding, value: Option<Value>) -> Result<(), String> {
        let serial = self
            .service
            .send(b.command(value.clone()))
            .map_err(|e| e.to_string())?;
        self.fields.submitted(&self.snapshot, b, value, serial);
        Ok(())
    }

    fn submit(&mut self, b: &Binding, value: Option<Value>, cx: &mut Context<Self>) -> bool {
        if !self.fields.current(&self.snapshot, b) {
            return false;
        }
        cx.notify();
        if let Err(message) = self.fields.validate(&self.snapshot, b, value.as_ref()) {
            self.fields.errors.insert(b.id, message);
            return false;
        }
        if let Err(message) = self.enqueue(b, value) {
            if self.fields.tracks.contains_key(&b.id) {
                self.fields.errors.insert(b.id, message);
            } else {
                self.error = Some(message);
            }
            return false;
        }
        self.fields.errors.remove(&b.id);
        true
    }

    fn edit_event(&mut self, id: u64, event: &InputEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self.fields.edit_target(id, event, cx) else {
            return;
        };
        if !self.fields.current(&self.snapshot, &b) {
            return;
        }
        let change = matches!(event, InputEvent::Change);
        let edit = &self.fields.edits[&id];
        let text = edit.state.read(cx).text();
        if matches!(edit.kind, Entry::Tag(..) | Entry::Secret) && text.len() == 0 {
            // 空输入永远不是删除指令，清除已保存的凭据需要单独确认。
            self.discard(id, w, cx);
            return;
        }
        let result = if matches!(edit.kind, Entry::Secret) {
            // CredMan 限制按字节计算。明文只在提交时取出一次，不缓存、回显或参与校验日志。
            if text.len() > 2560 {
                Err("凭据不能超过 2560 字节".to_owned())
            } else if change {
                Ok(())
            } else {
                self.service
                    .send(b.secret(Some(text.to_string())))
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            }
        } else {
            edit.parse(text.to_string(), &self.fields).and_then(|v| {
                self.fields.validate(&self.snapshot, &b, Some(&v))?;
                if change {
                    Ok(())
                } else {
                    self.enqueue(&b, Some(v))
                }
            })
        };
        match result {
            Err(message) => {
                self.fields.errors.insert(id, message);
            }
            Ok(()) if change => {
                self.fields.errors.remove(&id);
            }
            Ok(()) => {
                self.fields.blurred |=
                    matches!(event, InputEvent::Blur) && matches!(b.source, Source::Action(..));
                self.discard(id, w, cx);
                return;
            }
        }
        cx.notify();
    }

    fn blur_field(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        // 鼠标激活按钮不一定改变焦点；IME 预编辑也未必已触发 Change。
        if let Some((&id, edit)) = self
            .fields
            .edits
            .iter()
            .find(|(_, e)| e.group.contains_focused(w, cx))
        {
            if edit.state.read(cx).is_composing() {
                return false;
            }
            self.edit_event(id, &InputEvent::Blur, w, cx);
            return !self.fields.edits[&id].dirty;
        }
        true
    }

    fn prepare(&mut self, b: &Binding, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.fields.current(&self.snapshot, b) || !self.blur_field(w, cx) {
            return false;
        }
        // 已 Tab 离开的无效草稿同样阻止保存。失焦回调可能重建页面，使本次内联动作过期。
        if matches!(b.source, Source::Action(..))
            && self
                .fields
                .edits
                .values()
                .any(|e| e.dirty || e.state.read(cx).is_composing())
        {
            return false;
        }
        self.fields.confirm = mem::take(&mut self.fields.blurred)
            && matches!(
                b.source,
                Source::Action(_, ActionId::Inline(_) | ActionId::SecretInline(_))
            );
        cx.notify();
        !self.fields.confirm
    }

    fn confirm_field(
        &mut self,
        b: &Binding,
        (title, message, accept): (String, String, &'static str),
        command: Command,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page = self.fields.page.clone();
        if page.ptr_eq(&Weak::new()) {
            self.confirm(title, message, accept, command, w, cx);
            return;
        }
        // 嵌入的托管凭据也受动态页约束；确认期间即使动作仍同名，也不能交给新对象。
        let scope = self.fields.scope;
        let binding = b.clone();
        let weak = cx.weak_entity();
        confirm(
            title,
            message,
            accept,
            move |w, cx| {
                let _ = weak.update(cx, |p, cx| {
                    if !page.ptr_eq(&p.fields.page) || !p.fields.current(&p.snapshot, &binding) {
                        if p.fields.scope == scope {
                            p.fields.confirm = true;
                            cx.notify();
                        }
                    } else if p.prepare(&binding, w, cx) {
                        p.send(command.clone(), cx);
                    }
                });
            },
            w,
            cx,
        );
    }

    pub(super) fn commit_fields(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.finish_drag(cx) {
            return false;
        }
        let dirty: Vec<_> = self
            .fields
            .edits
            .iter()
            .filter_map(|(&id, e)| e.dirty.then_some(id))
            .collect();
        for id in dirty {
            self.edit_event(id, &InputEvent::Blur, w, cx);
        }
        // 入队失败、校验错误或输入法仍在组词时保留编辑器，避免关窗丢失输入。
        if self.snapshot.config_error.is_none()
            && let Some(edit) = self
                .fields
                .edits
                .values()
                .find(|e| e.dirty || e.state.read(cx).is_composing())
        {
            edit.state.focus_handle(cx).focus(w, cx);
            w.on_next_frame(|w, cx| w.dispatch_action(Box::<Reveal>::default(), cx));
            return false;
        }
        // 导航等待插件回执时仍会绘制本页，不能在提交后立即撤回在途值。
        self.fields.clear_editors(w, cx);
        true
    }

    pub(super) fn discard_fields(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.fields.clear_editors(w, cx);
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

    fn edit(&mut self, b: &Binding, kind: Entry, label: &str, value: String, hint: &str) -> Div {
        let c = self.panel.colors;
        let locked = self.locked();
        let id = b.edit_id(matches!(kind, Entry::Number(_, true)));
        let secret = matches!(kind, Entry::Secret);
        let numeric = matches!(kind, Entry::Number(..));
        let fields = &mut self.panel.fields;
        fields.visible.insert(id);
        let edit = fields.edits.entry(id).or_insert_with(|| {
            let state = self.cx.new(|cx| {
                kind.input(self.window, cx)
                    .placeholder(hint.to_owned())
                    .default_value(value.clone())
            });
            let events = self.cx.subscribe_in(
                &state,
                self.window,
                move |p, _, event: &InputEvent, w, cx| {
                    if matches!(event, InputEvent::Change | InputEvent::PressEnter { .. }) {
                        p.edit_event(id, event, w, cx);
                    }
                },
            );
            // 切到同一编辑器内的冲突处理按钮时，不能先把草稿写回去。
            let group = self.cx.focus_handle();
            let blur = self
                .cx
                .on_focus_out(&group, self.window, move |p, _, w, cx| {
                    // 对话框在重新排版后才接管焦点。此时不能把准备放弃的输入发给插件。
                    if !w.has_active_dialog(cx) {
                        p.edit_event(id, &InputEvent::Blur, w, cx);
                    }
                });
            let step = numeric.then(|| {
                self.cx.subscribe_in(
                    &state,
                    self.window,
                    move |p, _, event: &NumberInputEvent, w, cx| {
                        let NumberInputEvent::Step(action) = event;
                        p.step_field(
                            id,
                            if *action == StepAction::Increment {
                                1
                            } else {
                                -1
                            },
                            w,
                            cx,
                        );
                    },
                )
            });
            Edit {
                state,
                group,
                _events: [events, blur],
                _step: step,
                binding: b.clone(),
                kind: Entry::Text,
                original: value.clone(),
                dirty: false,
            }
        });
        edit.kind = kind;
        if edit
            .state
            .read(self.cx)
            .presentation()
            .placeholder()
            .as_str()
            != hint
        {
            edit.state.update(self.cx, |state, cx| {
                state.set_placeholder(hint.to_owned(), self.window, cx)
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
        let mut body = focus_target(column())
            .gap(space::XS)
            .track_focus(&edit.group)
            .on_action(
                self.cx
                    .listener(move |p, _: &gpui_component::input::Escape, w, cx| {
                        if !p
                            .fields
                            .edits
                            .get(&id)
                            .is_some_and(|e| e.state.read(cx).is_composing())
                        {
                            p.discard(id, w, cx);
                            p.focus.focus(w, cx);
                        }
                        cx.stop_propagation();
                    }),
            );
        body = if numeric {
            body.child(
                row().h(control::HEIGHT).child(
                    NumberInput::new(&edit.state)
                        .accessibility_label(label.to_owned())
                        .disabled(locked)
                        .h(control::HEIGHT),
                ),
            )
        } else {
            body.child(
                text_box(&edit.state, label.to_owned())
                    .disabled(locked)
                    .when(secret, |input| {
                        input.content_type(InputContentType::Password)
                    }),
            )
        };
        if !secret && !matches!(edit.kind, Entry::Tag(..)) && edit.original != value {
            let focus = edit.state.focus_handle(self.cx);
            body = body
                .child(caption(c, format!("外部值：{value}")).text_color(c.warning))
                .child(
                    button(key((id, "adopt")), "使用外部值").on_click(self.cx.listener(
                        move |p, _, w, cx| {
                            p.discard(id, w, cx);
                            focus.focus(w, cx);
                        },
                    )),
                );
        }
        body.children(
            fields
                .errors
                .get(&id)
                .map(|e| caption(c, e.clone()).text_color(c.danger)),
        )
    }
}
