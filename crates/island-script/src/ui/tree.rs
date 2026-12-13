mod list;
mod stepper;
pub(super) use list::list;
pub(super) use stepper::stepper;

use super::options::{Finite, Options};
use island_core::{
    activity::{ActivityViews, ExpandedSize, ExpandedViews, Presentation},
    layout::{Identity, NodeId, Slot, ViewPath, segmented_cell},
    view::{
        Align, Color, Common, Key, MAX_PAGES, Rect, Ring, RingView, SegmentedOption, Size, Stack,
        View, ViewKind,
    },
};
use mlua::{AnyUserData, Error, FromLua, Function, Lua, Result, Table, Value};
use std::{collections::HashSet, sync::Arc};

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
    Ring(Ring),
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

pub(super) fn ring(lua: &Lua, (v, opts): (Finite, Options), gauge: bool) -> Result<AnyUserData> {
    let width = opts.number("width")?;
    if width.is_some_and(|n| n <= 0.) {
        return Err(Error::runtime("ring width must be positive"));
    }
    let clockwise = match opts.get::<String>("direction")?.as_deref() {
        None | Some("clockwise") => true,
        Some("counterclockwise") => false,
        _ => {
            return Err(Error::runtime(
                "direction must be clockwise or counterclockwise",
            ));
        }
    };
    // 用 Lua 原始精度校验整数段数、折回多圈角度，避免先转 f32 丢掉小数或起点。
    let number = |key, default| match opts.get(key)? {
        None => Ok(default),
        Some(Value::Integer(n)) => Ok(n as f64),
        Some(Value::Number(n)) if n.is_finite() => Ok(n),
        _ => Err(Error::runtime("expected a finite number")),
    };
    let segments = number("segments", 1.)?;
    if segments.fract() != 0. || !(1. ..=f64::from(Ring::MAX_SEGMENTS)).contains(&segments) {
        return Err(Error::runtime("segments must be an integer from 1 to 60"));
    }
    // 反向读数仍让仪表开口朝下；作者指定起点时则只反转扫过方向。
    let start = match (gauge, clockwise) {
        (false, _) => 0.,
        (true, true) => 225.,
        (true, false) => 135.,
    };
    let element = lua.create_any_userdata(Element {
        common: opts.common()?,
        placed: true,
        kind: Kind::Ring(Ring {
            value: v.0.clamp(0., 1.),
            color: opts.color("color")?,
            width,
            start_angle: number("start_angle", start)?.rem_euclid(360.) as f32,
            clockwise,
            segments: segments as u8,
            gauge,
        }),
    })?;
    if let Some(center) = opts.get("center")? {
        view_arg(&center)?;
        element.set_user_value(center)?;
    }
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

pub(super) fn segmented(
    lua: &Lua,
    (value, change, args): (Value, Function, Table),
    generation: u64,
) -> Result<AnyUserData> {
    // mlua 的 String 和 bool 会隐式转换数字；稳定身份与禁用标记必须按原类型核对。
    fn string(v: Value) -> Result<Arc<str>> {
        if let Value::String(s) = v {
            let text = s.to_str()?;
            if !text.trim().is_empty() {
                return Ok(text.as_ref().into());
            }
        }
        Err(Error::runtime(
            "segmented value, keys and labels must be non-empty strings",
        ))
    }
    let value = Key(string(value)?);
    let count = args.raw_len();
    let invalid = || Error::runtime("segmented requires 2 to 4 consecutive options");
    if !(2..=4).contains(&count) {
        return Err(invalid());
    }
    // Lua 的 # 对稀疏表不确定，尾部孤立的选项也不能静默丢掉。
    args.for_each(|key: Value, _: Value| match key {
        Value::String(_) => Ok(()),
        Value::Integer(i) if (1..=count as i64).contains(&i) => Ok(()),
        _ => Err(invalid()),
    })?;
    let mut options = Vec::<SegmentedOption>::with_capacity(count);
    for i in 1..=count {
        let item: Table = args.raw_get(i)?;
        let key = Key(string(item.raw_get("key")?)?);
        if options.iter().any(|o| o.key == key) {
            return Err(Error::runtime("duplicate segmented option key"));
        }
        options.push(SegmentedOption {
            key,
            label: string(item.raw_get("label")?)?,
            disabled: match item.raw_get("disabled")? {
                Value::Nil => false,
                Value::Boolean(disabled) => disabled,
                _ => return Err(Error::runtime("segmented disabled must be boolean")),
            },
        });
    }
    if !options.iter().any(|o| o.key == value) {
        return Err(Error::runtime("segmented value must match an option key"));
    }
    string(args.raw_get("key")?)?;
    let opts = Options(Some(args));
    let element = leaf(
        lua,
        &opts,
        ViewKind::Segmented {
            value,
            options: options.into(),
            color: opts.color("color")?,
            generation,
        },
    )?;
    element.set_nth_user_value(2, change)?;
    Ok(element)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Button,
    Choice,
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
        opts.get(field)?
            .map(|v| {
                self.node(
                    v,
                    slot,
                    None,
                    Size::new(f32::MAX, f32::MAX),
                    slot.presentation() == Presentation::Expanded,
                )
            })
            .transpose()
    }

    fn node(
        &mut self,
        value: AnyUserData,
        slot: Slot,
        parent: Option<(&Key, usize)>,
        available: Size,
        controls: bool,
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
        // 零面积子树仍须占据原 Key 和路径，但不能接收上一份快照的迟到动作。
        let available = if element.common.opacity > 0. {
            element.common.content_limit(available)
        } else {
            Size::default()
        };
        let visible = available.width > 0. && available.height > 0.;
        let room = (controls && visible).then_some(available);
        let path = |generation| ViewPath {
            slot,
            children: self.path.as_slice().into(),
            generation,
        };
        let action = match &element.kind {
            Kind::Button(_, generation) | Kind::Built(ViewKind::Button { generation, .. })
                if visible =>
            {
                Some((*generation, Action::Button))
            }
            Kind::Built(ViewKind::Slider { generation, .. }) if room.is_some() => {
                Some((*generation, Action::Slider))
            }
            Kind::Built(ViewKind::Toggle {
                value, generation, ..
            }) if room.is_some() => Some((*generation, Action::Toggle(!value))),
            // 外框可见不代表选项可见；按布局的同一内缩规则检查等宽选项。
            Kind::Built(ViewKind::Segmented {
                value: current,
                options,
                generation,
                ..
            }) if room.is_some_and(|s| {
                let rect = Rect::new(0., 0., s.width, s.height);
                let cell = segmented_cell(rect, options.len(), 0., 1.);
                cell.width > 0. && cell.height > 0.
            }) =>
            {
                let group =
                    key.ok_or_else(|| Error::runtime("segmented requires a unique group key"))?;
                let change: Function = value.nth_user_value(2)?;
                let path = path(*generation);
                // 只给可切换项登记动作。即使连续点击已排队，回传新值后旧点击也会失效。
                for option in options.iter().filter(|o| !o.disabled && o.key != *current) {
                    self.actions.callbacks.push(Callback {
                        identity: Some(Identity::Choice(group.clone(), option.key.clone())),
                        path: path.clone(),
                        action: Action::Choice,
                        function: change.clone(),
                    });
                }
                None
            }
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
        let mut children = |available| -> Result<Vec<View>> {
            let items: Table = value.user_value()?;
            let mut children = Vec::with_capacity(items.raw_len());
            for (i, child) in items.sequence_values().enumerate() {
                self.path.push(i);
                children.push(self.node(child?, slot, child_parent, available, controls)?);
                self.path.pop();
            }
            Ok(children)
        };
        let kind = match &element.kind {
            Kind::Built(kind) => {
                // 头像已在构造时解码，不经 Lua 子树；按布局的树序占用 Key，避免后续动作误接。
                if let ViewKind::AvatarGroup(avatars) = kind {
                    self.keys
                        .extend(avatars.iter().filter_map(|v| v.common.key.clone()));
                }
                kind.clone()
            }
            Kind::Pager(generation) => {
                let pages = children(available)?;
                if !pages.iter().all(content) {
                    return Err(Error::runtime("pager pages require content"));
                }
                ViewKind::Pager {
                    pages,
                    generation: *generation,
                }
            }
            Kind::List => View::vstack(10., children(available)?).kind,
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
                let available = Size::new(
                    available.width - reserved.width,
                    available.height - reserved.height,
                );
                stack.children = children(available)?;
                kind
            }
            Kind::Ring(ring) => {
                let center = value
                    .user_value::<Option<_>>()?
                    .map(|child| {
                        self.path.push(0);
                        let view = self.node(child, slot, child_parent, available, controls);
                        self.path.pop();
                        view.map(Box::new)
                    })
                    .transpose()?;
                ViewKind::Ring(RingView {
                    ring: *ring,
                    center,
                })
            }
            Kind::Button(accent, generation) => {
                self.path.push(0);
                let child = self.node(value.user_value()?, slot, child_parent, available, false)?;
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
        ViewKind::AvatarGroup(avatars) => !avatars.is_empty(),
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
