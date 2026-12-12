use super::super::{shell::Choices, theme::color as ink};
use super::*;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};

fn choice(v: &SelectValue) -> Value {
    match v {
        SelectValue::Integer(i) => Value::Integer(*i),
        SelectValue::String(s) => Value::String(s.clone()),
    }
}

fn summary(v: &Value) -> String {
    match v {
        Value::Array(a) => format!("数组 · {} 项", a.len()),
        Value::Table(t) => format!("表 · {} 个键", t.len()),
        Value::String(s) => format!("字符串 · {} 个字符", s.chars().count()),
        Value::Datetime(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Integer(i) => i.to_string(),
        Value::Float(n) => n.to_string(),
    }
}

fn hex(c: Color) -> String {
    format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b)
}

impl Panel {
    pub(in super::super) fn settings(
        &mut self,
        plugin: &Plugin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let scope = key(("settings", &plugin.id));
        self.fields.begin(scope, &self.snapshot, None);
        let c = self.colors;
        let mut page = column().gap(px(20.));
        match &plugin.health {
            PluginHealth::Disabled => {
                let id = plugin.id.clone();
                page = page.child(
                    row()
                        .flex_wrap()
                        .child(caption(c, "启用插件后可管理高级配置"))
                        .child(
                            button(key((scope, "enable")), "启用")
                                .disabled(self.snapshot.config_error.is_some())
                                .on_click(cx.listener(move |p, _, _, cx| {
                                    p.send(Command::Enable(id.clone(), true), cx)
                                })),
                        ),
                );
            }
            PluginHealth::SafeMode { .. } | PluginHealth::Fatal { .. } => {
                page = page.child(caption(c, "恢复运行后可管理高级配置"));
            }
            _ if !plugin.listens_to_settings && !plugin.schema.is_empty() => {
                page = page.child(caption(c, "调整参数将自动热重载此插件"));
            }
            _ => {}
        }
        let mut form = Form {
            panel: self,
            plugin,
            window,
            cx,
        };
        if plugin.schema.is_empty() {
            page = page.child(
                card(c).child(caption(c, "此插件未声明可编辑的设置")).child(
                    row()
                        .flex_wrap()
                        .child(form.open(scope, "编辑 config.toml", Open::Config))
                        .child(form.open(scope, "打开源码", Open::Source(plugin.source.clone()))),
                ),
            );
        }
        let mut settings = plugin.schema.iter().peekable();
        while let Some((_, first)) = settings.peek() {
            let group = first.group.as_deref().unwrap_or("设置");
            let mut section = column().child(heading(group.to_owned()));
            while let Some((name, _)) =
                settings.next_if(|(_, spec)| spec.group.as_deref().unwrap_or("设置") == group)
            {
                section = section.child(form.managed(scope, name));
            }
            page = page.child(section);
        }
        self.fields.finish(window, cx);
        page
    }
}

impl Form<'_, '_> {
    fn open(&self, id: u64, label: &'static str, target: Open) -> Button {
        button(key((id, label)), label).on_click(
            self.cx
                .listener(move |p, _, _, cx| p.send(Command::Open(target.clone()), cx)),
        )
    }

    pub(super) fn managed(&mut self, scope: u64, name: &str) -> Div {
        let c = self.panel.colors;
        let Some(spec) = self.plugin.schema.get(name) else {
            return caption(c, format!("未声明的设置：{name}")).text_color(c.warning);
        };
        let current = self.plugin.settings.get(name).unwrap_or(&spec.default);
        let slot = spec.secret_slot(name, current);
        // 外部换槽时更换整个编辑器，失焦和迟到的事件都不能把旧凭据转投新槽。
        let b = Binding {
            id: key((scope, name, discriminant(&spec.kind), slot)),
            source: Source::Managed(self.plugin.id.clone(), name.into(), slot.map(str::to_owned)),
        };
        self.panel.fields.visible.insert(b.id);
        let pending = self.panel.fields.pending(&b).cloned();
        let value = pending.as_ref().unwrap_or(current);
        let modified = value != &spec.default && !matches!(spec.kind, SettingType::Custom);
        let label = &spec.label;
        let title = focus_target(row())
            .min_h(px(24.))
            .when(modified, |el| {
                el.child(div().text_color(c.accent).child("•"))
            })
            .child(
                column()
                    .flex_1()
                    .gap_0()
                    .child(label.clone())
                    .children(spec.description.clone().map(|s| caption(c, s))),
            )
            .when(modified, |el| el.child(self.reset(b.clone())));
        let body = match (&spec.kind, value) {
            (SettingType::Toggle, Value::Bool(on)) => {
                return card(c).child(title.child(self.toggle(b, label, *on)));
            }
            (SettingType::Slider(bounds), v) if let Some(n) = v.as_number() => self.numeric(
                &b,
                label,
                Scale::managed(n, bounds),
                bounds.unit.as_deref(),
                true,
            ),
            (SettingType::Number(bounds), v) if let Some(n) = v.as_number() => self.numeric(
                &b,
                label,
                Scale::managed(n, bounds),
                bounds.unit.as_deref(),
                false,
            ),
            (SettingType::Select { options, style }, v) => self.select(&b, options, v, *style),
            (SettingType::Color { presets }, Value::String(v)) => {
                self.palette(&b, label, v, presets.iter().filter_map(|s| color(s)))
            }
            (SettingType::Text { placeholder, .. }, Value::String(v)) => self.edit(
                &b,
                Entry::Text,
                v.clone(),
                placeholder.as_deref().unwrap_or_default(),
                label,
            ),
            (
                SettingType::Tags {
                    item_type, unit, ..
                },
                Value::Array(items),
            ) => self.tags(
                &b,
                label,
                items.as_slice().into(),
                Some(*item_type),
                unit.as_deref(),
            ),
            (SettingType::SecretRef { placeholder }, _) if slot.is_some() => self.secret(
                &b,
                label,
                self.plugin.secrets.contains(name),
                None,
                placeholder.as_deref(),
                b.clone(),
            ),
            (SettingType::Custom, v) => row()
                .flex_wrap()
                .child(caption(c, summary(v)).font_family("Cascadia Mono"))
                .child(self.open(b.id, "编辑 config.toml", Open::Config)),
            _ => caption(c, "此设置与 Header 声明不符").text_color(c.warning),
        };
        card(c).child(title).child(body)
    }

    pub(super) fn dynamic_input(
        &mut self,
        b: &Binding,
        label: Option<&str>,
        title: &str,
        field: &PrefsInput,
    ) -> Div {
        let pending = self.panel.fields.pending(b).cloned();
        let c = self.panel.colors;
        let head = column().children(
            label
                .filter(|s| !s.is_empty() && *s != title)
                .map(str::to_owned),
        );
        let label = label.unwrap_or(title);
        let body = match field {
            PrefsInput::Toggle(v) => {
                return focus_target(row())
                    .justify_between()
                    .when(!label.is_empty(), |el| el.child(label.to_owned()))
                    .child(self.toggle(b.clone(), label, *v));
            }
            PrefsInput::Slider { value, bounds } | PrefsInput::Number { value, bounds } => self
                .numeric(
                    b,
                    label,
                    Scale::dynamic(*value, None, bounds),
                    bounds.unit.as_deref(),
                    matches!(field, PrefsInput::Slider { .. }),
                ),
            PrefsInput::Select { value, options } => {
                let style = if options.len() <= 4 {
                    SelectStyle::Segmented
                } else {
                    SelectStyle::Dropdown
                };
                self.select(b, options, &pending.unwrap_or_else(|| choice(value)), style)
            }
            PrefsInput::Text {
                value,
                placeholder,
                validation_error,
            } => {
                let text = match pending {
                    Some(Value::String(s)) => s,
                    _ => value.clone(),
                };
                self.edit(
                    b,
                    Entry::Text,
                    text,
                    placeholder.as_deref().unwrap_or_default(),
                    label,
                )
                .children(
                    validation_error
                        .clone()
                        .map(|e| caption(c, e).text_color(c.danger)),
                )
            }
            PrefsInput::Tags(items) => {
                let values = match pending {
                    Some(Value::Array(items)) => items.into(),
                    _ => items
                        .iter()
                        .map(|v| match v {
                            PrefsTag::String(s) => Value::String(s.clone()),
                            PrefsTag::Integer(i) => Value::Integer(*i),
                            PrefsTag::Float(f) => Value::Float(*f),
                        })
                        .collect(),
                };
                self.tags(b, label, values, None, None)
            }
            PrefsInput::Color { value, presets } => {
                let text = match pending {
                    Some(Value::String(s)) => s,
                    _ => hex(*value),
                };
                self.palette(b, label, &text, presets.iter().copied())
            }
        };
        head.child(body)
    }

    pub(super) fn reset(&self, b: Binding) -> Button {
        let action = match &b.source {
            Source::Action(_, id) => Some(id),
            _ => None,
        };
        button(key((b.id, "reset", action)), "↺")
            .ghost()
            .tooltip("恢复默认")
            .accessibility_label("恢复默认")
            .disabled(self.locked())
            .on_click(self.cx.listener(move |p, _, window, cx| {
                p.discard(b.id, window, cx);
                p.discard(b.edit_id(true), window, cx);
                if p.prepare(&b, window, cx) {
                    p.submit(&b, None, cx);
                }
            }))
    }

    pub(super) fn toggle(&self, b: Binding, label: &str, on: bool) -> Switch {
        let checked = match self.panel.fields.pending(&b) {
            Some(Value::Bool(v)) => *v,
            _ => on,
        };
        Switch::new(b.id)
            .accessibility_label(label.to_owned())
            .checked(checked)
            .disabled(self.locked())
            .on_change(self.cx.listener(move |p, checked: &bool, window, cx| {
                if p.prepare(&b, window, cx) {
                    p.submit(&b, Some(Value::Bool(*checked)), cx);
                }
            }))
    }

    pub(super) fn secret(
        &mut self,
        b: &Binding,
        label: &str,
        saved: bool,
        masked: Option<&str>,
        placeholder: Option<&str>,
        clear: Binding,
    ) -> Div {
        let hint = if saved {
            masked.unwrap_or("已保存 · 输入可替换")
        } else {
            placeholder.unwrap_or("输入凭据")
        };
        row()
            .child(self.edit(b, Entry::Secret, String::new(), hint, label))
            .when(saved, |el| {
                el.child(
                    button(key((clear.id, "clear")), "清除")
                        .danger()
                        .disabled(self.locked())
                        .on_click(self.cx.listener(move |p, _, window, cx| {
                            p.discard(clear.id, window, cx);
                            if p.prepare(&clear, window, cx) {
                                p.send(clear.secret(None), cx);
                            }
                        })),
                )
            })
    }

    fn select(
        &mut self,
        b: &Binding,
        options: &[SelectOption],
        value: &Value,
        style: SelectStyle,
    ) -> Div {
        let c = self.panel.colors;
        let Some(selected) = options.iter().position(|o| choice(&o.value) == *value) else {
            return caption(c, "找不到当前选项").text_color(c.warning);
        };
        let id = options.iter().fold(b.id, |id, option| match &option.value {
            SelectValue::Integer(i) => key((id, "int", i, &option.label)),
            SelectValue::String(s) => key((id, "string", s, &option.label)),
        });
        let b = b.clone();
        let values: Arc<[_]> = options.iter().map(|o| choice(&o.value)).collect();
        self.panel.fields.visible.insert(id);
        let choose =
            move |p: &mut Panel, i: usize, window: &mut Window, cx: &mut Context<Panel>| {
                // 菜单能跨快照停留，选项已替换或字段已隐藏时拒绝旧回调。
                if p.fields.visible.contains(&id) && p.prepare(&b, window, cx) {
                    p.submit(&b, Some(values[i].clone()), cx);
                }
            };
        if style == SelectStyle::Segmented {
            return self.panel.choices(
                Choices::Segments(id),
                options.iter().map(|o| o.label.clone()),
                selected,
                choose,
                self.window,
                self.cx,
            );
        }
        let trigger = button(id, options[selected].label.clone()).dropdown_caret(true);
        if self.locked() {
            return row().child(trigger.disabled(true));
        }
        let panel = self.cx.weak_entity();
        let labels: Vec<_> = options.iter().map(|o| o.label.clone()).collect();
        row().child(trigger.dropdown_menu(move |mut menu, _, _| {
            for (i, label) in labels.iter().enumerate() {
                let panel = panel.clone();
                let choose = choose.clone();
                menu = menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(i == selected)
                        .on_click(move |_, window, cx| {
                            _ = panel.update(cx, |p, cx| choose(p, i, window, cx));
                        }),
                );
            }
            menu.scrollable(true)
        }))
    }

    fn palette(
        &mut self,
        b: &Binding,
        label: &str,
        text: &str,
        presets: impl Iterator<Item = Color>,
    ) -> Div {
        let c = self.panel.colors;
        let input = self.edit(b, Entry::Color, text.to_owned(), "#RRGGBB", label);
        let current = self
            .panel
            .fields
            .edits
            .get(&b.id)
            .and_then(|e| color(&e.state.read(self.cx).value()))
            .or_else(|| color(text));
        let defaults = [
            Color::ACCENT_DEFAULT,
            Color::SEMANTIC_POSITIVE,
            Color::SEMANTIC_WARNING,
            Color::SEMANTIC_DESTRUCTIVE,
        ];
        let mut seen = HashSet::new();
        let swatches =
            row()
                .flex_wrap()
                .children(
                    presets
                        .chain(defaults)
                        .filter(|s| seen.insert(*s))
                        .map(|s| {
                            let b = b.clone();
                            button(key((b.id, s)), if current == Some(s) { "✓" } else { "" })
                                .size(px(28.))
                                .p_0()
                                .bg(ink(s))
                                .border_1()
                                .border_color(c.line)
                                .text_color(if s.contrast_on_black() >= 4.5 {
                                    black()
                                } else {
                                    white()
                                })
                                .tooltip(hex(s))
                                .accessibility_label(hex(s))
                                .toggled(current == Some(s))
                                .disabled(self.locked())
                                .on_click(self.cx.listener(move |p, _, window, cx| {
                                    p.discard(b.id, window, cx);
                                    if p.prepare(&b, window, cx) {
                                        p.submit(&b, Some(Value::String(hex(s))), cx);
                                    }
                                }))
                        }),
                );
        column()
            .child(input)
            .child(swatches)
            .when_some(current, |el, s| {
                // 仅黑底样张使用对比度护栏，保存预设原色或用户键入的原文。
                let guarded = s.guarded_accent();
                let hint = if guarded == s {
                    "符合 4.5:1"
                } else {
                    "黑底自动提亮"
                };
                el.child(
                    row()
                        .flex_wrap()
                        .p(px(12.))
                        .rounded(px(8.))
                        .bg(c.stage)
                        .child(
                            row()
                                .justify_center()
                                .w(px(96.))
                                .h(px(24.))
                                .rounded_full()
                                .bg(black())
                                .border_1()
                                .border_color(c.line)
                                .text_color(ink(guarded))
                                .child(hex(guarded)),
                        )
                        .child(caption(
                            c,
                            format!("{:.2}:1 · {hint}", s.contrast_on_black()),
                        )),
                )
            })
    }

    fn tags(
        &mut self,
        b: &Binding,
        label: &str,
        values: Arc<[Value]>,
        kind: Option<TagItemType>,
        unit: Option<&str>,
    ) -> Div {
        let c = self.panel.colors;
        let id = b.id;
        let mut body = column();
        if !values.is_empty() {
            let list = List {
                binding: b.clone(),
                values: values.clone(),
            };
            // 排序后让键盘焦点跟随标签；仅同值同类型的重复项需要序号。
            let mut occurrences = HashMap::<u64, usize>::new();
            body = body.child(row().flex_wrap().children(values.iter().enumerate().map(
                |(i, v)| {
                    let text = match v {
                        Value::String(s) => s.clone(),
                        _ => summary(v),
                    } + unit.unwrap_or_default();
                    let name = key((id, &text, discriminant(v)));
                    let count = occurrences.entry(name).or_default();
                    *count += 1;
                    let item = key((name, *count));
                    let remove = list.clone();
                    let tag = row()
                        .max_w_full()
                        .gap_0()
                        .pl(px(8.))
                        .rounded_full()
                        .bg(c.elevated)
                        .border_1()
                        .border_color(c.line)
                        .child(self.grip(&list, item, i, &text, &text))
                        .child(
                            button(key((item, "remove")), "×")
                                .ghost()
                                .size(px(28.))
                                .p_0()
                                .accessibility_label(format!("移除 {text}"))
                                .disabled(self.locked())
                                .on_click(self.cx.listener(move |p, _, window, cx| {
                                    remove.change(i, None, p, window, cx)
                                })),
                        );
                    self.drop_target(tag, &list, i)
                },
            )));
        }
        // 动态标签允许混合类型；新增项不能按内容把 "001" 猜成数字。
        if kind.is_none() {
            body = body.child(self.tag_type(id));
        }
        let kind = kind.unwrap_or_else(|| {
            if self.panel.fields.number_tags.contains(&id) {
                TagItemType::Float
            } else {
                TagItemType::String
            }
        });
        body.child(self.edit(
            b,
            Entry::Tag(values, kind),
            String::new(),
            "输入后按 Enter 添加",
            label,
        ))
    }

    fn tag_type(&mut self, id: u64) -> Div {
        let numeric = self.panel.fields.number_tags.contains(&id);
        self.panel.choices(
            Choices::Segments(key((id, "type"))),
            ["文本", "数字"].into_iter(),
            usize::from(numeric),
            move |p, i, _, cx| {
                if i == 1 {
                    p.fields.number_tags.insert(id);
                } else {
                    p.fields.number_tags.remove(&id);
                }
                cx.notify();
            },
            self.window,
            self.cx,
        )
    }
}

#[derive(Clone)]
pub(super) struct List {
    pub binding: Binding,
    pub values: Arc<[Value]>,
}

impl List {
    fn change(
        &self,
        from: usize,
        to: Option<usize>,
        panel: &mut Panel,
        window: &mut Window,
        cx: &mut Context<Panel>,
    ) {
        let b = &self.binding;
        if to == Some(from) || !panel.prepare(b, window, cx) {
            return;
        }
        let latest = panel.fields.items(b, &self.values);
        // 失焦可能刚追加了标签，可以操作原来的前缀；已删除或换序的旧下标失效。
        if !latest.starts_with(&self.values)
            || from >= latest.len()
            || to.is_some_and(|i| i >= latest.len())
        {
            return;
        }
        let mut values = latest.to_vec();
        let item = values.remove(from);
        if let Some(i) = to {
            values.insert(i, item);
        }
        panel.submit(b, Some(Value::Array(values)), cx);
    }
}

struct Drag {
    id: u64,
    from: usize,
    values: Arc<[Value]>,
}

struct Grip(String, Colors);

impl Render for Grip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .p(px(8.))
            .rounded(px(6.))
            .bg(self.1.elevated)
            .text_color(self.1.text)
            .child(self.0.clone())
    }
}

impl Form<'_, '_> {
    pub(super) fn grip(
        &self,
        list: &List,
        item: u64,
        from: usize,
        text: &str,
        label: &str,
    ) -> impl IntoElement + use<> {
        let list = list.clone();
        let c = self.panel.colors;
        let text = text.to_owned();
        let drag = Drag {
            id: list.binding.id,
            from,
            values: list.values.clone(),
        };
        focus_target(div())
            .id(item)
            .min_w_0()
            .truncate()
            .child(text.clone())
            .when(!self.locked(), |el| {
                el.focusable()
                    .tab_stop(true)
                    .role(Role::ListItem)
                    .aria_label(format!("拖动或按方向键排序 {label}"))
                    .cursor(CursorStyle::OpenHand)
                    .focus_visible(|s| s.border_1().border_color(c.accent))
                    .on_drag(drag, move |_, _, _, cx| cx.new(|_| Grip(text.clone(), c)))
                    .on_key_down(
                        self.cx
                            .listener(move |p, event: &KeyDownEvent, window, cx| {
                                let to = match event.keystroke.key.as_str() {
                                    "left" | "up" => from.saturating_sub(1),
                                    "right" | "down" => from + 1,
                                    _ => return,
                                };
                                list.change(from, Some(to), p, window, cx);
                                cx.stop_propagation();
                            }),
                    )
            })
    }

    pub(super) fn drop_target(&self, el: Div, list: &List, to: usize) -> Div {
        let list = list.clone();
        let id = list.binding.id;
        let c = self.panel.colors;
        el.when(!self.locked(), |el| {
            el.drag_over::<Drag>(move |s, drag, _, _| {
                if drag.id == id {
                    s.border_color(c.accent)
                } else {
                    s
                }
            })
            .on_drop(self.cx.listener(move |p, drag: &Drag, window, cx| {
                if drag.id != id {
                    return;
                }
                let appended = matches!(
                    p.fields.pending(&list.binding),
                    Some(Value::Array(v)) if v.starts_with(&drag.values)
                );
                if drag.values == list.values || appended {
                    list.change(drag.from, Some(to), p, window, cx);
                }
            }))
        })
    }
}
