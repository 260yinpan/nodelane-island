use island_core::{
    TextMeasurer,
    prefs::window::ui::Font,
    view::{Size, TextStyle},
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};
use windows::{
    Win32::Graphics::DirectWrite::*,
    core::{Interface, PCWSTR, Result, w},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Face {
    Text(TextStyle, f32),
    Icon(f32),
    Preference(Font),
}

impl Face {
    pub(super) fn text(style: TextStyle) -> Self {
        Self::Text(style, style.metrics().size)
    }
    fn size(self) -> f32 {
        match self {
            Self::Text(_, size) | Self::Icon(size) => size,
            Self::Preference(font) => font.size(),
        }
    }
}

const WIDTH_TOLERANCE: f32 = 1e-3;

struct Entry {
    face: Face,
    width: f32,
    lines: u8,
    layout: IDWriteTextLayout1,
    size: Size,
    used: u64,
}

struct Format {
    face: Face,
    wrap: bool,
    format: IDWriteTextFormat3,
    used: u64,
}

struct Cache {
    factory: IDWriteFactory6,
    fallback: IDWriteFontFallback,
    tabular: IDWriteTypography,
    formats: RefCell<Vec<Format>>,
    runs: RefCell<HashMap<Box<str>, Vec<Entry>>>,
    generation: Cell<u64>,
    error: RefCell<Option<windows::core::Error>>,
}

#[derive(Clone)]
pub(crate) struct TextLayouts(Rc<Cache>);

impl TextLayouts {
    pub(crate) fn mono_family() -> Result<PCWSTR> {
        // SAFETY: 原生日志框和 DirectWrite 共用同一回退规则，只查询已安装的字体。
        unsafe {
            let factory: IDWriteFactory6 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let families = factory
                .GetSystemFontCollection(false, DWRITE_FONT_FAMILY_MODEL_WEIGHT_STRETCH_STYLE)?;
            let mut exists = windows::core::BOOL::default();
            families.FindFamilyName(w!("Cascadia Mono"), &mut 0, &mut exists)?;
            Ok(if exists.as_bool() {
                w!("Cascadia Mono")
            } else {
                w!("Consolas")
            })
        }
    }

    pub fn new() -> Result<Self> {
        // SAFETY: The UI apartment owns the factory. All mappings and family names
        // remain live until DirectWrite has copied them into the fallback builder.
        unsafe {
            let factory: IDWriteFactory6 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let builder = factory.CreateFontFallbackBuilder()?;
            let ranges = [
                (0x2e80, 0x9fff),
                (0xf900, 0xfaff),
                (0xff00, 0xffef),
                (0x20000, 0x323af),
            ]
            .map(|(first, last)| DWRITE_UNICODE_RANGE { first, last });
            builder.AddMapping(
                &ranges,
                &[w!("Microsoft YaHei UI").0],
                None,
                PCWSTR::null(),
                w!("Segoe UI Variable"),
                1.,
            )?;
            builder.AddMappings(&factory.GetSystemFontFallback()?)?;
            let tabular = factory.CreateTypography()?;
            tabular.AddFontFeature(DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                parameter: 1,
            })?;
            Ok(Self(Rc::new(Cache {
                factory,
                fallback: builder.CreateFontFallback()?,
                tabular,
                formats: RefCell::default(),
                runs: RefCell::default(),
                generation: Cell::default(),
                error: RefCell::default(),
            })))
        }
    }

    pub fn check(&self) -> Result<()> {
        self.0.error.take().map_or(Ok(()), Err)
    }

    // Retain layouts used by active animations. A clock tick alone never wakes the UI.
    pub fn next_frame(&self) -> bool {
        let frame = self.0.generation.get() + 1;
        self.0.generation.set(frame);
        if frame.is_multiple_of(256) {
            self.0
                .formats
                .borrow_mut()
                .retain(|e| frame - e.used <= 256);
            self.0.runs.borrow_mut().retain(|_, entries| {
                entries.retain(|e| frame - e.used <= 256);
                !entries.is_empty()
            });
            true
        } else {
            false
        }
    }

    fn format(&self, face: Face, wrap: bool) -> Result<IDWriteTextFormat3> {
        let size = face.size();
        let mut formats = self.0.formats.borrow_mut();
        let used = self.0.generation.get();
        if let Some(hit) = formats
            .iter_mut()
            .find(|e| e.face == face && e.wrap == wrap)
        {
            hit.used = used;
            return Ok(hit.format.clone());
        }
        let (family, weight, optical, height, baseline_glyph) = match face {
            Face::Text(style, size) => {
                let m = style.metrics();
                (
                    w!("Segoe UI Variable"),
                    m.weight,
                    m.optical_size,
                    m.line_height * (size / m.size),
                    0x48,
                )
            }
            Face::Icon(size) => (w!("Segoe Fluent Icons"), 400, size, size, 0xe768),
            Face::Preference(font) => {
                let family = if font == Font::Mono {
                    Self::mono_family()?
                } else {
                    w!("Segoe UI Variable")
                };
                (family, font.weight(), size, font.height(), 0x48)
            }
        };
        // SAFETY: The factory owns the format and trimming sign. The one-code-unit
        // baseline sample is a glyph from the chosen family.
        unsafe {
            let factory = &self.0.factory;
            let format = factory.CreateTextFormat(
                family,
                None,
                &[
                    DWRITE_FONT_AXIS_VALUE {
                        axisTag: DWRITE_FONT_AXIS_TAG_OPTICAL_SIZE,
                        value: optical,
                    },
                    DWRITE_FONT_AXIS_VALUE {
                        axisTag: DWRITE_FONT_AXIS_TAG_WEIGHT,
                        value: f32::from(weight),
                    },
                ],
                size,
                w!("en-US"),
            )?;
            format.SetFontFallback(&self.0.fallback)?;
            format.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;
            let base: IDWriteTextFormat = format.cast()?;
            // Derive the baseline from the selected font, centering its natural line
            // in the specified line height (also applies to Fluent icon glyphs).
            let sample =
                factory.CreateTextLayout(&[baseline_glyph], &base, size * 4., size * 4.)?;
            let mut natural = [DWRITE_LINE_METRICS::default()];
            let mut count = 0;
            sample.GetLineMetrics(Some(&mut natural), &mut count)?;
            base.SetLineSpacing(
                DWRITE_LINE_SPACING_METHOD_UNIFORM,
                height,
                natural[0].baseline + (height - natural[0].height) * 0.5,
            )?;
            format.SetTrimming(
                &DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                },
                &factory.CreateEllipsisTrimmingSign(&format)?,
            )?;
            formats.push(Format {
                face,
                wrap,
                format: format.clone(),
                used,
            });
            Ok(format)
        }
    }

    pub(super) fn layout(
        &self,
        text: &str,
        face: Face,
        width: f32,
        lines: u8,
    ) -> Result<(IDWriteTextLayout1, Size)> {
        // DirectWrite imposes a finite layout extent. An unconstrained natural-width
        // query need only cover the UTF-16 run at its largest nominal advance.
        let size = face.size();
        let width = width.clamp(0., (text.len().max(1) as f32 + 1.) * size * 4.);
        let lines = lines.max(1);
        let used = self.0.generation.get();
        let mut cache = self.0.runs.borrow_mut();
        if let Some(e) = cache.get_mut(text).and_then(|es| {
            es.iter_mut().find(|e| {
                e.face == face
                    && e.lines == lines
                    && (e.width == width
                        || (e.width >= width && e.size.width <= width + WIDTH_TOLERANCE))
            })
        }) {
            e.used = used;
            return Ok((e.layout.clone(), e.size));
        }
        let utf16: Vec<_> = text.encode_utf16().collect();
        let range = DWRITE_TEXT_RANGE {
            startPosition: 0,
            length: utf16.len() as u32,
        };
        let (height, tracking, tabular) = match face {
            Face::Text(s, size) => {
                let m = s.metrics();
                (m.line_height * (size / m.size), m.tracking, m.tabular)
            }
            Face::Icon(size) => (size, 0., false),
            Face::Preference(font) => (font.height(), 0., true),
        };
        let format = self.format(face, lines > 1)?;
        // SAFETY: The layout copies the UTF-16 slice and uses this factory's format.
        unsafe {
            let factory = &self.0.factory;
            let layout: IDWriteTextLayout1 = factory
                .CreateTextLayout(
                    &utf16,
                    &format,
                    width + WIDTH_TOLERANCE,
                    height * f32::from(lines),
                )?
                .cast()?;
            if !utf16.is_empty() {
                if tabular {
                    layout.SetTypography(&self.0.tabular, range)?;
                }
                let spacing = size * tracking * 0.5;
                layout.SetCharacterSpacing(spacing, spacing, 0., range)?;
            }
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            let measured = Size::new(
                metrics.widthIncludingTrailingWhitespace.min(width),
                metrics.height.min(height * f32::from(lines)),
            );
            let entry = Entry {
                face,
                width,
                lines,
                layout: layout.clone(),
                size: measured,
                used,
            };
            if let Some(entries) = cache.get_mut(text) {
                entries.push(entry);
            } else {
                cache.insert(text.into(), vec![entry]);
            }
            Ok((layout, measured))
        }
    }

    fn cells(&self, text: &str, style: TextStyle, width: f32) -> Result<Option<Vec<(f32, f32)>>> {
        if text.contains(['\r', '\n']) {
            return Ok(None);
        }
        let (layout, _) = self.layout(text, Face::text(style), width, 1)?;
        let mut result = Vec::with_capacity(text.chars().count());
        let mut pos = 0;
        for ch in text.chars() {
            let (mut x, mut y, mut hit) = Default::default();
            // SAFETY: pos is the leading UTF-16 offset of a scalar in this layout.
            unsafe {
                layout.HitTestTextPosition(pos, false, &mut x, &mut y, &mut hit)?;
            }
            // Complex clusters must be painted as a shaped run, never split a ligature.
            if hit.isTrimmed.as_bool()
                || hit.length != ch.len_utf16() as u32
                || hit.bidiLevel != 0
                || x + hit.width > width + WIDTH_TOLERANCE
            {
                return Ok(None);
            }
            result.push((x, hit.width));
            pos += hit.length;
        }
        Ok(Some(result))
    }
}

impl TextMeasurer for TextLayouts {
    fn measure(&self, text: &str, style: TextStyle, max_width: f32, lines: u8) -> Size {
        self.layout(text, Face::text(style), max_width, lines)
            .map(|(_, s)| s)
            .unwrap_or_else(|e| {
                self.0.error.replace(Some(e));
                Size::default()
            })
    }
    fn measure_cells(
        &self,
        text: &str,
        style: TextStyle,
        max_width: f32,
    ) -> Option<Vec<(f32, f32)>> {
        self.cells(text, style, max_width).unwrap_or_else(|e| {
            self.0.error.replace(Some(e));
            None
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::Apartment;

    #[test]
    fn formats_are_shared_across_content_and_width_but_preserve_wrapping() -> Result<()> {
        let _apartment = Apartment::init()?;
        let layouts = TextLayouts::new()?;
        let face = Face::text(TextStyle::Title);
        for i in 0..32 {
            layouts.layout(&format!("标题 {i}"), face, 48. + i as f32, 1)?;
        }
        let first = layouts.format(face, false)?;
        assert_eq!(layouts.0.formats.borrow().len(), 1);
        layouts.layout("换行换行换行", face, 42., 3)?;
        let wrapped = layouts.format(face, true)?;
        assert_ne!(first, wrapped);
        assert_eq!(layouts.0.formats.borrow().len(), 2);
        // SAFETY: Both cached formats belong to this apartment's DirectWrite factory.
        unsafe {
            assert_eq!(first.GetWordWrapping(), DWRITE_WORD_WRAPPING_NO_WRAP);
            assert_eq!(wrapped.GetWordWrapping(), DWRITE_WORD_WRAPPING_WRAP);
        }
        Ok(())
    }
}
