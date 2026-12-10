use crate::Scene;
use island_core::{Blob, Island, Presentation, TOP_MARGIN};
use std::{
    marker::PhantomData,
    mem::{align_of, size_of},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            Com::*, LibraryLoader::GetModuleHandleW, Power::*, RemoteDesktop::*,
            SystemServices::GUID_SESSION_DISPLAY_STATUS,
        },
        UI::{HiDpi::*, WindowsAndMessaging::*},
    },
    core::{Error, PCWSTR, Result, w},
};

pub(crate) const ENVIRONMENT: u32 = WM_APP + 1;
pub(crate) const CHECK_DEVICE: u32 = WM_APP + 5;
const CLASS: PCWSTR = w!("Island.Blob");
const BASE: WINDOW_EX_STYLE =
    WINDOW_EX_STYLE(WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0);

pub(crate) struct Apartment(PhantomData<*const ()>);

impl Apartment {
    pub fn init() -> Result<Self> {
        // SAFETY: Each owning thread initializes and tears down its own apartment.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        Ok(Self(PhantomData))
    }
}

pub(crate) fn init_desktop() -> Result<Apartment> {
    // SAFETY: Windows allows setting the process default once, including via a manifest.
    unsafe {
        let pmv2 = DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2;
        if let Err(e) = SetProcessDpiAwarenessContext(pmv2)
            && (e.code() != ERROR_ACCESS_DENIED.to_hresult()
                || !AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), pmv2).as_bool())
        {
            return Err(e);
        }
    }
    let apartment = Apartment::init()?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        // SAFETY: NULL names the running executable and IDC_ARROW is a shared cursor.
        hInstance: unsafe { GetModuleHandleW(None)? }.into(),
        // SAFETY: The stock cursor belongs to the system.
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
        lpszClassName: CLASS,
        ..Default::default()
    };
    // SAFETY: The procedure and class name are static for the life of the process.
    unsafe {
        if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(Error::from_thread());
        }
    }
    Ok(apartment)
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: Paired with successful CoInitializeEx on the same thread.
        unsafe { CoUninitialize() };
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: USER32 supplies this live HWND and the message parameters. No borrowed
    // pointers escape a synchronous message, including WM_DPICHANGED's suggested RECT.
    unsafe {
        match msg {
            WM_MOVE if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0 => {
                let _ = PostMessageW(Some(hwnd), ENVIRONMENT, WPARAM(msg as usize), LPARAM(0));
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0 {
                    let _ = PostMessageW(Some(hwnd), CHECK_DEVICE, WPARAM(0), LPARAM(0));
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let monitor = MonitorFromRect(l.0 as *const RECT, MONITOR_DEFAULTTONEAREST);
                let _ = PostMessageW(
                    Some(hwnd),
                    ENVIRONMENT,
                    WPARAM(msg as usize),
                    LPARAM(monitor.0 as isize),
                );
                LRESULT(0)
            }
            WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_POWERBROADCAST | WM_WTSSESSION_CHANGE => {
                let _ = PostMessageW(Some(hwnd), ENVIRONMENT, WPARAM(msg as usize), LPARAM(0));
                LRESULT(0)
            }
            WM_CLOSE => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_CAPTURECHANGED | WM_CANCELMODE => {
                let _ = PostMessageW(Some(hwnd), super::app::CANCEL_PRESS, WPARAM(0), LPARAM(0));
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }
}

pub(crate) struct Window(pub HWND);

pub(crate) struct DisplayPower {
    power: HPOWERNOTIFY,
    session: Option<HWND>,
}

impl DisplayPower {
    pub fn subscribe(hwnd: HWND) -> Result<Self> {
        // SAFETY: The UI owns this HWND for the entire registration. Display-on wakes
        // the message wait even when the compositor clock stopped for a dark screen.
        unsafe {
            let power = RegisterPowerSettingNotification(
                HANDLE(hwnd.0),
                &GUID_SESSION_DISPLAY_STATUS,
                DEVICE_NOTIFY_WINDOW_HANDLE,
            )?;
            let session = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION)
                .ok()
                .map(|()| hwnd);
            Ok(Self { power, session })
        }
    }
}

impl Drop for DisplayPower {
    fn drop(&mut self) {
        // SAFETY: This unique registration is released before its recipient HWND.
        unsafe {
            if let Some(hwnd) = self.session {
                let _ = WTSUnRegisterSessionNotification(hwnd);
            }
            let _ = UnregisterPowerSettingNotification(self.power);
        }
    }
}

impl Window {
    pub fn new(title: PCWSTR, style: WINDOW_EX_STYLE, rect: RECT) -> Result<Self> {
        // SAFETY: The class was registered on this thread. No user pointer or menu is passed.
        let hwnd = unsafe {
            CreateWindowExW(
                BASE | WS_EX_NOREDIRECTIONBITMAP | style,
                CLASS,
                title,
                WS_POPUP,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                None,
                None,
                Some(GetModuleHandleW(None)?.into()),
                None,
            )?
        };
        let window = Self(hwnd);
        if style.contains(WS_EX_LAYERED) {
            // SAFETY: The window has WS_EX_LAYERED and is owned by this thread.
            unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)? };
        }
        Ok(window)
    }

    pub fn show(&self) -> Result<()> {
        // SAFETY: The owned popup is shown without activation; its geometry is unchanged.
        unsafe {
            SetWindowPos(
                self.0,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        }
    }

    pub fn position(&self, r: RECT) -> Result<()> {
        // SAFETY: All coordinates are physical screen pixels for this PMv2 thread.
        unsafe {
            SetWindowPos(
                self.0,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSENDCHANGING | SWP_NOREDRAW | SWP_NOCOPYBITS,
            )
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: The creating thread owns this unique top-level HWND.
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Display {
    pub rect: RECT,
    pub center_x: f32,
    pub monitor_width: f32,
    pub scale: f32,
    pub hz: u32,
}

impl Display {
    pub fn primary() -> Result<Self> {
        // SAFETY: The origin is on the primary monitor in physical desktop coordinates.
        Self::on(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) })
    }

    pub fn on(monitor: HMONITOR) -> Result<Self> {
        // SAFETY: Both structures have their documented sizes and live writable storage.
        unsafe {
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            GetMonitorInfoW(monitor, &mut info.monitorInfo).ok()?;
            let (mut dpi, mut y_dpi) = (0, 0);
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut y_dpi)?;
            let mut mode = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            EnumDisplaySettingsW(
                PCWSTR(info.szDevice.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut mode,
            )
            .ok()?;
            Ok(Self::from_monitor(
                info.monitorInfo.rcMonitor,
                info.monitorInfo.rcWork.top,
                dpi,
                mode.dmDisplayFrequency,
            ))
        }
    }

    fn from_monitor(monitor: RECT, work_top: i32, dpi: u32, hz: u32) -> Self {
        let scale = dpi as f32 / 96.0;
        let monitor_width = (monitor.right - monitor.left) as f32 / scale;
        let width = ((380.0_f32.min(monitor_width - 32.0) + 96.0) * scale).ceil() as i32;
        let height = ((TOP_MARGIN + 144.0 + 48.0) * scale).ceil() as i32;
        let center = (monitor.left + monitor.right) as f32 * 0.5;
        let left = (center - width as f32 * 0.5).floor() as i32;
        let rect = RECT {
            left,
            top: work_top,
            right: left + width,
            bottom: work_top + height,
        };
        Self {
            rect,
            center_x: center - left as f32,
            monitor_width,
            scale,
            hz,
        }
    }

    pub fn width(self) -> u32 {
        (self.rect.right - self.rect.left) as u32
    }
    pub fn height(self) -> u32 {
        (self.rect.bottom - self.rect.top) as u32
    }

    pub fn scene(self, blob: Blob, settled: bool) -> Scene {
        let snap = |v: f32| if settled { v.round() } else { v };
        Scene {
            center_x: snap(self.center_x),
            top: snap(TOP_MARGIN * self.scale),
            width: blob.width * self.scale,
            height: blob.height * self.scale,
            radius: blob.radius * self.scale,
            exponent: blob.exponent,
            hover: blob.hover,
            morph: blob.morph,
            dpi_scale: self.scale,
        }
    }

    pub fn point(self, screen: POINT, scene: &Scene) -> (f32, f32) {
        (
            (screen.x as f32 + 0.5 - self.rect.left as f32 - scene.center_x) / self.scale,
            (screen.y as f32 + 0.5 - self.rect.top as f32 - scene.top) / self.scale + TOP_MARGIN,
        )
    }
}

pub(crate) fn reduced_motion() -> Result<bool> {
    let mut animations = windows::core::BOOL::default();
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes a BOOL to the provided pointer.
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut animations).cast()),
            Default::default(),
        )?
    };
    Ok(!animations.as_bool())
}

pub(crate) struct InputRegion {
    storage: Vec<RECT>,
    installed: Vec<RECT>,
    last_bounds: Option<RECT>,
    progress: Option<(Presentation, u8)>,
    rectangular: bool,
    pub pointer: Option<POINT>,
    compact: Scene,
}

impl InputRegion {
    pub fn new(display: Display) -> Self {
        let capacity = display.height() as usize + size_of::<RGNDATAHEADER>() / size_of::<RECT>();
        Self {
            storage: Vec::with_capacity(capacity),
            installed: Vec::with_capacity(capacity),
            last_bounds: None,
            progress: None,
            rectangular: false,
            pointer: None,
            compact: display.scene(Island::new(display.monitor_width, false).blob(), true),
        }
    }
    /// Install only the SDF interior on the input HWND; its transparent corners belong
    /// to other processes. The independent render HWND retains its entire shadow canvas.
    pub fn update(
        &mut self,
        window: &Window,
        display: Display,
        scene: &Scene,
        presentation: Presentation,
        settled: bool,
    ) -> Result<bool> {
        // The final shape is installed at rest, even if the spring overshoots before settling.
        let expansion = if presentation == Presentation::Expanded {
            ((scene.morph * 4.0) as u8).min(3)
        } else {
            0
        };
        let progress = (presentation, expansion);
        let previous = self.progress.replace(progress);
        if !settled {
            let pointer_row = self.pointer.and_then(|p| {
                let x = p.x.saturating_sub(display.rect.left);
                let y = p.y.saturating_sub(display.rect.top);
                let (left, right) = pixel_span(scene, y)?;
                (left..right).contains(&x).then_some((x, y, left, right))
            });
            let crossed = self.rectangular
                && self.pointer.zip(self.last_bounds).is_some_and(|(p, b)| {
                    let captured =
                        (b.left..b.right).contains(&p.x) && (b.top..b.bottom).contains(&p.y);
                    captured != pointer_row.is_some()
                });
            if previous == Some(progress) && !crossed {
                return Ok(false);
            }
            // SAFETY: The input HWND is live on this thread. Hidden smoke inputs sync at rest.
            if !unsafe { IsWindowVisible(window.0) }.as_bool() {
                return Ok(false);
            }
            if presentation == Presentation::Expanded {
                // The full-height middle rectangle is inside the SDF. A corner pointer uses
                // its own scanline down to the widest row, which stays inside a convex Blob.
                let inner = scene.width * 0.5 - scene.radius;
                let mut bounds = RECT {
                    left: (scene.center_x - inner - 0.5).ceil() as i32,
                    right: (scene.center_x + inner - 0.5).floor() as i32 + 1,
                    top: (scene.top - 0.5).ceil() as i32,
                    bottom: (scene.top + scene.height - 0.5).floor() as i32 + 1,
                };
                if let Some((x, y, left, right)) = pointer_row
                    && !(bounds.left..bounds.right).contains(&x)
                {
                    let middle = (scene.top + scene.height * 0.5 - 0.5).round() as i32;
                    bounds = RECT {
                        left,
                        right,
                        top: y.min(middle),
                        bottom: y.max(middle) + 1,
                    };
                }
                self.position(window, display, bounds)?;
                if self.rectangular {
                    return Ok(false);
                }
                // SAFETY: Clearing the previous HRGN gives this live HWND ordinary rectangular bounds.
                if unsafe { SetWindowRgn(window.0, None, false) } == 0 {
                    return Err(Error::from_thread());
                }
                self.rectangular = true;
                self.installed.clear();
                return Ok(true);
            }
        }
        // Give the shrinking outer band back to the desktop immediately on collapse.
        let s = if !settled
            && presentation == Presentation::Compact
            && scene.width >= self.compact.width
            && scene.height >= self.compact.height
        {
            self.compact
        } else {
            *scene
        };
        let left = (s.center_x - s.width * 0.5).floor() as i32;
        let right = (s.center_x + s.width * 0.5).ceil() as i32;
        let top = s.top.floor() as i32;
        let bottom = (s.top + s.height).ceil() as i32;
        let installed = self.install(window, &s, left, top, right - left, bottom - top)?;
        self.position(
            window,
            display,
            RECT {
                left,
                right,
                top,
                bottom,
            },
        )?;
        self.rectangular = false;
        Ok(installed)
    }

    fn position(&mut self, window: &Window, display: Display, mut bounds: RECT) -> Result<()> {
        bounds.left += display.rect.left;
        bounds.right += display.rect.left;
        bounds.top += display.rect.top;
        bounds.bottom += display.rect.top;
        if self.last_bounds != Some(bounds) {
            window.position(bounds)?;
            self.last_bounds = Some(bounds);
        }
        Ok(())
    }

    fn install(
        &mut self,
        window: &Window,
        s: &Scene,
        left: i32,
        top: i32,
        width: i32,
        height: i32,
    ) -> Result<bool> {
        const HEADER: usize = size_of::<RGNDATAHEADER>() / size_of::<RECT>();
        const {
            assert!(HEADER * size_of::<RECT>() == size_of::<RGNDATAHEADER>());
            assert!(align_of::<RECT>() >= align_of::<RGNDATAHEADER>());
        }
        self.storage.clear();
        self.storage.resize(HEADER, RECT::default());
        for row in 0..height {
            let Some((x0, x1)) = pixel_span(s, top + row) else {
                continue;
            };
            let (x0, x1) = (x0 - left, x1 - left);
            if self.storage.len() > HEADER
                && let Some(last) = self.storage.last_mut()
                && last.left == x0
                && last.right == x1
                && last.bottom == row
            {
                last.bottom += 1;
            } else {
                self.storage.push(RECT {
                    left: x0,
                    right: x1,
                    top: row,
                    bottom: row + 1,
                });
            }
        }
        let rows = self.storage.len() - HEADER;
        if self.installed.get(HEADER..) == Some(&self.storage[HEADER..]) {
            return Ok(false);
        }
        let header = RGNDATAHEADER {
            dwSize: size_of::<RGNDATAHEADER>() as u32,
            iType: RDH_RECTANGLES,
            nCount: rows as u32,
            nRgnSize: (rows * size_of::<RECT>()) as u32,
            rcBound: RECT {
                left: 0,
                right: width,
                top: 0,
                bottom: height,
            },
        };
        // SAFETY: HEADER reserves aligned space immediately followed by sorted, disjoint RECTs.
        // USER32 takes ownership of the HRGN only on successful SetWindowRgn.
        unsafe {
            self.storage
                .as_mut_ptr()
                .cast::<RGNDATAHEADER>()
                .write(header);
            let region = ExtCreateRegion(
                None,
                size_of_val(self.storage.as_slice()) as u32,
                self.storage.as_ptr().cast(),
            );
            if region.is_invalid() {
                return Err(Error::from_thread());
            }
            if SetWindowRgn(window.0, Some(region), false) == 0 {
                let error = Error::from_thread();
                let _ = DeleteObject(region.into());
                return Err(error);
            }
        }
        std::mem::swap(&mut self.installed, &mut self.storage);
        Ok(true)
    }
}

fn pixel_span(s: &Scene, row: i32) -> Option<(i32, i32)> {
    let y = row as f32 + 0.5 - s.top;
    if !(0.0..=s.height).contains(&y) {
        return None;
    }
    let r = s.radius.min(s.width.min(s.height) * 0.5);
    let edge = (r - y.min(s.height - y)).max(0.0);
    let inset = if edge > 0.0 {
        r * (1.0
            - (1.0 - (edge / r).powf(s.exponent))
                .max(0.0)
                .powf(1.0 / s.exponent))
    } else {
        0.0
    };
    let half = s.width * 0.5 - inset;
    let left = (s.center_x - half - 0.5).ceil() as i32;
    let right = (s.center_x + half - 0.5).floor() as i32 + 1;
    (left < right).then_some((left, right))
}

#[cfg(test)]
mod tests {
    use super::*;
    use island_core::Island;

    #[test]
    fn physical_anchor_and_pointer_round_trip_at_three_dpis() {
        let monitor = RECT {
            left: -1921,
            top: -1080,
            right: 0,
            bottom: 0,
        };
        for dpi in [96, 144, 192] {
            let display = Display::from_monitor(monitor, -1032, dpi, 144);
            let island = Island::new(display.monitor_width, false);
            let scene = display.scene(island.blob(), true);
            assert_eq!(display.rect.top, -1032);
            assert_eq!(scene.center_x.fract(), 0.0);
            assert_eq!(scene.top, 8.0 * display.scale);
            assert_eq!(scene.width, 216.0 * display.scale);
            let point = POINT {
                x: display.rect.left + scene.center_x as i32,
                y: display.rect.top + scene.top as i32,
            };
            let half_pixel = 0.5 / display.scale;
            assert_eq!(
                display.point(point, &scene),
                (half_pixel, TOP_MARGIN + half_pixel)
            );
        }
    }
}
