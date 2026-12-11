use super::*;
use island_core::view::{Color, HighContrastPalette};

const PALETTE: HighContrastPalette = HighContrastPalette {
    window: Color::rgb(0xf9f9ee),
    window_text: Color::rgb(0x152134),
    gray_text: Color::rgb(0x525458),
    highlight: Color::rgb(0x433473),
    highlight_text: Color::rgb(0xffe4d5),
    button_text: Color::rgb(0x154532),
};

#[test]
fn a_palette_change_repaints_every_visible_cluster_once_and_stays_asleep_when_hidden() {
    let mut h = Host::new(false);
    h.input(restore(id("parked"), Placement::clamped(0.25, 0.6)));
    for name in ["parked", "resident"] {
        h.upsert(snapshot(name, 1));
    }
    h.ticks(180);
    assert_eq!(h.stage.frame().clusters.len(), 2);
    assert!(!h.tick());
    for palette in [
        Some(PALETTE),
        Some(HighContrastPalette {
            gray_text: Color::rgb(0x635138),
            ..PALETTE
        }),
        None,
    ] {
        let before = h.stage.frame().blobs.clone();
        h.input(Input::HighContrast(palette));
        assert!(h.stage.advance(0., h.now));
        let frame = h.stage.frame();
        assert_eq!(frame.high_contrast, palette);
        assert!(frame.clusters.iter().all(|c| c.dirty && c.settled));
        for (b, old) in frame.blobs.iter().zip(before) {
            assert_eq!((b.id, b.contour), (old.id, old.contour));
            assert_ne!(b.content_revision, old.content_revision);
            if let Some(p) = palette {
                assert_eq!((b.stroke, b.stroke_alpha), (p.window_text, (1., 1.)));
                assert_eq!((b.shadows.key.opacity, b.shadows.contact.opacity), (0., 0.));
            } else {
                assert_eq!(b.stroke_alpha, (0.18, 0.08));
                assert!(b.shadows.key.opacity > 0. && b.shadows.contact.opacity > 0.);
            }
        }
        h.input(Input::HighContrast(palette));
        assert!(!h.tick());
        assert_eq!(h.stage.next_deadline(), None);
    }
    h.input(Input::Hidden(true));
    h.ticks(180);
    h.input(Input::HighContrast(Some(PALETTE)));
    assert!(!h.tick());
    h.input(Input::Hidden(false));
    h.ticks(180);
    assert_eq!(h.stage.frame().high_contrast, Some(PALETTE));
    assert_eq!(
        h.blob(&BlobId::Anchor(Anchor::Dock)).stroke,
        PALETTE.window_text
    );
}

#[test]
fn button_descendants_and_segment_siblings_inherit_their_own_surface() {
    let dock = BlobId::Anchor(Anchor::Dock);
    for reduced in [false, true] {
        let mut h = Host::new(reduced);
        for name in ["left", "right"] {
            let mut a = snapshot(name, 1);
            a.views.compact_leading =
                Some(View::button(View::text("button", TextStyle::Label)).key("action"));
            a.views.compact_trailing = Some(View::text("segment", TextStyle::Subtitle));
            h.upsert(a);
        }
        h.input(Input::HighContrast(Some(PALETTE)));
        h.ticks(180);
        let left = Owner::Activity(id("left"));
        for label in ["segment", "button"] {
            let mut point = None;
            h.stage.draw_commands(|c| {
                if c.owner == &left
                    && matches!(c.paint, Paint::Text(t) if t.text.content.as_ref() == label)
                {
                    point = Some(c.rect.midpoint());
                }
            });
            let point = point.expect("visible label");
            for input in [Input::Move(point), left_down(point)] {
                h.input(input);
                h.ticks(180);
                let mut surfaces = 0;
                h.stage.segment_surfaces(&dock, |rect, alpha| {
                    assert!(rect.contains(point.x, point.y));
                    assert_eq!(alpha, 1.);
                    surfaces += 1;
                });
                assert_eq!(surfaces, 1);
                h.stage.draw_commands(|c| {
                    let segment_ink =
                        matches!(c.paint, Paint::Text(t) if t.text.content.as_ref() == "segment");
                    assert_eq!(
                        c.highlighted,
                        c.owner == &left && (segment_ink || label == "button")
                    );
                });
            }
            h.input(Input::CaptureLost);
        }
    }
}

#[test]
fn a_press_and_cancel_without_elapsed_time_repaint_the_button_and_its_segment() {
    let mut h = Host::new(false);
    let mut a = snapshot("action", 2);
    a.views.compact_leading = Some(View::button(View::text("push", TextStyle::Label)));
    h.upsert(a);
    h.upsert(snapshot("other", 1));
    h.input(Input::HighContrast(Some(PALETTE)));
    h.ticks(180);
    let mut point = None;
    h.stage.draw_commands(|c| {
        if matches!(c.paint, Paint::Button(_)) {
            point = Some(c.rect.midpoint());
        }
    });
    let point = point.expect("visible Button");
    for (input, highlighted) in [(left_down(point), true), (Input::CaptureLost, false)] {
        h.input(input);
        assert!(h.stage.advance(0., h.now));
        h.stage.draw_commands(|c| {
            if c.owner == &Owner::Activity(id("action")) {
                assert_eq!(c.highlighted, highlighted);
            }
        });
        assert_eq!(h.segment("action").surface_alpha, f32::from(highlighted));
    }
}
