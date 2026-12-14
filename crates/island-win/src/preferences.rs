//! 宿主只在开窗期间持有一个子进程和一个 Backend；UI 入口永远不读写管道。
mod wire;

use crate::{Error, named_objects::Event, notification_icon};
use island_core::prefs::{
    store::Action,
    window::{Command, Snapshot, Target},
};
use std::{
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, BorrowedHandle},
    },
    process::{Child, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::*,
        UI::WindowsAndMessaging::{
            AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId,
        },
    },
    core::{Owned, PWSTR},
};

pub use crate::{
    native::{Apartment, Display, init_desktop, reduced_motion},
    render::{PreviewRenderer, unpremultiply},
};
pub use wire::Inbox;

pub trait Backend: Send {
    fn snapshot(&mut self) -> Snapshot;
    fn command(&mut self, command: Command) -> Result<(), String>;
    fn handles(&self) -> Vec<BorrowedHandle<'_>>;
    fn monitor_point(&self) -> Option<(i32, i32)> {
        None
    }
}

type Factory = dyn Fn() -> Box<dyn Backend> + Send + Sync;
type Bounds = ((f32, f32), (f32, f32));

pub enum Down {
    Start(String, Target, Option<(i32, i32)>, Option<Bounds>),
    Data(Box<(u64, Snapshot)>),
    Activate(u64, Target),
    Stop,
    Bye,
}

pub enum Up {
    Batch(u64, Vec<Command>),
    Activated(u64),
    Closed(Option<Bounds>),
}

#[derive(Default)]
struct State {
    stopped: bool,
    worker: Option<JoinHandle<()>>,
    wake: Option<Arc<Event>>,
    child: Option<Child>,
    serial: u64,
    request: Option<Target>,
    bounds: Option<Bounds>,
}

#[derive(Default)]
struct Shared(Mutex<State>);

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().expect("preferences lifecycle")
    }
}

pub struct Preferences {
    factory: Arc<Factory>,
    shared: Arc<Shared>,
}

impl Preferences {
    pub fn new(factory: impl Fn() -> Box<dyn Backend> + Send + Sync + 'static) -> Self {
        Self {
            factory: Arc::new(factory),
            shared: Arc::default(),
        }
    }

    pub fn open(&self, target: Target) -> Result<(), Error> {
        let mut state = self.shared.lock();
        if state.stopped {
            return Err(Error::Check("偏好窗口正在关闭"));
        }
        if state.wake.is_some() {
            if state.request.is_none() || target != Target::Home {
                state.request = Some(target);
            }
            state.serial += 1;
            return state.wake.as_ref().expect("active worker").signal();
        }
        let wake = Arc::new(Event::auto_reset(None)?);
        let shared = self.shared.clone();
        let factory = self.factory.clone();
        let event = wake.clone();
        state.worker = Some(
            thread::Builder::new()
                .name("Island preferences".into())
                .spawn(move || {
                    let mut target = target;
                    loop {
                        if let Err(error) = serve(&shared, &event, &*factory, target) {
                            tracing::error!(%error, "偏好进程已停止");
                        }
                        // 只有 GPUI 已经消费的直达请求才会清除；关窗途中收到的请求交给下一代。
                        let mut state = shared.lock();
                        if !state.stopped
                            && let Some(next) = state.request.take()
                        {
                            target = next;
                            continue;
                        }
                        state.wake = None;
                        state.worker = None;
                        break;
                    }
                })?,
        );
        state.wake = Some(wake);
        Ok(())
    }

    pub fn refresh(&self) {
        if let Some(wake) = &self.shared.lock().wake {
            let _ = wake.signal();
        }
    }

    pub fn shutdown(&self) -> Result<(), Error> {
        let worker = {
            let mut state = self.shared.lock();
            state.stopped = true;
            if let Some(wake) = &state.wake {
                wake.signal()?;
            }
            state.worker.take()
        };
        if let Some(worker) = worker {
            // 仅退出时给有效编辑留出排空时间。若系统对话框或图形驱动卡住，仅结束无 VM 的偏好进程。
            let wait = |ms| {
                // SAFETY: JoinHandle 在等待期间持有线程句柄；此时没有持有生命周期锁。
                unsafe { WaitForSingleObject(HANDLE(worker.as_raw_handle()), ms) }
            };
            match wait(5000) {
                WAIT_OBJECT_0 => {}
                WAIT_TIMEOUT => {
                    if let Some(child) = &mut self.shared.lock().child {
                        child.kill()?;
                    }
                    // 断管后只给服务线程一次清理机会；不可在阻塞的后端上无限 join。
                    if wait(1000) != WAIT_OBJECT_0 {
                        return Err(Error::Check("偏好服务未能按时退出"));
                    }
                }
                _ => return Err(windows::core::Error::from_thread().into()),
            }
            worker
                .join()
                .map_err(|_| Error::Check("偏好服务异常退出"))?;
        }
        Ok(())
    }
}

impl Drop for Preferences {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn serve(
    shared: &Shared,
    wake: &Arc<Event>,
    factory: &Factory,
    target: Target,
) -> Result<(), Error> {
    let _apartment = Apartment::init()?;
    let mut backend = factory();
    let path = std::env::current_exe()?.with_file_name("island-preferences.exe");
    let mut child = std::process::Command::new(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let pid = child.id();
    let mut pipe = child.stdin.take().expect("piped stdin");
    let mut replies = child.stdout.take().expect("piped stdout");
    let process = HANDLE(child.as_raw_handle());
    {
        let mut state = shared.lock();
        if state.stopped {
            child.kill()?;
            return Ok(());
        }
        state.child = Some(child);
    }
    let result = (|| {
        // 独立读端使大图下发与最后一批编辑同时到达时不会互等。容量一限制读端预取。
        let (send, receive) = mpsc::sync_channel(1);
        let ready = wake.clone();
        thread::Builder::new()
            .name("Island preferences input".into())
            .spawn(move || {
                loop {
                    let message = Up::read(&mut replies);
                    let end = matches!(message, Err(_) | Ok(Up::Closed(_)));
                    if send.send(message).is_err() || ready.signal().is_err() || end {
                        break;
                    }
                }
            })?;
        let mut out = wire::Output::default();
        let start = Down::Start(
            env!("CARGO_PKG_VERSION").into(),
            target,
            backend.monitor_point(),
            shared.lock().bounds,
        );
        // SAFETY: 只给本次创建、持有进程句柄的子进程前台权。
        unsafe {
            let _ = AllowSetForegroundWindow(pid);
        }
        out.down(&mut pipe, &start)?;
        let mut activated = 0;
        let mut stopping = false;
        let mut through = 0;
        let mut failure = None;
        let mut store_failure = None;
        loop {
            while let Ok(message) = receive.try_recv() {
                match message? {
                    Up::Activated(id) => {
                        let mut state = shared.lock();
                        if state.serial == id {
                            state.request = None;
                        }
                    }
                    Up::Closed(bounds) => {
                        shared.lock().bounds = bounds;
                        return out.down(&mut pipe, &Down::Bye).map_err(Error::from);
                    }
                    Up::Batch(serial, commands) => {
                        if serial <= through || commands.is_empty() || commands.len() > 64 {
                            return Err(Error::Check("无效的偏好命令批次"));
                        }
                        through = serial;
                        if commands.iter().any(|c| {
                            !matches!(
                                c,
                                Command::VisibleChannels(_)
                                    | Command::Store(Action::Visible(_) | Action::Screenshot(_))
                            )
                        }) {
                            failure = None;
                        }
                        for command in commands {
                            let store =
                                matches!(&command, Command::Store(action) if !action.quiet());
                            let result = match command {
                                Command::Accessibility => crate::open_path(
                                    "ms-settings:easeofaccess-visualeffects".as_ref(),
                                )
                                .map_err(|err| err.to_string()),
                                other => backend.command(other),
                            };
                            // 安装转交失败不能被同批无关命令覆盖，也不能误认上次安装回执。
                            if store {
                                store_failure = result.err();
                            } else if let Err(error) = result {
                                failure = Some(Arc::from(error));
                            }
                        }
                    }
                }
            }
            let (stop, serial, request) = {
                let state = shared.lock();
                (state.stopped, state.serial, state.request.clone())
            };
            if stop && !stopping {
                stopping = true;
                out.down(&mut pipe, &Down::Stop)?;
            } else if !stop
                && activated != serial
                && let Some(request) = request
            {
                activated = serial;
                // SAFETY: 二次启动者已把前台权转交托盘，子进程仍由当前服务持有。
                unsafe {
                    let _ = AllowSetForegroundWindow(pid);
                }
                out.down(&mut pipe, &Down::Activate(serial, request))?;
            }
            let mut snapshot = backend.snapshot();
            if let Some(error) = &store_failure {
                Arc::make_mut(&mut snapshot.store).error = Some(error.clone());
            }
            if failure.is_some() {
                snapshot.error.clone_from(&failure);
            }
            out.down(&mut pipe, &Down::Data(Box::new((through, snapshot))))?;
            let borrowed = backend.handles();
            let mut handles = vec![wake.handle()];
            handles.extend(borrowed.iter().map(|h| HANDLE(h.as_raw_handle())));
            // SAFETY: 等待期间后端和唤醒事件保持存活，借用句柄不可被替换。
            if unsafe { WaitForMultipleObjects(&handles, false, INFINITE) } == WAIT_FAILED {
                return Err(windows::core::Error::from_thread().into());
            }
        }
    })();
    drop(pipe);
    // 等待时 Child 留在共享槽，宿主退出仍可终止卡在 GPUI 析构中的进程。
    // SAFETY: 只有本线程取走 Child；shutdown 只调用 kill，不会关闭进程句柄。
    if result.is_ok() && unsafe { WaitForSingleObject(process, 5000) } == WAIT_OBJECT_0 {
        shared.lock().child.take();
        return Ok(());
    }
    if let Some(mut child) = shared.lock().child.take() {
        child.kill()?;
    }
    result.and(Err(Error::Check("偏好进程未能按时退出")))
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
