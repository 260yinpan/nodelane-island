use super::*;
use windows::{
    Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC},
    core::BOOL,
};

#[test]
fn display_misses_require_adjacent_presents_and_forward_refresh_counts() {
    assert_eq!(extra_refreshes((7, 90), (8, 91)), Some(0));
    assert_eq!(extra_refreshes((7, 90), (8, 93)), Some(2));
    assert_eq!(extra_refreshes((7, 90), (7, 90)), None);
    assert_eq!(extra_refreshes((7, 90), (9, 93)), None);
    assert_eq!(extra_refreshes((7, 90), (8, 89)), None);
    assert_eq!(extra_refreshes((u32::MAX, u32::MAX), (0, 1)), Some(1));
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
