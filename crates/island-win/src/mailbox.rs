use crate::Error;
use island_core::stage::Input;
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{
        Arc,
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
    wake: Arc<OwnedHandle>,
}

impl InputSender {
    pub fn send(&self, input: Input) -> Result<(), Error> {
        self.queue
            .send(input)
            .map_err(|_| Error::Check("UI input queue closed"))?;
        // SAFETY: The shared event remains live until the last producer and UI drop it.
        unsafe {
            SetEvent(HANDLE(self.wake.as_raw_handle()))?;
        }
        Ok(())
    }
}

pub(crate) fn channel() -> Result<(InputSender, Receiver<Input>, Arc<OwnedHandle>), Error> {
    // SAFETY: CreateEvent returns a fresh owned auto-reset event, closed once by OwnedHandle.
    let wake = Arc::new(unsafe {
        OwnedHandle::from_raw_handle(CreateEventW(None, false, false, PCWSTR::null())?.0)
    });
    let (queue, rx) = mpsc::sync_channel(64);
    Ok((
        InputSender {
            queue,
            wake: wake.clone(),
        },
        rx,
        wake,
    ))
}
