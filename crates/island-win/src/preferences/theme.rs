use crate::native;
use gpui::{prelude::*, *};
use gpui_component::{Theme, ThemeMode, button::Button};
use island_core::{prefs::PrefsTone, view::Color};
use std::hash::{DefaultHasher, Hash, Hasher};
use windows::{
    Foundation::TypedEventHandler,
    UI::ViewManagement::{UIColorType, UISettings},
    Win32::System::WinRT::RoActivateInstance,
    core::{HSTRING, Interface, RuntimeName},
};

// WinRT 的工厂缓存不能跨偏好窗口的 STA 生命周期复用。
fn settings() -> windows::core::Result<UISettings> {
    // SAFETY: 激活系统运行时类，立即查询目标接口；对象随窗口订阅释放。
    unsafe { RoActivateInstance(&HSTRING::from(UISettings::NAME)) }?.cast()
}

pub(super) fn observe(window: &mut Window, cx: &mut Context<super::Panel>) {
    // GPUI 仅在深浅模式切换时通知；强调色和系统动画可在同一模式内变化。
    let (tx, rx) = async_channel::bounded(1);
    if let Ok(ui) = settings() {
        let colors = tx.clone();
        let a = ui.ColorValuesChanged(&TypedEventHandler::new(move |_, _| {
            let _ = colors.try_send(());
            Ok(())
        }));
        let b = ui.AnimationsEnabledChanged(&TypedEventHandler::new(move |_, _| {
            let _ = tx.try_send(());
            Ok(())
        }));
        cx.on_release(move |_, _| {
            if let Ok(id) = a {
                let _ = ui.RemoveColorValuesChanged(id);
            }
            if let Ok(id) = b {
                let _ = ui.RemoveAnimationsEnabledChanged(id);
            }
        })
        .detach();
    }
    let apply = |p: &mut super::Panel, w: &mut Window, cx: &mut Context<super::Panel>| {
        p.colors = Colors::system(w, cx);
        if let Ok(reduced) = native::reduced_motion() {
            p.system_reduced = reduced;
        }
        cx.notify();
    };
    cx.observe_window_appearance(window, apply).detach();
    cx.spawn_in(window, async move |this, cx| {
        while rx.recv().await.is_ok() {
            if this.update_in(cx, apply).is_err() {
                break;
            }
        }
    })
    .detach();
}

#[derive(Clone, Copy)]
pub(super) struct Colors {
    pub bg: Hsla,
    pub section: Hsla,
    pub elevated: Hsla,
    pub hover: Hsla,
    pub pressed: Hsla,
    pub line: Hsla,
    pub text: Hsla,
    pub secondary: Hsla,
    pub disabled: Hsla,
    pub positive: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
    pub stage: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
}

pub(super) fn color(c: Color) -> Hsla {
    rgba(u32::from_be_bytes([c.r, c.g, c.b, c.a])).into()
}

impl Colors {
    pub fn system(window: &Window, cx: &mut App) -> Self {
        let accent = settings()
            .ok()
            .and_then(|s| s.GetColorValue(UIColorType::Accent).ok())
            .map(|v| Color {
                r: v.R,
                g: v.G,
                b: v.B,
                a: 255,
            })
            .unwrap_or(Color::TEXT_PRIMARY);
        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let colors = Self::new(dark, accent);
        colors.apply(dark, cx);
        colors
    }

    pub fn new(dark: bool, accent: Color) -> Self {
        let pair = |d, l| rgba(if dark { d } else { l }).into();
        Self {
            bg: pair(0x202020ff, 0xf3f3f3ff),
            section: pair(0xffffff0d, 0xffffffb3),
            elevated: pair(0x2c2c2eff, 0xffffffff),
            hover: pair(0xffffff14, 0x0000000a),
            pressed: pair(0xffffff0a, 0x0000000f),
            line: pair(0xffffff14, 0x00000012),
            text: pair(0xffffffff, 0x000000e6),
            secondary: pair(0xffffffb8, 0x0000009e),
            disabled: pair(0xffffff5c, 0x0000005c),
            positive: pair(0x30d158ff, 0x15803dff),
            warning: pair(0xff9f0aff, 0xb45309ff),
            danger: pair(0xff453aff, 0xc81e1eff),
            stage: pair(0x121214ff, 0xe5e7ebff),
            accent: color(accent),
            // 比较系统强调色与黑白两端的对比度。
            on_accent: color(if accent.contrast_on_black().powi(2) >= 21. {
                Color::ISLAND_BG
            } else {
                Color::TEXT_PRIMARY
            }),
        }
    }

    pub fn apply(self, dark: bool, cx: &mut App) {
        Theme::change(
            if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            None,
            cx,
        );
        Theme::update(cx, |t| {
            t.font_family = "Segoe UI Variable".into();
            t.mono_font_family = "Cascadia Mono".into();
            t.font_size = px(13.5);
            t.radius = px(6.);
            t.radius_lg = px(8.);
            t.shadow = false;
            t.focus_ring = true;
            t.motion.duration_normal = std::time::Duration::from_millis(120);
            t.motion.spring_control = gpui_base::Spring::new(t.motion.duration_normal);
            t.motion.spring_move = t.motion.spring_control;
            t.background = self.bg;
            t.foreground = self.text;
            t.secondary_foreground = self.text;
            t.muted = self.section;
            t.muted_foreground = self.secondary;
            t.popover = self.elevated;
            t.popover_foreground = self.text;
            t.border = self.line;
            t.input = self.line;
            t.primary = self.accent;
            t.primary_foreground = self.on_accent;
            t.primary_hover = self.accent.blend(self.hover);
            t.primary_active = self.accent.blend(self.pressed);
            t.ring = self.accent;
            t.caret = self.text;
            t.accent = self.hover;
            t.accent_foreground = self.text;
            t.button = self.elevated;
            t.button_foreground = self.text;
            t.button_hover = self.hover;
            t.button_active = self.pressed;
            t.button_primary = self.accent;
            t.button_primary_foreground = self.on_accent;
            t.button_primary_hover = t.primary_hover;
            // 分段选中态也读取 button_primary_active，需与系统强调色一致。
            t.button_primary_active = self.accent;
            t.slider_bar = self.accent;
            t.slider_thumb = self.accent;
            t.switch = self.disabled;
            t.switch_thumb = self.on_accent;
            t.danger = self.danger;
            t.danger_hover = self.danger.blend(self.hover);
            t.danger_active = self.danger.blend(self.pressed);
            t.danger_foreground = if dark { black() } else { white() };
            t.button_danger = self.danger;
            t.button_danger_hover = t.danger_hover;
            t.button_danger_active = t.danger_active;
            t.button_danger_foreground = t.danger_foreground;
        });
    }

    pub fn tone(self, tone: PrefsTone) -> Hsla {
        match tone {
            PrefsTone::Accent => self.accent,
            PrefsTone::Positive => self.positive,
            PrefsTone::Warning => self.warning,
            PrefsTone::Destructive => self.danger,
            PrefsTone::Neutral => self.secondary,
        }
    }
}

pub(super) fn key(value: impl Hash) -> u64 {
    let mut hash = DefaultHasher::new();
    value.hash(&mut hash);
    hash.finish()
}

pub(super) fn row() -> Div {
    div().flex().items_center().gap(px(8.)).min_w_0()
}

pub(super) fn column() -> Div {
    div().flex().flex_col().gap(px(8.)).min_w_0()
}

// 滚动条浮在页边距上；按正文净宽计算完整列数，末排不足时仍和上排对齐。
fn columns(width: Pixels, min: f32) -> u16 {
    (((width + px(20.)) / px(min + 20.)) as u16).max(1)
}

pub(super) fn grid(width: Pixels, min: f32) -> Div {
    div()
        .grid()
        .grid_cols(columns(width, min))
        .w_full()
        .gap(px(20.))
        .flex_shrink_0()
}

pub(super) fn card(c: Colors) -> Div {
    column()
        .w_full()
        .flex_shrink_0()
        .px(px(16.))
        .py(px(12.))
        .rounded(px(8.))
        .bg(c.section)
        .border_1()
        .border_color(c.line)
}

pub(super) fn caption(c: Colors, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(c.secondary)
        .child(text.into())
}

pub(super) fn mono<T: Styled>(el: T) -> T {
    el.font_family("Cascadia Mono")
        .text_size(px(12.))
        .line_height(px(18.))
}

pub(super) fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(14.))
        .line_height(px(20.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

pub(super) fn title(text: impl Into<SharedString>) -> Div {
    heading(text).text_size(px(20.)).line_height(px(28.))
}

pub(super) fn button(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Button {
    super::shell::focus_target(Button::new(id).label(text).h(px(32.)))
}

#[cfg(test)]
mod tests {
    use super::{columns, px};

    #[test]
    fn grids_fit_whole_columns_at_each_breakpoint() {
        for (min, thresholds) in [(252., [524., 796., 1068.]), (280., [580., 880., 1180.])] {
            assert_eq!(columns(px(0.), min), 1);
            for (n, width) in (2..).zip(thresholds) {
                assert_eq!(columns(px(width - 0.5), min), n - 1);
                assert_eq!(columns(px(width), min), n);
            }
        }
    }
}
