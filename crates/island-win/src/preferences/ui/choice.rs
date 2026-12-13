use super::*;
use gpui_base::{Radio, RadioGroup, Switch, SwitchThumb, SwitchTrack, spring};
use gpui_component::{
    ActiveTheme, IndexPath, ThemeStyled,
    select::{Select, SelectEvent, SelectItem, SelectState},
    tooltip::Tooltip,
};
use std::rc::Rc;

pub fn toggle(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    disabled: bool,
    change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> Div {
    let id = id.into();
    let switch = Switch::new(id.clone())
        .checked(checked)
        .disabled(disabled)
        .accessibility_label(label)
        .size_full()
        .rounded_full()
        .on_change(move |next, _, w, cx| {
            cx.stop_propagation();
            change(&next, w, cx);
        });

    let track_size = control::SWITCH;
    let frame = div().flex_none().w(track_size.width).h(track_size.height);
    frame.child(container_query(move |_, w, cx| {
        let focus = w.use_keyed_state(id.clone(), cx, |_, cx| cx.focus_handle());
        // 圆点和轨道使用相同的四边内缩，三个交互状态的行程都等于轨道宽高差。
        let travel = track_size.width - track_size.height;
        // 弹簧保留反向切换时的速度，减弱动态时直接落到端点。
        let x = spring(
            (id, "thumb"),
            if checked { travel } else { Pixels::ZERO },
            cx.theme().motion_tokens().spring_move,
            w,
            cx,
        );
        let t = cx.theme();
        let (hover, pressed) = if checked {
            (t.primary_hover, t.primary_active)
        } else {
            (t.list_hover, t.list_active)
        };
        let gray = if disabled {
            disabled_track(t)
        } else {
            t.muted_foreground
        };
        let track = SwitchTrack::new("track")
            .checked(checked)
            .disabled(disabled)
            .size_full()
            .flex()
            .rounded_full()
            .border(stroke::LINE)
            .border_color(if checked { t.transparent } else { gray })
            .when(checked, |el| el.bg(if disabled { gray } else { t.switch }))
            .p(control::THUMB_REST)
            .when(!disabled, |el| {
                el.hover(|s| s.p(control::THUMB_HOVER).bg(hover))
                    .active(|s| s.p(control::THUMB_PRESSED).bg(pressed))
            })
            .child(
                SwitchThumb::new(checked)
                    .disabled(disabled)
                    .flex_none()
                    .h_full()
                    .aspect_square()
                    .rounded_full()
                    .left(x)
                    .bg(if checked { t.switch_thumb } else { gray }),
            );
        let focus = focus.read(cx);
        let show_ring = !disabled && w.last_input_was_keyboard() && focus.is_focused(w);
        focus_target(switch)
            .track_focus(focus)
            .child(track)
            .when(show_ring, |el| el.focus_ring_style(w, cx))
    }))
}

// 显示名可能重复，勾选和回调都以当前列表的索引为准。
#[derive(Clone)]
struct OptionRow(usize, SharedString);

impl SelectItem for OptionRow {
    type Value = usize;

    fn value(&self) -> &usize {
        &self.0
    }

    fn title(&self) -> SharedString {
        self.1.clone()
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let text = self.title();
        div()
            .id(("option", self.0))
            .truncate()
            .child(text.clone())
            .tooltip(move |w, cx| Tooltip::new(text.clone()).build(w, cx))
    }
}

type Pick = Rc<dyn Fn(usize, &mut Window, &mut App)>;

struct Combo {
    select: Entity<SelectState<Vec<OptionRow>>>,
    items: Vec<SharedString>,
    change: Pick,
}

impl Combo {
    fn new(change: Pick, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let select = cx.new(|cx| SelectState::new(Vec::new(), None, w, cx));
        cx.subscribe_in(
            &select,
            w,
            |this, _, event: &SelectEvent<Vec<OptionRow>>, w, cx| {
                if let SelectEvent::Confirm(Some(index)) = event
                    && *index < this.items.len()
                {
                    (this.change)(*index, w, cx);
                }
            },
        )
        .detach();
        Self {
            select,
            items: Vec::new(),
            change,
        }
    }
}

pub fn combo(
    id: u64,
    label: impl Into<SharedString>,
    items: Vec<SharedString>,
    selected: usize,
    disabled: bool,
    change: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> Div {
    let label = label.into();
    let disabled = disabled || items.is_empty();
    let selected = (selected < items.len()).then_some(selected);
    let change: Pick = Rc::new(move |index, w, cx| {
        if !disabled && selected != Some(index) {
            change(index, w, cx);
        }
    });
    let trigger = div()
        .w(control::COMBO)
        .max_w_full()
        .min_w_0()
        .h(control::HEIGHT)
        .min_h(control::HEIGHT);
    focus_target(trigger).child(container_query(move |_, w, cx| {
        // 禁用时一并撤下已展开的菜单；正常刷新保留焦点，订阅只取最新回调。
        let state = w.use_keyed_state(("combo", key((id, disabled))), cx, |w, cx| {
            Combo::new(change.clone(), w, cx)
        });
        let select = state.update(cx, |this, cx| {
            this.change = change;
            this.select.update(cx, |list, cx| {
                if this.items != items {
                    let rows = items
                        .iter()
                        .cloned()
                        .enumerate()
                        .map(|(i, text)| OptionRow(i, text));
                    list.set_items(rows.collect(), w, cx);
                    this.items = items;
                }
                // selected_index 是键盘游标；比较已提交值才不会打断方向键导航。
                if list.selected_value().copied() != selected {
                    list.set_selected_index(selected.map(IndexPath::new), w, cx);
                }
                debug_assert_eq!(list.selected_value().copied(), selected);
            });
            this.select.clone()
        });
        Select::new(&select)
            .accessibility_label(label)
            .disabled(disabled)
            .placeholder("—")
            .w_full()
            .min_w_0()
            .h(control::HEIGHT)
            .px(control::COMBO_X)
            .py_0()
            .text_size(typography::BODY)
            .bg(cx.theme().button)
    }))
}

pub fn selector(
    id: u64,
    labels: Vec<SharedString>,
    selected: usize,
    change: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> Div {
    let count = labels.len();
    let change = Rc::new(change);
    let bar = div()
        .w_full()
        .min_w_0()
        .h(control::HEIGHT + control::TRACK_INSET * 2.)
        .flex_shrink_0();
    focus_target(bar).child(container_query(move |size, w, cx| {
        let scroll = w.use_keyed_state(("selector-scroll", id), cx, |_, _| {
            (ScrollHandle::new(), None)
        });
        let handle = scroll.update(cx, |(handle, previous), _| {
            // 仅在选项或可用宽度改变时跟随选中段，允许用户自行横向滚动。
            let layout = (selected, count, size.width);
            if previous.replace(layout) != Some(layout) && selected < count {
                handle.scroll_to_item(selected);
            }
            handle.clone()
        });
        let t = cx.theme();
        let segments = labels.into_iter().enumerate().map(|(i, label)| {
            let change = change.clone();
            let chosen = i == selected;
            let (hover, pressed) = if chosen {
                (t.button_hover, t.button_active)
            } else {
                (t.list_hover, t.list_active)
            };
            Radio::new(i)
                .checked(chosen)
                .set_position(i + 1, count)
                .accessibility_label(label.clone())
                .flex()
                .flex_1()
                .min_w(control::SEGMENT_MIN)
                .h_full()
                .items_center()
                .justify_center()
                .px(space::SM)
                .rounded(radius::ITEM)
                .border(stroke::LINE)
                .border_color(if chosen { t.border } else { t.transparent })
                .when(chosen, |el| {
                    el.bg(t.button).font_weight(typography::EMPHASIS)
                })
                .hover(|s| s.bg(hover))
                .active(|s| s.bg(pressed))
                .focus_visible(|s| s.border_color(t.ring))
                .child(div().min_w_0().truncate().child(label))
                .on_change(move |_, _, w, cx| change(i, w, cx))
        });
        // 单选组让方向键同步移动焦点和选择，整条分段控件只占一次 Tab。
        RadioGroup::new(("selector", id))
            .axis(Axis::Horizontal)
            .size_full()
            .flex()
            .p(control::TRACK_INSET)
            .gap(space::XXS)
            .rounded(radius::ITEM + control::TRACK_INSET)
            .bg(t.tab_bar_segmented)
            .overflow_x_scroll()
            .track_scroll(&handle)
            .children(segments)
    }))
}
