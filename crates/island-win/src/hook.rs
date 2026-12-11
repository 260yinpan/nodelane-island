use crate::Error;
use std::{
    cell::OnceCell,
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
const _: () = assert!(isize::BITS == 64, "hook DOWN requires a 64-bit LPARAM");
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

enum HookInput {
    Move(POINT),
    Down(POINT),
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

    fn from_external_window(hwnd: HWND, cursor: impl FnOnce() -> Option<POINT>) -> Option<Self> {
        let mut owner = 0;
        // SAFETY: USER32 validates the opaque HWND and writes to our local PID. SKIPOWNPROCESS
        // filters the event producer, but an external producer can name an Island HWND.
        let external = unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut owner)) != 0 && owner != GetCurrentProcessId()
        };
        if external {
            cursor().map(Self::Down)
        } else {
            None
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

struct HookMessages {
    activation: usize,
    latest_move: AtomicU64,
    pending: AtomicBool,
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
        })
    }

    fn forward(&self, input: HookInput, post: impl FnOnce(u32, WPARAM, LPARAM) -> bool) {
        match input {
            HookInput::Move(point) => {
                self.latest_move.store(pack_point(point), Ordering::Relaxed);
                if !self.pending.swap(true, Ordering::AcqRel)
                    && !post(MOVE, WPARAM(self.activation), LPARAM(0))
                {
                    self.pending.store(false, Ordering::Relaxed);
                }
            }
            HookInput::Down(point) => {
                post(
                    DOWN,
                    WPARAM(self.activation),
                    LPARAM(pack_point(point) as isize),
                );
            }
        }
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

    fn take_down(&self, msg: &MSG) -> Option<POINT> {
        self.matches(msg, DOWN)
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
    _: u32,
    hwnd: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    // A system interaction can arrive while WH_MOUSE_LL is silent. The UI hit-tests
    // the current cursor position through the same DOWN path as a mouse button.
    let input = HookInput::from_external_window(hwnd, || {
        let mut point = POINT::default();
        // SAFETY: The output is local and used only after a successful screen-coordinate read.
        unsafe { GetCursorPos(&mut point) }.ok()?;
        Some(point)
    });
    if let Some(input) = input {
        input.post();
    }
}

fn run_hook_thread(ready: &mpsc::SyncSender<Result<u32, Error>>) -> Result<(), Error> {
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
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                DispatchMessageW(&msg);
            }
        }
    }
    Ok(())
}

pub(crate) struct OutsideHook {
    id: u32,
    messages: Arc<HookMessages>,
    thread: Option<thread::JoinHandle<()>>,
}

impl OutsideHook {
    pub fn start(window: HWND) -> Result<Self, Error> {
        let target = window.0 as usize;
        let messages = Arc::new(HookMessages::new()?);
        let sender = Arc::clone(&messages);
        let (ready, rx) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("Island outside click".into())
            .spawn(move || {
                DESTINATION.with(|destination| {
                    destination.get_or_init(|| (HWND(target as *mut _), sender));
                });
                if let Err(error) = run_hook_thread(&ready) {
                    let _ = ready.send(Err(error));
                }
            })?;
        let id = rx
            .recv()
            .map_err(|_| Error::Check("outside hook thread exited during setup"))??;
        Ok(Self {
            id,
            messages,
            thread: Some(thread),
        })
    }

    /// Consumes this installation's MOVE and returns the latest signed screen coordinates.
    pub fn take_move(&self, msg: &MSG) -> Option<POINT> {
        self.messages.take_move(msg)
    }

    /// Returns the coordinates carried by a DOWN from this hook installation.
    pub fn take_down(&self, msg: &MSG) -> Option<POINT> {
        self.messages.take_down(msg)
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
    fn own_and_invalid_event_windows_never_sample_the_cursor() -> Result<(), Error> {
        let _desktop = init_desktop()?;
        let window = Window::new(w!("Island hook test"), WINDOW_EX_STYLE(0), RECT::default())?;
        let hwnd = window.0;
        let check = |hwnd| {
            assert!(
                HookInput::from_external_window(hwnd, || panic!("unexpected cursor read"))
                    .is_none()
            );
        };
        check(HWND::default());
        check(hwnd);
        drop(window);
        check(hwnd);
        Ok(())
    }

    #[test]
    fn external_window_samples_each_down_independently_of_mouse_moves() {
        // SAFETY: USER32 owns the desktop HWND. The test only queries its process ID.
        let desktop = unsafe { GetDesktopWindow() };
        let messages = HookMessages::new().unwrap();
        let next = HookMessages::new().unwrap();
        let last_move = POINT { x: 42, y: 17 };
        let wake = posted(&messages, WM_MOUSEMOVE, last_move).unwrap();
        for point in [POINT { x: -80_000, y: 9 }, POINT { x: 7, y: -90_000 }] {
            let input = HookInput::from_external_window(desktop, || Some(point)).unwrap();
            let down = posted_input(&messages, input).unwrap();
            assert_eq!(messages.take_down(&down), Some(point));
            assert_eq!(next.take_down(&down), None);
        }
        assert!(HookInput::from_external_window(desktop, || None).is_none());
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
