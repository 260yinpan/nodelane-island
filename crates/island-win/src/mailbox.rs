use crate::{Error, HotkeyStatus};
use island_core::{HotkeyConfig, stage::Input};
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, ThreadId},
};
use windows::{
    Win32::{
        Foundation::HANDLE,
        System::Threading::{CreateEventW, SetEvent},
    },
    core::PCWSTR,
};

/// Background producers may wait for space. The UI only drains the bounded queue.
#[derive(Clone)]
pub struct InputSender {
    queue: SyncSender<Message>,
    wake: Arc<Wake>,
}

pub(crate) enum Message {
    Input(Input),
    ApplyHotkey(HotkeyConfig, SyncSender<Result<HotkeyStatus, Error>>),
}

#[derive(Default)]
struct HotkeyState {
    status: HotkeyStatus,
    notify: Option<Weak<dyn Fn() + Send + Sync>>,
}

struct Wake {
    event: OwnedHandle,
    ui: ThreadId,
    quitting: AtomicBool,
    hotkey: Mutex<HotkeyState>,
    monitor_point: Arc<Mutex<(i32, i32)>>,
}

impl Wake {
    fn signal(&self) -> Result<(), Error> {
        // SAFETY: The shared event stays live for the duration of SetEvent.
        unsafe { SetEvent(HANDLE(self.event.as_raw_handle()))? };
        Ok(())
    }
}

impl InputSender {
    pub fn hotkey_status(&self) -> HotkeyStatus {
        self.wake
            .hotkey
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status
    }

    /// 在偏好窗口存续期间订阅注册状态变化。新订阅替换旧订阅，回调在 UI 线程只负责唤醒。
    #[must_use = "保留订阅直至偏好窗口关闭"]
    pub fn subscribe_hotkey(
        &self,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> impl Drop + Send + Sync + 'static {
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(notify);
        self.wake
            .hotkey
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .notify = Some(Arc::downgrade(&notify));
        notify
    }

    /// 仅限后台线程。与配置热改按同一队列顺序注册，独立应答避免读到下一次请求的结果。
    pub fn apply_hotkey(&self, config: HotkeyConfig) -> Result<HotkeyStatus, Error> {
        if thread::current().id() == self.wake.ui {
            return Err(Error::Check(
                "cannot wait for hotkey registration on the UI thread",
            ));
        }
        if self.wake.quitting.load(Ordering::Acquire) {
            return Err(Error::Check("UI shutting down"));
        }
        let (reply, result) = mpsc::sync_channel(1);
        self.enqueue(Message::ApplyHotkey(config, reply))?;
        result
            .recv()
            .map_err(|_| Error::Check("UI input queue closed"))?
    }

    /// 当前目标显示器工作区内的物理屏幕点，可直接用于 MonitorFromPoint。
    pub fn monitor_point(&self) -> (i32, i32) {
        *self
            .wake
            .monitor_point
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub fn send(&self, input: Input) -> Result<(), Error> {
        self.enqueue(Message::Input(input))
    }

    fn enqueue(&self, input: Message) -> Result<(), Error> {
        self.queue
            .send(input)
            .map_err(|_| Error::Check("UI input queue closed"))?;
        self.wake.signal()
    }

    /// Wake this UI loop and request orderly shutdown, even if the input queue is full.
    pub fn quit(&self) -> Result<(), Error> {
        self.wake.quitting.store(true, Ordering::Release);
        self.wake.signal()
    }
}

pub(crate) struct InputReceiver {
    pub queue: Receiver<Message>,
    wake: Arc<Wake>,
}

impl InputReceiver {
    pub fn publish_hotkey(&self, status: HotkeyStatus) {
        let mut state = self.wake.hotkey.lock().unwrap_or_else(|e| e.into_inner());
        if state.status != status {
            state.status = status;
            let notify = state.notify.as_ref().and_then(Weak::upgrade);
            // 回调可重新读取 hotkey_status；窗口关闭后弱引用自然失效。
            drop(state);
            if let Some(notify) = notify {
                notify();
            }
        }
    }

    pub fn quitting(&self) -> bool {
        self.wake.quitting.load(Ordering::Acquire)
    }

    pub fn event(&self) -> &OwnedHandle {
        &self.wake.event
    }
}

pub(crate) fn channel(
    monitor_point: &Arc<Mutex<(i32, i32)>>,
) -> Result<(InputSender, InputReceiver), Error> {
    // SAFETY: CreateEvent returns a fresh owned auto-reset event, closed once by OwnedHandle.
    let event = unsafe {
        OwnedHandle::from_raw_handle(CreateEventW(None, false, false, PCWSTR::null())?.0)
    };
    let wake = Arc::new(Wake {
        event,
        ui: thread::current().id(),
        quitting: AtomicBool::new(false),
        hotkey: Mutex::default(),
        monitor_point: monitor_point.clone(),
    });
    let (queue, rx) = mpsc::sync_channel(64);
    Ok((
        InputSender {
            queue,
            wake: wake.clone(),
        },
        InputReceiver { queue: rx, wake },
    ))
}
