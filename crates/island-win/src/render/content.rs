use super::{
    Stats, created,
    text::{Face, TextLayouts},
};
use island_core::{
    DrawCommand,
    arbiter::Owner,
    geometry::Point,
    layout::{Paint, Slot},
    prefs::window::ui::{Draw, Font},
    scene::MenuSnapshot,
    view::{
        CanvasOp, Color, DecodedImage, HighContrastPalette, Rect, Size, TextStyle, symbol_glyph,
    },
};
use std::{
    collections::HashMap,
    io::{Cursor, Write},
    mem::ManuallyDrop,
    sync::{Arc, Weak},
};
use windows::{
    Win32::{
        Foundation::E_INVALIDARG,
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D11::*,
            Dxgi::{Common::*, IDXGIDevice, IDXGIResource1},
        },
    },
    core::{Interface, Result},
};
use windows_numerics::{Matrix3x2, Vector2};

fn color(c: Color, opacity: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(c.r) / 255.,
        g: f32::from(c.g) / 255.,
        b: f32::from(c.b) / 255.,
        a: f32::from(c.a) / 255. * opacity,
    }
}

#[derive(Clone, Copy)]
enum Ink {
    Text,
    Symbol,
    Progress,
    Canvas,
}

impl Ink {
    fn color(
        self,
        source: Color,
        palette: Option<HighContrastPalette>,
        highlighted: bool,
    ) -> Color {
        let Some(p) = palette else { return source };
        let accent = if highlighted {
            p.highlight_text
        } else {
            p.highlight
        };
        match (self, source) {
            (_, Color { a: 0, .. }) => source,
            (_, Color::TEXT_DISABLED | Color::ICON_DISABLED) => p.gray_text,
            (Self::Text, _)
            | (
                Self::Symbol | Self::Canvas,
                Color::TEXT_PRIMARY | Color::TEXT_SECONDARY | Color::TEXT_TERTIARY,
            ) => {
                if highlighted {
                    p.highlight_text
                } else {
                    p.window_text
                }
            }
            (Self::Canvas, Color::ISLAND_BG | Color::SURFACE_SUBTLE) => {
                if highlighted {
                    p.highlight
                } else {
                    p.window
                }
            }
            (Self::Canvas, Color::SURFACE_HOVER | Color::SURFACE_PRESSED) => p.highlight,
            // Recorded translucent vector fills (for instance a badge behind a Symbol)
            // retain their coverage. Colors with a host semantic role above use solid ink.
            (Self::Canvas, _) => Color {
                a: source.a,
                ..accent
            },
            _ => accent,
        }
    }
}

pub(super) fn rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x,
        top: r.y,
        right: r.right(),
        bottom: r.bottom(),
    }
}
fn rounded(r: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: rect(r),
        radiusX: radius,
        radiusY: radius,
    }
}

/// Final panel in menu-local DIP. Match the native region's horizontal runs
/// and its first/last included scanline, including centers exactly on the rim.
fn snapped_menu_panel(menu: &MenuSnapshot<'_>, dpi: f32) -> Rect {
    let c = MenuSnapshot { scale: 1., ..*menu }.hit_contour();
    let half = c.blob.width * 0.5;
    let left = ((c.center.x - half) * dpi - 0.5).ceil();
    let right = ((c.center.x + half) * dpi - 0.5).floor() + 1.;
    let bounds = c.rect();
    let mut top = (bounds.y * dpi).floor();
    let mut bottom = (bounds.bottom() * dpi).ceil();
    // Test in DIP, as the input region does. Rounding an endpoint back to
    // pixels can otherwise put a half-pixel tie on the other side at 144 DPI.
    let outside = |row: f32| c.sdf(Point::new(c.center.x, (row + 0.5) / dpi)) > 0.;
    if outside(top) {
        top += 1.;
    }
    if outside(bottom - 1.) {
        bottom -= 1.;
    }
    Rect::new(
        (left - menu.bounds.x * dpi) / dpi,
        (top - menu.bounds.y * dpi) / dpi,
        (right - left) / dpi,
        (bottom - top).max(0.) / dpi,
    )
}
pub(super) fn props(scale: f32, options: D2D1_BITMAP_OPTIONS) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: scale * 96.,
        dpiY: scale * 96.,
        bitmapOptions: options,
        ..Default::default()
    }
}

pub(super) struct Layers {
    pub view: ID3D11ShaderResourceView,
    pub targets: Vec<ID2D1Bitmap1>,
    scratch: ID2D1Bitmap1,
}

impl Layers {
    pub fn new(
        device: &ID3D11Device,
        dc: &ID2D1DeviceContext,
        (width, height): (u32, u32),
        count: u32,
        scale: f32,
    ) -> Result<Self> {
        // SAFETY: Each array slice is a distinct target of the same DXGI device.
        // The D3D view is unbound while D2D writes, including when a pooled chain resizes.
        unsafe {
            let texture = created(|out| {
                device.CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        Width: width,
                        Height: height,
                        MipLevels: 1,
                        ArraySize: count,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                        ..Default::default()
                    },
                    None,
                    Some(out),
                )
            })?;
            let view = created(|out| {
                device.CreateShaderResourceView(
                    &texture,
                    Some(&D3D11_SHADER_RESOURCE_VIEW_DESC {
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        ViewDimension:
                            windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2DARRAY,
                        Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                            Texture2DArray: D3D11_TEX2D_ARRAY_SRV {
                                MipLevels: 1,
                                ArraySize: count,
                                ..Default::default()
                            },
                        },
                    }),
                    Some(out),
                )
            })?;
            let resource: IDXGIResource1 = texture.cast()?;
            let targets = (0..count)
                .map(|i| {
                    dc.CreateBitmapFromDxgiSurface(
                        &resource.CreateSubresourceSurface(i)?,
                        Some(&props(
                            scale,
                            D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                        )),
                    )
                })
                .collect::<Result<_>>()?;
            let scratch = dc.CreateBitmap(
                D2D_SIZE_U { width, height },
                None,
                0,
                &props(scale, D2D1_BITMAP_OPTIONS_TARGET),
            )?;
            Ok(Self {
                view,
                targets,
                scratch,
            })
        }
    }
}

struct CachedPath {
    points: Weak<[(f32, f32)]>,
    geometry: ID2D1PathGeometry,
}

struct CachedImage {
    source: Weak<DecodedImage>,
    bitmap: ID2D1Bitmap1,
}

pub(crate) struct Painter {
    pub dc: ID2D1DeviceContext,
    pub high_contrast: Option<HighContrastPalette>,
    solid: ID2D1SolidColorBrush,
    image: ID2D1BitmapBrush1,
    images: HashMap<(u64, u32, u32), CachedImage>,
    paths: HashMap<(usize, bool, bool), CachedPath>,
    semicircle: ID2D1Geometry,
    ring_layer: ID2D1Layer,
    blur: ID2D1Effect,
    fade: [ID2D1LinearGradientBrush; 2],
    layouts: TextLayouts,
}

impl Painter {
    pub fn new(dxgi: &IDXGIDevice, layouts: TextLayouts, scale: f32) -> Result<Self> {
        // SAFETY: Resources share the UI thread's D2D device context.
        unsafe {
            let dc = D2D1CreateDevice(dxgi, None)?
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            dc.SetDpi(96. * scale, 96. * scale);
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let solid = dc.CreateSolidColorBrush(&color(Color::TEXT_PRIMARY, 1.), None)?;
            let image = dc.CreateBitmapBrush(
                None,
                Some(&D2D1_BITMAP_BRUSH_PROPERTIES1 {
                    interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                    ..Default::default()
                }),
                None,
            )?;
            let semicircle = dc
                .GetFactory()?
                .CreateRectangleGeometry(&D2D_RECT_F {
                    left: -1.,
                    top: -1.,
                    right: 1.,
                    bottom: 0.,
                })?
                .cast()?;
            let ring_layer = dc.CreateLayer(None)?;
            let blur = dc.CreateEffect(&CLSID_D2D1GaussianBlur)?;
            let stops = dc.CreateGradientStopCollection(
                &[0., 1.].map(|t| D2D1_GRADIENT_STOP {
                    position: t,
                    color: color(Color::TEXT_PRIMARY, t),
                }),
                D2D1_COLOR_SPACE_SRGB,
                D2D1_COLOR_SPACE_SRGB,
                D2D1_BUFFER_PRECISION_8BPC_UNORM,
                D2D1_EXTEND_MODE_CLAMP,
                D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
            )?;
            let brush = || {
                dc.CreateLinearGradientBrush(
                    &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                        startPoint: Vector2::zero(),
                        endPoint: Vector2::new(0., 4.),
                    },
                    None,
                    &stops,
                )
            };
            Ok(Self {
                high_contrast: None,
                solid,
                image,
                images: HashMap::new(),
                paths: HashMap::new(),
                semicircle,
                ring_layer,
                blur,
                fade: [brush()?, brush()?],
                dc,
                layouts,
            })
        }
    }

    fn ink(&self, c: Color, alpha: f32) -> &ID2D1SolidColorBrush {
        // SAFETY: Draw calls snapshot the brush properties on this context.
        unsafe { self.solid.SetColor(&color(c, alpha)) }
        &self.solid
    }

    fn prepare_image(&mut self, src: &Arc<DecodedImage>) -> Result<()> {
        let key = (src.source_hash, src.width, src.height);
        if let Some(hit) = self.images.get_mut(&key) {
            if hit.source.strong_count() == 0 {
                hit.source = Arc::downgrade(src);
            }
        } else {
            let pitch = src.width.checked_mul(4).ok_or(E_INVALIDARG)?;
            if pitch == 0
                || src.height == 0
                || (pitch as usize).checked_mul(src.height as usize) != Some(src.bgra.len())
            {
                return Err(E_INVALIDARG.into());
            }
            // SAFETY: The validated premultiplied BGRA slice spans pitch × height bytes.
            let bitmap = unsafe {
                self.dc.CreateBitmap(
                    D2D_SIZE_U {
                        width: src.width,
                        height: src.height,
                    },
                    Some(src.bgra.as_ptr().cast()),
                    pitch,
                    &props(1., D2D1_BITMAP_OPTIONS_NONE),
                )?
            };
            self.images.insert(
                key,
                CachedImage {
                    source: Arc::downgrade(src),
                    bitmap,
                },
            );
        }
        // SAFETY: The bitmap brush retains the cached bitmap for this draw.
        unsafe {
            self.image.SetBitmap(&self.images[&key].bitmap);
        }
        Ok(())
    }

    pub fn prune_caches(&mut self) {
        self.images.retain(|_, i| i.source.strong_count() > 0);
        self.paths.retain(|_, p| p.points.strong_count() > 0);
    }

    pub(crate) fn preferences(
        &mut self,
        draws: &[Draw],
        previews: &mut super::Previews<'_>,
        scale: f32,
        base: Color,
        reduced: bool,
        contrast: Option<HighContrastPalette>,
    ) -> Result<bool> {
        let mut moving = false;
        let mut clips = 0;
        // SAFETY: 页面回调位于同一 D2D 上下文的 BeginDraw / EndDraw 之间。
        unsafe { self.dc.Clear(Some(&color(base, 1.))) };
        let result = draws.iter().try_for_each(|draw| -> Result<()> {
            // SAFETY: 文本、图像和画刷属于当前设备；各预览使用独立离屏上下文。
            unsafe {
                match draw {
                    Draw::Rect {
                        rect: r,
                        radius,
                        fill,
                        stroke,
                    } => {
                        let border = stroke
                            .map(|(c, width)| (c, if width == 0. { scale.recip() } else { width }));
                        self.surface(*r, *radius, *fill, border, 1.);
                    }
                    Draw::Text {
                        rect: r,
                        text,
                        font,
                        color,
                        center,
                    } => {
                        let face = if *font == Font::Icon {
                            Face::Icon(font.size())
                        } else {
                            Face::Preference(*font)
                        };
                        let (layout, size) = self.layouts.layout(text, face, r.width, 1)?;
                        let x = if *center {
                            r.center().0 - size.width * 0.5
                        } else {
                            r.x
                        };
                        self.dc.DrawTextLayout(
                            Vector2::new(x, r.center().1 - size.height * 0.5),
                            &layout,
                            self.ink(*color, 1.),
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        );
                    }
                    Draw::Image { rect: r, image } => {
                        self.prepare_image(image)?;
                        self.dc.DrawBitmap(
                            &self.image.GetBitmap()?,
                            Some(&rect(*r)),
                            1.,
                            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                            None,
                            None,
                        );
                        self.image.SetBitmap(None);
                    }
                    Draw::Preview { rect, kind } => {
                        moving |= previews.draw(&self.dc, *rect, kind, reduced, contrast)?;
                    }
                    Draw::Edit(_) => {}
                    Draw::PushClip(r) => {
                        self.dc
                            .PushAxisAlignedClip(&rect(*r), D2D1_ANTIALIAS_MODE_ALIASED);
                        clips += 1;
                    }
                    Draw::PopClip => {
                        self.dc.PopAxisAlignedClip();
                        clips -= 1;
                    }
                }
            }
            Ok(())
        });
        // 预览或资源上传失败也须还原裁剪栈，避免后续 EndDraw 覆盖原始错误。
        for _ in 0..clips {
            // SAFETY: 对应上面尚未配对的 PushAxisAlignedClip。
            unsafe { self.dc.PopAxisAlignedClip() };
        }
        result.map(|()| moving)
    }

    fn surface(&self, r: Rect, radius: f32, fill: Color, border: Option<(Color, f32)>, alpha: f32) {
        // SAFETY: Both rounded rectangles use the current DIP transform and live cluster target.
        unsafe {
            self.dc
                .FillRoundedRectangle(&rounded(r, radius), self.ink(fill, alpha));
            if let Some((border, width)) = border
                && r.width > 0.
                && r.height > 0.
            {
                // D2D centers its stroke on the geometry. Inset it by half the width.
                let width = width.min(r.width).min(r.height);
                let inset = width * 0.5;
                self.dc.DrawRoundedRectangle(
                    &rounded(r.outset(-inset), (radius - inset).max(0.)),
                    self.ink(border, alpha),
                    width,
                    None,
                );
            }
        }
    }

    pub fn segment(&self, mut r: Rect, alpha: f32, origin: (f32, f32), border: Option<Color>) {
        r.x -= origin.0;
        r.y -= origin.1;
        // SAFETY: The cluster layer is bound between BeginDraw and EndDraw.
        unsafe { self.dc.SetTransform(&Matrix3x2::identity()) };
        let fill = self
            .high_contrast
            .map_or(Color::TEXT_PRIMARY, |p| p.highlight);
        self.surface(
            r,
            r.height * 0.5,
            fill,
            border.map(|color| (color, 1.)),
            alpha,
        );
    }

    pub fn menu(&self, menu: &MenuSnapshot<'_>, origin: (f32, f32), dpi: f32) -> Result<()> {
        let bounds = menu.bounds;
        let scale = menu.scale;
        let panel = snapped_menu_panel(menu, dpi);
        let transform = Matrix3x2::scale(scale, scale)
            * Matrix3x2::translation(
                bounds.x - origin.0 / dpi + (1. - scale) * bounds.width * 0.5,
                bounds.y - origin.1 / dpi + (1. - scale) * bounds.height * 0.5,
            );
        // SAFETY: Geometry and text share one center-scaled DIP transform. The menu
        // target is transparent and uses the context's grayscale text antialiasing.
        unsafe {
            self.dc.SetTransform(&transform);
            if let Some(p) = self.high_contrast {
                // Only WindowText contributes to partial coverage on the outer arc.
                self.dc.FillRoundedRectangle(
                    &rounded(panel, menu.radius),
                    self.ink(p.window_text, 1.),
                );
                let stroke = 2.;
                let inner = panel.outset(-stroke);
                if inner.width > 0. && inner.height > 0. {
                    self.dc.FillRoundedRectangle(
                        &rounded(inner, (menu.radius - stroke).max(0.)),
                        self.ink(p.window, 1.),
                    );
                }
            } else {
                self.surface(
                    panel,
                    menu.radius,
                    Color::rgba(0x1414_16F2),
                    Some((Color::rgba(0xFFFF_FF1F), 1. / (dpi * scale))),
                    1.,
                );
            }
            for (index, label) in menu.labels.iter().enumerate() {
                let mut row = menu.row_rect(index);
                row.x -= bounds.x;
                row.y -= bounds.y;
                let pressed = menu.pressed == Some(index);
                let highlighted = pressed || menu.selected == Some(index);
                if highlighted {
                    let fill = self.high_contrast.map_or(
                        if pressed {
                            Color::SURFACE_PRESSED
                        } else {
                            Color::SURFACE_HOVER
                        },
                        |p| p.highlight,
                    );
                    self.dc.FillRoundedRectangle(
                        &rounded(row, (menu.radius - menu.padding).max(0.)),
                        self.ink(fill, 1.),
                    );
                }
                let (layout, size) = self.layouts.layout(
                    label,
                    Face::text(TextStyle::Subtitle),
                    (row.width - 2. * menu.padding).max(0.),
                    1,
                )?;
                let ink = self.high_contrast.map_or(Color::TEXT_PRIMARY, |p| {
                    if highlighted {
                        p.highlight_text
                    } else {
                        p.window_text
                    }
                });
                self.dc.DrawTextLayout(
                    Vector2::new(row.x + menu.padding, row.center().1 - size.height * 0.5),
                    &layout,
                    self.ink(ink, 1.),
                    D2D1_DRAW_TEXT_OPTIONS_NO_SNAP | D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
        }
        Ok(())
    }

    fn primitive(&mut self, c: &DrawCommand<'_>, r: Rect) -> Result<()> {
        let palette = self.high_contrast;
        let ink = |role: Ink, source| role.color(source, palette, c.highlighted);
        let track = palette.map_or(Color::SURFACE_SUBTLE, |p| p.gray_text);
        // SAFETY: All geometry is local to the current cluster target; transforms are
        // reset on every primitive. The context retains resources until EndDraw.
        unsafe {
            let dc = self.dc.clone();
            dc.SetTransform(&Matrix3x2::identity());
            match c.paint {
                Paint::Text(run) => {
                    let mut utf8 = [0; 4];
                    let (s, width) = match c.glyph {
                        Some(ch) => (&*ch.encode_utf8(&mut utf8), f32::MAX),
                        None => (run.text.content.as_ref(), c.layout_size.width),
                    };
                    let (layout, size) = self.layouts.layout(
                        s,
                        Face::Text(
                            run.text.style,
                            c.font_size.unwrap_or(run.text.style.metrics().size),
                        ),
                        width,
                        run.text.lines,
                    )?;
                    let x = if c.glyph.is_some() {
                        r.x
                    } else {
                        r.center().0 - c.layout_size.width * c.scale * 0.5
                    };
                    let y = r.center().1 - c.scale * size.height * 0.5;
                    dc.SetTransform(
                        &(Matrix3x2::scale(c.scale, c.scale) * Matrix3x2::translation(x, y)),
                    );
                    let default = match run.text.style {
                        TextStyle::Subtitle => Color::TEXT_SECONDARY,
                        TextStyle::Caption => Color::TEXT_TERTIARY,
                        _ => Color::TEXT_PRIMARY,
                    };
                    dc.DrawTextLayout(
                        Vector2::zero(),
                        &layout,
                        self.ink(ink(Ink::Text, run.text.color.unwrap_or(default)), c.opacity),
                        D2D1_DRAW_TEXT_OPTIONS_NO_SNAP | D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    );
                }
                Paint::Symbol(s) => {
                    let mut utf8 = [0; 4];
                    let nominal = s.size.unwrap_or(16.);
                    let (layout, size) = self.layouts.layout(
                        symbol_glyph(&s.name).encode_utf8(&mut utf8),
                        Face::Icon(nominal),
                        f32::MAX,
                        1,
                    )?;
                    let scale = r.width.min(r.height) / nominal;
                    dc.SetTransform(
                        &(Matrix3x2::scale(scale, scale)
                            * Matrix3x2::translation(
                                r.center().0 - size.width * scale * 0.5,
                                r.center().1 - size.height * scale * 0.5,
                            )),
                    );
                    dc.DrawTextLayout(
                        Vector2::zero(),
                        &layout,
                        self.ink(
                            ink(Ink::Symbol, s.color.unwrap_or(Color::TEXT_PRIMARY)),
                            c.opacity,
                        ),
                        D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
                    );
                }
                Paint::Image(source) => {
                    self.prepare_image(source)?;
                    self.image.SetTransform(
                        &(Matrix3x2::scale(
                            r.width / source.width as f32,
                            r.height / source.height as f32,
                        ) * Matrix3x2::translation(r.x, r.y)),
                    );
                    self.image.SetOpacity(c.opacity);
                    self.dc
                        .FillRoundedRectangle(&rounded(r, c.radius), &self.image);
                    self.image.SetBitmap(None);
                }
                Paint::Button(_) if let Some(p) = palette => {
                    let fill = if c.highlighted { p.highlight } else { p.window };
                    self.surface(r, c.radius, fill, Some((p.button_text, 1.)), c.opacity);
                }
                Paint::Button(accent) => {
                    let (idle, hover, pressed) = accent.map_or(
                        (
                            Color::SURFACE_SUBTLE,
                            Color::SURFACE_HOVER,
                            Color::SURFACE_PRESSED,
                        ),
                        Color::accent_button_tints,
                    );
                    let t = c.button_feedback;
                    let (from, to, f) = if t <= 1. {
                        (idle, hover, t)
                    } else {
                        (hover, pressed, t - 1.)
                    };
                    let alpha =
                        (f32::from(from.a) + (f32::from(to.a) - f32::from(from.a)) * f) / 255.;
                    dc.FillRoundedRectangle(
                        &rounded(r, c.radius),
                        self.ink(from.with_alpha(1.), alpha * c.opacity),
                    );
                }
                Paint::Progress(p) => {
                    dc.FillRoundedRectangle(&rounded(r, c.radius), self.ink(track, c.opacity));
                    let width = r.width * c.progress.unwrap_or(p.value);
                    let brush =
                        self.ink(ink(Ink::Progress, p.color.unwrap_or(c.accent)), c.opacity);
                    if width > 0. {
                        dc.FillRoundedRectangle(
                            &rounded(Rect { width, ..r }, c.radius.min(width * 0.5)),
                            brush,
                        );
                    }
                    if matches!(c.owner, Owner::Overflow(_)) {
                        // 定位点与进度共用同一弹簧采样；在首尾仍完整显示。
                        dc.FillEllipse(
                            &D2D1_ELLIPSE {
                                point: Vector2::new(r.x + width, r.center().1),
                                radiusX: r.height,
                                radiusY: r.height,
                            },
                            brush,
                        );
                    }
                }
                Paint::Ring(p) => {
                    let side = r.height.min(r.width);
                    let stroke = if c.scale > 1e-4 {
                        (side / c.scale / 11.).clamp(2., 4.) * c.scale
                    } else {
                        0.
                    };
                    let radius = ((side - stroke) * 0.5).max(0.);
                    let (x, y) = r.center();
                    let ellipse = D2D1_ELLIPSE {
                        point: Vector2::new(x, y),
                        radiusX: radius,
                        radiusY: radius,
                    };
                    dc.DrawEllipse(&ellipse, self.ink(track, c.opacity), stroke, None);
                    let value = c.progress.unwrap_or(p.value);
                    let brush =
                        self.ink(ink(Ink::Progress, p.color.unwrap_or(c.accent)), c.opacity);
                    if value >= 1. {
                        dc.DrawEllipse(&ellipse, brush, stroke, None);
                    } else if value > 0. && radius > 0. {
                        // A clockwise sweep is the intersection of two half planes up
                        // to 180°, then their union. Rotate one reusable geometry mask.
                        let right = Rect::new(x, r.y, r.width * 0.5, r.height);
                        let half = if value > 0.5 {
                            dc.PushAxisAlignedClip(&rect(right), D2D1_ANTIALIAS_MODE_ALIASED);
                            dc.DrawEllipse(&ellipse, brush, stroke, None);
                            dc.PopAxisAlignedClip();
                            Rect { x: r.x, ..right }
                        } else {
                            right
                        };
                        let mut mask = D2D1_LAYER_PARAMETERS1 {
                            contentBounds: rect(half),
                            geometricMask: ManuallyDrop::new(Some(self.semicircle.clone())),
                            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                            maskTransform: Matrix3x2::scale(side, side)
                                * Matrix3x2::rotation(value * 360. - 90.)
                                * Matrix3x2::translation(x, y),
                            opacity: 1.,
                            ..Default::default()
                        };
                        dc.PushLayer(&mask, &self.ring_layer);
                        ManuallyDrop::drop(&mut mask.geometricMask);
                        dc.DrawEllipse(&ellipse, brush, stroke, None);
                        dc.PopLayer();
                    }
                }
                Paint::Canvas(canvas) if canvas.width > 0. && canvas.height > 0. => {
                    dc.SetTransform(
                        &(Matrix3x2::scale(r.width / canvas.width, r.height / canvas.height)
                            * Matrix3x2::translation(r.x, r.y)),
                    );
                    dc.PushAxisAlignedClip(
                        &rect(Rect::new(0., 0., canvas.width, canvas.height)),
                        D2D1_ANTIALIAS_MODE_ALIASED,
                    );
                    let result = self.canvas(&canvas.ops, c);
                    dc.PopAxisAlignedClip();
                    result?;
                }
                Paint::Canvas(_) => {}
            }
            Ok(())
        }
    }

    fn canvas(&mut self, ops: &[CanvasOp], c: &DrawCommand<'_>) -> Result<()> {
        let dc = &self.dc;
        let palette = self.high_contrast;
        let alpha = c.opacity;
        let ink = |color: Color| {
            if c.path.slot != Slot::Overflow {
                return Ink::Canvas.color(color, palette, c.highlighted);
            }
            // 三点没有 Highlight 底，高对比度下始终使用 WindowText。
            if let Some(p) = palette {
                return p.window_text;
            }
            let t = c.button_feedback.min(1.);
            let mix = |v: u8| (f32::from(v) + f32::from(255 - v) * t).round() as u8;
            Color {
                r: mix(color.r),
                g: mix(color.g),
                b: mix(color.b),
                a: mix(color.a),
            }
        };
        let point = |(x, y)| Vector2::new(x, y);
        // SAFETY: Canvas coordinates are local DIP, with an active clip at the recorded extent.
        unsafe {
            for op in ops {
                match op {
                    CanvasOp::Line {
                        from,
                        to,
                        width,
                        color,
                    } => dc.DrawLine(
                        point(*from),
                        point(*to),
                        self.ink(ink(*color), alpha),
                        *width,
                        None,
                    ),
                    CanvasOp::Rect {
                        rect,
                        corner,
                        color,
                    } => dc.FillRoundedRectangle(
                        &rounded(*rect, *corner),
                        self.ink(ink(*color), alpha),
                    ),
                    CanvasOp::Path {
                        points,
                        width,
                        closed,
                        fill,
                        color,
                    } => {
                        if let Some((first, tail)) = points.split_first() {
                            let key = (points.as_ptr() as usize, *closed, *fill);
                            if let std::collections::hash_map::Entry::Vacant(entry) =
                                self.paths.entry(key)
                            {
                                let geometry = dc.GetFactory()?.CreatePathGeometry()?;
                                let sink = geometry.Open()?;
                                sink.BeginFigure(
                                    point(*first),
                                    if *fill {
                                        D2D1_FIGURE_BEGIN_FILLED
                                    } else {
                                        D2D1_FIGURE_BEGIN_HOLLOW
                                    },
                                );
                                for &p in tail {
                                    sink.AddLine(point(p));
                                }
                                sink.EndFigure(if *closed {
                                    D2D1_FIGURE_END_CLOSED
                                } else {
                                    D2D1_FIGURE_END_OPEN
                                });
                                sink.Close()?;
                                entry.insert(CachedPath {
                                    points: Arc::downgrade(points),
                                    geometry,
                                });
                            }
                            let geometry = &self.paths[&key].geometry;
                            let brush = self.ink(ink(*color), alpha);
                            if *fill {
                                dc.FillGeometry(geometry, brush, None)
                            } else {
                                dc.DrawGeometry(geometry, brush, *width, None)
                            }
                        }
                    }
                }
            }
            Ok(())
        }
    }

    pub(super) fn command(
        &mut self,
        c: DrawCommand<'_>,
        origin: (f32, f32),
        layers: &Layers,
        index: usize,
    ) -> Result<()> {
        let local = |r: Rect| Rect {
            x: r.x - origin.0,
            y: r.y - origin.1,
            ..r
        };
        let r = local(c.rect);
        let target = &layers.targets[index];
        // SAFETY: The scratch bitmap is a source only after switching back to the
        // content target. Blur is applied before the fixed screen-space digit mask.
        unsafe {
            let effect = if c.blur > 0. {
                self.dc.SetTarget(&layers.scratch);
                self.dc.Clear(None);
                let draw = self.primitive(&c, r);
                let flush = self.dc.Flush(None, None);
                self.dc.SetTarget(target);
                super::finish_draw(draw, flush)?;
                self.blur.SetValue(
                    D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                    D2D1_PROPERTY_TYPE_FLOAT,
                    &c.blur.to_ne_bytes(),
                )?;
                Some(self.blur.GetOutput()?)
            } else {
                None
            };
            self.dc.SetTransform(&Matrix3x2::identity());
            let mask = c.digit_window.map(local);
            if let Some(w) = mask {
                let pad = 3. * c.blur + 1.;
                let bounds = Rect::new(w.x - pad, w.y, w.width + 2. * pad, w.height);
                for (brush, start, end) in [
                    (&self.fade[0], w.y, w.y + 4.),
                    (&self.fade[1], w.bottom(), w.bottom() - 4.),
                ] {
                    brush.SetStartPoint(Vector2::new(0., start));
                    brush.SetEndPoint(Vector2::new(0., end));
                    let mut parameters = D2D1_LAYER_PARAMETERS1 {
                        contentBounds: rect(bounds),
                        maskTransform: Matrix3x2::identity(),
                        opacity: 1.,
                        opacityBrush: ManuallyDrop::new(Some(brush.clone().into())),
                        ..Default::default()
                    };
                    self.dc.PushLayer(&parameters, None);
                    ManuallyDrop::drop(&mut parameters.opacityBrush);
                }
            }
            let result = if let Some(output) = &effect {
                self.blur.SetInput(0, &layers.scratch, true);
                self.dc.PushAxisAlignedClip(
                    &rect(r.outset(3. * c.blur + 1.)),
                    D2D1_ANTIALIAS_MODE_ALIASED,
                );
                self.dc.DrawImage(
                    output,
                    None,
                    None,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    D2D1_COMPOSITE_MODE_SOURCE_OVER,
                );
                self.dc.PopAxisAlignedClip();
                Ok(())
            } else {
                self.primitive(&c, r)
            };
            if mask.is_some() {
                self.dc.PopLayer();
                self.dc.PopLayer();
            }
            if effect.is_some() {
                // Submit the masked effect before another command reuses the scratch bitmap.
                let flush = self.dc.Flush(None, None);
                self.blur.SetInput(0, None, true);
                super::finish_draw(result, flush)
            } else {
                result
            }
        }
    }

    pub fn stats(&self, r: Rect, stats: &Stats) -> Result<()> {
        let mut buf = Cursor::new([0u8; 192]);
        write!(
            buf,
            "#{}  {:.1}ms  {:.0}fps  ",
            stats.frame, stats.interval_ms, stats.fps
        )
        .expect("bounded diagnostic caption");
        if let Some(c) = stats.displayed {
            write!(buf, "m≥{} s≥{}", c.misses, c.skipped)
        } else {
            write!(buf, "est. miss {}", stats.dropped)
        }
        .expect("bounded counters");
        let s = std::str::from_utf8(&buf.get_ref()[..buf.position() as usize])
            .expect("formatted UTF-8");
        let height = TextStyle::Caption.metrics().line_height;
        // SAFETY: The caption is drawn into the same SDF-masked cluster target.
        unsafe {
            self.dc.SetTransform(&Matrix3x2::identity());
            let expanded = r.height >= 80.;
            let inset = if expanded { 24. } else { 12. };
            let y = r.bottom() - height - if expanded { 6. } else { 0. };
            if !expanded {
                self.dc.FillRectangle(
                    &rect(Rect::new(r.x, y, r.width, height)),
                    self.ink(
                        self.high_contrast.map_or(Color::ISLAND_BG, |p| p.window),
                        1.,
                    ),
                );
            }
            let mut x = r.x + inset;
            for ch in s.chars() {
                let mut glyph = [0; 4];
                let (layout, Size { width, .. }) = self.layouts.layout(
                    ch.encode_utf8(&mut glyph),
                    Face::text(TextStyle::Caption),
                    f32::MAX,
                    1,
                )?;
                self.dc.DrawTextLayout(
                    Vector2::new(x, y),
                    &layout,
                    self.ink(
                        self.high_contrast
                            .map_or(Color::TEXT_SECONDARY, |p| p.window_text),
                        1.,
                    ),
                    D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
                );
                x += width;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
impl Painter {
    pub(super) fn cache_counts(&self) -> (usize, usize) {
        (self.images.len(), self.paths.len())
    }

    pub(super) fn has_image_binding(&self) -> bool {
        // SAFETY: The test inspects the bitmap brush on its owning D2D thread.
        unsafe { self.image.GetBitmap().is_ok() }
    }

    pub(super) fn has_blur_input(&self) -> bool {
        // SAFETY: The owning test reads the Gaussian Blur effect's sole input slot.
        unsafe { self.blur.GetInput(0).is_ok() }
    }
}

#[cfg(test)]
mod ink_tests {
    use super::*;

    #[test]
    fn system_ink_preserves_disabled_roles_vector_coverage_and_normal_colors() {
        let p = HighContrastPalette {
            window: Color::rgb(0x101018),
            window_text: Color::rgb(0xfff4ef),
            gray_text: Color::rgb(0x8a9085),
            highlight: Color::rgb(0xffc010),
            highlight_text: Color::rgb(0x132006),
            button_text: Color::rgb(0x80eaff),
        };
        let custom = Color::rgb(0x1785cb);
        let tint = custom.with_alpha(0.2);
        let clear = custom.with_alpha(0.);
        for (role, source, resting, highlighted) in [
            (Ink::Text, custom, p.window_text, p.highlight_text),
            (
                Ink::Text,
                Color::TEXT_SECONDARY,
                p.window_text,
                p.highlight_text,
            ),
            (Ink::Text, Color::TEXT_DISABLED, p.gray_text, p.gray_text),
            (Ink::Symbol, Color::ICON_DISABLED, p.gray_text, p.gray_text),
            (
                Ink::Symbol,
                Color::TEXT_TERTIARY,
                p.window_text,
                p.highlight_text,
            ),
            (Ink::Symbol, custom, p.highlight, p.highlight_text),
            (Ink::Progress, custom, p.highlight, p.highlight_text),
            (Ink::Canvas, Color::ISLAND_BG, p.window, p.highlight),
            (
                Ink::Canvas,
                Color::TEXT_PRIMARY,
                p.window_text,
                p.highlight_text,
            ),
            (Ink::Canvas, Color::ICON_DISABLED, p.gray_text, p.gray_text),
            (
                Ink::Canvas,
                tint,
                p.highlight.with_alpha(0.2),
                p.highlight_text.with_alpha(0.2),
            ),
            (Ink::Canvas, clear, clear, clear),
        ] {
            assert_eq!(role.color(source, None, false), source);
            assert_eq!(role.color(source, None, true), source);
            assert_eq!(role.color(source, Some(p), false), resting);
            assert_eq!(role.color(source, Some(p), true), highlighted);
        }
    }
}
