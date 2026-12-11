use super::*;

fn assert_union_rim(d: &Desktop, image: &Pixels, palette: HighContrastPalette) {
    let frame = d.stage.frame();
    let [cluster] = frame.clusters.as_slice() else {
        panic!("expected one connected cluster")
    };
    assert!(matches!(cluster.couplings(), [link] if link.k == 0.));
    let anchor = d.blob(BlobId::Anchor(Anchor::Dock));
    let expanded = d.blob(BlobId::Expanded(Anchor::Dock));
    assert!(anchor.opacity > 0. && anchor.opacity < 1.);
    let r = expanded.contour.rect();
    let top = (r.y * d.scale).round() as i32;
    let inner = top + (2. * d.scale) as i32;
    let radius = expanded.contour.blob.radius;
    let left = ((r.x + radius) * d.scale).ceil() as i32;
    let right = ((r.right() - radius) * d.scale).floor() as i32;
    assert!(left < right);
    for x in left..right {
        assert_eq!(pixel(image, x, top - 1), [0; 4]);
        for y in top..=inner {
            // The Expanded Blob fully covers its flat top here. Only the capsule's
            // contribution varies across the rim, including at its rounded ends.
            let p = Point::new((x as f32 + 0.5) / d.scale, (y as f32 + 0.5) / d.scale);
            let t = (0.5 - anchor.contour.sdf(p) * d.scale).clamp(0., 1.);
            let a = t * t * (3. - 2. * t) * anchor.opacity;
            let fill = expanded.opacity + a * (1. - expanded.opacity);
            let color = if y < inner {
                palette.window_text
            } else {
                palette.window
            };
            let expected = bgra(color).map(|c| (f32::from(c) * fill).round() as u8);
            let actual = pixel(image, x, y);
            assert!(
                actual
                    .iter()
                    .zip(expected)
                    .all(|(&v, e)| v.abs_diff(e) <= u8::from(fill < 1.)),
                "union at ({x}, {y}): expected {expected:?}, got {actual:?}"
            );
        }
    }
}

fn sample_top(d: &mut Desktop, steps: u32, scene: &str) -> TestResult {
    for _ in 0..steps {
        d.advance(Duration::from_millis(8));
    }
    let normal = d.capture(None)?;
    d.input(Input::HighContrast(Some(DARK)));
    let dark = d.capture(None)?;
    assert_union_rim(d, &dark, DARK);
    d.input(Input::HighContrast(Some(LIGHT)));
    let light = d.capture(None)?;
    assert_union_rim(d, &light, LIGHT);
    d.input(Input::HighContrast(None));
    let restored = d.capture(None)?;
    assert_restored(&normal, &restored);
    export(
        d.scale,
        scene,
        vec![
            ("dark", dark),
            ("light", light),
            ("normal", normal),
            ("restored", restored),
        ],
    )
}

#[test]
fn absorption_and_reappearance_keep_the_two_dip_union_rim() -> TestResult {
    let mut d = Desktop::new(2., false)?;
    let label = |style| Some(View::text("A", style).key("label"));
    d.activity(
        "audio",
        1,
        ActivityViews {
            compact_leading: label(TextStyle::Label),
            expanded: ExpandedViews {
                center: label(TextStyle::Title),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    d.settle();
    d.open();
    sample_top(&mut d, 16, "absorption/absorbing")?;
    assert_eq!(d.blob(BlobId::Expanded(Anchor::Dock)).opacity, 1.);
    d.settle();
    assert_eq!(d.stage.frame().blobs.len(), 1, "fully absorbed anchor");
    d.input(Input::OutsideDown);
    sample_top(&mut d, 4, "absorption/reappearing")
}
