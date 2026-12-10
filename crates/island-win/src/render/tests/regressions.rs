use super::*;
use island_core::{
    activity::ExpandedViews,
    geometry::{Contour, smooth_min},
    scene::Frame,
    view::{DecodedImage, symbol_glyph},
};
use std::sync::Arc;

fn blank_anchor() -> ActivityViews {
    ActivityViews {
        compact_leading: Some(View::canvas(4., 4., vec![])),
        ..Default::default()
    }
}

#[test]
fn blur_and_digit_primitive_errors_leave_the_context_reusable() -> Result<()> {
    use windows::Win32::{
        Foundation::{D2DERR_RECREATE_TARGET, E_FAIL, E_INVALIDARG},
        Graphics::Direct2D::{Common::*, D2D1_BITMAP_PROPERTIES1, ID2D1Bitmap1},
    };
    let mut d = Desktop::new(1., false)?;
    d.activity("shape", 1, blank_anchor());
    d.settle();
    d.capture(None)?;
    let bad = Paint::Image(Arc::new(DecodedImage {
        source_hash: 42,
        width: 16,
        height: 16,
        bgra: Box::new([]),
    }));
    let s = &mut d.gpu.pool[d.gpu.order[0]];
    let layers = &mut s.buffers.as_mut().unwrap().layers;
    let target = layers.targets[0].clone();
    let local = s.offset.unwrap();
    let painter = &mut d.gpu.painter;
    // SAFETY: Draw and finish on the fixture's owning context and inspect only its own target.
    unsafe {
        painter.dc.SetTarget(&target);
        for blur in [0., 2.] {
            painter.dc.BeginDraw();
            let mut attempted = false;
            d.stage.draw_commands(|cmd| {
                let rect = cmd.rect;
                let bad = island_core::DrawCommand {
                    paint: &bad,
                    blur,
                    digit_window: Some(rect),
                    ..cmd
                };
                let e = painter.command(bad, local, layers, 0).unwrap_err();
                assert_eq!(e.code(), E_INVALIDARG);
                attempted = true;
            });
            assert!(attempted);
            assert_eq!(painter.dc.GetTarget()?.cast::<ID2D1Bitmap1>()?, target);
            assert!(!painter.has_blur_input());
            painter.dc.EndDraw(None, None)?;
        }
        painter.dc.BeginDraw();
        // Put an unbalanced clip into D2D's deferred error state. Flush must fail
        // while the scratch bitmap is active and still restore the layer target.
        painter.dc.PopAxisAlignedClip();
        d.stage.draw_commands(|cmd| {
            assert!(
                painter
                    .command(
                        island_core::DrawCommand { blur: 2., ..cmd },
                        local,
                        layers,
                        0
                    )
                    .is_err()
            )
        });
        assert_eq!(painter.dc.GetTarget()?.cast::<ID2D1Bitmap1>()?, target);
        let _ = painter.dc.EndDraw(None, None);
        // The scratch source is valid. Restoring a bitmap without TARGET marks
        // this draw invalid only after the blur input can have been attached.
        let bad_target = painter.dc.CreateBitmap(
            D2D_SIZE_U {
                width: 8,
                height: 8,
            },
            None,
            0,
            &D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.,
                dpiY: 96.,
                ..Default::default()
            },
        )?;
        layers.targets.push(bad_target);
        painter.dc.SetTarget(&target);
        painter.dc.BeginDraw();
        d.stage.draw_commands(|cmd| {
            let rect = cmd.rect;
            assert!(
                painter
                    .command(
                        island_core::DrawCommand {
                            blur: 2.,
                            digit_window: Some(rect),
                            ..cmd
                        },
                        local,
                        layers,
                        1
                    )
                    .is_err()
            );
        });
        let _ = painter.dc.EndDraw(None, None);
        assert!(!painter.has_blur_input());
        painter.dc.SetTarget(&target);
        painter.dc.BeginDraw();
        painter.dc.Clear(None);
        painter.dc.EndDraw(None, None)?;
        painter.dc.SetTarget(None);
    }
    for device in [
        D2DERR_RECREATE_TARGET,
        DXGI_ERROR_DEVICE_REMOVED,
        DXGI_ERROR_DEVICE_RESET,
        DXGI_ERROR_DEVICE_HUNG,
    ] {
        for (paint, end) in [(E_FAIL, device), (device, E_FAIL)] {
            let err = finish_draw(Err(paint.into()), Err(end.into())).unwrap_err();
            assert_eq!(err.code(), device);
        }
    }
    Ok(())
}

#[test]
fn migration_from_minimal_never_paints_into_the_separate_primary_layer() -> Result<()> {
    let mut d = Desktop::new(1., false)?;
    d.activity("primary", 2, ActivityViews::default());
    let tile = |side: f32| {
        View::canvas(
            side,
            side,
            vec![CanvasOp::Rect {
                rect: Rect::new(0., 0., side, side),
                corner: 0.,
                color: Color::rgb(0xff0000),
            }],
        )
        .key("tile")
    };
    d.activity(
        "secondary",
        1,
        ActivityViews {
            minimal: Some(tile(12.)),
            expanded: ExpandedViews {
                leading: Some(tile(48.)),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    d.settle();
    let center = d.blob(BlobId::Anchor(Anchor::Minimal)).contour.center;
    d.input(Input::Down(center));
    d.input(Input::Up(center));
    let mut inspected = 0;
    for _ in 0..60 {
        d.advance(Duration::from_millis(7));
        let mut migrating = false;
        d.stage
            .draw_commands(|c| migrating |= c.migrating && matches!(c.paint, Paint::Canvas(_)));
        if !migrating {
            continue;
        }
        d.gpu.draw(&d.stage, None)?;
        let c = &d.stage.frame().clusters[0];
        let slot = |id| {
            c.blobs()
                .iter()
                .position(|&j| d.stage.frame().blobs[j].id == id)
                .unwrap()
        };
        let constants = d.gpu.pool[d.gpu.order[0]].last.unwrap();
        let parent = constants.blobs[slot(BlobId::Anchor(Anchor::Primary))].group;
        let expanded = constants.blobs[slot(BlobId::Expanded(Anchor::Minimal))].group;
        if parent == expanded {
            continue;
        }
        let red = |p: &Pixels| {
            p.bgra
                .chunks_exact(4)
                .filter(|px| px[2] > 15 && px[1] == 0 && px[0] == 0)
                .count()
        };
        assert!(
            red(&read_layer(&d, expanded)?) > 10,
            "migrating Canvas must be present on its own surface layer"
        );
        assert_eq!(
            red(&read_layer(&d, parent)?),
            0,
            "unrelated k=0 Primary received the migrating Canvas"
        );
        inspected += 1;
    }
    assert!(inspected >= 2);
    Ok(())
}

#[test]
fn connected_deep_overlap_has_no_internal_hairline_in_expansion_and_drag() -> Result<()> {
    for expanded in [false, true] {
        let mut d = Desktop::new(2., false)?;
        d.activity("first", 2, blank_anchor());
        if !expanded {
            d.activity("second", 1, blank_anchor());
        }
        d.settle();
        let a = d.blob(BlobId::Anchor(Anchor::Primary)).contour;
        if expanded {
            d.open();
            d.advance(Duration::from_millis(22));
        } else {
            d.input(Input::Down(a.center));
            d.input(Input::Move(Point::new(480., 25.)));
            d.settle();
        }
        let p = d.capture(None)?;
        let frame = d.stage.frame();
        assert_eq!(
            frame.clusters.len(),
            1,
            "connected geometry remains in one cluster"
        );
        let c = &frame.clusters[0];
        assert_eq!(c.blobs().len(), 2);
        assert!(
            matches!(c.couplings(), [link] if link.k == 0.),
            "deep-overlap fixture must hit a connected, zero-radius fold: {:?}",
            c.couplings()
        );
        let surface = &d.gpu.pool[d.gpu.order[0]];
        assert_eq!(
            surface.last.unwrap().groups,
            1,
            "deep overlap of an active link"
        );
        let [a, b] = [
            frame.blobs[c.blobs()[0]].contour,
            frame.blobs[c.blobs()[1]].contour,
        ];
        let mut inside = 0;
        for y in p.top..p.top + p.height as i32 {
            for x in p.left..p.left + p.width as i32 {
                let sample = Point::new((x as f32 + 0.5) / d.scale, (y as f32 + 0.5) / d.scale);
                let (da, db) = (a.sdf(sample), b.sdf(sample));
                if da.min(db) < -2. && da.max(db).abs() < 0.22 {
                    assert_eq!(
                        pixel(&p, x, y),
                        [0, 0, 0, 255],
                        "internal outline at {sample:?} for expanded={expanded}"
                    );
                    inside += 1;
                }
            }
        }
        assert!(inside > 3, "fixture must sample the occluded stroke");
    }
    Ok(())
}

#[test]
fn bridge_blends_prominent_stroke_and_opacity_with_the_same_smooth_min_weight() -> Result<()> {
    let mut d = Desktop::new(2., false)?;
    d.activity("first", 1, blank_anchor());
    d.settle();
    d.open();
    d.settle();
    d.capture(None)?;
    let base = d.stage.frame();
    let mut frame = Frame {
        blobs: base.blobs.clone(),
        clusters: base.clusters.clone(),
    };
    let c = &frame.clusters[0];
    let [edge] = c.couplings() else {
        panic!("one attached bridge expected")
    };
    let ids = [c.blobs()[edge.a as usize], c.blobs()[edge.b as usize]];
    let x = 476.;
    let y = 75.;
    for (i, &j) in ids.iter().enumerate() {
        let b = &mut frame.blobs[j];
        b.contour = Contour::new(
            Rect::new(x + if i == 0 { -37. } else { 3. }, y - 17., 34., 34.),
            17.,
            2.,
        );
        b.stroke = if i == 0 {
            Color::TEXT_PRIMARY
        } else {
            Color::rgb(0xff0000)
        };
        b.stroke_alpha = (0.60, 0.60);
        b.shadows.key.opacity = 0.;
        b.shadows.contact.opacity = 0.;
    }
    let index = d.gpu.order[0];
    let origin = d.gpu.pool[index].offset.unwrap();
    for opacity in [[1., 1.], [0.2, 0.8]] {
        for (&j, a) in ids.iter().zip(opacity) {
            frame.blobs[j].opacity = a;
        }
        let constants = Constants::from_cluster(&frame, c, d.scale, origin);
        d.gpu.paint(&d.stage, 0, index, &constants, None)?;
        let image = d.gpu.capture(d.extent)?;
        assert!(
            image
                .bgra
                .chunks_exact(4)
                .all(|p| p[..3].iter().all(|&v| v <= p[3])),
            "premultiplied BGRA"
        );
        for sx in [-0.75, 0.25, 0.75] {
            let px = ((x + sx) * d.scale).floor() as i32;
            let py = (y * d.scale).floor() as i32;
            let sample = Point::new((px as f32 + 0.5) / d.scale, (py as f32 + 0.5) / d.scale);
            let [da, db] = ids.map(|j| frame.blobs[j].contour.sdf(sample));
            assert!(da > 0. && db > 0. && smooth_min(da, db, edge.k) < -1.);
            let h = (0.5 + 0.5 * (db - da) / edge.k).clamp(0., 1.);
            let blend = (opacity[0] * h + opacity[1] * (1. - h)) * 255.;
            assert!(
                (f32::from(pixel(&image, px, py)[3]) - blend).abs() < 4.,
                "opacity at h={h}"
            );
            if opacity[0] == 1. {
                let mut mixed = false;
                for py in (y * d.scale) as i32 - 45..(y * d.scale) as i32 {
                    let p = pixel(&image, px, py);
                    if p[2] > 30 {
                        assert!(
                            (0.25..0.75).contains(&(f32::from(p[0]) / f32::from(p[2]))),
                            "abrupt nearest-Blob stroke {p:?}"
                        );
                        mixed = true;
                    }
                }
                assert!(mixed, "bridge rim must cross the probe column");
            }
        }
    }
    Ok(())
}

#[test]
fn settled_clusters_release_excess_idle_surfaces() -> Result<()> {
    let mut d = Desktop::new(1., false)?;
    let mut ids = Vec::new();
    for i in 0..8 {
        let name = i.to_string();
        let id = ActivityId::new("test", &name);
        d.input(Input::Restore(
            id.clone(),
            Placement::clamped(0.15 + (i % 3) as f32 * 0.35, 0.28 + (i / 3) as f32 * 0.27),
        ));
        d.activity(&name, 1, ActivityViews::default());
        ids.push(id);
    }
    d.settle();
    d.capture(None)?;
    assert!(d.gpu.order.len() > 5);
    for id in ids {
        d.input(Input::Command(HostCommand::End(id)));
    }
    d.settle();
    d.capture(None)?;
    assert_eq!(d.gpu.order.len(), 1);
    assert!(d.gpu.pool.len() - d.gpu.order.len() <= 4);
    Ok(())
}

#[test]
fn expanded_stats_stay_inside_the_safe_margin_around_the_bottom_corners() -> Result<()> {
    for detached in [false, true] {
        let mut d = Desktop::new(1.5, false)?;
        d.activity("first", 1, ActivityViews::default());
        let anchor = if detached {
            let id = d.activity("second", 2, ActivityViews::default());
            d.input(Input::Restore(id.clone(), Placement::clamped(0.65, 0.48)));
            Anchor::Detached(id)
        } else {
            Anchor::Primary
        };
        d.settle();
        let center = d.blob(BlobId::Anchor(anchor.clone())).contour.center;
        d.input(Input::Down(center));
        d.input(Input::Up(center));
        d.settle();
        let rect = d.blob(BlobId::Expanded(anchor)).contour.rect();
        let plain = d.capture(None)?;
        let overlay = d.capture(Some(&Stats {
            frame: 42,
            interval_ms: 6.9,
            fps: 144.,
            dropped: 8,
            ..Default::default()
        }))?;
        let glyph_width = |c: char| {
            d.gpu
                .layouts
                .measure(c.encode_utf8(&mut [0; 4]), TextStyle::Caption, f32::MAX, 1)
                .width
        };
        let start = rect.x + 24.;
        let last = start
            + "#42  6.9ms  144fps  est. miss "
                .chars()
                .map(glyph_width)
                .sum::<f32>();
        let first_end = start + glyph_width('#');
        let last_end = last + glyph_width('8');
        let (mut first_ink, mut last_ink) = (0, 0);
        for y in plain.top..plain.top + plain.height as i32 {
            for x in plain.left..plain.left + plain.width as i32 {
                if pixel(&plain, x, y) != pixel(&overlay, x, y) {
                    let p = Point::new((x as f32 + 0.5) / d.scale, (y as f32 + 0.5) / d.scale);
                    assert!(
                        p.x >= start - 1.
                            && p.x <= rect.right() - 24. + 1.
                            && p.y
                                >= rect.bottom()
                                    - 6.
                                    - TextStyle::Caption.metrics().line_height
                                    - 1.
                            && p.y <= rect.bottom() - 6. + 1.,
                        "stats escaped the Expanded insets at {p:?}, detached={detached}"
                    );
                    first_ink += usize::from(p.x < first_end);
                    last_ink += usize::from(p.x >= last && p.x <= last_end);
                }
            }
        }
        assert!(
            first_ink > 5 && last_ink > 5,
            "missing caption prefix/suffix: {first_ink}/{last_ink}, detached={detached}"
        );
    }
    Ok(())
}

#[test]
fn shaped_numeric_width_tolerates_padding_round_trip_and_icons_use_their_glyph_baseline()
-> Result<()> {
    let _com = Apartment::init()?;
    let layouts = TextLayouts::new()?;
    let run = "07:59";
    let style = TextStyle::Kpi;
    let natural = layouts.measure(run, style, f32::MAX, 1).width;
    assert!(
        layouts
            .measure_cells(run, style, natural - 0.0005)
            .is_some()
    );
    assert!(layouts.measure_cells(run, style, natural - 0.02).is_none());
    let (close, _) = layouts.layout(run, text::Face::Text(style), natural - 0.0005, 1)?;
    let mut lines = [DWRITE_LINE_METRICS::default(); 3];
    let mut count = 0;
    let (zh, size) = layouts.layout("字形换行测试", text::Face::Text(TextStyle::Label), 29., 3)?;
    let glyph = symbol_glyph("Timer").encode_utf16(&mut [0; 2]).to_vec();
    let (icon, _) = layouts.layout(
        &symbol_glyph("Timer").to_string(),
        text::Face::Icon(18.),
        f32::MAX,
        1,
    )?;
    // SAFETY: Reference the same Fluent face and actual PUA character using an
    // unmodified DirectWrite line, then center its natural baseline in 18 DIP.
    unsafe {
        close.GetLineMetrics(Some(&mut lines), &mut count)?;
        assert!(!lines[0].isTrimmed.as_bool());
        zh.GetLineMetrics(Some(&mut lines), &mut count)?;
        assert_eq!(count, 3);
        assert_eq!(size.height, 3. * TextStyle::Label.metrics().line_height);
        assert!(lines.iter().all(|l| l.length > 0 && !l.isTrimmed.as_bool()));
        let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let format = factory.CreateTextFormat(
            w!("Segoe Fluent Icons"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            18.,
            w!("en-US"),
        )?;
        let reference = factory.CreateTextLayout(&glyph, &format, 100., 100.)?;
        reference.GetLineMetrics(Some(&mut lines), &mut count)?;
        let expected = lines[0].baseline + (18. - lines[0].height) * 0.5;
        icon.GetLineMetrics(Some(&mut lines), &mut count)?;
        assert!(
            (lines[0].baseline - expected).abs() < 0.01,
            "Fluent baseline {} vs {expected}",
            lines[0].baseline
        );
    }
    Ok(())
}

#[test]
fn chinese_fallback_has_the_same_glyph_ink_as_explicit_yahei_ui() -> Result<()> {
    let mut d = Desktop::new(2., false)?;
    d.activity(
        "first",
        1,
        ActivityViews {
            compact_leading: Some(View::text("窗形", TextStyle::Subtitle)),
            ..Default::default()
        },
    );
    d.settle();
    d.capture(None)?;
    let natural = paint_first_layer(&mut d, |c| matches!(c.paint, Paint::Text(_)))?;
    let mut width = None;
    d.stage.draw_commands(|c| {
        if matches!(c.paint, Paint::Text(_)) {
            width = Some(c.layout_size.width);
        }
    });
    let (layout, _) = d.gpu.layouts.layout(
        "窗形",
        text::Face::Text(TextStyle::Subtitle),
        width.unwrap(),
        1,
    )?;
    // SAFETY: Both Chinese characters are single UTF-16 units in this cached layout.
    unsafe {
        layout.SetFontFamilyName(
            w!("Microsoft YaHei UI"),
            DWRITE_TEXT_RANGE {
                startPosition: 0,
                length: 2,
            },
        )?;
    }
    let reference = paint_first_layer(&mut d, |c| matches!(c.paint, Paint::Text(_)))?;
    assert!(
        reference
            .bgra
            .chunks_exact(4)
            .filter(|p| p[3] > 120)
            .count()
            > 20
    );
    assert!(
        natural.bgra == reference.bgra,
        "fallback ink differs from Microsoft YaHei UI"
    );
    Ok(())
}

#[test]
fn dead_image_and_path_sources_are_collected_without_uploading_another_asset() -> Result<()> {
    use island_core::view::Canvas;
    let mut d = Desktop::new(1., false)?;
    d.activity("source", 1, blank_anchor());
    d.settle();
    d.capture(None)?;
    {
        let source = Arc::new(DecodedImage {
            source_hash: 119,
            width: 1,
            height: 1,
            bgra: Box::new([0, 0, 255, 255]),
        });
        let points: Arc<[(f32, f32)]> = Arc::from([(0., 0.), (3., 0.), (3., 3.)]);
        let paints = [
            Paint::Image(source),
            Paint::Canvas(Canvas {
                width: 4.,
                height: 4.,
                ops: Arc::from([CanvasOp::Path {
                    points,
                    width: 1.,
                    closed: true,
                    fill: true,
                    color: Color::TEXT_PRIMARY,
                }]),
            }),
        ];
        let s = &d.gpu.pool[d.gpu.order[0]];
        let layers = &s.buffers.as_ref().unwrap().layers;
        let painter = &mut d.gpu.painter;
        let origin = s.offset.unwrap();
        // SAFETY: Both test sources stay live during a balanced D2D draw.
        unsafe {
            painter.dc.SetTarget(&layers.targets[0]);
            painter.dc.BeginDraw();
            let mut result = Ok(());
            for paint in &paints {
                d.stage.draw_commands(|cmd| {
                    if result.is_ok() {
                        result = painter.command(
                            island_core::DrawCommand { paint, ..cmd },
                            origin,
                            layers,
                            0,
                        );
                    }
                });
            }
            painter.dc.EndDraw(None, None)?;
            painter.dc.SetTarget(None);
            result?;
        }
        assert_eq!(painter.cache_counts(), (1, 1));
    }
    for _ in 0..1024 {
        d.gpu.draw(&d.stage, None)?;
    }
    assert_eq!(d.gpu.painter.cache_counts(), (0, 0));
    assert!(!d.gpu.painter.has_image_binding());
    Ok(())
}
