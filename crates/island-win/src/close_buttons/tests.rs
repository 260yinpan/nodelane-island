use super::tabs::{container, tab_close};
use super::*;
use windows::Win32::UI::Accessibility::{
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_TabControlTypeId,
};

#[test]
fn pending_wake_delivers_only_the_latest_matching_generation() {
    let source = Some(Source {
        hwnd: 1,
        pid: 2,
        window: rect(0, 0, 800, 600),
    });
    let mut m = Mailbox::default();
    m.request(source);
    let old = m.generation;
    m.publish(old, vec![rect(10, 0, 30, 20)], || true);
    m.request(source);
    m.publish(old, vec![], || panic!("stale result"));
    assert!(m.ready.is_none());
    let fresh = vec![rect(30, 0, 50, 20)];
    m.publish(m.generation, fresh.clone(), || panic!("duplicate wake"));
    assert_eq!(m.take(source), Some(fresh));
    m.publish(m.generation, vec![], || false);
    assert!(!m.posted);
    m.publish(m.generation, vec![], || true);
    assert_eq!(m.take(None), None);
    m.request(None);
    m.publish(old, vec![], || panic!("retired source"));
    assert!(m.ready.is_none());
}

#[test]
fn reproject_on_scale_change_and_clear_after_loss_once() {
    let monitor = rect(0, 0, 1600, 900);
    let mut d = Display {
        rect: monitor,
        work: monitor,
        scale: 1.,
        hz: 60,
    };
    let mut w = Watcher::default();
    w.tabs.push(rect(20, 4, 44, 28));
    w.caption = Some(rect(100, 0, 240, 40));
    assert_eq!(w.snapshot(d, 0.).unwrap().len(), 2);
    assert!(w.snapshot(d, 0.).is_none());
    w.viewport_changed();
    assert_eq!(w.snapshot(d, 0.).unwrap().len(), 2);
    d.scale = 2.;
    assert_eq!(
        w.snapshot(d, 4800.),
        Some(vec![
            Rect::new(4850., 0., 70., 20.),
            Rect::new(4810., 2., 12., 12.)
        ])
    );
    w.tabs.clear();
    assert_eq!(w.snapshot(d, 4800.).unwrap().len(), 1);
    w.caption = None;
    assert_eq!(w.snapshot(d, 4800.), Some(vec![]));
    assert!(w.snapshot(d, 4800.).is_none());
}

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

#[test]
fn caption_is_window_relative_and_invalid_dwm_results_do_not_block() {
    let window = rect(-1500, -240, -300, 700);
    assert_eq!(
        caption(window, rect(1050, 8, 1192, 45)),
        Some(rect(-450, -232, -308, -195))
    );
    for bad in [
        RECT::default(),
        rect(10, 0, 9, 10),
        rect(1190, 0, 1210, 40),
        rect(0, 0, i32::MAX, 40),
    ] {
        assert_eq!(caption(window, bad), None);
    }
}

#[test]
fn project_only_the_visible_part_on_the_dock_monitor() {
    let monitor = rect(-1920, -200, 0, 880);
    let d = Display {
        rect: monitor,
        work: rect(-1860, -170, 0, 840),
        scale: 1.5,
        hz: 60,
    };
    assert_eq!(
        project(d, 4800., rect(-150, -215, 9, -155)),
        Some(Rect::new(5980., 0., 100., 30.))
    );
    assert_eq!(project(d, 4800., rect(0, 0, 40, 30)), None);
    assert_eq!(project(d, 4800., rect(-1900, -300, -1860, -200)), None);
}

#[test]
fn reject_non_close_buttons_and_unrelated_content() {
    let tab = rect(100, 8, 300, 44);
    let close = rect(270, 14, 294, 38);
    assert!(tab_close(tab, close, "Close tab"));
    assert!(tab_close(tab, close, "关闭标签页"));
    assert!(!tab_close(tab, close, "Mute tab"));
    assert!(!tab_close(tab, tab, "Close tab"));
    assert!(!tab_close(tab, rect(270, 314, 294, 338), "Close"));
    assert!(!container(UIA_DocumentControlTypeId));
    assert!(!container(UIA_EditControlTypeId));
    assert!(container(UIA_TabControlTypeId));
}

#[test]
fn custom_caption_with_zero_width_reserves_only_the_close_corner() {
    for (width, anchor) in [(1331, 1323), (1377, 1369)] {
        let w = rect(-1600, -10, -1600 + width, 900);
        let r = caption(w, rect(anchor, 0, anchor, 37)).expect("custom close corner");
        assert!(r.left <= w.right - 52 && r.left > w.right - 100);
        assert_eq!(r.right, w.right);
        assert_eq!(r.top, w.top);
        assert!(r.bottom >= w.top + 40);
    }
}

#[test]
fn empty_or_unanchored_caption_does_not_create_an_obstacle() {
    let w = rect(0, 0, 800, 600);
    for invalid in [
        RECT::default(),
        rect(400, 0, 400, 32),
        rect(790, 250, 790, 282),
        rect(801, 0, 801, 32),
        rect(790, 0, 790, 0),
        rect(790, 0, 790, i32::MAX),
    ] {
        assert_eq!(caption(w, invalid), None);
    }
}

#[test]
fn document_groups_use_one_visible_button_even_when_unsorted() {
    let band = rect(0, 0, 2560, 256);
    let mut row = tabs::DocumentRow::default();
    for x in [161, 465, 769, 1377, 1073] {
        row.group(band, rect(x, 0, x + 304, 50), None);
    }
    let mut hits = Vec::new();
    assert!(!row.collect(&mut hits));
    let mut row = tabs::DocumentRow::default();
    for x in [161, 465, 769, 1377, 1073] {
        row.group(
            band,
            rect(x, 0, x + 304, 50),
            (x == 1073).then_some(rect(1345, 15, 1365, 35)),
        );
    }
    assert!(row.collect(&mut hits));
    hits.sort_by_key(|r| r.left);
    assert_eq!(
        hits,
        [433, 737, 1041, 1345, 1649].map(|x| rect(x, 15, x + 20, 35))
    );
}

#[test]
fn document_groups_reject_ribbon_and_unrelated_icons() {
    let band = rect(-1600, -10, 0, 246);
    let mut hits = Vec::new();
    for (tab, icon) in [
        (rect(-1400, 70, -1100, 120), rect(-1130, 85, -1110, 105)),
        (rect(-1400, 0, -1100, 50), rect(-1390, 15, -1370, 35)),
        (rect(-1400, 0, -1100, 50), rect(-1150, 0, -1100, 50)),
    ] {
        let mut row = tabs::DocumentRow::default();
        row.group(band, tab, Some(icon));
        assert!(!row.collect(&mut hits));
    }
    assert!(hits.is_empty());
    let mut row = tabs::DocumentRow::default();
    row.group(
        band,
        rect(-1400, 0, -1100, 50),
        Some(rect(-1130, 15, -1110, 35)),
    );
    row.group(band, rect(-700, 0, -400, 50), None);
    assert!(row.collect(&mut hits));
    assert_eq!(hits, vec![rect(-1130, 15, -1110, 35)]);
}
