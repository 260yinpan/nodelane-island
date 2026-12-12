use super::*;
use crate::prefs::{NumberBounds, NumericConstraints};
use Number::{Float, Integer};

#[derive(Clone, Copy)]
pub(super) struct Scale {
    min: Option<Number>,
    max: Option<Number>,
    step: Option<Number>,
    pub low: Number,
    pub high: Option<Number>,
}

pub(super) fn number(n: Number) -> String {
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

pub(super) fn parse_number(text: &str) -> Result<Number, String> {
    let text = text.trim();
    if let Ok(i) = text.parse() {
        return Ok(Integer(i));
    }
    // 超过 i64 范围的整数字面量不能静默转成丢失低位的浮点数。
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
        value: Number,
        bounds: &NumericConstraints<B>,
    ) -> Self {
        Self {
            min: bounds.min.into(),
            max: bounds.max.into(),
            step: bounds.step,
            low: value,
            high: None,
        }
    }

    pub(super) fn dynamic(low: f64, high: Option<f64>, bounds: &NumberBounds) -> Self {
        Self {
            min: bounds.min.map(Float),
            max: bounds.max.map(Float),
            step: bounds.step.map(Float),
            low: Float(low),
            high: high.map(Float),
        }
    }

    pub(super) fn edit(self, text: &str, upper: bool) -> Result<Value, String> {
        let n = parse_number(text)?;
        if self
            .high
            .is_some_and(|h| if upper { n < self.low } else { n > h })
        {
            return Err("下限不能高于上限".into());
        }
        if !self.accepts(n) {
            return Err(self.hint());
        }
        Ok(self.replace(n, upper).payload())
    }

    // 动态数值没有 Header，仍与第一层共用步长原点、浮点容差和边界校验。
    fn accepts(self, n: Number) -> bool {
        let spec = SettingSpec {
            label: String::new(),
            description: None,
            group: None,
            default: value(self.low),
            kind: SettingType::Number(NumericConstraints {
                min: self.min,
                max: self.max,
                step: self.step,
                ..Default::default()
            }),
        };
        spec.validate_value("", &value(n)).is_ok()
    }

    pub(super) fn hint(self) -> String {
        let mut hint = match (self.min, self.max) {
            (Some(a), Some(b)) => format!("范围 {} – {}", number(a), number(b)),
            (Some(a), None) => format!("最小值 {}", number(a)),
            (None, Some(b)) => format!("最大值 {}", number(b)),
            _ => "请输入有效数字".into(),
        };
        if let Some(step) = self.step {
            hint.push_str(&format!(" · 步长 {}", number(step)));
        }
        hint
    }

    fn replace(mut self, n: Number, upper: bool) -> Self {
        let n = if matches!(self.low, Float(_)) && n == Float(n.as_f64()) {
            Float(n.as_f64())
        } else {
            n
        };
        if upper {
            self.high = Some(n);
        } else {
            self.low = n;
        }
        self
    }

    pub(super) fn payload(self) -> Value {
        if let Some(high) = self.high {
            Value::Table(
                [
                    ("low".into(), value(self.low)),
                    ("high".into(), value(high)),
                ]
                .into(),
            )
        } else {
            value(self.low)
        }
    }

    // Lua 允许省略任一端点；给未限定的一端保留可拖空间，精确输入仍可超过可视范围。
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

    pub(super) fn ratio(self, n: Number) -> f32 {
        let (min, max) = self.domain();
        if max <= min {
            return 0.;
        }
        let ratio = if (max - min).is_finite() {
            (n.as_f64() - min) / (max - min)
        } else {
            (n.as_f64() / 2. - min / 2.) / (max / 2. - min / 2.)
        };
        ratio.clamp(0., 1.) as f32
    }

    pub(super) fn ticks(self, width: f32) -> usize {
        let Some(step) = self.step else { return 0 };
        let (min, max) = self.domain();
        let count = (max - min) / step.as_f64();
        // 小于一个栅格的刻度会粘连；拖动仍按原步长对齐。
        if count > f64::from(width / 4.) || count.fract() != 0. {
            return 0;
        }
        count as usize
    }

    pub(super) fn drag(
        self,
        start: f32,
        at: f32,
        source: &Source,
        snapshot: &Snapshot,
        state: &State,
    ) -> Self {
        let upper = self.high.is_some_and(|high| {
            let mid = (self.ratio(self.low) + self.ratio(high)) * 0.5;
            // 起点决定拖哪个游标；两者重叠时允许向任一方向拆开。
            if high == self.low {
                at >= mid
            } else {
                start > mid
            }
        });
        let (min, max) = self.domain();
        let t = f64::from(at.clamp(0., 1.));
        let target = min * (1. - t) + max * t;
        self.clamp_to_grid(Float(target), upper, source, snapshot, state)
    }

    pub(super) fn step(
        self,
        delta: i64,
        upper: bool,
        source: &Source,
        snapshot: &Snapshot,
        state: &State,
    ) -> Self {
        let step = self.step.unwrap_or(Integer(1));
        let upper = upper && self.high.is_some();
        let current = if upper {
            self.high.unwrap_or(self.low)
        } else {
            self.low
        };
        let target = match (current, step) {
            (Integer(n), Integer(s)) => Integer(n.saturating_add(delta * s)),
            (n, s) => Float(n.as_f64() + delta as f64 * s.as_f64()),
        };
        self.clamp_to_grid(target, upper, source, snapshot, state)
    }

    fn clamp_to_grid(
        self,
        n: Number,
        upper: bool,
        source: &Source,
        snapshot: &Snapshot,
        state: &State,
    ) -> Self {
        let (mut min, mut max) = (self.min, self.max);
        if let Some(high) = self.high {
            if upper {
                min = Some(self.low)
            } else {
                max = Some(high)
            }
        }
        if let Some((plugin, key)) = source.managed(snapshot) {
            // 关联约束可能只写在另一端；收紧可拖区间，保留 Header 的刻度原点。
            for (name, spec) in plugin.schema.iter() {
                let (lte, gte) = match &spec.kind {
                    SettingType::Number(c) => (&c.lte, &c.gte),
                    SettingType::Slider(c) => (&c.lte, &c.gte),
                    _ => continue,
                };
                for (other, smaller) in [(lte, true), (gte, false)] {
                    let Some(other) = other.as_deref() else {
                        continue;
                    };
                    let (peer, ceiling) = if key == name {
                        (other, smaller)
                    } else if key == other {
                        (name, !smaller)
                    } else {
                        continue;
                    };
                    let value = state
                        .settings
                        .get(peer)
                        .map(|p| &p.latest)
                        .or_else(|| plugin.settings.get(peer));
                    if let Some(v) = value.and_then(Value::as_number) {
                        if ceiling && max.is_none_or(|x| v < x) {
                            max = Some(v)
                        }
                        if !ceiling && min.is_none_or(|x| v > x) {
                            min = Some(v)
                        }
                    }
                }
            }
        }
        let base = self.min.unwrap_or(Integer(0));
        let current = if upper {
            self.high.unwrap_or(self.low)
        } else {
            self.low
        };
        let mut result = n;
        if let Some(step) = self.step {
            let origin = base.as_f64();
            let size = step.as_f64();
            let position = |n: Number| (n.as_f64() - origin) / size;
            let on_grid = |tick: f64| {
                if let (Integer(b), Integer(s), Integer(_)) = (base, step, current) {
                    let v = i128::from(b).saturating_add((tick as i128).saturating_mul(s.into()));
                    return Integer(v.clamp(i64::MIN.into(), i64::MAX.into()) as i64);
                }
                // 对常用十进制刻度先放大再除回，避免显示 0.30000000000000004。
                let mut factor = 1.;
                for _ in 0..f64::DIGITS {
                    let (s, b) = (size * factor, origin * factor);
                    if s.fract() == 0.
                        && b.fract() == 0.
                        && (tick * s + b).abs() < (1_u64 << 53) as f64
                    {
                        return Float((tick * s + b) / factor);
                    }
                    factor *= 10.;
                }
                Float(tick.mul_add(size, origin))
            };
            // 整数步进不经 f64，避免越过 2^53 后 +/- 失效。
            if !matches!((n, step, base), (Integer(_), Integer(_), Integer(_))) {
                result = on_grid(position(n).round());
            }
            if let Some(x) = min.filter(|&x| result < x) {
                result = if self.accepts(x) {
                    x
                } else {
                    on_grid(position(x).ceil())
                };
            }
            if let Some(x) = max.filter(|&x| result > x) {
                result = if self.accepts(x) {
                    x
                } else {
                    on_grid(position(x).floor())
                };
            }
        } else if matches!(current, Integer(_)) && matches!(n, Float(_)) {
            result = Integer(n.as_f64().round() as i64);
        }
        if let Some(a) = min.filter(|&a| result < a) {
            result = a
        }
        if let Some(b) = max.filter(|&b| result > b) {
            result = b
        }
        if !result.as_f64().is_finite() {
            return self;
        }
        self.replace(result, upper)
    }
}
