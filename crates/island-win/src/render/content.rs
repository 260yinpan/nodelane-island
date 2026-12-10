use super::{Scene, Stats, created};
use std::{
    cell::OnceCell,
    io::{Cursor, Write},
};
use windows::{
    Win32::Graphics::{
        Direct2D::{Common::*, *},
        Direct3D11::*,
        DirectWrite::*,
        Dxgi::{DXGI_SWAP_CHAIN_DESC1, IDXGIDevice, IDXGISurface},
    },
    core::{Interface, Result, w},
};
use windows_numerics::Vector2;

const CAPTION_SIZE: f32 = 11.0;
const LINE_HEIGHT: f32 = 14.0;
const PRIMARY: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 1.0,
};
const SECONDARY: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 235.0 / 255.0,
    g: 235.0 / 255.0,
    b: 245.0 / 255.0,
    a: 184.0 / 255.0,
};

struct Glyph {
    layout: IDWriteTextLayout1,
    advance: f32,
}

pub(super) struct Content {
    pub(super) view: ID3D11ShaderResourceView,
    context: ID2D1DeviceContext,
    write: IDWriteFactory6,
    format: IDWriteTextFormat3,
    tabular: IDWriteTypography,
    glyphs: [OnceCell<Glyph>; 128],
    brush: ID2D1SolidColorBrush,
}

impl Content {
    pub(super) fn new(
        device: &ID3D11Device,
        dxgi: &IDXGIDevice,
        desc: &DXGI_SWAP_CHAIN_DESC1,
    ) -> Result<Self> {
        // SAFETY: D2D and D3D share the same DXGI device and BGRA texture.
        // SetTarget retains the bitmap; the shader view retains the same texture.
        unsafe {
            let texture = created(|out| {
                device.CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        Width: desc.Width,
                        Height: desc.Height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: desc.Format,
                        SampleDesc: desc.SampleDesc,
                        BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                        ..Default::default()
                    },
                    None,
                    Some(out),
                )
            })?;
            let view = created(|out| device.CreateShaderResourceView(&texture, None, Some(out)))?;
            let surface: IDXGISurface = texture.cast()?;
            let context = D2D1CreateDevice(dxgi, None)?
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let bitmap = context.CreateBitmapFromDxgiSurface(
                &surface,
                Some(&D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: desc.Format,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    dpiX: 96.0,
                    dpiY: 96.0,
                    ..Default::default()
                }),
            )?;
            context.SetTarget(&bitmap);
            context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = context.CreateSolidColorBrush(&PRIMARY, None)?;
            let write: IDWriteFactory6 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = write.CreateTextFormat(
                w!("Segoe UI Variable"),
                None,
                &[
                    DWRITE_FONT_AXIS_VALUE {
                        axisTag: DWRITE_FONT_AXIS_TAG_OPTICAL_SIZE,
                        value: CAPTION_SIZE,
                    },
                    DWRITE_FONT_AXIS_VALUE {
                        axisTag: DWRITE_FONT_AXIS_TAG_WEIGHT,
                        value: 500.0,
                    },
                ],
                CAPTION_SIZE,
                w!("en-US"),
            )?;
            format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            let tabular = write.CreateTypography()?;
            tabular.AddFontFeature(DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                parameter: 1,
            })?;
            Ok(Self {
                view,
                context,
                write,
                format,
                tabular,
                glyphs: [const { OnceCell::new() }; 128],
                brush,
            })
        }
    }

    fn glyph(&self, ascii: u8) -> Result<&Glyph> {
        let slot = &self.glyphs[usize::from(ascii)];
        if let Some(glyph) = slot.get() {
            return Ok(glyph);
        }
        // SAFETY: Each diagnostic glyph is one ASCII code unit; the typography range
        // covers exactly that unit. DirectWrite metrics and cached layouts are in DIPs.
        unsafe {
            let layout: IDWriteTextLayout1 = self
                .write
                .CreateTextLayout(&[u16::from(ascii)], &self.format, LINE_HEIGHT, LINE_HEIGHT)?
                .cast()?;
            let range = DWRITE_TEXT_RANGE {
                startPosition: 0,
                length: 1,
            };
            layout.SetTypography(&self.tabular, range)?;
            let spacing = CAPTION_SIZE * 0.02;
            layout.SetCharacterSpacing(spacing * 0.5, spacing * 0.5, 0.0, range)?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            Ok(slot.get_or_init(|| Glyph {
                layout,
                advance: metrics.widthIncludingTrailingWhitespace,
            }))
        }
    }

    pub(super) fn draw(&self, scene: &Scene, stats: &Stats) -> Result<()> {
        let mut ascii = Cursor::new([0u8; 192]);
        let expanded = scene.morph >= 0.5;
        if expanded {
            write!(
                ascii,
                "{:.2} ms    {:.0} fps\nframe {}    ",
                stats.interval_ms, stats.fps, stats.frame
            )
        } else {
            write!(
                ascii,
                "#{} {:.2}ms {:.0}fps  ",
                stats.frame, stats.interval_ms, stats.fps
            )
        }
        .expect("frame and two f32 metrics fit in 192 ASCII bytes");
        match stats.displayed {
            Some(c) if expanded => write!(ascii, "miss >={}    skip >={}", c.misses, c.skipped),
            Some(c) => write!(ascii, "m>={} s>={}", c.misses, c.skipped),
            None => write!(ascii, "est. miss {}", stats.dropped),
        }
        .expect("the two u64 display counters fit in the remaining caption buffer");
        let len = ascii.position() as usize;
        let mut glyphs = [None; 192];
        for (slot, &byte) in glyphs[..len].iter_mut().zip(ascii.get_ref()) {
            if byte != b'\n' {
                *slot = Some(self.glyph(byte)?);
            }
        }
        let scale = scene.dpi_scale;
        let lines = if expanded { 2.0 } else { 1.0 };
        let mut y = (scene.top + scene.height * 0.5) / scale - lines * LINE_HEIGHT * 0.5;
        // SAFETY: The D3D shader view was unbound after its last draw. All text and
        // resource references remain valid through EndDraw on the owning UI thread.
        unsafe {
            self.context.SetDpi(96.0 * scale, 96.0 * scale);
            self.context.BeginDraw();
            self.context.Clear(None);
            for (index, line) in glyphs[..len].split(Option::is_none).enumerate() {
                self.brush
                    .SetColor(if index == 0 { &PRIMARY } else { &SECONDARY });
                let runs = line.iter().flatten();
                let width: f32 = runs.clone().map(|g| g.advance).sum();
                let mut x = scene.center_x / scale - width * 0.5;
                for glyph in runs {
                    self.context.DrawTextLayout(
                        Vector2::new(x, y),
                        &glyph.layout,
                        &self.brush,
                        D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
                    );
                    x += glyph.advance;
                }
                y += LINE_HEIGHT;
            }
            self.context.EndDraw(None, None)
        }
    }
}
