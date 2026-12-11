use super::{flag, list};
use crate::prefs::rgb;
use island_core::prefs::{NumberBounds, PrefsInput, PrefsTag, SelectOption, SelectValue};
use mlua::{Error, Result, Table, Value};

pub(super) fn finite(v: Value) -> Result<f64> {
    match v {
        Value::Integer(i) => Ok(i as f64),
        Value::Number(n) if n.is_finite() => Ok(n),
        _ => Err(Error::runtime("expected a finite number")),
    }
}

pub(super) fn number(t: &Table, k: &str) -> Result<f64> {
    finite(t.raw_get(k)?)
}

pub(super) fn bounds(t: &Table, low: f64, high: f64) -> Result<NumberBounds> {
    let optional = |key| t.raw_get::<Option<Value>>(key)?.map(finite).transpose();
    let bounds = NumberBounds {
        min: optional("min")?,
        max: optional("max")?,
        step: optional("step")?,
        unit: t.raw_get("unit")?,
    };
    if bounds.min.is_some_and(|n| n > low)
        || bounds.max.is_some_and(|n| n < high)
        || bounds.step.is_some_and(|n| n <= 0.)
    {
        return Err(Error::runtime("invalid preference input bounds or step"));
    }
    Ok(bounds)
}

fn choice(v: Value) -> Result<SelectValue> {
    match v {
        Value::String(s) => Ok(SelectValue::String(s.to_str()?.to_owned())),
        Value::Integer(i) => Ok(SelectValue::Integer(i)),
        _ => Err(Error::runtime("select value must be a string or integer")),
    }
}

pub(super) fn parse(kind: &str, t: &Table) -> Result<PrefsInput> {
    Ok(match kind {
        "toggle" => PrefsInput::Toggle(
            flag(t, "value")?.ok_or_else(|| Error::runtime("missing toggle value"))?,
        ),
        "slider" | "number" => {
            let value = number(t, "value")?;
            let bounds = bounds(t, value, value)?;
            if kind == "slider" {
                PrefsInput::Slider { value, bounds }
            } else {
                PrefsInput::Number { value, bounds }
            }
        }
        "select" => {
            let value = choice(t.raw_get("value")?)?;
            let options = list(t, "options", |option: Table| {
                Ok(SelectOption {
                    value: choice(option.raw_get("value")?)?,
                    label: option.raw_get("label")?,
                })
            })?;
            if !options.iter().any(|o| o.value == value) {
                return Err(Error::runtime("select value is missing from options"));
            }
            PrefsInput::Select { value, options }
        }
        "text" => PrefsInput::Text {
            value: t.raw_get("value")?,
            placeholder: t.raw_get("placeholder")?,
            validation_error: t.raw_get("validation_error")?,
        },
        "tags" => PrefsInput::Tags(super::read_array(t.raw_get("value")?, |v| match v {
            Value::String(s) => Ok(PrefsTag::String(s.to_str()?.to_owned())),
            Value::Integer(i) => Ok(PrefsTag::Integer(i)),
            Value::Number(n) if n.is_finite() => Ok(PrefsTag::Float(n)),
            _ => Err(Error::runtime("tags require strings or finite numbers")),
        })?),
        "color" => PrefsInput::Color {
            value: rgb(&t.raw_get::<String>("value")?)?,
            presets: list(t, "presets", |s: String| rgb(&s))?,
        },
        _ => unreachable!("island.prefs only installs known constructors"),
    })
}
