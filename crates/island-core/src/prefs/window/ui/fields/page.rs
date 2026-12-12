use super::*;
use crate::activity::ExpandedTier;

// 具名动作可跨页重建保留草稿；内联动作只属于创建它的那一版页面，不能按标签或下标转投。
fn identity(node: &PrefsNode) -> u64 {
    let kind = std::mem::discriminant(node);
    match node {
        PrefsNode::Input {
            label,
            field,
            on_change,
        } => id((kind, label, on_change, std::mem::discriminant(field))),
        PrefsNode::SecretInput {
            label,
            on_change,
            on_clear,
            ..
        } => id((kind, label, on_change, on_clear)),
        PrefsNode::RangePair { on_change, .. } => id((kind, on_change)),
        PrefsNode::TemplatePicker { on_select, .. } => id((kind, on_select)),
        PrefsNode::Row { title, .. } | PrefsNode::Section { title, .. } => id((kind, title)),
        PrefsNode::ManagedSetting { key, .. } => id((kind, key)),
        PrefsNode::ManagedSettingsSection { title, .. } => id((kind, title)),
        PrefsNode::EntityItem(item) => id((kind, &item.id)),
        PrefsNode::Action(action) => id((kind, &action.label, &action.on_click)),
        _ => id(kind),
    }
}

fn button_width(action: &Button) -> f32 {
    let extra = if action.icon.is_some() || action.loading {
        24.
    } else {
        0.
    };
    (width(&action.label, Font::Body) + extra + 24.).max(if action.loading { 96. } else { 48. })
}

fn badge_width(badge: &Badge) -> f32 {
    width(&badge.text, Font::Badge) + 16. + if badge.icon.is_some() { 20. } else { 0. }
}

fn commands(item: &EntityItem) -> impl Iterator<Item = (&ActionId, &'static str, ActionStyle)> {
    [
        (&item.on_edit, "编辑", ActionStyle::Secondary),
        (&item.on_delete, "删除", ActionStyle::Destructive),
    ]
    .into_iter()
    .filter_map(|(action, label, style)| Some((action.as_ref()?, label, style)))
}

fn action_widths(item: &EntityItem) -> impl Iterator<Item = f32> + '_ {
    item.quick_actions
        .iter()
        .map(button_width)
        .chain(commands(item).map(|_| 56.))
}

// 徽章和动作都按插件声明顺序换行，返回的行高同时用于集合拖动槽位和绘制。
fn flow(r: Rect, widths: impl Iterator<Item = f32>, mut draw: impl FnMut(usize, Rect)) -> f32 {
    let (mut x, mut y) = (r.x, r.y);
    let mut height = 0.;
    for (i, w) in widths.enumerate() {
        let w = w.min(r.width);
        if x > r.x && x + w > r.right() {
            x = r.x;
            y += r.height + 4.;
        }
        draw(i, Rect::new(x, y, w, r.height));
        height = y - r.y + r.height + 4.;
        x += w + 4.;
    }
    height
}

impl Layout<'_> {
    pub(in super::super) fn page(&mut self, plugin: &Plugin, page: &PrefsPage, tab: &str) {
        let Some(s) = self
            .snapshot
            .session
            .as_ref()
            .filter(|s| s.plugin == plugin.id)
        else {
            return;
        };
        self.ui.fields.reconcile(self.snapshot, plugin);
        let scope = id((
            &plugin.id,
            s.id,
            tab,
            page.subview.as_ref().map(|sub| &sub.title),
        ));
        // View 属于不可变页面；同一页的动画与滚动只克隆 Arc，不反复复制整棵 View 树。
        if let Some(current) = &s.page
            && !self.ui.fields.preview_page.ptr_eq(&Arc::downgrade(current))
        {
            self.ui.fields.preview_page = Arc::downgrade(current);
            self.ui.fields.views.clear();
            // 动态输入由插件控制；新页是插件对草稿的确认（也可能校正或拒绝值）。
            self.ui.fields.inputs.clear();
        }
        if let Some(sub) = &page.subview {
            // 子视图只有一棵活动树。输入只回传会话草稿，保存与取消由各自的显式动作决定。
            let r = self.line(32.);
            self.button(
                id((scope, "close", &sub.on_close)),
                Rect { width: 56., ..r },
                "返回",
                ActionStyle::Subtle,
                Some(self.invoke(&sub.on_close, None)),
            );
            self.text(
                Rect::new(r.x + 64., r.y, r.width - 64., 32.),
                &sub.title,
                Font::Section,
                self.c.text,
            );
            self.y += 40.;
            self.nodes(plugin, scope, &sub.children);
            self.y += 16.;
            self.buttons(scope, &sub.footer_actions);
        } else if let Some(tab) = page.tabs.iter().find(|p| p.id == tab) {
            self.buttons(scope, &tab.actions);
            self.nodes(plugin, scope, &tab.children);
        }
    }

    fn nodes(&mut self, plugin: &Plugin, scope: u64, children: &[PrefsNode]) {
        let mut counts = HashMap::<u64, usize>::new();
        for node in children {
            *counts.entry(identity(node)).or_default() += 1;
        }
        for (index, node) in children.iter().enumerate() {
            let name = identity(node);
            // 同层同名、同回调的控件没有可跨版本定位的身份。新页少一项时也不能继承第一个草稿。
            let duplicate =
                (counts[&name] > 1).then_some((self.ui.fields.preview_page.as_ptr(), index));
            self.node(plugin, id((scope, name, duplicate)), node);
        }
    }

    fn node(&mut self, plugin: &Plugin, key: u64, node: &PrefsNode) {
        match node {
            PrefsNode::Section {
                title,
                description,
                actions,
                collapsible,
                children,
            } => {
                let open = !collapsible || !self.ui.fields.collapsed.contains(&key);
                if *collapsible {
                    let r = self.line(32.);
                    self.rect(r, 6., self.background(key, r, Color::rgba(0)), None);
                    self.text(
                        Rect {
                            width: r.width - 32.,
                            ..r
                        },
                        title,
                        Font::Section,
                        self.c.text,
                    );
                    self.center(
                        Rect::new(r.right() - 32., r.y, 32., 32.),
                        if open { "⌃" } else { "⌄" },
                        Font::Body,
                        self.c.text,
                    );
                    self.hit(key, r, Change::Fold.act());
                    self.y += 36.;
                } else {
                    self.section(title);
                }
                if open {
                    if let Some(text) = description {
                        self.caption(text, self.c.secondary);
                    }
                    self.buttons(key, actions);
                    self.nodes(plugin, key, children);
                }
                self.y += 16.;
            }
            PrefsNode::Row {
                title,
                description,
                icon,
                badge,
                modified,
                on_reset,
                trailing,
            } => {
                let mut tail = trailing.as_deref();
                let child = id((key, tail.map(identity)));
                self.card(self.c.line, |ui| {
                    let mut r = ui.line(28.);
                    if let Some(icon) = icon {
                        ui.icon(Rect { width: 20., ..r }, icon, ui.c.text);
                        r.x += 28.;
                        r.width -= 28.;
                    }
                    if *modified {
                        ui.rect(Rect::new(r.x, r.y + 12., 4., 4.), 2., ui.c.accent, None);
                        r.x += 8.;
                        r.width -= 8.;
                    }
                    if let Some(action) = on_reset {
                        ui.reset(
                            id((child, "reset", action)),
                            Rect::new(r.right() - 28., r.y, 28., 28.),
                            Some(
                                Change::Set(
                                    Binding {
                                        id: child,
                                        source: ui.callback(action),
                                    },
                                    None,
                                )
                                .act(),
                            ),
                        );
                        r.width -= 32.;
                    }
                    if let Some(PrefsNode::Input {
                        field: PrefsInput::Toggle(on),
                        on_change,
                        ..
                    }) = tail
                    {
                        ui.toggle(
                            id((child, "switch")),
                            Rect::new(r.right() - 40., r.y, 40., 28.),
                            *on,
                            Some(ui.invoke(on_change, Some(Value::Bool(!on)))),
                        );
                        r.width -= 48.;
                        tail = None;
                    }
                    let inline_badge = badge
                        .as_ref()
                        .filter(|b| width(title, Font::Body) + badge_width(b) + 8. <= r.width);
                    if let Some(b) = inline_badge {
                        let w = badge_width(b);
                        ui.badge(Rect::new(r.right() - w, r.y + 4., w, 20.), b);
                        r.width -= w + 8.;
                    }
                    ui.text(r, title, Font::Body, ui.c.text);
                    ui.hint(r, title);
                    ui.y += 28.;
                    if let Some(desc) = description {
                        ui.caption(desc, ui.c.secondary);
                    }
                    if let Some(badge) = badge
                        && inline_badge.is_none()
                    {
                        ui.badge(ui.line(20.), badge);
                        ui.y += 20.;
                    }
                    // 行尾的表单与复原共享一个卡片和草稿标识。嵌套分节等容器另起一行，避免重复缩进。
                    if let Some(control) = tail {
                        match control {
                            PrefsNode::Input { .. }
                            | PrefsNode::SecretInput { .. }
                            | PrefsNode::RangePair { .. }
                            | PrefsNode::Meter(_) => {
                                ui.y += 4.;
                                ui.row_control(child, control);
                            }
                            PrefsNode::Action(_) | PrefsNode::Badge(_) => {
                                ui.node(plugin, child, control)
                            }
                            _ => return,
                        }
                        tail = None;
                    }
                });
                if let Some(control) = tail {
                    self.node(plugin, child, control);
                }
            }
            PrefsNode::Empty(empty) => self.empty_state(key, empty),
            PrefsNode::SummaryStrip(metrics) => {
                self.card(self.c.line, |ui| {
                    let w = ui.w / metrics.len() as f32;
                    let sub = metrics.iter().any(|m| m.sub.is_some());
                    for (i, metric) in metrics.iter().enumerate() {
                        let mut r = Rect::new(ui.x + w * i as f32, ui.y, w - 4., 20.);
                        if let Some(icon) = &metric.icon {
                            ui.icon(Rect { width: 16., ..r }, icon, ui.c.secondary);
                            r.x += 20.;
                            r.width -= 20.;
                        }
                        ui.text(r, &metric.label, Font::Caption, ui.c.secondary);
                        let v = Rect::new(ui.x + w * i as f32, r.bottom(), w - 4., 20.);
                        let color = if metric.tone == PrefsTone::Neutral {
                            ui.c.text
                        } else {
                            ui.c.tone(metric.tone)
                        };
                        ui.text(v, &metric.value, Font::Strong, color);
                        if let Some(text) = &metric.sub {
                            ui.text(
                                Rect {
                                    y: v.bottom(),
                                    height: 16.,
                                    ..v
                                },
                                text,
                                Font::Caption,
                                ui.c.secondary,
                            );
                        }
                        ui.hint(
                            Rect {
                                y: ui.y,
                                height: 56.,
                                ..v
                            },
                            format!(
                                "{} · {} {}",
                                metric.label,
                                metric.value,
                                metric.sub.as_deref().unwrap_or_default()
                            ),
                        );
                    }
                    ui.y += if sub { 56. } else { 40. };
                });
            }
            PrefsNode::Badge(badge) => {
                self.badge(self.line(20.), badge);
                self.y += 24.;
            }
            PrefsNode::Callout {
                title,
                message,
                tone,
                action,
            } => {
                let color = self.c.tone(*tone);
                self.card(color, |ui| {
                    ui.y += ui.wrap(ui.line(0.), title, Font::Strong, color);
                    if let Some(message) = message {
                        ui.caption(message, ui.c.text);
                    }
                    if let Some(action) = action {
                        ui.buttons(key, std::slice::from_ref(action));
                    }
                });
            }
            PrefsNode::IslandPreview(response) => {
                let response = self
                    .ui
                    .fields
                    .views
                    .entry(key)
                    .or_insert_with(|| Arc::new(response.as_ref().clone()))
                    .clone();
                self.island_preview(key, response)
            }
            PrefsNode::Collection {
                items,
                empty,
                reorderable,
                on_reorder,
            } => {
                if items.is_empty() {
                    if let Some(empty) = empty {
                        self.empty_state(key, empty);
                    }
                } else {
                    self.entities(key, items, on_reorder.as_ref().filter(|_| *reorderable));
                }
            }
            PrefsNode::EntityItem(item) => {
                self.entities(key, std::slice::from_ref(item.as_ref()), None)
            }
            PrefsNode::TemplatePicker { items, on_select } => {
                for item in items {
                    let start = self.y;
                    self.card(self.c.line, |ui| {
                        ui.named_icon(item.icon.as_deref(), &item.title, ui.c.text, 24.);
                        if let Some(desc) = &item.description {
                            ui.caption(desc, ui.c.secondary);
                        }
                    });
                    let r = Rect::new(self.x, start, self.w, self.y - start - 4.);
                    if !self.ui.locked {
                        let k = id((key, &item.id, &item.title));
                        self.rect(r, 8., self.background(k, r, Color::rgba(0)), None);
                        self.hit(
                            k,
                            r,
                            self.invoke(on_select, Some(Value::String(item.id.clone()))),
                        );
                    }
                }
            }
            PrefsNode::ManagedSetting { key: name } => self.managed(plugin, key, name),
            PrefsNode::ManagedSettingsSection { keys, title } => {
                if let Some(title) = title {
                    self.section(title);
                }
                if let Some(keys) = keys {
                    for (i, name) in keys.iter().enumerate() {
                        self.managed(plugin, id((key, i)), name);
                    }
                } else {
                    for (name, _) in plugin.schema.iter() {
                        self.managed(plugin, key, name);
                    }
                }
                self.y += 16.;
            }
            PrefsNode::Action(action) => self.buttons(key, std::slice::from_ref(action)),
            PrefsNode::SecretInput { .. }
            | PrefsNode::RangePair { .. }
            | PrefsNode::Input { .. }
            | PrefsNode::Meter(_) => self.card(self.c.line, |ui| ui.row_control(key, node)),
        }
    }

    fn row_control(&mut self, key: u64, node: &PrefsNode) {
        match node {
            PrefsNode::Meter(meter) => self.meter(key, meter, 20.),
            PrefsNode::SecretInput { .. } => self.dynamic_secret(key, node),
            PrefsNode::RangePair {
                low,
                high,
                bounds,
                on_change,
                on_reset,
            } => {
                let b = Binding {
                    id: key,
                    source: self.callback(on_change),
                };
                let scale = Scale::dynamic(*low, Some(*high), bounds);
                self.range(&b, scale, bounds.unit.as_deref(), on_reset.as_ref())
            }
            PrefsNode::Input {
                label,
                field,
                on_change,
            } => self.dynamic_input(key, label.as_deref().unwrap_or_default(), field, on_change),
            _ => unreachable!("仅单行构件嵌入设置卡片"),
        }
    }

    fn named_icon(&mut self, icon: Option<&str>, title: &str, color: Color, height: f32) {
        let mut r = self.line(height);
        if let Some(icon) = icon {
            self.icon(Rect { width: 20., ..r }, icon, color);
            r.x += 28.;
            r.width -= 28.;
        }
        self.text(r, title, Font::Strong, color);
        self.hint(r, title);
        self.y += height;
    }

    fn empty_state(&mut self, key: u64, empty: &Empty) {
        self.card(self.c.line, |ui| {
            ui.named_icon(Some(&empty.icon), &empty.title, ui.c.text, 24.);
            ui.caption(&empty.description, ui.c.secondary);
            if let Some(a) = &empty.primary_action {
                ui.buttons(id((key, "primary")), std::slice::from_ref(a));
            }
            ui.buttons(key, &empty.quick_picks);
        });
    }

    fn buttons(&mut self, key: u64, actions: &[Button]) {
        self.y += flow(self.line(32.), actions.iter().map(button_width), |i, r| {
            self.action_button(id((key, "action", i)), r, &actions[i]);
        });
    }

    fn action_button(&mut self, key: u64, r: Rect, a: &Button) {
        let action = (!a.loading && !a.disabled).then(|| self.invoke(&a.on_click, None));
        let indicator = a.icon.is_some() || a.loading;
        self.button(
            id((key, &a.on_click, &a.label, std::mem::discriminant(&a.style))),
            r,
            if indicator { "" } else { &a.label },
            a.style,
            action,
        );
        if !indicator {
            return;
        }
        let color = if a.disabled || a.loading || self.ui.locked {
            self.c.disabled
        } else {
            match a.style {
                ActionStyle::Primary => self.c.on_accent,
                ActionStyle::Destructive => self.c.danger,
                _ => self.c.text,
            }
        };
        let icon = Rect {
            x: r.x + 8.,
            width: 20.,
            ..r
        };
        if a.loading {
            self.loading(if self.ui.reduced { r } else { icon }, color);
            if self.ui.reduced {
                return;
            }
        } else if let Some(name) = &a.icon {
            self.icon(icon, name, color);
        }
        self.text(
            Rect::new(icon.right() + 4., r.y, r.width - 36., r.height),
            &a.label,
            Font::Body,
            color,
        );
        self.hint(r, &a.label);
    }

    fn badge(&mut self, r: Rect, badge: &Badge) {
        let color = self.c.tone(badge.tone);
        let mut r = Rect {
            width: r.width.min(badge_width(badge)),
            ..r
        };
        self.rect(r, 4., self.c.hover, Some((self.c.line, 0.)));
        self.hint(r, &badge.text);
        if let Some(icon) = &badge.icon {
            self.icon(
                Rect {
                    x: r.x + 4.,
                    width: 16.,
                    ..r
                },
                icon,
                color,
            );
            r.x += 20.;
            r.width -= 20.;
        }
        self.center(r, &badge.text, Font::Badge, color);
    }

    fn meter(&mut self, key: u64, meter: &Meter, height: f32) {
        let color = self.c.tone(meter.tone);
        let t = self
            .motion(id((key, "meter")), (meter.value / meter.max) as f32)
            .clamp(0., 1.);
        let mut track = self.line(4.);
        track.y += (height - track.height) / 2.;
        let labels = match (&meter.text, &meter.sub) {
            (Some(text), Some(sub)) => Some(format!("{text} · {sub}")),
            (text, sub) => text.as_ref().or(sub.as_ref()).cloned(),
        };
        if let Some(text) = labels {
            let w = width(&text, Font::Caption).min(self.w / 2.);
            let r = Rect::new(track.right() - w, self.y, w, height);
            self.text(r, &text, Font::Caption, color);
            self.hint(r, text);
            track.width -= w + 8.;
        }
        self.rect(track, 2., self.c.line, None);
        self.rect(
            Rect {
                width: track.width * t,
                ..track
            },
            2.,
            color,
            None,
        );
        for marker in &meter.markers {
            let x = track.x + (marker / meter.max) as f32 * track.width;
            self.rect(Rect::new(x, track.y - 4., 1., 12.), 0., self.c.text, None);
        }
        self.y += height;
    }

    fn entities(&mut self, key: u64, items: &[EntityItem], on_reorder: Option<&ActionId>) {
        let handle = if on_reorder.is_some() { 24. } else { 0. };
        let w = self.w - 32. - handle;
        // 普通计量行保持 68–76 DIP。先留出名称与开关，放不下的徽章、动作再按组换行。
        let head = |item: &EntityItem| {
            let mut free = w - width(&item.title, Font::Strong) - 8.;
            if item.icon.is_some() {
                free -= 28.;
            }
            if item.enabled.is_some() || item.on_toggle.is_some() {
                free -= 48.;
            }
            let badges: f32 = item.badges.iter().map(|b| badge_width(b) + 4.).sum();
            let badges = if badges <= free { badges } else { 0. };
            let actions: f32 = action_widths(item).map(|v| v + 4.).sum();
            let actions = if actions <= free - badges {
                actions
            } else {
                0.
            };
            let height = if item.subtitle.is_some() {
                36.
            } else if actions > 0. {
                32.
            } else {
                24.
            };
            (height, badges, actions)
        };
        let mut y = self.y;
        let slots: Arc<[_]> = items
            .iter()
            .map(|item| {
                let (height, badges, actions) = head(item);
                let mut h = 24. + height;
                if item.meter.is_some() {
                    h += if item.subtitle.is_some() { 16. } else { 20. };
                }
                if badges == 0. {
                    h += flow(
                        Rect::new(0., 0., w, 20.),
                        item.badges.iter().map(badge_width),
                        |_, _| {},
                    );
                }
                if actions == 0. {
                    h += flow(Rect::new(0., 0., w, 32.), action_widths(item), |_, _| {});
                }
                let r = Rect::new(self.x, y, self.w, h);
                y += h + 4.;
                (r, Value::String(item.id.clone()))
            })
            .collect();
        for (i, item) in items.iter().enumerate() {
            let k = id((key, &item.id));
            let r = self.moved_slot(key, i, &slots, k);
            let (height, badges, actions) = head(item);
            self.y = r.y;
            self.card(self.c.line, |ui| {
                let top = ui.y;
                if let Some(action) = on_reorder {
                    let b = Binding {
                        id: key,
                        source: ui.callback(action),
                    };
                    let grip = Rect {
                        width: handle,
                        ..ui.line(height)
                    };
                    ui.center(grip, "⠿", Font::Body, ui.c.secondary);
                    ui.hint(grip, "拖动或按方向键排序");
                    ui.drag(
                        id((k, action)),
                        grip,
                        Change::Reorder(b, i, slots.clone()).act(),
                    );
                    ui.x += handle;
                    ui.w -= handle;
                }
                if let Some(on) = item.enabled.or(item.on_toggle.as_ref().map(|_| true)) {
                    let act = item
                        .on_toggle
                        .as_ref()
                        .map(|a| ui.invoke(a, Some(Value::Bool(!on))));
                    ui.toggle(
                        id((k, "toggle", &item.on_toggle)),
                        Rect::new(ui.x + ui.w - 40., ui.y, 40., height),
                        on,
                        act,
                    );
                    ui.w -= 48.;
                }
                let color = if item.status_tone == PrefsTone::Neutral {
                    ui.c.text
                } else {
                    ui.c.tone(item.status_tone)
                };
                ui.w -= actions;
                let right = ui.x + ui.w;
                ui.w -= badges;
                let title_h = if item.subtitle.is_some() { 20. } else { height };
                ui.named_icon(item.icon.as_deref(), &item.title, color, title_h);
                ui.w += badges;
                if let Some(text) = &item.subtitle {
                    ui.text(ui.line(16.), text, Font::Caption, ui.c.secondary);
                    ui.hint(ui.line(16.), text);
                    ui.y += 16.;
                }
                ui.w = w;
                let row = if badges > 0. {
                    Rect::new(right - badges, top + (title_h - 20.) / 2., badges, 20.)
                } else {
                    ui.line(20.)
                };
                let h = flow(row, item.badges.iter().map(badge_width), |i, r| {
                    ui.badge(r, &item.badges[i])
                });
                if badges == 0. {
                    ui.y += h;
                }
                if let Some(meter) = &item.meter {
                    ui.meter(k, meter, if item.subtitle.is_some() { 16. } else { 20. });
                }
                let row = if actions > 0. {
                    Rect::new(right + 4., top + (height - 32.) / 2., actions, 32.)
                } else {
                    ui.line(32.)
                };
                let mut extra = commands(item);
                let h = flow(row, action_widths(item), |i, r| {
                    if let Some(a) = item.quick_actions.get(i) {
                        ui.action_button(id((k, "action", i)), r, a);
                    } else if let Some((act, label, style)) = extra.next() {
                        ui.button(
                            id((k, label, act)),
                            r,
                            label,
                            style,
                            Some(ui.invoke(act, None)),
                        );
                    }
                });
                if actions == 0. {
                    ui.y += h;
                }
                ui.x -= handle;
                ui.w += handle;
            });
        }
        self.y = y;
    }

    pub(in super::super) fn island_preview(&mut self, key: u64, response: Arc<PreviewResponse>) {
        use Presentation::{Compact, Expanded, Minimal};
        let views = &response.views;
        let expanded = &views.expanded;
        let available = [
            views.compact_leading.is_some() || views.compact_trailing.is_some(),
            views.minimal.is_some(),
            expanded.leading.is_some()
                || expanded.trailing.is_some()
                || expanded.center.is_some()
                || expanded.bottom.is_some(),
        ];
        let modes = [Compact, Minimal, Expanded];
        let Some(first) = available.iter().position(|v| *v) else {
            return;
        };
        let selected = modes
            .iter()
            .enumerate()
            .position(|(i, mode)| available[i] && self.ui.fields.previews.get(&key) == Some(mode))
            .unwrap_or(first);
        self.segments(
            id((key, "presentation")),
            self.line(32.),
            &["Compact", "Minimal", "Expanded"],
            selected,
            |i| available[i].then(|| Change::Preview(key, modes[i]).act()),
        );
        self.y += 8. + 32.;
        let presentation = modes[selected];
        // 舞台预留锚点、液桥与环境阴影；真实外形与内容交给宿主同源预览管线。
        let h = match presentation {
            Compact | Minimal => 72.,
            Expanded => ExpandedTier::from(expanded.size).dimensions(self.w).1 + 76.,
        };
        let r = self.line(h);
        self.rect(r, 8., self.c.stage, None);
        self.preview(
            r,
            Preview::Island {
                response,
                presentation,
            },
        );
        self.y += h + 20.;
    }
}
