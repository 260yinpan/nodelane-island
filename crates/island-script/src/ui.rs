//! Plugin-thread View construction. Only the finished core trees leave this LuaJIT VM.
mod canvas;
mod image;
mod options;
#[cfg(test)]
mod tests;
mod tree;

pub(crate) use options::color;
pub(crate) use tree::{Buttons, views};

use island_core::view::{ContentTransition, Progress, Stack, Symbol, Text, TextStyle, ViewKind};
use mlua::{AnyUserData, Error, Lua, Result, Table};
use options::{Finite, Options};
use std::path::Path;
use tree::leaf;

pub(crate) fn install(lua: &Lua, source_dir: &Path) -> Result<Table> {
    let ui = lua.create_table()?;
    for (name, kind) in [
        ("hstack", ViewKind::HStack as fn(Stack) -> ViewKind),
        ("vstack", ViewKind::VStack),
        ("zstack", ViewKind::ZStack),
    ] {
        ui.set(
            name,
            lua.create_function(move |lua, t| tree::stack(lua, t, kind))?,
        )?;
    }
    ui.set(
        "spacer",
        lua.create_function(|lua, (min, opts): (Option<Finite>, Options)| {
            leaf(
                lua,
                &opts,
                ViewKind::Spacer {
                    min: min.map_or(0., |n| n.0),
                },
            )
        })?,
    )?;
    ui.set("text", lua.create_function(text)?)?;
    ui.set(
        "symbol",
        lua.create_function(|lua, (name, opts): (String, Options)| {
            leaf(
                lua,
                &opts,
                ViewKind::Symbol(Symbol {
                    name: name.into(),
                    size: opts.number("size")?,
                    color: opts.color("color")?,
                }),
            )
        })?,
    )?;
    for (name, kind) in [
        ("progress", ViewKind::Progress as fn(Progress) -> ViewKind),
        ("ring", ViewKind::Ring),
    ] {
        ui.set(
            name,
            lua.create_function(move |lua, (v, opts): (Finite, Options)| {
                leaf(
                    lua,
                    &opts,
                    kind(Progress {
                        value: v.0.clamp(0., 1.),
                        color: opts.color("color")?,
                    }),
                )
            })?,
        )?;
    }
    ui.set("image", image::constructor(lua, source_dir)?)?;
    ui.set("canvas", lua.create_function(canvas::canvas)?)?;
    ui.set("button", lua.create_function(tree::button)?)?;
    Ok(ui)
}

fn text(lua: &Lua, (content, opts): (String, Options)) -> Result<AnyUserData> {
    let style = match opts.get::<String>("style")?.as_deref() {
        None | Some("label") => TextStyle::Label,
        Some("metric") => TextStyle::Metric,
        Some("title") => TextStyle::Title,
        Some("subtitle") => TextStyle::Subtitle,
        Some("kpi") => TextStyle::Kpi,
        Some("caption") => TextStyle::Caption,
        _ => return Err(Error::runtime("unknown text style")),
    };
    let transition = match opts.get::<String>("transition")?.as_deref() {
        None => None,
        Some("numeric") => Some(ContentTransition::Numeric),
        Some("blur") => Some(ContentTransition::Blur),
        Some("fade") => Some(ContentTransition::Fade),
        _ => return Err(Error::runtime("unknown text transition")),
    };
    let lines = opts.number("lines")?.unwrap_or(1.);
    if lines.fract() != 0. || !(1. ..=255.).contains(&lines) {
        return Err(Error::runtime("lines must be an integer from 1 to 255"));
    }
    leaf(
        lua,
        &opts,
        ViewKind::Text(Text {
            content: content.into(),
            style,
            color: opts.color("color")?,
            lines: lines as u8,
            transition,
        }),
    )
}
