//! Event sources for choosing the Island's single target monitor.
use crate::{Error, native::primary_monitor};
use island_core::MonitorPolicy;
use std::cell::Cell;
use windows::{
    Win32::{
        Devices::HumanInterfaceDevice::{HID_USAGE_GENERIC_MOUSE, HID_USAGE_PAGE_GENERIC},
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{Accessibility::*, Input::*, WindowsAndMessaging::*},
    },
    core::Owned,
};

const FOREGROUND_CHANGED: u32 = WM_APP + 15;
const EVENTS: [u32; 3] = [
    EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MOVESIZEEND,
    EVENT_OBJECT_LOCATIONCHANGE,
];

// OUTOFCONTEXT delivers on the registering UI thread. Taking the destination
// coalesces callbacks until the pump consumes the notification.
thread_local! {
    static FOREGROUND_WAKE: Cell<Option<HWND>> = const { Cell::new(None) };
}

fn foreground_hook(event: u32) -> Result<Owned<HWINEVENTHOOK>, Error> {
    // SAFETY: The static callback runs on this pumping UI thread. Its Owned guard unhooks here.
    let hook = unsafe {
        SetWinEventHook(
            event,
            event,
            None,
            Some(win_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    if hook.is_invalid() {
        return Err(Error::Check("SetWinEventHook failed for display tracking"));
    }
    // SAFETY: This successful registration transfers its unique hook to Owned.
    Ok(unsafe { Owned::new(hook) })
}

unsafe extern "system" fn win_event(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    foreground_event(event, hwnd, object, child, || {
        // SAFETY: These queries only compare USER32 window identities.
        unsafe { GetForegroundWindow() == hwnd && GetAncestor(hwnd, GA_ROOT) == hwnd }
    });
}

fn foreground_event(
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    current_root: impl FnOnce() -> bool,
) {
    if FOREGROUND_WAKE.get().is_some()
        && EVENTS.contains(&event)
        && !hwnd.is_invalid()
        && object == OBJID_WINDOW.0
        && child == CHILDID_SELF as i32
        && current_root()
        && let Some(dest) = FOREGROUND_WAKE.take()
    {
        // SAFETY: The registration is dropped before the UI destroys its destination.
        if unsafe { PostMessageW(Some(dest), FOREGROUND_CHANGED, WPARAM(0), LPARAM(0)) }.is_err() {
            FOREGROUND_WAKE.set(Some(dest));
        }
    }
}

struct ForegroundEvents {
    _hooks: [Owned<HWINEVENTHOOK>; EVENTS.len()],
}

impl ForegroundEvents {
    fn new(hwnd: HWND) -> Result<Self, Error> {
        let [foreground, end, location] = EVENTS;
        let hooks = Self {
            _hooks: [
                foreground_hook(foreground)?,
                foreground_hook(end)?,
                foreground_hook(location)?,
            ],
        };
        FOREGROUND_WAKE.set(Some(hwnd));
        Ok(hooks)
    }
}

impl Drop for ForegroundEvents {
    fn drop(&mut self) {
        FOREGROUND_WAKE.set(None);
    }
}

struct RawMouse;

impl RawMouse {
    fn register(target: HWND, flags: RAWINPUTDEVICE_FLAGS) -> windows::core::Result<()> {
        let device = RAWINPUTDEVICE {
            usUsagePage: HID_USAGE_PAGE_GENERIC,
            usUsage: HID_USAGE_GENERIC_MOUSE,
            dwFlags: flags,
            hwndTarget: target,
        };
        // SAFETY: USER32 copies the mouse descriptor. REMOVE requires a null target.
        unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) }
    }

    fn new(target: HWND) -> windows::core::Result<Self> {
        Self::register(target, RIDEV_INPUTSINK)?;
        Ok(Self)
    }

    fn moved(&self, input: HRAWINPUT) -> bool {
        let mut packet = RAWINPUT::default();
        let mut bytes = size_of::<RAWINPUT>() as u32;
        // SAFETY: The pump still owns this WM_INPUT. The aligned stack buffer fits
        // a mouse packet, and we read the union only after checking size and type.
        unsafe {
            let read = GetRawInputData(
                input,
                RID_INPUT,
                Some((&raw mut packet).cast()),
                &mut bytes,
                size_of::<RAWINPUTHEADER>() as u32,
            );
            read == size_of::<RAWINPUT>() as u32
                && packet.header.dwType == RIM_TYPEMOUSE.0
                && mouse_motion(packet.data.mouse)
        }
    }
}

fn mouse_motion(mouse: RAWMOUSE) -> bool {
    mouse.usFlags.0 & MOUSE_MOVE_ABSOLUTE.0 != 0 || mouse.lLastX != 0 || mouse.lLastY != 0
}

impl Drop for RawMouse {
    fn drop(&mut self) {
        if let Err(error) = Self::register(HWND::default(), RIDEV_REMOVE) {
            tracing::warn!(%error, "failed to remove raw mouse registration");
        }
    }
}

#[derive(Default)]
enum Source {
    #[default]
    Primary,
    Cursor(RawMouse),
    Foreground {
        _events: ForegroundEvents,
    },
}

#[derive(Default)]
pub(crate) struct Tracker {
    source: Source,
    selection: Selection,
}

impl Tracker {
    pub fn policy(&self) -> MonitorPolicy {
        match self.source {
            Source::Primary => MonitorPolicy::Primary,
            Source::Cursor(_) => MonitorPolicy::Cursor,
            Source::Foreground { .. } => MonitorPolicy::Foreground,
        }
    }

    pub fn set_policy(&mut self, policy: MonitorPolicy, hwnd: HWND) -> Result<(), Error> {
        if self.policy() != policy {
            self.source = match policy {
                MonitorPolicy::Primary => Source::Primary,
                MonitorPolicy::Cursor => Source::Cursor(RawMouse::new(hwnd)?),
                MonitorPolicy::Foreground => Source::Foreground {
                    _events: ForegroundEvents::new(hwnd)?,
                },
            };
            self.request();
        }
        Ok(())
    }

    /// Called only for the tracking HWND, before DispatchMessage cleans up WM_INPUT.
    /// Returns true for cursor motion so the reading protection area can also be sampled.
    pub fn message(&mut self, msg: &MSG) -> bool {
        match (&self.source, msg.message) {
            (Source::Cursor(mouse), WM_INPUT) if mouse.moved(HRAWINPUT(msg.lParam.0 as *mut _)) => {
                self.request();
                true
            }
            (Source::Foreground { .. }, FOREGROUND_CHANGED) => {
                // A posted wake can outlive a switch away from and back to this policy.
                if FOREGROUND_WAKE.replace(Some(msg.hwnd)).is_none() {
                    self.request();
                }
                false
            }
            _ => false,
        }
    }

    pub fn request(&mut self) {
        self.selection.pending = true;
    }

    pub fn target(
        &mut self,
        current: Option<HMONITOR>,
        blocked: bool,
        has_expanded_blob: impl FnOnce() -> bool,
        cursor: impl FnOnce() -> Option<POINT>,
    ) -> Option<HMONITOR> {
        let policy = self.policy();
        self.selection
            .next(policy, current, blocked, has_expanded_blob, |p| {
                sample(p, cursor)
            })
    }
}

#[derive(Default)]
struct Selection {
    pending: bool,
}

impl Selection {
    /// None means the last target has disappeared. While pinned, remember only
    /// the need to resample; even the last event's HMONITOR may already be stale.
    fn next(
        &mut self,
        policy: MonitorPolicy,
        current: Option<HMONITOR>,
        interacting: bool,
        has_expanded_blob: impl FnOnce() -> bool,
        sample: impl FnOnce(MonitorPolicy) -> Option<HMONITOR>,
    ) -> Option<HMONITOR> {
        let following = policy != MonitorPolicy::Primary;
        if current.is_none() {
            self.pending = following && (interacting || has_expanded_blob());
            return sample(MonitorPolicy::Primary);
        }
        if following && interacting {
            self.pending = true;
            return None;
        }
        if !self.pending || following && has_expanded_blob() {
            return None;
        }
        self.pending = false;
        sample(policy).filter(|&target| Some(target) != current)
    }
}

fn sample(policy: MonitorPolicy, cursor: impl FnOnce() -> Option<POINT>) -> Option<HMONITOR> {
    let monitor = match policy {
        MonitorPolicy::Primary => primary_monitor(),
        MonitorPolicy::Cursor => {
            let p = cursor()?;
            // SAFETY: The sampled cursor is a physical screen point on this PMv2 thread.
            unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) }
        }
        MonitorPolicy::Foreground => {
            // SAFETY: The HWND is opaque and may disappear between these queries.
            let hwnd = unsafe { GetForegroundWindow() };
            external_window(hwnd)?;
            // SAFETY: USER32 chooses the nearest monitor even for an offscreen window.
            // Recheck activation after the visibility and geometry queries.
            let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
            // SAFETY: Compare opaque HWND identities on the same input desktop.
            (unsafe { GetForegroundWindow() } == hwnd).then_some(monitor)?
        }
    };
    (!monitor.is_invalid()).then_some(monitor)
}

fn shell_class(class: &[u16]) -> bool {
    [
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "MultitaskingViewFrame",
    ]
    .iter()
    .any(|name| class.iter().copied().eq(name.encode_utf16()))
}

fn visible_external(pid: u32, style: WINDOW_STYLE) -> bool {
    pid != 0
        && pid != std::process::id()
        && style.contains(WS_VISIBLE)
        && (style & (WS_MINIMIZE | WS_CHILD)).0 == 0
}

/// Both monitor following and fullscreen detection observe visible external top-level windows.
pub(super) fn external_window(hwnd: HWND) -> Option<WINDOWINFO> {
    let mut info = WINDOWINFO {
        cbSize: size_of::<WINDOWINFO>() as u32,
        ..Default::default()
    };
    let mut pid = 0;
    let mut class = [0; 256];
    let mut cloaked = 0u32;
    // SAFETY: USER32 and DWM write only to our sized stack buffers; failed queries
    // (e.g. an HWND destroyed after activation) do not produce a candidate.
    unsafe {
        if hwnd.is_invalid()
            || GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0
            || GetWindowInfo(hwnd, &mut info).is_err()
            || !visible_external(pid, info.dwStyle)
            || GetAncestor(hwnd, GA_ROOT) != hwnd
            || hwnd == GetDesktopWindow()
            || hwnd == GetShellWindow()
        {
            return None;
        }
        let len = GetClassNameW(hwnd, &mut class) as usize;
        if len == 0
            || shell_class(&class[..len])
            || DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            )
            .is_err()
            || cloaked != 0
        {
            return None;
        }
    }
    Some(info)
}

#[cfg(test)]
#[path = "app/tests/monitor_events.rs"]
mod tests;
