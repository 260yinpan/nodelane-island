use super::*;
use island_core::activity::AlertSnapshot;
use std::{
    env,
    io::{Read, Write},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
};
use windows::Win32::{System::Threading::CREATE_NO_WINDOW, UI::Accessibility::NotifyWinEvent};

const EVENT_SOURCE: &str = "ISLAND_TEST_EXTERNAL_WINEVENT_SOURCE";
const EVENTS: [u32; 5] = [
    EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_CAPTURESTART,
    EVENT_SYSTEM_MOVESIZESTART,
    EVENT_SYSTEM_MENUSTART,
    EVENT_SYSTEM_MENUPOPUPSTART,
];

fn announce_from_hidden_window() -> Result<(), Error> {
    let _desktop = init_desktop()?;
    let window = Window::new(
        w!("Island external WinEvent fixture"),
        WINDOW_EX_STYLE(0),
        RECT::default(),
    )?;
    let mut input = std::io::stdin().lock();
    let mut event = [0u8];
    while input.read(&mut event)? == 1 {
        let event = u32::from(event[0]);
        assert!(EVENTS.contains(&event));
        // SAFETY: This child owns the hidden HWND until the parent closes stdin.
        unsafe { NotifyWinEvent(event, window.0, OBJID_WINDOW.0, CHILDID_SELF as i32) };
    }
    Ok(())
}

fn next_down(input: HWND) -> MSG {
    let end = Instant::now() + Duration::from_secs(5);
    let mut msg = MSG::default();
    loop {
        // SAFETY: Retrieve only DOWN posted to this live HWND, on the thread that owns it.
        if unsafe { PeekMessageW(&mut msg, Some(input), hook::DOWN, hook::DOWN, PM_REMOVE) }
            .as_bool()
        {
            return msg;
        }
        let left = end.saturating_duration_since(Instant::now());
        assert!(
            !left.is_zero(),
            "timed out waiting for the external WinEvent"
        );
        // SAFETY: Wait only for newly posted messages on this thread, with no borrowed handles.
        let status = unsafe {
            MsgWaitForMultipleObjectsEx(
                None,
                left.as_millis() as u32 + 1,
                QS_POSTMESSAGE,
                Default::default(),
            )
        };
        assert_eq!(
            status, WAIT_OBJECT_0,
            "external WinEvent did not reach the production OutsideHook"
        );
    }
}

#[test]
#[ignore = "signals cross-process WinEvents; run alone on a readable input desktop"]
fn external_interaction_winevents_close_only_when_the_cursor_is_outside() -> Result<(), Error> {
    if env::var_os(EVENT_SOURCE).is_some() {
        return announce_from_hidden_window();
    }
    let _desktop = init_desktop()?;
    let mut app = App::new(false)?;
    let mut now = Duration::ZERO;
    app.stage.handle(activity("first", 1), now);
    let active = Owner::Activity(ActivityId::new("region", "first"));
    let mut child = Command::new(env::current_exe()?)
        .args([
            "--exact",
            concat!(
                module_path!(),
                "::external_interaction_winevents_close_only_when_the_cursor_is_outside"
            )
            .trim_start_matches("island_win::"),
            "--ignored",
            "--test-threads=1",
        ])
        .env(EVENT_SOURCE, "1")
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;

    let cases = [(EVENT_SYSTEM_CAPTURESTART, true)]
        .into_iter()
        .chain(EVENTS.map(|event| (event, false)));
    for (event, cover_exit) in cases {
        settle(&mut app.stage, &mut now);
        let clicked = app
            .stage
            .segments(&BlobId::Anchor(Anchor::Dock))
            .next()
            .unwrap()
            .rect
            .midpoint();
        app.stage.handle(Input::Down(clicked, Gesture::Left), now);
        app.stage.handle(Input::Up(clicked), now);
        settle(&mut app.stage, &mut now);
        let banner = (event == EVENT_SYSTEM_MENUPOPUPSTART).then(|| {
            let id = ActivityId::new("region", "queued");
            let alert = AlertSnapshot::new(id.clone(), ActivityViews::default());
            app.stage
                .handle(Input::Command(HostCommand::Alert(Box::new(alert))), now);
            Owner::Alert(id)
        });
        assert_eq!(
            app.stage.arbiter().decision().expanded.as_ref(),
            Some(&active)
        );
        app.sync_hook()?;
        let r = app
            .stage
            .frame()
            .blobs
            .iter()
            .find(|b| matches!(b.id, BlobId::Expanded(_)))
            .unwrap()
            .contour
            .rect();
        for inside in [true, false] {
            let covered = cover_exit && !inside;
            let in_region = inside || covered;
            let p = if in_region {
                r.midpoint()
            } else {
                Point::new(r.midpoint().x, r.bottom() + 24.)
            };
            // Position the unactivatable input HWND around the real cursor. The child stays hidden.
            let mut cursor = POINT::default();
            // SAFETY: The calling thread is on the input desktop and supplies a writable POINT.
            unsafe { GetCursorPos(&mut cursor)? };
            let probe = app.display.screen(p);
            for rect in [&mut app.display.rect, &mut app.display.work] {
                rect.left += cursor.x - probe.x;
                rect.right += cursor.x - probe.x;
                rect.top += cursor.y - probe.y;
                rect.bottom += cursor.y - probe.y;
            }
            app.input_window.position(app.display.work)?;
            app.region
                .update(&app.input_window, app.display, app.stage.frame())?;
            app.input_window.show()?;
            let _cover = if covered {
                let bounds = RECT {
                    left: cursor.x - 2,
                    top: cursor.y - 2,
                    right: cursor.x + 3,
                    bottom: cursor.y + 3,
                };
                let cover = Window::new(w!("Island occlusion"), WINDOW_EX_STYLE(0), bounds)?;
                cover.show()?;
                Some(cover)
            } else {
                None
            };
            let region = OwnedRegion::from_window(app.input_window.0);
            assert_eq!(region.contains(cursor, app.display), in_region);
            assert_eq!(app.input_at(cursor), inside);
            if covered {
                app.pointer_motion(cursor, now)?;
                let deadline = now + Duration::from_millis(450);
                assert_eq!(app.stage.collapse_deadline(), Some(deadline));
                now += Duration::from_millis(10);
                app.pointer_motion(cursor, now)?;
                assert_eq!(app.stage.collapse_deadline(), Some(deadline));
            }
            child.stdin.as_mut().unwrap().write_all(&[event as u8])?;
            let msg = next_down(app.input_window.0);
            let actual = app
                .hook
                .as_ref()
                .unwrap()
                .take_down(&msg)
                .expect("DOWN from this hook installation");
            assert_eq!(
                region.contains(actual, app.display),
                in_region,
                "cursor changed sides during the WinEvent"
            );
            app.pointer_message(&msg, now)?;
            // Same input dispatch, with no clock advance or subsequent Stage expiration.
            let expected = if inside {
                Some(&active)
            } else {
                banner.as_ref()
            };
            assert_eq!(app.stage.arbiter().decision().expanded.as_ref(), expected);
            eprintln!(
                "WinEvent={event} cursor_in_hrgn={in_region} covered={covered} owner_after_dispatch={expected:?}"
            );
            if !inside && let Some(banner) = &banner {
                let hook = app
                    .hook
                    .as_ref()
                    .expect("the revealed banner has its own hook");
                assert!(
                    hook.take_down(&msg).is_none(),
                    "the Activity's hook was retired"
                );
                assert!(
                    app.stage.hit_test(app.display.point(actual)).is_none(),
                    "the duplicate DOWN is also outside the revealed banner"
                );
                // The low-level button and WinEvent can post identical DOWNs for one interaction.
                app.pointer_message(&msg, now)?;
                assert_eq!(
                    app.stage.arbiter().decision().expanded.as_ref(),
                    Some(banner)
                );
                eprintln!("duplicate DOWN from the retired hook left the queued banner open");
            }
        }
        app.sync_hook()?;
    }
    assert!(child.wait()?.success());
    Ok(())
}
