use std::{cell::Cell, sync::mpsc, thread};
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
thread_local! { static DESTINATION: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) }; }

unsafe extern "system" fn mouse(code: i32, key: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let msg = match key.0 as u32 {
            WM_MOUSEMOVE => Some(MOVE),
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => Some(DOWN),
            _ => None,
        };
        if let Some(msg) = msg {
            // SAFETY: For HC_ACTION USER32 provides a valid MSLLHOOKSTRUCT for this callback.
            // Only copied coordinates cross threads. The callback never waits on the UI.
            unsafe {
                let p = (*(data.0 as *const MSLLHOOKSTRUCT)).pt;
                let _ = PostMessageW(
                    Some(DESTINATION.get()),
                    msg,
                    WPARAM(p.x as usize),
                    LPARAM(p.y as isize),
                );
            }
        }
    }
    // SAFETY: Forward the original hook arguments for this synchronous invocation.
    unsafe { CallNextHookEx(None, code, key, data) }
}

pub(crate) struct OutsideHook {
    id: u32,
    thread: Option<thread::JoinHandle<()>>,
}

impl OutsideHook {
    pub fn start(window: HWND) -> std::result::Result<Self, crate::Error> {
        let target = window.0 as usize;
        let (ready, rx) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("Island outside click".into())
            .spawn(move || {
                DESTINATION.set(HWND(target as *mut _));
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
            thread: Some(thread),
        })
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
