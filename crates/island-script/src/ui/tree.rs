use super::options::Options;
use island_core::{
    activity::{ActivityViews, ExpandedSize, ExpandedViews, Presentation},
    layout::{Identity, NodeId, Slot, ViewPath},
    view::{Align, Color, Common, Key, MAX_PAGES, Stack, View, ViewKind},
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
    Pager(u64),
    Button(Option<Color>, u64),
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

fn children(lua: &Lua, args: &Table) -> Result<Table> {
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
    Ok(children)
}

pub(super) fn pager(lua: &Lua, args: Table, generation: u64) -> Result<AnyUserData> {
    let pages = children(lua, &args)?;
    if !(1..=usize::from(MAX_PAGES)).contains(&pages.raw_len()) {
        return Err(Error::runtime("pager requires 1–8 pages"));
    }
    let element = lua.create_any_userdata(Element {
        common: Options(Some(args)).common()?,
        kind: Kind::Pager(generation),
    })?;
    element.set_user_value(pages)?;
    Ok(element)
}

pub(super) fn stack(lua: &Lua, args: Table, build: fn(Stack) -> ViewKind) -> Result<AnyUserData> {
    let children = children(lua, &args)?;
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
    generation: u64,
) -> Result<AnyUserData> {
    let element = lua.create_any_userdata(Element {
        common: opts.common()?,
        kind: Kind::Button(opts.color("accent")?, generation),
    })?;
    element.set_user_value(view_arg(child)?)?;
    element.set_nth_user_value(2, click)?;
    Ok(element)
}

struct Callback {
    identity: Option<Identity>,
    path: ViewPath,
    slider: bool,
    function: Function,
}

#[derive(Default)]
pub(crate) struct Actions(Vec<Callback>);

impl Actions {
    pub(crate) fn get(&self, node: &NodeId, path: &ViewPath, slider: bool) -> Option<Function> {
        let callback = match node {
            NodeId::Path(_) => self
                .0
                .iter()
                .find(|c| c.identity.is_none() && &c.path == path),
            NodeId::Stable(id) => self
                .0
                .iter()
                .find(|c| c.identity.as_ref() == Some(id) && c.path.same_scope(path)),
        }?;
        // 同一个 Key 换成另一种动作时，迟到的点击或提交一律丢弃。
        (callback.slider == slider).then(|| callback.function.clone())
    }
}

#[derive(Default)]
struct Snapshot {
    actions: Actions,
    path: Vec<usize>,
    keys: HashSet<Key>,
    pager: bool,
}

impl Snapshot {
    fn slot(&mut self, opts: &Options, field: &str, slot: Slot) -> Result<Option<View>> {
        opts.get(field)?
            .map(|v| self.node(v, slot, None, slot.presentation() == Presentation::Expanded))
            .transpose()
    }

    fn node(
        &mut self,
        value: AnyUserData,
        slot: Slot,
        parent: Option<(&Key, usize)>,
        sliders: bool,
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
        // 锚点与按钮内只绘制进度。重排到这些位置后，同 Key 的迟到提交也必须失效。
        let sliders = sliders && element.common.opacity > 0.;
        let action = match &element.kind {
            Kind::Button(_, generation) => Some((*generation, false)),
            Kind::Leaf(ViewKind::Slider { generation, .. }) if sliders => Some((*generation, true)),
            _ => None,
        };
        if let Some((generation, slider)) = action {
            self.actions.0.push(Callback {
                identity: match &element.common.key {
                    Some(_) => key.cloned().map(Identity::Key),
                    None => parent
                        .map(|(k, depth)| Identity::Child(k.clone(), self.path[depth..].into())),
                },
                path: ViewPath {
                    slot,
                    children: self.path.as_slice().into(),
                    generation,
                },
                slider,
                function: value.nth_user_value(2)?,
            });
        }
        if matches!(element.kind, Kind::Pager(_)) {
            if self.pager || !self.path.is_empty() || slot.presentation() != Presentation::Expanded
            {
                return Err(Error::runtime(
                    "pager must be the root of one Expanded Slot",
                ));
            }
            self.pager = true;
        }
        let mut children = || -> Result<Vec<View>> {
            let items: Table = value.user_value()?;
            let mut children = Vec::with_capacity(items.raw_len());
            for (i, child) in items.sequence_values().enumerate() {
                self.path.push(i);
                children.push(self.node(child?, slot, child_parent, sliders)?);
                self.path.pop();
            }
            Ok(children)
        };
        let kind = match &element.kind {
            Kind::Leaf(kind) => kind.clone(),
            Kind::Pager(generation) => {
                let pages = children()?;
                if !pages.iter().all(content) {
                    return Err(Error::runtime("pager pages require content"));
                }
                ViewKind::Pager {
                    pages,
                    generation: *generation,
                }
            }
            Kind::Stack {
                build,
                spacing,
                align,
            } => build(Stack {
                children: children()?,
                spacing: *spacing,
                align: *align,
            }),
            Kind::Button(accent, generation) => {
                self.path.push(0);
                let child = self.node(value.user_value()?, slot, child_parent, false)?;
                self.path.pop();
                ViewKind::Button {
                    child: Box::new(child),
                    accent: *accent,
                    generation: *generation,
                }
            }
        };
        Ok(View {
            kind,
            common: element.common.clone(),
        })
    }
}

pub(crate) fn views(table: Table) -> Result<(ActivityViews, Actions)> {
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
    if expanded.size == ExpandedSize::S && expanded.bottom.as_ref().is_some_and(is_pager) {
        return Err(Error::runtime("Expanded-S has no bottom Slot for pager"));
    }
    Ok((
        ActivityViews {
            compact_leading,
            compact_trailing,
            minimal,
            expanded,
        },
        tree.actions,
    ))
}

fn is_pager(view: &View) -> bool {
    matches!(view.kind, ViewKind::Pager { .. })
}

// 只验证结构，不根据颜色、透明度或文案猜测作者意图。
fn content(view: &View) -> bool {
    match &view.kind {
        ViewKind::Spacer { .. } | ViewKind::PageIndicator { count: 1, .. } => false,
        ViewKind::HStack(s) | ViewKind::VStack(s) | ViewKind::ZStack(s) => {
            s.children.iter().any(content)
        }
        ViewKind::Button { child, .. } => content(child),
        ViewKind::Text(t) => !t.content.is_empty(),
        ViewKind::Canvas(c) => !c.ops.is_empty(),
        _ => true,
    }
}

// 用户可随时切换打扰等级；发布和预览都必须有对应内容，不能从另一种呈现拼凑。
pub(crate) fn validate_alert(views: &ActivityViews) -> Result<()> {
    let expanded = &views.expanded;
    if [
        &expanded.leading,
        &expanded.center,
        &expanded.trailing,
        &expanded.bottom,
    ]
    .into_iter()
    .flatten()
    .any(is_pager)
    {
        return Err(Error::runtime("pager requires an Activity"));
    }
    let compact = [&views.compact_leading, &views.compact_trailing]
        .into_iter()
        .flatten()
        .any(content);
    let top = [&expanded.leading, &expanded.center, &expanded.trailing]
        .into_iter()
        .flatten()
        .any(content);
    let bottom = expanded.size != ExpandedSize::S && expanded.bottom.as_ref().is_some_and(content);
    if !compact || !(top || bottom) {
        return Err(Error::runtime(
            "Alert requires both compact and expanded content",
        ));
    }
    Ok(())
}
