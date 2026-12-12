use super::*;
use island_core::{activity::ExpandedViews, geometry::smooth_min, view::HighContrastPalette};
use std::path::Path;

mod absorption;
mod segments;

type TestResult = std::result::Result<(), crate::Error>;
pub(super) const SCALES: [f32; 5] = [1., 1.25, 1.5, 2., 2.5];

// Distinct opaque system colors expose swapped roles, hard-coded black/white and BGRA swaps.
pub(super) const DARK: HighContrastPalette = HighContrastPalette {
    window: Color::rgb(0x111829),
    window_text: Color::rgb(0xf5efdc),
    gray_text: Color::rgb(0xa2aabc),
    highlight: Color::rgb(0xffce65),
    highlight_text: Color::rgb(0x241606),
    button_text: Color::rgb(0x63dbed),
};
pub(super) const LIGHT: HighContrastPalette = HighContrastPalette {
    window: Color::rgb(0xfbf6e9),
    window_text: Color::rgb(0x182331),
    gray_text: Color::rgb(0x536476),
    highlight: Color::rgb(0x3b326e),
    highlight_text: Color::rgb(0xffecad),
    button_text: Color::rgb(0x07536c),
};

fn expanded(scale: f32) -> Result<Desktop> {
    let mut d = Desktop::new(scale, false)?;
    d.activity(
        "playback",
        1,
        ActivityViews {
            compact_leading: Some(View::text("Audio", TextStyle::Label)),
            expanded: ExpandedViews {
                center: Some(View::vstack(
                    0.,
                    vec![
                        View::text("Playback", TextStyle::Title),
                        View::text("Queue paused", TextStyle::Subtitle),
                    ],
                )),
                trailing: Some(View::text_with(
                    "Offline",
                    TextStyle::Title,
                    Some(Color::TEXT_DISABLED),
                    None,
                )),
                bottom: Some(
                    View::button(View::text("Resume", TextStyle::Title))
                        .frame(Some(120.), None)
                        .key("resume"),
                ),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    d.settle();
    d.open();
    d.settle();
    Ok(d)
}

fn rect_for(d: &Desktop, select: impl Fn(&Paint) -> bool) -> Rect {
    let mut rect = None;
    d.stage.draw_commands(|cmd| {
        if select(cmd.paint) {
            assert!(rect.replace(cmd.rect).is_none(), "ambiguous View");
        }
    });
    rect.expect("visible View in the Expanded presentation")
}

fn button(d: &Desktop) -> Rect {
    rect_for(d, |p| matches!(p, Paint::Button(_)))
}

fn export(scale: f32, scene: &str, frames: Vec<(&'static str, Pixels)>) -> TestResult {
    if std::env::var_os("ISLAND_EXPORT_CONTRAST_FRAMES").is_some() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/high-contrast")
            .join(format!("{}dpi", (96. * scale) as u32))
            .join(scene);
        crate::export_frames(dir, frames)?;
    }
    Ok(())
}

#[test]
fn decorative_arcs_stay_behind_the_expansion_and_outside_its_hits() -> TestResult {
    let mut d = Desktop::new(2., false)?;
    let mut views = ActivityViews::default();
    views.expanded.size = island_core::activity::ExpandedSize::S;
    d.activity("front", 1, views);
    d.settle();
    d.open();
    d.settle();
    for palette in [None, Some(LIGHT)] {
        d.input(Input::HighContrast(palette));
        let before = d.capture(None)?;
        let mut frame = Frame {
            high_contrast: palette,
            blobs: d.stage.frame().blobs.clone(),
            clusters: d.stage.frame().clusters.clone(),
        };
        // 只改变装饰层数，使用同一条交换链和同一份前景内容检查背弧。
        let i = frame
            .blobs
            .iter()
            .position(|b| b.id == BlobId::Expanded(Anchor::Dock))
            .unwrap();
        let r = frame.blobs[i].contour.rect();
        let sample = |y| Point::new(r.midpoint().x, r.bottom() + y);
        let surface = d.gpu.order[0];
        let origin = d.gpu.pool[surface].offset.unwrap();
        let mut shots = vec![("plain", before)];
        for (depth, reveal, name) in [(1, 1., "one"), (2, 0.5, "turn"), (2, 1., "two")] {
            frame.blobs[i].stack_depth = depth;
            frame.blobs[i].stack_reveal = reveal;
            let c = Constants::from_cluster(&frame, &frame.clusters[0], d.scale, origin);
            d.gpu.paint(&d.stage, 0, surface, &c, None)?;
            let image = d.gpu.capture(d.extent)?;
            let bottom = 6. * f32::from(depth) * reveal;
            assert!(frame.hit(sample(bottom - 2.5)).is_none());
            assert_eq!(
                d.pixel(&image, sample(bottom - 2.5)),
                palette.map_or([0, 0, 0, 255], |p| bgra(p.window))
            );
            assert!(d.pixel(&image, sample(bottom + 1.))[3] < 255);
            let rim = d.pixel(&image, sample(bottom - 0.5));
            if let Some(p) = palette {
                assert_eq!(rim, bgra(p.window_text));
            } else {
                assert!((20..=22).contains(&rim[0]), "{rim:?}");
            }
            shots.push((name, image));
        }
        export(
            d.scale,
            if palette.is_some() {
                "arcs-light"
            } else {
                "arcs"
            },
            shots,
        )?;
    }
    Ok(())
}

#[test]
fn normal_expanded_button_and_shadow() -> TestResult {
    for scale in SCALES {
        let mut d = expanded(scale)?;
        let body = d.blob(BlobId::Expanded(Anchor::Dock)).contour.rect();
        let button = button(&d);
        let fill = Point::new(button.x + 10., button.midpoint().y);
        let rest = d.capture(None)?;
        assert_eq!(d.pixel(&rest, fill), [26, 26, 26, 255]);
        let x = (body.midpoint().x * scale) as i32;
        let bottom = (body.bottom() * scale).round() as i32;
        assert!((19..=22).contains(&pixel(&rest, x, bottom - 1)[0]));
        assert_eq!(pixel(&rest, x, bottom - 2), [0, 0, 0, 255]);
        assert!(pixel(&rest, x, bottom + 1)[3] > pixel(&rest, x, bottom + 12)[3]);
        d.input(Input::Move(button.midpoint()));
        d.settle();
        let hover = d.capture(None)?;
        assert_eq!(d.pixel(&hover, fill), [41, 41, 41, 255]);
        export(scale, "", vec![("normal", rest), ("normal-hover", hover)])?;
    }
    Ok(())
}

pub(super) fn bgra(color: Color) -> [u8; 4] {
    [color.b, color.g, color.r, color.a]
}

// Recover AA coverage from the channel with the largest contrast and verify the
// other channels describe the same ink. Tolerate UNORM rounding in D2D and the SDF pass.
fn ink_coverage(px: [u8; 4], bg: Color, ink: Color) -> f32 {
    let bg = bgra(bg);
    let ink = bgra(ink);
    let c = (0..3).max_by_key(|&i| ink[i].abs_diff(bg[i])).unwrap();
    let bg = bg.map(f32::from);
    let ink = ink.map(f32::from);
    let coverage = ((f32::from(px[c]) - bg[c]) / (ink[c] - bg[c])).clamp(0., 1.);
    assert_eq!(px[3], 255, "opaque foreground/background");
    for i in 0..3 {
        let expected = bg[i] + coverage * (ink[i] - bg[i]);
        assert!(
            (f32::from(px[i]) - expected).abs() <= 2.,
            "unexpected BGRA {px:?} for {bg:?} → {ink:?}"
        );
    }
    coverage
}

fn assert_text(d: &Desktop, image: &Pixels, label: &str, bg: Color, ink: Color) {
    let r = rect_for(
        d,
        |p| matches!(p, Paint::Text(t) if t.text.content.as_ref() == label),
    );
    assert_glyph_ink(d, image, r, bg, ink, label);
}

fn assert_glyph_ink(d: &Desktop, image: &Pixels, r: Rect, bg: Color, ink: Color, label: &str) {
    let mut strokes = 0;
    for y in (r.y * d.scale).ceil() as i32..(r.bottom() * d.scale).floor() as i32 {
        for x in (r.x * d.scale).ceil() as i32..(r.right() * d.scale).floor() as i32 {
            if ink_coverage(pixel(image, x, y), bg, ink) > 0.8 {
                strokes += 1;
            }
        }
    }
    assert!(
        strokes > 2,
        "missing {label} glyph ink at scale {}",
        d.scale
    );
}

fn assert_outer_rim(d: &Desktop, image: &Pixels, body: Rect, p: HighContrastPalette) {
    let bottom = (body.bottom() * d.scale).round() as i32;
    let x = (body.midpoint().x * d.scale) as i32;
    let width = 2. * d.scale;
    let inner = bottom - width.floor() as i32;
    assert_eq!(pixel(image, x, bottom), [0; 4]);
    for y in inner..bottom {
        assert_eq!(
            pixel(image, x, y),
            bgra(p.window_text),
            "2 DIP rim at ({x}, {y})"
        );
    }
    let coverage = ink_coverage(pixel(image, x, inner - 1), p.window, p.window_text);
    assert!(
        (coverage - width.fract()).abs() < 0.01,
        "fractional rim coverage {coverage} at scale {}",
        d.scale
    );
    assert_eq!(pixel(image, x, inner - 2), bgra(p.window));
}

fn assert_silhouette(d: &Desktop, image: &Pixels, p: HighContrastPalette) {
    let anchor = d.blob(BlobId::Anchor(Anchor::Dock)).contour;
    let body = d.blob(BlobId::Expanded(Anchor::Dock)).contour;
    assert_outer_rim(d, image, body.rect(), p);
    // No shadow anywhere outside the coupled contours, including beside the anchor.
    // Allow the one-pixel AA fringe and settled physical-pixel snapping.
    let k = d.stage.frame().clusters[0].folds().next().unwrap().k;
    for (y, row) in image
        .bgra
        .chunks_exact(image.width as usize * 4)
        .enumerate()
    {
        for (x, px) in row.chunks_exact(4).enumerate().filter(|(_, px)| px[3] != 0) {
            let point = Point::new(
                ((image.left + x as i32) as f32 + 0.5) / d.scale,
                ((image.top + y as i32) as f32 + 0.5) / d.scale,
            );
            let distance = smooth_min(anchor.sdf(point), body.sdf(point), k) * d.scale;
            assert!(distance <= 1.5, "shadow at {point:?}, BGRA {px:?}");
        }
    }
}

// A subpixel row on the straight upper edge may mix Window, Highlight and ButtonText.
// Project perpendicular to Window → Highlight in the red/blue plane: both backgrounds
// contribute zero, while a solid ButtonText pixel contributes exactly one pixel of width.
fn assert_button_rim(d: &Desktop, image: &Pixels, r: Rect, p: HighContrastPalette) {
    let dr = f32::from(p.highlight.r) - f32::from(p.window.r);
    let db = f32::from(p.highlight.b) - f32::from(p.window.b);
    let distance = |red, blue| {
        (f32::from(red) - f32::from(p.window.r)) * db
            - (f32::from(blue) - f32::from(p.window.b)) * dr
    };
    let solid = distance(p.button_text.r, p.button_text.b);
    let x = (r.midpoint().x * d.scale) as i32;
    let y = (r.y * d.scale).floor() as i32;
    let mut width = 0.;
    let mut solid_pixels = 0;
    for row in y - 1..=(((r.y + 1.) * d.scale).ceil() as i32) {
        let px = pixel(image, x, row);
        width += distance(px[2], px[0]) / solid;
        solid_pixels += usize::from(px == bgra(p.button_text));
    }
    assert!(
        (width - d.scale).abs() < 0.06,
        "1 DIP ButtonText rim: {width} px at scale {}",
        d.scale
    );
    if d.scale >= 2. {
        assert!(solid_pixels > 0, "opaque ButtonText at scale {}", d.scale);
    }
}

fn assert_palette(d: &Desktop, image: &Pixels, p: HighContrastPalette, hovered: bool) {
    assert_silhouette(d, image, p);
    assert_text(d, image, "Playback", p.window, p.window_text);
    assert_text(d, image, "Queue paused", p.window, p.window_text);
    assert_text(d, image, "Offline", p.window, p.gray_text);
    let r = button(d);
    assert_button_rim(d, image, r, p);
    let fill = Point::new(r.x + 10., r.midpoint().y);
    if hovered {
        assert_eq!(d.pixel(image, fill), bgra(p.highlight));
        assert_text(d, image, "Resume", p.highlight, p.highlight_text);
    } else {
        assert_eq!(d.pixel(image, fill), bgra(p.window));
        assert_text(d, image, "Resume", p.window, p.window_text);
    }
}

fn switch_palette(d: &mut Desktop, palette: Option<HighContrastPalette>) -> Result<Pixels> {
    assert!(d.stage.is_settled());
    let before = d.gpu.presents;
    d.input(Input::HighContrast(palette));
    assert!(
        d.advance(Duration::ZERO),
        "palette change must request a frame"
    );
    let frame = d.capture(None)?;
    let presented = d.gpu.presents;
    assert!(presented > before, "repaint the settled scene");
    d.input(Input::HighContrast(palette));
    assert!(!d.advance(Duration::ZERO));
    assert_eq!(d.stage.next_deadline(), None);
    d.gpu.draw(&d.stage, None)?;
    assert_eq!(d.gpu.presents, presented, "reuse the recolored surfaces");
    Ok(frame)
}

fn bounds(p: &Pixels) -> (i32, i32, u32, u32) {
    (p.left, p.top, p.width, p.height)
}

fn assert_restored(normal: &Pixels, restored: &Pixels) {
    assert_eq!(bounds(normal), bounds(restored));
    assert_eq!(normal.bgra.len(), restored.bgra.len());
    if let Some(i) = normal
        .bgra
        .iter()
        .zip(&restored.bgra)
        .position(|(a, b)| a != b)
    {
        let x = normal.left + (i / 4 % normal.width as usize) as i32;
        let y = normal.top + (i / 4 / normal.width as usize) as i32;
        panic!(
            "changed pixel ({x}, {y}): {:?} → {:?}",
            pixel(normal, x, y),
            pixel(restored, x, y)
        );
    }
}

#[test]
fn settled_dark_and_light_palettes_restore_every_normal_pixel() -> TestResult {
    for scale in SCALES {
        let mut d = expanded(scale)?;
        for hovered in [false, true] {
            if hovered {
                d.input(Input::Move(button(&d).midpoint()));
                d.settle();
            }
            let normal = d.capture(None)?;
            let dark = switch_palette(&mut d, Some(DARK))?;
            assert_palette(&d, &dark, DARK, hovered);
            let light = switch_palette(&mut d, Some(LIGHT))?;
            assert_palette(&d, &light, LIGHT, hovered);
            let restored = switch_palette(&mut d, None)?;
            assert_restored(&normal, &restored);
            let names = if hovered {
                ["dark-hover", "light-hover", "restored-hover"]
            } else {
                ["dark", "light", "restored"]
            };
            export(
                scale,
                "",
                names.into_iter().zip([dark, light, restored]).collect(),
            )?;
        }
    }
    Ok(())
}

#[test]
fn settled_surface_repaints_when_only_highlight_text_changes() -> Result<()> {
    let mut d = expanded(1.)?;
    let parked = ActivityId::new("test", "parked");
    d.restore(vec![parked.clone()], 0.25, 0.75);
    d.activity(
        "parked",
        1,
        ActivityViews {
            compact_leading: Some(View::text("Parked", TextStyle::Title)),
            ..Default::default()
        },
    );
    d.settle();
    d.gpu.draw(&d.stage, None)?;
    d.input(Input::Move(button(&d).midpoint()));
    d.settle();
    d.gpu.draw(&d.stage, None)?;
    let frame = d.stage.frame();
    let id = BlobId::Anchor(d.stage.anchor_for(&parked).unwrap());
    assert!(
        frame
            .clusters
            .iter()
            .any(|c| c.settled && !c.dirty && c.blobs().iter().any(|&i| frame.blobs[i].id == id)),
        "expected a cached Detached Blob"
    );
    let original = switch_palette(&mut d, Some(DARK))?;
    assert_text(&d, &original, "Parked", DARK.window, DARK.window_text);
    let new = HighContrastPalette {
        highlight_text: LIGHT.window_text,
        ..DARK
    };
    let updated = switch_palette(&mut d, Some(new))?;
    assert_text(&d, &original, "Resume", DARK.highlight, DARK.highlight_text);
    assert_text(&d, &updated, "Resume", new.highlight, new.highlight_text);
    assert_eq!(bounds(&original), bounds(&updated));
    assert!(original.bgra != updated.bgra, "stale hovered Button label");
    Ok(())
}
