use super::*;

struct Caption<'a> {
    label: &'a str,
    description: Option<&'a str>,
    modified: bool,
}

impl<'a> Caption<'a> {
    fn new(label: &'a str) -> Self {
        Self {
            label,
            description: None,
            modified: false,
        }
    }
}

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

impl Layout<'_> {
    pub(in super::super) fn settings(&mut self, plugin: &Plugin) {
        self.ui.fields.reconcile(self.snapshot, plugin);
        let scope = id(("settings", &plugin.id));
        match &plugin.health {
            PluginHealth::Disabled => {
                self.caption("启用插件后可管理高级配置", self.c.secondary);
                self.button(
                    id((scope, "enable")),
                    self.line(32.),
                    "启用",
                    ActionStyle::Secondary,
                    Some(Act::Send(Command::Enable(plugin.id.clone(), true))),
                );
                self.y += 40.;
            }
            PluginHealth::SafeMode { .. } | PluginHealth::Fatal { .. } => {
                self.caption("恢复运行后可管理高级配置", self.c.secondary);
            }
            _ if !plugin.listens_to_settings && !plugin.schema.is_empty() => {
                self.caption("调整参数将自动热重载此插件", self.c.secondary);
            }
            _ => {}
        }
        if plugin.schema.is_empty() {
            self.caption("此插件未声明可编辑的设置", self.c.secondary);
            let r = self.line(32.);
            let left = (width("编辑 config.toml", Font::Body) + 24.).min(self.w - 84.);
            self.button(
                id((scope, "config")),
                Rect { width: left, ..r },
                "编辑 config.toml",
                ActionStyle::Secondary,
                Some(Act::Send(Command::Open(Open::Config))),
            );
            self.button(
                id((scope, "source")),
                Rect::new(r.x + left + 4., r.y, self.w - left - 4., r.height),
                "打开源码",
                ActionStyle::Secondary,
                Some(Act::Send(Command::Open(Open::Source(
                    plugin.source.clone(),
                )))),
            );
            self.y += 52.;
            return;
        }
        let mut previous = None;
        for (key, spec) in plugin.schema.iter() {
            let group = spec.group.as_deref().unwrap_or("设置");
            if previous != Some(group) {
                if previous.is_some() {
                    self.y += 16.;
                }
                self.section(group);
                previous = Some(group);
            }
            self.managed(plugin, scope, key);
        }
        self.y += 16.;
    }

    pub(super) fn managed(&mut self, plugin: &Plugin, scope: u64, key: &str) {
        let Some(spec) = plugin.schema.get(key) else {
            self.caption(&format!("未声明的设置：{key}"), self.c.warning);
            return;
        };
        let value = plugin.settings.get(key).unwrap_or(&spec.default);
        let slot = spec.secret_slot(key, value);
        let b = Binding {
            // 槽名被外部替换时旧 EDIT 立即失效，避免向新槽提交旧凭据草稿。
            id: id((scope, key, std::mem::discriminant(&spec.kind), slot)),
            source: Source::Managed(plugin.id.clone(), key.into(), slot.map(str::to_owned)),
        };
        let pending = self.ui.fields.pending(&b).cloned();
        let value = pending.as_ref().unwrap_or(value);
        let title = Caption {
            label: &spec.label,
            description: spec.description.as_deref(),
            modified: value != &spec.default && !matches!(spec.kind, SettingType::Custom),
        };
        self.card(self.c.line, |ui| {
            match (&spec.kind, value) {
                (SettingType::Toggle, Value::Bool(on)) => ui.switch(&b, title, *on),
                (SettingType::Slider(c), v) if let Some(n) = v.as_number() => {
                    ui.numeric(&b, title, Scale::managed(n, c), c.unit.as_deref(), true);
                }
                (SettingType::Number(c), v) if let Some(n) = v.as_number() => {
                    ui.numeric(&b, title, Scale::managed(n, c), c.unit.as_deref(), false);
                }
                (SettingType::Select { options, style }, v) => {
                    ui.select_field(&b, title, options, v, *style)
                }
                (SettingType::Color { presets }, Value::String(v)) => {
                    ui.palette(&b, title, v, presets.iter().filter_map(|p| color(p)));
                }
                (SettingType::Text { placeholder, .. }, Value::String(v)) => {
                    ui.text_field(&b, title, v, placeholder.as_deref());
                }
                (
                    SettingType::Tags {
                        item_type, unit, ..
                    },
                    Value::Array(items),
                ) => {
                    ui.tags(
                        &b,
                        title,
                        items.as_slice().into(),
                        Some(*item_type),
                        unit.as_deref(),
                    );
                }
                (SettingType::SecretRef { placeholder }, _) if slot.is_some() => {
                    ui.secret(
                        &b,
                        title,
                        plugin.secrets.contains(key),
                        None,
                        placeholder.as_deref(),
                        b.source.clone(),
                    );
                }
                (SettingType::Custom, v) => {
                    ui.field_caption(&b, title, 0.);
                    ui.text(ui.line(20.), summary(v), Font::Mono, ui.c.secondary);
                    ui.y += 24.;
                    ui.button(
                        b.id,
                        ui.line(32.),
                        "编辑 config.toml",
                        ActionStyle::Secondary,
                        Some(Act::Send(Command::Open(Open::Config))),
                    );
                    ui.y += 32.;
                }
                _ => ui.caption("此设置与 Header 声明不符", ui.c.warning),
            }
            ui.field_error(b.id);
        });
    }

    pub(super) fn dynamic_input(
        &mut self,
        key: u64,
        label: &str,
        input: &PrefsInput,
        on_change: &ActionId,
    ) {
        let b = Binding {
            id: key,
            source: self.callback(on_change),
        };
        let title = Caption::new(label);
        let pending = self.ui.fields.pending(&b).cloned();
        match input {
            PrefsInput::Toggle(v) => self.switch(
                &b,
                title,
                match pending {
                    Some(Value::Bool(on)) => on,
                    _ => *v,
                },
            ),
            PrefsInput::Slider { value, bounds } | PrefsInput::Number { value, bounds } => {
                self.numeric(
                    &b,
                    title,
                    Scale::dynamic(*value, None, bounds),
                    bounds.unit.as_deref(),
                    matches!(input, PrefsInput::Slider { .. }),
                );
            }
            PrefsInput::Select { value, options } => {
                let style = if options.len() <= 4 {
                    SelectStyle::Segmented
                } else {
                    SelectStyle::Dropdown
                };
                self.select_field(
                    &b,
                    title,
                    options,
                    &pending.unwrap_or_else(|| choice(value)),
                    style,
                );
            }
            PrefsInput::Text {
                value,
                placeholder,
                validation_error,
            } => {
                let value = match &pending {
                    Some(Value::String(v)) => v,
                    _ => value,
                };
                self.text_field(&b, title, value, placeholder.as_deref());
                if let Some(message) = validation_error {
                    self.caption(message, self.c.danger);
                }
            }
            PrefsInput::Tags(items) => {
                let values = if let Some(Value::Array(values)) = pending {
                    values.into()
                } else {
                    items
                        .iter()
                        .map(|item| match item {
                            PrefsTag::String(v) => Value::String(v.clone()),
                            PrefsTag::Integer(i) => Value::Integer(*i),
                            PrefsTag::Float(f) => Value::Float(*f),
                        })
                        .collect()
                };
                self.tags(&b, title, values, None, None);
            }
            PrefsInput::Color { value, presets } => {
                let hex = match pending {
                    Some(Value::String(v)) => v,
                    _ => hex(*value),
                };
                self.palette(&b, title, &hex, presets.iter().copied())
            }
        }
        self.field_error(b.id);
    }

    pub(super) fn dynamic_secret(&mut self, key: u64, node: &PrefsNode) {
        if let PrefsNode::SecretInput {
            label,
            has_value,
            masked_hint,
            placeholder,
            on_change,
            on_clear,
        } = node
        {
            let b = Binding {
                id: key,
                source: self.callback(on_change),
            };
            self.secret(
                &b,
                Caption::new(label),
                *has_value,
                masked_hint.as_deref(),
                placeholder.as_deref(),
                self.callback(on_clear),
            );
            self.field_error(b.id);
        }
    }

    // 宽度不足时将输入移到标签下一行，窄窗仍保留完整点击区、说明和复原入口。
    fn field_caption(&mut self, b: &Binding, title: Caption<'_>, control: f32) -> Rect {
        // 复原按钮占用标签区。预留位置后首次改值不会把同一坐标的第二次「+」变成复原。
        let managed = matches!(b.source, Source::Managed(..));
        let reserve = if managed { 40. } else { 0. };
        let label_width = width(title.label, Font::Body);
        let control = if title.label.is_empty() && control > 0. {
            self.w
        } else {
            control
        };
        let same_line = control > 0.
            && (title.label.is_empty() || label_width + control + 12. + reserve <= self.w);
        let end = self.x + self.w - if same_line { control + 8. } else { 0. };
        let mut x = self.x;
        if title.modified {
            self.reset(
                id((b.id, "reset")),
                Rect::new(end - 28., self.y, 28., 28.),
                Some(Change::Set(b.clone(), None).act()),
            );
            self.rect(Rect::new(x, self.y + 12., 4., 4.), 2., self.c.accent, None);
            x += 8.;
        }
        let mut y = self.y;
        if !title.label.is_empty() {
            let text_w = end - self.x - reserve;
            let h = if same_line && title.description.is_none() {
                32.
            } else {
                20.
            };
            let r = Rect::new(x, y, text_w, h);
            if label_width <= text_w {
                self.text(r, title.label, Font::Body, self.c.text);
                y += h;
            } else {
                y += self.wrap(r, title.label, Font::Body, self.c.text);
            }
            if let Some(desc) = title.description {
                y += self.wrap(Rect { y, ..r }, desc, Font::Caption, self.c.secondary);
            }
        }
        if managed {
            y = y.max(self.y + 28.);
        }
        let r = if same_line {
            // 冲突提示紧随输入框；长说明换行时须让提示落在说明之后。
            Rect::new(
                self.x + self.w - control,
                (y - 32.).max(self.y),
                control,
                32.,
            )
        } else {
            let gap = if y > self.y { 8. } else { 0. };
            Rect::new(self.x, y + gap, self.w, if control > 0. { 32. } else { 0. })
        };
        self.y = y.max(r.bottom());
        r
    }

    fn switch(&mut self, b: &Binding, title: Caption<'_>, on: bool) {
        let r = self.field_caption(b, title, 40.);
        self.toggle(
            b.id,
            Rect::new(r.right() - 40., r.y, 40., 32.),
            on,
            Some(b.set(Value::Bool(!on))),
        );
    }

    fn text_field(&mut self, b: &Binding, title: Caption<'_>, v: &str, placeholder: Option<&str>) {
        let r = self.field_caption(b, title, 216.);
        self.y += self.edit(
            b.id,
            r,
            EditKind::Text,
            v,
            placeholder.unwrap_or_default(),
            Some(Change::Edit(b.clone(), Entry::Text).act()),
        );
    }

    fn secret(
        &mut self,
        b: &Binding,
        title: Caption<'_>,
        saved: bool,
        masked: Option<&str>,
        placeholder: Option<&str>,
        clear: Source,
    ) {
        let r = self.field_caption(b, title, 216.);
        let hint = if saved {
            masked.unwrap_or("已保存 · 输入可替换")
        } else {
            placeholder.unwrap_or("输入凭据")
        };
        let input = Rect {
            width: r.width - if saved { 60. } else { 0. },
            ..r
        };
        self.y += self.edit(
            b.id,
            input,
            EditKind::Secret,
            "",
            hint,
            Some(Change::Edit(b.clone(), Entry::Secret).act()),
        );
        if saved {
            self.button(
                id((b.id, "clear")),
                Rect::new(input.right() + 4., input.y, 56., 32.),
                "清除",
                ActionStyle::Destructive,
                Some(
                    Change::ClearSecret(Binding {
                        id: b.id,
                        source: clear,
                    })
                    .act(),
                ),
            );
        }
    }

    fn select_field(
        &mut self,
        b: &Binding,
        title: Caption<'_>,
        options: &[SelectOption],
        value: &Value,
        style: SelectStyle,
    ) {
        let Some(selected) = options.iter().position(|o| choice(&o.value) == *value) else {
            self.caption("找不到当前选项", self.c.warning);
            return;
        };
        let labels: Vec<_> = options.iter().map(|o| o.label.as_str()).collect();
        // 分段和下拉都按下标命中；按住期间若选项被替换，松手不得选中同一格的新值。
        let group = options
            .iter()
            .fold(b.id, |key, option| match &option.value {
                SelectValue::Integer(n) => id((key, &option.label, "int", n)),
                SelectValue::String(s) => id((key, &option.label, "string", s)),
            });
        let cell = labels
            .iter()
            .map(|s| width(s, Font::Body) + 24.)
            .fold(48., f32::max);
        let segmented = style == SelectStyle::Segmented && options.len() as f32 * 32. <= self.w;
        let control_w = if segmented {
            cell * options.len() as f32
        } else {
            (cell + 24.).max(120.)
        };
        let r = self.field_caption(b, title, control_w.min(self.w));
        if segmented {
            self.segments(group, r, &labels, selected, |i| {
                Some(b.set(choice(&options[i].value)))
            });
        } else {
            let open = self.ui.fields.dropdown == Some(b.id);
            let arrow = if open { "⌃" } else { "⌄" };
            self.button(
                b.id,
                r,
                &format!("{}  {arrow}", labels[selected]),
                ActionStyle::Secondary,
                Some(Change::Dropdown.act()),
            );
            if open {
                // 选项使用正文滚动区，避免自绘浮层遮住或穿透相邻原生 EDIT。
                self.y += 4.;
                let body = self.line(32. * options.len() as f32);
                self.rect(body, 6., self.c.elevated, Some((self.c.line, 0.)));
                for (i, item) in options.iter().enumerate() {
                    let style = if i == selected {
                        ActionStyle::Primary
                    } else {
                        ActionStyle::Subtle
                    };
                    self.button(
                        id((group, i)),
                        self.line(32.),
                        &item.label,
                        style,
                        Some(b.set(choice(&item.value))),
                    );
                    self.y += 32.;
                }
            }
        }
    }

    fn numeric(
        &mut self,
        b: &Binding,
        title: Caption<'_>,
        scale: Scale,
        unit: Option<&str>,
        slider: bool,
    ) {
        let scale = self.visible_scale(b, scale);
        let unit_w = unit.map_or(0., |s| (width(s, Font::Caption) + 8.).min(56.));
        let r = self.field_caption(b, title, 136. + unit_w);
        let edit = Rect::new(r.x + 32., r.y, r.width - 64. - unit_w, 32.);
        for (delta, label, x) in [(-1, "−", r.x), (1, "+", edit.right() + 4.)] {
            let next = scale.step(delta, false, &b.source, self.snapshot, &self.ui.fields);
            self.button(
                id((b.id, delta)),
                Rect::new(x, r.y, 28., 32.),
                label,
                ActionStyle::Secondary,
                (next.low != scale.low).then(|| Change::Step(b.clone(), scale, delta).act()),
            );
        }
        if let Some(unit) = unit {
            let r = Rect::new(r.right() - unit_w, r.y, unit_w, 32.);
            self.center(r, unit, Font::Caption, self.c.secondary);
            self.hint(r, unit);
        }
        self.y += self.number_edit(b, edit, scale, false);
        if slider {
            self.track(b, scale);
        }
    }

    fn number_edit(&mut self, b: &Binding, r: Rect, scale: Scale, upper: bool) -> f32 {
        let key = if upper { id((b.id, "high")) } else { b.id };
        let n = if upper {
            scale.high.unwrap_or(scale.low)
        } else {
            scale.low
        };
        self.hint(r, scale.hint());
        self.edit(
            key,
            r,
            EditKind::Number,
            &number(n),
            "",
            Some(Change::Edit(b.clone(), Entry::Number(scale, upper)).act()),
        )
    }

    pub(super) fn range(
        &mut self,
        b: &Binding,
        scale: Scale,
        unit: Option<&str>,
        reset: Option<&ActionId>,
    ) {
        let scale = self.visible_scale(b, scale);
        let unit_w = unit.map_or(0., |s| (width(s, Font::Caption) + 8.).min(48.));
        let reset_w = if reset.is_some() { 32. } else { 0. };
        let w = (self.w - unit_w - reset_w - 20.) / 2.;
        let r = self.line(32.);
        self.center(
            Rect::new(r.x + w, r.y, 20., 32.),
            "–",
            Font::Body,
            self.c.secondary,
        );
        if let Some(unit) = unit {
            self.center(
                Rect::new(r.right() - reset_w - unit_w, r.y, unit_w, 32.),
                unit,
                Font::Caption,
                self.c.secondary,
            );
        }
        if let Some(action) = reset {
            let binding = Binding {
                id: b.id,
                source: self.callback(action),
            };
            self.reset(
                id((b.id, "reset", action)),
                Rect::new(r.right() - 28., r.y, 28., 32.),
                Some(Change::Set(binding, None).act()),
            );
        }
        let a = self.number_edit(b, Rect { width: w, ..r }, scale, false);
        let z = self.number_edit(b, Rect::new(r.x + w + 20., r.y, w, 32.), scale, true);
        self.y += 32. + a.max(z);
        self.track(b, scale);
        self.field_error(b.id);
    }

    fn visible_scale(&self, b: &Binding, scale: Scale) -> Scale {
        self.ui
            .fields
            .sliding
            .filter(|(key, _)| *key == b.id)
            .map_or_else(|| self.ui.fields.scale(b, scale), |(_, v)| v)
    }

    fn track(&mut self, b: &Binding, scale: Scale) {
        let r = Rect::new(self.x + 8., self.y + 4., self.w - 16., 24.);
        let x = |n| r.x + r.width * scale.ratio(n);
        let y = r.center().1;
        let low = x(scale.low);
        let (start, end) = scale.high.map_or((r.x, low), |h| (low, x(h)));
        let fill = if self.ui.locked {
            self.c.disabled
        } else {
            self.c.accent
        };
        self.rect(
            Rect::new(r.x, y - 2., r.width, 4.),
            2.,
            self.c.disabled,
            None,
        );
        self.rect(Rect::new(start, y - 2., end - start, 4.), 2., fill, None);
        let ticks = scale.ticks(r.width);
        for i in 1..ticks {
            self.rect(
                Rect::new(r.x + r.width * i as f32 / ticks as f32, y + 4., 1., 4.),
                0.,
                self.c.secondary,
                None,
            );
        }
        for n in [Some(scale.low), scale.high].into_iter().flatten() {
            self.rect(
                Rect::new(x(n) - 8., y - 8., 16., 16.),
                8.,
                self.c.elevated,
                Some((fill, 2.)),
            );
        }
        if scale.high.is_some() {
            self.hint(r, "方向键调整下限，Shift + 方向键调整上限");
        }
        self.drag(
            id((b.id, "track")),
            r,
            Change::Slide(b.clone(), scale).act(),
        );
        self.y += 28.;
    }

    fn tags(
        &mut self,
        b: &Binding,
        title: Caption<'_>,
        values: Arc<[Value]>,
        kind: Option<TagItemType>,
        unit: Option<&str>,
    ) {
        self.field_caption(b, title, 0.);
        let labels: Vec<_> = values
            .iter()
            .map(|v| {
                let mut label = match v {
                    Value::String(s) => s.clone(),
                    v => summary(v),
                };
                label.push_str(unit.unwrap_or_default());
                label
            })
            .collect();
        let max = labels
            .iter()
            .map(|s| width(s, Font::Body) + 48.)
            .fold(64., f32::max)
            .min(self.w);
        let columns = ((self.w + 4.) / (max + 4.)).floor().max(1.) as usize;
        let slots: Arc<[_]> = values
            .iter()
            .enumerate()
            .map(|(i, value)| {
                (
                    Rect::new(
                        self.x + (i % columns) as f32 * (max + 4.),
                        self.y + (i / columns) as f32 * 32.,
                        max,
                        28.,
                    ),
                    value.clone(),
                )
            })
            .collect();
        for (i, label) in labels.iter().enumerate() {
            let key = id((b.id, "tag", i, label, std::mem::discriminant(&values[i])));
            let r = self.moved_slot(b.id, i, &slots, key);
            self.rect(
                r,
                r.height / 2.,
                self.background(key, r, self.c.elevated),
                Some((self.c.line, 0.)),
            );
            let handle = Rect {
                width: r.width - 28.,
                ..r
            };
            self.center(
                Rect {
                    x: handle.x + 4.,
                    width: handle.width - 4.,
                    ..handle
                },
                label,
                Font::Body,
                self.c.text,
            );
            self.hint(handle, format!("{label} · 拖动排序"));
            self.drag(
                key,
                handle,
                Change::Reorder(b.clone(), i, slots.clone()).act(),
            );
            self.button(
                id((key, "remove")),
                Rect::new(handle.right(), r.y, 28., 28.),
                "×",
                ActionStyle::Subtle,
                Some(Change::Remove(b.clone(), i, values.clone()).act()),
            );
        }
        self.y += slots.len().div_ceil(columns) as f32 * 32.;
        // p.tags 允许混合类型。明确选择新增项的类型，避免把 "001" 一类文本猜成数字。
        let kind = kind.unwrap_or_else(|| {
            let number = self.ui.fields.number_tags.contains(&b.id);
            self.segments(
                id((b.id, "type")),
                self.line(28.),
                &["文本", "数字"],
                usize::from(number),
                |i| Some(Change::NumberTags(b.id, i == 1).act()),
            );
            self.y += 32.;
            if number {
                TagItemType::Float
            } else {
                TagItemType::String
            }
        });
        self.edit(
            b.id,
            self.line(32.),
            EditKind::Tags,
            "",
            "输入后按 Enter 添加",
            Some(Change::Edit(b.clone(), Entry::Tag(values, kind)).act()),
        );
        self.y += 32.;
    }

    fn palette(
        &mut self,
        b: &Binding,
        title: Caption<'_>,
        value: &str,
        presets: impl Iterator<Item = Color>,
    ) {
        let r = self.field_caption(b, title, 96.);
        self.y += self.edit(
            b.id,
            r,
            EditKind::Text,
            value,
            "#RRGGBB",
            Some(Change::Edit(b.clone(), Entry::Color).act()),
        );
        let current = self.ui.draft(b.id).and_then(color).or_else(|| color(value));
        let defaults = [
            Color::ACCENT_DEFAULT,
            Color::SEMANTIC_POSITIVE,
            Color::SEMANTIC_WARNING,
            Color::SEMANTIC_DESTRUCTIVE,
        ];
        let mut seen = HashSet::new();
        let mut x = self.x;
        self.y += 8.;
        for c in presets.chain(defaults).filter(|&c| seen.insert(c)) {
            if x + 28. > self.x + self.w {
                self.y += 32.;
                x = self.x;
            }
            let r = Rect::new(x, self.y, 28., 28.);
            let active = current == Some(c);
            self.rect(r, 6., c, Some((self.c.line, 0.)));
            if active {
                let ink = if c.contrast_on_black() >= 4.5 {
                    Color::ISLAND_BG
                } else {
                    Color::TEXT_PRIMARY
                };
                self.icon(r, "Check", ink);
            }
            self.hint(r, hex(c));
            if !self.ui.locked {
                self.hit(id((b.id, c)), r, b.set(Value::String(hex(c))));
            }
            x += 32.;
        }
        self.y += 36.;
        if let Some(c) = current {
            // 只在黑底样张上应用护栏；配置始终保存用户选取的原色。
            let guarded = c.guarded_accent();
            self.rect(self.line(56.), 8., self.c.stage, None);
            let sample = Rect::new(self.x + 12., self.y + 16., 96., 24.);
            self.preview(sample, Preview::Capsule);
            self.center(sample, hex(guarded), Font::Strong, guarded);
            let info = Rect::new(sample.right() + 12., sample.y - 4., self.w - 124., 16.);
            self.text(
                info,
                format!("{:.2}:1", c.contrast_on_black()),
                Font::Caption,
                self.c.text,
            );
            self.text(
                Rect {
                    y: info.bottom(),
                    ..info
                },
                if guarded == c {
                    "符合 4.5:1"
                } else {
                    "黑底自动提亮"
                },
                Font::Caption,
                self.c.secondary,
            );
            self.y += 56.;
        }
    }
}
