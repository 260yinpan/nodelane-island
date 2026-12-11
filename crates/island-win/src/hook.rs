use crate::Error;
use std::{
    cell::OnceCell,
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
};
use windows::{
    Win32::{
        Foundation::*,
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{GetCurrentProcessId, GetCurrentThreadId},
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook},
            WindowsAndMessaging::*,
        },
    },
    core::Owned,
};

pub(crate) const MOVE: u32 = WM_APP + 2;
pub(crate) const DOWN: u32 = WM_APP + 3;
pub(crate) const POINTER_INTERACTION: u32 = WM_APP + 9;
pub(crate) const WINDOW_INTERACTION: u32 = WM_APP + 10;
const READING_CURSOR: u32 = WM_APP + 16;
const SET_READING_CURSOR: u32 = WM_APP + 17;
const _: () = assert!(isize::BITS == 64, "hook points require a 64-bit LPARAM");
const INTERACTION_EVENTS: [u32; 5] = [
    EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_CAPTURESTART,
    EVENT_SYSTEM_MOVESIZESTART,
    EVENT_SYSTEM_MENUSTART,
    EVENT_SYSTEM_MENUPOPUPSTART,
];

thread_local! {
    static DESTINATION: OnceCell<(HWND, Arc<HookMessages>)> = const { OnceCell::new() };
}

fn pack_point(point: POINT) -> u64 {
    u64::from(point.x as u32) | (u64::from(point.y as u32) << 32)
}

fn unpack_point(packed: u64) -> POINT {
    POINT {
        x: packed as i32,
        y: (packed >> 32) as i32,
    }
}

#[derive(Debug, PartialEq)]
enum HookInput {
    Move(POINT),
    Down(POINT),
    PointerInteraction(POINT),
    WindowInteraction(POINT),
    ReadingCursor,
}

impl HookInput {
    fn from_mouse(key: u32, point: POINT) -> Option<Self> {
        match key {
            WM_MOUSEMOVE => Some(Self::Move(point)),
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
                Some(Self::Down(point))
            }
            _ => None,
        }
    }

    fn post(self) {
        DESTINATION.with(|destination| {
            if let Some((window, messages)) = destination.get() {
                messages.forward(self, |msg, w, l| {
                    // SAFETY: The UI retains the HWND until unhook and all payloads are integers.
                    unsafe { PostMessageW(Some(*window), msg, w, l) }.is_ok()
                });
            }
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InteractionEvent {
    Foreground,
    CaptureOrMoveSize,
    Menu,
}

impl InteractionEvent {
    fn decode(event: u32, object: OBJECT_IDENTIFIER, child: i32) -> Option<Self> {
        if child != CHILDID_SELF as i32 {
            return None;
        }
        match (event, object) {
            (EVENT_SYSTEM_FOREGROUND, OBJID_WINDOW) => Some(Self::Foreground),
            (EVENT_SYSTEM_CAPTURESTART | EVENT_SYSTEM_MOVESIZESTART, OBJID_WINDOW) => {
                Some(Self::CaptureOrMoveSize)
            }
            (
                EVENT_SYSTEM_MENUSTART | EVENT_SYSTEM_MENUPOPUPSTART,
                OBJID_WINDOW | OBJID_MENU | OBJID_SYSMENU,
            ) => Some(Self::Menu),
            _ => None,
        }
    }

    fn accepts_source(
        self,
        source_pid: NonZeroU32,
        host_pid: u32,
        is_top_level: impl FnOnce() -> bool,
    ) -> bool {
        // SKIPOWNPROCESS filters the producer, which can still name an Island HWND.
        source_pid.get() != host_pid && (self != Self::Foreground || is_top_level())
    }

    fn at_cursor(
        self,
        point: POINT,
        source_pid: NonZeroU32,
        root_pid: Option<NonZeroU32>,
        is_current_foreground: impl FnOnce() -> bool,
    ) -> Option<HookInput> {
        match (self, root_pid == Some(source_pid)) {
            (Self::Foreground | Self::CaptureOrMoveSize, true) => {
                Some(HookInput::PointerInteraction(point))
            }
            (Self::Menu, true) => Some(HookInput::WindowInteraction(point)),
            (Self::Foreground, false) if is_current_foreground() => {
                Some(HookInput::WindowInteraction(point))
            }
            _ => None,
        }
    }

    fn input(self, hwnd: HWND) -> Option<HookInput> {
        let source_pid = visible_window_pid(hwnd)?;
        // SAFETY: USER32 validates these window handles. All calls query window state or
        // write the current screen coordinates to local storage on the hook thread.
        unsafe {
            if !self.accepts_source(source_pid, GetCurrentProcessId(), || {
                GetAncestor(hwnd, GA_ROOT) == hwnd
            }) {
                return None;
            }
            let mut point = POINT::default();
            GetCursorPos(&mut point).ok()?;
            let root_pid = visible_window_pid(GetAncestor(WindowFromPoint(point), GA_ROOT));
            self.at_cursor(point, source_pid, root_pid, || {
                GetAncestor(GetForegroundWindow(), GA_ROOT) == hwnd
            })
        }
    }
}

fn visible_window_pid(hwnd: HWND) -> Option<NonZeroU32> {
    let mut pid = 0;
    // SAFETY: USER32 checks the opaque handle and writes the owner PID to local storage.
    if unsafe {
        !IsWindowVisible(hwnd).as_bool() || GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0
    } {
        return None;
    }
    NonZeroU32::new(pid)
}

struct HookMessages {
    activation: usize,
    latest_move: AtomicU64,
    pending: AtomicBool,
    reading_pending: AtomicBool,
}

impl HookMessages {
    fn new() -> Result<Self, Error> {
        static NEXT_ACTIVATION: AtomicUsize = AtomicUsize::new(1);
        let activation = NEXT_ACTIVATION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| Error::Check("outside hook activation IDs exhausted"))?;
        Ok(Self {
            activation,
            latest_move: AtomicU64::new(0),
            pending: AtomicBool::new(false),
            reading_pending: AtomicBool::new(false),
        })
    }

    fn forward(&self, input: HookInput, post: impl FnOnce(u32, WPARAM, LPARAM) -> bool) {
        fn post_once(pending: &AtomicBool, post: impl FnOnce() -> bool) {
            if !pending.swap(true, Ordering::AcqRel) && !post() {
                pending.store(false, Ordering::Release);
            }
        }
        let (kind, point) = match input {
            HookInput::Move(point) => {
                self.latest_move.store(pack_point(point), Ordering::Relaxed);
                post_once(&self.pending, || {
                    post(MOVE, WPARAM(self.activation), LPARAM(0))
                });
                return;
            }
            HookInput::ReadingCursor => {
                post_once(&self.reading_pending, || {
                    post(READING_CURSOR, WPARAM(self.activation), LPARAM(0))
                });
                return;
            }
            HookInput::Down(point) => (DOWN, point),
            HookInput::PointerInteraction(point) => (POINTER_INTERACTION, point),
            HookInput::WindowInteraction(point) => (WINDOW_INTERACTION, point),
        };
        post(
            kind,
            WPARAM(self.activation),
            LPARAM(pack_point(point) as isize),
        );
    }

    fn matches(&self, msg: &MSG, kind: u32) -> bool {
        msg.message == kind && msg.wParam.0 == self.activation
    }

    fn take_move(&self, msg: &MSG) -> Option<POINT> {
        if !self.matches(msg, MOVE) {
            return None;
        }
        // Clear first so a move racing this read can post its own wake-up.
        if !self.pending.swap(false, Ordering::Acquire) {
            return None;
        }
        Some(unpack_point(self.latest_move.load(Ordering::Relaxed)))
    }

    fn take_reading_cursor(&self, msg: &MSG) -> bool {
        self.matches(msg, READING_CURSOR) && self.reading_pending.swap(false, Ordering::Acquire)
    }

    fn take_down(&self, msg: &MSG) -> Option<POINT> {
        self.matches(msg, DOWN)
            .then(|| unpack_point(msg.lParam.0 as u64))
    }

    fn take_window_interaction(&self, msg: &MSG) -> Option<POINT> {
        (self.matches(msg, POINTER_INTERACTION) || self.matches(msg, WINDOW_INTERACTION))
            .then(|| unpack_point(msg.lParam.0 as u64))
    }
}

unsafe extern "system" fn mouse(code: i32, key: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: USER32 supplies a live MSLLHOOKSTRUCT for the duration of HC_ACTION.
        let point = unsafe { (*(data.0 as *const MSLLHOOKSTRUCT)).pt };
        if let Some(input) = HookInput::from_mouse(key.0 as u32, point) {
            input.post();
        }
    }
    // SAFETY: Forward the original hook arguments for this synchronous invocation.
    unsafe { CallNextHookEx(None, code, key, data) }
}

unsafe extern "system" fn window_interaction(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if let Some(event) = InteractionEvent::decode(event, OBJECT_IDENTIFIER(object), child)
        && let Some(input) = event.input(hwnd)
    {
        input.post();
    }
}

unsafe extern "system" fn reading_cursor(
    _: HWINEVENTHOOK,
    event: u32,
    _: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if event == EVENT_OBJECT_LOCATIONCHANGE
        && object == OBJID_CURSOR.0
        && child == CHILDID_SELF as i32
    {
        HookInput::ReadingCursor.post();
    }
}

fn reading_cursor_hook() -> Result<Owned<HWINEVENTHOOK>, Error> {
    // SAFETY: This static callback runs on the pumping hook thread. The Owned guard
    // unhooks there. A host process can move the system cursor, so include its events.
    let hook = unsafe {
        SetWinEventHook(
            EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_OBJECT_LOCATIONCHANGE,
            None,
            Some(reading_cursor),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    if hook.is_invalid() {
        return Err(Error::Check(
            "SetWinEventHook failed for the reading cursor",
        ));
    }
    // SAFETY: The successful registration transfers its unique hook to Owned.
    Ok(unsafe { Owned::new(hook) })
}

fn run_hook_thread(
    ready: &mpsc::SyncSender<Result<u32, Error>>,
    reading_ack: &mpsc::SyncSender<Result<(), Error>>,
) -> Result<(), Error> {
    // SAFETY: This thread owns the queue and both callbacks run on it. Each successful
    // registration has a unique Owned guard dropped on this thread, including on setup errors.
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        let module = GetModuleHandleW(None)?;
        let _mouse = Owned::new(SetWindowsHookExW(
            WH_MOUSE_LL,
            Some(mouse),
            Some(module.into()),
            0,
        )?);
        let mut events = Vec::with_capacity(INTERACTION_EVENTS.len());
        for event in INTERACTION_EVENTS {
            let hook = SetWinEventHook(
                event,
                event,
                None,
                Some(window_interaction),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            if hook.is_invalid() {
                return Err(Error::Check(
                    "SetWinEventHook failed for outside interaction",
                ));
            }
            events.push(Owned::new(hook));
        }
        if ready.send(Ok(GetCurrentThreadId())).is_ok() {
            let mut reading = None;
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                if msg.hwnd.is_invalid() && msg.message == SET_READING_CURSOR {
                    let next = if msg.wParam.0 == 0 {
                        Ok(None)
                    } else {
                        reading_cursor_hook().map(Some)
                    };
                    let _ = reading_ack.send(next.map(|hook| reading = hook));
                } else {
                    DispatchMessageW(&msg);
                }
            }
            drop(reading);
        }
    }
    Ok(())
}

pub(crate) struct OutsideHook {
    id: u32,
    messages: Arc<HookMessages>,
    reading: bool,
    reading_ack: mpsc::Receiver<Result<(), Error>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl OutsideHook {
    pub fn start(window: HWND) -> Result<Self, Error> {
        let target = window.0 as usize;
        let messages = Arc::new(HookMessages::new()?);
        let sender = Arc::clone(&messages);
        let (ready, rx) = mpsc::sync_channel(1);
        let (ack, reading_ack) = mpsc::sync_channel(1);
        #[cfg(test)]
        // SAFETY: The test UI owns its desktop until the hook thread has joined.
        let desktop = unsafe {
            windows::Win32::System::StationsAndDesktops::GetThreadDesktop(GetCurrentThreadId())?.0
                as usize
        };
        let thread = thread::Builder::new()
            .name("Island outside click".into())
            .spawn(move || {
                #[cfg(test)]
                {
                    use windows::Win32::System::StationsAndDesktops::{HDESK, SetThreadDesktop};
                    // SAFETY: Attach this fresh thread to the fixture's UI desktop before creating a queue.
                    if let Err(error) = unsafe { SetThreadDesktop(HDESK(desktop as *mut _)) } {
                        let _ = ready.send(Err(error.into()));
                        return;
                    }
                }
                DESTINATION.with(|destination| {
                    destination.get_or_init(|| (HWND(target as *mut _), sender));
                });
                if let Err(error) = run_hook_thread(&ready, &ack) {
                    let _ = ready.send(Err(error));
                }
            })?;
        let id = rx
            .recv()
            .map_err(|_| Error::Check("outside hook thread exited during setup"))??;
        Ok(Self {
            id,
            messages,
            reading: false,
            reading_ack,
            thread: Some(thread),
        })
    }

    pub fn reading_cursor(&self) -> bool {
        self.reading
    }

    pub fn set_reading_cursor(&mut self, enabled: bool) -> Result<(), Error> {
        // SAFETY: start confirmed this dedicated queue. Only the UI requests changes.
        unsafe {
            PostThreadMessageW(
                self.id,
                SET_READING_CURSOR,
                WPARAM(usize::from(enabled)),
                LPARAM(0),
            )?
        };
        self.reading_ack
            .recv()
            .map_err(|_| Error::Check("outside hook thread exited during cursor registration"))??;
        self.reading = enabled;
        Ok(())
    }

    pub fn take_reading_cursor(&self, msg: &MSG) -> bool {
        self.messages.take_reading_cursor(msg) && self.reading
    }

    /// Consumes this installation's MOVE and returns the latest signed screen coordinates.
    pub fn take_move(&self, msg: &MSG) -> Option<POINT> {
        self.messages.take_move(msg)
    }

    /// Returns the coordinates carried by a DOWN from this hook installation.
    pub fn take_down(&self, msg: &MSG) -> Option<POINT> {
        self.messages.take_down(msg)
    }

    /// Returns the sampled screen point for either WinEvent message from this installation.
    pub fn take_window_interaction(&self, msg: &MSG) -> Option<POINT> {
        self.messages.take_window_interaction(msg)
    }
}

impl Drop for OutsideHook {
    fn drop(&mut self) {
        // SAFETY: start confirms creation of this dedicated thread's message queue.
        unsafe {
            let _ = PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{Window, init_desktop};
    use windows::core::w;

    #[test]
    fn reading_cursor_events_accept_only_cursor_self_and_coalesce_until_consumption()
    -> Result<(), Error> {
        let _desktop = init_desktop()?;
        let window = Window::new(
            w!("Island reading cursor"),
            WINDOW_EX_STYLE(0),
            RECT::default(),
        )?;
        let messages = Arc::new(HookMessages::new()?);
        DESTINATION.with(|dest| assert!(dest.set((window.0, Arc::clone(&messages))).is_ok()));
        let send = |event, object, child| {
            // SAFETY: Only scalar MSAA identities are supplied. The system cursor needs no source HWND.
            unsafe {
                reading_cursor(
                    HWINEVENTHOOK::default(),
                    event,
                    HWND::default(),
                    object,
                    child,
                    0,
                    0,
                )
            };
        };
        let take = || {
            let mut msg = MSG::default();
            // SAFETY: Drain only this fixture's private notification on its live destination HWND.
            unsafe {
                PeekMessageW(
                    &mut msg,
                    Some(window.0),
                    READING_CURSOR,
                    READING_CURSOR,
                    PM_REMOVE,
                )
            }
            .as_bool()
            .then_some(msg)
        };
        send(EVENT_OBJECT_SHOW, OBJID_CURSOR.0, 0);
        send(EVENT_OBJECT_LOCATIONCHANGE, OBJID_CARET.0, 0);
        send(EVENT_OBJECT_LOCATIONCHANGE, OBJID_CURSOR.0, 1);
        assert!(take().is_none());
        for _ in 0..2 {
            for _ in 0..8 {
                send(
                    EVENT_OBJECT_LOCATIONCHANGE,
                    OBJID_CURSOR.0,
                    CHILDID_SELF as i32,
                );
            }
            let msg = take().expect("cursor motion posted a recheck");
            assert!(take().is_none());
            assert!(messages.take_reading_cursor(&msg));
            assert!(!messages.take_reading_cursor(&msg));
        }
        Ok(())
    }

    fn posted_input(messages: &HookMessages, input: HookInput) -> Option<MSG> {
        let mut posted = None;
        messages.forward(input, |message, w, l| {
            posted = Some(MSG {
                message,
                wParam: w,
                lParam: l,
                ..MSG::default()
            });
            true
        });
        posted
    }

    fn posted(messages: &HookMessages, key: u32, point: POINT) -> Option<MSG> {
        posted_input(messages, HookInput::from_mouse(key, point)?)
    }

    #[test]
    fn hidden_and_invalid_event_windows_do_not_produce_input() -> Result<(), Error> {
        let _desktop = init_desktop()?;
        let window = Window::new(w!("Island hook test"), WINDOW_EX_STYLE(0), RECT::default())?;
        let hwnd = window.0;
        let check = |hwnd| {
            assert!(visible_window_pid(hwnd).is_none());
            for event in [
                InteractionEvent::Foreground,
                InteractionEvent::CaptureOrMoveSize,
                InteractionEvent::Menu,
            ] {
                assert!(event.input(hwnd).is_none());
            }
        };
        check(HWND::default());
        check(hwnd);
        drop(window);
        check(hwnd);
        Ok(())
    }

    #[test]
    fn events_accept_only_self_and_their_supported_objects() {
        use InteractionEvent::*;
        let window = [OBJID_WINDOW].as_slice();
        let menu = [OBJID_WINDOW, OBJID_MENU, OBJID_SYSMENU].as_slice();
        for (event, decoded, accepted) in [
            (EVENT_SYSTEM_FOREGROUND, Foreground, window),
            (EVENT_SYSTEM_CAPTURESTART, CaptureOrMoveSize, window),
            (EVENT_SYSTEM_MOVESIZESTART, CaptureOrMoveSize, window),
            (EVENT_SYSTEM_MENUSTART, Menu, menu),
            (EVENT_SYSTEM_MENUPOPUPSTART, Menu, menu),
        ] {
            for object in [
                OBJID_WINDOW,
                OBJID_MENU,
                OBJID_SYSMENU,
                OBJID_CLIENT,
                OBJID_CARET,
            ] {
                assert_eq!(
                    InteractionEvent::decode(event, object, CHILDID_SELF as i32),
                    accepted.contains(&object).then_some(decoded)
                );
                for child in [-1, 1] {
                    assert_eq!(InteractionEvent::decode(event, object, child), None);
                }
            }
        }
        assert_eq!(
            InteractionEvent::decode(EVENT_SYSTEM_MENUEND, OBJID_WINDOW, CHILDID_SELF as i32),
            None
        );
    }

    #[test]
    fn cursor_root_pid_and_current_foreground_determine_the_interaction() {
        use InteractionEvent::*;
        let point = POINT { x: -80_000, y: 19 };
        let source = NonZeroU32::new(11).unwrap();
        let other = NonZeroU32::new(21).unwrap();
        let unexpected_query = || panic!("unnecessary current foreground query");
        for event in [Foreground, CaptureOrMoveSize] {
            assert_eq!(
                event.at_cursor(point, source, Some(source), unexpected_query),
                Some(HookInput::PointerInteraction(point))
            );
        }
        assert_eq!(
            Menu.at_cursor(point, source, Some(source), unexpected_query),
            Some(HookInput::WindowInteraction(point))
        );
        for root in [Some(other), None] {
            for event in [CaptureOrMoveSize, Menu] {
                assert_eq!(event.at_cursor(point, source, root, unexpected_query), None);
            }
            assert_eq!(Foreground.at_cursor(point, source, root, || false), None);
            assert_eq!(
                Foreground.at_cursor(point, source, root, || true),
                Some(HookInput::WindowInteraction(point))
            );
        }
    }

    #[test]
    fn every_event_rejects_island_and_only_foreground_requires_a_top_level_window() {
        use InteractionEvent::*;
        let host = NonZeroU32::new(11).unwrap();
        let other = NonZeroU32::new(21).unwrap();
        let unexpected_query = || panic!("unnecessary ancestor query");
        for event in [Foreground, CaptureOrMoveSize, Menu] {
            assert!(!event.accepts_source(host, host.get(), unexpected_query));
        }
        for event in [CaptureOrMoveSize, Menu] {
            assert!(event.accepts_source(other, host.get(), unexpected_query));
        }
        assert!(!Foreground.accepts_source(other, host.get(), || false));
        assert!(Foreground.accepts_source(other, host.get(), || true));
    }

    #[test]
    fn window_interactions_keep_their_point_and_activation_separate_from_down_and_move() {
        let messages = HookMessages::new().unwrap();
        let next = HookMessages::new().unwrap();
        let last_move = POINT { x: 42, y: 17 };
        let wake = posted(&messages, WM_MOUSEMOVE, last_move).unwrap();
        let first = POINT {
            x: i32::MIN,
            y: i32::MAX,
        };
        let second = POINT {
            x: i32::MAX,
            y: i32::MIN,
        };
        for (kind, input, point) in [
            (
                POINTER_INTERACTION,
                HookInput::PointerInteraction(first),
                first,
            ),
            (
                WINDOW_INTERACTION,
                HookInput::WindowInteraction(second),
                second,
            ),
        ] {
            let msg = posted_input(&messages, input).unwrap();
            assert_eq!(msg.message, kind);
            assert_eq!(messages.take_window_interaction(&msg), Some(point));
            assert_eq!(next.take_window_interaction(&msg), None);
            assert_eq!(messages.take_down(&msg), None);
            assert_eq!(messages.take_move(&msg), None);
        }
        let down = posted(&messages, WM_LBUTTONDOWN, first).unwrap();
        assert_eq!(messages.take_window_interaction(&down), None);
        assert_eq!(messages.take_window_interaction(&wake), None);
        assert_eq!(messages.take_down(&down), Some(first));
        assert_eq!(messages.take_move(&wake), Some(last_move));
    }

    #[test]
    fn move_burst_posts_once_and_rearms_after_consumption() {
        let messages = HookMessages::new().unwrap();
        let first = posted(&messages, WM_MOUSEMOVE, POINT::default()).unwrap();
        assert_eq!(first.message, MOVE);
        assert_eq!(first.lParam, LPARAM(0));
        for i in 1..1024 {
            assert!(posted(&messages, WM_MOUSEMOVE, POINT { x: -i, y: i }).is_none());
        }
        let latest = POINT {
            x: i32::MIN,
            y: i32::MAX,
        };
        assert!(posted(&messages, WM_MOUSEMOVE, latest).is_none());
        assert_eq!(messages.take_move(&first), Some(latest));
        assert_eq!(messages.take_move(&first), None);

        let next = POINT {
            x: i32::MAX,
            y: i32::MIN,
        };
        let wake = posted(&messages, WM_MOUSEMOVE, next).unwrap();
        assert_eq!(messages.take_move(&wake), Some(next));
    }

    #[test]
    fn failed_move_post_allows_the_next_move_to_retry() {
        let messages = HookMessages::new().unwrap();
        let mut attempts = 0;
        messages.forward(HookInput::Move(POINT::default()), |_, _, _| {
            attempts += 1;
            false
        });
        assert_eq!(attempts, 1);
        let point = POINT {
            x: -72_000,
            y: -60_000,
        };
        let wake = posted(&messages, WM_MOUSEMOVE, point).unwrap();
        assert_eq!(messages.take_move(&wake), Some(point));
    }

    #[test]
    fn queued_move_from_removed_hook_cannot_consume_new_activation() {
        let stale = {
            let previous = HookMessages::new().unwrap();
            posted(&previous, WM_MOUSEMOVE, POINT::default()).unwrap()
        };
        let current = HookMessages::new().unwrap();
        let point = POINT { x: 7, y: -20 };
        let wake = posted(&current, WM_MOUSEMOVE, point).unwrap();
        assert_eq!(current.take_move(&stale), None);
        assert_eq!(current.take_move(&wake), Some(point));
    }

    #[test]
    fn queued_down_from_removed_hook_cannot_reach_new_activation() {
        let point = POINT {
            x: i32::MAX,
            y: i32::MIN,
        };
        let stale = {
            let previous = HookMessages::new().unwrap();
            posted(&previous, WM_LBUTTONDOWN, point).unwrap()
        };
        let current = HookMessages::new().unwrap();
        let down = posted(&current, WM_LBUTTONDOWN, point).unwrap();
        assert_ne!(stale.wParam, down.wParam);
        assert_eq!(down.wParam.0, current.activation);
        assert_eq!(down.lParam.0 as u64, 0x8000_0000_7fff_ffff);
        assert_eq!(current.take_down(&stale), None);
        assert_eq!(current.take_down(&down), Some(point));
    }

    #[test]
    fn concurrent_consumer_gets_whole_points_and_the_final_move() {
        let messages = HookMessages::new().unwrap();
        let (send, wakes) = mpsc::channel();
        thread::scope(|scope| {
            let publisher = &messages;
            scope.spawn(move || {
                for x in 1..=10_000 {
                    publisher.forward(HookInput::Move(POINT { x, y: -x }), |_, id, _| {
                        send.send(id.0).is_ok()
                    });
                }
            });
            let mut last = None;
            for id in wakes {
                let wake = MSG {
                    message: MOVE,
                    wParam: WPARAM(id),
                    ..MSG::default()
                };
                let point = messages.take_move(&wake).unwrap();
                assert_eq!(point.y, -point.x);
                last = Some(point.x);
            }
            assert_eq!(last, Some(10_000));
        });
    }

    #[test]
    fn every_button_down_keeps_its_coordinates_while_a_move_is_pending() {
        let messages = HookMessages::new().unwrap();
        let wake = posted(&messages, WM_MOUSEMOVE, POINT::default()).unwrap();
        let mut queued = Vec::new();
        for (i, key) in [
            WM_LBUTTONDOWN,
            WM_LBUTTONDOWN,
            WM_RBUTTONDOWN,
            WM_MBUTTONDOWN,
            WM_XBUTTONDOWN,
        ]
        .into_iter()
        .enumerate()
        {
            let point = POINT {
                x: -80_000 + i as i32,
                y: -70_000 - i as i32,
            };
            queued.push((posted(&messages, key, point).unwrap(), point));
        }
        for (down, point) in queued {
            assert_eq!(down.message, DOWN);
            assert_eq!(messages.take_down(&down), Some(point));
            assert_eq!(messages.take_move(&down), None);
        }
        assert_eq!(messages.take_down(&wake), None);
        assert_eq!(messages.take_move(&wake), Some(POINT::default()));
    }
}
