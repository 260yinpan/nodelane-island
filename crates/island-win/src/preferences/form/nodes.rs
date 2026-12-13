//! 插件业务构件。标题、操作和字段按声明组合，页面与动作都由当前会话提供。
use super::*;
use controls::{Control, List};
use gpui_component::{
    Sizable,
    button::{Button, ButtonVariants},
    progress::Progress,
};
use island_core::prefs::{
    Action as PrefsAction, ActionStyle, Badge, Empty as EmptyState, EntityItem, Meter, PrefsInput,
    PrefsNode as Node, PrefsTone, SymbolId,
};

fn identity(node: &Node, page: &Weak<PrefsPage>) -> u64 {
    let kind = discriminant(node);
    match node {
        Node::Input {
            label,
            field,
            on_change,
        } => key((kind, label, discriminant(field), on_change)),
        Node::SecretInput {
            label, on_change, ..
        } => key((kind, label, on_change, page.as_ptr())),
        Node::RangePair { on_change, .. } => key((kind, on_change)),
        Node::Row { title, .. } | Node::Section { title, .. } => key((kind, title)),
        Node::EntityItem(item) => key((kind, &item.id)),
        Node::Collection { on_reorder, .. } => key((kind, on_reorder)),
        Node::TemplatePicker { on_select, .. } => key((kind, on_select)),
        Node::ManagedSetting { key: name } => key((kind, name)),
        Node::ManagedSettingsSection { title, .. } => key((kind, title)),
        Node::Action(a) => key((kind, &a.on_click, &a.label)),
        _ => key(kind),
    }
}

fn child_ids(scope: u64, page: &Weak<PrefsPage>, nodes: &[Node]) -> Vec<u64> {
    // 普通命名输入可跨重建保留草稿；重名项和凭据只能在本页复用。
    let mut counts = HashMap::<_, usize>::new();
    let mut ids: Vec<_> = nodes.iter().map(|node| identity(node, page)).collect();
    for id in &ids {
        *counts.entry(*id).or_default() += 1;
    }
    for (index, id) in ids.iter_mut().enumerate() {
        let duplicate = (counts[id] > 1).then_some((page.as_ptr(), index));
        *id = key((scope, *id, duplicate));
    }
    ids
}

fn symbol(id: SymbolId) -> Div {
    icon(id.glyph().to_string())
}

fn badge(c: Colors, badge: &Badge) -> Div {
    let ink = c.tone(badge.tone);
    row()
        .max_w_full()
        .gap(space::XS)
        .px(space::SM)
        .py(field::BADGE_Y)
        .rounded(radius::CONTROL)
        .bg(tint(ink))
        .text_color(ink)
        .children(badge.icon.map(symbol))
        .child(caption(c, badge.text.clone()).text_color(ink))
}

fn meter(c: Colors, id: u64, m: &Meter) -> Div {
    let ink = c.tone(m.tone);
    let text = m
        .text
        .clone()
        .unwrap_or_else(|| format!("{} / {}", m.value, m.max));
    let bar = Progress::new(id)
        .with_size(field::METER_HEIGHT)
        .color(ink)
        .accessibility_label(text.clone())
        .value((m.value / m.max * 100.) as f32);
    column()
        .child(
            row()
                .flex_wrap()
                .justify_between()
                .child(caption(c, text).text_color(ink))
                .children(m.sub.clone().map(|s| caption(c, s))),
        )
        .child(
            div()
                .relative()
                .w_full()
                .child(bar)
                .children(m.markers.iter().map(|mark| {
                    div()
                        .absolute()
                        .left(relative((mark / m.max) as f32))
                        .top(-field::MARKER_OVERHANG)
                        .w(stroke::LINE)
                        .h(field::METER_HEIGHT + field::MARKER_OVERHANG * 2.)
                        .bg(c.text)
                })),
        )
}

fn rows(c: Colors, mut items: impl Iterator<Item = Div>) -> Div {
    let Some(first) = items.next() else {
        return column();
    };
    items.fold(group(c).child(first), |g, item| {
        g.child(divider(c)).child(item)
    })
}

impl Panel {
    pub(in super::super) fn business(
        &mut self,
        plugin: &Plugin,
        session: &Session,
        tab: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(page) = session
            .page
            .as_ref()
            .filter(|_| plugin.id == session.plugin)
        else {
            return column();
        };
        let draft = page.subview.as_ref();
        let (name, children, actions) = if let Some(sub) = draft {
            (&sub.title, &sub.children, &sub.footer_actions)
        } else if let Some(tab) = page.tabs.get(tab) {
            (&tab.id, &tab.children, &tab.actions)
        } else {
            return column();
        };
        let scope = key((
            &plugin.id,
            plugin.generation,
            session.id,
            draft.is_some(),
            name,
        ));
        self.fields
            .begin(scope, &self.snapshot, Some(session), self.received);
        let c = self.colors;
        let mut body = column().gap(space::LG).whitespace_normal();
        if let Some(draft) = draft {
            body = body.child(row().child(heading(draft.title.clone()).flex_1()).child(
                button(key((scope, "cancel")), "取消").on_click(cx.listener(|p, _, w, cx| {
                    p.cancel_draft(w, cx);
                })),
            ));
        }
        if self.fields.confirm {
            body = body.child(info_bar(
                c,
                Severity::Warning,
                "表单已更新，请重新确认操作。",
            ));
        }
        let mut form = Form {
            panel: self,
            plugin,
            window,
            cx,
        };
        let buttons =
            (!actions.is_empty()).then(|| form.actions(session, scope, actions).justify_end());
        if draft.is_some() {
            body.child(form.compose(session, scope, children))
                .children(buttons)
        } else {
            body.children(buttons)
                .child(form.compose(session, scope, children))
        }
    }
}

impl Form<'_, '_> {
    fn bind(&mut self, session: &Session, id: u64, action: &ActionId) -> Binding {
        self.panel
            .fields
            .bind(id, Source::Action(session.id, action.clone()))
    }

    fn command_button(
        &self,
        button: Button,
        b: Binding,
        payload: Option<Value>,
        danger: Option<(String, String, &'static str)>,
    ) -> Button {
        let pending = matches!(&b.source, Source::Action(session, action)
            if self.panel.submitted.contains(&key((session, action))));
        button
            .disabled(self.locked() || pending)
            .on_click(self.cx.listener(move |p, _, w, cx| {
                if !p.prepare(&b, w, cx) {
                    return;
                }
                let command = b.command(payload.clone());
                if let Some(prompt) = &danger {
                    p.confirm_field(&b, prompt.clone(), command, w, cx);
                } else {
                    p.send(command, cx);
                }
            }))
    }

    fn action(&mut self, session: &Session, scope: u64, a: &PrefsAction) -> Button {
        let id = key((scope, &a.on_click, &a.label, discriminant(&a.style)));
        let label = if a.loading && self.panel.reduced {
            format!("{}（处理中）", a.label)
        } else {
            a.label.clone()
        };
        let btn = button(id, label)
            .max_w_full()
            .when_some(a.icon.filter(|_| !a.loading), |btn, s| btn.child(symbol(s)))
            .loading(a.loading && !self.panel.reduced);
        let btn = match a.style {
            ActionStyle::Primary => btn.primary(),
            ActionStyle::Secondary => btn,
            ActionStyle::Destructive => btn.danger().outline(),
            ActionStyle::Subtle => btn.ghost(),
        };
        if a.disabled || a.loading {
            return btn.disabled(true);
        }
        // 草稿取消复用 on_close，即便字段无效，也不应触发一次隐式保存。
        if session
            .page
            .as_ref()
            .and_then(|p| p.subview.as_ref())
            .is_some_and(|d| d.on_close == a.on_click)
        {
            return btn.on_click(self.cx.listener(|p, _, w, cx| {
                p.cancel_draft(w, cx);
            }));
        }
        let binding = self.bind(session, id, &a.on_click);
        let danger = (a.style == ActionStyle::Destructive).then(|| {
            (
                format!("确认“{}”？", a.label),
                format!("将由“{}”执行此操作，更改可能无法撤销。", self.plugin.name),
                "继续",
            )
        });
        self.command_button(btn, binding, None, danger)
    }

    fn actions(&mut self, session: &Session, scope: u64, actions: &[PrefsAction]) -> Div {
        row().flex_wrap().max_w_full().children(
            actions
                .iter()
                .enumerate()
                .map(|(i, a)| self.action(session, key((scope, "actions", i)), a)),
        )
    }

    fn compose(&mut self, session: &Session, scope: u64, nodes: &[Node]) -> Div {
        let c = self.panel.colors;
        let mut body = column().gap(space::LG);
        let is_row = |node: &Node| {
            matches!(
                node,
                Node::Row { .. }
                    | Node::Input { .. }
                    | Node::SecretInput { .. }
                    | Node::RangePair { .. }
                    | Node::ManagedSetting { .. }
                    | Node::EntityItem(_)
            )
        };
        let ids = child_ids(scope, &self.panel.fields.page, nodes);
        let mut ids = ids.into_iter();
        // 只合并相邻设置行；分节、预览、提示等仍按插件声明顺序独立排版。
        for chunk in nodes.chunk_by(|a, b| is_row(a) && is_row(b)) {
            let items = chunk
                .iter()
                .zip(&mut ids)
                .map(|(node, id)| self.node(session, id, node));
            body = if is_row(&chunk[0]) {
                body.child(rows(c, items))
            } else {
                body.children(items)
            };
        }
        body
    }

    fn node(&mut self, session: &Session, id: u64, node: &Node) -> Div {
        let c = self.panel.colors;
        match node {
            Node::Section {
                title,
                description,
                collapsible,
                actions,
                children,
            } => {
                let mut head = row()
                    .flex_wrap()
                    .child(heading(title.clone()).flex_1().min_w(field::HEADING_MIN));
                if *collapsible {
                    let (open, button) = self.disclosure(id, title, true);
                    head = head.child(button);
                    if !open {
                        return head;
                    }
                }
                if !actions.is_empty() {
                    head = head.child(self.actions(session, id, actions));
                }
                column()
                    .child(head)
                    .children(description.clone().map(|s| caption(c, s)))
                    .child(self.compose(session, id, children))
            }
            Node::Row {
                title,
                description,
                icon,
                badge: mark,
                modified,
                on_reset,
                trailing,
            } => {
                let tail = trailing.as_deref();
                let child = key((id, tail.map(|n| identity(n, &self.panel.fields.page))));
                let mut control = match tail {
                    Some(n) => self.trailing(session, child, n, title),
                    None => Control::inline(row()),
                };
                control.trailing = row()
                    .max_w_full()
                    .flex_wrap()
                    .justify_end()
                    .when(*modified, |el| {
                        el.child(caption(c, "已修改").text_color(c.accent))
                    })
                    .children(mark.as_ref().map(|b| badge(c, b)))
                    .child(control.trailing);
                let reset = on_reset.as_ref().or_else(|| range_reset(tail)).map(|a| {
                    let b = self.bind(session, child, a);
                    self.reset(b, title)
                });
                let field = control.row(c, title, description.as_deref(), reset);
                if let Some(icon) = icon {
                    row()
                        .gap_0()
                        .pl(space::CARD_X)
                        .child(symbol(*icon))
                        .child(field.flex_1())
                } else {
                    field
                }
            }
            Node::Input { .. } | Node::RangePair { .. } | Node::SecretInput { .. } => {
                let label = input_label(node);
                let reset = range_reset(Some(node)).map(|a| {
                    let b = self.bind(session, id, a);
                    self.reset(b, label)
                });
                self.trailing(session, id, node, label)
                    .row(c, label, None, reset)
            }
            // 草稿里的所有更改都须经过显式保存，包括嵌套行中的字段。
            Node::ManagedSetting { .. } | Node::ManagedSettingsSection { .. }
                if session
                    .page
                    .as_ref()
                    .is_some_and(|page| page.subview.is_some()) =>
            {
                caption(c, "草稿中不能直接修改托管设置").text_color(c.warning)
            }
            Node::ManagedSetting { key: name } => self.managed(id, name),
            Node::ManagedSettingsSection { keys, title } => {
                let block = if let Some(keys) = keys {
                    rows(
                        c,
                        keys.iter()
                            .enumerate()
                            .map(|(i, name)| self.managed(key((id, i)), name)),
                    )
                } else {
                    let plugin = self.plugin;
                    rows(
                        c,
                        plugin.schema.iter().map(|(name, _)| self.managed(id, name)),
                    )
                };
                column().children(title.clone().map(heading)).child(block)
            }
            Node::Action(a) => row().child(self.action(session, id, a)),
            Node::Badge(b) => row().child(badge(c, b)),
            Node::Meter(m) => card(c).child(meter(c, id, m)),
            Node::SummaryStrip(metrics) => {
                card(c)
                    .flex_row()
                    .flex_wrap()
                    .items_start()
                    .children(metrics.iter().map(|m| {
                        column()
                            .flex_1()
                            .min_w(field::METRIC_MIN)
                            .gap(field::METRIC_GAP)
                            .child(
                                row()
                                    .children(m.icon.map(symbol))
                                    .child(caption(c, m.label.clone())),
                            )
                            .child(heading(m.value.clone()).text_color(c.tone(m.tone)))
                            .children(m.sub.clone().map(|s| caption(c, s)))
                    }))
            }
            Node::Callout {
                tone,
                title,
                message,
                action,
            } => {
                let severity = match tone {
                    PrefsTone::Neutral | PrefsTone::Accent => Severity::Info,
                    PrefsTone::Positive => Severity::Success,
                    PrefsTone::Warning => Severity::Warning,
                    PrefsTone::Destructive => Severity::Error,
                };
                let text = match message {
                    Some(s) => format!("{title}\n{s}"),
                    None => title.clone(),
                };
                // InfoBar 按调用点标识播报节点；同页多条反馈各自需要独立的父级。
                div().child(
                    info_bar(c, severity, text)
                        .id(id)
                        .flex_wrap()
                        .children(action.as_ref().map(|a| self.action(session, id, a))),
                )
            }
            Node::IslandPreview(response) => {
                self.panel
                    .stage(id, response.clone(), None, &self.plugin.name, self.cx)
            }
            Node::Empty(empty) => self.empty_state(session, id, empty),
            Node::EntityItem(item) => self.entity(session, id, item, None),
            Node::Collection {
                items,
                empty,
                reorderable,
                on_reorder,
            } => {
                if items.is_empty() {
                    return empty
                        .as_ref()
                        .map_or_else(column, |e| self.empty_state(session, id, e));
                }
                let Some(action) = on_reorder.as_ref().filter(|_| *reorderable) else {
                    return rows(
                        c,
                        items
                            .iter()
                            .map(|item| self.entity(session, key((id, &item.id)), item, None)),
                    );
                };
                let binding = self.bind(session, id, action);
                let values = match self.panel.fields.pending(&binding) {
                    Some(Value::Array(order)) => Arc::from(order.as_slice()),
                    _ => items
                        .iter()
                        .map(|item| Value::String(item.id.clone()))
                        .collect(),
                };
                let list = List { binding, values };
                let by_id: HashMap<_, _> = items.iter().map(|item| (&item.id, item)).collect();
                rows(
                    c,
                    list.values.iter().enumerate().filter_map(|(i, value)| {
                        let Value::String(name) = value else {
                            return None;
                        };
                        let item = self.entity(
                            session,
                            key((id, name)),
                            by_id.get(name)?,
                            Some((&list, i)),
                        );
                        Some(self.drop_target(item, &list, i))
                    }),
                )
            }
            Node::TemplatePicker { items, on_select } => rows(
                c,
                items.iter().map(|item| {
                    let id = key((id, &item.id));
                    let binding = self.bind(session, id, on_select);
                    let pick =
                        button(id, "选择").accessibility_label(format!("选择{}", item.title));
                    let select = self.command_button(
                        pick,
                        binding,
                        Some(Value::String(item.id.clone())),
                        None,
                    );
                    row()
                        .gap_0()
                        .when_some(item.icon, |el, s| el.pl(space::CARD_X).child(symbol(s)))
                        .child(
                            setting(c, item.title.clone(), item.description.as_deref(), select)
                                .flex_1(),
                        )
                }),
            ),
        }
    }

    fn trailing(&mut self, session: &Session, id: u64, node: &Node, title: &str) -> Control {
        match node {
            Node::Input {
                label,
                field,
                on_change,
            } => {
                let b = self.bind(session, id, on_change);
                self.dynamic_input(
                    &b,
                    label.as_deref().filter(|s| !s.is_empty()).unwrap_or(title),
                    field,
                )
            }
            Node::SecretInput {
                label,
                has_value,
                masked_hint,
                placeholder,
                on_change,
                on_clear,
            } => {
                if !matches!(
                    on_change,
                    ActionId::SecretNamed(_) | ActionId::SecretInline(_)
                ) {
                    return Control::inline(caption(self.panel.colors, "凭据输入动作无效"));
                }
                let change = self.bind(session, id, on_change);
                self.secret(
                    &change,
                    label,
                    *has_value,
                    masked_hint.as_deref(),
                    placeholder.as_deref(),
                    Source::Action(session.id, on_clear.clone()),
                )
            }
            Node::RangePair {
                low,
                high,
                bounds,
                on_change,
                ..
            } => {
                let b = self.bind(session, id, on_change);
                self.numeric(
                    &b,
                    title,
                    Scale::dynamic(*low, Some(*high), bounds),
                    bounds.unit.as_deref(),
                    true,
                )
            }
            Node::Meter(m) => {
                Control::inline(meter(self.panel.colors, id, m).w(field::METER).max_w_full())
            }
            Node::Action(_) | Node::Badge(_) => Control::inline(self.node(session, id, node)),
            _ => Control {
                trailing: row(),
                detail: Some(self.node(session, id, node)),
            },
        }
    }

    fn empty_state(&mut self, session: &Session, id: u64, empty: &EmptyState) -> Div {
        let c = self.panel.colors;
        let actions = empty.primary_action.iter().chain(&empty.quick_picks);
        card(c)
            .items_center()
            .py(space::CARD_EMPTY_Y)
            .child(
                symbol(empty.icon)
                    .map(typography::card_empty_icon)
                    .text_color(c.secondary),
            )
            .child(heading(empty.title.clone()))
            .child(caption(c, empty.description.clone()).text_center())
            .child(
                row().flex_wrap().justify_center().children(
                    actions
                        .enumerate()
                        .map(|(i, a)| self.action(session, key((id, i)), a)),
                ),
            )
    }

    fn entity(
        &mut self,
        session: &Session,
        id: u64,
        item: &EntityItem,
        order: Option<(&List, usize)>,
    ) -> Div {
        let c = self.panel.colors;
        let title = &item.title;
        let mut actions = self.actions(session, id, &item.quick_actions);
        if let Some(a) = &item.on_edit {
            let b = self.bind(session, key((id, "edit")), a);
            let edit = icon_button(b.id, "\u{e70f}", format!("编辑{title}"));
            actions = actions.child(self.command_button(edit, b, None, None));
        }
        if let Some(a) = &item.on_delete {
            let b = self.bind(session, key((id, "delete")), a);
            let delete = icon_button(b.id, "\u{e74d}", format!("删除{title}")).text_color(c.danger);
            let prompt = (
                format!("删除“{title}”？"),
                format!("此项目将从“{}”中移除。", self.plugin.name),
                "删除",
            );
            actions = actions.child(self.command_button(delete, b, None, Some(prompt)));
        }
        if let Some(a) = &item.on_toggle {
            let b = self.bind(session, key((id, "toggle", a)), a);
            actions = actions.child(self.toggle(&b, title, item.enabled.unwrap_or(true)));
        } else if let Some(enabled) = item.enabled {
            actions = actions.child(toggle(
                key((id, "toggle")),
                title.clone(),
                enabled,
                true,
                |_, _, _| {},
            ));
        }
        let title = row()
            .flex_wrap()
            .child(
                div()
                    .min_w_0()
                    .child(title.clone())
                    .text_color(c.tone(item.status_tone)),
            )
            .children(item.badges.iter().map(|b| badge(c, b)));
        let label = column()
            .gap(space::XXS)
            .flex_1()
            .min_w(field::LABEL_MIN)
            .child(title)
            .children(item.subtitle.clone().map(|s| caption(c, s)));
        column()
            .px(space::CARD_X)
            .py(space::CARD_Y)
            .flex_shrink_0()
            .child(
                row()
                    .flex_wrap()
                    .when_some(order, |r, (list, i)| {
                        r.child(self.grip(list, id, i, &item.title))
                    })
                    .children(item.icon.map(symbol))
                    .child(label)
                    .child(actions),
            )
            .children(item.meter.as_ref().map(|m| meter(c, key((id, "meter")), m)))
    }
}

fn range_reset(node: Option<&Node>) -> Option<&ActionId> {
    match node {
        Some(Node::RangePair { on_reset, .. }) => on_reset.as_ref(),
        _ => None,
    }
}

fn input_label(node: &Node) -> &str {
    match node {
        Node::SecretInput { label, .. } => label,
        Node::Input { label, field, .. } => {
            label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(match field {
                    PrefsInput::Toggle(_) => "开关",
                    PrefsInput::Number { .. } | PrefsInput::Slider { .. } => "数值",
                    PrefsInput::Tags(_) => "标签",
                    PrefsInput::Text { .. } => "文本",
                    PrefsInput::Select { .. } => "选项",
                    PrefsInput::Color { .. } => "颜色",
                })
        }
        _ => "关联阈值",
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ActionId, Arc, Edit, Entry, Fields, InputEvent, Node, PrefsPage, Scale, Session, Snapshot,
        Source, Value, child_ids,
    };
    use gpui::{AppContext as _, Empty, Subscription, TestAppContext};
    use island_core::prefs::NumberBounds;

    fn page() -> Arc<PrefsPage> {
        Arc::new(PrefsPage {
            tabs: vec![],
            subview: None,
        })
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            session: Some(Session {
                plugin: "test".into(),
                id: 3,
                page: Some(page()),
                error: None,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn intermediate_pages_and_delivery_alone_do_not_roll_back_the_latest_range() {
        let mut snapshot = snapshot();
        let mut fields = Fields::default();
        fields.begin(1, &snapshot, snapshot.session.as_ref(), 0);
        let range = fields.bind(1, Source::Action(3, ActionId::Named("range".into())));
        let toggle = fields.bind(2, Source::Action(3, ActionId::Named("toggle".into())));
        let bounds = NumberBounds {
            min: None,
            max: None,
            step: None,
            unit: None,
        };
        let scale = Scale::dynamic(2., Some(9.), &bounds);
        fields.submitted(&snapshot, &range, Some(scale.edit("6", true).unwrap()), 1);
        fields.submitted(&snapshot, &toggle, Some(Value::Bool(true)), 2);
        fields.submitted(&snapshot, &range, Some(scale.edit("4", true).unwrap()), 3);

        // 第一批已完成，第三次提交还没转交。随后插件在执行期间再次发布中间页。
        snapshot.session.as_mut().unwrap().page = Some(page());
        fields.begin(1, &snapshot, snapshot.session.as_ref(), 2);
        assert!(fields.pending(&toggle).is_none());
        assert!(fields.pending(&range).is_some());
        snapshot.actions_pending = true;
        snapshot.session.as_mut().unwrap().page = Some(page());
        // 同批其他命令报错时，尚未执行完的输入仍须参与联动校验。
        snapshot.error = Some("其他命令失败".into());
        fields.begin(1, &snapshot, snapshot.session.as_ref(), 3);
        let shown = Scale::dynamic(2., Some(6.), &bounds).with_value(fields.pending(&range));
        assert!(shown.edit("5", false).is_err());
        assert!(shown.edit("4", false).is_ok());

        // 结束回执可与最后一页分开发送；之后插件校正值和外部更新都不能被本地值遮住。
        snapshot.actions_pending = false;
        fields.begin(1, &snapshot, snapshot.session.as_ref(), 3);
        assert!(fields.pending(&range).is_none());
        fields.submitted(&snapshot, &toggle, Some(Value::Bool(false)), 4);
        fields.begin(1, &snapshot, snapshot.session.as_ref(), 4);
        assert!(fields.pending(&toggle).is_some());
        snapshot.session.as_mut().unwrap().error = Some("输入被拒绝".into());
        fields.begin(1, &snapshot, snapshot.session.as_ref(), 4);
        assert!(fields.pending(&toggle).is_none());

        // 同一错误的后续快照不能撤回重试；新的外部页面则可接管无重绘的提交。
        fields.submitted(&snapshot, &toggle, Some(Value::Bool(true)), 5);
        fields.begin(1, &snapshot, snapshot.session.as_ref(), 5);
        assert_eq!(fields.pending(&toggle), Some(&Value::Bool(true)));
        snapshot.session.as_mut().unwrap().page = Some(page());
        fields.begin(1, &snapshot, snapshot.session.as_ref(), 5);
        assert!(fields.pending(&toggle).is_none());
    }

    #[gpui::test]
    fn a_new_page_wipes_secrets_before_draw(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (_, cx) = cx.add_window_view(|_, _| Empty);
        cx.update(|w, cx| {
            let mut snapshot = snapshot();
            let mut fields = Fields::default();
            fields.begin(1, &snapshot, snapshot.session.as_ref(), 0);
            let binding = fields.bind(42, Source::Action(3, ActionId::SecretNamed("edit".into())));
            let state = cx.new(|cx| Entry::Secret.input(w, cx).default_value("draft"));
            fields.edits.insert(
                42,
                Edit {
                    state: state.clone(),
                    group: cx.focus_handle(),
                    _events: std::array::from_fn(|_| Subscription::new(|| {})),
                    _step: None,
                    binding,
                    kind: Entry::Secret,
                    original: String::new(),
                    dirty: true,
                },
            );
            fields.revoke_secrets(&snapshot, w, cx);
            assert!(fields.edit_target(42, &InputEvent::Blur, cx).is_some());
            assert!(state.read(cx).presentation().is_masked());
            assert_ne!(state.read(cx).text().len(), 0);

            snapshot.session.as_mut().unwrap().page = Some(page());
            fields.revoke_secrets(&snapshot, w, cx);
            assert!(!fields.edits.contains_key(&42));
            assert_eq!(state.read(cx).text().len(), 0);
        });
    }

    #[test]
    fn stale_actions_cannot_cross_a_refresh_or_reuse_a_hidden_binding() {
        let mut snapshot = snapshot();
        let mut fields = Fields::default();
        fields.begin(1, &snapshot, snapshot.session.as_ref(), 0);
        let secret = fields.bind(42, Source::Action(3, ActionId::SecretNamed("edit".into())));
        let delete = fields.bind(42, Source::Action(3, ActionId::Inline(7)));
        assert!(fields.current(&snapshot, &secret));
        assert!(fields.current(&snapshot, &delete));

        snapshot.session.as_mut().unwrap().page = Some(page());
        assert!(!fields.current(&snapshot, &secret));
        fields.visible.clear();
        fields.begin(1, &snapshot, snapshot.session.as_ref(), 0);
        let ordinary = fields.bind(42, Source::Action(3, ActionId::Named("edit".into())));
        assert!(!fields.current(&snapshot, &secret));
        assert!(!fields.current(&snapshot, &delete));
        assert!(fields.current(&snapshot, &ordinary));
        snapshot.session.as_mut().unwrap().id += 1;
        assert!(!fields.current(&snapshot, &ordinary));
    }

    #[test]
    fn credentials_are_page_local_even_when_the_account_name_and_action_match() {
        let (a, b) = (page(), page());
        let secret = || Node::SecretInput {
            label: "凭据".into(),
            has_value: false,
            masked_hint: None,
            placeholder: None,
            on_change: ActionId::SecretNamed("change".into()),
            on_clear: ActionId::Named("clear".into()),
        };
        let keys = |page, count| child_ids(42, &Arc::downgrade(page), &vec![secret(); count]);
        let duplicates = keys(&a, 2);
        assert_ne!(duplicates[0], duplicates[1]);
        assert_eq!(duplicates, keys(&a, 2));
        assert_ne!(duplicates, keys(&b, 2));
        assert!(!duplicates.contains(&keys(&b, 1)[0]));
        assert_ne!(keys(&a, 1), keys(&b, 1));
    }
}
