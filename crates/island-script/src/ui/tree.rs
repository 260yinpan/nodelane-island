use super::options::Options;
use island_core::{
    activity::{ActivityViews, ExpandedSize, ExpandedViews, Presentation},
    layout::{Identity, NodeId, Slot, ViewPath},
    view::{Align, Color, Common, Key, Stack, View, ViewKind},
};
use mlua::{AnyUserData, Error, FromLua, Function, Lua, Result, Table, Value};
use std::collections::HashSet;

// Children and callbacks live in Lua user values so that the VM can collect cycles,
// e.g. a Button whose on_click closure captures its own View.
struct Element {
    common: Common,
    kind: Kind,
}

enum Kind {
    Leaf(ViewKind),
    Stack {
        build: fn(Stack) -> ViewKind,
        spacing: f32,
        align: Align,
    },
    Button(Option<Color>),
}

pub(super) fn leaf(lua: &Lua, opts: &Options, kind: ViewKind) -> Result<AnyUserData> {
    lua.create_any_userdata(Element {
        common: opts.common()?,
        kind: Kind::Leaf(kind),
    })
}

fn view_arg(value: AnyUserData) -> Result<AnyUserData> {
    if value.is::<Element>() {
        Ok(value)
    } else {
        Err(Error::runtime("expected an island.ui View"))
    }
}

pub(super) fn stack(lua: &Lua, args: Table, build: fn(Stack) -> ViewKind) -> Result<AnyUserData> {
    let mut items = Vec::with_capacity(args.raw_len());
    args.for_each(|key: Value, value: Value| {
        if let Value::Integer(index) = key {
            items.push((index, view_arg(AnyUserData::from_lua(value, lua)?)?));
        }
        Ok(())
    })?;
    items.sort_unstable_by_key(|(index, _)| *index);
    let children = lua.create_table_with_capacity(items.len(), 0)?;
    for (index, (_, child)) in items.into_iter().enumerate() {
        children.raw_set(index + 1, child)?;
    }
    let opts = Options(Some(args));
    let element = lua.create_any_userdata(Element {
        common: opts.common()?,
        kind: Kind::Stack {
            build,
            spacing: opts.number("spacing")?.unwrap_or_default(),
            align: match opts.get::<String>("align")?.as_deref() {
                None | Some("center") => Align::Center,
                Some("start") => Align::Start,
                Some("end") => Align::End,
                _ => return Err(Error::runtime("align must be start, center or end")),
            },
        },
    })?;
    element.set_user_value(children)?;
    Ok(element)
}

pub(super) fn button(
    lua: &Lua,
    (child, click, opts): (AnyUserData, Function, Options),
) -> Result<AnyUserData> {
    let element = lua.create_any_userdata(Element {
        common: opts.common()?,
        kind: Kind::Button(opts.color("accent")?),
    })?;
    element.set_user_value(view_arg(child)?)?;
    element.set_nth_user_value(2, click)?;
    Ok(element)
}

struct Callback {
    identity: Option<Identity>,
    path: ViewPath,
    click: Function,
}

#[derive(Default)]
pub(crate) struct Buttons(Vec<Callback>);

impl Buttons {
    pub(crate) fn get(&self, node: &NodeId, path: &ViewPath) -> Option<Function> {
        let callback = match node {
            NodeId::Path(_) => self
                .0
                .iter()
                .find(|c| c.identity.is_none() && &c.path == path),
            // A keyed group can move while the click is in flight. The same identity can
            // also occur in Compact and Expanded, each with its own callback.
            NodeId::Stable(id) => self
                .0
                .iter()
                .filter(|c| c.identity.as_ref() == Some(id))
                .min_by_key(|c| {
                    (
                        presentation(c.path.slot) != presentation(path.slot),
                        c.path.slot != path.slot,
                        &c.path != path,
                    )
                }),
        }?;
        Some(callback.click.clone())
    }
}

fn presentation(slot: Slot) -> Presentation {
    match slot {
        Slot::CompactLeading | Slot::CompactTrailing | Slot::Overflow => Presentation::Compact,
        Slot::Minimal => Presentation::Minimal,
        Slot::Leading | Slot::Center | Slot::Trailing | Slot::Bottom => Presentation::Expanded,
    }
}

#[derive(Default)]
struct Snapshot {
    buttons: Buttons,
    path: Vec<usize>,
    keys: HashSet<Key>,
}

impl Snapshot {
    fn slot(&mut self, opts: &Options, field: &str, slot: Slot) -> Result<Option<View>> {
        opts.get(field)?
            .map(|v| self.node(v, slot, None))
            .transpose()
    }

    fn node(
        &mut self,
        value: AnyUserData,
        slot: Slot,
        parent: Option<(&Key, usize)>,
    ) -> Result<View> {
        let element = value.borrow::<Element>()?;
        // Layout grants the first occurrence of a Key in tree order stable identity.
        // Its unkeyed descendants are identified relative to that node, across moves.
        let key = element
            .common
            .key
            .as_ref()
            .filter(|k| self.keys.insert((*k).clone()));
        let child_parent = key.map(|k| (k, self.path.len())).or(parent);
        let kind = match &element.kind {
            Kind::Leaf(kind) => kind.clone(),
            Kind::Stack {
                build,
                spacing,
                align,
            } => {
                let items: Table = value.user_value()?;
                let mut children = Vec::with_capacity(items.raw_len());
                for (i, child) in items.sequence_values().enumerate() {
                    self.path.push(i);
                    children.push(self.node(child?, slot, child_parent)?);
                    self.path.pop();
                }
                build(Stack {
                    children,
                    spacing: *spacing,
                    align: *align,
                })
            }
            Kind::Button(accent) => {
                self.buttons.0.push(Callback {
                    identity: match &element.common.key {
                        Some(_) => key.cloned().map(Identity::Key),
                        None => parent.map(|(k, depth)| {
                            Identity::Child(k.clone(), self.path[depth..].into())
                        }),
                    },
                    path: ViewPath {
                        slot,
                        children: self.path.as_slice().into(),
                    },
                    click: value.nth_user_value(2)?,
                });
                self.path.push(0);
                let child = self.node(value.user_value()?, slot, child_parent)?;
                self.path.pop();
                ViewKind::Button {
                    child: Box::new(child),
                    accent: *accent,
                }
            }
        };
        Ok(View {
            kind,
            common: element.common.clone(),
        })
    }
}

pub(crate) fn views(table: Table) -> Result<(ActivityViews, Buttons)> {
    let compact = Options(table.get("compact")?);
    let expanded = Options(table.get("expanded")?);
    let mut tree = Snapshot::default();
    let compact_leading = tree.slot(&compact, "leading", Slot::CompactLeading)?;
    let compact_trailing = tree.slot(&compact, "trailing", Slot::CompactTrailing)?;
    tree.keys.clear();
    let minimal = tree.slot(&Options(Some(table)), "minimal", Slot::Minimal)?;
    tree.keys.clear();
    let expanded = ExpandedViews {
        size: match expanded.get::<String>("size")?.as_deref() {
            None | Some("m") => ExpandedSize::M,
            Some("s") => ExpandedSize::S,
            Some("l") => ExpandedSize::L,
            _ => return Err(Error::runtime("expanded.size must be s, m or l")),
        },
        leading: tree.slot(&expanded, "leading", Slot::Leading)?,
        center: tree.slot(&expanded, "center", Slot::Center)?,
        trailing: tree.slot(&expanded, "trailing", Slot::Trailing)?,
        bottom: tree.slot(&expanded, "bottom", Slot::Bottom)?,
    };
    Ok((
        ActivityViews {
            compact_leading,
            compact_trailing,
            minimal,
            expanded,
        },
        tree.buttons,
    ))
}
