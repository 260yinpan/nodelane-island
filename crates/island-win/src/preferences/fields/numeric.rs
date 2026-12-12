use super::*;
use Number::{Float, Integer};

#[derive(Clone, Copy)]
pub(super) struct Scale {
    min: Option<Number>,
    max: Option<Number>,
    step: Option<Number>,
    low: Number,
    high: Option<Number>,
}

pub(super) struct Track {
    state: Entity<SliderState>,
    _events: Subscription,
    scale: Scale,
    dragging: Option<Scale>,
}

impl Track {
    pub(super) fn dragging(&self) -> bool {
        self.dragging.is_some()
    }
}

impl Binding {
    fn live_slider(&self, snapshot: &Snapshot) -> bool {
        match &self.source {
            Source::Action(_, action) => matches!(action, ActionId::Named(_)),
            Source::Managed(..) => self
                .managed(snapshot)
                .is_some_and(|(p, _)| p.listens_to_settings),
        }
    }
}

fn number(n: Number) -> String {
    match n {
        Integer(i) => i.to_string(),
        Float(f) => f.to_string(),
    }
}

pub(super) fn value(n: Number) -> Value {
    match n {
        Integer(i) => Value::Integer(i),
        Float(f) => Value::Float(f),
    }
}

pub(super) fn parse(text: &str) -> Result<Number, String> {
    let text = text.trim();
    if let Ok(i) = text.parse() {
        return Ok(Integer(i));
    }
    // 超出 i64 的整数字面量不能退化为丢失低位的浮点数。
    if text.contains(['.', 'e', 'E'])
        && let Ok(f) = text.parse::<f64>()
        && f.is_finite()
    {
        return Ok(Float(f));
    }
    Err("请输入有效数字".into())
}

impl Scale {
    pub(super) fn managed<B: Copy + Into<Option<Number>>>(
        low: Number,
        c: &NumericConstraints<B>,
    ) -> Self {
        Self {
            min: c.min.into(),
            max: c.max.into(),
            step: c.step,
            low,
            high: None,
        }
    }

    pub(super) fn dynamic(low: f64, high: Option<f64>, c: &NumberBounds) -> Self {
        Self {
            min: c.min.map(Float),
            max: c.max.map(Float),
            step: c.step.map(Float),
            low: Float(low),
            high: high.map(Float),
        }
    }

    pub(super) fn with_value(mut self, pending: Option<&Value>) -> Self {
        if let Some(Value::Table(pair)) = pending {
            if let (Some(low), Some(high)) = (
                pair.get("low").and_then(Value::as_number),
                pair.get("high").and_then(Value::as_number),
            ) {
                self.low = low;
                self.high = Some(high);
            }
        } else if let Some(n) = pending.and_then(Value::as_number) {
            self.low = n;
        }
        self
    }

    pub(super) fn edit(self, text: &str, upper: bool) -> Result<Value, String> {
        let n = parse(text)?;
        if self
            .high
            .is_some_and(|h| if upper { n < self.low } else { n > h })
        {
            return Err("下限不能高于上限".into());
        }
        if !self.accepts(n) {
            let mut hint = match (self.min, self.max) {
                (Some(a), Some(b)) => format!("范围 {} – {}", number(a), number(b)),
                (Some(a), None) => format!("最小值 {}", number(a)),
                (None, Some(b)) => format!("最大值 {}", number(b)),
                _ => "请输入有效数字".into(),
            };
            if let Some(step) = self.step {
                hint.push_str(&format!(" · 步长 {}", number(step)));
            }
            return Err(hint);
        }
        Ok(self.replace(n, upper).payload())
    }

    fn accepts(self, n: Number) -> bool {
        n.validate_range(self.min, self.max, self.step).is_ok()
    }

    fn replace(mut self, n: Number, upper: bool) -> Self {
        let n = if matches!(self.low, Float(_)) && n == Float(n.as_f64()) {
            Float(n.as_f64())
        } else {
            n
        };
        if upper {
            self.high = Some(n)
        } else {
            self.low = n
        }
        self
    }

    fn payload(self) -> Value {
        match self.high {
            Some(high) => Value::Table(
                [
                    ("low".into(), value(self.low)),
                    ("high".into(), value(high)),
                ]
                .into(),
            ),
            None => value(self.low),
        }
    }

    // GPUI 只处理归一化游标；原值和步进保持 i64/f64。省略端点时仅扩展可视量程。
    fn domain(self) -> (f64, f64) {
        let low = self.low.as_f64();
        let high = self.high.unwrap_or(self.low).as_f64();
        let extra = (high - low).max(self.step.unwrap_or(Integer(1)).as_f64());
        (
            self.min
                .map_or((low - extra).clamp(f64::MIN, 0.), Number::as_f64),
            self.max
                .map_or((high + extra).clamp(1., f64::MAX), Number::as_f64),
        )
    }

    fn positions(self, current: Scale) -> SliderValue {
        let (min, max) = self.domain();
        let ratio = |n: Number| {
            let t = if max <= min {
                0.
            } else if (max - min).is_finite() {
                (n.as_f64() - min) / (max - min)
            } else {
                (n.as_f64() / 2. - min / 2.) / (max / 2. - min / 2.)
            };
            t.clamp(0., 1.) as f32
        };
        let low = ratio(current.low);
        match current.high {
            Some(high) => SliderValue::Range(low, ratio(high)),
            None => SliderValue::Single(low),
        }
    }

    fn moved(
        self,
        target: Number,
        upper: bool,
        b: &Binding,
        snapshot: &Snapshot,
        fields: &Fields,
    ) -> Self {
        let (mut min, mut max) = (self.min, self.max);
        if let Some(high) = self.high {
            if upper {
                min = Some(self.low)
            } else {
                max = Some(high)
            }
        }
        if let Some((plugin, name)) = b.managed(snapshot) {
            // 只收紧可动范围，不移动刻度原点。
            for (peer, invalid) in plugin.schema.numeric_peers(name) {
                let Some(v) = fields.peer_value(plugin, peer) else {
                    return self;
                };
                match invalid {
                    Ordering::Greater if max.is_none_or(|x| v < x) => max = Some(v),
                    Ordering::Less if min.is_none_or(|x| v > x) => min = Some(v),
                    _ => {}
                }
            }
        }
        let current = if upper {
            self.high.unwrap_or(self.low)
        } else {
            self.low
        };
        let mut n = target;
        if let Some(step) = self.step {
            let base = self.min.unwrap_or(Integer(0));
            let (origin, size) = (base.as_f64(), step.as_f64());
            let position = |x: Number| (x.as_f64() - origin) / size;
            let tick = |i: f64| {
                if let (Integer(b), Integer(s), Integer(_)) = (base, step, current) {
                    let v = i128::from(b).saturating_add((i as i128).saturating_mul(s.into()));
                    return Integer(v.clamp(i64::MIN.into(), i64::MAX.into()) as i64);
                }
                // 常用十进制刻度先放大再除回，避免在输入框显示 0.30000000000000004。
                let mut factor = 1.;
                for _ in 0..f64::DIGITS {
                    let (s, b) = (size * factor, origin * factor);
                    if s.fract() == 0.
                        && b.fract() == 0.
                        && (i * s + b).abs() < (1_u64 << 53) as f64
                    {
                        return Float((i * s + b) / factor);
                    }
                    factor *= 10.;
                }
                Float(i.mul_add(size, origin))
            };
            // 精确整数步进不经过 f64，避免 2^53 以上的 +/- 失效。
            if !matches!((target, step, base), (Integer(_), Integer(_), Integer(_))) {
                n = tick(position(target).round());
            }
            if let Some(x) = min.filter(|&x| n < x) {
                n = if self.accepts(x) {
                    x
                } else {
                    tick(position(x).ceil())
                };
            }
            if let Some(x) = max.filter(|&x| n > x) {
                n = if self.accepts(x) {
                    x
                } else {
                    tick(position(x).floor())
                };
            }
        } else if matches!(current, Integer(_)) && matches!(target, Float(_)) {
            n = Integer(target.as_f64().round() as i64);
        }
        if let Some(x) = min.filter(|&x| n < x) {
            n = x
        }
        if let Some(x) = max.filter(|&x| n > x) {
            n = x
        }
        if !self.accepts(n) {
            return self;
        }
        self.replace(n, upper)
    }
}

impl Panel {
    fn step_field(
        &mut self,
        b: &Binding,
        delta: i64,
        upper: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.prepare(b, window, cx) {
            return;
        }
        let Some(Edit {
            kind: Entry::Number(scale, _),
            ..
        }) = self.fields.edits.get(&b.id)
        else {
            return;
        };
        let scale = scale.with_value(self.fields.pending(b));
        let upper = upper && scale.high.is_some();
        let current = if upper {
            scale.high.unwrap_or(scale.low)
        } else {
            scale.low
        };
        let target = match (current, scale.step.unwrap_or(Integer(1))) {
            (Integer(n), Integer(s)) => Integer(n.saturating_add(delta * s)),
            (n, s) => Float(n.as_f64() + delta as f64 * s.as_f64()),
        };
        let next = scale.moved(target, upper, b, &self.snapshot, &self.fields);
        if (next.low, next.high) != (scale.low, scale.high) {
            self.discard(b.edit_id(upper), window, cx);
            self.submit(b, Some(next.payload()), cx);
        }
    }

    fn move_slider(
        &mut self,
        id: u64,
        pos: SliderValue,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.fields.edits.get(&id) else {
            return;
        };
        let b = edit.binding.clone();
        if !self.field_current(&b) {
            return;
        }
        let Some(track) = self.fields.tracks.get(&id) else {
            return;
        };
        let original = track.scale;
        let dragging = track.dragging;
        if dragging.is_none() && !self.prepare(&b, window, cx) {
            self.fields.tracks.remove(&id);
            return;
        }
        let current = dragging.unwrap_or_else(|| original.with_value(self.fields.pending(&b)));
        // 双游标只转换移动的一端，另一端不能在 f32 往返中丢失精度。
        let previous = original.positions(current);
        if pos == previous {
            return;
        }
        let upper = pos.is_range() && pos.end() != previous.end();
        let t = f64::from(if upper { pos.end() } else { pos.start() });
        let (min, max) = original.domain();
        let target = Float(min * (1. - t) + max * t);
        let next = current.moved(target, upper, &b, &self.snapshot, &self.fields);
        self.fields.tracks.get_mut(&id).expect("当前滑块").dragging = Some(next);
        cx.notify();
        if (next.low, next.high) != (current.low, current.high) {
            self.discard(b.edit_id(upper), window, cx);
            if b.live_slider(&self.snapshot) {
                self.submit(&b, Some(next.payload()), cx);
            }
        }
    }

    fn release_slider(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(track) = self.fields.tracks.get_mut(&id) else {
            return;
        };
        let Some(next) = track.dragging.take() else {
            return;
        };
        cx.notify();
        let original = track.scale;
        let Some(edit) = self.fields.edits.get(&id) else {
            return;
        };
        let b = edit.binding.clone();
        // 不监听 Settings 的插件和重建即失效的内联回调只接收松手终值。
        let submitted = original.with_value(self.fields.pending(&b));
        if !b.live_slider(&self.snapshot)
            && (next.low, next.high) != (submitted.low, submitted.high)
        {
            self.submit(&b, Some(next.payload()), cx);
        }
    }

    pub(super) fn finish_drag(&mut self, cx: &mut Context<Self>) {
        // 关窗或切页会先销毁滑块，不能再等鼠标抬起事件。
        if let Some((&id, _)) = self.fields.tracks.iter().find(|(_, t)| t.dragging()) {
            self.release_slider(id, cx);
        }
    }
}

impl Form<'_, '_> {
    pub(super) fn numeric(
        &mut self,
        b: &Binding,
        label: &str,
        scale: Scale,
        unit: Option<&str>,
        slider: bool,
        title: Option<Div>,
    ) -> Div {
        let locked = self.locked();
        let id = b.id;
        let scale = scale.with_value(self.panel.fields.pending(b));
        let current = self
            .panel
            .fields
            .tracks
            .get(&id)
            .and_then(|t| t.dragging)
            .unwrap_or(scale);
        let low = self.edit(
            b,
            Entry::Number(current, false),
            number(current.low),
            "",
            if current.high.is_some() {
                "下限"
            } else {
                label
            },
        );
        let mut controls = if let Some(high) = current.high {
            row().child(low).child("–").child(self.edit(
                b,
                Entry::Number(current, true),
                number(high),
                "",
                "上限",
            ))
        } else {
            let step = |delta, symbol| {
                let b = b.clone();
                button(key((id, delta)), symbol)
                    .disabled(locked)
                    .accessibility_label(if delta < 0 { "减小" } else { "增大" })
                    .on_click(self.cx.listener(move |panel, _, window, cx| {
                        panel.step_field(&b, delta, false, window, cx)
                    }))
            };
            row().child(step(-1, "−")).child(low).child(step(1, "+"))
        };
        if let Some(unit) = unit {
            controls = controls.child(caption(self.panel.colors, unit.to_owned()));
        }
        let body = if let Some(title) = title {
            column().gap(px(12.)).child(
                row()
                    .flex_wrap()
                    .child(
                        title
                            .flex_1()
                            .min_w(px(128.))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(controls.w(px(184.))),
            )
        } else {
            column().child(controls)
        };
        if !slider {
            return body;
        }
        let track = self.panel.fields.tracks.entry(id).or_insert_with(|| {
            let state = self.cx.new(|_| {
                SliderState::new()
                    .max(1.)
                    .step(0.)
                    .default_value(scale.positions(scale))
            });
            let events = self.cx.subscribe_in(
                &state,
                self.window,
                move |panel, _, event: &SliderEvent, window, cx| match *event {
                    SliderEvent::Change(pos) => panel.move_slider(id, pos, window, cx),
                    SliderEvent::Release(_) => panel.release_slider(id, cx),
                },
            );
            Track {
                state,
                _events: events,
                scale,
                dragging: None,
            }
        });
        if track.dragging.is_none() {
            track.scale = scale
        }
        let pos = track.scale.positions(current);
        if track.state.read(self.cx).value() != pos {
            track
                .state
                .update(self.cx, |state, cx| state.set_value(pos, self.window, cx));
        }
        let binding = b.clone();
        body.child(
            focus_target(row())
                .px(px(8.))
                .capture_key_down(self.cx.listener(
                    move |panel, event: &KeyDownEvent, window, cx| {
                        let delta = match event.keystroke.key.as_str() {
                            "left" | "down" => -1,
                            "right" | "up" => 1,
                            _ => return,
                        };
                        panel.step_field(
                            &binding,
                            delta,
                            event.keystroke.modifiers.shift,
                            window,
                            cx,
                        );
                        cx.stop_propagation();
                    },
                ))
                .child(
                    Slider::new(&track.state)
                        .disabled(locked)
                        .accessibility_label(label.to_owned()),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ActionId, Binding, Fields, Float, Integer, NumberBounds, Scale, Snapshot, Source, Value,
        parse,
    };
    use crate::preferences::tests::Fixture;
    use island_core::prefs::{NumericConstraints, SettingSpec, SettingType, SettingsSchema};
    use std::sync::Arc;

    #[test]
    fn one_way_bound_survives_page_switch_until_last_edit_is_acknowledged() {
        let mut snapshot = Fixture::new().0;
        let plugin = &mut Arc::make_mut(&mut snapshot.plugins)[0];
        let low = NumericConstraints {
            min: Some(Integer(1)),
            step: Some(Integer(2)),
            lte: Some("high".into()),
            ..Default::default()
        };
        let scale = Scale::managed(Integer(1), &low);
        let spec = |key: &str, n, bounds| {
            (
                key.to_owned(),
                SettingSpec {
                    label: key.into(),
                    description: None,
                    group: None,
                    default: Value::Integer(n),
                    kind: SettingType::Number(bounds),
                },
            )
        };
        plugin.schema = SettingsSchema::new(vec![
            spec("low", 5, low),
            spec("high", 8, NumericConstraints::default()),
        ])
        .unwrap();
        plugin.settings = plugin.schema.defaults();
        plugin.settings.insert("low".into(), Value::Integer(1));
        plugin.settings.insert("high".into(), Value::Integer(4));
        let bind = |id, key: &str| Binding {
            id,
            source: Source::Managed(plugin.id.clone(), key.into(), None),
        };
        let (low, high) = (bind(1, "low"), bind(2, "high"));
        let mut fields = Fields::default();
        // 上限 4 → 8 → 4，旧快照虽与终值相同，也不能提前确认或被中间值覆盖。
        fields.begin(1, &snapshot, None);
        fields.submitted(&snapshot, &high, Some(Value::Integer(8)), 1);
        fields.submitted(&snapshot, &high, Some(Value::Integer(4)), 2);
        fields.begin(1, &snapshot, None);
        Arc::make_mut(&mut snapshot.plugins)[0]
            .settings
            .insert("high".into(), Value::Integer(8));
        fields.acknowledge(1);
        // 切换到托管 low 的业务子页，保留 high 的提交，但不能串到另一插件的同名项。
        fields.reset_page();
        fields.begin(2, &snapshot, None);
        let other = Binding {
            id: 3,
            source: Source::Managed(snapshot.plugins[1].id.clone(), "high".into(), None),
        };
        assert!(fields.pending(&other).is_none());
        // 在途上限 4 不在下限的奇数刻度上；复原到 5 要拒绝，拖动只能到 3。
        assert!(fields.validate(&snapshot, &low, None).is_err());
        let moved = scale.moved(Integer(9), false, &low, &snapshot, &fields);
        assert_eq!(moved.low, Integer(3));
        fields.submitted(&snapshot, &low, Some(moved.payload()), 3);
        fields.acknowledge(2);
        assert!(fields.pending(&high).is_none());
        assert!(
            fields
                .validate(&snapshot, &high, Some(&Value::Integer(2)))
                .is_err()
        );
        assert!(
            fields
                .validate(&snapshot, &high, Some(&Value::Integer(3)))
                .is_ok()
        );
        fields.acknowledge(3);
        assert!(fields.pending(&low).is_none());
    }

    #[test]
    fn range_edit_uses_pending_peer_and_preserves_decimal_grid() {
        let bounds = NumberBounds {
            min: Some(0.1),
            max: Some(1.),
            step: Some(0.1),
            unit: None,
        };
        let scale = Scale::dynamic(0.2, Some(0.8), &bounds);
        let b = Binding {
            id: 1,
            source: Source::Action(7, ActionId::Named("range".into())),
        };
        let mut fields = Fields::default();
        let snapshot = Snapshot::default();
        // 上限已提交，插件还没重建页面；旧快照上的下限输入和滑块都必须以新上限为准。
        let upper = scale.edit("0.3", true).unwrap();
        fields.submitted(&snapshot, &b, Some(upper), 1);
        let current = scale.with_value(fields.pending(&b));
        assert!(current.edit("0.4", false).is_err());
        assert!(current.edit("0.25", false).is_err());
        let moved = current.moved(Float(0.9), false, &b, &snapshot, &fields);
        assert_eq!(
            moved.payload(),
            Value::Table(
                [
                    ("low".into(), Value::Float(0.3)),
                    ("high".into(), Value::Float(0.3))
                ]
                .into()
            )
        );
        assert_eq!(
            parse("9007199254740993"),
            Ok(Integer(9_007_199_254_740_993))
        );
        assert!(parse("9223372036854775808").is_err());
    }
}
