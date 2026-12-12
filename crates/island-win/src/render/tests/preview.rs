use super::*;
use island_core::{
    activity::{ExpandedSize, ExpandedViews, InterruptionLevel::*, Presentation::*},
    prefs::PreviewResponse,
};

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
