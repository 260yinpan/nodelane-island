//! 按需创建的偏好窗口。入口只投递目标，窗口与后台读写都不占用 Island 的消息泵。
mod chrome;
mod edit;
mod service;
#[cfg(test)]
mod tests;

use crate::{
    Error,
    named_objects::Event,
    native::init_desktop,
    notification_icon,
    render::{Renderer, device_loss},
};
use chrome::{Chrome, PENDING};
use island_core::{
    ReducedMotionPolicy,
    prefs::window::{
        Command, DirectoryEdit, Snapshot, Target,
        ui::{EditKind, Input, Ui},
    },
    view::{Color, Rect, Size},
};
use service::Service;
use std::{
    os::windows::{ffi::OsStringExt, io::BorrowedHandle},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::Instant,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{DirectComposition::DCompositionWaitForCompositorClock, Gdi::ScreenToClient},
        System::Threading::*,
        UI::{Controls::WM_MOUSELEAVE, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{Owned, PWSTR},
};

/// 每次开窗在后台线程新建一个连接。snapshot 排空已就绪的通知并交出最新值。
pub trait Backend: Send {
    fn snapshot(&mut self) -> Snapshot;
    fn command(&mut self, command: Command) -> Result<(), String>;
    fn handles(&self) -> Vec<BorrowedHandle<'_>>;
    fn monitor_point(&self) -> Option<(i32, i32)> {
        None
    }
}

type Factory = dyn Fn() -> Box<dyn Backend> + Send + Sync;

#[derive(Default)]
struct State {
    stopped: bool,
    worker: Option<JoinHandle<()>>,
    signals: Option<Arc<Signals>>,
    request: Option<Target>,
    hwnd: Option<usize>,
    rect: Option<RECT>,
    #[cfg(test)]
    observer: Option<std::sync::mpsc::Sender<tests::Sample>>,
}

struct Signals {
    ui: Event,
    service: Event,
}

pub struct Preferences {
    factory: Arc<Factory>,
    state: Arc<Mutex<State>>,
}

impl Preferences {
    pub fn new(factory: impl Fn() -> Box<dyn Backend> + Send + Sync + 'static) -> Self {
        Self {
            factory: Arc::new(factory),
            state: Arc::default(),
        }
    }

    pub fn open(&self, target: Target) -> Result<(), Error> {
        let mut state = self.state.lock().expect("preferences lifecycle");
        if state.stopped {
            return Err(Error::Check("preferences are shutting down"));
        }
        if let Some(signals) = state.signals.clone() {
            // 前置请求可以合并，但不应覆盖尚未消费的 Channel 或诊断直达。
            if state.request.is_none() || target != Target::Home {
                state.request = Some(target);
            }
            return signals.ui.signal();
        }
        let signals = Arc::new(Signals {
            ui: Event::auto_reset(None)?,
            service: Event::auto_reset(None)?,
        });
        let shared = self.state.clone();
        let wakes = signals.clone();
        let factory = self.factory.clone();
        state.worker = Some(
            thread::Builder::new()
                .name("Island preferences".into())
                .spawn(move || {
                    #[cfg(test)]
                    let _desktop = tests::private_desktop().expect("isolated preferences desktop");
                    let mut target = target;
                    loop {
                        if let Err(error) = run(&shared, &wakes, &factory, target) {
                            tracing::error!(%error, "偏好窗口已关闭");
                        }
                        // 会话和设备已销毁，默认堆仍会跨轮保留空闲页。回收时不持有生命周期锁。
                        if let Err(error) = release_heap_cache() {
                            tracing::debug!(%error, "偏好窗口关闭后未能回收默认堆空闲页");
                        }
                        // 关窗时可能正好收到另一入口的请求。释放旧后端、HWND 和设备后再创建。
                        let mut state = shared.lock().expect("preferences lifecycle");
                        if !state.stopped
                            && let Some(next) = state.request.take()
                        {
                            target = next;
                            continue;
                        }
                        state.signals = None;
                        state.worker = None;
                        break;
                    }
                })?,
        );
        state.signals = Some(signals);
        Ok(())
    }

    pub fn refresh(&self) {
        if let Some(signals) = &self.state.lock().expect("preferences lifecycle").signals {
            let _ = signals.service.signal();
        }
    }

    pub fn shutdown(&self) -> Result<(), Error> {
        let worker = {
            let mut state = self.state.lock().expect("preferences lifecycle");
            state.stopped = true;
            if let Some(signals) = &state.signals {
                signals.ui.signal()?;
            }
            if let Some(hwnd) = state.hwnd {
                // SAFETY: 生命周期锁保护 HWND 直到投递完成。窗口过程也会打断 Shell 的模态循环。
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd as _)), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            state.worker.take()
        };
        if let Some(worker) = worker {
            worker
                .join()
                .map_err(|_| Error::Check("偏好窗口线程异常退出"))?;
        }
        Ok(())
    }
}

impl Drop for Preferences {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

/// 二次启动者持有前台权；将它交给同一可执行文件的托盘所属进程。
pub fn allow_activation() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    // SAFETY: 只查询目标的路径和 PID，不向窗口发送同步消息。进程句柄仅拥有查询权限。
    unsafe {
        let Ok(hwnd) = FindWindowW(notification_icon::CLASS, None) else {
            return;
        };
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return;
        };
        let process = Owned::new(process);
        let mut path = vec![0; 32768];
        let mut len = path.len() as u32;
        if QueryFullProcessImageNameW(
            *process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
        .is_ok()
            && exe.as_os_str() == std::ffi::OsString::from_wide(&path[..len as usize])
        {
            let _ = AllowSetForegroundWindow(pid);
        }
    }
}

fn release_heap_cache() -> windows::core::Result<()> {
    use windows::Win32::System::{
        Memory::{GetProcessHeap, HeapOptimizeResources, HeapSetInformation},
        SystemServices::{
            HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, HEAP_OPTIMIZE_RESOURCES_INFORMATION,
        },
    };
    let options = HEAP_OPTIMIZE_RESOURCES_INFORMATION {
        Version: HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION,
        Flags: 0,
    };
    // SAFETY: 传入非空的默认堆句柄，避免遍历插件私有堆；版本和长度对应同一结构。
    unsafe {
        HeapSetInformation(
            Some(GetProcessHeap()?),
            HeapOptimizeResources,
            Some((&raw const options).cast()),
            size_of_val(&options),
        )
    }
}

fn run(
    shared: &Mutex<State>,
    wakes: &Arc<Signals>,
    factory: &Arc<Factory>,
    target: Target,
) -> Result<(), Error> {
    let _apartment = init_desktop()?;
    let service = Service::start(factory.clone(), wakes.clone())?;
    let rect = shared.lock().expect("preferences lifecycle").rect;
    let mut chrome = Chrome::create(service.monitor, rect)?;
    let hwnd = chrome.window.0;
    shared.lock().expect("preferences lifecycle").hwnd = Some(hwnd.0 as _);
    let result = pump(shared, &wakes.ui, &service, &mut chrome, target);
    let rect = chrome.normal_rect();
    let mut state = shared.lock().expect("preferences lifecycle");
    state.hwnd = None;
    if rect.is_some() {
        state.rect = rect;
    }
    result
}

fn pump(
    shared: &Mutex<State>,
    wake: &Event,
    service: &Service,
    chrome: &mut Chrome,
    first: Target,
) -> Result<(), Error> {
    let hwnd = chrome.window.0;
    if shared.lock().expect("preferences lifecycle").stopped {
        return Ok(());
    }
    // 显式入口先交接焦点，设备初始化和首份后台快照不能推迟 HWND 激活。
    chrome.activate();
    #[cfg(test)]
    let shown = Instant::now();
    let mut page = Page::new(hwnd)?;
    let mut target = Some(first);
    let mut loaded = false;
    let mut moving = false;
    loop {
        let mut dirty = page.messages(hwnd);
        let pending = PENDING.take();
        let stopped = shared.lock().expect("preferences lifecycle").stopped;
        if pending.environment {
            chrome.appearance()?;
            page.editors.refresh_colors();
        }
        dirty |= pending.paint || pending.environment;
        for (msg, w, l) in pending.events {
            dirty |= page.event(hwnd, msg, w, l);
        }
        if pending.close || stopped {
            page.dispatch(hwnd, service, true);
            return Ok(());
        }
        if let Some(snapshot) = service.take() {
            loaded = true;
            page.snapshot = snapshot;
            dirty = true;
        }
        let request = shared.lock().expect("preferences lifecycle").request.take();
        if let Some(next) = request
            && (target.is_none() || next != Target::Home)
        {
            chrome.activate();
            target = Some(next);
        }
        if loaded && let Some(target) = target.take() {
            page.input(Input::Open(target));
            dirty = true;
        }
        if loaded && (dirty || moving) {
            moving = page.draw(chrome, dirty)?;
            #[cfg(test)]
            if let Some(observer) = &shared.lock().unwrap().observer {
                let _ = observer.send(tests::Sample::new(hwnd, &page, moving, shown));
            }
        }
        if page.dispatch(hwnd, service, false) {
            continue;
        }

        // SAFETY: 静止时只等待事件和线程消息；有 UI 或真实预览弹簧才等待合成器节拍。
        unsafe {
            if moving {
                // 动画中下一拍统一消费新快照，避免唤醒事件提前提交、堵住翻转队列。
                let status = NTSTATUS(DCompositionWaitForCompositorClock(None, INFINITE) as i32);
                if status != STATUS_GRAPHICS_PRESENT_OCCLUDED {
                    status.ok()?;
                    continue;
                }
            }
            if MsgWaitForMultipleObjectsEx(
                Some(&[wake.handle()]),
                INFINITE,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            ) == WAIT_FAILED
            {
                return Err(windows::core::Error::from_thread().into());
            }
        }
    }
}

struct Page {
    ui: Ui,
    snapshot: Snapshot,
    editors: edit::Editors,
    renderer: Option<Renderer>,
    scale: f32,
    previous: Instant,
    loading: Option<Rect>,
}

impl Page {
    fn new(hwnd: HWND) -> Result<Self, Error> {
        let scale = chrome::scale(hwnd);
        Ok(Self {
            ui: Ui::default(),
            snapshot: Snapshot::default(),
            editors: edit::Editors::default(),
            renderer: Some(Renderer::preferences(hwnd, scale, false)?),
            scale,
            previous: Instant::now(),
            loading: None,
        })
    }

    fn input(&mut self, input: Input) {
        self.ui.input(&self.snapshot, input);
    }

    fn messages(&mut self, hwnd: HWND) -> bool {
        let mut dirty = false;
        let mut message = MSG::default();
        // SAFETY: 消息只从当前 STA 的队列移除并交给原目标，保留 IME 和系统组合键语义。
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if message.message == WM_QUIT {
                    PENDING.with_borrow_mut(|p| p.close = true);
                    break;
                }
                let edit = self.editors.kind(message.hwnd);
                if message.hwnd == hwnd || edit.is_some() {
                    let key = message.wParam.0 as u32;
                    if matches!(message.message, WM_KEYDOWN | WM_SYSKEYDOWN)
                        && !edit::composing(message.hwnd)
                        && (self.ui.recording()
                            || message.message == WM_KEYDOWN
                                && (edit.is_none() || matches!(key, 9 | 13 | 27)))
                    {
                        self.input(Input::Key {
                            vk: key,
                            modifiers: modifiers(),
                        });
                        dirty = true;
                        continue;
                    }
                    if message.message == WM_MOUSEWHEEL && edit.is_some_and(|k| k != EditKind::Log)
                    {
                        message.hwnd = hwnd;
                    }
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
                // EN_CHANGE 与焦点变更必须早于队列中下一次 Enter、Tab 或单击。
                for (msg, w, l) in PENDING.with_borrow_mut(|p| std::mem::take(&mut p.events)) {
                    dirty |= self.event(hwnd, msg, w, l);
                }
                if PENDING.with_borrow(|p| p.close) {
                    break;
                }
            }
        }
        dirty
    }

    fn event(&mut self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> bool {
        let mut point = chrome::point(l);
        if msg == WM_MOUSEWHEEL {
            // SAFETY: WM_MOUSEWHEEL 携带屏幕坐标，其余鼠标消息已经是客户区坐标。
            unsafe {
                let _ = ScreenToClient(hwnd, &mut point);
            }
        }
        let scale = chrome::scale(hwnd);
        let (x, y) = (point.x as f32 / scale, point.y as f32 / scale);
        let input = match msg {
            WM_LBUTTONDOWN => Input::Down(x, y),
            WM_LBUTTONUP => Input::Up(x, y),
            WM_MOUSEMOVE => Input::Move(x, y),
            WM_MOUSELEAVE => Input::Leave,
            WM_CAPTURECHANGED | WM_CANCELMODE => Input::Cancel,
            WM_MOUSEWHEEL => {
                let mut lines = 0u32;
                // SAFETY: 系统写入一个 UINT。
                unsafe {
                    let _ = SystemParametersInfoW(
                        SPI_GETWHEELSCROLLLINES,
                        0,
                        Some((&raw mut lines).cast()),
                        Default::default(),
                    );
                }
                wheel_input(x, y, w, lines)
            }
            WM_COMMAND => {
                let Some(input) = self.editors.notify(HWND(l.0 as _), (w.0 >> 16) as u32) else {
                    return false;
                };
                input
            }
            _ => return false,
        };
        self.input(input);
        true
    }

    fn dispatch(&mut self, hwnd: HWND, service: &Service, closing: bool) -> bool {
        if closing {
            // 关闭时原生焦点可能已转移；由逻辑焦点提交最后一笔，再让服务排空队列。
            self.input(Input::Blur);
        }
        let mut dirty = false;
        for mut command in self.ui.take_commands() {
            if matches!(command, Command::AddDirectory) {
                if closing {
                    continue;
                }
                match chrome::pick_directory(hwnd) {
                    Ok(Some(path)) => command = Command::PluginDirs(DirectoryEdit::Add(path)),
                    Ok(None) => continue,
                    Err(e) => {
                        self.snapshot.error = Some(format!("打开目录选择器失败：{e}").into());
                        dirty = true;
                        continue;
                    }
                }
            }
            if let Err(error) = service.send(command) {
                self.snapshot.error = Some(error.to_string().into());
                dirty = true;
            }
        }
        if dirty {
            PENDING.with_borrow_mut(|p| p.paint = true);
        }
        dirty
    }

    fn draw(&mut self, chrome: &Chrome, dirty: bool) -> Result<bool, Error> {
        let hwnd = chrome.window.0;
        let mut area = RECT::default();
        // SAFETY: 读取当前 PMv2 设备尺寸；最小化后停止所有偏好绘制与合成器等待。
        unsafe {
            GetClientRect(hwnd, &mut area)?;
            if IsIconic(hwnd).as_bool() || area.right <= 0 || area.bottom <= 0 {
                return Ok(false);
            }
        }
        let pixels = (area.right as u32, area.bottom as u32);
        let scale = chrome::scale(hwnd);
        let size = Size::new(area.right as f32 / scale, area.bottom as f32 / scale);
        let now = Instant::now();
        let dt = now.duration_since(self.previous).as_secs_f32();
        self.previous = now;
        let theme = chrome.theme;
        let reduced = match self.snapshot.environment.reduced_motion {
            ReducedMotionPolicy::System => theme.system_reduced,
            ReducedMotionPolicy::Reduced => true,
            ReducedMotionPolicy::Full => false,
        };
        let base = if chrome.mica {
            Color::rgba(0)
        } else {
            theme.background()
        };
        let draws = self.ui.frame(&self.snapshot, size, theme, dt);
        let retired = self.editors.sync(hwnd, draws, scale)?;
        let mut moving = false;
        for retry in [false, true] {
            if self.renderer.is_none() {
                self.renderer = Some(Renderer::preferences(hwnd, scale, false)?);
            }
            let renderer = self.renderer.as_mut().expect("renderer initialized above");
            if self.scale != scale {
                renderer.set_scale(scale);
                self.scale = scale;
            }
            if dirty && !retry && !renderer.is_valid().unwrap_or(false) {
                self.renderer = None;
                continue;
            }
            // 仅由加载指示器续帧时沿用它的区域。输入、快照、设备变化均使上帧区域失效。
            let region = if dirty || retry { None } else { self.loading };
            let result = renderer.draw_preferences(pixels, region, |painter, previews| {
                moving =
                    painter.preferences(draws, previews, scale, base, reduced, theme.contrast)?;
                Ok(())
            });
            if !retry && result.as_ref().is_err_and(device_loss) {
                // 销毁目标后再给同一 HWND 绑定新设备；重用 UI、EDIT、焦点和当前快照。
                self.renderer = None;
                continue;
            }
            result?;
            break;
        }
        if let Some(key) = retired {
            // 滚出视口的原生输入槽已经销毁；若 Tab 已移交焦点，core 会忽略迟到的失焦。
            self.input(Input::Commit(key));
        }
        self.loading = if moving {
            None
        } else {
            self.ui.loading_region()
        };
        Ok(moving || self.ui.animating())
    }
}

fn wheel_input(x: f32, y: f32, w: WPARAM, lines: u32) -> Input {
    let turns = f32::from((w.0 >> 16) as i16) / WHEEL_DELTA as f32;
    // WinUser.h 的 WHEEL_PAGESCROLL 是 UINT_MAX，不能当成行数相乘。
    if lines == u32::MAX {
        Input::WheelPages { x, y, pages: turns }
    } else {
        Input::Wheel {
            x,
            y,
            lines: turns * lines as f32,
        }
    }
}

fn modifiers() -> u32 {
    // SAFETY: 读取当前消息队列对应时刻的键盘状态，不安装全局钩子。
    let down = |key: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(key.0)) < 0 };
    (u32::from(down(VK_MENU)) * MOD_ALT.0)
        | (u32::from(down(VK_CONTROL)) * MOD_CONTROL.0)
        | (u32::from(down(VK_SHIFT)) * MOD_SHIFT.0)
        | (u32::from(down(VK_LWIN) || down(VK_RWIN)) * MOD_WIN.0)
}
