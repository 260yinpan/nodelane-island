use super::*;
use windows::{
    Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC},
    core::BOOL,
};

#[test]
fn display_intervals_track_both_sides_of_a_balanced_burst() {
    let mut counts = None;
    record_display(&mut counts, (7, 90), (7, 90));
    record_display(&mut counts, (7, 90), (8, 89));
    record_display(&mut counts, (7, 90), (6, 91));
    assert!(counts.is_none());
    record_display(&mut counts, (7, 90), (9, 93));
    record_display(&mut counts, (9, 93), (12, 95));
    assert_eq!(
        counts,
        Some(DisplayCounts {
            presents: 5,
            refreshes: 5,
            misses: 1,
            skipped: 1
        })
    );
    record_display(&mut counts, (u32::MAX, u32::MAX), (0, 1));
    record_display(&mut counts, (0, 1), (1, 1));
    assert_eq!(
        counts,
        Some(DisplayCounts {
            presents: 7,
            refreshes: 7,
            misses: 2,
            skipped: 2
        })
    );
    record_display(&mut counts, (1, 1), (1, 3));
    assert_eq!(counts.unwrap().misses, 4);
}

#[test]
#[ignore = "requires an interactive Windows 11 desktop and hardware D3D11"]
fn motion_and_idle_with_a_visible_input_window() -> Result<(), Error> {
    let _desktop = init_desktop()?;
    let app = App::new(true)?;
    app.input_window.show()?;
    run_loop(app, Some(Probe::new(crate::Smoke::default())), false)
}

#[test]
#[ignore = "requires a visible Windows 11 input window"]
fn expanding_region_catches_a_stationary_pointer_before_the_next_size_checkpoint()
-> Result<(), Error> {
    let _desktop = init_desktop()?;
    let mut app = App::new(true)?;
    app.input_window.show()?;
    let display = app.display;
    let point = POINT {
        x: display.rect.left + app.scene.center_x as i32,
        y: display.rect.top + ((TOP_MARGIN + 84.0) * display.scale) as i32,
    };
    app.region.pointer = Some(point);
    app.island.pointer_down(0.0, 25.0);
    app.island.pointer_up(0.0, 25.0, Duration::ZERO);
    let owns = |point| {
        // SAFETY: Query a physical screen point without moving the cursor or sending input.
        (unsafe { WindowFromPoint(point) }) == app.input_window.0
    };
    let (mut first_hit, mut writes, mut checked_cap) = (None, 0, false);
    for _ in 0..240 {
        app.island.advance(1.0 / 165.0);
        let settled = app.island.is_settled();
        let blob = app.island.blob();
        let s = display.scene(blob, settled);
        writes += u32::from(app.region.update(
            &app.input_window,
            display,
            &s,
            app.island.presentation(),
            settled,
        )?);
        let (x, y) = display.point(point, &s);
        let inside = blob.sdf_distance(x, y - TOP_MARGIN - blob.height * 0.5) <= 0.0;
        assert_eq!(owns(point), inside);
        if inside {
            first_hit.get_or_insert(s.morph);
        }
        if !checked_cap && (0.55..0.75).contains(&s.morph) {
            let cap = POINT {
                x: display.rect.left + (s.center_x + s.width * 0.5) as i32 - 4,
                y: display.rect.top + (s.top + s.height * 0.5) as i32,
            };
            app.region.pointer = Some(cap);
            assert!(!app.region.update(
                &app.input_window,
                display,
                &s,
                Presentation::Expanded,
                false
            )?);
            assert!(owns(cap));
            assert!(!owns(POINT {
                x: cap.x,
                y: display.rect.top + s.top as i32 + 1
            }));
            app.region.pointer = Some(point);
            checked_cap = true;
        }
        if settled {
            break;
        }
    }
    assert!(app.island.is_settled());
    assert!(checked_cap);
    assert!((0.25..0.5).contains(&first_hit.unwrap()));
    assert_eq!(
        writes, 2,
        "clear the Compact HRGN, then install the settled Expanded HRGN"
    );
    Ok(())
}

#[test]
#[ignore = "requires an interactive Windows 11 desktop and hardware D3D11"]
fn covered_compact_window_releases_hover_and_rearms_leave_tracking() -> Result<(), Error> {
    let _desktop = init_desktop()?;
    let mut app = App::new(false)?;
    let hwnd = app.input_window.0;
    let message = |message| MSG {
        hwnd,
        message,
        lParam: LPARAM((10 << 16) | 40),
        ..Default::default()
    };
    let moved = message(WM_MOUSEMOVE);
    app.pointer_message(&moved, Duration::ZERO)?;
    assert!(app.tracking_leave && app.island.next_deadline().is_some());
    let cover = Window::new(
        w!("Island hover test"),
        WINDOW_EX_STYLE(0),
        app.display.rect,
    )?;
    cover.show()?;
    app.pointer_message(&moved, Duration::ZERO)?;
    assert!(!app.tracking_leave && app.island.next_deadline().is_none());
    drop(cover);
    app.pointer_message(&moved, Duration::ZERO)?;
    assert!(app.tracking_leave);
    // A leave caused by occlusion must cancel the debounce regardless of screen cursor position.
    app.pointer_message(&message(WM_MOUSELEAVE), Duration::ZERO)?;
    assert!(!app.tracking_leave && app.island.next_deadline().is_none());
    Ok(())
}

#[test]
#[ignore = "requires two attached monitors and an interactive Windows 11 desktop"]
fn moving_render_hwnd_rebuilds_canvas_and_input_on_target_monitor() -> Result<(), Error> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        // SAFETY: EnumDisplayMonitors calls synchronously with our exclusive vector.
        unsafe {
            (*(data.0 as *mut Vec<HMONITOR>)).push(monitor);
        }
        true.into()
    }
    let _desktop = init_desktop()?;
    let _same_thread = init_desktop()?;
    let mut monitors = Vec::<HMONITOR>::new();
    // SAFETY: The callback only appends handles during this call.
    unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM((&raw mut monitors) as isize),
        )
        .ok()?;
    }
    let mut app = App::new(true)?;
    let primary = app.display;
    let other = monitors
        .into_iter()
        .map(Display::on)
        .collect::<windows::core::Result<Vec<_>>>()?
        .into_iter()
        .find(|d| d.rect != primary.rect)
        .ok_or(Error::Check("second monitor required"))?;
    for target in [other, primary] {
        let mut rect = target.rect;
        rect.top += 30;
        rect.bottom += 30;
        app.render_window.position(rect)?;
        assert!(app.messages(Instant::now())?);
        assert!(app.display == target);
        let pixels = app.draw(false, true)?.unwrap();
        assert_eq!(
            (pixels.width, pixels.height),
            (target.width(), target.height())
        );
        let (mut actual, mut input) = (RECT::default(), RECT::default());
        // SAFETY: Both HWNDs belong to this test and remain live.
        unsafe {
            GetWindowRect(app.render_window.0, &mut actual)?;
            GetWindowRect(app.input_window.0, &mut input)?;
        }
        assert_eq!(actual, target.rect);
        assert_eq!(input.top, actual.top + app.scene.top.floor() as i32);
        assert_eq!(
            input.left,
            actual.left + (app.scene.center_x - app.scene.width * 0.5).floor() as i32
        );
        println!(
            "monitor dpi={:.0} hz={} canvas={}x{} input={}x{} origin={},{}",
            target.scale * 96.0,
            target.hz,
            pixels.width,
            pixels.height,
            input.right - input.left,
            input.bottom - input.top,
            actual.left,
            actual.top
        );
    }
    Ok(())
}
