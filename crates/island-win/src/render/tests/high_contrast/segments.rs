use super::*;

fn two_segments(scale: f32) -> Result<Desktop> {
    let mut d = Desktop::new(scale, false)?;
    d.activity(
        "audio",
        2,
        ActivityViews {
            compact_leading: Some(View::hstack(
                4.,
                vec![
                    View::text("Audio", TextStyle::Title),
                    View::symbol_with("Play", Some(16.), None),
                    View::symbol_with("Pause", Some(16.), Some(Color::ICON_DISABLED)),
                ],
            )),
            compact_trailing: Some(
                View::progress(0.5, Some(Color::SEMANTIC_POSITIVE)).frame(Some(36.), None),
            ),
            ..Default::default()
        },
    );
    d.activity(
        "queue",
        1,
        ActivityViews {
            compact_leading: Some(View::text("Queue", TextStyle::Title)),
            compact_trailing: Some(
                View::button(View::text("Skip", TextStyle::Label)).frame(Some(42.), None),
            ),
            ..Default::default()
        },
    );
    d.settle();
    Ok(d)
}

fn assert_segments(d: &Desktop, image: &Pixels, p: HighContrastPalette, active: bool) {
    let dock = BlobId::Anchor(Anchor::Dock);
    assert_outer_rim(d, image, d.blob(dock).contour.rect(), p);
    let (bg, ink, progress) = if active {
        (p.highlight, p.highlight_text, p.highlight_text)
    } else {
        (p.window, p.window_text, p.highlight)
    };

    let mut surface = None;
    d.stage.segment_surfaces(&dock, |rect, alpha| {
        if alpha > 0. {
            assert!(
                surface.replace(rect).is_none(),
                "multiple highlighted Segments"
            );
        }
    });
    assert_eq!(surface.is_some(), active);
    if let Some(r) = surface {
        assert_button_rim(d, image, r, p);
        assert_eq!(
            d.pixel(image, Point::new(r.midpoint().x, r.y + 2.)),
            bgra(bg)
        );
    }
    assert_button_rim(d, image, button(d), p);
    assert_text(d, image, "Queue", p.window, p.window_text);
    assert_text(d, image, "Audio", bg, ink);
    for (name, color) in [("Play", ink), ("Pause", p.gray_text)] {
        let r = rect_for(
            d,
            |p| matches!(p, Paint::Symbol(s) if s.name.as_ref() == name),
        );
        assert_glyph_ink(d, image, r, bg, color, name);
    }
    let bar = rect_for(d, |p| matches!(p, Paint::Progress(_)));
    for (fraction, color) in [(0.25, progress), (0.75, p.gray_text)] {
        let point = Point::new(bar.x + fraction * bar.width, bar.midpoint().y);
        assert_eq!(d.pixel(image, point), bgra(color), "progress at {fraction}");
    }
}

#[test]
fn segment_hover_and_press_invert_only_the_target_and_keep_semantic_ink() -> TestResult {
    let mut d = two_segments(2.)?;
    let dock = BlobId::Anchor(Anchor::Dock);
    let target = d.stage.segments(&dock).next().unwrap().rect.midpoint();
    for (scene, event) in [
        ("segments/rest", None),
        ("segments/hover", Some(Input::Move(target))),
        ("segments/pressed", Some(Input::Down(target, Gesture::Left))),
    ] {
        let active = event.is_some();
        if let Some(input) = event {
            d.input(input);
            d.settle();
        }
        let normal = d.capture(None)?;
        let dark = switch_palette(&mut d, Some(DARK))?;
        assert_segments(&d, &dark, DARK, active);
        let light = switch_palette(&mut d, Some(LIGHT))?;
        assert_segments(&d, &light, LIGHT, active);
        let restored = switch_palette(&mut d, None)?;
        assert_restored(&normal, &restored);
        export(
            d.scale,
            scene,
            vec![
                ("normal", normal),
                ("dark", dark),
                ("light", light),
                ("restored", restored),
            ],
        )?;
    }
    Ok(())
}

#[test]
fn pointer_feedback_repaints_the_cached_segment_at_144_dpi() -> TestResult {
    let scale = 1.5;
    let mut frames = Vec::new();
    for (name, p) in [("segment-dark-hover", DARK), ("segment-light-hover", LIGHT)] {
        let mut d = two_segments(scale)?;
        let dock = BlobId::Anchor(Anchor::Dock);
        let target = d.stage.segments(&dock).next().unwrap().rect.midpoint();
        d.gpu.draw(&d.stage, None)?;
        let rest = switch_palette(&mut d, Some(p))?;
        assert_segments(&d, &rest, p, false);
        d.input(Input::Move(target));
        d.settle();
        let hover = d.capture(None)?;
        assert_segments(&d, &hover, p, true);
        d.input(Input::Down(target, Gesture::Left));
        d.settle();
        assert!((d.stage.segments(&dock).next().unwrap().scale - 0.96).abs() < 1e-5);
        let pressed = d.capture(None)?;
        assert_segments(&d, &pressed, p, true);
        frames.push((name, hover));
    }
    export(scale, "", frames)
}

#[test]
fn reduced_idle_and_single_segment_hover_keep_the_rim_and_invert_the_content() -> TestResult {
    for (scene, occupied) in [("reduced/idle", false), ("reduced/single", true)] {
        let mut d = Desktop::new(2., true)?;
        if occupied {
            d.activity(
                "audio",
                1,
                ActivityViews {
                    compact_leading: Some(View::text("Audio", TextStyle::Label)),
                    ..Default::default()
                },
            );
        }
        d.settle();
        let dock = BlobId::Anchor(Anchor::Dock);
        let contour = d.blob(dock).contour;
        let normal = d.capture(None)?;
        assert_eq!(d.pixel(&normal, contour.center), [0, 0, 0, 255]);
        d.input(Input::Move(contour.center));
        d.settle();
        let normal_hover = d.capture(None)?;
        assert_eq!(d.pixel(&normal_hover, contour.center), [41, 41, 41, 255]);
        d.input(Input::Leave);
        d.settle();

        let rest = switch_palette(&mut d, Some(DARK))?;
        d.input(Input::Move(contour.center));
        d.advance(Duration::from_millis(79));
        assert_restored(&rest, &d.capture(None)?);
        d.settle();
        let hover = d.capture(None)?;
        assert_eq!(d.blob(dock).contour, contour, "reduced hover geometry");
        for (image, bg, ink) in [
            (&rest, DARK.window, DARK.window_text),
            (&hover, DARK.highlight, DARK.highlight_text),
        ] {
            let r = contour.rect();
            assert_outer_rim(&d, image, r, DARK);
            for at in [
                Point::new(contour.center.x, r.y + 1.),
                Point::new(r.x + 1., contour.center.y),
                Point::new(r.right() - 1., contour.center.y),
            ] {
                assert_eq!(d.pixel(image, at), bgra(DARK.window_text));
            }
            assert_eq!(d.pixel(image, contour.center), bgra(bg));
            if occupied {
                assert_text(&d, image, "Audio", bg, ink);
            }
        }
        let restored_hover = switch_palette(&mut d, None)?;
        assert_restored(&normal_hover, &restored_hover);
        d.input(Input::Leave);
        d.settle();
        assert_restored(&normal, &d.capture(None)?);
        export(
            d.scale,
            scene,
            vec![
                ("normal", normal),
                ("normal-hover", normal_hover),
                ("dark", rest),
                ("dark-hover", hover),
                ("restored-hover", restored_hover),
            ],
        )?;
    }
    Ok(())
}
