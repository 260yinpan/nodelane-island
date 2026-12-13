use super::*;
use island_core::{
    activity::{ExpandedSize, ExpandedViews, InterruptionLevel::*, Presentation::*},
    prefs::PreviewResponse,
    view::{Ring, RingView, ViewKind},
};

#[test]
fn spinner_preview_has_a_static_open_arc_in_accent_or_explicit_color() -> Result<()> {
    let _apartment = Apartment::init()?;
    let mut renderer = PreviewRenderer::new()?;
    let response = PreviewResponse {
        views: ActivityViews {
            compact_leading: Some(View::spinner(None, None)),
            compact_trailing: Some(View::spinner(Some(16.), Some(Color::rgb(0x00ff00)))),
            ..Default::default()
        },
        accent: Some(Color::rgb(0xff0000)),
    };
    for scale in [1., 1.5, 2.] {
        let image = renderer.pixels(&response, Compact, None, scale, f32::MAX)?;
        let pixels = image.bgra.as_chunks::<4>().0;
        // 限定着色面积，既能发现空白预览，也能排除画成实心圆或完整闭环。
        for (channel, diameter) in [(2, 22.), (1, 16.)] {
            let area = pixels
                .iter()
                .map(|p| f32::from(p[channel].saturating_sub(p[0])) / 255.)
                .sum::<f32>();
            let ring = std::f32::consts::TAU * (diameter - 2.) * scale * scale;
            assert!(
                (0.65..0.9).contains(&(area / ring)),
                "{scale}: {area}/{ring}"
            );
        }
    }
    Ok(())
}

#[test]
fn ring_and_gauge_keep_gaps_and_partial_arcs_at_fractional_dpi() -> Result<()> {
    let _apartment = Apartment::init()?;
    let mut renderer = PreviewRenderer::new()?;
    let dial = |gauge, value, clockwise, start_angle, segments| {
        View::new(ViewKind::Ring(RingView {
            ring: Ring {
                gauge,
                value,
                clockwise,
                start_angle,
                segments,
                width: Some(6.),
                color: None,
            },
            center: None,
        }))
        .frame(Some(56.), Some(56.))
    };
    for scale in [1., 1.25, 2.] {
        for value in [0., 0.625, 1.] {
            let response = PreviewResponse {
                views: ActivityViews {
                    expanded: ExpandedViews {
                        size: ExpandedSize::M,
                        leading: Some(dial(true, value, true, 225., 1)),
                        trailing: Some(dial(false, value, false, 90., 4)),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                accent: Some(Color::TEXT_PRIMARY),
            };
            let image = renderer.pixels(&response, Expanded, Some(Banner), scale, f32::MAX)?;
            let stride = image.width as usize;
            let pixels = image.bgra.as_chunks::<4>().0;
            let top = pixels
                .chunks_exact(stride)
                .position(|row| row[stride / 2][3] == 255)
                .unwrap();
            // M 顶行的圆心距展开体中心 ±142 DIP，纵向距顶 46 DIP。
            let sample = |dx: f32, angle: f32, radius: f32| {
                let (sin, cos) = angle.to_radians().sin_cos();
                let x = (stride as f32 * 0.5 + (dx + radius * sin) * scale).floor() as usize;
                let y = top + ((46. - radius * cos) * scale).floor() as usize;
                pixels[y * stride + x][0]
            };
            let ink = if value > 0. {
                255
            } else {
                Color::SURFACE_SUBTLE.a
            };
            let rest = if value == 1. {
                255
            } else {
                Color::SURFACE_SUBTLE.a
            };
            // 仪表在半量时越过 12 点；同一个像素不能因两层遮罩各抗锯齿一次而变暗。
            assert_eq!(sample(-142., 0., 25.), ink);
            assert_eq!(sample(-142., 270., 25.), ink);
            assert_eq!(sample(-142., 90., 25.), rest);
            assert_eq!(sample(-142., 180., 25.), 0);
            assert_eq!(sample(-142., 270., 20.), 0);
            // 从右侧逆时针，62.5% 时第三段只填一半；即使满值也保留缝隙。
            assert_eq!(sample(142., 45., 25.), ink);
            assert_eq!(sample(142., 250., 25.), ink);
            assert_eq!(sample(142., 205., 25.), rest);
            if scale == 2. {
                assert_eq!(sample(142., 3., 25.), 0);
            }
        }
    }
    Ok(())
}

#[test]
fn preview_renders_settled_activity_and_alert_pixels_without_a_window() -> Result<()> {
    let _apartment = Apartment::init()?;
    let mut renderer = PreviewRenderer::new()?;
    // 黑底低对比度的强调色也应与插件直接绘制的色块一致。
    let accent = Color::rgb(0x18583a);
    let mark = View::canvas(
        16.,
        16.,
        [CanvasOp::Rect {
            rect: Rect::new(0., 0., 16., 16.),
            corner: 4.,
            color: accent,
        }],
    );
    let response = PreviewResponse {
        views: ActivityViews {
            compact_leading: Some(View::text("Playback", TextStyle::Label)),
            compact_trailing: Some(View::ring(0.7, None)),
            minimal: Some(mark.clone()),
            expanded: ExpandedViews {
                size: ExpandedSize::S,
                leading: Some(mark),
                center: Some(View::text("Playback", TextStyle::Title)),
                ..Default::default()
            },
        },
        accent: Some(accent),
    };

    // 故意传入冲突的 Presentation；只有 Activity 的展开体保留未迁移的锚点和液桥。
    for (form, level, width, height) in [
        (Compact, None, 168, 34),
        (Minimal, None, 34, 34),
        (Expanded, None, 380, 34 + 6 + 84),
        (Expanded, Some(Peek), 168, 34),
        (Minimal, Some(Banner), 380, 84),
        (Compact, Some(Prominent), 480, 260),
    ] {
        let image = renderer.pixels(&response, form, level, 1., f32::MAX)?;
        let stride = image.width as usize;
        let pixels = image.bgra.as_chunks::<4>().0;
        let rows = pixels.chunks_exact(stride);
        let widest = rows
            .clone()
            .map(|row| row.iter().filter(|p| p[3] == 255).count())
            .max();
        let mut center = rows.map(|row| row[stride / 2]).filter(|p| p[3] == 255);
        assert_eq!(
            (widest, center.clone().count()),
            (Some(width), height),
            "{form:?} {level:?}"
        );
        let rim = center.next().unwrap();
        assert_eq!(rim[1] > rim[0] && rim[0] > rim[2], level == Some(Prominent));
        assert!(
            pixels.contains(&bgra(accent)),
            "{form:?} {level:?} 缺少真实内容"
        );
        assert!(pixels.iter().any(|p| matches!(p, [0, 0, 0, 1..=254])));
        assert!(pixels.iter().all(|[b, g, r, a]| b <= a && g <= a && r <= a));
        assert_eq!(pixels[0], [0; 4]);
    }

    // 缩略后的 XL 顶边仍有连续的单像素强调色，不能只在圆角剩下零星采样点。
    for scale in [1., 1.25, 1.5, 2.] {
        let image = renderer.pixels(&response, Expanded, Some(Prominent), scale, 128.)?;
        let stride = image.width as usize;
        assert_eq!(image.height, (128. * scale) as u32);
        let pixels = image.bgra.as_chunks::<4>().0;
        let mut rows = pixels.chunks_exact(stride);
        let top = rows.find(|row| row[stride / 2][3] == 255).unwrap();
        assert!(
            top[stride / 4..3 * stride / 4]
                .iter()
                .all(|p| p[1] > p[0] && p[0] > p[2])
        );
        assert_eq!(rows.next().unwrap()[stride / 2], [0, 0, 0, 255]);
    }

    Ok(())
}
