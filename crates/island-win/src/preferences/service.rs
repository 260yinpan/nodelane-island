use super::{Command, Error, Factory, Signals, Snapshot};
use crate::native::Apartment;
use std::{
    os::windows::io::AsRawHandle,
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_FAILED},
    System::Threading::{INFINITE, WaitForMultipleObjects},
};

#[derive(Default)]
struct Exchange {
    commands: Vec<Command>,
    latest: Option<Snapshot>,
    closed: bool,
}

pub(super) struct Service {
    data: Arc<Mutex<Exchange>>,
    wakes: Arc<Signals>,
    worker: Option<JoinHandle<()>>,
    pub monitor: Option<(i32, i32)>,
}

impl Service {
    pub fn start(factory: Arc<Factory>, wakes: Arc<Signals>) -> Result<Self, Error> {
        let data = Arc::<Mutex<Exchange>>::default();
        let shared = data.clone();
        let signals = wakes.clone();
        let (start, ready) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("Island preferences service".into())
            .spawn(move || {
                if let Err(error) = serve(factory, &shared, &signals, start) {
                    let mut slot = shared.lock().expect("preferences exchange");
                    slot.closed = true;
                    slot.commands.clear();
                    slot.latest = Some(Snapshot {
                        error: Some(format!("偏好服务已停止：{error}").into()),
                        ..Default::default()
                    });
                    drop(slot);
                    let _ = signals.ui.signal();
                }
            })?;
        // 初始显示器在首份快照前交出，使窗口设备初始化与诊断、图像解码并行。
        Ok(Self {
            data,
            wakes,
            worker: Some(worker),
            monitor: ready.recv().unwrap_or_default(),
        })
    }

    pub fn take(&self) -> Option<Snapshot> {
        self.data
            .lock()
            .expect("preferences exchange")
            .latest
            .take()
    }

    pub fn send(&self, command: Command) -> Result<(), Error> {
        let mut queue = self.data.lock().expect("preferences exchange");
        if queue.closed {
            return Err(Error::Check("偏好服务已停止，请重新打开窗口"));
        }
        // 仅合并相邻同字段滑动；切页和离散操作是不可跨越的提交边界。
        if let (
            Some(Command::Setting {
                plugin: a, key: k, ..
            }),
            Command::Setting {
                plugin: b, key: l, ..
            },
        ) = (queue.commands.last(), &command)
            && a == b
            && k == l
        {
            queue.commands.pop();
        }
        if queue.commands.len() == 64 {
            return Err(Error::Check("偏好服务繁忙，操作未提交，请重试"));
        }
        queue.commands.push(command);
        drop(queue);
        self.wakes.service.signal()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.data.lock().expect("preferences exchange").closed = true;
        let _ = self.wakes.service.signal();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn serve(
    factory: Arc<Factory>,
    data: &Mutex<Exchange>,
    wakes: &Signals,
    start: mpsc::SyncSender<Option<(i32, i32)>>,
) -> Result<(), Error> {
    let _apartment = Apartment::init()?;
    let mut backend = factory();
    let _ = start.send(backend.monitor_point());
    let mut failure = None;
    loop {
        let (commands, closed) = {
            let mut slot = data.lock().expect("preferences exchange");
            (std::mem::take(&mut slot.commands), slot.closed)
        };
        if !commands.is_empty() {
            failure = None;
        }
        for command in commands {
            let result = match command {
                Command::Accessibility => {
                    crate::open_path("ms-settings:easeofaccess-visualeffects".as_ref())
                        .map_err(|err| err.to_string())
                }
                other => backend.command(other),
            };
            if let Err(error) = result {
                failure = Some(Arc::from(error));
            }
        }
        // 关窗前的最后一次失焦仍须提交，服务析构随后释放选择及订阅。
        if closed {
            break;
        }
        let mut snapshot = backend.snapshot();
        if failure.is_some() {
            snapshot.error.clone_from(&failure);
        }
        let previous = data
            .lock()
            .expect("preferences exchange")
            .latest
            .replace(snapshot);
        drop(previous);
        wakes.ui.signal()?;

        let borrowed = backend.handles();
        let mut handles = vec![wakes.service.handle()];
        handles.extend(borrowed.iter().map(|h| HANDLE(h.as_raw_handle())));
        // SAFETY: 后端在等待期间被不可变借用；预览超时和撤销到期也由事件通知。
        if unsafe { WaitForMultipleObjects(&handles, false, INFINITE) } == WAIT_FAILED {
            return Err(windows::core::Error::from_thread().into());
        }
    }
    Ok(())
}
