mod list;
mod stepper;
pub(super) use list::list;
pub(super) use stepper::stepper;

use super::options::Options;
use island_core::{
    activity::{ActivityViews, ExpandedSize, ExpandedViews, Presentation},
    layout::{Identity, NodeId, Slot, ViewPath},
    view::{Align, Color, Common, Key, MAX_PAGES, Size, Stack, View, ViewKind, Width},
};
use mlua::{AnyUserData, Error, FromLua, Function, Lua, Result, Table, Value};
use std::collections::HashSet;

// Children and callbacks live in Lua user values so that the VM can collect cycles,
// e.g. a Button whose on_click closure captures its own View.
struct Element {
    common: Common,
    kind: Kind,
    placed: bool,
}

enum Kind {
    // 已构建的子树，只有根节点可带 Lua 回调。
    Built(ViewKind),
    List,
    Stepper(stepper::Stepper),
    Stack {
        build: fn(Stack) -> ViewKind,
        spacing: f32,
        gaps: f32,
        align: Align,
    },
    Pager(u64),
    Button(Option<Color>, u64),
}

pub(super) fn leaf(lua: &Lua, opts: &Options, kind: ViewKind) -> Result<AnyUserData> {
    lua.create_any_userdata(Element {
        common: opts.common()?,
        placed: !matches!(kind, ViewKind::PageIndicator { count: 1, .. }),
        kind: Kind::Built(kind),
    })
}

fn view_arg(value: &AnyUserData) -> Result<mlua::UserDataRef<Element>> {
    if value.is::<Element>() {
        value.borrow()
    } else {
        Err(Error::runtime("expected an island.ui View"))
    }
}

fn children(lua: &Lua, args: &Table) -> Result<(Table, usize, bool)> {
    let mut items = Vec::with_capacity(args.raw_len());
    let mut count = 0usize;
    let mut placed = false;
    args.for_each(|key: Value, value: Value| {
        if let Value::Integer(index) = key {
            let child = AnyUserData::from_lua(value, lua)?;
            let element = view_arg(&child)?;
            if element.placed {
                count += 1;
                placed |= !matches!(element.kind, Kind::Built(ViewKind::Spacer { .. }));
            }
            items.push((index, child));
        }
        Ok(())
    })?;
    items.sort_unstable_by_key(|(index, _)| *index);
    let children = lua.create_table_with_capacity(items.len(), 0)?;
    for (index, (_, child)) in items.into_iter().enumerate() {
        children.raw_set(index + 1, child)?;
    }
    Ok((children, count, placed))
}

pub(super) fn pager(lua: &Lua, args: Table, generation: u64) -> Result<AnyUserData> {
    let (pages, _, placed) = children(lua, &args)?;
    if !(1..=usize::from(MAX_PAGES)).contains(&pages.raw_len()) {
        return Err(Error::runtime("pager requires 1–8 pages"));
    }
    let element = lua.create_any_userdata(Element {
        common: Options(Some(args)).common()?,
        kind: Kind::Pager(generation),
        placed,
    })?;
    element.set_user_value(pages)?;
    Ok(element)
}

pub(super) fn stack(lua: &Lua, args: Table, build: fn(Stack) -> ViewKind) -> Result<AnyUserData> {
    let (children, count, placed) = children(lua, &args)?;
    let opts = Options(Some(args));
    let common = opts.common()?;
    let spacing = opts.number("spacing")?.unwrap_or_default();
    let element = lua.create_any_userdata(Element {
        common,
        placed,
        kind: Kind::Stack {
            build,
            spacing,
            gaps: spacing.max(0.) * count.saturating_sub(1) as f32,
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
        placed: view_arg(&child)?.placed,
    })?;
    element.set_user_value(child)?;
    element.set_nth_user_value(2, click)?;
    Ok(element)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Button,
    /// 当前快照允许请求的目标值。
    Toggle(bool),
    Slider,
}

struct Callback {
    identity: Option<Identity>,
    path: ViewPath,
    action: Action,
    function: Function,
}

#[derive(Default)]
pub(crate) struct Actions {
    callbacks: Vec<Callback>,
    expanded_size: ExpandedSize,
}

impl Actions {
    pub(crate) fn get(
        &self,
        node: &NodeId,
        path: &ViewPath,
        action: Action,
        prominent: bool,
    ) -> Option<Function> {
        let callback = match node {
            NodeId::Path(_) => self
                .callbacks
                .iter()
                .find(|c| c.identity.is_none() && &c.path == path),
            NodeId::Stable(id) => self
                .callbacks
                .iter()
                .find(|c| c.identity.as_ref() == Some(id) && c.path.same_scope(path)),
        }?;
        // 同 Key 可换 Slot，以新快照为准。强提醒实际按 XL 排版，即使声明 S 也有 bottom。
        if action != Action::Button
            && callback.path.slot == Slot::Bottom
            && self.expanded_size == ExpandedSize::S
            && !prominent
        {
            return None;
        }
        // 同一个 Key 换成另一种动作时，迟到的点击或提交一律丢弃。
        (callback.action == action).then(|| callback.function.clone())
    }
}

#[derive(Default)]
struct Snapshot {
    actions: Actions,
    path: Vec<usize>,
    keys: HashSet<Key>,
    pager: Option<Slot>,
}

impl Snapshot {
    fn slot(&mut self, opts: &Options, field: &str, slot: Slot) -> Result<Option<View>> {
        let room = (slot.presentation() == Presentation::Expanded)
            .then_some(Size::new(f32::MAX, f32::MAX));
        opts.get(field)?
            .map(|v| self.node(v, slot, None, room))
            .transpose()
    }

    fn node(
        &mut self,
        value: AnyUserData,
        slot: Slot,
        parent: Option<(&Key, usize)>,
        room: Option<Size>,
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
        // 插件线程只沿父链收紧显式尺寸上限，不猜测宿主的文字度量和弹性分配。
        let room = room.and_then(|mut size| {
            let c = &element.common;
            if let Width::Fixed(w) = c.frame.width {
                size.width = size.width.min(w);
            }
            if let Some(h) = c.frame.height {
                size.height = size.height.min(h);
            }
            size.width -= c.padding.left.max(0.) + c.padding.right.max(0.);
            size.height -= c.padding.top.max(0.) + c.padding.bottom.max(0.);
            (c.opacity > 0. && size.width > 0. && size.height > 0.).then_some(size)
        });
        let path = |generation| ViewPath {
            slot,
            children: self.path.as_slice().into(),
            generation,
        };
        let action = match &element.kind {
            Kind::Button(_, generation) | Kind::Built(ViewKind::Button { generation, .. }) => {
                Some((*generation, Action::Button))
            }
            Kind::Built(ViewKind::Slider { generation, .. }) if room.is_some() => {
                Some((*generation, Action::Slider))
            }
            Kind::Built(ViewKind::Toggle {
                value, generation, ..
            }) if room.is_some() => Some((*generation, Action::Toggle(!value))),
            _ => None,
        };
        if let Some((generation, action)) = action {
            self.actions.callbacks.push(Callback {
                identity: match &element.common.key {
                    Some(_) => key.cloned().map(Identity::Key),
                    None => parent
                        .map(|(k, depth)| Identity::Child(k.clone(), self.path[depth..].into())),
                },
                path: path(generation),
                action,
                function: value.nth_user_value(2)?,
            });
        }
        if matches!(element.kind, Kind::Pager(_)) {
            if self.pager.is_some()
                || !self.path.is_empty()
                || slot.presentation() != Presentation::Expanded
            {
                return Err(Error::runtime(
                    "pager must be the root of one Expanded Slot",
                ));
            }
            self.pager = Some(slot);
        }
        if matches!(element.kind, Kind::List) {
            // 列表必须占满 bottom 或其中一整页；嵌套到栈内会压扁行高和命中区。
            let page = self.pager == Some(slot) && self.path.len() == 1;
            if slot != Slot::Bottom
                || !(self.path.is_empty() || page)
                || self.actions.expanded_size == ExpandedSize::S
            {
                return Err(Error::runtime("ui.list requires expanded.bottom in M or L"));
            }
            if self.actions.expanded_size == ExpandedSize::M
                && value.user_value::<Table>()?.raw_len() > 1
            {
                return Err(Error::runtime(
                    "two ui.list rows require expanded.size = 'l'",
                ));
            }
        }
        let mut children = |room| -> Result<Vec<View>> {
            let items: Table = value.user_value()?;
            let mut children = Vec::with_capacity(items.raw_len());
            for (i, child) in items.sequence_values().enumerate() {
                self.path.push(i);
                children.push(self.node(child?, slot, child_parent, room)?);
                self.path.pop();
            }
            Ok(children)
        };
        let kind = match &element.kind {
            Kind::Built(kind) => kind.clone(),
            Kind::Pager(generation) => {
                let pages = children(room)?;
                if !pages.iter().all(content) {
                    return Err(Error::runtime("pager pages require content"));
                }
                ViewKind::Pager {
                    pages,
                    generation: *generation,
                }
            }
            Kind::List => View::vstack(10., children(room)?).kind,
            Kind::Stack {
                build,
                spacing,
                gaps,
                align,
            } => {
                let mut kind = build(Stack {
                    children: Vec::new(),
                    spacing: *spacing,
                    align: *align,
                });
                // 先扣主轴实际间距；层叠不留间距。即使空间耗尽也须保留子树校验和 Key 顺序。
                let (stack, reserved) = match &mut kind {
                    ViewKind::HStack(s) => (s, Size::new(*gaps, 0.)),
                    ViewKind::VStack(s) => (s, Size::new(0., *gaps)),
                    ViewKind::ZStack(s) => (s, Size::default()),
                    _ => unreachable!(),
                };
                let room =
                    room.map(|s| Size::new(s.width - reserved.width, s.height - reserved.height));
                stack.children = children(room)?;
                kind
            }
            Kind::Button(accent, generation) => {
                self.path.push(0);
                let child = self.node(value.user_value()?, slot, child_parent, None)?;
                self.path.pop();
                ViewKind::Button {
                    child: Box::new(child),
                    accent: *accent,
                    generation: *generation,
                }
            }
            Kind::Stepper(s) => {
                let visible = slot != Slot::Bottom || self.actions.expanded_size != ExpandedSize::S;
                // 三列还要扣掉自身两处共 20 DIP 间距；无余量时只排读数，不绑定左右按钮。
                let key =
                    key.filter(|_| visible && room.is_some_and(|r| r.width > 2. * stepper::GAP));
                self.stepper(s, key, slot, &value)?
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
    tree.actions.expanded_size = match expanded.get::<String>("size")?.as_deref() {
        None | Some("m") => ExpandedSize::M,
        Some("s") => ExpandedSize::S,
        Some("l") => ExpandedSize::L,
        _ => return Err(Error::runtime("expanded.size must be s, m or l")),
    };
    let expanded = ExpandedViews {
        size: tree.actions.expanded_size,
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
