use crate::{Error, Options, Scene, Stats, hook, native::*, render::Renderer, smoke::Probe};
use island_core::{Island, Presentation, TOP_MARGIN};
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            DirectComposition::DCompositionWaitForCompositorClock,
            Dxgi::*,
            Gdi::{ClientToScreen, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromWindow},
        },
        System::Threading::INFINITE,
        UI::{Controls::WM_MOUSELEAVE, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::w,
};

pub(crate) const CANCEL_PRESS: u32 = WM_APP + 4;

struct App {
    // Drop the hook and DComp target before their HWNDs.
    hook: Option<hook::OutsideHook>,
    renderer: Option<Renderer>,
    _power: DisplayPower,
    render_window: Window,
    input_window: Window,
    region: InputRegion,
    display: Display,
    island: Island,
    scene: Scene,
    dirty: bool,
    test: bool,
    stats: Stats,
    displayed: Option<(u32, u32)>,
    burst_start: Option<u32>,
}

impl App {
    fn new(test: bool) -> Result<Self, Error> {
        let display = Display::primary()?;
        let render_window = Window::new(
            w!("Island"),
            WS_EX_LAYERED | WS_EX_TRANSPARENT,
            display.rect,
        )?;
        let input_window = Window::new(w!("Island input"), WINDOW_EX_STYLE(0), display.rect)?;
        let renderer = Renderer::new(render_window.0, display.width(), display.height())?;
        let power = DisplayPower::subscribe(render_window.0)?;
        let island = Island::new(display.monitor_width, !test && reduced_motion()?);
        let scene = display.scene(island.blob(), true);
        let mut region = InputRegion::new(display);
        region.update(&input_window, display, &scene)?;
        render_window.show()?;
        if !test {
            input_window.show()?;
        }
        Ok(Self {
            hook: None,
            renderer: Some(renderer),
            render_window,
            input_window,
            region,
            display,
            island,
            scene,
            _power: power,
            dirty: true,
            test,
            stats: Stats::default(),
            displayed: None,
            burst_start: None,
        })
    }

    fn invalidate_device(&mut self) {
        self.renderer = None;
        self.displayed = None;
        self.stats.displayed_misses = None;
        self.burst_start = None;
        self.dirty = true;
    }

    fn environment(&mut self, msg: &MSG) -> Result<(), Error> {
        let display = match msg.wParam.0 as u32 {
            WM_DPICHANGED => {
                Display::on(HMONITOR(msg.lParam.0 as *mut _)).or_else(|_| Display::primary())?
            }
            WM_DISPLAYCHANGE => Display::primary()?,
            // SAFETY: The render HWND remains live during display and work-area changes.
            _ => Display::on(unsafe {
                MonitorFromWindow(self.render_window.0, MONITOR_DEFAULTTOPRIMARY)
            })?,
        };
        if display != self.display {
            self.render_window.position(display.rect)?;
            self.island.set_monitor_width(display.monitor_width);
            self.display = display;
            self.region = InputRegion::new(display);
            self.scene = display.scene(self.island.blob(), self.island.is_settled());
            self.region
                .update(&self.input_window, display, &self.scene)?;
            self.invalidate_device();
        } else if msg.wParam.0 as u32 == WM_MOVE {
            let mut actual = RECT::default();
            // SAFETY: Re-anchor the live render HWND when the shell moves it on the same monitor.
            unsafe {
                GetWindowRect(self.render_window.0, &mut actual)?;
            }
            if actual != display.rect {
                self.render_window.position(display.rect)?;
            }
        }
        if !self.test {
            let before = self.island.blob();
            self.island.set_reduced_motion(reduced_motion()?);
            self.dirty |= before != self.island.blob();
        }
        Ok(())
    }

    fn messages(&mut self, start: Instant) -> Result<bool, Error> {
        let mut msg = MSG::default();
        // SAFETY: PeekMessage initializes msg on success and dispatch is on its owning thread.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_QUIT {
                return Ok(false);
            }
            if msg.message == ENVIRONMENT && msg.hwnd == self.render_window.0 {
                self.environment(&msg)?;
            }
            if msg.message == CHECK_DEVICE
                && msg.hwnd == self.render_window.0
                && self
                    .renderer
                    .as_ref()
                    .is_some_and(|r| !r.is_valid().unwrap_or(false))
            {
                self.invalidate_device();
            }
            if msg.hwnd == self.input_window.0 {
                self.pointer_message(&msg, start.elapsed())?;
            }
            // SAFETY: msg is a live message retrieved from this thread's queue.
            unsafe {
                DispatchMessageW(&msg);
            }
        }
        Ok(true)
    }

    fn pointer_message(&mut self, msg: &MSG, now: Duration) -> Result<(), Error> {
        let hwnd = self.input_window.0;
        let point = match msg.message {
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
                let l = msg.lParam.0;
                let mut p = POINT {
                    x: l as i16 as i32,
                    y: (l >> 16) as i16 as i32,
                };
                // SAFETY: These three messages carry signed input-window client coordinates.
                unsafe {
                    ClientToScreen(hwnd, &mut p).ok()?;
                }
                p
            }
            WM_MOUSELEAVE => {
                let mut p = POINT::default();
                // SAFETY: The cursor is sampled only in response to the leave notification.
                if unsafe { GetCursorPos(&mut p) }.is_err() {
                    self.island.pointer_move(f32::INFINITY, f32::INFINITY, now);
                    return Ok(());
                }
                p
            }
            hook::MOVE | hook::DOWN
                if self.island.presentation() == Presentation::Expanded
                    && (!self.test || super::smoke::from_probe(msg)) =>
            {
                POINT {
                    x: msg.wParam.0 as i32,
                    y: msg.lParam.0 as i32,
                }
            }
            CANCEL_PRESS => {
                self.island.cancel_press();
                return Ok(());
            }
            _ => return Ok(()),
        };
        let (x, y) = self.display.point(point, &self.scene);
        match msg.message {
            WM_MOUSEMOVE => {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    ..Default::default()
                };
                if !self.test {
                    // SAFETY: Register leave tracking only for a visible interactive HWND.
                    unsafe {
                        TrackMouseEvent(&mut track)?;
                    }
                }
                if msg.wParam.0 & 1 == 0 {
                    self.island.cancel_press();
                }
                self.island.pointer_move(x, y, now);
            }
            WM_MOUSELEAVE | hook::MOVE => self.island.pointer_move(x, y, now),
            WM_LBUTTONDOWN => {
                self.island.pointer_down(x, y);
                if !self.test {
                    // SAFETY: The visible HWND receiving this real press belongs to this thread.
                    unsafe {
                        SetCapture(hwnd);
                    }
                }
            }
            WM_LBUTTONUP => {
                self.island.pointer_up(x, y, now);
                // SAFETY: Never release capture owned by a different window.
                unsafe {
                    if GetCapture() == hwnd {
                        ReleaseCapture()?;
                    }
                }
            }
            hook::DOWN => {
                let blob = self.island.blob();
                if blob.sdf_distance(x, y - TOP_MARGIN - blob.height * 0.5) > 0.0 {
                    self.island.outside_down();
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn synchronize_hook(&mut self) -> Result<(), Error> {
        match (self.island.presentation(), self.hook.is_some()) {
            (Presentation::Expanded, false) => {
                self.hook = Some(hook::OutsideHook::start(self.input_window.0)?)
            }
            (Presentation::Compact, true) => self.hook = None,
            _ => {}
        }
        Ok(())
    }

    fn sample_display(&mut self, first_tick: bool) {
        let Some(renderer) = &self.renderer else {
            return;
        };
        if first_tick {
            self.displayed = None;
            self.burst_start = renderer.submitted().ok();
        }
        let Some(start) = self.burst_start else {
            self.stats.displayed_misses = None;
            return;
        };
        match renderer.frame_statistics() {
            Ok(Some(s)) if (1..1 << 31).contains(&s.PresentCount.wrapping_sub(start)) => {
                let sample = (s.PresentCount, s.PresentRefreshCount);
                if let Some(previous) = self.displayed.replace(sample)
                    && let Some(misses) = extra_refreshes(previous, sample)
                {
                    *self.stats.displayed_misses.get_or_insert(0) += u64::from(misses);
                }
            }
            Err(error) => {
                self.displayed = None;
                if error.code() != DXGI_ERROR_FRAME_STATISTICS_DISJOINT {
                    self.stats.displayed_misses = None;
                }
            }
            _ => {}
        }
    }

    fn draw(&mut self, overlay: bool, capture: bool) -> Result<Option<crate::Pixels>, Error> {
        let _span = tracing::trace_span!("frame").entered();
        let scene = self
            .display
            .scene(self.island.blob(), self.island.is_settled());
        if self.dirty || scene != self.scene {
            self.region
                .update(&self.input_window, self.display, &scene)?;
        }
        self.scene = scene;
        let renderer = match &mut self.renderer {
            Some(renderer) => renderer,
            slot @ None => slot.insert(Renderer::new(
                self.render_window.0,
                self.display.width(),
                self.display.height(),
            )?),
        };
        self.stats.frame += 1;
        let pixels = renderer
            .draw(&self.scene, overlay.then_some(&self.stats), capture)
            .inspect_err(|_| self.stats.frame -= 1)?;
        self.dirty = false;
        Ok(pixels)
    }
}

// Skipped present IDs give no timing for the intermediate frames. Count only proven
// extra refreshes, allowing for the hardware's two wrapping 32-bit counters.
fn extra_refreshes((last_id, last_refresh): (u32, u32), (id, refresh): (u32, u32)) -> Option<u32> {
    let elapsed = refresh.wrapping_sub(last_refresh);
    (id.wrapping_sub(last_id) == 1 && elapsed < 1 << 31).then(|| elapsed.saturating_sub(1))
}

fn wait_for_messages(timeout: Option<Duration>) -> Result<(), Error> {
    let ms = timeout.map_or(INFINITE, |d| {
        d.as_nanos()
            .div_ceil(1_000_000)
            .min(u128::from(INFINITE - 1)) as u32
    });
    // SAFETY: There are no external handles. MWMO_INPUTAVAILABLE also observes already queued input.
    if unsafe { MsgWaitForMultipleObjectsEx(None, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE) }
        == WAIT_FAILED
    {
        return Err(windows::core::Error::from_thread().into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;

pub fn run(options: Options) -> Result<(), Error> {
    let _desktop = init_desktop()?;
    let mut probe = options.smoke.map(Probe::new);
    let mut app = App::new(probe.is_some())?;
    let start = Instant::now();
    let mut last_tick = None;
    loop {
        if !app.messages(start)? {
            break;
        }
        app.island.expire(start.elapsed());
        app.synchronize_hook()?;
        let moving = !app.island.is_settled();
        if moving || app.renderer.is_none() {
            let previous = last_tick.unwrap_or_else(Instant::now);
            // SAFETY: The Win11 compositor clock paces active springs; no kernel handles are passed.
            let status = unsafe { DCompositionWaitForCompositorClock(None, INFINITE) };
            if status == STATUS_GRAPHICS_PRESENT_OCCLUDED.0 as u32 {
                if probe.is_some() {
                    return Err(Error::Check("display is off during desktop smoke test"));
                }
                wait_for_messages(None)?;
                last_tick = None;
                continue;
            }
            if status == WAIT_FAILED.0 {
                return Err(windows::core::Error::from_thread().into());
            }
            if status != 0
                && !matches!(
                    NTSTATUS(status as i32),
                    STATUS_GRAPHICS_PRESENT_UNOCCLUDED | STATUS_GRAPHICS_PRESENT_MODE_CHANGED
                )
            {
                return Err(windows::core::Error::from_hresult(
                    NTSTATUS(status as i32).to_hresult(),
                )
                .into());
            }
            let now = Instant::now();
            let dt = now.duration_since(previous).as_secs_f32();
            if options.stats || probe.is_some() {
                app.sample_display(last_tick.is_none());
            }
            if last_tick.is_some() && dt > 0.0 {
                app.stats.interval_ms = dt * 1000.0;
                app.stats.fps = 1.0 / dt;
                app.stats.dropped += (dt * app.display.hz as f32).round().max(1.0) as u64 - 1;
            }
            app.island.advance(dt);
            last_tick = Some(now);
        } else {
            last_tick = None;
        }
        if moving || app.dirty {
            let settled = app.island.is_settled() && app.island.next_deadline().is_none();
            let capture = settled && probe.as_ref().is_some_and(Probe::captures);
            let overlay = options.stats || probe.as_ref().is_some_and(Probe::expanded_stats);
            let pixels = match app.draw(overlay, capture) {
                Err(Error::Windows(e))
                    if matches!(
                        e.code(),
                        DXGI_ERROR_DEVICE_REMOVED
                            | DXGI_ERROR_DEVICE_RESET
                            | D2DERR_RECREATE_TARGET
                            | DXGI_ERROR_NOT_CURRENTLY_AVAILABLE
                    ) =>
                {
                    // Retry on the next compositor signal; the old device owns no scene state.
                    app.invalidate_device();
                    continue;
                }
                result => result?,
            };
            if capture && let Some(probe) = &mut probe {
                match app
                    .renderer
                    .as_ref()
                    .expect("rendered current frame")
                    .frame_statistics()
                {
                    Ok(Some(s)) => println!(
                        "DXGI displayed_present={} present_vblank={}",
                        s.PresentCount, s.PresentRefreshCount
                    ),
                    Ok(None) | Err(_) => println!("DXGI display sample unavailable"),
                }
                probe.frame(
                    pixels.ok_or(Error::Check("renderer omitted requested frame"))?,
                    &app.scene,
                    &app.island,
                    app.input_window.0,
                    &app.stats,
                    start.elapsed(),
                )?;
                last_tick = None;
                continue;
            }
        }
        if app.island.is_settled() {
            last_tick = None;
            if let Some(probe) = &mut probe
                && probe.finished(app.stats.frame, start.elapsed())?
            {
                break;
            }
            let deadline = app
                .island
                .next_deadline()
                .into_iter()
                .chain(probe.as_ref().and_then(Probe::deadline))
                .min();
            wait_for_messages(deadline.map(|t| t.saturating_sub(start.elapsed())))?;
        }
    }
    drop(app);
    if let Some(probe) = probe {
        probe.export()?;
    }
    Ok(())
}
