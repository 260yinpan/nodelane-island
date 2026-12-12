use super::edit;
use crate::{
    Error,
    native::{self, Display, DisplayPower, Window},
    notification_icon::capsule,
};
use island_core::{prefs::window::ui::Theme, view::Color};
use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
};
use windows::{
    UI::ViewManagement::{UIColorType, UISettings},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{Com::*, LibraryLoader::GetModuleHandleW, WinRT::RoActivateInstance},
        UI::{
            Controls::{MARGINS, WM_MOUSELEAVE},
            HiDpi::*,
            Input::KeyboardAndMouse::*,
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, Interface, Owned, PCWSTR, RuntimeName, w},
};

const CLASS: PCWSTR = w!("Island.Preferences");
const TITLE: PCWSTR = w!("Island 插件与偏好");
const MIN_WIDTH: f32 = 680.;
const MIN_HEIGHT: f32 = 480.;
const CAPTION: f32 = 40.;

pub(super) struct Chrome {
    _power: DisplayPower,
    pub window: Window,
    _icon: Owned<HICON>,
    pub theme: Theme,
    pub mica: bool,
}

fn initial_rect(work: RECT, scale: f32, last: Option<RECT>) -> RECT {
    let px = |dip: f32| (dip * scale).round() as i32;
    if let Some(r) = last
        && r.left >= work.left
        && r.top >= work.top
        && r.right <= work.right
        && r.bottom <= work.bottom
        && r.right - r.left >= px(MIN_WIDTH)
        && r.bottom - r.top >= px(MIN_HEIGHT)
    {
        return r;
    }
    let width = (work.right - work.left).min(px(880.));
    let height = work.bottom - work.top;
    let clearance = if height < px(740.) { px(64.) } else { px(96.) };
    let left = work.left + (work.right - work.left - width) / 2;
    let top = work.top + clearance.min((height - px(MIN_HEIGHT)).max(0));
    RECT {
        left,
        top,
        right: left + width,
        bottom: (top + px(620.)).min(work.bottom),
    }
}

pub(super) fn scale(hwnd: HWND) -> f32 {
    // SAFETY: 在处理创建期的最小尺寸查询时，窗口的 DPI 可能尚未就绪。
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    dpi.max(96) as f32 / 96.
}

impl Chrome {
    pub fn create(point: Option<(i32, i32)>, last: Option<RECT>) -> Result<Self, Error> {
        PENDING.with(|value| *value.borrow_mut() = Pending::default());
        let (x, y) = point.unwrap_or_default();
        // SAFETY: PMv2 工作区和窗口位置统一用物理屏幕坐标；窗口类及回调一直有效。
        unsafe {
            let display = Display::on(MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTOPRIMARY))?;
            let r = initial_rect(display.work, display.scale, last);
            let instance = GetModuleHandleW(None)?.into();
            let class = WNDCLASSW {
                hInstance: instance,
                lpszClassName: CLASS,
                lpfnWndProc: Some(procedure),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                // DComp 清屏不擦父窗 GDI 表面，WM_ERASEBKGND 交给 DefWindowProc 清零。
                // 扩框内的透明黑透出 Mica，WS_CLIPCHILDREN 保护当前可见的 EDIT。
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(windows::core::Error::from_thread().into());
            }
            let window = Window(CreateWindowExW(
                WS_EX_APPWINDOW,
                CLASS,
                TITLE,
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                None,
                None,
                Some(instance),
                None,
            )?);
            let icon =
                capsule::create(GetSystemMetricsForDpi(SM_CXICON, GetDpiForWindow(window.0)))?;
            SendMessageW(
                window.0,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(icon.0 as _)),
            );
            let mut result = Self {
                _power: DisplayPower::subscribe(window.0)?,
                window,
                _icon: icon,
                theme: Theme::default(),
                mica: false,
            };
            result.appearance()?;
            SetWindowPos(
                result.window.0,
                None,
                0,
                0,
                0,
                0,
                SWP_NOZORDER | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            )?;
            Ok(result)
        }
    }

    pub fn appearance(&mut self) -> Result<(), Error> {
        // SAFETY: 限定在当前 STA 内激活和释放；UISettings::new 的静态工厂缓存
        // 可能跨最后一次 CoUninitialize，下一次开窗将解引用已卸载模块的虚表。
        let settings: UISettings =
            unsafe { RoActivateInstance(&HSTRING::from(UISettings::NAME))?.cast()? };
        let background = settings.GetColorValue(UIColorType::Background)?;
        let accent = settings.GetColorValue(UIColorType::Accent)?;
        let dark = background.R < 128;
        let contrast = native::high_contrast()?;
        self.theme = Theme {
            dark,
            contrast,
            system_reduced: native::reduced_motion()?,
            accent: Color {
                r: accent.R,
                g: accent.G,
                b: accent.B,
                a: 255,
            },
        };
        edit::colors(self.theme);
        let hwnd = self.window.0;
        let mica = contrast.is_none() && settings.AdvancedEffectsEnabled().unwrap_or(false);
        let backdrop = if mica { DWMSBT_MAINWINDOW } else { DWMSBT_NONE };
        // SAFETY: DWM 同步复制传入的 BOOL、枚举和边距；22000 不支持系统背景时用纯色。
        unsafe {
            let dark = i32::from(dark);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast(),
                size_of_val(&dark) as u32,
            );
            self.mica = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&raw const backdrop).cast(),
                size_of_val(&backdrop) as u32,
            )
            .is_ok()
                && mica;
            let margin = if self.mica {
                -1
            } else {
                (CAPTION * scale(hwnd)).round() as i32
            };
            DwmExtendFrameIntoClientArea(
                hwnd,
                &MARGINS {
                    cyTopHeight: margin,
                    ..Default::default()
                },
            )?;
        }
        Ok(())
    }

    pub fn activate(&self) {
        let hwnd = self.window.0;
        // SAFETY: 仅响应显式入口，已最大化时不破坏 Snap 布局或已有的 EDIT 选区。
        unsafe {
            let _ = ShowWindow(
                hwnd,
                if IsIconic(hwnd).as_bool() {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            let _ = SetForegroundWindow(hwnd);
            if !IsChild(hwnd, GetFocus()).as_bool() {
                let _ = SetFocus(Some(hwnd));
            }
        }
    }

    pub fn normal_rect(&self) -> Option<RECT> {
        let hwnd = self.window.0;
        let mut place = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        // SAFETY: 即使在最大化或最小化状态关闭，也保留最近一次的普通窗口矩形。
        // rcNormalPosition 是工作区坐标，屏幕左侧或顶部的任务栏会带来原点偏移。
        unsafe {
            GetWindowPlacement(hwnd, &mut place).ok()?;
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info)
                .ok()
                .ok()?;
            let _ = OffsetRect(
                &mut place.rcNormalPosition,
                info.rcWork.left - info.rcMonitor.left,
                info.rcWork.top - info.rcMonitor.top,
            );
        }
        Some(place.rcNormalPosition)
    }
}

// USER32 可从 SetFocus、EDIT 和原生目录选择器同步重入；在外层消息泵按序消费纯值。
#[derive(Default)]
pub(super) struct Pending {
    pub close: bool,
    pub paint: bool,
    pub environment: bool,
    pub events: Vec<(u32, WPARAM, LPARAM)>,
}

thread_local! {
    pub(super) static PENDING: RefCell<Pending> = RefCell::default();
    static DIALOG: RefCell<Option<IFileOpenDialog>> = const { RefCell::new(None) };
    static CAPTURED: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn point(l: LPARAM) -> POINT {
    POINT {
        x: i32::from(l.0 as i16),
        y: i32::from((l.0 >> 16) as i16),
    }
}

fn frame(hwnd: HWND) -> i32 {
    // SAFETY: 查询当前窗口 DPI 下的系统可调整边框，包含不可见的拖动区。
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

fn hit(hwnd: HWND, l: LPARAM) -> LRESULT {
    let mut p = point(l);
    let mut rect = RECT::default();
    // SAFETY: DWM 已优先处理原生三键，此处只命中边缘、可拖动标题带和客户区。
    let edge = unsafe {
        let _ = ScreenToClient(hwnd, &mut p);
        let _ = GetClientRect(hwnd, &mut rect);
        if IsZoomed(hwnd).as_bool() {
            0
        } else {
            frame(hwnd)
        }
    };
    let value = match (
        p.x < edge,
        p.x >= rect.right - edge,
        p.y < edge,
        p.y >= rect.bottom - edge,
    ) {
        (true, _, true, _) => HTTOPLEFT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, ..) => HTLEFT,
        (_, true, ..) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (_, _, _, true) => HTBOTTOM,
        _ if (p.y as f32) < CAPTION * scale(hwnd) => HTCAPTION,
        _ => HTCLIENT,
    };
    LRESULT(value as isize)
}

// SAFETY: 仅由窗口所属线程的 USER32 调用，不把系统借用的结构指针传到消息泵之外。
unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: 每个指针只在对应系统消息内同步访问，默认过程收到原始参数。
    unsafe {
        let mut result = LRESULT(0);
        if DwmDefWindowProc(hwnd, msg, w, l, &mut result).as_bool() {
            return result;
        }
        match msg {
            WM_NCCALCSIZE if w.0 != 0 => {
                if IsZoomed(hwnd).as_bool() {
                    let r = &mut (*(l.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0];
                    let border = frame(hwnd);
                    r.top += border;
                    r.left += border;
                    r.right -= border;
                    r.bottom -= border;
                }
            }
            WM_NCHITTEST => return hit(hwnd, l),
            WM_GETMINMAXINFO => {
                let info = &mut *(l.0 as *mut MINMAXINFO);
                let dpi = scale(hwnd);
                info.ptMinTrackSize = POINT {
                    x: (MIN_WIDTH * dpi).round() as i32,
                    y: (MIN_HEIGHT * dpi).round() as i32,
                };
            }
            WM_DPICHANGED => {
                let r = &*(l.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                PENDING.with_borrow_mut(|p| p.environment = true);
            }
            WM_SETTINGCHANGE
            | WM_THEMECHANGED
            | WM_SYSCOLORCHANGE
            | WM_DWMCOLORIZATIONCOLORCHANGED
            | WM_DWMCOMPOSITIONCHANGED
            | WM_POWERBROADCAST
            | WM_WTSSESSION_CHANGE
            | WM_DISPLAYCHANGE => {
                PENDING.with_borrow_mut(|p| p.environment = true);
            }
            WM_CLOSE | WM_ENDSESSION if msg == WM_CLOSE || w.0 != 0 => {
                PENDING.with_borrow_mut(|p| p.close = true);
                if let Some(dialog) = DIALOG.take() {
                    let _ = dialog.Close(ERROR_CANCELLED.to_hresult());
                }
                let _ = EndMenu();
                let _ = PostMessageW(Some(hwnd), WM_CANCELMODE, WPARAM(0), LPARAM(0));
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
                PENDING.with_borrow_mut(|p| p.paint = true);
            }
            WM_SIZE => PENDING.with_borrow_mut(|p| p.paint = true),
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => return edit::color_dc(HDC(w.0 as _)),
            WM_COMMAND if l.0 != 0 && !edit::syncing() => {
                PENDING.with_borrow_mut(|p| p.events.push((msg, w, l)));
            }
            WM_CAPTURECHANGED | WM_CANCELMODE if CAPTURED.replace(false) => {
                PENDING.with_borrow_mut(|p| p.events.push((msg, w, l)));
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE | WM_MOUSELEAVE | WM_MOUSEWHEEL => {
                PENDING.with_borrow_mut(|p| p.events.push((msg, w, l)));
                match msg {
                    WM_MOUSEMOVE => {
                        let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            ..Default::default()
                        });
                    }
                    WM_LBUTTONDOWN => {
                        // 先排入 Down，后排失焦，避免「采用外部值」被旧草稿抢先提交。
                        let _ = SetFocus(Some(hwnd));
                        SetCapture(hwnd);
                        CAPTURED.set(true);
                    }
                    WM_LBUTTONUP if CAPTURED.replace(false) => {
                        let _ = ReleaseCapture();
                    }
                    _ => {}
                }
            }
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        if InSendMessageEx(None) != ISMEX_NOSEND {
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        }
        LRESULT(0)
    }
}

pub(super) fn pick_directory(hwnd: HWND) -> windows::core::Result<Option<PathBuf>> {
    // SAFETY: 目录选择器属于当前 STA；Show 的嵌套消息泵期间保留同一 COM 引用供关窗取消。
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST,
        )?;
        DIALOG.set(Some(dialog.clone()));
        let result = dialog.Show(Some(hwnd));
        DIALOG.take();
        if result
            .as_ref()
            .is_err_and(|e| e.code() == ERROR_CANCELLED.to_hresult())
        {
            return Ok(None);
        }
        result?;
        let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = PathBuf::from(OsString::from_wide(name.as_wide()));
        CoTaskMemFree(Some(name.0.cast()));
        Ok(Some(path))
    }
}
