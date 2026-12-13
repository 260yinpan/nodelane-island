//! 偏好窗口的组件只接收显示值和事件，不读取插件、配置或桌面状态。
mod appearance;
mod choice;
mod feedback;
mod identity;
mod package;
mod shortcut;
mod viewport;

pub use appearance::*;
pub use choice::*;
pub use feedback::*;
pub use identity::*;
pub use package::*;
pub use shortcut::*;
pub use viewport::*;

use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputState},
};
use std::hash::{DefaultHasher, Hash, Hasher};

pub fn key(value: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

pub fn row() -> Div {
    div().flex().min_w_0().items_center().gap(px(8.))
}

pub fn column() -> Div {
    div().flex().flex_col().min_w_0().gap(px(8.))
}

pub fn title(label: impl Into<SharedString>) -> Div {
    heading(label).text_size(px(26.)).line_height(px(34.))
}

pub fn heading(label: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .font_family("Microsoft YaHei UI")
        .text_size(px(16.))
        .line_height(px(22.))
        .font_weight(FontWeight::BOLD)
        .child(label.into())
}

pub fn caption(c: Colors, text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .text_color(c.secondary)
        .text_size(px(12.))
        .line_height(px(18.))
        .child(text.into())
}

pub fn icon(glyph: impl Into<SharedString>) -> Div {
    div()
        .flex_shrink_0()
        .font_family("Segoe Fluent Icons")
        .font_weight(FontWeight::NORMAL)
        .text_size(px(16.))
        .line_height(px(20.))
        .child(glyph.into())
}

pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    focus_target(
        Button::new(id)
            .label(label)
            .with_size(px(32.))
            .px(px(14.))
            .h(px(32.)),
    )
}

pub fn icon_button(
    id: impl Into<ElementId>,
    glyph: &'static str,
    label: impl Into<SharedString>,
) -> Button {
    let label = label.into();
    focus_target(
        Button::new(id)
            .ghost()
            .size(px(32.))
            .p_0()
            .child(icon(glyph))
            .accessibility_label(label.clone())
            .tooltip(label),
    )
}

pub fn text_box(state: &Entity<InputState>, label: impl Into<SharedString>) -> Input {
    Input::new(state)
        .aria_label(label)
        // Input 的自定义 Size 设置的是字高；外框高度单独约束。
        .text_size(px(14.))
        .min_h(px(32.))
        .max_h(px(32.))
        .min_w_0()
}

pub fn search_box(state: &Entity<InputState>, label: &'static str) -> Div {
    focus_target(div()).w(px(220.)).max_w_full().child(
        text_box(state, label)
            .prefix(icon("\u{e721}").text_size(px(14.)))
            .cleanable(true),
    )
}

pub fn group(c: Colors) -> Div {
    column()
        .w_full()
        .flex_shrink_0()
        .gap_0()
        .rounded(px(8.))
        .bg(c.section)
        .border_1()
        .border_color(c.line)
}

pub fn card(c: Colors) -> Div {
    group(c).px(px(16.)).py(px(12.)).gap(px(10.))
}

pub fn divider(c: Colors) -> Div {
    div().w_full().flex_shrink_0().h(px(1.)).bg(c.line)
}

pub fn setting(
    c: Colors,
    label: impl Into<SharedString>,
    description: Option<&str>,
    control: impl IntoElement,
) -> Div {
    row()
        .w_full()
        .min_h(px(58.))
        .flex_wrap()
        .flex_shrink_0()
        .px(px(16.))
        .py(px(12.))
        .gap_x(px(20.))
        .child(
            column()
                .gap(px(2.))
                .flex_1()
                .min_w(px(148.))
                .child(label.into())
                .when_some(description.filter(|d| !d.is_empty()), |el, d| {
                    el.child(caption(c, d.to_owned()))
                }),
        )
        .child(control)
}

pub fn section(label: impl Into<SharedString>, content: impl IntoElement) -> Div {
    column()
        .flex_shrink_0()
        .child(heading(label))
        .child(content)
}

pub fn empty(c: Colors, glyph: &'static str, message: impl Into<SharedString>) -> Div {
    column()
        .w_full()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .py(px(44.))
        .text_color(c.secondary)
        .child(icon(glyph).text_size(px(30.)).line_height(px(40.)))
        .child(message.into())
}

pub fn grid(width: Pixels, minimum: f32) -> Div {
    let gap = px(16.);
    let count = ((width + gap) / (px(minimum) + gap)) as u16;
    div()
        .grid()
        .grid_cols(count.max(1))
        .w_full()
        .gap(gap)
        .flex_shrink_0()
}
