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
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::WindowsAndMessaging::*,
    },
    core::Result,
};

pub(crate) const MOVE: u32 = WM_APP + 2;
pub(crate) const DOWN: u32 = WM_APP + 3;
const _: () = assert!(isize::BITS == 64, "hook DOWN requires a 64-bit LPARAM");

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

struct HookMessages {
    activation: usize,
    latest_move: AtomicU64,
    pending: AtomicBool,
}

impl HookMessages {
    fn new() -> std::result::Result<Self, crate::Error> {
        static NEXT_ACTIVATION: AtomicUsize = AtomicUsize::new(1);
        let activation = NEXT_ACTIVATION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| crate::Error::Check("mouse hook activation IDs exhausted"))?;
        Ok(Self {
            activation,
            latest_move: AtomicU64::new(0),
            pending: AtomicBool::new(false),
        })
    }

    fn forward(&self, key: u32, point: POINT, post: impl FnOnce(u32, WPARAM, LPARAM) -> bool) {
        match key {
            WM_MOUSEMOVE => {
                self.latest_move.store(pack_point(point), Ordering::Relaxed);
                if !self.pending.swap(true, Ordering::AcqRel)
                    && !post(MOVE, WPARAM(self.activation), LPARAM(0))
                {
                    self.pending.store(false, Ordering::Relaxed);
                }
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
                post(
                    DOWN,
                    WPARAM(self.activation),
                    LPARAM(pack_point(point) as isize),
                );
            }
            _ => {}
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
        DESTINATION.with(|destination| {
            if let Some((window, messages)) = destination.get() {
                // SAFETY: USER32 supplies a live MSLLHOOKSTRUCT for the duration of HC_ACTION.
                let point = unsafe { (*(data.0 as *const MSLLHOOKSTRUCT)).pt };
                messages.forward(key.0 as u32, point, |msg, w, l| {
                    // SAFETY: The UI retains the HWND until unhook and all payloads are integers.
                    unsafe { PostMessageW(Some(*window), msg, w, l) }.is_ok()
                });
            }
        });
    }
    // SAFETY: Forward the original hook arguments for this synchronous invocation.
    unsafe { CallNextHookEx(None, code, key, data) }
}

pub(crate) struct OutsideHook {
    id: u32,
    messages: Arc<HookMessages>,
    thread: Option<thread::JoinHandle<()>>,
}

impl OutsideHook {
    pub fn start(window: HWND) -> std::result::Result<Self, crate::Error> {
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
                // SAFETY: The installing thread owns the message queue and hook. The UI retains
                // the destination HWND until this thread has removed the hook and exited.
                unsafe {
                    let mut msg = MSG::default();
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                    let hook = GetModuleHandleW(None).and_then(|module| {
                        SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), Some(module.into()), 0)
                    });
                    match hook {
                        Ok(hook) => {
                            if ready.send(Ok(GetCurrentThreadId())).is_ok() {
                                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                                    DispatchMessageW(&msg);
                                }
                            }
                            let _ = UnhookWindowsHookEx(hook);
                        }
                        Err(error) => {
                            let _ = ready.send(Err(error));
                        }
                    }
                }
            })?;
        let id: Result<u32> = rx
            .recv()
            .map_err(|_| crate::Error::Check("mouse hook thread exited during setup"))?;
        Ok(Self {
            id: id?,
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

    fn posted(messages: &HookMessages, key: u32, point: POINT) -> Option<MSG> {
        let mut posted = None;
        messages.forward(key, point, |message, w, l| {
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
        messages.forward(WM_MOUSEMOVE, POINT::default(), |_, _, _| {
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
                    publisher.forward(WM_MOUSEMOVE, POINT { x, y: -x }, |_, id, _| {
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
