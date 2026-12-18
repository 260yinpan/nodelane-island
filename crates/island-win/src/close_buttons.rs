//! 在前台和显示环境变化时立即提交 DWM 标题栏；标签页由独立 MTA 补充。
use crate::{monitor::external_window, native::Display};
use island_core::view::Rect;
use std::{
    sync::{
        Arc, Mutex,
        mpsc::{self, SyncSender},
    },
    thread,
};
use windows::Win32::{
    Foundation::*,
    Graphics::Dwm::{DWMWA_CAPTION_BUTTON_BOUNDS, DwmGetWindowAttribute},
    System::Com::*,
    UI::WindowsAndMessaging::*,
};

mod tabs;
#[cfg(test)]
mod tests;

pub(super) const CHANGED: u32 = WM_APP + 23;

fn intersection(a: RECT, b: RECT) -> Option<RECT> {
    let r = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.left < r.right && r.top < r.bottom).then_some(r)
}

// DWM 给出整组标题栏按钮相对于窗口（含不可见边框）的边界，不能按按钮数等分。
fn caption(window: RECT, local: RECT) -> Option<RECT> {
    // 部分自绘标题栏只报告右侧锚点和高度。仅对紧贴右上角的零宽矩形，
    // 用标题栏高度估算一个关闭按钮的范围；保留原生按钮组的精确边界。
    let mut local = local;
    if local.left == local.right {
        let height = local.bottom.checked_sub(local.top)?;
        let width = window.right.checked_sub(window.left)?;
        let inset = width.checked_sub(local.right)?;
        if height <= 0 || !(0..=height).contains(&inset) || !(0..=height).contains(&local.top) {
            return None;
        }
        local.left = local.right.checked_sub(height.checked_mul(2)?)?;
        local.right = width;
        local.bottom = local.bottom.checked_add(height / 2)?;
    }
    let r = RECT {
        left: window.left.checked_add(local.left)?,
        top: window.top.checked_add(local.top)?,
        right: window.left.checked_add(local.right)?,
        bottom: window.top.checked_add(local.bottom)?,
    };
    (intersection(window, r) == Some(r)).then_some(r)
}

fn project(d: Display, origin: f32, bounds: RECT) -> Option<Rect> {
    let r = intersection(d.rect, bounds)?;
    Some(Rect::new(
        origin + (r.left - d.rect.left) as f32 / d.scale,
        (r.top - d.rect.top) as f32 / d.scale,
        (r.right - r.left) as f32 / d.scale,
        (r.bottom - r.top) as f32 / d.scale,
    ))
}

#[derive(Clone, Copy, PartialEq)]
struct Source {
    hwnd: usize,
    pid: u32,
    window: RECT,
}

impl Source {
    fn current() -> Option<Self> {
        let hwnd = crate::keyboard::foreground_window();
        let (pid, info) = external_window(hwnd)?;
        Some(Self {
            hwnd: hwnd.0 as usize,
            pid,
            window: info.rcWindow,
        })
    }

    fn caption(self) -> Option<RECT> {
        let mut local = RECT::default();
        // SAFETY: DWM 只写入调用方的 RECT；窗口已销毁时丢弃结果。
        unsafe {
            DwmGetWindowAttribute(
                HWND(self.hwnd as *mut _),
                DWMWA_CAPTION_BUTTON_BOUNDS,
                (&raw mut local).cast(),
                size_of::<RECT>() as u32,
            )
            .ok()?;
        }
        caption(self.window, local)
    }
}

#[derive(Default)]
struct Mailbox {
    generation: u64,
    source: Option<Source>,
    ready: Option<Vec<RECT>>,
    posted: bool,
}

impl Mailbox {
    fn request(&mut self, source: Option<Source>) {
        self.generation = self.generation.wrapping_add(1);
        self.source = source;
        self.ready = None;
    }

    fn publish(&mut self, generation: u64, tabs: Vec<RECT>, post: impl FnOnce() -> bool) {
        if self.generation == generation && self.source.is_some() {
            self.ready = Some(tabs);
            self.posted = self.posted || post();
        }
    }

    fn take(&mut self, current: Option<Source>) -> Option<Vec<RECT>> {
        self.posted = false;
        self.ready.take().filter(|_| self.source == current)
    }
}

#[derive(Default)]
pub(super) struct Watcher {
    mailbox: Arc<Mutex<Mailbox>>,
    signal: Option<Arc<SyncSender<()>>>,
    source: Option<Source>,
    caption: Option<RECT>,
    tabs: Vec<RECT>,
    sent: Vec<Rect>,
}

impl Watcher {
    pub fn start(target: HWND) -> Self {
        let mut watcher = Self::default();
        let mailbox = watcher.mailbox.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        let signal = Arc::new(tx);
        let wake = Arc::downgrade(&signal);
        let target = target.0 as usize;
        let worker = thread::Builder::new()
            .name("Island tab buttons".into())
            .spawn(move || {
                // SAFETY: COM 接口仅在这个 MTA 内使用并在 CoUninitialize 前释放。
                unsafe {
                    if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                        return;
                    }
                    if let Err(error) = tabs::watch(mailbox, wake, rx, HWND(target as *mut _)) {
                        tracing::warn!(%error, "tab button detection unavailable");
                    }
                    CoUninitialize();
                }
            });
        match worker {
            Ok(_) => watcher.signal = Some(signal),
            Err(error) => tracing::warn!(%error, "tab button worker unavailable"),
        }
        watcher
    }

    // Stage 在工作区变更时清空避让快照，即使按钮投影没变也要重新提交。
    pub fn viewport_changed(&mut self) {
        self.sent.clear();
    }

    pub fn refresh(&mut self, d: Display) {
        let source = Source::current().filter(|s| intersection(d.rect, s.window).is_some());
        self.caption = source.and_then(Source::caption);
        if self.source != source {
            self.tabs.clear();
            self.source = source;
        }
        self.mailbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .request(source);
        if let Some(signal) = &self.signal {
            let _ = signal.try_send(());
        }
    }

    pub fn receive(&mut self) {
        let current = Source::current();
        let ready = self
            .mailbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take(current);
        if let Some(tabs) = ready {
            self.tabs = tabs;
        } else if current != self.source {
            self.caption = None;
            self.tabs.clear();
        }
    }

    pub fn snapshot(&mut self, d: Display, origin: f32) -> Option<Vec<Rect>> {
        let buttons = self
            .caption
            .into_iter()
            .chain(self.tabs.iter().copied())
            .filter_map(|r| project(d, origin, r));
        if buttons.clone().eq(self.sent.iter().copied()) {
            return None;
        }
        self.sent.clear();
        self.sent.extend(buttons);
        Some(self.sent.clone())
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // 不等待可能卡在第三方提供程序中的线程。撤销发布资格后才销毁目标 HWND。
        self.mailbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .request(None);
    }
}
