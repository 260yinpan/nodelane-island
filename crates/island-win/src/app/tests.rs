use super::*;
use island_core::{
    TextMeasurer,
    activity::{ActivityId, ActivitySnapshot, ActivityViews, HostCommand, Placement},
    geometry::Point,
    layout::Monospace,
    scene::{Anchor, BlobId},
    view::{TextStyle, View},
};
use windows::{
    Win32::Graphics::Gdi::{
        CreateRectRgn, DeleteObject, EnumDisplayMonitors, EqualRgn, GetWindowRgn, HDC, HRGN,
        PtInRegion, RGN_ERROR,
    },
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

fn activity(name: &str, priority: u8) -> Input {
    Input::Command(HostCommand::Upsert(Box::new(ActivitySnapshot {
        id: ActivityId::new("region", name),
        channel: "default".into(),
        priority,
        accent: None,
        views: ActivityViews {
            compact_leading: Some(View::text("A", TextStyle::Caption)),
            ..Default::default()
        },
    })))
}

fn settle(stage: &mut Stage<impl TextMeasurer>, now: &mut Duration) {
    let dt = Duration::from_millis(7);
    for _ in 0..500 {
        *now += dt;
        stage.expire(*now);
        stage.advance(dt.as_secs_f32(), *now);
        if stage.is_settled() && stage.next_deadline().is_none() {
            return;
        }
    }
    panic!("Stage did not settle");
}

struct OwnedRegion(HRGN);
impl OwnedRegion {
    fn from_window(w: &Window) -> Self {
        // SAFETY: GetWindowRgn copies the live HWND's region into our independent HRGN.
        unsafe {
            let copy = CreateRectRgn(0, 0, 0, 0);
            assert!(!copy.is_invalid());
            assert_ne!(GetWindowRgn(w.0, copy), RGN_ERROR);
            Self(copy)
        }
    }
    fn contains(&self, p: POINT, d: Display) -> bool {
        // SAFETY: The copy stays live and PtInRegion expects window-relative coordinates.
        unsafe { PtInRegion(self.0, p.x - d.work.left, p.y - d.work.top).as_bool() }
    }
}
impl Drop for OwnedRegion {
    fn drop(&mut self) {
        // SAFETY: The copied HRGN is owned solely by this guard.
        unsafe {
            let _ = DeleteObject(self.0.into());
        }
    }
}

#[test]
fn work_area_region_matches_all_settled_contours_and_every_liquid_bridge_row() -> Result<(), Error>
{
    let _desktop = init_desktop()?;
    for scale in [1., 1.25, 1.5, 2., 2.5] {
        let rect = RECT {
            left: -2600,
            top: -570,
            right: -2600 + (952. * scale) as i32,
            bottom: -570 + (512. * scale) as i32,
        };
        let work = RECT {
            left: rect.left + 32,
            top: rect.top + 20,
            bottom: rect.bottom - 40,
            ..rect
        };
        let display = Display {
            rect,
            work,
            scale,
            hz: 144,
        };
        let mut stage = Stage::new(display.viewport(), false, Monospace);
        let mut now = Duration::ZERO;
        let parked = ActivityId::new("region", "parked");
        stage.handle(Input::Restore(parked, Placement::clamped(0.2, 0.7)), now);
        for (id, priority) in [("first", 3), ("second", 2), ("parked", 1)] {
            stage.handle(activity(id, priority), now);
        }
        settle(&mut stage, &mut now);
        let primary = stage
            .frame()
            .blobs
            .iter()
            .find(|b| b.id == BlobId::Anchor(Anchor::Primary))
            .unwrap()
            .contour
            .center;
        stage.handle(Input::Down(primary), now);
        stage.handle(Input::Up(primary), now);
        settle(&mut stage, &mut now);
        let window = Window::new(w!("Island input HRGN"), WINDOW_EX_STYLE(0), work)?;
        let mut region = InputRegion::default();
        let frame = stage.frame();
        assert!(region.update(&window, display, frame)?);
        assert!(!region.update(&window, display, frame)?);
        let installed = OwnedRegion::from_window(&window);
        for b in frame.blobs.iter().filter(|b| b.interactive) {
            let bounds = b.contour.rect();
            assert!(installed.contains(display.screen(b.contour.center), display));
            for p in [
                Point::new(bounds.x, bounds.y),
                Point::new(bounds.x + b.contour.blob.radius * 0.3, bounds.y + 1.),
                Point::new(bounds.right() - 1., bounds.bottom() - 1.),
            ] {
                let screen = display.screen(p);
                assert_eq!(
                    installed.contains(screen, display),
                    frame.hit(display.point(screen)).is_some()
                );
            }
        }
        let anchor = frame
            .blobs
            .iter()
            .find(|b| b.id == BlobId::Anchor(Anchor::Primary))
            .unwrap()
            .contour;
        let expanded = frame
            .blobs
            .iter()
            .find(|b| b.id == BlobId::Expanded(Anchor::Primary))
            .unwrap()
            .contour;
        let x = display.screen(anchor.center).x;
        let start = display.screen(Point::new(0., anchor.rect().bottom())).y;
        let end = display.screen(Point::new(0., expanded.rect().y)).y;
        assert!(end - start >= 5);
        let mut inside = 0;
        for y in start..end {
            for x in x - 70..=x + 70 {
                let p = POINT { x, y };
                let hit = frame.hit(display.point(p)).is_some();
                inside += usize::from(hit);
                assert_eq!(
                    installed.contains(p, display),
                    hit,
                    "gap x={x}, y={y}, scale={scale}"
                );
            }
        }
        assert!(inside > 0);
    }
    Ok(())
}

fn mouse(app: &App, message: u32, p: Point) -> MSG {
    let pos = app.display.screen(p);
    let x = (pos.x - app.display.work.left) as u16;
    let y = (pos.y - app.display.work.top) as u16;
    MSG {
        hwnd: app.input_window.0,
        message,
        lParam: LPARAM(((u32::from(y) << 16) | u32::from(x)) as isize),
        ..Default::default()
    }
}

#[test]
fn pointer_messages_hit_the_right_activity_with_a_top_or_left_taskbar() -> Result<(), Error> {
    use island_core::arbiter::Owner;
    use windows::Win32::Graphics::Gdi::ScreenToClient;

    let _desktop = init_desktop()?;
    for (left, top) in [(0, 96), (120, 0)] {
        let mut app = App::new(true)?;
        // An off-origin monitor also distinguishes wheel screen coordinates from client coordinates.
        let rect = RECT {
            left: 90,
            top: 110,
            right: 1090,
            bottom: 810,
        };
        let work = RECT {
            left: rect.left + left,
            top: rect.top + top,
            ..rect
        };
        app.display = Display {
            rect,
            work,
            scale: 1.25,
            hz: 144,
        };
        app.input_window.position(work)?;
        let mut actual = RECT::default();
        // SAFETY: The test owns this popup and reads its physical screen bounds.
        unsafe { GetWindowRect(app.input_window.0, &mut actual)? };
        assert_eq!(actual, work);

        let mut now = Duration::ZERO;
        app.stage
            .handle(Input::Viewport(app.display.viewport()), now);
        for (id, priority) in [("first", 3), ("second", 2), ("third", 1)] {
            app.stage.handle(activity(id, priority), now);
        }
        settle(&mut app.stage, &mut now);
        let screen = |point: Point| POINT {
            x: rect.left + (point.x * 1.25).floor() as i32,
            y: rect.top + (point.y * 1.25).floor() as i32,
        };
        let pack =
            |p: POINT| LPARAM((u32::from(p.y as u16) << 16 | u32::from(p.x as u16)) as isize);
        let center = |app: &App, anchor| {
            let id = BlobId::Anchor(anchor);
            app.stage
                .frame()
                .blobs
                .iter()
                .find(|b| b.id == id)
                .unwrap()
                .contour
                .center
        };
        let owner = |name| Some(Owner::Activity(ActivityId::new("region", name)));
        assert_eq!(app.stage.arbiter().decision().primary, owner("first"));
        app.pointer_message(
            &MSG {
                hwnd: app.input_window.0,
                message: WM_MOUSEWHEEL,
                wParam: WPARAM(120 << 16),
                lParam: pack(screen(center(&app, Anchor::Primary))),
                ..Default::default()
            },
            now,
        )?;
        assert_eq!(app.stage.arbiter().decision().primary, owner("second"));

        settle(&mut app.stage, &mut now);
        let minimal = app
            .stage
            .arbiter()
            .decision()
            .minimal
            .clone()
            .expect("visible Minimal");
        let mut point = screen(center(&app, Anchor::Minimal));
        // SAFETY: Convert the absolute point using the actual HWND before delivering a client message.
        unsafe {
            ScreenToClient(app.input_window.0, &mut point).ok()?;
        }
        for message in [WM_LBUTTONDOWN, WM_LBUTTONUP] {
            app.pointer_message(
                &MSG {
                    hwnd: app.input_window.0,
                    message,
                    lParam: pack(point),
                    ..Default::default()
                },
                now,
            )?;
            assert_eq!(app.captured, message == WM_LBUTTONDOWN);
        }
        assert_eq!(
            app.stage.arbiter().decision().expanded,
            Some(Owner::Activity(minimal))
        );
    }
    Ok(())
}

#[test]
fn capture_holds_region_until_release_or_cancel_then_installs_detached_placement()
-> Result<(), Error> {
    let _desktop = init_desktop()?;
    for cancel in [None, Some(WM_CANCELMODE), Some(WM_CAPTURECHANGED)] {
        let mut app = App::new(true)?;
        let mut now = Duration::ZERO;
        app.stage.handle(activity("first", 1), now);
        settle(&mut app.stage, &mut now);
        app.draw(false)?;
        let before = OwnedRegion::from_window(&app.input_window);
        let start = app.stage.frame().blobs[0].contour.center;
        let landing = app.display.viewport().restore(Placement::clamped(0.3, 0.6));
        app.pointer_message(&mouse(&app, WM_LBUTTONDOWN, start), now)?;
        app.pointer_message(&mouse(&app, WM_MOUSEMOVE, landing), now)?;
        settle(&mut app.stage, &mut now);
        assert!(app.captured && app.stage.capturing());
        app.draw(false)?;
        let during = OwnedRegion::from_window(&app.input_window);
        // SAFETY: These two independent HRGN copies outlive the comparison.
        assert!(unsafe { EqualRgn(before.0, during.0) }.as_bool());
        if let Some(reason) = cancel {
            let mut forwarded = MSG::default();
            // SAFETY: Dispatch synchronously to our own HWND, then retrieve the
            // posted capture-loss notification from this same thread's queue.
            unsafe {
                SendMessageW(app.input_window.0, reason, Some(WPARAM(0)), Some(LPARAM(0)));
                assert!(
                    PeekMessageW(
                        &mut forwarded,
                        Some(app.input_window.0),
                        CANCEL_PRESS,
                        CANCEL_PRESS,
                        PM_REMOVE
                    )
                    .as_bool()
                );
            }
            assert_eq!(forwarded.wParam.0, reason as usize);
            app.pointer_message(&forwarded, now)?;
        } else {
            app.pointer_message(&mouse(&app, WM_LBUTTONUP, landing), now)?;
        }
        assert!(!app.captured && !app.stage.capturing());
        let placement = app
            .stage
            .drain_events()
            .find_map(|e| match e {
                StageEvent::Placement(id, Some(p)) if id == ActivityId::new("region", "first") => {
                    Some(p)
                }
                _ => None,
            })
            .expect("drag release reports Placement");
        assert!((placement.fx - 0.3).abs() < 0.01 && (placement.fy - 0.6).abs() < 0.01);
        settle(&mut app.stage, &mut now);
        app.draw(false)?;
        let after = OwnedRegion::from_window(&app.input_window);
        assert!(after.contains(app.display.screen(landing), app.display));
        assert!(!before.contains(app.display.screen(landing), app.display));
    }
    Ok(())
}

#[test]
fn render_and_input_window_bounds_styles_and_hidden_visibility() -> Result<(), Error> {
    let _desktop = init_desktop()?;
    let mut app = App::new(true)?;
    let mut now = Duration::ZERO;
    let base = WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
    for (window, expected, style) in [
        (
            &app.render_window,
            app.display.rect,
            base | WS_EX_LAYERED | WS_EX_TRANSPARENT,
        ),
        (&app.input_window, app.display.work, base),
    ] {
        let mut rect = RECT::default();
        // SAFETY: Observe styles and physical bounds of the test's own windows.
        unsafe {
            GetWindowRect(window.0, &mut rect)?;
            assert_eq!(
                GetWindowLongPtrW(window.0, GWL_EXSTYLE) as u32 & style.0,
                style.0
            );
            assert_eq!(
                SendMessageW(window.0, WM_MOUSEACTIVATE, None, None).0,
                MA_NOACTIVATE as isize
            );
        }
        assert_eq!(rect, expected);
    }
    for hidden in [false, true, false] {
        app.stage.handle(Input::Hidden(hidden), now);
        settle(&mut app.stage, &mut now);
        app.draw(false)?;
        // SAFETY: Query visibility of the HWND owned by the fixture.
        assert_eq!(
            unsafe { IsWindowVisible(app.render_window.0) }.as_bool(),
            !hidden
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires an interactive input window that can be covered and revealed"]
fn covered_window_releases_hover_and_rearms_leave_tracking() -> Result<(), Error> {
    let _desktop = init_desktop()?;
    let mut app = App::new(false)?;
    let mut now = Duration::ZERO;
    app.stage.handle(activity("first", 1), now);
    settle(&mut app.stage, &mut now);
    app.draw(false)?;
    let p = app.stage.frame().blobs[0].contour.center;
    let moved = mouse(&app, WM_MOUSEMOVE, p);
    app.pointer_message(&moved, now)?;
    assert!(app.tracking_leave && app.stage.next_deadline().is_some());
    let cover = Window::new(w!("Island occlusion"), WINDOW_EX_STYLE(0), app.display.rect)?;
    cover.visible(true);
    app.pointer_message(&moved, now)?;
    assert!(!app.tracking_leave && app.stage.next_deadline().is_none());
    drop(cover);
    app.pointer_message(&moved, now)?;
    assert!(app.tracking_leave);
    app.pointer_message(&mouse(&app, WM_MOUSELEAVE, p), now)?;
    assert!(!app.tracking_leave && app.stage.next_deadline().is_none());
    app.pointer_message(&mouse(&app, WM_LBUTTONDOWN, p), now)?;
    // SAFETY: Inspect capture on the same UI thread as the press.
    assert_eq!(unsafe { GetCapture() }, app.input_window.0);
    app.pointer_message(&mouse(&app, WM_LBUTTONUP, p), now)?;
    // SAFETY: Inspect capture after releasing this fixture's HWND.
    assert_ne!(unsafe { GetCapture() }, app.input_window.0);
    Ok(())
}

#[test]
fn work_area_change_keeps_the_renderer_and_moves_the_input_window() -> Result<(), Error> {
    let _desktop = init_desktop()?;
    let mut app = App::new(true)?;
    let real = app.display;
    let mut previous = real;
    previous.work.top += 32;
    app.display = previous;
    app.input_window.position(previous.work)?;
    let mut now = Duration::ZERO;
    app.stage.handle(Input::Viewport(previous.viewport()), now);
    settle(&mut app.stage, &mut now);
    app.draw(false)?;
    let presents = app.renderer.as_ref().unwrap().presents;
    assert!(presents > 0);
    app.environment(
        &MSG {
            wParam: WPARAM(WM_DISPLAYCHANGE as usize),
            ..Default::default()
        },
        now,
    )?;
    assert!(app.display == real);
    assert_eq!(app.renderer.as_ref().unwrap().presents, presents);
    let mut render = RECT::default();
    let mut input = RECT::default();
    // SAFETY: Both windows belong to this test throughout the work-area change.
    unsafe {
        GetWindowRect(app.render_window.0, &mut render)?;
        GetWindowRect(app.input_window.0, &mut input)?;
    }
    assert_eq!(render, real.rect);
    assert_eq!(input, real.work);
    Ok(())
}

#[test]
#[ignore = "requires two attached monitors"]
fn dpi_monitor_change_moves_full_monitor_render_and_work_area_input() -> Result<(), Error> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        // SAFETY: EnumDisplayMonitors invokes this callback synchronously with the
        // test's exclusive vector for the duration of the enumeration.
        unsafe {
            (*(data.0 as *mut Vec<HMONITOR>)).push(monitor);
        }
        true.into()
    }
    let _desktop = init_desktop()?;
    let mut monitors = Vec::<HMONITOR>::new();
    // SAFETY: The callback appends only to our vector before the call returns.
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
    assert!(monitors.len() >= 2);
    let mut now = Duration::ZERO;
    settle(&mut app.stage, &mut now);
    app.draw(false)?;
    let presents = app.renderer.as_ref().unwrap().presents;
    assert!(presents > 0);
    for monitor in monitors {
        let display = Display::on(monitor)?;
        app.environment(
            &MSG {
                wParam: WPARAM(WM_DPICHANGED as usize),
                lParam: LPARAM(monitor.0 as isize),
                ..Default::default()
            },
            now,
        )?;
        let mut render = RECT::default();
        let mut input = RECT::default();
        // SAFETY: Both windows belong to the current test thread.
        unsafe {
            GetWindowRect(app.render_window.0, &mut render)?;
            GetWindowRect(app.input_window.0, &mut input)?;
        }
        assert_eq!(render, display.rect);
        assert_eq!(input, display.work);
        assert!(app.display == display);
        assert_eq!(app.renderer.as_ref().unwrap().presents, presents);
    }
    Ok(())
}

#[test]
fn inaccessible_cursor_after_expanded_leave_preserves_the_collapse_deadline() -> Result<(), Error> {
    let _com = init_desktop()?;
    let mut app = App::new(true)?;
    let mut now = Duration::ZERO;
    app.stage.handle(activity("first", 1), now);
    settle(&mut app.stage, &mut now);
    let anchor = app.stage.frame().blobs[0].contour.center;
    app.stage.handle(Input::Down(anchor), now);
    app.stage.handle(Input::Up(anchor), now);
    settle(&mut app.stage, &mut now);
    let expanded = app
        .stage
        .frame()
        .blobs
        .iter()
        .find(|b| matches!(b.id, BlobId::Expanded(_)))
        .unwrap()
        .contour
        .center;
    app.pointer_message(&mouse(&app, WM_MOUSEMOVE, expanded), now)?;
    app.tracking_leave = true;
    app.pointer_message(&mouse(&app, WM_MOUSELEAVE, expanded), now)?;
    app.leave_cursor(now, Err(windows::core::Error::from(E_ACCESSDENIED)));
    assert!(!app.tracking_leave);
    let deadline = app.stage.next_deadline().expect("Leave armed collapse");
    app.stage.expire(deadline);
    assert!(app.stage.arbiter().decision().expanded.is_none());
    Ok(())
}

#[test]
fn hidden_empty_startup_waits_for_visible_content_before_creating_a_device() -> Result<(), Error> {
    let _com = init_desktop()?;
    let mut app = App::new(true)?;
    let mut now = Duration::ZERO;
    app.stage.handle(Input::Hidden(true), now);
    settle(&mut app.stage, &mut now);
    assert!(app.stage.frame().blobs.is_empty());
    app.draw(false)?;
    assert!(app.renderer.is_none());
    // SAFETY: The app retains this live render HWND through its Hidden state.
    assert!(!unsafe { IsWindowVisible(app.render_window.0) }.as_bool());
    app.stage.handle(Input::Hidden(false), now);
    app.advance(0., now)?;
    assert!(app.stage.frame().blobs.is_empty());
    app.draw(false)?;
    assert!(app.render_visible && !app.visible);
    settle(&mut app.stage, &mut now);
    app.draw(false)?;
    assert!(app.renderer.as_ref().unwrap().presents > 0);
    Ok(())
}

#[test]
fn repeated_device_loss_waits_for_a_future_deadline_and_resets_on_success() {
    let start = Instant::now();
    let frame = Duration::from_nanos(1_000_000_000 / 144);
    let mut retry = DeviceRetry::default();
    let mut now = start;
    let mut previous = Duration::ZERO;
    for _ in 0..10 {
        retry.fail(now, frame);
        let until = retry.deadline.expect("device retry has a wake deadline");
        assert!(until > now);
        let delay = until.duration_since(now);
        assert!(delay >= previous);
        previous = delay;
        now = until;
    }
    retry.reset();
    assert!(retry.deadline.is_none());
    retry.fail(now, frame);
    assert!(
        retry
            .deadline
            .is_some_and(|at| at > now && at < now + previous)
    );
}

#[test]
fn dpi_message_without_suggestion_and_disappearing_monitor_preserve_valid_geometry()
-> Result<(), Error> {
    let _com = init_desktop()?;
    let mut app = App::new(true)?;
    let mut notification = MSG::default();
    // SAFETY: We deliberately send WM_DPICHANGED without a suggested rectangle,
    // then collect the resulting monitor notification on the window's own thread.
    unsafe {
        SendMessageW(
            app.render_window.0,
            WM_DPICHANGED,
            Some(WPARAM(96 | (96 << 16))),
            Some(LPARAM(0)),
        );
        loop {
            assert!(
                PeekMessageW(
                    &mut notification,
                    Some(app.render_window.0),
                    ENVIRONMENT,
                    ENVIRONMENT,
                    PM_REMOVE
                )
                .as_bool()
            );
            if notification.wParam.0 == WM_DPICHANGED as usize {
                break;
            }
        }
    }
    let original = app.display;
    app.environment(&notification, Duration::ZERO)?;
    assert!(app.display == original);
    let mut former = original;
    former.work.left += 31;
    app.display = former;
    app.environment(
        &MSG {
            wParam: WPARAM(WM_DPICHANGED as usize),
            lParam: LPARAM(-2),
            ..Default::default()
        },
        Duration::ZERO,
    )?;
    assert!(
        app.display == former,
        "failed monitor lookup discarded the last working Display"
    );
    Ok(())
}

#[test]
fn advancing_a_collapse_deadline_synchronizes_the_expanded_hook() -> Result<(), Error> {
    let _com = init_desktop()?;
    let mut app = App::new(true)?;
    let mut now = Duration::ZERO;
    app.stage.handle(activity("first", 1), now);
    settle(&mut app.stage, &mut now);
    let p = app.stage.frame().blobs[0].contour.center;
    app.stage.handle(Input::Down(p), now);
    app.stage.handle(Input::Up(p), now);
    assert!(app.hook.is_none());
    app.advance(0., now)?;
    assert!(app.hook.is_some());
    settle(&mut app.stage, &mut now);
    let expanded = app
        .stage
        .frame()
        .blobs
        .iter()
        .find(|b| matches!(b.id, BlobId::Expanded(_)))
        .unwrap()
        .contour
        .center;
    app.stage.handle(Input::Move(expanded), now);
    app.stage.handle(Input::Leave, now);
    let until = app.stage.next_deadline().unwrap();
    app.advance((until - now).as_secs_f32(), until)?;
    assert!(app.stage.arbiter().decision().expanded.is_none());
    assert!(
        app.hook.is_none(),
        "the last advance must remove the hook before idle wait"
    );
    Ok(())
}
