use super::*;
use crate::native::{Window, init_desktop};
use windows::core::w;

const PRIMARY: HMONITOR = HMONITOR(std::ptr::without_provenance_mut(1));
const CURSOR: HMONITOR = HMONITOR(std::ptr::without_provenance_mut(2));
const FOREGROUND: HMONITOR = HMONITOR(std::ptr::without_provenance_mut(3));
const FORMER: HMONITOR = HMONITOR(std::ptr::without_provenance_mut(4));

#[test]
fn each_policy_selects_its_live_target_and_the_same_monitor_needs_no_move() {
    let sample = |p| {
        Some(match p {
            MonitorPolicy::Primary => PRIMARY,
            MonitorPolicy::Cursor => CURSOR,
            MonitorPolicy::Foreground => FOREGROUND,
        })
    };
    for (policy, monitor) in [
        (MonitorPolicy::Primary, PRIMARY),
        (MonitorPolicy::Cursor, CURSOR),
        (MonitorPolicy::Foreground, FOREGROUND),
    ] {
        let mut selection = Selection { pending: true };
        let pinned = policy == MonitorPolicy::Primary;
        let check_frame = || {
            assert!(!pinned, "Primary scanned the frame");
            false
        };
        assert_eq!(
            selection.next(policy, Some(FORMER), pinned, check_frame, sample),
            Some(monitor)
        );
        selection.pending = true;
        assert_eq!(
            selection.next(policy, Some(monitor), pinned, check_frame, sample),
            None
        );
        assert_eq!(
            selection.next(
                policy,
                Some(monitor),
                false,
                || panic!("idle frame scan"),
                |_| panic!("idle resample")
            ),
            None
        );
    }
    let mut selection = Selection { pending: true };
    assert_eq!(
        selection.next(
            MonitorPolicy::Foreground,
            Some(FORMER),
            false,
            || false,
            |_| None
        ),
        None
    );
}

#[test]
fn pinned_follow_policies_coalesce_events_and_resample_only_after_the_last_expanded_frame() {
    for policy in [MonitorPolicy::Cursor, MonitorPolicy::Foreground] {
        let mut selection = Selection::default();
        let latest = Cell::new(CURSOR);
        let samples = Cell::new(0);
        let sample = |p| {
            assert_eq!(p, policy);
            samples.set(samples.get() + 1);
            Some(latest.get())
        };
        for (captured_or_expanded, closing, target) in [
            (true, false, CURSOR),
            (true, true, PRIMARY),
            (false, true, FOREGROUND),
            (false, true, FORMER),
        ] {
            selection.pending = true;
            latest.set(target);
            assert_eq!(
                selection.next(
                    policy,
                    Some(FORMER),
                    captured_or_expanded,
                    || closing,
                    sample
                ),
                None
            );
        }
        assert_eq!(samples.get(), 0);
        latest.set(PRIMARY);
        assert_eq!(
            selection.next(policy, Some(FORMER), false, || false, sample),
            Some(PRIMARY)
        );
        assert_eq!(
            selection.next(policy, Some(PRIMARY), false, || false, sample),
            None
        );
        assert_eq!(samples.get(), 1);
    }
}

#[test]
fn a_missing_target_forces_primary_even_while_following_is_pinned() {
    for policy in [
        MonitorPolicy::Primary,
        MonitorPolicy::Cursor,
        MonitorPolicy::Foreground,
    ] {
        let mut selection = Selection::default();
        assert_eq!(
            selection.next(
                policy,
                None,
                true,
                || panic!("already captured"),
                |p| {
                    assert_eq!(p, MonitorPolicy::Primary);
                    Some(PRIMARY)
                }
            ),
            Some(PRIMARY)
        );
        let next = selection.next(
            policy,
            Some(PRIMARY),
            false,
            || false,
            |p| {
                assert_eq!(p, policy);
                Some(CURSOR)
            },
        );
        assert_eq!(next, (policy != MonitorPolicy::Primary).then_some(CURSOR));
    }
}

#[test]
fn cursor_motion_includes_absolute_origin_but_excludes_relative_button_or_wheel_packets() {
    let buttons = RAWMOUSE {
        Anonymous: RAWMOUSE_0 {
            Anonymous: RAWMOUSE_0_0 {
                usButtonFlags: RI_MOUSE_WHEEL as u16,
                usButtonData: WHEEL_DELTA as u16,
            },
        },
        ..Default::default()
    };
    assert!(!mouse_motion(buttons));
    assert!(mouse_motion(RAWMOUSE {
        lLastX: -1,
        ..buttons
    }));
    assert!(mouse_motion(RAWMOUSE {
        lLastY: 1,
        ..buttons
    }));
    assert!(mouse_motion(RAWMOUSE {
        usFlags: MOUSE_MOVE_ABSOLUTE,
        ..buttons
    }));
}

#[test]
fn only_visible_external_top_level_windows_and_application_classes_are_eligible() {
    assert!(visible_external(u32::MAX, WS_VISIBLE | WS_POPUP));
    for (pid, style) in [
        (0, WS_VISIBLE),
        (std::process::id(), WS_VISIBLE),
        (u32::MAX, WS_POPUP),
        (u32::MAX, WS_VISIBLE | WS_MINIMIZE),
        (u32::MAX, WS_VISIBLE | WS_CHILD),
    ] {
        assert!(!visible_external(pid, style));
    }
    for name in [
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "MultitaskingViewFrame",
    ] {
        assert!(shell_class(&name.encode_utf16().collect::<Vec<_>>()));
    }
    assert!(!shell_class(
        &"CabinetWClass".encode_utf16().collect::<Vec<_>>()
    ));
}

#[test]
fn foreground_callbacks_filter_then_post_one_wake_and_rearm_after_consumption() -> Result<(), Error>
{
    let _desktop = init_desktop()?;
    let window = Window::new(
        w!("Island monitor observation"),
        WINDOW_EX_STYLE(0),
        RECT::default(),
    )?;
    let mut tracker = Tracker::default();
    tracker.set_policy(MonitorPolicy::Foreground, window.0)?;
    assert!(std::mem::take(&mut tracker.selection.pending));
    for (event, source, object, child) in [
        (EVENT_OBJECT_FOCUS, window.0, OBJID_WINDOW, 0),
        (EVENT_SYSTEM_FOREGROUND, HWND::default(), OBJID_WINDOW, 0),
        (EVENT_OBJECT_LOCATIONCHANGE, window.0, OBJID_CLIENT, 0),
        (EVENT_SYSTEM_MOVESIZEEND, window.0, OBJID_WINDOW, 1),
    ] {
        foreground_event(event, source, object.0, child, || {
            panic!("unrelated event queried HWNDs")
        });
    }
    foreground_event(
        EVENT_OBJECT_LOCATIONCHANGE,
        window.0,
        OBJID_WINDOW.0,
        0,
        || false,
    );
    assert_eq!(FOREGROUND_WAKE.get(), Some(window.0));
    let mut msg = MSG::default();
    for first in EVENTS {
        foreground_event(first, window.0, OBJID_WINDOW.0, 0, || true);
        for event in EVENTS {
            foreground_event(event, window.0, OBJID_WINDOW.0, 0, || {
                panic!("wake already pending")
            });
        }
        // SAFETY: Drain only the coalesced notification on the fixture's HWND.
        unsafe {
            assert!(
                PeekMessageW(
                    &mut msg,
                    Some(window.0),
                    FOREGROUND_CHANGED,
                    FOREGROUND_CHANGED,
                    PM_REMOVE
                )
                .as_bool()
            );
            let mut extra = MSG::default();
            assert!(
                !PeekMessageW(
                    &mut extra,
                    Some(window.0),
                    FOREGROUND_CHANGED,
                    FOREGROUND_CHANGED,
                    PM_REMOVE
                )
                .as_bool()
            );
        }
        assert!(!tracker.message(&msg));
        assert_eq!(FOREGROUND_WAKE.get(), Some(window.0));
        assert!(std::mem::take(&mut tracker.selection.pending));
        assert!(!tracker.message(&msg));
        assert!(!tracker.selection.pending);
    }
    tracker.set_policy(MonitorPolicy::Primary, window.0)?;
    assert_eq!(FOREGROUND_WAKE.get(), None);
    Ok(())
}
