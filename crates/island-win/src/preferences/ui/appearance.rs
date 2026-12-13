use super::*;
use crate::{native, preferences::Panel};
use gpui_component::{Theme, ThemeMode};
use island_core::{prefs::PrefsTone, view::Color};
use windows::{
    Foundation::TypedEventHandler,
    UI::ViewManagement::{UIColorType, UISettings},
    Win32::System::WinRT::RoActivateInstance,
    core::{HSTRING, Interface, RuntimeName},
};

#[derive(Clone, Copy)]
pub struct Colors {
    pub dark: bool,
    pub bg: Hsla,
    pub nav: Hsla,
    pub section: Hsla,
    pub elevated: Hsla,
    pub stage: Hsla,
    pub hover: Hsla,
    pub pressed: Hsla,
    pub line: Hsla,
    pub text: Hsla,
    pub secondary: Hsla,
    pub disabled: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    pub positive: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
}

pub fn color(value: Color) -> Hsla {
    rgba(u32::from_be_bytes([value.r, value.g, value.b, value.a])).into()
}

impl Colors {
    pub fn new(dark: bool, accent: Option<Color>) -> Self {
        let shade = |light, deep| rgba(if dark { deep } else { light }).into();
        let accent = accent.unwrap_or(Color::rgb(if dark { 0x60cdff } else { 0x0067c0 }));
        Self {
            dark,
            bg: shade(0xf6f7f9ff, 0x202124ff),
            nav: shade(0xeff1f5ff, 0x191b1eff),
            section: shade(0xffffffc7, 0xffffff0e),
            elevated: shade(0xffffffff, 0x2c2d31ff),
            stage: shade(0xe9edf3ff, 0x18191cff),
            hover: shade(0x10204a0b, 0xffffff11),
            pressed: shade(0x10204a13, 0xffffff1c),
            line: shade(0x1724391c, 0xffffff1b),
            text: shade(0x18191bff, 0xf6f6f6ff),
            secondary: shade(0x515762ff, 0xc1c5cdff),
            disabled: shade(0x191c2266, 0xffffff63),
            accent: color(accent),
            // 自定义强调色也要保证按钮上的文字有足够对比度。
            on_accent: if accent.contrast_on_black() >= 4.58 {
                black()
            } else {
                white()
            },
            positive: shade(0x0f7434ff, 0x6ccb5fff),
            warning: shade(0x985300ff, 0xffce69ff),
            danger: shade(0xbc1d2cff, 0xff999fff),
        }
    }

    pub fn tone(self, tone: PrefsTone) -> Hsla {
        match tone {
            PrefsTone::Neutral => self.secondary,
            PrefsTone::Accent => self.accent,
            PrefsTone::Positive => self.positive,
            PrefsTone::Warning => self.warning,
            PrefsTone::Destructive => self.danger,
        }
    }

    pub fn apply(self, cx: &mut App) {
        Theme::change(
            if self.dark {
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
            t.font_size = px(14.);
            t.radius = px(4.);
            t.radius_lg = px(8.);
            t.shadow = false;
            t.focus_ring = true;
            t.background = self.bg;
            t.foreground = self.text;
            t.muted = self.hover;
            t.muted_foreground = self.secondary;
            t.border = self.line;
            t.input = self.line;
            t.ring = self.accent;
            t.caret = self.text;
            t.selection = self.accent.opacity(0.28);
            t.popover = self.elevated;
            t.popover_foreground = self.text;
            t.list_hover = self.hover;
            t.list_active = self.pressed;
            t.accent = self.hover;
            t.accent_foreground = self.text;
            t.primary = self.accent;
            t.primary_foreground = self.on_accent;
            let shade = if self.on_accent == white() {
                black()
            } else {
                white()
            };
            t.primary_hover = self.accent.blend(shade.opacity(0.06));
            t.primary_active = self.accent.blend(shade.opacity(0.14));
            t.button = self.elevated;
            t.button_foreground = self.text;
            t.button_hover = self.elevated.blend(self.hover);
            t.button_active = self.elevated.blend(self.pressed);
            t.button_primary = self.accent;
            t.button_primary_foreground = self.on_accent;
            t.button_primary_hover = t.primary_hover;
            t.button_primary_active = t.primary_active;
            t.slider_bar = self.accent;
            t.slider_thumb = self.accent;
            t.danger = self.danger;
            t.button_danger = self.danger;
            t.button_danger_foreground = if self.dark { black() } else { white() };
            t.button_danger_hover = self.danger.opacity(0.9);
            t.button_danger_active = self.danger.opacity(0.8);
        });
    }
}

fn system(window: &Window, settings: Option<&UISettings>, cx: &mut App) -> Colors {
    let dark = matches!(
        window.appearance(),
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    );
    let kind = if dark {
        UIColorType::AccentLight2
    } else {
        UIColorType::AccentDark1
    };
    let accent = settings
        .and_then(|s| s.GetColorValue(kind).ok())
        .map(|v| Color {
            r: v.R,
            g: v.G,
            b: v.B,
            a: 255,
        });
    let colors = Colors::new(dark, accent);
    colors.apply(cx);
    colors
}

pub(in crate::preferences) fn observe_system(
    window: &mut Window,
    cx: &mut Context<Panel>,
) -> Colors {
    // SAFETY: 每个窗口在自己的 WinRT 单元内激活实例；关窗取消订阅，不跨单元缓存工厂。
    let settings = unsafe { RoActivateInstance(&HSTRING::from(UISettings::NAME)) }
        .and_then(|s| s.cast::<UISettings>())
        .ok();
    let colors = system(window, settings.as_ref(), cx);
    // 同一外观下改色或切换动画也会发系统事件，合并后再回 GPUI 线程读取。
    let (tx, rx) = async_channel::bounded(1);
    if let Some(ui) = settings.clone() {
        let palette = tx.clone();
        let a = ui.ColorValuesChanged(&TypedEventHandler::new(move |_, _| {
            let _ = palette.try_send(());
            Ok(())
        }));
        let b = ui.AnimationsEnabledChanged(&TypedEventHandler::new(move |_, _| {
            let _ = tx.try_send(());
            Ok(())
        }));
        cx.on_release(move |_, _| {
            if let Ok(token) = a {
                let _ = ui.RemoveColorValuesChanged(token);
            }
            if let Ok(token) = b {
                let _ = ui.RemoveAnimationsEnabledChanged(token);
            }
        })
        .detach();
    }
    let update = move |p: &mut Panel, w: &mut Window, cx: &mut Context<Panel>| {
        p.colors = system(w, settings.as_ref(), cx);
        p.system_reduced = native::reduced_motion().unwrap_or(p.system_reduced);
        cx.notify();
    };
    cx.observe_window_appearance(window, update.clone())
        .detach();
    cx.spawn_in(window, async move |weak, cx| {
        while rx.recv().await.is_ok() {
            if weak.update_in(cx, &update).is_err() {
                break;
            }
        }
    })
    .detach();
    colors
}
