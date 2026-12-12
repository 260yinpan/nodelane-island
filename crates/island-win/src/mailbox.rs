use crate::{Error, HotkeyStatus};
use island_core::stage::Input;
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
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
    queue: SyncSender<Input>,
    wake: Arc<Wake>,
}

struct Wake {
    event: OwnedHandle,
    quitting: AtomicBool,
    hotkey: Mutex<HotkeyStatus>,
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
        *self.wake.hotkey.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn send(&self, input: Input) -> Result<(), Error> {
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
    pub queue: Receiver<Input>,
    wake: Arc<Wake>,
}

impl InputReceiver {
    pub fn publish_hotkey(&self, status: HotkeyStatus) {
        *self.wake.hotkey.lock().unwrap_or_else(|e| e.into_inner()) = status;
    }

    pub fn quitting(&self) -> bool {
        self.wake.quitting.load(Ordering::Acquire)
    }

    pub fn event(&self) -> &OwnedHandle {
        &self.wake.event
    }
}

pub(crate) fn channel() -> Result<(InputSender, InputReceiver), Error> {
    // SAFETY: CreateEvent returns a fresh owned auto-reset event, closed once by OwnedHandle.
    let event = unsafe {
        OwnedHandle::from_raw_handle(CreateEventW(None, false, false, PCWSTR::null())?.0)
    };
    let wake = Arc::new(Wake {
        event,
        quitting: AtomicBool::new(false),
        hotkey: Mutex::default(),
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
