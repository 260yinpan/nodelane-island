use super::*;
use island_core::view::Color;
use std::sync::{Mutex, MutexGuard, PoisonError};
use windows::Win32::{
    Devices::HumanInterfaceDevice::{HID_USAGE_GENERIC_MOUSE, HID_USAGE_PAGE_GENERIC},
    Graphics::Gdi::{
        COLOR_BTNTEXT, COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW,
        COLOR_WINDOWTEXT,
    },
    UI::Input::{GetRegisteredRawInputDevices, RAWINPUTDEVICE, RIDEV_INPUTSINK},
};

pub(super) fn raw_mouse() -> MutexGuard<'static, ()> {
    // There is no shared data to poison. Each fixture drops its USER32 registration
    // before releasing this process-wide exclusion, including during unwinding.
    static RAW_MOUSE: Mutex<()> = Mutex::new(());
    RAW_MOUSE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn registered_mouse() -> Option<RAWINPUTDEVICE> {
    let size = size_of::<RAWINPUTDEVICE>() as u32;
    let mut count = 0;
    // SAFETY: The size query precedes the write into exactly that many descriptors.
    unsafe {
        assert_eq!(GetRegisteredRawInputDevices(None, &mut count, size), 0);
        if count == 0 {
            return None;
        }
        let mut devices = vec![RAWINPUTDEVICE::default(); count as usize];
        let n = GetRegisteredRawInputDevices(Some(devices.as_mut_ptr()), &mut count, size);
        assert_ne!(n, u32::MAX);
        devices.into_iter().take(n as usize).find(|d| {
            d.usUsagePage == HID_USAGE_PAGE_GENERIC && d.usUsage == HID_USAGE_GENERIC_MOUSE
        })
    }
}

#[test]
fn mailbox_switches_the_background_mouse_registration_and_drops_it_on_exit() -> Result<(), Error> {
    let _device = raw_mouse();
    let _desktop = init_desktop()?;
    let mut app = App::new(true)?;
    let (tx, rx) = mailbox::channel(&app.monitor_point)?;
    let start = Instant::now();
    assert_eq!(app.tracker.policy(), MonitorPolicy::Primary);
    assert!(registered_mouse().is_none());
    for policy in [
        MonitorPolicy::Cursor,
        MonitorPolicy::Cursor,
        MonitorPolicy::Foreground,
        MonitorPolicy::Primary,
        MonitorPolicy::Cursor,
    ] {
        tx.send(Input::MonitorPolicy(policy))?;
        assert!(app.messages(&rx, start, &mut |_| {})?);
        assert_eq!(app.tracker.policy(), policy);
        let registration = registered_mouse().map(|d| (d.hwndTarget, d.dwFlags));
        assert_eq!(
            registration,
            (policy == MonitorPolicy::Cursor).then_some((app.render_window.0, RIDEV_INPUTSINK))
        );
    }
    drop(app);
    assert!(registered_mouse().is_none());
    Ok(())
}

fn expand(app: &mut App, now: &mut Duration) {
    app.stage.handle(activity("monitor", 1), *now);
    settle(&mut app.stage, now);
    let anchor = app.stage.frame().blobs[0].contour.center;
    app.stage.handle(Input::Down(anchor, Gesture::Left), *now);
    app.stage.handle(Input::Up(anchor), *now);
    settle(&mut app.stage, now);
    assert!(app.user_expanded());
}

#[test]
fn cursor_resamples_on_the_last_collapse_frame_without_another_motion() -> Result<(), Error> {
    let _device = raw_mouse();
    let _desktop = init_desktop()?;
    let mut app = App::new(true)?;
    let mut now = Duration::ZERO;
    expand(&mut app, &mut now);
    let target = app.target;
    // Opaque identity for the former screen. Only the real sampled candidate is queried.
    let former = HMONITOR(std::ptr::without_provenance_mut(1));
    assert_ne!(former, target);
    app.target = former;
    app.captured = Some(Gesture::Left);
    CURSOR.set(Some(None));
    app.tracker
        .set_policy(MonitorPolicy::Cursor, app.render_window.0)?;
    app.follow_monitor(now)?;
    app.release_capture()?;
    app.follow_monitor(now)?;
    assert_eq!(app.target, former);
    app.stage.handle(Input::OutsideDown, now);
    assert!(app.stage.arbiter().decision().expanded.is_none());
    let expanded = |app: &App| {
        app.stage
            .frame()
            .blobs
            .iter()
            .any(|b| matches!(b.id, BlobId::Expanded(_)))
    };
    assert!(expanded(&app));
    CURSOR.set(Some(Some(POINT::default())));
    let dt = Duration::from_millis(7);
    for _ in 0..500 {
        now += dt;
        app.advance(dt.as_secs_f32(), now)?;
        if !expanded(&app) {
            break;
        }
        assert_eq!(app.target, former, "moved during the collapse spring");
    }
    assert!(!expanded(&app));
    assert_eq!(app.target, target);
    CURSOR.set(None);
    Ok(())
}

#[test]
fn monitor_move_inside_advance_consumes_new_geometry_before_the_next_idle_wake() -> Result<(), Error>
{
    let _desktop = init_desktop()?;
    let mut app = App::new(true)?;
    let mut now = Duration::ZERO;
    settle(&mut app.stage, &mut now);
    let target = app.target;
    app.target = HMONITOR(std::ptr::without_provenance_mut(1));
    assert_ne!(app.target, target);
    app.tracker.request();
    assert!(app.advance(0., now)?);
    assert_eq!(app.target, target);
    app.draw(false, now)?;
    assert!(app.stage.is_settled());
    let changed = app.advance(0., now + Duration::from_secs(1))?;
    assert!(
        !app.needs_draw(changed),
        "an unrelated wake redrew the transferred frame"
    );
    Ok(())
}

#[test]
fn reading_under_every_monitor_policy_uses_only_the_one_shot_collapse_deadline() -> Result<(), Error>
{
    let _device = raw_mouse();
    let _desktop = init_desktop()?;
    let mut app = App::new(false)?;
    let mut now = Duration::ZERO;
    expand(&mut app, &mut now);
    assert!(!app.tracking_leave);
    let rect = app
        .stage
        .frame()
        .blobs
        .iter()
        .find(|b| matches!(b.id, BlobId::Expanded(_)))
        .unwrap()
        .contour
        .rect();
    let point = |offset| {
        app.display
            .screen(Point::new(rect.midpoint().x, rect.bottom() + offset))
    };
    let (margin, outside) = (point(6.), point(40.));
    assert!(app.input_deadline().is_none());
    CURSOR.set(Some(Some(margin)));
    app.sync_hook(now)?;
    assert!(app.hook.as_ref().unwrap().reading_cursor());
    app.tracker
        .set_policy(MonitorPolicy::Cursor, app.render_window.0)?;
    CURSOR.set(Some(Some(margin)));
    app.sync_cursor(now)?;
    app.sync_hook(now)?;
    assert!(app.hook.as_ref().unwrap().reading_cursor());
    assert_eq!(app.input_deadline(), None);
    CURSOR.set(Some(Some(outside)));
    app.sync_cursor(now)?;
    assert_eq!(app.input_deadline(), Some(now + Duration::from_millis(450)));
    now += Duration::from_millis(100);
    CURSOR.set(Some(Some(margin)));
    app.sync_cursor(now)?;
    assert_eq!(app.input_deadline(), None);
    app.tracker
        .set_policy(MonitorPolicy::Foreground, app.render_window.0)?;
    app.sync_hook(now)?;
    assert!(app.hook.as_ref().unwrap().reading_cursor());
    assert!(app.input_deadline().is_none());
    CURSOR.set(None);
    Ok(())
}

#[test]
fn unplug_falls_back_during_capture_updates_both_windows_pointer_and_fullscreen()
-> Result<(), Error> {
    let _desktop = init_desktop()?;
    let mut app = App::new(false)?;
    let mut now = Duration::ZERO;
    let primary = app.display;
    app.stage.handle(activity("drag", 1), now);
    settle(&mut app.stage, &mut now);
    let anchor = app.stage.frame().blobs[0].contour.center;
    app.stage.handle(Input::Down(anchor, Gesture::Left), now);
    app.stage
        .handle(Input::Move(Point::new(anchor.x, anchor.y + 120.)), now);
    assert!(app.stage.capturing());
    // SAFETY: This fixture only captures its own HWND and the transition releases it.
    unsafe {
        SetCapture(app.input_window.0);
    }
    app.captured = Some(Gesture::Left);
    CURSOR.set(Some(None));
    app.fullscreen = Some(fullscreen::FullscreenMonitor::start()?);
    app.target = HMONITOR((-2isize) as *mut _);
    for rect in [&mut app.display.rect, &mut app.display.work] {
        rect.left -= 920;
        rect.right -= 920;
    }
    app.render_window.position(app.display.rect)?;
    app.input_window.position(app.display.work)?;
    app.environment(
        &MSG {
            wParam: WPARAM(WM_DISPLAYCHANGE as usize),
            ..Default::default()
        },
        now,
    )?;
    assert_eq!(app.target, primary_monitor());
    assert!(app.display == primary);
    assert!(!app.stage.capturing() && app.captured.is_none());
    assert_eq!(app.cursor_checked, now);
    assert_eq!(
        app.fullscreen.as_ref().unwrap().sampled_bounds,
        Some(primary.rect)
    );
    // SAFETY: Query capture, region and screen bounds on the fixture's own UI thread.
    unsafe {
        assert_ne!(GetCapture(), app.input_window.0);
        for (window, expected) in [
            (&app.render_window, primary.rect),
            (&app.input_window, primary.work),
        ] {
            let mut actual = RECT::default();
            GetWindowRect(window.0, &mut actual)?;
            assert_eq!(actual, expected);
        }
    }
    let _region = OwnedRegion::from_window(app.input_window.0);
    CURSOR.set(None);
    Ok(())
}

#[test]
fn hidden_monitor_move_and_unplug_keep_both_hwnds_asleep() -> Result<(), Error> {
    let _desktop = init_desktop()?;
    let mut app = App::new(false)?;
    let mut now = Duration::ZERO;
    settle(&mut app.stage, &mut now);
    app.draw(false, now)?;
    assert_eq!(visible_windows(&app), (true, true));
    app.stage.handle(Input::Hidden(true), now);
    settle(&mut app.stage, &mut now);
    app.draw(false, now)?;
    let presents = app.renderer.as_ref().unwrap().presents;
    let frames = app.stats.frame;
    assert!(presents > 0);
    let assert_hidden = |app: &App| {
        assert!(!app.windows_visible);
        assert_eq!(visible_windows(app), (false, false));
        assert!(app.stage.frame().blobs.is_empty());
        assert_eq!(app.renderer.as_ref().unwrap().presents, presents);
        assert_eq!(app.stats.frame, frames);
    };
    assert_hidden(&app);

    let primary = app.display;
    let (tx, _rx) = mailbox::channel(&app.monitor_point)?;
    let check_monitor = |work: RECT| {
        let (x, y) = tx.monitor_point();
        assert!((work.left..work.right).contains(&x));
        assert!((work.top..work.bottom).contains(&y));
    };
    check_monitor(primary.work);
    let mut secondary = primary;
    let width = primary.rect.right - primary.rect.left;
    for rect in [&mut secondary.rect, &mut secondary.work] {
        rect.left -= width;
        rect.right -= width;
    }
    // Use an unattached monitor identity with real HWNDs, including on single-screen hosts.
    let unplugged = HMONITOR(std::ptr::without_provenance_mut(1));
    assert!(!monitor_attached(unplugged));
    app.apply_display(unplugged, secondary, now)?;
    assert_eq!(app.target, unplugged);
    check_monitor(secondary.work);
    assert_hidden(&app);
    app.advance(0., now)?;
    app.draw(false, now)?;
    assert_hidden(&app);

    app.environment(
        &MSG {
            wParam: WPARAM(WM_DISPLAYCHANGE as usize),
            ..Default::default()
        },
        now,
    )?;
    assert_eq!(app.target, primary_monitor());
    assert!(app.display == primary);
    check_monitor(primary.work);
    assert_hidden(&app);
    app.advance(0., now)?;
    app.draw(false, now)?;
    assert_hidden(&app);
    Ok(())
}

#[test]
fn visible_monitor_move_retires_old_composition_before_presenting_the_new_frame()
-> Result<(), Error> {
    let _desktop = init_desktop()?;
    let mut app = App::new(true)?;
    let mut now = Duration::ZERO;
    settle(&mut app.stage, &mut now);
    app.draw(false, now)?;
    assert!(app.windows_visible);
    let display = app.display;
    let has_ink = |app: &App| -> Result<bool, Error> {
        let pixels = app.renderer.as_ref().unwrap().capture(display.extent())?;
        Ok(pixels.bgra.chunks_exact(4).any(|pixel| pixel[3] != 0))
    };
    assert!(has_ink(&app)?);
    let presents = app.renderer.as_ref().unwrap().presents;
    app.target = HMONITOR(std::ptr::without_provenance_mut(1));
    assert_ne!(app.target, primary_monitor());
    app.apply_display(primary_monitor(), display, now)?;
    assert!(!has_ink(&app)?);
    assert_eq!(app.renderer.as_ref().unwrap().presents, presents);
    app.advance(0., now)?;
    app.draw(false, now)?;
    assert!(has_ink(&app)?);
    assert_eq!(app.renderer.as_ref().unwrap().presents, presents + 1);
    Ok(())
}

#[test]
fn system_colorrefs_map_each_semantic_index_to_opaque_rgb() {
    let palette = system_palette(|index| {
        let byte = index.0 as u8;
        u32::from_le_bytes([byte, byte + 1, byte + 2, 0])
    });
    for (actual, index) in [
        (palette.window, COLOR_WINDOW),
        (palette.window_text, COLOR_WINDOWTEXT),
        (palette.gray_text, COLOR_GRAYTEXT),
        (palette.highlight, COLOR_HIGHLIGHT),
        (palette.highlight_text, COLOR_HIGHLIGHTTEXT),
        (palette.button_text, COLOR_BTNTEXT),
    ] {
        let r = index.0 as u8;
        assert_eq!(
            actual,
            Color {
                r,
                g: r + 1,
                b: r + 2,
                a: 255
            }
        );
    }
}

#[test]
fn startup_and_both_broadcasts_resample_system_high_contrast_through_the_pump() -> Result<(), Error>
{
    let _desktop = init_desktop()?;
    let mut app = App::new(false)?;
    let (_, rx) = mailbox::channel(&app.monitor_point)?;
    let start = Instant::now();
    assert_eq!(app.stage.frame().high_contrast, high_contrast()?);
    for message in [WM_SETTINGCHANGE, WM_SYSCOLORCHANGE] {
        let system = high_contrast()?;
        let other = system.is_none().then(|| system_palette(|_| 0x00123456));
        app.stage
            .handle(Input::HighContrast(other), start.elapsed());
        assert_ne!(app.stage.frame().high_contrast, system);
        // SAFETY: Broadcast semantics on just this test HWND; Windows settings are untouched.
        unsafe {
            SendMessageW(app.render_window.0, message, None, None);
        }
        app.messages(&rx, start, &mut |_| {})?;
        assert_eq!(app.stage.frame().high_contrast, system);
    }
    assert!(App::new(true)?.stage.frame().high_contrast.is_none());
    Ok(())
}
