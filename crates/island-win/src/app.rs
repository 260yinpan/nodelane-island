use crate::{
    DisplayCounts, Error, InputSender, Options, Stats, fullscreen, hook, mailbox, monitor,
    native::*,
    probe::{self, Sample},
    region::InputRegion,
    render::{Renderer, TextLayouts, device_loss},
};
use island_core::{
    MonitorPolicy, Stage,
    arbiter::Owner,
    scene::{BlobId, Frame},
    stage::{Gesture, Input, StageEvent},
};
use std::{
    os::windows::io::{AsRawHandle, OwnedHandle},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            DirectComposition::DCompositionWaitForCompositorClock,
            Dxgi::*,
            Gdi::{ClientToScreen, HMONITOR},
        },
        System::Threading::INFINITE,
        UI::{Controls::WM_MOUSELEAVE, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::w,
};

pub(crate) const CANCEL_PRESS: u32 = WM_APP + 4;
const CURSOR_RECHECK: Duration = Duration::from_millis(50);

fn cursor_position() -> Option<POINT> {
    #[cfg(test)]
    if let Some(sample) = tests::cursor_override() {
        return sample;
    }
    let mut point = POINT::default();
    // SAFETY: USER32 writes a screen point when this thread can read the input desktop.
    unsafe { GetCursorPos(&mut point) }.ok().map(|()| point)
}

struct App {
    fullscreen: Option<fullscreen::FullscreenMonitor>,
    hook: Option<hook::OutsideHook>,
    tracker: monitor::Tracker,
    renderer: Option<Renderer>,
    _power: DisplayPower,
    render_window: Window,
    input_window: Window,
    target: HMONITOR,
    display: Display,
    region: InputRegion,
    stage: Stage<TextLayouts>,
    layouts: TextLayouts,
    test: bool,
    windows_visible: bool,
    redraw: bool,
    captured: Option<Gesture>,
    tracking_leave: bool,
    cursor_checked: Duration,
    stats: Stats,
    burst: Option<(usize, u32)>,
    displayed: Option<(u32, u32)>,
}

impl App {
    fn new(test: bool) -> Result<Self, Error> {
        let target = primary_monitor();
        let display = Display::on(target)?;
        let render_window = Window::new(
            w!("Island"),
            WS_EX_LAYERED | WS_EX_TRANSPARENT,
            display.rect,
        )?;
        let input_window = Window::new(w!("Island input"), WINDOW_EX_STYLE(0), display.work)?;
        let layouts = TextLayouts::new()?;
        let mut stage = Stage::new(
            display.viewport(),
            !test && reduced_motion()?,
            layouts.clone(),
        );
        if !test {
            stage.handle(Input::HighContrast(high_contrast()?), Duration::ZERO);
        }
        let power = DisplayPower::subscribe(render_window.0)?;
        Ok(Self {
            fullscreen: None,
            hook: None,
            tracker: monitor::Tracker::default(),
            renderer: None,
            _power: power,
            render_window,
            input_window,
            target,
            display,
            region: InputRegion::default(),
            stage,
            layouts,
            test,
            windows_visible: false,
            redraw: true,
            captured: None,
            tracking_leave: false,
            cursor_checked: Duration::ZERO,
            stats: Stats::default(),
            burst: None,
            displayed: None,
        })
    }

    fn apply_display(
        &mut self,
        target: HMONITOR,
        display: Display,
        now: Duration,
    ) -> Result<(), Error> {
        let moved = target != self.target;
        let old = self.display;
        if !moved && old == display {
            return Ok(());
        }
        // Hot-unplug can force a move during a drag. The Stage settles it in the old viewport.
        if moved && self.captured.is_some() {
            self.release_capture()?;
        }
        if moved && let Some(renderer) = &mut self.renderer {
            self.redraw = true;
            if let Err(error) = renderer.detach_visuals() {
                tracing::warn!(%error, "rebuilding composition after a monitor change");
                self.discard_renderer();
            }
        }
        if moved || old.rect != display.rect {
            self.render_window.position(display.rect)?;
        }
        if moved || old.work != display.work {
            self.input_window.position(display.work)?;
        }
        if old.scale != display.scale
            && let Some(renderer) = &mut self.renderer
        {
            renderer.set_scale(display.scale);
        }
        self.target = target;
        self.display = display;
        if moved {
            self.stage.move_to_monitor(display.viewport(), now);
        } else {
            self.stage.handle(Input::Viewport(display.viewport()), now);
        }
        self.burst = None;
        self.displayed = None;
        if moved
            || old.rect != display.rect
            || old.work != display.work
            || old.scale != display.scale
        {
            self.region = InputRegion::default();
            self.redraw = true;
        }
        if moved {
            self.sample_fullscreen(now);
            self.region
                .update(&self.input_window, display, self.stage.frame())?;
            self.sync_cursor(now)?;
        }
        Ok(())
    }

    fn sample_fullscreen(&mut self, now: Duration) {
        if let Some(full) = self
            .fullscreen
            .as_mut()
            .and_then(|w| w.sample(self.display.rect))
        {
            self.stage.handle(Input::Fullscreen(full), now);
        }
    }

    fn requested_monitor(&mut self, current: Option<HMONITOR>) -> Option<HMONITOR> {
        let blocked = self.captured.is_some()
            || self.stage.capturing()
            || self.stage.arbiter().decision().expanded.is_some();
        self.tracker.target(
            current,
            blocked,
            || {
                self.stage
                    .frame()
                    .blobs
                    .iter()
                    .any(|b| matches!(b.id, BlobId::Expanded(_)))
            },
            cursor_position,
        )
    }

    fn follow_monitor(&mut self, now: Duration) -> Result<(), Error> {
        if let Some(target) = self.requested_monitor(Some(self.target))
            && let Ok(display) = Display::on(target)
        {
            self.apply_display(target, display, now)?;
        }
        Ok(())
    }

    fn environment(&mut self, msg: &MSG, now: Duration) -> Result<(), Error> {
        let reason = msg.wParam.0 as u32;
        if !self.test && matches!(reason, WM_SETTINGCHANGE | WM_SYSCOLORCHANGE) {
            match high_contrast() {
                Ok(palette) => self.stage.handle(Input::HighContrast(palette), now),
                Err(error) => {
                    tracing::warn!(%error, "high contrast setting temporarily unavailable")
                }
            }
        }
        if reason == WM_SYSCOLORCHANGE {
            return Ok(());
        }
        if !self.test {
            match reduced_motion() {
                Ok(reduced) => self.stage.handle(Input::ReducedMotion(reduced), now),
                Err(error) => tracing::warn!(%error, "animation setting temporarily unavailable"),
            }
        }
        let previous = self.target;
        let current = Display::on(previous);
        // A temporarily unavailable mode or DPI does not retire a live HMONITOR.
        let attached = current.is_ok() || monitor_attached(previous);
        if self.tracker.policy() == MonitorPolicy::Primary
            || matches!(
                reason,
                WM_DISPLAYCHANGE | WM_WTSSESSION_CHANGE | WM_POWERBROADCAST
            )
        {
            self.tracker.request();
        }
        let next = self
            .requested_monitor(attached.then_some(previous))
            .and_then(|target| Display::on(target).ok().map(|display| (target, display)));
        let (target, display) = match next {
            Some(next) => next,
            None => (previous, current?),
        };
        self.apply_display(target, display, now)?;
        if previous == target {
            self.sample_fullscreen(now);
        }
        if matches!(reason, WM_MOVE | WM_DISPLAYCHANGE) {
            // Windows may reposition a popup itself while changing desktop topology.
            for (window, expected) in [
                (&self.render_window, display.rect),
                (&self.input_window, display.work),
            ] {
                let mut actual = RECT::default();
                // SAFETY: Both HWNDs are owned by this PMv2 thread.
                unsafe { GetWindowRect(window.0, &mut actual)? };
                if actual != expected {
                    window.position(expected)?;
                }
            }
        }
        Ok(())
    }

    fn messages(
        &mut self,
        rx: &mailbox::InputReceiver,
        start: Instant,
        dispatch: &mut impl FnMut(&mut Stage<TextLayouts>),
    ) -> Result<bool, Error> {
        for input in rx.queue.try_iter().take_while(|_| !rx.quitting()) {
            let now = start.elapsed();
            self.check_cursor_deadline(now)?;
            if let Input::MonitorPolicy(policy) = input {
                let previous = self.tracker.policy();
                if let Err(error) = self.tracker.set_policy(policy, self.render_window.0) {
                    tracing::warn!(%error, "monitor policy subscription failed");
                } else if policy == MonitorPolicy::Cursor
                    && previous != policy
                    && self.user_expanded()
                {
                    // Cover the last motion before raw input registration took effect.
                    self.sync_cursor(now)?;
                }
            } else {
                self.stage.handle(input, now);
            }
            self.sync_hook(now)?;
            self.follow_monitor(now)?;
        }
        if rx.quitting() {
            return Ok(false);
        }
        let mut cursor_moved = false;
        let mut msg = MSG::default();
        // SAFETY: PeekMessage initializes the MSG and dispatch is on its owning thread.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_QUIT {
                return Ok(false);
            }
            let now = start.elapsed();
            self.check_cursor_deadline(now)?;
            if let Some(full) = self
                .fullscreen
                .as_mut()
                .and_then(|w| w.message(&msg, self.display.rect))
            {
                self.stage.handle(Input::Fullscreen(full), now);
            }
            if msg.hwnd == self.render_window.0 {
                cursor_moved |= self.tracker.message(&msg);
                if msg.message == ENVIRONMENT
                    && let Err(error) = self.environment(&msg, now)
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
                cursor_moved |= self
                    .hook
                    .as_ref()
                    .is_some_and(|hook| hook.take_reading_cursor(&msg));
                self.pointer_message(&msg, now)?;
            }
            // SAFETY: MSG came from this thread's queue.
            unsafe {
                DispatchMessageW(&msg);
            }
        }
        let now = start.elapsed();
        if cursor_moved && self.user_expanded() {
            self.sync_cursor(now)?;
        }
        self.check_cursor_deadline(now)?;
        self.stage.expire(now);
        self.follow_monitor(now)?;
        dispatch(&mut self.stage);
        self.sync_hook(now)?;
        Ok(!rx.quitting())
    }

    fn discard_renderer(&mut self) {
        self.renderer = None;
        self.burst = None;
        self.displayed = None;
        self.redraw = true;
    }

    fn sync_hook(&mut self, now: Duration) -> Result<(), Error> {
        let expanded = self.stage.arbiter().decision().expanded.is_some();
        if expanded && self.hook.is_none() {
            self.hook = Some(hook::OutsideHook::start(self.input_window.0)?);
        }
        if !expanded {
            self.hook = None;
        }
        self.sync_reading_cursor(now)
    }

    fn user_expanded(&self) -> bool {
        matches!(
            self.stage.arbiter().decision().expanded,
            Some(Owner::Activity(_))
        )
    }

    fn needs_reading_cursor(&self) -> bool {
        !self.test
            && self.tracker.policy() == MonitorPolicy::Cursor
            && !self.tracking_leave
            && self.captured.is_none()
            && !self.stage.capturing()
            && self.user_expanded()
    }

    fn sync_reading_cursor(&mut self, now: Duration) -> Result<(), Error> {
        let needed = self.needs_reading_cursor();
        let Some(hook) = &mut self.hook else {
            return Ok(());
        };
        if needed == hook.reading_cursor() {
            return Ok(());
        }
        hook.set_reading_cursor(needed)?;
        if needed {
            // The hook thread has installed the registration. Sample once to cover
            // motion since the lost TME, including reentry during the grace period.
            self.sync_cursor(now)?;
            if !self.needs_reading_cursor()
                && let Some(hook) = &mut self.hook
            {
                hook.set_reading_cursor(false)?;
            }
        }
        Ok(())
    }

    fn cursor_deadline(&self) -> Option<Duration> {
        if self.test || self.captured.is_some() || !self.user_expanded() {
            return None;
        }
        // A pending collapse gets one final position check at its own deadline.
        // Cursor has event-driven motion even outside the input HWND.
        self.stage.collapse_deadline().or_else(|| {
            (!self.tracking_leave && self.tracker.policy() != MonitorPolicy::Cursor)
                .then_some(self.cursor_checked.saturating_add(CURSOR_RECHECK))
        })
    }

    fn input_deadline(&self) -> Option<Duration> {
        self.stage
            .next_deadline()
            .into_iter()
            .chain(self.cursor_deadline())
            .min()
    }

    fn check_cursor_deadline(&mut self, now: Duration) -> Result<(), Error> {
        if self.cursor_deadline().is_some_and(|at| at <= now) {
            self.sync_cursor(now)?;
            self.stage.expire(now);
            self.sync_hook(now)?;
        }
        Ok(())
    }

    fn track_leave(&mut self, inside: bool) -> Result<(), Error> {
        if inside || self.tracking_leave {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: if inside {
                    TME_LEAVE
                } else {
                    TME_CANCEL | TME_LEAVE
                },
                hwndTrack: self.input_window.0,
                ..Default::default()
            };
            // SAFETY: Register or cancel one leave notification on this thread's live HWND.
            unsafe { TrackMouseEvent(&mut track)? };
        }
        self.tracking_leave = inside;
        Ok(())
    }

    fn sync_cursor(&mut self, now: Duration) -> Result<(), Error> {
        if self.test || self.captured.is_some() {
            return Ok(());
        }
        self.cursor_checked = now;
        let screen = cursor_position();
        let inside = screen.is_some_and(|p| self.input_at(p));
        self.track_leave(inside)?;
        let point = screen.map(|p| self.display.point(p)).filter(|&p| {
            // If another HWND covers the Island, do not restore hover through it.
            inside || self.user_expanded() && self.stage.frame().hit(p).is_none()
        });
        self.stage.sample_pointer(point, now);
        Ok(())
    }

    fn input_at(&self, screen: POINT) -> bool {
        // SAFETY: WindowFromPoint only queries the topmost input window at this screen pixel.
        unsafe { WindowFromPoint(screen) == self.input_window.0 }
    }

    fn pointer_motion(&mut self, screen: POINT, now: Duration) -> Result<(), Error> {
        let p = self.display.point(screen);
        if !self.test && self.captured.is_none() {
            self.cursor_checked = now;
            let inside = self.input_at(screen);
            if !inside && self.stage.frame().hit(p).is_some() {
                // A covering HWND can receive the mouse while the global hook still reports moves.
                return self.sync_cursor(now);
            }
            if inside != self.tracking_leave {
                self.track_leave(inside)?;
            }
        }
        self.stage.handle(Input::Move(p), now);
        self.sync_hook(now)
    }

    fn dismisses_expansion(&self, msg: &MSG) -> bool {
        let Some(hook) = &self.hook else { return false };
        let screen = if msg.message == hook::DOWN {
            hook.take_down(msg)
        } else {
            hook.take_window_interaction(msg)
        };
        let Some(screen) = screen else { return false };
        let p = self.display.point(screen);
        if self.input_at(screen) && self.stage.frame().hit(p).is_some() {
            return false;
        }
        match &self.stage.arbiter().decision().expanded {
            Some(Owner::Activity(_)) => {
                msg.message == hook::DOWN || !self.stage.keeps_user_expansion(p)
            }
            Some(Owner::Alert(_)) => matches!(msg.message, hook::DOWN | hook::POINTER_INTERACTION),
            _ => false,
        }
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
                    WM_MOUSEMOVE => return self.pointer_motion(point, now),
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
                if !self.test {
                    return self.sync_cursor(now);
                }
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
                return self.pointer_motion(p, now);
            }
            hook::DOWN | hook::POINTER_INTERACTION | hook::WINDOW_INTERACTION
                if !self.test && self.dismisses_expansion(msg) =>
            {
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
        let outside_down = matches!(input, Input::OutsideDown);
        self.stage.handle(input, now);
        if outside_down {
            // A single interaction can queue both a button down and a WinEvent.
            // Retire this activation even if closing immediately reveals a queued Alert.
            self.hook = None;
        }
        if was_captured && self.captured.is_none() {
            self.region
                .update(&self.input_window, self.display, self.stage.frame())?;
            self.sync_cursor(now)?;
        }
        self.follow_monitor(now)?;
        self.sync_hook(now)
    }

    fn advance(&mut self, dt: f32, now: Duration) -> Result<bool, Error> {
        self.check_cursor_deadline(now)?;
        let mut changed = self.stage.advance(dt, now);
        let previous = self.target;
        self.follow_monitor(now)?;
        self.sync_hook(now)?;
        if previous != self.target {
            // The last collapse frame can release a deferred move. Consume its new
            // geometry in this draw without advancing the springs a second time.
            changed |= self.stage.advance(0., now);
        }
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

    fn needs_windows(&self) -> bool {
        if self.stage.concealed() {
            self.windows_visible && !self.stage.is_settled()
        } else {
            !self.stage.frame().blobs.is_empty() || !self.stage.is_settled()
        }
    }

    fn needs_draw(&self, changed: bool) -> bool {
        // A reveal can be dismissed after SW_SHOWNA but before the first visible Blob.
        changed
            || self.redraw
            || self.needs_windows() != self.windows_visible
            || self.renderer.is_none() && !self.stage.frame().blobs.is_empty()
    }

    fn set_windows_visible(&mut self, visible: bool) -> Result<(), Error> {
        if self.windows_visible == visible {
            return Ok(());
        }
        if visible {
            // Before the first compositor tick the input HWND must not consume
            // the work area or reuse a contour from before an occluded sleep.
            self.region
                .update(&self.input_window, self.display, &Frame::default())?;
            self.render_window.visible(true);
            if !self.test {
                self.input_window.visible(true);
            }
            self.redraw = true;
        } else {
            self.release_capture()?;
            self.input_window.visible(false);
            self.render_window.visible(false);
            self.track_leave(false)?;
        }
        self.windows_visible = visible;
        Ok(())
    }

    fn settle_occluded_hidden(&mut self) -> bool {
        if !self.stage.concealed() {
            return false;
        }
        self.stage.settle_occluded_hidden();
        self.redraw = true;
        true
    }

    fn draw(&mut self, overlay: bool, now: Duration) -> Result<(), Error> {
        let _span = tracing::trace_span!("frame").entered();

        let has_blobs = !self.stage.frame().blobs.is_empty();
        let show = self.needs_windows();
        let visibility_changed = show != self.windows_visible;
        self.set_windows_visible(show)?;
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
        let region_changed = self.captured.is_none()
            && self
                .region
                .update(&self.input_window, self.display, self.stage.frame())?;
        if region_changed || visibility_changed {
            self.sync_cursor(now)?;
            self.sync_reading_cursor(now)?;
        }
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
    let status = unsafe {
        MsgWaitForMultipleObjectsEx(
            Some(&[HANDLE(wake.as_raw_handle())]),
            ms,
            QS_ALLINPUT,
            MWMO_INPUTAVAILABLE,
        )
    };
    #[cfg(test)]
    tests::record_wait(timeout, status);
    if status == WAIT_FAILED {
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
    let mut app = App::new(options.probe.is_some())?;
    if !cfg!(test) && options.probe.is_none() {
        let mut watcher = fullscreen::FullscreenMonitor::start()?;
        if let Some(full) = watcher.sample(app.display.rect) {
            app.stage.handle(Input::Fullscreen(full), Duration::ZERO);
        }
        app.fullscreen = Some(watcher);
    }
    run_app(app, options, connect)
}

fn run_app<F: FnMut(StageEvent)>(
    mut app: App,
    mut options: Options<'_>,
    connect: impl FnOnce(InputSender) -> Result<F, Error>,
) -> Result<(), Error> {
    let mut probe = options.probe;
    let (out, receiver) = mailbox::channel()?;
    let mut events = connect(out)?;
    // On every exit unblock producers before the event sink joins its workers.
    let rx = receiver;
    let mut dispatch = |stage: &mut Stage<TextLayouts>| {
        stage.drain_events().for_each(&mut events);
        let changes = stage.drain_presentations();
        if let Some(notify) = &mut options.presentations {
            for (id, presentation) in changes {
                notify(id, presentation);
            }
        }
    };
    let start = Instant::now();
    let mut previous = None;
    let mut offscreen = false;
    let mut retry = DeviceRetry::default();
    loop {
        if !app.messages(&rx, start, &mut dispatch)? {
            break;
        }
        if app.stage.frame().blobs.is_empty() && app.stage.is_settled() {
            retry.reset();
        } else if let Some(deadline) = retry.deadline
            && let Some(delay) = deadline.checked_duration_since(Instant::now())
        {
            let input = app
                .input_deadline()
                .map(|t| t.saturating_sub(start.elapsed()));
            wait(rx.event(), Some(input.map_or(delay, |d| d.min(delay))))?;
            continue;
        }
        let has_blobs = !app.stage.frame().blobs.is_empty();
        if app.needs_windows() {
            app.set_windows_visible(true)?;
        }
        if !app.stage.is_settled() || (app.renderer.is_none() || app.redraw) && has_blobs {
            // SAFETY: Wait only while an animation or device rebuild is active.
            let status = unsafe { DCompositionWaitForCompositorClock(None, INFINITE) };
            if !app.messages(&rx, start, &mut dispatch)? {
                break;
            }
            if status == STATUS_GRAPHICS_PRESENT_OCCLUDED.0 as u32 {
                if probe.is_some() {
                    if !offscreen {
                        println!("capture clock: compositor occluded; paced GPU readback");
                        offscreen = true;
                    }
                    std::thread::sleep(Duration::from_secs_f64(1. / f64::from(app.display.hz)));
                } else if !app.settle_occluded_hidden() {
                    previous = None;
                    wait(
                        rx.event(),
                        app.input_deadline()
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
            app.stats.dropped += (dt * app.display.hz as f32).round().max(1.) as u64 - 1;
        }
        let changed = app.advance(elapsed.as_secs_f32(), start.elapsed())?;
        dispatch(&mut app.stage);
        if app.needs_draw(changed) {
            match app.draw(options.stats, start.elapsed()) {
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
                .input_deadline()
                .into_iter()
                .chain(probe.as_ref().and_then(|p| p.deadline()))
                .min();
            wait(
                rx.event(),
                deadline.map(|t| t.saturating_sub(start.elapsed())),
            )?;
        }
    }
    drop(rx);
    drop(app);
    drop(events);
    Ok(())
}
