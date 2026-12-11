use crate::{
    DisplayCounts, Error, InputSender, Options, Stats, hook, mailbox,
    native::*,
    probe::{self, Sample},
    region::InputRegion,
    render::{Renderer, TextLayouts, device_loss},
};
use island_core::{
    Stage,
    stage::{Gesture, Input, StageEvent},
};
use std::{
    os::windows::io::{AsRawHandle, OwnedHandle},
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};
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
    hook: Option<hook::OutsideHook>,
    renderer: Option<Renderer>,
    _power: DisplayPower,
    render_window: Window,
    input_window: Window,
    display: Display,
    region: InputRegion,
    stage: Stage<TextLayouts>,
    layouts: TextLayouts,
    test: bool,
    visible: bool,
    render_visible: bool,
    redraw: bool,
    captured: Option<Gesture>,
    tracking_leave: bool,
    stats: Stats,
    burst: Option<(usize, u32)>,
    displayed: Option<(u32, u32)>,
}

impl App {
    fn new(test: bool) -> Result<Self, Error> {
        let display = Display::primary()?;
        let render_window = Window::new(
            w!("Island"),
            WS_EX_LAYERED | WS_EX_TRANSPARENT,
            display.rect,
        )?;
        let input_window = Window::new(w!("Island input"), WINDOW_EX_STYLE(0), display.work)?;
        let layouts = TextLayouts::new()?;
        let stage = Stage::new(
            display.viewport(),
            !test && reduced_motion()?,
            layouts.clone(),
        );
        let power = DisplayPower::subscribe(render_window.0)?;
        Ok(Self {
            hook: None,
            renderer: None,
            _power: power,
            render_window,
            input_window,
            display,
            region: InputRegion::default(),
            stage,
            layouts,
            test,
            visible: false,
            render_visible: false,
            redraw: true,
            captured: None,
            tracking_leave: false,
            stats: Stats::default(),
            burst: None,
            displayed: None,
        })
    }

    fn environment(&mut self, msg: &MSG, now: Duration) -> Result<(), Error> {
        let display = match msg.wParam.0 as u32 {
            WM_DPICHANGED => Display::on(HMONITOR(msg.lParam.0 as *mut _)),
            WM_DISPLAYCHANGE => Display::primary(),
            // SAFETY: The render HWND remains live during display changes.
            _ => Display::on(unsafe {
                MonitorFromWindow(self.render_window.0, MONITOR_DEFAULTTOPRIMARY)
            }),
        };
        let display = match display {
            Ok(d) => d,
            Err(error) => {
                tracing::warn!(%error, "display temporarily unavailable");
                return Ok(());
            }
        };
        if display != self.display {
            let old = self.display;
            if old.rect != display.rect {
                self.render_window.position(display.rect)?;
            }
            if old.work != display.work {
                self.input_window.position(display.work)?;
            }
            if old.scale != display.scale
                && let Some(renderer) = &mut self.renderer
            {
                renderer.set_scale(display.scale);
            }
            self.display = display;
            self.stage.handle(Input::Viewport(display.viewport()), now);
            if old.rect != display.rect || old.work != display.work || old.scale != display.scale {
                self.region = InputRegion::default();
                self.redraw = true;
            }
            self.burst = None;
            self.displayed = None;
        } else if msg.wParam.0 as u32 == WM_MOVE {
            let mut rect = RECT::default();
            // SAFETY: Read physical bounds of the live render HWND.
            unsafe {
                GetWindowRect(self.render_window.0, &mut rect)?;
            }
            if rect != display.rect {
                self.render_window.position(display.rect)?;
            }
        }
        if !self.test {
            match reduced_motion() {
                Ok(reduced) => self.stage.handle(Input::ReducedMotion(reduced), now),
                Err(error) => tracing::warn!(%error, "animation setting temporarily unavailable"),
            }
        }
        Ok(())
    }

    fn messages(
        &mut self,
        rx: &Receiver<Input>,
        start: Instant,
        events: &mut impl FnMut(StageEvent),
    ) -> Result<bool, Error> {
        for input in rx.try_iter() {
            self.stage.handle(input, start.elapsed());
        }
        let mut msg = MSG::default();
        // SAFETY: PeekMessage initializes the MSG and dispatch is on its owning thread.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_QUIT {
                return Ok(false);
            }
            if msg.hwnd == self.render_window.0 {
                if msg.message == ENVIRONMENT
                    && let Err(error) = self.environment(&msg, start.elapsed())
                {
                    tracing::warn!(%error, "display transition deferred");
                }
                if msg.message == CHECK_DEVICE
                    && self
                        .renderer
                        .as_ref()
                        .is_some_and(|r| !r.is_valid().unwrap_or(false))
                {
                    self.discard_renderer();
                }
            }
            if msg.hwnd == self.input_window.0 {
                self.pointer_message(&msg, start.elapsed())?;
            }
            // SAFETY: MSG came from this thread's queue.
            unsafe {
                DispatchMessageW(&msg);
            }
        }
        self.stage.expire(start.elapsed());
        self.stage.drain_events().for_each(events);
        self.sync_hook()?;
        Ok(true)
    }

    fn discard_renderer(&mut self) {
        self.renderer = None;
        self.burst = None;
        self.displayed = None;
        self.redraw = true;
    }

    fn sync_hook(&mut self) -> Result<(), Error> {
        let expanded = self.stage.arbiter().decision().expanded.is_some();
        if expanded && self.hook.is_none() {
            self.hook = Some(hook::OutsideHook::start(self.input_window.0)?);
        }
        if !expanded {
            self.hook = None;
        }
        Ok(())
    }

    fn pointer_message(&mut self, msg: &MSG, now: Duration) -> Result<(), Error> {
        let was_captured = self.captured.is_some();
        let hwnd = self.input_window.0;
        let lp = msg.lParam.0;
        let mut point = POINT {
            x: lp as i16 as i32,
            y: (lp >> 16) as i16 as i32,
        };
        let input = match msg.message {
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP => {
                // SAFETY: These messages carry signed client coordinates.
                unsafe {
                    ClientToScreen(hwnd, &mut point).ok()?;
                }
                let p = self.display.point(point);
                match msg.message {
                    WM_MOUSEMOVE => {
                        if !self.test && self.captured.is_none() {
                            // SAFETY: Ignore stale move messages after occlusion.
                            if unsafe { WindowFromPoint(point) } != hwnd {
                                self.tracking_leave = false;
                                self.stage.handle(Input::Leave, now);
                                return Ok(());
                            }
                            if !self.tracking_leave {
                                let mut track = TRACKMOUSEEVENT {
                                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                                    dwFlags: TME_LEAVE,
                                    hwndTrack: hwnd,
                                    ..Default::default()
                                };
                                // SAFETY: Request a single leave message for the live input window.
                                unsafe {
                                    TrackMouseEvent(&mut track)?;
                                }
                                self.tracking_leave = true;
                            }
                        }
                        Input::Move(p)
                    }
                    WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                        if self.captured.is_some() {
                            return Ok(());
                        }
                        // SAFETY: GetKeyState reads the Alt state for this queued mouse message.
                        let alt = unsafe { GetKeyState(i32::from(VK_MENU.0)) } < 0;
                        let gesture = if msg.message == WM_RBUTTONDOWN {
                            Gesture::Right
                        } else if alt {
                            Gesture::AltLeft
                        } else {
                            Gesture::Left
                        };
                        if self.stage.hit_test(p).is_some() {
                            if !self.test {
                                // SAFETY: Capture only an accepted press, on its own UI thread.
                                unsafe {
                                    SetCapture(hwnd);
                                }
                            }
                            self.captured = Some(gesture);
                        }
                        Input::Down(p, gesture)
                    }
                    _ => {
                        if !matches!(
                            (self.captured, msg.message),
                            (Some(Gesture::Left | Gesture::AltLeft), WM_LBUTTONUP)
                                | (Some(Gesture::Right), WM_RBUTTONUP)
                        ) {
                            return Ok(());
                        }
                        self.release_capture()?;
                        Input::Up(p)
                    }
                }
            }
            WM_MOUSELEAVE => {
                self.tracking_leave = false;
                Input::Leave
            }
            WM_MOUSEWHEEL => Input::Wheel {
                point: self.display.point(point),
                delta: (msg.wParam.0 >> 16) as i16 as i32,
            },
            CANCEL_PRESS => {
                // Ignore the acknowledgment of our own ReleaseCapture, or an old
                // loss already followed by a new capture on this HWND.
                if self.captured.is_none() {
                    return Ok(());
                }
                // SAFETY: GetCapture queries this UI thread's capture owner.
                if msg.wParam.0 == WM_CAPTURECHANGED as usize && unsafe { GetCapture() } == hwnd {
                    return Ok(());
                }
                self.release_capture()?;
                Input::CaptureLost
            }
            hook::MOVE if !self.test => {
                let Some(p) = self.hook.as_ref().and_then(|h| h.take_move(msg)) else {
                    return Ok(());
                };
                Input::Move(self.display.point(p))
            }
            hook::DOWN if !self.test => {
                let Some(p) = self.hook.as_ref().and_then(|h| h.take_down(msg)) else {
                    return Ok(());
                };
                if self.stage.hit_test(self.display.point(p)).is_some() {
                    return Ok(());
                }
                Input::OutsideDown
            }
            probe::OUTSIDE_DOWN if self.test => Input::OutsideDown,
            probe::WORK_WIDTH if self.test => {
                let mut v = self.display.viewport();
                if msg.wParam.0 > 0 {
                    let width = (msg.wParam.0 as f32).min(v.work.width);
                    v.work.x += (v.work.width - width) * 0.5;
                    v.work.width = width;
                }
                Input::Viewport(v)
            }
            probe::REDUCED_MOTION if self.test => Input::ReducedMotion(msg.wParam.0 != 0),
            _ => return Ok(()),
        };
        self.stage.handle(input, now);
        if was_captured && self.captured.is_none() {
            self.region
                .update(&self.input_window, self.display, self.stage.frame())?;
        }
        if msg.message == WM_MOUSELEAVE
            && !self.test
            && self.stage.arbiter().decision().expanded.is_some()
        {
            let mut cursor = POINT::default();
            // SAFETY: GetCursorPos writes the current screen point. Preserve the
            // expanded leave margin even if the hook move preceded WM_MOUSELEAVE.
            let position = unsafe { GetCursorPos(&mut cursor) }.map(|()| cursor);
            self.leave_cursor(now, position);
        }
        Ok(())
    }

    fn leave_cursor(&mut self, now: Duration, cursor: windows::core::Result<POINT>) {
        if let Ok(point) = cursor {
            let p = self.display.point(point);
            if self.stage.hit_test(p).is_none() {
                self.stage.handle(Input::Move(p), now);
            }
        }
    }

    fn advance(&mut self, dt: f32, now: Duration) -> Result<bool, Error> {
        let changed = self.stage.advance(dt, now);
        self.sync_hook()?;
        Ok(changed)
    }

    fn release_capture(&mut self) -> Result<(), Error> {
        self.captured = None;
        // SAFETY: Do not release another window's capture.
        unsafe {
            if GetCapture() == self.input_window.0 {
                ReleaseCapture()?;
            }
        }
        Ok(())
    }

    fn revealing(&self) -> bool {
        let arbiter = self.stage.arbiter();
        !self.stage.is_settled() && (!arbiter.hidden() || arbiter.decision().expanded.is_some())
    }

    fn draw(&mut self, overlay: bool) -> Result<(), Error> {
        let _span = tracing::trace_span!("frame").entered();

        let has_blobs = !self.stage.frame().blobs.is_empty();
        let show = has_blobs || self.visible && !self.stage.is_settled();
        let show_render = show || self.revealing();
        let reveal = show && !self.visible;
        if show_render && !self.render_visible {
            self.render_window.visible(true);
            self.render_visible = true;
        }
        if self.renderer.is_none() && has_blobs {
            self.renderer = Some(Renderer::new(
                self.render_window.0,
                self.display.scale,
                self.layouts.clone(),
                self.test,
            )?);
        }
        if let Some(renderer) = &mut self.renderer {
            renderer.draw(&self.stage, overlay.then_some(&self.stats))?;
        }
        if self.captured.is_none() {
            self.region
                .update(&self.input_window, self.display, self.stage.frame())?;
        }
        if reveal && !self.test {
            self.input_window.visible(true);
        }
        if !show && self.visible {
            self.release_capture()?;
            self.input_window.visible(false);
        }
        if !show_render && self.render_visible {
            self.render_window.visible(false);
            self.render_visible = false;
        }
        self.visible = show;
        self.redraw = false;
        if has_blobs {
            self.stats.frame += 1;
        }
        Ok(())
    }

    fn sample_display(&mut self) {
        let Some(r) = &self.renderer else { return };
        let Some((chain, submitted)) = r.submitted().ok().flatten() else {
            self.burst = None;
            self.displayed = None;
            return;
        };
        if self.burst.is_none_or(|(i, _)| i != chain) {
            self.burst = Some((chain, submitted));
            self.displayed = None;
        }
        let (_, start) = self.burst.expect("current burst has a swap chain");
        match r.statistics() {
            Ok(Some((_, s))) if (1..1 << 31).contains(&s.PresentCount.wrapping_sub(start)) => {
                let current = (s.PresentCount, s.PresentRefreshCount);
                if let Some(previous) = self.displayed.replace(current) {
                    record_display(&mut self.stats.displayed, previous, current);
                }
            }
            Err(e) => {
                self.displayed = None;
                if e.code() != DXGI_ERROR_FRAME_STATISTICS_DISJOINT {
                    self.stats.displayed = None;
                }
            }
            _ => {}
        }
    }
}

fn record_display(
    total: &mut Option<DisplayCounts>,
    (last_id, last_refresh): (u32, u32),
    (id, refresh): (u32, u32),
) {
    let p = id.wrapping_sub(last_id);
    let r = refresh.wrapping_sub(last_refresh);
    if (p == 0 && r == 0) || p >= 1 << 31 || r >= 1 << 31 {
        return;
    }
    let total = total.get_or_insert_default();
    total.presents += u64::from(p);
    total.refreshes += u64::from(r);
    total.misses += u64::from(r.saturating_sub(p));
    total.skipped += u64::from(p.saturating_sub(r));
}

#[derive(Default)]
struct DeviceRetry {
    deadline: Option<Instant>,
    delay: Duration,
}

impl DeviceRetry {
    fn fail(&mut self, now: Instant, frame_interval: Duration) {
        self.delay = (self.delay * 2)
            .max(frame_interval)
            .min(Duration::from_secs(1));
        self.deadline = Some(now + self.delay);
    }
    fn reset(&mut self) {
        *self = Self::default();
    }
}

fn wait(wake: &OwnedHandle, timeout: Option<Duration>) -> Result<(), Error> {
    let ms = timeout.map_or(INFINITE, |d| {
        d.as_nanos()
            .div_ceil(1_000_000)
            .min(u128::from(INFINITE - 1)) as u32
    });
    // SAFETY: The shared event stays live across this wait. A producer sets it
    // after enqueueing input, so entering the idle wait cannot lose a snapshot.
    if unsafe {
        MsgWaitForMultipleObjectsEx(
            Some(&[HANDLE(wake.as_raw_handle())]),
            ms,
            QS_ALLINPUT,
            MWMO_INPUTAVAILABLE,
        )
    } == WAIT_FAILED
    {
        return Err(windows::core::Error::from_thread().into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;

pub fn run<F: FnMut(StageEvent)>(
    options: Options<'_>,
    connect: impl FnOnce(InputSender) -> Result<F, Error>,
) -> Result<(), Error> {
    let _desktop = init_desktop()?;
    let mut probe = options.probe;
    let mut app = App::new(probe.is_some())?;
    let (out, receiver, wake) = mailbox::channel()?;
    let mut events = connect(out)?;
    // On every exit unblock producers before the event sink joins its workers.
    let rx = receiver;
    let start = Instant::now();
    let mut previous = None;
    let mut offscreen = false;
    let mut retry = DeviceRetry::default();
    loop {
        if !app.messages(&rx, start, &mut events)? {
            break;
        }
        if app.stage.frame().blobs.is_empty() && app.stage.is_settled() {
            retry.reset();
        } else if let Some(deadline) = retry.deadline
            && let Some(delay) = deadline.checked_duration_since(Instant::now())
        {
            wait(&wake, Some(delay))?;
            continue;
        }
        let has_blobs = !app.stage.frame().blobs.is_empty();
        if !app.render_visible && (has_blobs || app.revealing()) {
            app.render_window.visible(true);
            app.render_visible = true;
        }
        if !app.stage.is_settled() || (app.renderer.is_none() || app.redraw) && has_blobs {
            // SAFETY: Wait only while an animation or device rebuild is active.
            let status = unsafe { DCompositionWaitForCompositorClock(None, INFINITE) };
            if status == STATUS_GRAPHICS_PRESENT_OCCLUDED.0 as u32 {
                if probe.is_some() {
                    if !offscreen {
                        println!("capture clock: compositor occluded; paced GPU readback");
                        offscreen = true;
                    }
                    std::thread::sleep(Duration::from_secs_f64(1. / f64::from(app.display.hz)));
                } else {
                    previous = None;
                    wait(
                        &wake,
                        app.stage
                            .next_deadline()
                            .map(|t| t.saturating_sub(start.elapsed())),
                    )?;
                    continue;
                }
            } else if status == WAIT_FAILED.0 {
                return Err(windows::core::Error::from_thread().into());
            } else if status != 0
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
            if !app.messages(&rx, start, &mut events)? {
                break;
            }
        }
        let now = Instant::now();
        let elapsed = previous.map_or(Duration::ZERO, |last| now.duration_since(last));
        let moving = !app.stage.is_settled();
        if moving && (options.stats || probe.is_some()) {
            app.sample_display();
        }
        if moving && !elapsed.is_zero() {
            let dt = elapsed.as_secs_f32();
            app.stats.interval_ms = dt * 1000.;
            app.stats.fps = 1. / dt;
            app.stats.ticks += 1;
            app.stats.active_time += elapsed;
            app.stats.dropped += (dt * app.display.hz as f32).round().max(1.) as u64 - 1;
        }
        let changed = app.advance(elapsed.as_secs_f32(), start.elapsed())?;
        app.stage.drain_events().for_each(&mut events);
        if changed || app.redraw || app.renderer.is_none() && !app.stage.frame().blobs.is_empty() {
            match app.draw(options.stats) {
                Err(Error::Windows(e)) if device_loss(&e) => {
                    app.discard_renderer();
                    retry.fail(
                        Instant::now(),
                        Duration::from_secs_f64(1. / f64::from(app.display.hz)),
                    );
                    continue;
                }
                Ok(()) => retry.reset(),
                Err(e) => return Err(e),
            }
        }
        if let Some(p) = &mut probe
            && p.observe(Sample {
                stage: &app.stage,
                renderer: app.renderer.as_ref(),
                display: app.display,
                input: app.input_window.0,
                stats: &app.stats,
                now: start.elapsed(),
            })?
        {
            break;
        }
        previous = Some(now);
        if app.stage.is_settled() {
            previous = None;
            app.burst = None;
            app.displayed = None;
            let deadline = app
                .stage
                .next_deadline()
                .into_iter()
                .chain(probe.as_ref().and_then(|p| p.deadline()))
                .min();
            wait(&wake, deadline.map(|t| t.saturating_sub(start.elapsed())))?;
        }
    }
    drop(rx);
    drop(app);
    drop(events);
    Ok(())
}
