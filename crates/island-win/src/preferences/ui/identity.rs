use super::*;
use island_core::prefs::PluginIcon;
use std::sync::Arc;

pub fn tile_icon(
    c: Colors,
    id: &str,
    symbol: Option<&PluginIcon>,
    image: Option<&Arc<RenderImage>>,
    size: f32,
) -> Div {
    // 色相跟随稳定 ID，列表重排和进入详情时保持一致，和来源或信任状态无关。
    let hue = [211., 171., 269., 19., 334., 227., 151.][(key(id) % 7) as usize];
    let ink = hsla(hue / 360., 0.83, if c.dark { 0.73 } else { 0.42 }, 1.);
    let tile = row()
        .size(px(size))
        .justify_center()
        .rounded(px(size * 0.21))
        .flex_shrink_0()
        .overflow_hidden();
    if let Some(image) = image {
        return tile.child(
            img(image.clone())
                .size_full()
                .object_fit(ObjectFit::Contain),
        );
    }
    let glyph = match symbol {
        Some(PluginIcon::Symbol(s)) => s.glyph(),
        _ => '\u{eca5}',
    };
    tile.bg(ink.opacity(if c.dark { 0.17 } else { 0.10 }))
        .text_color(ink)
        .child(
            icon(glyph.to_string())
                .text_size(px(size * 0.56))
                .line_height(px(size * 0.69)),
        )
}

pub fn version(c: Colors, installed: Option<&str>, target: &str) -> Div {
    let from = installed.filter(|v| !v.is_empty() && *v != target);
    row()
        .gap(px(5.))
        .text_color(c.secondary)
        .when_some(from, |r, v| r.child(v.to_owned()).child("→"))
        .child(
            div()
                .when(from.is_some(), |d| {
                    d.text_color(c.accent).font_weight(FontWeight::SEMIBOLD)
                })
                .child(target.to_owned()),
        )
}

pub fn tile_link(
    c: Colors,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> gpui_base::Button {
    // 卡片的打开区域和尾部动作是同级焦点，开关、安装按钮不会同时打开详情。
    focus_target(gpui_base::Button::new(id))
        .accessibility_label(label)
        .w_full()
        .flex_col()
        .flex_grow(1.)
        .items_start()
        .justify_start()
        .rounded(px(7.))
        .border_2()
        .border_color(transparent_black())
        .hover(move |d| d.bg(c.hover))
        .active(move |d| d.bg(c.pressed))
        .focus_visible(move |d| d.border_color(c.accent))
        .p(px(14.))
        .gap(px(12.))
        .line_height(px(20.))
}
