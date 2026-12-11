//! The UI and native producers only hold the inbox lock to edit its bounded queue.
//! A plugin producing many distinct snapshots can wait for outbox space. Revoking
//! its generation releases that wait even if the UI never consumes another command.
use crate::{GenerationState, PluginEvent};
use island_core::activity::{ActivityId, AlertId, HOST_ALERT_CHANNEL, HostCommand};
use std::{
    collections::{HashMap, HashSet, VecDeque, hash_set},
    os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForSingleObject},
};

const CAPACITY: usize = 256;

fn event(manual: bool) -> windows::core::Result<OwnedHandle> {
    // SAFETY: The event is unnamed and returned owned. OwnedHandle closes it exactly once.
    unsafe {
        Ok(OwnedHandle::from_raw_handle(
            CreateEventW(None, manual, false, None)?.0,
        ))
    }
}

fn signal(event: &OwnedHandle) {
    // SAFETY: The borrowed event is live for the duration of SetEvent.
    unsafe { SetEvent(HANDLE(event.as_raw_handle())) }.expect("owned event is valid");
}

/// Round up so that a sub-millisecond timer does not spin. INFINITE is reserved for idle.
pub(crate) fn wait_ms(duration: Duration) -> u32 {
    duration
        .as_nanos()
        .div_ceil(1_000_000)
        .min(u128::from(INFINITE - 1)) as u32
}

struct Incoming {
    queue: VecDeque<PluginEvent>,
    closed: bool,
}

pub(crate) struct Inbox {
    pending: Mutex<Incoming>,
    wake: OwnedHandle,
}

impl Inbox {
    pub fn new() -> windows::core::Result<Self> {
        Ok(Self {
            pending: Mutex::new(Incoming {
                queue: VecDeque::new(),
                closed: false,
            }),
            wake: event(false)?,
        })
    }

    pub fn handle(&self) -> HANDLE {
        HANDLE(self.wake.as_raw_handle())
    }

    pub fn push(&self, event: PluginEvent) -> bool {
        let mut inbox = self.pending.lock().expect("inbox lock");
        if inbox.closed {
            return false;
        }
        let queue = &mut inbox.queue;
        let previous = match &event {
            PluginEvent::Presentation(id, _) => queue
                .iter_mut()
                .find(|e| matches!(e, PluginEvent::Presentation(other, _) if other == id)),
            PluginEvent::Settings(_) => queue
                .iter_mut()
                .find(|e| matches!(e, PluginEvent::Settings(_))),
            _ => None,
        };
        if let Some(slot) = previous {
            *slot = event;
        } else {
            if queue.len() == CAPACITY {
                // Keep the single merged Settings event, and prefer to deliver Alert
                // outcomes over ordinary traffic. Unload always goes through unload().
                let ordinary = queue.iter().position(|e| {
                    !matches!(e, PluginEvent::Settings(_) | PluginEvent::AlertEnded(..))
                });
                let index = match ordinary {
                    Some(i) => i,
                    None if matches!(
                        event,
                        PluginEvent::Settings(_) | PluginEvent::AlertEnded(..)
                    ) =>
                    {
                        queue
                            .iter()
                            .position(|e| matches!(e, PluginEvent::AlertEnded(..)))
                            .expect("a full inbox contains at most one Settings event")
                    }
                    None => return false,
                };
                queue.remove(index);
            }
            let empty = queue.is_empty();
            queue.push_back(event);
            if empty {
                signal(&self.wake);
            }
        }
        true
    }

    pub fn unload(&self) {
        let mut inbox = self.pending.lock().expect("inbox lock");
        if !inbox.closed {
            inbox.closed = true;
            inbox.queue.clear();
            inbox.queue.push_back(PluginEvent::Unload);
            signal(&self.wake);
        }
    }

    pub fn pop(&self) -> Option<PluginEvent> {
        self.pending.lock().expect("inbox lock").queue.pop_front()
    }

    pub fn batch_len(&self) -> usize {
        self.pending.lock().expect("inbox lock").queue.len()
    }

    pub fn finish_batch(&self) {
        let inbox = self.pending.lock().expect("inbox lock");
        if inbox.queue.is_empty() {
            // SAFETY: A different ready handle can win the wait while the inbox event
            // is also signaled. Clear that consumed signal under the producers' lock.
            unsafe { ResetEvent(self.handle()) }.expect("owned event is valid");
        } else {
            signal(&self.wake);
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Subject {
    Activity(ActivityId),
    Alert(AlertId),
}

impl Subject {
    fn of(command: &HostCommand) -> Self {
        match command {
            HostCommand::Upsert(s) => Self::Activity(s.id.clone()),
            HostCommand::End(id) => Self::Activity(id.clone()),
            HostCommand::Alert(s) => Self::Alert(s.id.clone()),
            HostCommand::Dismiss(id) => Self::Alert(id.clone()),
        }
    }

    fn is_host(&self) -> bool {
        matches!(self, Self::Alert(id) if &*id.plugin == HOST_ALERT_CHANNEL)
    }

    fn end(self) -> HostCommand {
        match self {
            Self::Activity(id) => HostCommand::End(id),
            Self::Alert(id) => HostCommand::Dismiss(id),
        }
    }
}

#[derive(Default)]
struct Outgoing {
    closed: bool,
    order: VecDeque<Subject>,
    pending: HashMap<Subject, (u64, HostCommand)>,
    // Only identities actually delivered to the host need retracting on unload.
    published: HashMap<u64, HashSet<Subject>>,
    retiring: VecDeque<hash_set::IntoIter<Subject>>,
}

impl Outgoing {
    fn is_empty(&self) -> bool {
        self.order.is_empty() && self.retiring.is_empty()
    }

    fn discard_generation(&mut self, generation: u64, keep_host_alert: bool) {
        self.order.retain(|key| {
            if !(keep_host_alert && key.is_host())
                && self.pending.get(key).is_some_and(|(g, _)| *g == generation)
            {
                self.pending.remove(key);
                false
            } else {
                true
            }
        });
    }

    fn pop(&mut self) -> Option<HostCommand> {
        if let Some(owners) = self.retiring.front_mut() {
            let command = owners.next().expect("nonempty retirement").end();
            if owners.len() == 0 {
                self.retiring.pop_front();
            }
            return Some(command);
        }
        let key = self.order.pop_front()?;
        let (generation, command) = self
            .pending
            .remove(&key)
            .expect("one command per queued id");
        if !key.is_host() {
            let ids = self.published.entry(generation).or_default();
            match command {
                HostCommand::Upsert(_) | HostCommand::Alert(_) => {
                    ids.insert(key);
                }
                _ => {
                    ids.remove(&key);
                }
            }
        }
        Some(command)
    }
}

pub(crate) struct Outbox {
    queue: Mutex<Outgoing>,
    space: Condvar,
    ready: OwnedHandle,
}

impl Outbox {
    pub fn new() -> windows::core::Result<Self> {
        Ok(Self {
            queue: Mutex::default(),
            space: Condvar::new(),
            ready: event(true)?,
        })
    }

    pub fn sender(self: &Arc<Self>, state: Arc<GenerationState>) -> Sender {
        Sender {
            out: Arc::downgrade(self),
            state,
            retired: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn handle(&self) -> BorrowedHandle<'_> {
        self.ready.as_handle()
    }

    pub fn close(&self) {
        self.queue.lock().expect("outbox lock").closed = true;
        self.space.notify_all();
    }

    fn consumed(&self, q: &Outgoing) {
        if q.is_empty() {
            // SAFETY: The queue lock serializes this reset with every empty-to-ready transition.
            unsafe { ResetEvent(HANDLE(self.ready.as_raw_handle())) }
                .expect("owned event is valid");
        }
        self.space.notify_all();
    }

    pub fn try_recv(&self) -> Option<HostCommand> {
        let mut q = self.queue.lock().expect("outbox lock");
        let command = q.pop()?;
        self.consumed(&q);
        Some(command)
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Option<HostCommand> {
        let start = Instant::now();
        loop {
            if let Some(command) = self.try_recv() {
                return Some(command);
            }
            let left = timeout.checked_sub(start.elapsed())?;
            // SAFETY: ready remains open and signaled while any output is available.
            match unsafe { WaitForSingleObject(HANDLE(self.ready.as_raw_handle()), wait_ms(left)) }
            {
                WAIT_OBJECT_0 | WAIT_TIMEOUT => (),
                _ => unreachable!("waiting on the owned outbox event"),
            }
        }
    }

    pub fn drain(&self) -> Vec<HostCommand> {
        let mut q = self.queue.lock().expect("outbox lock");
        let commands = std::iter::from_fn(|| q.pop()).collect();
        self.consumed(&q);
        commands
    }

    pub fn alert_ended(&self, generation: u64, id: &AlertId) {
        if let Some(ids) = self
            .queue
            .lock()
            .expect("outbox lock")
            .published
            .get_mut(&generation)
        {
            ids.remove(&Subject::Alert(id.clone()));
        }
    }
}

#[derive(Clone)]
pub(crate) struct Sender {
    out: Weak<Outbox>,
    state: Arc<GenerationState>,
    retired: Arc<AtomicBool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Retirement {
    Unload,
    /// The Stage owns the one-second Activity grace period during generation replacement.
    Reload,
}

impl Sender {
    pub fn send(&self, command: HostCommand) {
        let Some(out) = self.out.upgrade() else {
            return;
        };
        let key = Subject::of(&command);
        // Unload callbacks may still fail and deserve the generation's one host Alert.
        // Once abandoned, even that diagnostic belongs only in the log.
        let writable = |q: &Outgoing| {
            !q.closed
                && if key.is_host() {
                    !self.state.abandoned.load(Ordering::Acquire)
                } else {
                    !self.retired.load(Ordering::Acquire)
                }
        };
        let full = |q: &Outgoing| q.pending.len() == CAPACITY && !q.pending.contains_key(&key);
        let mut q = out.queue.lock().expect("outbox lock");
        if full(&q) {
            q = self.state.waiting_for_space(|| {
                out.space
                    .wait_while(q, |q| writable(q) && full(q))
                    .expect("outbox lock")
            });
        }
        if !writable(&q) {
            return;
        }
        let empty = q.is_empty();
        let previous = q.pending.insert(key.clone(), (self.state.handle, command));
        if previous.is_none() {
            q.order.push_back(key);
        }
        if empty {
            signal(&out.ready);
        }
        drop(q);
        drop(previous);
    }

    pub fn abandon(&self) {
        let Some(out) = self.out.upgrade() else {
            return;
        };
        let mut q = out.queue.lock().expect("outbox lock");
        self.state.abandoned.store(true, Ordering::Release);
        q.discard_generation(self.state.handle, false);
        out.consumed(&q);
    }

    pub fn retire(&self) {
        self.retire_as(Retirement::Unload);
    }

    pub fn retire_as(&self, reason: Retirement) {
        let Some(out) = self.out.upgrade() else {
            self.state.stop();
            return;
        };
        let mut q = out.queue.lock().expect("outbox lock");
        if self.retired.swap(true, Ordering::AcqRel) {
            drop(q);
            self.state.stop();
            return;
        }
        q.discard_generation(self.state.handle, true);
        if let Some(mut ids) = q.published.remove(&self.state.handle) {
            if reason == Retirement::Reload {
                ids.retain(|id| matches!(id, Subject::Alert(_)));
            }
            if !ids.is_empty() {
                q.retiring.push_back(ids.into_iter());
            }
        }
        if !q.is_empty() {
            signal(&out.ready);
        }
        out.consumed(&q);
        drop(q);
        self.state.stop();
    }
}
