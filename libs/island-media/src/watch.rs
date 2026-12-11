use std::{
    collections::BTreeMap,
    ffi::{CStr, CString},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
};
use windows::{
    Foundation::TypedEventHandler,
    Media::Control::{
        CurrentSessionChangedEventArgs, MediaPropertiesChangedEventArgs,
        PlaybackInfoChangedEventArgs, SessionsChangedEventArgs, TimelinePropertiesChangedEventArgs,
    },
    Win32::System::{Com::COINIT_MULTITHREADED, Threading::INFINITE},
    core::{Interface, Result, RuntimeType},
};

use crate::{
    callbacks::Callbacks,
    lua::Host,
    media::{self, Manager, Session, State},
    runtime::{Apartment, Event, Wait, wait_for},
};

pub(crate) type Snapshot = Arc<std::result::Result<Option<State>, String>>;

#[derive(Default)]
struct Cache {
    latest: Option<Snapshot>,
    reads: u64,
}

#[derive(Default)]
struct Route {
    subscribers: usize,
    last_post: Option<u64>,
}

#[derive(Default)]
struct Shared {
    cache: Mutex<Cache>,
    routes: Mutex<BTreeMap<CString, Route>>,
}

impl Shared {
    fn read(&self) -> Option<Snapshot> {
        let mut cache = self.cache.lock().expect("media cache lock");
        let snapshot = cache.latest.clone()?;
        // post has no delivery receipt. Reading the snapshot acknowledges its wakeups.
        cache.reads = cache.reads.wrapping_add(1);
        Some(snapshot)
    }

    fn add(&self, name: CString) {
        let mut routes = self.routes.lock().expect("media routes lock");
        let route = routes.entry(name).or_default();
        route.subscribers += 1;
        route.last_post = None;
    }

    fn remove(&self, name: &CStr) -> bool {
        let mut routes = self.routes.lock().expect("media routes lock");
        if let Some(route) = routes.get_mut(name) {
            route.subscribers -= 1;
            if route.subscribers == 0 {
                routes.remove(name);
            }
        }
        routes.is_empty()
    }

    fn publish(&self, value: Result<Option<State>>, post: impl Fn(&CStr) -> bool) {
        let snapshot = Arc::new(value.map_err(|e| e.to_string()));
        self.notify(Some(snapshot), post);
    }

    // Without a new snapshot, only send the initial notification for newly added watches.
    fn notify(&self, snapshot: Option<Snapshot>, post: impl Fn(&CStr) -> bool) {
        let refresh = snapshot.is_some();
        let mut routes = self.routes.lock().expect("media routes lock");
        let (reads, old) = {
            let mut cache = self.cache.lock().expect("media cache lock");
            (
                cache.reads,
                snapshot.and_then(|new| cache.latest.replace(new)),
            )
        };
        drop(old); // Free potentially large retired artwork outside the cache lock.
        // Keep cancellation ordered with posts while current() only takes the cache lock.
        for (name, route) in routes.iter_mut() {
            if (route.last_post.is_none() || (refresh && route.last_post != Some(reads)))
                && post(name)
            {
                route.last_post = Some(reads);
            }
        }
    }
}

pub(crate) struct Worker {
    shared: Arc<Shared>,
    stop: Arc<Event>,
    added: Arc<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start(host: Host, event: CString) -> Result<Self> {
        let stop = Event::new(true)?;
        let added = Event::new(false)?;
        let shared = Arc::new(Shared::default());
        shared.add(event);
        let worker_stop = stop.clone();
        let subscribed = added.clone();
        let output = shared.clone();
        let thread = thread::Builder::new()
            .name("island.media".into())
            .spawn(move || {
                // A failed manager activation can be retried on the next subscription. Do not
                // wake an idle plugin just to look again for a manager or a session.
                loop {
                    let outcome = listen(&worker_stop, &subscribed, &output, host);
                    if worker_stop.signaled() {
                        break;
                    }
                    if let Err(e) = outcome {
                        output.publish(Err(e), |name| host.post(name));
                    }
                    if wait_for([&worker_stop, &subscribed], INFINITE).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            shared,
            stop,
            added,
            thread: Some(thread),
        })
    }

    pub fn add(&self, name: CString) {
        self.shared.add(name);
        self.added.signal();
    }

    pub fn remove(&self, name: &CStr) -> bool {
        self.shared.remove(name)
    }

    pub fn cached(&self) -> Option<Snapshot> {
        self.shared.read()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.signal();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

type Revoke<S> = fn(&S, i64) -> Result<()>;

struct Events<S> {
    source: S,
    tokens: Vec<(i64, Revoke<S>)>,
}

impl<S: Interface + RuntimeType + 'static> Events<S> {
    fn new(source: S) -> Self {
        Self {
            source,
            tokens: Vec::new(),
        }
    }

    fn subscribe<A: Interface + RuntimeType + 'static>(
        &mut self,
        handler: TypedEventHandler<S, A>,
        add: impl FnOnce(&S, &TypedEventHandler<S, A>) -> Result<i64>,
        revoke: Revoke<S>,
    ) -> Result<()> {
        let token = add(&self.source, &handler)?;
        self.tokens.push((token, revoke));
        Ok(())
    }
}

impl<S> Drop for Events<S> {
    fn drop(&mut self) {
        for (token, revoke) in self.tokens.drain(..) {
            let _ = revoke(&self.source, token);
        }
    }
}

fn bind_session(
    session: Session,
    callbacks: &Callbacks,
    changed: &Arc<Event>,
    playback: &Arc<Event>,
) -> Result<Events<Session>> {
    let mut events = Events::new(session);
    events.subscribe(
        callbacks.changed::<_, MediaPropertiesChangedEventArgs>(changed.clone())?,
        |s, h| s.MediaPropertiesChanged(h),
        Session::RemoveMediaPropertiesChanged,
    )?;
    events.subscribe(
        callbacks.changed::<_, PlaybackInfoChangedEventArgs>(playback.clone())?,
        |s, h| s.PlaybackInfoChanged(h),
        Session::RemovePlaybackInfoChanged,
    )?;
    events.subscribe(
        callbacks.changed::<_, TimelinePropertiesChangedEventArgs>(playback.clone())?,
        |s, h| s.TimelinePropertiesChanged(h),
        Session::RemoveTimelinePropertiesChanged,
    )?;
    Ok(events)
}

fn listen(stop: &Event, added: &Event, shared: &Shared, host: Host) -> Result<()> {
    let _apartment = Apartment::init(COINIT_MULTITHREADED)?;
    let callbacks = Callbacks::new()?;
    let changed = Event::new(false)?;
    let playback = Event::new(false)?;
    let mut manager = Events::new(media::manager(&Wait::new(&callbacks, stop))?);
    manager.subscribe(
        callbacks.changed::<_, SessionsChangedEventArgs>(changed.clone())?,
        |m, h| m.SessionsChanged(h),
        Manager::RemoveSessionsChanged,
    )?;
    manager.subscribe(
        callbacks.changed::<_, CurrentSessionChangedEventArgs>(changed.clone())?,
        |m, h| m.CurrentSessionChanged(h),
        Manager::RemoveCurrentSessionChanged,
    )?;
    let mut bound: Option<Events<Session>> = None;
    let mut track = None;
    loop {
        let wait = Wait::new(&callbacks, stop);
        wait.check()?;
        let value = media::session(&manager.source).and_then(|session| {
            if bound.as_ref().map(|b| &b.source) != session.as_ref() {
                // Also revokes a partially installed set if binding the new session fails.
                bound.take();
                track = None;
                bound = session
                    .map(|s| bind_session(s, &callbacks, &changed, &playback))
                    .transpose()?;
            }
            bound
                .as_ref()
                .map(|b| media::snapshot(&b.source, &wait, track.clone()))
                .transpose()
        });
        if stop.signaled() {
            return Ok(());
        }
        if let Ok(Some(state)) = &value {
            track = Some(state.track.clone());
        }
        shared.publish(value, |name| host.post(name));
        loop {
            match wait_for([stop, &changed, &playback, added], INFINITE)? {
                1 => {
                    track = None;
                    break;
                }
                2 => break,
                _ => shared.notify(None, |name| host.post(name)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn pending_notifications_are_merged_until_read_and_failed_posts_are_retried() {
        let shared = Shared::default();
        shared.add(c"media".to_owned());
        shared.add(c"media".to_owned());
        shared.publish(Ok(None), |_| false);
        let count = Cell::new(0);
        let post = |_: &CStr| {
            count.set(count.get() + 1);
            true
        };
        for _ in 0..300 {
            shared.publish(Ok(None), post);
        }
        assert_eq!(count.get(), 1);
        assert!(matches!(&*shared.read().unwrap(), Ok(None)));
        assert!(!shared.remove(c"media"));
        shared.publish(Ok(None), post);
        assert_eq!(count.get(), 2);
        assert!(shared.remove(c"media"));
        shared.publish(Ok(None), post);
        assert_eq!(count.get(), 2);
    }
}
