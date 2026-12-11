//! Immutable View trees declared by plugins. Coordinates and sizes are DIP.
//!
//! A View is produced off the UI thread (on a plugin thread) and travels inside an
//! [`ActivitySnapshot`](crate::activity::ActivitySnapshot) or
//! [`AlertSnapshot`](crate::activity::AlertSnapshot). Images arrive already decoded.

use std::sync::Arc;

/// Stable identity of a View node. Nodes with equal Keys in two consecutive trees—or across
/// Compact and Expanded within the same Activity—are the same thing and transition or migrate
/// instead of being duplicated.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(pub Arc<str>);

impl From<&str> for Key {
    fn from(key: &str) -> Self {
        Self(key.into())
    }
}

/// Width and height in DIP.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

impl Size {
    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }
}

/// Axis-aligned rectangle in DIP.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(self) -> f32 {
        self.x + self.width
    }

    pub const fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub const fn center(self) -> (f32, f32) {
        (self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }
}

/// sRGB color with straight (non-premultiplied) alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

/// Opaque Windows system colors used when High Contrast is active (§5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HighContrastPalette {
    pub window: Color,
    pub window_text: Color,
    pub gray_text: Color,
    /// Focus rings, accents and active control surfaces.
    pub highlight: Color,
    pub highlight_text: Color,
    pub button_text: Color,
}

impl Color {
    pub const ISLAND_BG: Self = Self::rgba(0x0000_00FF);
    pub const SURFACE_SUBTLE: Self = Self::rgba(0xFFFF_FF1A);
    pub const SURFACE_HOVER: Self = Self::rgba(0xFFFF_FF29);
    pub const SURFACE_PRESSED: Self = Self::rgba(0xFFFF_FF38);
    pub const DIVIDER: Self = Self::rgba(0xFFFF_FF1A);
    pub const TEXT_PRIMARY: Self = Self::rgba(0xFFFF_FFFF);
    pub const TEXT_SECONDARY: Self = Self::rgba(0xEBEB_F5B8);
    pub const TEXT_TERTIARY: Self = Self::rgba(0xEBEB_F58A);
    pub const TEXT_DISABLED: Self = Self::rgba(0xEBEB_F547);
    pub const ICON_DISABLED: Self = Self::rgba(0xFFFF_FF40);
    pub const ACCENT_DEFAULT: Self = Self::rgba(0x0A84_FFFF);
    pub const SEMANTIC_POSITIVE: Self = Self::rgba(0x30D1_58FF);
    pub const SEMANTIC_WARNING: Self = Self::rgba(0xFF9F_0AFF);
    pub const SEMANTIC_DESTRUCTIVE: Self = Self::rgba(0xFF45_3AFF);

    /// Parses `0xRRGGBBAA`.
    pub const fn rgba(value: u32) -> Self {
        let [r, g, b, a] = value.to_be_bytes();
        Self { r, g, b, a }
    }

    /// Parses `0xRRGGBB` as opaque.
    pub const fn rgb(value: u32) -> Self {
        Self::rgba((value << 8) | 0xFF)
    }

    pub fn with_alpha(self, alpha: f32) -> Self {
        let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self { a, ..self }
    }

    /// WCAG relative luminance contrast against `#000000FF` after sRGB-gamma premultiplication.
    pub fn contrast_on_black(self) -> f32 {
        let alpha = f32::from(self.a) / 255.0;
        let linear = |c: u8| -> f32 {
            let s = (f32::from(c) / 255.0) * alpha;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        let lum = 0.2126 * linear(self.r) + 0.7152 * linear(self.g) + 0.0722 * linear(self.b);
        (lum + 0.05) / 0.05
    }

    /// Enforces the visual spec §1.5 plugin accent guardrail: if contrast on `#000000FF` is below
    /// `4.5:1`, preserves HSL hue `H` and raises lightness `L` until contrast `>= 4.5:1` and
    /// `L >= 58%`.
    pub fn guarded_accent(self) -> Self {
        let opaque = Self { a: 0xFF, ..self };
        if opaque.contrast_on_black() >= 4.5 {
            return opaque;
        }
        let (h, s, l) = rgb_to_hsl(opaque.r, opaque.g, opaque.b);
        let mut lo = l.max(0.58);
        if hsl_to_color(h, s, lo).contrast_on_black() >= 4.5 {
            return hsl_to_color(h, s, lo);
        }
        let mut hi = 1.0_f32;
        for _ in 0..20 {
            let mid = (lo + hi) * 0.5;
            if hsl_to_color(h, s, mid).contrast_on_black() >= 4.5 {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        hsl_to_color(h, s, hi)
    }

    /// Subtle / hover / pressed background tints (`alpha = 0.20 / 0.28 / 0.36`) for an accent button.
    pub fn accent_button_tints(self) -> (Self, Self, Self) {
        let base = self.guarded_accent();
        (
            base.with_alpha(0.20),
            base.with_alpha(0.28),
            base.with_alpha(0.36),
        )
    }
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d <= 1e-6 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-6);
    let h = if max == rf {
        ((gf - bf) / d).rem_euclid(6.0) / 6.0
    } else if max == gf {
        ((bf - rf) / d + 2.0) / 6.0
    } else {
        ((rf - gf) / d + 4.0) / 6.0
    };
    (h, s.clamp(0.0, 1.0), l)
}

fn hsl_to_color(h: f32, s: f32, l: f32) -> Color {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = (h.rem_euclid(1.0)) * 6.0;
    let x = c * (1.0 - (hp.rem_euclid(2.0) - 1.0).abs());
    let (r1, g1, b1) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c * 0.5;
    let byte = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    Color {
        r: byte(r1),
        g: byte(g1),
        b: byte(b1),
        a: 0xFF,
    }
}

/// Insets in DIP.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Insets {
    pub const fn all(value: f32) -> Self {
        Self {
            left: value,
            top: value,
            right: value,
            bottom: value,
        }
    }

    pub const fn xy(x: f32, y: f32) -> Self {
        Self {
            left: x,
            top: y,
            right: x,
            bottom: y,
        }
    }
}

/// Fixed width and/or height in DIP. `None` keeps the measured size on that axis.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    pub width: Option<f32>,
    pub height: Option<f32>,
}

/// Options accepted by every View constructor.
#[derive(Clone, Debug, PartialEq)]
pub struct Common {
    pub key: Option<Key>,
    pub padding: Insets,
    pub frame: Frame,
    /// From 0 to 1.
    pub opacity: f32,
}

impl Default for Common {
    fn default() -> Self {
        Self {
            key: None,
            padding: Insets::default(),
            frame: Frame::default(),
            opacity: 1.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub common: Common,
    pub kind: ViewKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ViewKind {
    HStack(Stack),
    VStack(Stack),
    ZStack(Stack),
    /// Flexible space with a minimum length along the parent stack axis.
    Spacer {
        min: f32,
    },
    Text(Text),
    Image(Image),
    Symbol(Symbol),
    /// Linear progress, value in `[0, 1]`.
    Progress(Progress),
    /// Circular progress, value in `[0, 1]`.
    Ring(Progress),
    /// Immediate-mode vector commands recorded off the UI thread (`ui.canvas`).
    Canvas(Canvas),
    /// Clickable area. The host keeps only the newest callback for the node identity.
    Button {
        child: Box<View>,
        accent: Option<Color>,
    },
}

/// Cross-axis alignment of stack children.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    Start,
    #[default]
    Center,
    End,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stack {
    pub spacing: f32,
    pub align: Align,
    pub children: Vec<View>,
}

/// Content Transition kinds a plugin may choose. The host drives every frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContentTransition {
    Numeric,
    Blur,
    Fade,
}

/// Type ramp roles of `ui.text`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextStyle {
    #[default]
    Label,
    Metric,
    Title,
    Subtitle,
    Kpi,
    Caption,
}

/// Values of the visual specification type ramp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextMetrics {
    pub size: f32,
    pub optical_size: f32,
    pub weight: u16,
    pub line_height: f32,
    /// Letter spacing in em.
    pub tracking: f32,
    /// OpenType `tnum`.
    pub tabular: bool,
}

impl TextStyle {
    pub const fn metrics(self) -> TextMetrics {
        let (size, weight, line_height, tracking, tabular) = match self {
            Self::Label => (12.5, 550, 16.0, 0.01, false),
            Self::Metric => (13.0, 600, 16.0, 0.0, true),
            Self::Title => (15.0, 600, 20.0, -0.01, false),
            Self::Subtitle => (13.0, 400, 18.0, 0.0, false),
            Self::Kpi => (24.0, 600, 28.0, -0.02, true),
            Self::Caption => (11.0, 500, 14.0, 0.02, true),
        };
        TextMetrics {
            size,
            optical_size: size,
            weight,
            line_height,
            tracking,
            tabular,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub content: Arc<str>,
    pub style: TextStyle,
    pub color: Option<Color>,
    /// Maximum line count; Compact Slots always render a single line.
    pub lines: u8,
    /// `None` lets the host choose the default for the node kind.
    pub transition: Option<ContentTransition>,
}

/// Immutable premultiplied BGRA pixels decoded on a plugin thread via `ui.image`.
#[derive(Debug, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    /// Hash of the pre-scaled source data (file bytes, `bytes` or `HICON` raw pixels). Used for
    /// liquid migration identity across sizes (ADR-0008) and, paired with `(width, height)`, for
    /// GPU texture caching.
    pub source_hash: u64,
    pub bgra: Box<[u8]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub source: Arc<DecodedImage>,
    pub size: Option<Size>,
    /// None uses the host's corner for the current Presentation.
    pub corner: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Symbol {
    /// Built-in semantic name or a single UTF-8 code point of `Segoe Fluent Icons`.
    pub name: Arc<str>,
    pub size: Option<f32>,
    pub color: Option<Color>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub value: f32,
    pub color: Option<Color>,
}

/// Vector command recorded in [`Canvas`]. Coordinates are local DIP relative to the canvas top-left.
#[derive(Clone, Debug, PartialEq)]
pub enum CanvasOp {
    Line {
        from: (f32, f32),
        to: (f32, f32),
        width: f32,
        color: Color,
    },
    Rect {
        rect: Rect,
        corner: f32,
        color: Color,
    },
    Path {
        points: Arc<[(f32, f32)]>,
        width: f32,
        closed: bool,
        fill: bool,
        color: Color,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Canvas {
    pub width: f32,
    pub height: f32,
    pub ops: Arc<[CanvasOp]>,
}

/// Resolves a semantic symbol name (or single-codepoint string) to its `Segoe Fluent Icons` glyph.
pub fn symbol_glyph(name: &str) -> char {
    SymbolId::parse(name).map_or('\u{E946}', SymbolId::glyph)
}

/// A resolved Segoe Fluent Icons glyph, shared by Views and offline plugin identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SymbolId(char);

impl SymbolId {
    pub fn glyph(self) -> char {
        self.0
    }

    pub fn parse(name: &str) -> Option<Self> {
        let mut chars = name.chars();
        if let (Some(only), None) = (chars.next(), chars.next()) {
            return Some(Self(only));
        }
        Some(Self(match name {
            "Timer" => '\u{E916}',
            "Clock" => '\u{E823}',
            "Play" => '\u{E768}',
            "Pause" => '\u{E769}',
            "Stop" => '\u{E71A}',
            "Previous" => '\u{E892}',
            "Next" => '\u{E893}',
            "Music" => '\u{EC4F}',
            "Volume" => '\u{E767}',
            "Mute" => '\u{E74F}',
            "Battery" => '\u{E83F}',
            "BatteryCharging" | "Bolt" => '\u{E945}',
            "BatteryLow" => '\u{E851}',
            "Bluetooth" => '\u{E702}',
            "Headphones" => '\u{E7F6}',
            "Mic" => '\u{E720}',
            "Video" => '\u{E714}',
            "Download" => '\u{E896}',
            "Check" => '\u{E73E}',
            "Warning" => '\u{E7BA}',
            "Dismiss" => '\u{E711}',
            "Phone" => '\u{E717}',
            "PhoneHangUp" => '\u{E778}',
            "Calendar" => '\u{E787}',
            "Bell" => '\u{EA8F}',
            "Wifi" => '\u{E701}',
            "Refresh" => '\u{E72C}',
            "Info" => '\u{E946}',
            _ => return None,
        }))
    }
}

impl View {
    pub fn new(kind: ViewKind) -> Self {
        Self {
            common: Common::default(),
            kind,
        }
    }

    pub fn key(mut self, key: impl Into<Key>) -> Self {
        self.common.key = Some(key.into());
        self
    }

    pub fn padding(mut self, padding: Insets) -> Self {
        self.common.padding = padding;
        self
    }

    pub fn frame(mut self, width: Option<f32>, height: Option<f32>) -> Self {
        self.common.frame = Frame { width, height };
        self
    }

    pub fn opacity(mut self, opacity: f32) -> Self {
        self.common.opacity = opacity.clamp(0.0, 1.0);
        self
    }

    pub fn text(content: &str, style: TextStyle) -> Self {
        Self::new(ViewKind::Text(Text {
            content: content.into(),
            style,
            color: None,
            lines: 1,
            transition: None,
        }))
    }

    pub fn text_with(
        content: &str,
        style: TextStyle,
        color: Option<Color>,
        transition: Option<ContentTransition>,
    ) -> Self {
        Self::new(ViewKind::Text(Text {
            content: content.into(),
            style,
            color,
            lines: 1,
            transition,
        }))
    }

    pub fn symbol(name: &str) -> Self {
        Self::new(ViewKind::Symbol(Symbol {
            name: name.into(),
            size: None,
            color: None,
        }))
    }

    pub fn symbol_with(name: &str, size: Option<f32>, color: Option<Color>) -> Self {
        Self::new(ViewKind::Symbol(Symbol {
            name: name.into(),
            size,
            color,
        }))
    }

    pub fn image(source: Arc<DecodedImage>, size: Option<Size>, corner: Option<f32>) -> Self {
        Self::new(ViewKind::Image(Image {
            source,
            size,
            corner,
        }))
    }

    pub fn progress(value: f32, color: Option<Color>) -> Self {
        Self::new(ViewKind::Progress(Progress { value, color }))
    }

    pub fn ring(value: f32, color: Option<Color>) -> Self {
        Self::new(ViewKind::Ring(Progress { value, color }))
    }

    pub fn canvas(width: f32, height: f32, ops: impl Into<Arc<[CanvasOp]>>) -> Self {
        Self::new(ViewKind::Canvas(Canvas {
            width,
            height,
            ops: ops.into(),
        }))
    }

    pub fn button(child: View) -> Self {
        Self::new(ViewKind::Button {
            child: Box::new(child),
            accent: None,
        })
    }

    pub fn accent_button(child: View, accent: Color) -> Self {
        Self::new(ViewKind::Button {
            child: Box::new(child),
            accent: Some(accent),
        })
    }

    pub fn spacer(min: f32) -> Self {
        Self::new(ViewKind::Spacer { min })
    }

    pub fn hstack(spacing: f32, children: Vec<View>) -> Self {
        Self::new(ViewKind::HStack(Stack {
            spacing,
            align: Align::Center,
            children,
        }))
    }

    pub fn vstack(spacing: f32, children: Vec<View>) -> Self {
        Self::new(ViewKind::VStack(Stack {
            spacing,
            align: Align::Center,
            children,
        }))
    }

    pub fn zstack(align: Align, children: Vec<View>) -> Self {
        Self::new(ViewKind::ZStack(Stack {
            spacing: 0.0,
            align,
            children,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_parse_rrggbbaa_and_numeric_roles_use_tabular_figures() {
        assert_eq!(
            Color::TEXT_SECONDARY,
            Color {
                r: 0xEB,
                g: 0xEB,
                b: 0xF5,
                a: 0xB8
            }
        );
        let tabular: Vec<_> = [
            TextStyle::Label,
            TextStyle::Metric,
            TextStyle::Title,
            TextStyle::Subtitle,
            TextStyle::Kpi,
            TextStyle::Caption,
        ]
        .into_iter()
        .filter(|style| style.metrics().tabular)
        .collect();
        assert_eq!(
            tabular,
            [TextStyle::Metric, TextStyle::Kpi, TextStyle::Caption]
        );
        let kpi = TextStyle::Kpi.metrics();
        assert_eq!((kpi.size, kpi.weight, kpi.line_height), (24.0, 600, 28.0));
    }

    #[test]
    fn accent_guardrail_preserves_passing_colors_and_lifts_dark_colors_in_hsl() {
        assert_eq!(
            Color::ACCENT_DEFAULT.guarded_accent(),
            Color::ACCENT_DEFAULT
        );
        assert!(Color::ACCENT_DEFAULT.contrast_on_black() >= 5.5);

        let dark_blue = Color::rgb(0x102870);
        assert!(dark_blue.contrast_on_black() < 4.5);
        let lifted = dark_blue.guarded_accent();
        assert!(lifted.contrast_on_black() >= 4.5);
        let (h_before, _, _) = rgb_to_hsl(dark_blue.r, dark_blue.g, dark_blue.b);
        let (h_after, _, l_after) = rgb_to_hsl(lifted.r, lifted.g, lifted.b);
        assert!((h_before - h_after).abs() < 0.02);
        assert!(l_after >= 0.575);

        let (subtle, hover, pressed) = dark_blue.accent_button_tints();
        assert_eq!((subtle.a, hover.a, pressed.a), (51, 71, 92));
    }

    #[test]
    fn symbol_lookup_handles_semantic_names_and_direct_codepoints() {
        assert_eq!(symbol_glyph("Timer"), '\u{E916}');
        assert_eq!(symbol_glyph("\u{E768}"), '\u{E768}');
    }
}
