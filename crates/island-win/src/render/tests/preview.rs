use super::{
    high_contrast::{DARK, SCALES, bgra},
    *,
};
use island_core::{
    activity::{ExpandedViews, Presentation},
    prefs::{PreviewResponse, window::Preview},
};
use std::{path::PathBuf, sync::Arc};
use windows::Win32::Graphics::Direct2D::{Common::D2D1_COLOR_F, D2D1_ANTIALIAS_MODE_ALIASED};

fn window() -> Result<Window> {
    Window::new(
        w!("Island preferences readback"),
        WS_EX_LAYERED | WS_EX_TRANSPARENT,
        RECT {
            right: 1600,
            bottom: 1000,
            ..Default::default()
        },
    )
}

#[test]
fn preferences_partial_flips_round_outwards_and_rebuild_after_resize_or_error() -> Result<()> {
    let _apartment = init_desktop()?;
    let window = window()?;
    let mut gpu = Renderer::preferences(window.0, 1.25, true)?;
    let dirty = Some(Rect::new(7., 5., 18., 10.));
    let fill = |red| {
        move |p: &mut Painter, _: &mut Previews| {
            // SAFETY: 回调在已绑定的页面目标上执行，当前裁剪也适用于 Clear。
            unsafe {
                p.dc.Clear(Some(&D2D1_COLOR_F {
                    r: red,
                    g: 0.,
                    b: 0.,
                    a: 1.,
                }))
            };
            Ok(())
        }
    };
    let size = (80, 60);
    gpu.draw_preferences(size, dirty, fill(0.))?;
    for _ in 0..4 {
        gpu.draw_preferences(size, dirty, fill(1.))?;
    }
    let image = gpu.capture(size)?;
    for (x, y) in [(8, 6), (31, 18)] {
        assert_eq!(pixel(&image, x, y), [0, 0, 255, 255]);
    }
    for (x, y) in [(7, 6), (32, 18), (8, 5), (31, 19)] {
        assert_eq!(pixel(&image, x, y), [0, 0, 0, 255]);
    }
    let size = (90, 68);
    gpu.draw_preferences(size, dirty, fill(1.))?;
    assert_eq!(pixel(&gpu.capture(size)?, 89, 67), [0, 0, 255, 255]);
    let before = gpu.presents;
    gpu.draw_preferences(size, Some(Rect::new(-20., 0., 8., 8.)), |_, _| {
        panic!("完全落在窗口外的加载指示器不应触发重绘")
    })?;
    assert!(
        gpu.draw_preferences(size, dirty, |_, _| Err(E_POINTER.into()))
            .is_err()
    );
    assert_eq!(gpu.presents, before);
    gpu.draw_preferences(size, dirty, fill(0.))?;
    assert_eq!(pixel(&gpu.capture(size)?, 89, 67), [0, 0, 0, 255]);
    Ok(())
}

#[test]
fn preferences_compose_real_presentations_capsules_and_page_clip()
-> std::result::Result<(), crate::Error> {
    let _apartment = init_desktop()?;
    let window = window()?;
    let mut gpu = Renderer::preferences(window.0, 1., true)?;
    let accent = Color::rgb(0x5adaba);
    let response = Arc::new(PreviewResponse {
        views: ActivityViews {
            compact_leading: Some(View::text("Playback", TextStyle::Label)),
            compact_trailing: Some(View::ring(0.7, None)),
            minimal: Some(View::canvas(
                16.,
                16.,
                [CanvasOp::Rect {
                    rect: Rect::new(0., 0., 16., 16.),
                    corner: 4.,
                    color: accent,
                }],
            )),
            expanded: ExpandedViews {
                center: Some(View::text("Playback", TextStyle::Title)),
                bottom: Some(View::progress(0.7, None)),
                ..Default::default()
            },
        },
        accent: Some(accent),
    });
    let mut now = Duration::ZERO;
    for scale in SCALES {
        let mut frames = Vec::new();
        let mut desktop = Desktop::new(scale, false)?;
        gpu.set_scale(scale);
        let size = ((640. * scale) as u32, (400. * scale) as u32);
        for (name, hc) in [("normal", None), ("contrast", Some(DARK))] {
            let before = gpu.presents;
            let mut moving = true;
            for _ in 0..60 {
                now += Duration::from_millis(50);
                moving = false;
                gpu.draw_preferences(size, None, |p, previews| {
                    previews.now = now;
                    let dc = &p.dc;
                    // SAFETY: 整窗正处于 BeginDraw，错误分支同样配对弹出页面裁剪。
                    unsafe {
                        dc.Clear(None);
                        dc.PushAxisAlignedClip(
                            &content::rect(Rect::new(0., 0., 560., 72.)),
                            D2D1_ANTIALIAS_MODE_ALIASED,
                        );
                    }
                    let clipped = previews.draw(
                        dc,
                        Rect::new(488., 19., 128., 34.),
                        &Preview::Capsule,
                        false,
                        hc,
                    );
                    // SAFETY: 与上面的 PushAxisAlignedClip 配对。
                    unsafe { dc.PopAxisAlignedClip() };
                    assert!(!clipped?);
                    for area in [
                        Rect::new(48., 24., 96., 24.),
                        Rect::new(200., 19., 240., 34.),
                    ] {
                        assert!(!previews.draw(dc, area, &Preview::Capsule, false, hc)?);
                    }
                    for (area, presentation) in [
                        (Rect::new(0., 76., 320., 72.), Presentation::Compact),
                        (Rect::new(320., 76., 320., 72.), Presentation::Minimal),
                        (Rect::new(0., 164., 420., 220.), Presentation::Expanded),
                        (Rect::new(420., 164., 220., 220.), Presentation::Expanded),
                    ] {
                        let kind = Preview::Island {
                            response: response.clone(),
                            presentation,
                        };
                        moving |= previews.draw(dc, area, &kind, hc.is_some(), hc)?;
                    }
                    Ok(())
                })?;
                if !moving {
                    break;
                }
            }
            assert!(!moving, "静止后预览不再请求下一帧: {scale}x {name}");
            let image = gpu.capture(size)?;
            assert_eq!((image.width, image.height), size);
            // 逐像素对照真实桌面 Idle，连轮廓外的阴影和非整数 DPI 下的抗锯齿一起比。
            desktop.input(Input::HighContrast(hc));
            desktop.settle();
            let idle = desktop.capture(None)?;
            let center = desktop.blob(BlobId::Anchor(Anchor::Dock)).contour.center;
            let dx = ((center.x - 96.) * scale).round() as i32;
            let dy = ((center.y - 36.) * scale).round() as i32;
            for y in (20. * scale) as i32..(52. * scale) as i32 {
                for x in (44. * scale) as i32..(148. * scale) as i32 {
                    assert_eq!(pixel(&image, x, y), pixel(&idle, x + dx, y + dy));
                }
            }
            eprintln!(
                "preview={name} scale={scale} presents={} settled=true",
                gpu.presents - before
            );
            let px = |x: f32, y: f32| pixel(&image, (x * scale) as i32, (y * scale) as i32);
            let fill = hc.map_or([0, 0, 0, 255], |p| bgra(p.window));
            for (x, y) in [
                (96., 36.),
                (320., 36.),
                (552., 36.),
                (160., 112.),
                (300., 300.),
                (580., 300.),
            ] {
                assert_eq!(px(x, y), fill, "({x}, {y}), {scale}x {name}");
            }
            assert_eq!(px(562., 36.), [0; 4]);
            let top = pixel(&image, (96. * scale) as i32, (24. * scale) as i32);
            if let Some(palette) = hc {
                assert_eq!(top, bgra(palette.window_text));
                assert_eq!(px(96., 50.), [0; 4]);
            } else {
                assert_eq!(px(480., 112.), bgra(accent));
                assert!((43..=46).contains(&top[0]));
                assert_eq!(
                    pixel(&image, (96. * scale) as i32, (24. * scale) as i32 + 1),
                    fill
                );
                assert!(px(96., 50.)[3] > 0);
            }
            frames.push((name, image));
        }
        if let Some(dir) = std::env::var_os("ISLAND_EXPORT_PREVIEW_FRAMES") {
            crate::export_frames(
                PathBuf::from(dir).join(format!("{}dpi", (scale * 96.) as u32)),
                frames,
            )?;
        }
    }
    Ok(())
}
