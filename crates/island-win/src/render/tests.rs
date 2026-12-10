use super::*;
use crate::native::Window;
use std::time::{Duration, Instant};
use windows::{
    Win32::{Foundation::COLORREF, Graphics::Dwm::DwmFlush, UI::WindowsAndMessaging::*},
    core::w,
};

fn pixel(frame: &Pixels, x: u32, y: u32) -> &[u8] {
    let offset = ((y * frame.width + x) * 4) as usize;
    &frame.bgra[offset..offset + 4]
}

fn window(width: i32, height: i32, style: WINDOW_EX_STYLE) -> Result<Window> {
    // SAFETY: STATIC is a system class; the test thread owns the HWND until Window drops.
    Ok(Window(unsafe {
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | style,
            w!("STATIC"),
            None,
            WS_POPUP,
            0,
            0,
            width,
            height,
            None,
            None,
            None,
            None,
        )?
    }))
}

#[test]
#[ignore = "requires a visible Windows desktop with DXGI frame statistics support"]
fn visible_chain_reports_advancing_present_and_refresh_counts() -> Result<()> {
    let window = window(
        320,
        92,
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
    )?;
    // SAFETY: This HWND has WS_EX_LAYERED and is still owned by this thread.
    unsafe { SetLayeredWindowAttributes(window.0, COLORREF(0), 255, LWA_ALPHA)? };
    let mut renderer = Renderer::new(window.0, 320, 92)?;
    let mut scene = Scene {
        center_x: 160.0,
        top: 8.0,
        width: 216.0,
        height: 34.0,
        radius: 17.0,
        exponent: 2.0,
        hover: 0.0,
        morph: 0.0,
        dpi_scale: 1.0,
    };
    let (mut first, mut last) = (None, None);
    window.show()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        scene.hover = 1.0 - scene.hover;
        renderer.draw(&scene, None, false)?;
        // SAFETY: Allow DWM to display this visible chain before sampling its counters.
        unsafe { DwmFlush()? };
        match renderer.frame_statistics() {
            Ok(Some(sample)) => {
                let baseline = first.get_or_insert(sample);
                last = Some(sample);
                if sample.PresentCount != baseline.PresentCount
                    && sample.PresentRefreshCount != baseline.PresentRefreshCount
                    && sample.SyncQPCTime > baseline.SyncQPCTime
                {
                    break;
                }
            }
            Ok(None) => {}
            Err(e) if e.code() == DXGI_ERROR_FRAME_STATISTICS_DISJOINT => {
                (first, last) = (None, None)
            }
            Err(e) => return Err(e),
        }
    }
    let first = first.expect("driver supplied a displayed frame");
    let last = last.unwrap();
    assert!(last.PresentCount.wrapping_sub(first.PresentCount) > 0);
    assert!(
        last.PresentRefreshCount
            .wrapping_sub(first.PresentRefreshCount)
            > 0
    );
    assert!(last.SyncQPCTime > first.SyncQPCTime);
    let submitted = renderer.submitted()?;
    println!(
        "DXGI submitted={submitted} displayed={}..{} refresh={}..{}",
        first.PresentCount, last.PresentCount, first.PresentRefreshCount, last.PresentRefreshCount
    );
    Ok(())
}

#[test]
#[ignore = "requires a Windows desktop with hardware D3D11 and DirectComposition"]
fn flip_chain_readback_preserves_physical_hairline_and_masks_content() -> Result<()> {
    // An odd width exercises RowPitch padding on readback.
    let (width, height) = (953, 400);
    let window = window(width, height, WINDOW_EX_STYLE(0))?;
    let mut renderer = Renderer::new(window.0, width as u32, height as u32)?;
    // SAFETY: The test owns this live composition swap chain.
    let desc = unsafe { renderer.chain.GetDesc1()? };
    assert_eq!(desc.BufferCount, 3);
    assert!(matches!(
        desc.SwapEffect,
        DXGI_SWAP_EFFECT_FLIP_DISCARD | DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL
    ));
    assert!(renderer.content.is_none());
    let mut first_view = None;
    for scale in [1.0, 1.5, 2.0] {
        let scene = Scene {
            center_x: 476.0,
            top: 8.0 * scale,
            width: 216.0 * scale,
            height: 34.0 * scale,
            radius: 17.0 * scale,
            exponent: 2.0,
            hover: 0.0,
            morph: 0.0,
            dpi_scale: scale,
        };
        let frame = renderer.draw(&scene, None, true)?.unwrap();
        assert_eq!(
            renderer.content.as_ref().map(|c| &c.view),
            first_view.as_ref()
        );
        assert_eq!((frame.width, frame.height), (width as u32, height as u32));
        assert_eq!(frame.bgra.len(), (width * height * 4) as usize);
        let x = scene.center_x as u32;
        let top = scene.top as u32;
        let bottom = (scene.top + scene.height) as u32;
        assert_eq!(pixel(&frame, 0, 0), [0; 4]);
        assert!((44..=46).contains(&pixel(&frame, x, top)[0]));
        assert_eq!(pixel(&frame, x, top + 1), [0, 0, 0, 255]);
        assert!((20..=22).contains(&pixel(&frame, x, bottom - 1)[0]));
        assert!(pixel(&frame, x, bottom + 1)[3] > pixel(&frame, x, bottom + 6)[3]);

        let stats = Stats {
            frame: 42,
            interval_ms: 6.94,
            fps: 144.0,
            dropped: 1,
            displayed: Some(Default::default()),
            ..Default::default()
        };
        let overlay = renderer.draw(&scene, Some(&stats), true)?.unwrap();
        let view = &renderer.content.as_ref().unwrap().view;
        assert_eq!(view, first_view.get_or_insert_with(|| view.clone()));
        let mut bound = [None];
        // SAFETY: The output slot receives the shader view currently bound to t0.
        unsafe { renderer.context.PSGetShaderResources(0, Some(&mut bound)) };
        assert!(bound[0].is_none());
        assert!(overlay.bgra.chunks_exact(4).any(|p| p[0] > 128));
        for (plain, ink) in frame.bgra.chunks_exact(4).zip(overlay.bgra.chunks_exact(4)) {
            assert_eq!(plain[3], ink[3]);
            if plain[3] < 255 {
                assert_eq!(plain, ink);
            }
        }
        assert_eq!(renderer.draw(&scene, None, true)?.unwrap().bgra, frame.bgra);
        assert!(renderer.draw(&scene, None, false)?.is_none());

        // The same glyphs now straddle the SDF: only the pixel shader can clip them.
        let narrow = Scene {
            width: scene.height,
            ..scene
        };
        let clipped = renderer.draw(&narrow, Some(&stats), true)?.unwrap();
        let outside = (narrow.center_x + narrow.width * 0.5 + 1.0).ceil() as u32;
        let mut visible_before_clipping = 0;
        for y in top..bottom {
            for x in outside..(scene.center_x + scene.width * 0.5) as u32 {
                if pixel(&overlay, x, y)[0] > 128 {
                    assert_eq!(pixel(&clipped, x, y)[0], 0);
                    visible_before_clipping += 1;
                }
            }
        }
        assert!(visible_before_clipping > 0);
    }
    Ok(())
}

#[test]
#[ignore = "requires a Windows desktop with hardware D3D11 and DirectComposition"]
fn expanded_shadow_follows_gaussian_falloff_through_both_offsets() -> Result<()> {
    let window = window(714, 300, WINDOW_EX_STYLE(0))?;
    let mut renderer = Renderer::new(window.0, 714, 300)?;
    let scene = Scene {
        center_x: 357.0,
        top: 12.0,
        width: 570.0,
        height: 216.0,
        radius: 57.0,
        exponent: 3.6,
        hover: 0.0,
        morph: 1.0,
        dpi_scale: 1.5,
    };
    let frame = renderer.draw(&scene, None, true)?.unwrap();
    // Exact half-plane Gaussian integrals truncated at ±2σ, sampled at pixel centers.
    for (y, expected) in [
        (228, 111),
        (231, 96),
        (240, 61),
        (243, 55),
        (247, 48),
        (270, 14),
        (283, 4),
    ] {
        let alpha = pixel(&frame, 357, y)[3];
        assert!(
            alpha.abs_diff(expected) <= 1,
            "y={y}: alpha={alpha}, expected {expected}"
        );
    }
    for y in 294..300 {
        assert_eq!(pixel(&frame, 357, y), [0; 4]);
    }
    let stats = Stats::default();
    let overlay = renderer.draw(&scene, Some(&stats), true)?.unwrap();
    drop(renderer);
    let mut rebuilt = Renderer::new(window.0, 714, 300)?;
    assert_eq!(rebuilt.draw(&scene, None, true)?.unwrap().bgra, frame.bgra);
    assert!(rebuilt.content.is_none());
    assert_eq!(
        rebuilt.draw(&scene, Some(&stats), true)?.unwrap().bgra,
        overlay.bgra
    );
    Ok(())
}
