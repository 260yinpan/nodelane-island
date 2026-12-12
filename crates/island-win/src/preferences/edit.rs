//! 原生子窗只覆盖输入槽内沿；边框、焦点线、鼠标命中和草稿身份归同一份 DIP 布局。
use crate::{Error, native::Window, render::TextLayouts};
use island_core::{
    prefs::window::ui::{Draw, Edit, EditKind, Font, Input, Theme},
    view::{Color, Rect},
};
use std::{cell::Cell, collections::HashMap};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{
            Controls::EM_SETSEL,
            Input::KeyboardAndMouse::*,
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, Owned, w},
};

thread_local! {
    static UPDATING: Cell<bool> = const { Cell::new(false) };
    static COMPOSING: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static COLORS: Cell<(COLORREF, COLORREF)> = const { Cell::new((COLORREF(0), COLORREF(0xffffff))) };
}

pub(super) fn syncing() -> bool {
    UPDATING.get()
}

pub(super) fn composing(hwnd: HWND) -> bool {
    COMPOSING.get() == hwnd
}

pub(super) fn colors(theme: Theme) {
    let text = if let Some(p) = theme.contrast {
        p.window_text
    } else if theme.dark {
        Color::TEXT_PRIMARY
    } else {
        Color::rgb(0x191919)
    };
    let rgb = |c: Color| COLORREF(u32::from_le_bytes([c.r, c.g, c.b, 0]));
    COLORS.set((rgb(text), rgb(theme.elevated())));
}

pub(super) fn color_dc(dc: HDC) -> LRESULT {
    let (ink, base) = COLORS.get();
    // SAFETY: WM_CTLCOLOREDIT/STATIC 的 HDC 只在本次调用有效；系统拥有 DC_BRUSH。
    unsafe {
        SetTextColor(dc, ink);
        SetBkColor(dc, base);
        SetDCBrushColor(dc, base);
        LRESULT(GetStockObject(DC_BRUSH).0 as _)
    }
}

// SAFETY: 只安装在同线程新建的 EDIT 上，不持有宿主对象地址。
unsafe extern "system" fn subclass(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_IME_STARTCOMPOSITION => COMPOSING.set(hwnd),
        WM_IME_ENDCOMPOSITION | WM_NCDESTROY if composing(hwnd) => COMPOSING.set(HWND::default()),
        WM_CHAR if w.0 == 1 && !composing(hwnd) => {
            // SAFETY: 单行 EDIT 的 Ctrl+A；选区完全由系统维护。
            unsafe { SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1))) };
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: 保留系统 IME、剪贴板、密码限制及辅助功能处理。
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

struct Child {
    window: Window,
    kind: EditKind,
    font: Option<Owned<HFONT>>,
    scale: f32,
    bounds: Option<(RECT, RECT)>,
    text: String,
}

impl Child {
    fn new(parent: HWND, kind: EditKind) -> Result<Self, Error> {
        let style = match kind {
            EditKind::Log => {
                WS_VSCROLL | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32)
            }
            EditKind::Secret => WINDOW_STYLE((ES_AUTOHSCROLL | ES_PASSWORD) as u32),
            _ => WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        };
        // SAFETY: 只在父窗的 STA 建立；非 topmost 的 DComp 目标在子窗下方，
        // 无需为 EDIT 启用依赖兼容性清单的分层窗口样式。
        let window = unsafe {
            let child = Window(CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("EDIT"),
                None,
                WS_CHILD | WS_TABSTOP | style,
                0,
                0,
                0,
                0,
                Some(parent),
                None,
                None,
                None,
            )?);
            SetWindowSubclass(child.0, Some(subclass), 1, 0).ok()?;
            child
        };
        Ok(Self {
            window,
            kind,
            font: None,
            scale: 0.,
            bounds: None,
            text: String::new(),
        })
    }

    fn set_font(&mut self, scale: f32) -> Result<(), Error> {
        let (family, font) = if self.kind == EditKind::Log {
            (TextLayouts::mono_family()?, Font::Mono)
        } else {
            (w!("Segoe UI Variable"), Font::Body)
        };
        // SAFETY: WM_SETFONT 同步替换旧字体。新字体的 guard 比 EDIT 活得久。
        unsafe {
            let handle = CreateFontW(
                -(font.size() * scale).round() as i32,
                0,
                0,
                0,
                font.weight().into(),
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                family,
            );
            if handle.is_invalid() {
                return Err(Error::Check("创建偏好输入字体失败"));
            }
            let font = Owned::new(handle);
            SendMessageW(
                self.window.0,
                WM_SETFONT,
                Some(WPARAM(font.0 as _)),
                Some(LPARAM(1)),
            );
            self.font = Some(font);
        }
        self.scale = scale;
        Ok(())
    }

    fn position(&mut self, bounds: (RECT, RECT)) -> Result<(), Error> {
        if self.bounds == Some(bounds) {
            return Ok(());
        }
        let (r, crop) = bounds;
        let hwnd = self.window.0;
        // SAFETY: 整个输入槽跟随内容移动；局部裁剪只改区域，避免重排或破坏选区。
        unsafe {
            SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
            if self.bounds.is_none_or(|(_, old)| old != crop) {
                let region = CreateRectRgnIndirect(&crop);
                if region.is_invalid() {
                    return Err(windows::core::Error::from_thread().into());
                }
                if SetWindowRgn(hwnd, Some(region), true) == 0 {
                    // 仅成功时 USER32 接管区域。
                    let _ = DeleteObject(region.into());
                    return Err(windows::core::Error::from_thread().into());
                }
            }
        }
        self.bounds = Some(bounds);
        Ok(())
    }

    fn sync(&mut self, edit: &Edit, scale: f32, bounds: (RECT, RECT)) -> Result<(), Error> {
        if self.scale != scale {
            self.set_font(scale)?;
        }
        let hwnd = self.window.0;
        // SAFETY: HSTRING 在同步复制期间有效；输入法处于组字阶段时不修改内容。
        unsafe {
            if self.text != edit.value && !composing(hwnd) {
                SetWindowTextW(hwnd, &HSTRING::from(&edit.value))?;
                self.text.clone_from(&edit.value);
            }
            if IsWindowEnabled(hwnd).as_bool() != edit.enabled {
                let _ = EnableWindow(hwnd, edit.enabled);
            }
        }
        self.position(bounds)
    }
}

fn bounds(edit: &Edit, scale: f32) -> Option<(RECT, RECT)> {
    // 无 ComCtl32 v6 清单时 EDIT 不支持提示；未聚焦的空槽让出内沿给 DirectWrite。
    if edit.shows_placeholder() {
        return None;
    }
    let pixels = |r: Rect| {
        let px = |v: f32| (v * scale).round() as i32;
        RECT {
            left: px(r.x),
            top: px(r.y),
            right: px(r.right()),
            bottom: px(r.bottom()),
        }
    };
    let r = pixels(edit.rect);
    let clip = pixels(edit.clip);
    let crop = RECT {
        left: clip.left.max(r.left) - r.left,
        top: clip.top.max(r.top) - r.top,
        right: clip.right.min(r.right) - r.left,
        bottom: clip.bottom.min(r.bottom) - r.top,
    };
    (crop.left < crop.right && crop.top < crop.bottom).then_some((r, crop))
}

#[derive(Default)]
pub(super) struct Editors(HashMap<u64, Child>);

impl Editors {
    pub fn sync(&mut self, hwnd: HWND, draws: &[Draw], scale: f32) -> Result<Option<u64>, Error> {
        // 与用户输入产生的 EN_CHANGE 区分；命令由核心根据焦点转移提交一次。
        UPDATING.set(true);
        let result = self.update(hwnd, draws, scale);
        UPDATING.set(false);
        result
    }

    fn update(&mut self, hwnd: HWND, draws: &[Draw], scale: f32) -> Result<Option<u64>, Error> {
        let visible = draws.iter().filter_map(|draw| match draw {
            Draw::Edit(edit) => bounds(edit, scale).map(|r| (edit, r)),
            _ => None,
        });
        // SAFETY: 销毁聚焦子窗会同步发出 EN_KILLFOCUS，此时正在受控同步，需先记下键。
        let previous = unsafe { GetFocus() };
        let mut retired = None;
        self.0.retain(|key, child| {
            let keep = visible
                .clone()
                .any(|(e, _)| e.id == *key && e.kind == child.kind);
            if !keep && child.window.0 == previous {
                retired = Some(*key);
            }
            keep
        });
        let mut focus = hwnd;
        for (edit, bounds) in visible {
            let child = match self.0.entry(edit.id) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(Child::new(hwnd, edit.kind)?)
                }
                std::collections::hash_map::Entry::Occupied(slot) => slot.into_mut(),
            };
            child.sync(edit, scale, bounds)?;
            if edit.focused && edit.enabled {
                focus = child.window.0;
            }
        }
        // SAFETY: 后台更新不抢前台；Tab 和点击输入槽外沿也能将焦点交给实际 HWND。
        unsafe {
            if GetActiveWindow() == hwnd && GetFocus() != focus {
                let _ = SetFocus(Some(focus));
            }
        }
        Ok(retired)
    }

    pub fn notify(&mut self, hwnd: HWND, code: u32) -> Option<Input> {
        let (&key, child) = self
            .0
            .iter_mut()
            .find(|(_, child)| child.window.0 == hwnd)?;
        Some(match code {
            EN_SETFOCUS => Input::Focus(key),
            EN_KILLFOCUS => Input::Commit(key),
            EN_CHANGE => {
                // SAFETY: 只接受仍映射到当前字段的同线程 EDIT；缓冲区包含末尾 NUL。
                unsafe {
                    let mut text = vec![0; GetWindowTextLengthW(hwnd).max(0) as usize + 1];
                    let n = GetWindowTextW(hwnd, &mut text);
                    child.text = String::from_utf16_lossy(&text[..n as usize]);
                }
                Input::Change(key, child.text.clone())
            }
            _ => return None,
        })
    }

    pub fn kind(&self, hwnd: HWND) -> Option<EditKind> {
        self.0.values().find(|c| c.window.0 == hwnd).map(|c| c.kind)
    }

    pub fn refresh_colors(&self) {
        for child in self.0.values() {
            // SAFETY: 仅重绘当前仍可见的输入控件。
            unsafe {
                let _ = InvalidateRect(Some(child.window.0), None, true);
            }
        }
    }
}
