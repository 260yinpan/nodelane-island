//! GPUI 只在窗口打开期间运行。宿主入口只投递目标，后台服务合并快照。
mod channel_card;
mod channels;
mod environment;
mod form;
mod installed;
mod market;
mod navigation;
mod overview;
mod panel;
mod preview;
mod service;
mod sources;
mod store_detail;
#[cfg(test)]
mod tests;
mod ui;

use crate::{Error, named_objects::Event, native, notification_icon};
use gpui::{prelude::*, *};
use island_core::prefs::window::{Command, Snapshot, Target};
use panel::Panel;
use service::Service;
use std::{
    os::windows::{ffi::OsStringExt, io::BorrowedHandle},
    rc::Rc,
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
};
use ui::layout;
use windows::{
    Win32::{
        Foundation::POINT,
        Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint},
        System::Threading::*,
        UI::WindowsAndMessaging::{
            AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId,
        },
    },
    core::{Owned, PWSTR},
};

// 预览和插件图标都是预乘 BGRA。GPUI 自行预乘，虽借用 RgbaImage 存储，仍按 BGRA 读取。
fn render_image(width: u32, height: u32, mut bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    crate::render::unpremultiply(&mut bgra);
    let buffer = image::RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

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
    bounds: Option<Bounds<Pixels>>,
    #[cfg(test)]
    observer: Option<tests::Observer>,
}

struct Signals {
    ui: async_channel::Sender<()>,
    service: Event,
}

impl Signals {
    fn notify(&self) {
        // 容量一的通道只表示“有更新”，目标与快照各自保留最新值。
        let _ = self.ui.try_send(());
    }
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
            if state.request.is_none() || target != Target::Home {
                state.request = Some(target);
            }
            signals.notify();
            return Ok(());
        }
        let (ui, rx) = async_channel::bounded(1);
        let signals = Arc::new(Signals {
            ui,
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
                        if let Err(error) = run(
                            shared.clone(),
                            wakes.clone(),
                            rx.clone(),
                            factory.clone(),
                            target,
                        ) {
                            tracing::error!(%error, "偏好窗口已关闭");
                        }
                        // 关窗途中收到直达请求时，先释放旧会话和设备，再重开。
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
                signals.notify();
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

fn initial_bounds(
    monitor: Option<(i32, i32)>,
    previous: Option<Bounds<Pixels>>,
) -> Result<Bounds<Pixels>, Error> {
    let display = if let Some((x, y)) = monitor {
        // SAFETY: POINT 按值传递，只查询当前显示器。
        native::Display::on(unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) })?
    } else {
        native::Display::primary()?
    };
    let r = display.work;
    let dip = |v: i32| px(v as f32 / display.scale);
    let work = Bounds::new(
        point(dip(r.left), dip(r.top)),
        size(dip(r.right - r.left), dip(r.bottom - r.top)),
    );
    if let Some(bounds) = previous.filter(|b| b.is_contained_within(&work)) {
        return Ok(bounds);
    }
    let width = layout::DEFAULT
        .width
        .min(work.size.width)
        .max(layout::MIN.width);
    // 留出顶部停靠区；小屏优先保证标题栏和窗口底部可达。
    let height = layout::DEFAULT
        .height
        .min(work.size.height - layout::TOP_CLEARANCE)
        .max(layout::MIN.height);
    let spare = (work.size.height - height).max(Pixels::ZERO);
    Ok(Bounds::new(
        point(
            work.left() + (work.size.width - width) * 0.5,
            work.top() + (spare * 0.5).max(layout::TOP_CLEARANCE).min(spare),
        ),
        size(width, height),
    ))
}

fn run(
    shared: Arc<Mutex<State>>,
    signals: Arc<Signals>,
    rx: async_channel::Receiver<()>,
    factory: Arc<Factory>,
    target: Target,
) -> Result<(), Error> {
    let _apartment = native::init_desktop()?;
    let service = Service::start(factory, signals)?;
    let bounds = initial_bounds(
        service.monitor,
        shared.lock().expect("preferences lifecycle").bounds,
    )?;
    let platform = gpui_windows::WindowsPlatform::new(false).map_err(|error| {
        tracing::error!(%error, "无法初始化 GPUI");
        Error::Check("GPUI 平台初始化失败")
    })?;
    Application::with_platform(Rc::new(platform))
        .with_assets(gpui_kit_assets::Assets)
        .run(move |cx| {
            gpui_component::init(cx);
            gpui_component::set_locale("zh-CN");
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(layout::MIN),
                titlebar: Some(TitlebarOptions {
                    title: Some("Island 插件与偏好".into()),
                    ..Default::default()
                }),
                window_background: WindowBackgroundAppearance::MicaBackdrop,
                ..Default::default()
            };
            let open = cx.open_window(options, move |window, cx| {
                let panel = cx.new(|cx| {
                    let panel = Panel::new(service, target, window, cx);
                    let weak = cx.weak_entity();
                    let state = shared.clone();
                    window.on_window_should_close(cx, move |window, cx| {
                        state.lock().expect("preferences lifecycle").bounds =
                            Some(window.window_bounds().get_bounds());
                        weak.update(cx, |panel, cx| panel.should_close(window, cx))
                            .unwrap_or(true)
                    });
                    cx.spawn_in(window, async move |this, cx| {
                        while rx.recv().await.is_ok() {
                            if this
                                .update_in(cx, |panel, window, cx| {
                                    let mut state = shared.lock().expect("preferences lifecycle");
                                    if state.stopped {
                                        drop(state);
                                        if panel.draft().is_none() {
                                            panel.commit_fields(window, cx);
                                        }
                                        window.remove_window();
                                        return;
                                    }
                                    let request = state.request.take();
                                    drop(state);
                                    panel.refresh(request, window, cx);
                                    #[cfg(test)]
                                    {
                                        let observe = shared.lock().unwrap().observer.take();
                                        if let Some(observe) = observe {
                                            observe(panel, window, cx);
                                        }
                                    }
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    })
                    .detach();
                    panel
                });
                cx.new(|cx| gpui_component::Root::new(panel, window, cx))
            });
            cx.spawn(async move |cx| {
                if let Err(error) = open.await {
                    tracing::error!(%error, "无法打开偏好窗口");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
    Ok(())
}
