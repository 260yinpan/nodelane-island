use super::*;
use island_core::view::{Color, Progress, ProgressBar, ViewKind};

fn bar(value: f32, buffer: f32, indeterminate: bool) -> View {
    View::new(ViewKind::ProgressBar(ProgressBar {
        progress: Progress { value, color: None },
        buffer: Some(buffer),
        segments: 4,
        track: Color::SURFACE_SUBTLE,
        indeterminate,
    }))
    .key("sync")
}

fn sample(h: &Host) -> (f32, Option<f32>) {
    let mut result = None;
    h.stage.draw_commands(|c| {
        if let Some(value) = c.progress {
            assert!(result.is_none(), "同一读数只能绘制一次");
            assert_eq!(c.thumb_radius, 0.);
            assert!(c.buffer.is_none_or(|b| (value..=1.).contains(&b)));
            result = Some((value, c.buffer));
        }
    });
    result.unwrap()
}

#[test]
fn a_held_page_drag_only_cycles_ink_inside_the_moving_page_mask() {
    use island_core::view::CanvasOp;

    let cover = View::canvas(
        64.,
        38.,
        [CanvasOp::Rect {
            rect: Rect::new(0., 0., 64., 38.),
            corner: 0.,
            color: Color::TEXT_PRIMARY.into(),
        }],
    )
    .key("cover");
    for ink in [
        View::spinner(Some(16.), None).key("spin"),
        bar(0., 0., true).frame(Some(32.), Some(6.)),
    ] {
        let mut h = Host::new(false);
        let mut a = snapshot("sync", 1);
        a.views.expanded.bottom = Some(View::pager(vec![ink, cover.clone()]).key("pages"));
        h.upsert(a);
        h.ticks(180);
        h.click(h.center(Anchor::Dock));
        h.ticks(180);
        let p = h.blob(&BlobId::Expanded(Anchor::Dock)).contour.center;
        h.input(left_down(p));
        // 相邻页的画布还没到位；本页完全滑出后休眠，拖回时立即恢复。
        for (dy, frames) in [(8., 144), (44., 0), (8., 144)] {
            h.input(Input::Move(Point::new(p.x, p.y - dy)));
            h.ticks(180);
            assert!(h.stage.capturing());
            assert_eq!(h.ticks(144), frames);
        }
    }
}

#[test]
fn buffered_progress_preserves_both_velocities_across_updates() {
    let mut h = Host::new(false);
    let mut a = snapshot("sync", 1);
    a.views.compact_leading = Some(View::progress(0.2, None).key("sync"));
    h.upsert(a.clone());
    h.ticks(180);
    a.views.compact_leading = Some(bar(0.6, 0.9, false));
    h.upsert(a.clone());
    assert_eq!(sample(&h), (0.2, Some(0.2)));
    h.ticks(6);
    let halfway = sample(&h);
    assert!(halfway.0 > 0.2 && halfway.1.unwrap() > halfway.0);
    a.views.compact_leading = Some(bar(0.1, 0., false));
    h.upsert(a);
    assert_eq!(sample(&h), halfway);
    h.tick();
    let next = sample(&h);
    assert!(next.0 > halfway.0 && next.1 > halfway.1);
    h.ticks(180);
    assert_eq!(sample(&h), (0.1, Some(0.1)));
    assert_eq!(h.ticks(144), 0);
}

#[test]
fn interrupting_the_same_keys_indeterminate_fade_restores_the_reading_and_sleeps() {
    let mut h = Host::new(false);
    let mut a = snapshot("sync", 1);
    a.views.compact_leading = Some(bar(0.6, 0.8, false));
    h.upsert(a.clone());
    h.ticks(180);
    let mut busy = a.clone();
    busy.views.compact_leading = Some(bar(0., 1., true));
    h.upsert(busy);
    h.ticks(6);
    let mut layers = 0;
    h.stage.draw_commands(|c| {
        if let Paint::ProgressBar(b) = c.paint {
            layers += 1;
            assert!(c.opacity > 0. && c.opacity < 1.);
            if b.indeterminate {
                assert!(c.buffer.is_none());
            } else {
                assert_eq!((c.progress, c.buffer), (Some(0.6), Some(0.8)));
            }
        }
    });
    assert_eq!(layers, 2);
    h.upsert(a);
    h.ticks(180);
    assert_eq!(sample(&h), (0.6, Some(0.8)));
    assert_eq!(h.ticks(144), 0);
}

#[test]
fn indeterminate_progress_only_redraws_the_active_presentation() {
    let mut h = Host::new(false);
    let mut a = snapshot("sync", 1);
    a.views.expanded.bottom = Some(bar(0.8, 0.9, true));
    h.upsert(a);
    h.ticks(180);
    assert_eq!(h.ticks(144), 0);
    h.click(h.center(Anchor::Dock));
    h.ticks(180);
    let dock = BlobId::Anchor(Anchor::Dock);
    let expanded = BlobId::Expanded(Anchor::Dock);
    let revisions = (
        h.blob(&dock).content_revision,
        h.blob(&expanded).content_revision,
    );
    let before = sample(&h);
    assert_eq!(before.1, None);
    assert_eq!(h.ticks(144), 144);
    assert_ne!(sample(&h), before);
    assert_eq!(h.blob(&dock).content_revision, revisions.0);
    assert_ne!(h.blob(&expanded).content_revision, revisions.1);
    assert!(
        h.stage
            .frame()
            .clusters
            .iter()
            .all(|c| c.dirty && c.settled)
    );
    assert_eq!(h.stage.next_deadline(), None);

    h.input(Input::ReducedMotion(true));
    h.ticks(180);
    assert_eq!(sample(&h), (0.5, None));
    assert_eq!(h.ticks(144), 0);
    h.input(Input::ReducedMotion(false));
    h.ticks(180);
    assert_eq!(h.ticks(144), 144);
    h.input(Input::OutsideDown);
    h.ticks(180);
    assert_eq!(h.ticks(144), 0);
    assert_eq!(h.stage.next_deadline(), None);
}

#[test]
fn hidden_progress_pauses_without_catching_up_and_transparent_ink_sleeps() {
    let mut h = Host::new(false);
    let mut a = snapshot("sync", 1);
    a.views.compact_leading = Some(bar(0., 0., true));
    h.upsert(a.clone());
    h.ticks(180);
    let before = sample(&h);
    h.input(Input::Hidden(true));
    h.ticks(180);
    assert_eq!(h.ticks(144), 0);
    assert_eq!(h.stage.next_deadline(), None);
    h.input(Input::Hidden(false));
    h.tick();
    assert!((sample(&h).0 - before.0).abs() < 0.015);
    a.views.compact_leading = Some(bar(0., 0., true).opacity(0.));
    h.upsert(a);
    h.ticks(180);
    assert_eq!(h.ticks(144), 0);
}
