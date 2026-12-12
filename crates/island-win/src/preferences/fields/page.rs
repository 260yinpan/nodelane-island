use super::*;
use controls::List;
use gpui_component::progress::Progress;
use island_core::prefs::Empty as EmptyState;

// 命名动作可跨快照保留草稿，内联动作只属于创建它的那一版页面。
fn identity(node: &PrefsNode) -> u64 {
    let kind = discriminant(node);
    match node {
        PrefsNode::Input {
            label,
            field,
            on_change,
        } => key((kind, label, discriminant(field), on_change)),
        PrefsNode::SecretInput {
            label,
            on_change,
            on_clear,
            ..
        } => key((kind, label, on_change, on_clear)),
        PrefsNode::RangePair { on_change, .. } => key((kind, on_change)),
        PrefsNode::TemplatePicker { on_select, .. } => key((kind, on_select)),
        PrefsNode::Collection { on_reorder, .. } => key((kind, on_reorder)),
        PrefsNode::Row { title, .. } | PrefsNode::Section { title, .. } => key((kind, title)),
        PrefsNode::ManagedSetting { key: name } => key((kind, name)),
        PrefsNode::ManagedSettingsSection { title, .. } => key((kind, title)),
        PrefsNode::EntityItem(item) => key((kind, &item.id)),
        PrefsNode::Action(a) => key((kind, &a.label, &a.on_click)),
        _ => key(kind),
    }
}

fn icon(name: &str) -> Div {
    div()
        .font_family("Segoe Fluent Icons")
        .child(symbol_glyph(name).to_string())
}

fn badge(c: Colors, b: &Badge) -> Div {
    row()
        .px(px(8.))
        .py(px(4.))
        .rounded(px(4.))
        .gap(px(4.))
        .bg(c.elevated)
        .border_1()
        .border_color(c.line)
        .text_color(c.tone(b.tone))
        .text_size(px(11.))
        .line_height(px(14.))
        .font_weight(FontWeight::MEDIUM)
        .children(b.icon.as_deref().map(icon))
        .child(b.text.clone())
}

fn meter(id: u64, c: Colors, m: &Meter) -> Div {
    let color = c.tone(m.tone);
    let label = match (&m.text, &m.sub) {
        (Some(text), Some(sub)) => Some(format!("{text} · {sub}")),
        _ => m.text.clone().or_else(|| m.sub.clone()),
    };
    let track = Progress::new(id)
        .xsmall()
        .color(color)
        .accessibility_label(label.clone().unwrap_or_else(|| "进度".into()))
        .value((m.value / m.max * 100.) as f32);
    row()
        .child(
            div()
                .relative()
                .flex_1()
                .child(track)
                .children(m.markers.iter().map(|v| {
                    div()
                        .absolute()
                        .left(relative((v / m.max) as f32))
                        .top(px(-4.))
                        .w(px(1.))
                        .h(px(12.))
                        .bg(c.text)
                })),
        )
        .children(label.map(|text| caption(c, text).text_color(color)))
}

impl Panel {
    pub(in super::super) fn nodes(
        &mut self,
        plugin: &Plugin,
        session: &Session,
        nodes: &[PrefsNode],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(page) = session
            .page
            .as_deref()
            .filter(|_| session.plugin == plugin.id)
        else {
            return column();
        };
        let tab = page
            .tabs
            .iter()
            .find(|t| std::ptr::eq(t.children.as_slice(), nodes))
            .map(|t| &t.id);
        let scope = key((
            &plugin.id,
            session.id,
            plugin.generation,
            tab,
            page.subview.as_ref().map(|s| &s.title),
        ));
        self.fields.begin(scope, &self.snapshot, Some(session));
        let mut form = Form {
            panel: self,
            plugin,
            window,
            cx,
        };
        let body = form.children(session, scope, nodes);
        self.fields.finish(window, cx);
        if self.fields.confirm {
            column()
                .child(
                    caption(self.colors, "表单已更新，请再次确认操作")
                        .text_color(self.colors.warning),
                )
                .child(body)
        } else {
            body
        }
    }

    pub(in super::super) fn field_actions(
        &self,
        session: &Session,
        actions: &[PrefsAction],
        cx: &mut Context<Self>,
    ) -> Div {
        row().flex_wrap().children(
            actions
                .iter()
                .enumerate()
                .map(|(i, a)| self.field_action(key((session.id, i)), session, a, cx)),
        )
    }

    fn field_action(
        &self,
        scope: u64,
        session: &Session,
        action: &PrefsAction,
        cx: &Context<Self>,
    ) -> Button {
        let id = key((
            scope,
            &action.on_click,
            &action.label,
            discriminant(&action.style),
        ));
        let binding = Binding::action(id, session, &action.on_click);
        let cancel = session
            .page
            .as_ref()
            .and_then(|p| p.subview.as_ref())
            .is_some_and(|sub| sub.on_close == action.on_click);
        let label = if action.loading && self.reduced {
            "处理中…".to_owned()
        } else {
            action.label.clone()
        };
        let btn = button(id, label)
            .disabled(action.disabled || action.loading || self.snapshot.config_error.is_some())
            .loading(action.loading && !self.reduced)
            .when_some(
                action.icon.as_deref().filter(|_| !action.loading),
                |btn, name| btn.child(icon(name)),
            )
            .on_click(cx.listener(move |p, _, window, cx| {
                if cancel {
                    p.back(window, cx);
                } else if p.prepare(&binding, window, cx) {
                    p.send(binding.command(None), cx);
                }
            }));
        match action.style {
            ActionStyle::Primary => btn.primary(),
            ActionStyle::Secondary => btn,
            ActionStyle::Destructive => btn.danger(),
            ActionStyle::Subtle => btn.ghost(),
        }
    }
}

impl Form<'_, '_> {
    fn children(&mut self, session: &Session, scope: u64, nodes: &[PrefsNode]) -> Div {
        let mut counts = HashMap::<_, usize>::new();
        for node in nodes {
            *counts.entry(identity(node)).or_default() += 1;
        }
        let mut body = column();
        for (i, node) in nodes.iter().enumerate() {
            let name = identity(node);
            // 同回调同标签没有稳定身份；数量减少也不能把第一个凭据草稿交给剩下的项。
            let duplicate = (counts[&name] > 1).then_some((self.panel.fields.page.as_ptr(), i));
            let id = key((scope, name, duplicate));
            let section = matches!(
                node,
                PrefsNode::Section { .. } | PrefsNode::ManagedSettingsSection { .. }
            );
            let child = self.node(session, id, node);
            body = body.child(child.when(section && i != 0, |d| d.mt(px(12.))));
        }
        body
    }

    fn node(&mut self, session: &Session, id: u64, node: &PrefsNode) -> Div {
        let c = self.panel.colors;
        match node {
            PrefsNode::Section {
                title,
                description,
                collapsible,
                actions,
                children,
            } => {
                let open = !*collapsible || !self.panel.fields.collapsed.contains(&id);
                let mut body = column();
                if *collapsible {
                    body = body.child(
                        button(id, format!("{}  {title}", if open { "⌃" } else { "⌄" }))
                            .ghost()
                            .aria_expanded(open)
                            .justify_start()
                            .on_click(self.cx.listener(move |p, _, window, cx| {
                                if !p.blur_field(window, cx) {
                                    return;
                                }
                                if !p.fields.collapsed.remove(&id) {
                                    p.fields.collapsed.insert(id);
                                }
                                cx.notify();
                            })),
                    );
                } else {
                    body = body.child(heading(title.clone()));
                }
                if open {
                    body = body.children(description.clone().map(|s| caption(c, s)));
                    if !actions.is_empty() {
                        body = body.child(
                            div()
                                .id(key((id, "actions")))
                                .child(self.panel.field_actions(session, actions, self.cx)),
                        );
                    }
                    body = body.child(self.children(session, id, children));
                }
                body
            }
            PrefsNode::Row {
                title,
                description,
                icon: symbol,
                badge: mark,
                modified,
                on_reset,
                trailing,
            } => {
                let mut tail = trailing.as_deref();
                let child = key((id, tail.map(identity)));
                let mut head = row()
                    .flex_wrap()
                    .children(symbol.as_deref().map(icon))
                    .when(*modified, |d| {
                        d.child(div().text_color(c.accent).child("•"))
                    })
                    .child(div().flex_1().min_w_0().child(title.clone()))
                    .children(mark.as_ref().map(|m| badge(c, m)))
                    .children(
                        on_reset
                            .as_ref()
                            .map(|a| self.reset(Binding::action(child, session, a))),
                    );
                if let Some(PrefsNode::Input {
                    field: PrefsInput::Toggle(on),
                    on_change,
                    ..
                }) = tail
                {
                    head = focus_target(head).child(self.toggle(
                        Binding::action(child, session, on_change),
                        title,
                        *on,
                    ));
                    tail = None;
                }
                let body = card(c)
                    .child(head)
                    .children(description.clone().map(|s| caption(c, s)));
                match tail {
                    Some(
                        control @ (PrefsNode::Input { .. }
                        | PrefsNode::SecretInput { .. }
                        | PrefsNode::RangePair { .. }
                        | PrefsNode::Meter(_)),
                    ) => body.child(self.control(session, child, control, title)),
                    Some(control @ (PrefsNode::Badge(_) | PrefsNode::Action(_))) => {
                        body.child(self.node(session, child, control))
                    }
                    Some(nested) => column()
                        .child(body)
                        .child(self.node(session, child, nested)),
                    None => body,
                }
            }
            PrefsNode::Empty(empty) => self.empty(session, id, empty),
            PrefsNode::SummaryStrip(items) => card(c).child(
                row()
                    .items_start()
                    .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
                    .children(items.iter().map(|m| {
                        let color = if m.tone == PrefsTone::Neutral {
                            c.text
                        } else {
                            c.tone(m.tone)
                        };
                        column()
                            .flex_1()
                            .gap_0()
                            .child(
                                row()
                                    .children(m.icon.as_deref().map(icon))
                                    .child(caption(c, m.label.clone())),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(color)
                                    .child(m.value.clone()),
                            )
                            .children(m.sub.clone().map(|s| caption(c, s)))
                    })),
            ),
            PrefsNode::Badge(b) => row().child(badge(c, b)),
            PrefsNode::Callout {
                tone,
                title,
                message,
                action,
            } => card(c)
                .border_color(c.tone(*tone))
                .child(heading(title.clone()).text_color(c.tone(*tone)))
                .children(message.clone().map(|s| caption(c, s).text_color(c.text)))
                .children(
                    action
                        .as_ref()
                        .map(|a| row().child(self.panel.field_action(id, session, a, self.cx))),
                ),
            PrefsNode::IslandPreview(response) => {
                self.panel
                    .stage(id, response.clone(), None, &self.plugin.name, self.cx)
            }
            PrefsNode::Collection {
                items,
                empty,
                reorderable,
                on_reorder,
            } => {
                if items.is_empty() {
                    return empty
                        .as_ref()
                        .map_or_else(column, |e| self.empty(session, id, e));
                }
                let list = on_reorder.as_ref().filter(|_| *reorderable).map(|a| {
                    let binding = Binding::action(id, session, a);
                    let values = self
                        .panel
                        .fields
                        .pending(&binding)
                        .and_then(|v| {
                            if let Value::Array(order) = v {
                                Some(Arc::from(order.as_slice()))
                            } else {
                                None
                            }
                        })
                        .unwrap_or_else(|| {
                            items
                                .iter()
                                .map(|item| Value::String(item.id.clone()))
                                .collect()
                        });
                    List { binding, values }
                });
                let mut body = column();
                if let Some(list) = list {
                    let by_id: HashMap<_, _> = items.iter().map(|i| (&i.id, i)).collect();
                    for (i, value) in list.values.iter().enumerate() {
                        if let Value::String(name) = value
                            && let Some(item) = by_id.get(name)
                        {
                            let entry =
                                self.entity(session, key((id, name)), item, Some((&list, i)));
                            body = body.child(self.drop_target(entry, &list, i));
                        }
                    }
                    body
                } else {
                    body.children(
                        items
                            .iter()
                            .map(|item| self.entity(session, key((id, &item.id)), item, None)),
                    )
                }
            }
            PrefsNode::EntityItem(item) => self.entity(session, id, item, None),
            PrefsNode::TemplatePicker { items, on_select } => {
                column().children(items.iter().map(|item| {
                    let b = Binding::action(key((id, &item.id, &item.title)), session, on_select);
                    let value = Value::String(item.id.clone());
                    card(c)
                        .child(
                            row().children(item.icon.as_deref().map(icon)).child(
                                button(b.id, item.title.clone())
                                    .disabled(self.locked())
                                    .on_click(self.cx.listener(move |p, _, window, cx| {
                                        if p.prepare(&b, window, cx) {
                                            p.send(b.command(Some(value.clone())), cx);
                                        }
                                    })),
                            ),
                        )
                        .children(item.description.clone().map(|s| caption(c, s)))
                }))
            }
            PrefsNode::ManagedSetting { key: name } => self.managed(id, name),
            PrefsNode::ManagedSettingsSection { title, keys } => {
                let mut body = column().children(title.clone().map(heading));
                if let Some(keys) = keys {
                    for (i, name) in keys.iter().enumerate() {
                        body = body.child(self.managed(key((id, i)), name));
                    }
                } else {
                    for (name, _) in self.plugin.schema.iter() {
                        body = body.child(self.managed(id, name));
                    }
                }
                body
            }
            PrefsNode::Action(a) => row().child(self.panel.field_action(id, session, a, self.cx)),
            PrefsNode::Input { .. }
            | PrefsNode::RangePair { .. }
            | PrefsNode::SecretInput { .. }
            | PrefsNode::Meter(_) => card(c).child(self.control(session, id, node, "")),
        }
    }

    fn control(&mut self, session: &Session, id: u64, node: &PrefsNode, title: &str) -> Div {
        let bind = |action| Binding::action(id, session, action);
        match node {
            PrefsNode::Input {
                field,
                label,
                on_change,
            } => self.dynamic_input(&bind(on_change), label.as_deref(), title, field),
            PrefsNode::SecretInput {
                label,
                has_value,
                masked_hint,
                placeholder,
                on_change,
                on_clear,
            } => column()
                .when(label != title, |d| d.child(label.clone()))
                .child(self.secret(
                    &bind(on_change),
                    label,
                    *has_value,
                    masked_hint.as_deref(),
                    placeholder.as_deref(),
                    bind(on_clear),
                )),
            PrefsNode::RangePair {
                low,
                high,
                bounds,
                on_change,
                on_reset,
            } => {
                let scale = Scale::dynamic(*low, Some(*high), bounds);
                row()
                    .child(div().flex_1().min_w_0().child(self.numeric(
                        &bind(on_change),
                        "关联阈值",
                        scale,
                        bounds.unit.as_deref(),
                        true,
                    )))
                    .children(on_reset.as_ref().map(|a| self.reset(bind(a))))
            }
            PrefsNode::Meter(m) => meter(id, self.panel.colors, m),
            _ => unreachable!("仅输入和计量构件嵌入设置行"),
        }
    }

    fn empty(&self, session: &Session, id: u64, empty: &EmptyState) -> Div {
        let c = self.panel.colors;
        let actions = empty.primary_action.iter().chain(&empty.quick_picks);
        card(c)
            .child(
                row()
                    .child(icon(&empty.icon))
                    .child(heading(empty.title.clone())),
            )
            .child(caption(c, empty.description.clone()))
            .child(
                row().flex_wrap().children(
                    actions
                        .enumerate()
                        .map(|(i, a)| self.panel.field_action(key((id, i)), session, a, self.cx)),
                ),
            )
    }

    fn entity(
        &self,
        session: &Session,
        id: u64,
        item: &EntityItem,
        list: Option<(&List, usize)>,
    ) -> Div {
        let c = self.panel.colors;
        let color = if item.status_tone == PrefsTone::Neutral {
            c.text
        } else {
            c.tone(item.status_tone)
        };
        let mut head = focus_target(row())
            .flex_wrap()
            .when_some(list, |el, (list, i)| {
                el.child(self.grip(list, key((id, "grip")), i, "⠿", &item.title))
            })
            .children(item.icon.as_deref().map(icon))
            .child(
                column()
                    .flex_1()
                    .gap_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(item.title.clone()),
                    )
                    .children(item.subtitle.clone().map(|s| caption(c, s))),
            )
            .children(item.badges.iter().map(|b| badge(c, b)))
            .children(
                item.quick_actions
                    .iter()
                    .enumerate()
                    .map(|(i, a)| self.panel.field_action(key((id, i)), session, a, self.cx)),
            );
        for (label, action) in [("编辑", &item.on_edit), ("删除", &item.on_delete)] {
            if let Some(a) = action {
                let b = Binding::action(key((id, label, a)), session, a);
                head = head.child(
                    button(b.id, label)
                        .when(label == "删除", |btn| btn.danger())
                        .disabled(self.locked())
                        .on_click(self.cx.listener(move |p, _, window, cx| {
                            if p.prepare(&b, window, cx) {
                                p.send(b.command(None), cx);
                            }
                        })),
                );
            }
        }
        let toggle = key((id, "toggle", &item.on_toggle));
        if let Some(action) = &item.on_toggle {
            head = head.child(self.toggle(
                Binding::action(toggle, session, action),
                &item.title,
                item.enabled.unwrap_or(true),
            ));
        } else if let Some(on) = item.enabled {
            head = head.child(
                Switch::new(toggle)
                    .checked(on)
                    .disabled(true)
                    .accessibility_label(item.title.clone()),
            );
        }
        card(c)
            .child(head)
            .children(item.meter.as_ref().map(|m| meter(key((id, "meter")), c, m)))
    }
}
