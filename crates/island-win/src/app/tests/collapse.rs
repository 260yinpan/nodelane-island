use super::*;
use crate::DesktopProbe;
use island_core::view::Rect;
use std::{panic::resume_unwind, sync::mpsc, thread};
use windows::{
    Win32::System::{StationsAndDesktops::*, Threading::GetCurrentThreadId},
    core::{HSTRING, Owned, PCWSTR},
};

const COLLAPSE_DELAY: Duration = Duration::from_millis(450);
const SCRIPTED_MOUSE: usize = 1 << 24;

// A private desktop has real HWNDs and regions but no hardware cursor. Deliver only the
// specified window messages and suppress low-level input even if the hook thread inherited
// the process desktop. USER32 can also post leaves for its own, unrelated cursor position.
unsafe extern "system" fn private_mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && w.0 == PM_REMOVE.0 as usize {
        // SAFETY: WH_GETMESSAGE supplies a writable MSG until this callback returns.
        let msg = unsafe { &mut *(l.0 as *mut MSG) };
        match msg.message {
            WM_MOUSEMOVE | WM_MOUSELEAVE if msg.wParam.0 == SCRIPTED_MOUSE => {
                msg.wParam = WPARAM(0)
            }
            hook::MOVE
            | hook::DOWN
            | hook::POINTER_INTERACTION
            | hook::WINDOW_INTERACTION
            | WM_MOUSEMOVE
            | WM_MOUSELEAVE => msg.message = WM_NULL,
            _ => {}
        }
    }
    // SAFETY: Forward the original arguments to the remainder of this thread's hook chain.
    unsafe { CallNextHookEx(None, code, w, l) }
}

type Observation = Box<dyn FnMut(&Sample<'_>) -> bool + Send>;

struct Probe {
    requests: mpsc::Receiver<Observation>,
    pending: Option<Observation>,
}

impl DesktopProbe for Probe {
    fn observe(&mut self, sample: Sample<'_>) -> Result<bool, Error> {
        if self.pending.is_none() {
            self.pending = self.requests.try_recv().ok();
        }
        if self
            .pending
            .as_mut()
            .is_some_and(|observe| observe(&sample))
        {
            self.pending = None;
        }
        Ok(false)
    }

    fn deadline(&self) -> Option<Duration> {
        None
    }
}

struct Desktop {
    ui: u32,
    input: InputSender,
    requests: mpsc::Sender<Observation>,
}

impl Desktop {
    // Wake once to register the observation. Only the production loop can make a pending
    // condition true from then on. In particular the test never ticks a collapse timer.
    #[track_caller]
    fn until<R: Send + 'static>(
        &self,
        mut observe: impl FnMut(&Sample<'_>) -> Option<R> + Send + 'static,
    ) -> R {
        let (reply, answer) = mpsc::channel();
        self.requests
            .send(Box::new(move |sample| {
                let Some(result) = observe(sample) else {
                    return false;
                };
                let _ = reply.send(result);
                true
            }))
            .unwrap();
        // SAFETY: The UI's queue exists until the production loop exits.
        unsafe { PostThreadMessageW(self.ui, WM_NULL, WPARAM(0), LPARAM(0)) }.unwrap();
        answer
            .recv_timeout(Duration::from_secs(10))
            .expect("production loop did not reach the requested state")
    }

    fn read<R: Send + 'static>(
        &self,
        mut read: impl FnMut(&Sample<'_>) -> R + Send + 'static,
    ) -> R {
        self.until(move |s| Some(read(s)))
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        // SAFETY: WM_QUIT only stops the fixture's UI thread and lets run_app clean up normally.
        unsafe {
            let _ = PostThreadMessageW(self.ui, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

fn on_desktop(inputs: Vec<Input>, test: impl FnOnce(&Desktop)) -> Result<(), Error> {
    // SAFETY: The new desktop is never displayed. Restore the caller before starting the UI
    // thread, and keep the desktop handle alive until that thread and all its windows exit.
    let desktop = unsafe {
        let id = GetCurrentThreadId();
        let original = GetThreadDesktop(id)?;
        let name = HSTRING::from(format!("Island-collapse-{}-{id}", std::process::id()));
        let desktop = Owned::new(CreateDesktopW(
            &name,
            PCWSTR::null(),
            None,
            Default::default(),
            GENERIC_ALL.0,
            None,
        )?);
        SetThreadDesktop(original)?;
        desktop
    };
    let handle = desktop.0 as usize;
    let (requests, receiver) = mpsc::channel();
    let (ready, started) = mpsc::channel();
    thread::scope(|scope| {
        let ui = scope.spawn(move || {
            // SAFETY: This fresh thread has no windows. The outer scope owns this desktop.
            unsafe { SetThreadDesktop(HDESK(handle as *mut _))? };
            let _apartment = init_desktop()?;
            // SAFETY: GetCurrentThreadId queries the calling UI thread.
            let id = unsafe { GetCurrentThreadId() };
            // SAFETY: No injection is involved. Only this UI thread's retrieved messages are filtered.
            let _mouse = unsafe {
                Owned::new(SetWindowsHookExW(
                    WH_GETMESSAGE,
                    Some(private_mouse),
                    None,
                    id,
                )?)
            };
            CURSOR.set(Some(None));
            let app = App::new(false)?;
            let mut probe = Probe {
                requests: receiver,
                pending: None,
            };
            run_app(
                app,
                Options {
                    stats: false,
                    probe: Some(&mut probe),
                    ..Options::default()
                },
                move |out| {
                    for input in inputs {
                        out.send(input)?;
                    }
                    ready.send((id, out)).expect("fixture controller is alive");
                    Ok(|_| {})
                },
            )
        });
        if let Ok((ui, input)) = started.recv() {
            test(&Desktop {
                ui,
                input,
                requests,
            });
        }
        ui.join().unwrap_or_else(|panic| resume_unwind(panic))
    })
}

fn contour(s: &Sample<'_>, id: BlobId) -> Rect {
    s.stage
        .frame()
        .blobs
        .iter()
        .find(|b| b.id == id)
        .unwrap()
        .contour
        .rect()
}

fn in_region(s: &Sample<'_>, p: Point) -> bool {
    OwnedRegion::from_window(s.input).contains(s.display.screen(p), s.display)
}

fn set_cursor(s: &Sample<'_>, p: Point) {
    CURSOR.set(Some(Some(s.display.screen(p))));
}

fn mouse_message(s: &Sample<'_>, kind: u32, p: Point) {
    set_cursor(s, p);
    let screen = s.display.screen(p);
    let x = (screen.x - s.display.work.left) as u16;
    let y = (screen.y - s.display.work.top) as u16;
    let pos = match kind {
        WM_MOUSEMOVE => LPARAM(((u32::from(y) << 16) | u32::from(x)) as isize),
        WM_MOUSELEAVE => LPARAM(0),
        _ => unreachable!(),
    };
    // SAFETY: Only scalar data is posted to this thread's owned input HWND.
    unsafe { PostMessageW(Some(s.input), kind, WPARAM(SCRIPTED_MOUSE), pos) }.unwrap();
}

fn settled(s: &Sample<'_>) -> bool {
    s.stage.is_settled() && s.stage.next_deadline().is_none() && s.presents() > 0
}

fn click_first(desktop: &Desktop) -> Point {
    desktop.until(|s| {
        if !settled(s) {
            return None;
        }
        let segment = s
            .stage
            .segments(&BlobId::Anchor(Anchor::Dock))
            .next()
            .unwrap();
        assert_eq!(
            segment.owner,
            &Owner::Activity(ActivityId::new("region", "first"))
        );
        let p = Point::new(segment.rect.x + 4., segment.rect.midpoint().y);
        assert!(in_region(s, p));
        mouse_message(s, WM_MOUSEMOVE, p);
        s.click(p).unwrap();
        Some(p)
    })
}

fn is_open(s: &Sample<'_>) -> bool {
    s.stage.arbiter().decision().expanded
        == Some(Owner::Activity(ActivityId::new("region", "first")))
}

fn idle_second(desktop: &Desktop, expanded: bool) {
    let snapshot = |s: &Sample<'_>| (s.now, s.stats.frame, s.presents(), WAITS.get());
    let (start, frames, presents, before) =
        desktop.until(move |s| (is_open(s) == expanded && settled(s)).then(|| snapshot(s)));
    thread::sleep(Duration::from_secs(1));
    let (end, frames_after, presents_after, after) = desktop.read(move |s| {
        assert_eq!(is_open(s), expanded);
        snapshot(s)
    });
    assert!(end - start >= Duration::from_secs(1));
    assert!(
        after.infinite > before.infinite,
        "no production wait completed: {before:?} -> {after:?}"
    );
    assert_eq!(
        (after.finite, after.timeouts),
        (before.finite, before.timeouts)
    );
    assert_eq!((frames_after, presents_after), (frames, presents));
    eprintln!(
        "expanded={expanded} idle_ms={} frames={frames}->{frames_after} presents={presents}->{presents_after} infinite_waits={} finite_waits=0 timeouts=0",
        (end - start).as_millis(),
        after.infinite - before.infinite
    );
}

#[test]
fn fullscreen_settles_hides_both_windows_and_has_no_idle_frame_or_wake() -> Result<(), Error> {
    on_desktop(vec![activity("first", 1)], |desktop| {
        let visible = |s: &Sample<'_>| {
            // SAFETY: The private desktop contains only this fixture's Island.
            unsafe {
                let render = FindWindowW(w!("Island.Blob"), w!("Island")).unwrap();
                (
                    IsWindowVisible(render).as_bool(),
                    IsWindowVisible(s.input).as_bool(),
                )
            }
        };
        desktop.until(move |s| settled(s).then(|| assert_eq!(visible(s), (true, true))));
        desktop.input.send(Input::Fullscreen(true)).unwrap();
        desktop.until(move |s| {
            (s.stage.concealed() && settled(s)).then(|| {
                assert!(s.stage.frame().blobs.is_empty());
                assert_eq!(visible(s), (false, false));
            })
        });
        let snapshot = |s: &Sample<'_>| (s.now, s.stats.frame, s.presents(), WAITS.get());
        let (start, frames, presents, before) = desktop.read(snapshot);
        thread::sleep(Duration::from_secs(1));
        let (end, frames_after, presents_after, after) = desktop.read(snapshot);
        assert!(end - start >= Duration::from_secs(1));
        assert_eq!((frames_after, presents_after), (frames, presents));
        // The controller posts one WM_NULL to take the second snapshot.
        assert_eq!(after.infinite, before.infinite + 1);
        assert_eq!(
            (after.finite, after.timeouts),
            (before.finite, before.timeouts)
        );
        eprintln!(
            "Hidden idle_ms={} frames={frames}->{frames_after} presents={presents}->{presents_after} unsolicited_wakes=0",
            (end - start).as_millis()
        );
        desktop.input.send(Input::Fullscreen(false)).unwrap();
        desktop.until(move |s| {
            (!s.stage.concealed() && settled(s)).then(|| {
                assert_eq!(visible(s), (true, true));
                assert!(s.stats.frame > frames && s.presents() > presents);
            })
        });
    })
}

#[derive(Clone, Copy)]
struct Countdown {
    deadline: Duration,
    frames: u64,
    presents: u64,
    missed_periods: u64,
}

// Change only the sampled screen point, with no hook or window mouse message. A real timeout
// must notice it and arm the 450 ms deadline while the production probe has no deadline.
fn cross_margin(desktop: &Desktop, outside: Point, return_to: Option<Point>) -> Countdown {
    let mut moved = None;
    desktop.until(move |s| {
        assert!(is_open(s));
        let Some((at, timeouts)) = moved else {
            assert!(s.stage.collapse_deadline().is_none());
            set_cursor(s, outside);
            moved = Some((s.now, WAITS.get().timeouts));
            return None;
        };
        let deadline = s.stage.collapse_deadline()?;
        assert!(
            WAITS.get().timeouts > timeouts,
            "no production timeout observed the silent move"
        );
        assert!(deadline >= at + COLLAPSE_DELAY && deadline <= s.now + COLLAPSE_DELAY);
        assert!(s.stage.is_settled(), "measure from the settled Expanded");
        if let Some(p) = return_to {
            assert!(s.now < deadline && !in_region(s, p));
            set_cursor(s, p);
        }
        eprintln!(
            "silent_exit_ms={} collapse_remaining_ms={}",
            (s.now - at).as_millis(),
            deadline.saturating_sub(s.now).as_millis()
        );
        Some(Countdown {
            deadline,
            frames: s.stats.frame,
            presents: s.presents(),
            missed_periods: s.stats.dropped,
        })
    })
}

fn await_collapse(desktop: &Desktop, start: Countdown) {
    let mut closed = None;
    desktop.until(move |s| {
        if is_open(s) {
            assert_eq!(s.stage.collapse_deadline(), Some(start.deadline));
            return None;
        }
        assert!(s.now >= start.deadline, "collapsed early");
        let closed = *closed.get_or_insert(s.now);
        if !settled(s) { return None; }
        let frames = s.stats.frame - start.frames;
        let presents = s.presents() - start.presents;
        assert!(frames > 0 && presents > 0);
        eprintln!("collapse dispatch_late_ms={} spring_to_settled_ms={} frames={frames} presents={presents} missed_periods={}",
            (closed - start.deadline).as_millis(), (s.now - closed).as_millis(), s.stats.dropped - start.missed_periods);
        Some(())
    });
}

#[test]
fn silent_exit_from_the_input_region_rechecks_the_margin_and_cancels_on_return() -> Result<(), Error>
{
    on_desktop(vec![activity("first", 1)], |desktop| {
        click_first(desktop);
        let (inside, margin, return_to, outside) = desktop.until(|s| {
            if !is_open(s) || !settled(s) {
                return None;
            }
            let r = contour(s, BlobId::Expanded(Anchor::Dock));
            let inside = r.midpoint();
            let margin = Point::new(inside.x, r.bottom() + 6.);
            // Adjacent physical pixel centers straddle the 12 DIP limit at this display's DPI.
            let boundary = r.bottom() + 12.;
            let mut last = s.display.screen(Point::new(inside.x, boundary));
            if s.display.point(last).y > boundary {
                last.y -= 1;
            }
            let return_to = s.display.point(last);
            let outside = s.display.point(POINT {
                y: last.y + 1,
                ..last
            });
            assert!(in_region(s, inside));
            assert!(
                [margin, return_to, outside]
                    .into_iter()
                    .all(|p| !in_region(s, p))
            );
            let distance = s.display.point(s.display.screen(margin)).y - r.bottom();
            assert!((1.0..=12.0).contains(&distance));
            assert!(return_to.y <= boundary && outside.y > boundary);
            eprintln!(
                "margin_dip={distance:.2} return_dip={:.2} outside_dip={:.2}",
                return_to.y - r.bottom(),
                outside.y - r.bottom()
            );
            mouse_message(s, WM_MOUSEMOVE, inside);
            Some((inside, margin, return_to, outside))
        });
        idle_second(desktop, true);
        let (left_at, timeouts) = desktop.read(move |s| {
            assert!(in_region(s, inside));
            mouse_message(s, WM_MOUSELEAVE, margin);
            (s.now, WAITS.get().timeouts)
        });
        desktop.until(move |s| {
            assert!(is_open(s) && s.stage.collapse_deadline().is_none());
            if s.now - left_at < COLLAPSE_DELAY {
                return None;
            }
            assert!(WAITS.get().timeouts > timeouts);
            eprintln!(
                "margin_hold_ms={} expanded=true",
                (s.now - left_at).as_millis()
            );
            Some(())
        });
        let old = cross_margin(desktop, outside, Some(return_to));
        desktop.until(move |s| {
            assert!(is_open(s), "return to the margin failed to cancel collapse");
            (s.now >= old.deadline && s.stage.collapse_deadline().is_none()).then_some(())
        });
        let next = cross_margin(desktop, outside, None);
        await_collapse(desktop, next);
        idle_second(desktop, false);
    })
}

#[test]
fn fully_migrated_left_segment_keeps_a_stationary_click_then_collapses_on_a_silent_move()
-> Result<(), Error> {
    let mut first = activity("first", 2);
    let Input::Command(HostCommand::Upsert(a)) = &mut first else {
        unreachable!()
    };
    let element = View::text("Left", TextStyle::Label)
        .frame(Some(96.), None)
        .key("element");
    a.views.compact_leading = Some(element.clone());
    a.views.expanded.center = Some(element);
    on_desktop(vec![first, activity("second", 1)], |desktop| {
        let click = click_first(desktop);
        let start = desktop.until(move |s| {
            if !is_open(s) || !settled(s) {
                return None;
            }
            let dock = BlobId::Anchor(Anchor::Dock);
            let mut segments = s.stage.segments(&dock);
            assert!(segments.next().unwrap().rect.width.abs() < 0.01);
            assert!(segments.next().unwrap().rect.width > 0.);
            assert!(
                !in_region(s, click),
                "the input region must shrink past the original click"
            );
            assert!(click.x < contour(s, dock).x - 12.);
            assert!(click.y < contour(s, BlobId::Expanded(Anchor::Dock)).y - 12.);
            Some((s.now, s.stats.frame, s.presents()))
        });
        thread::sleep(Duration::from_secs(1));
        desktop.read(move |s| {
            assert!(is_open(s) && s.stage.collapse_deadline().is_none());
            assert!(s.now - start.0 >= Duration::from_secs(1));
            assert_eq!((s.stats.frame, s.presents()), (start.1, start.2));
            eprintln!(
                "left_segment stationary_ms={} outside_hrgn=true frames={}->{} presents={}->{}",
                (s.now - start.0).as_millis(),
                start.1,
                s.stats.frame,
                start.2,
                s.presents()
            );
        });
        let outside = Point::new(click.x - 24., click.y);
        let deadline = cross_margin(desktop, outside, None);
        await_collapse(desktop, deadline);
    })
}
