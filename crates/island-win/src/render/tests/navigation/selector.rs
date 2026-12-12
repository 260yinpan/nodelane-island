use super::*;
use island_core::{
    activity::{ChannelPolicy, Residency},
    scene::SegmentKind,
};

const DOCK: BlobId = BlobId::Anchor(Anchor::Dock);
const CARD: BlobId = BlobId::Expanded(Anchor::Dock);

fn entry(d: &Desktop) -> Rect {
    let more = d.stage.segments(&DOCK).last().unwrap();
    assert_eq!(more.kind, SegmentKind::Selector);
    more.rect
}

fn click(d: &mut Desktop, point: Point) {
    d.input(Input::Down(point, Gesture::Left));
    d.input(Input::Up(point));
}

fn export_stack(scale: f32, frames: Vec<(&'static str, Pixels)>) -> TestResult {
    if let Some(dir) = std::env::var_os("ISLAND_EXPORT_SELECTOR_FRAMES") {
        crate::export_frames(
            Path::new(&dir).join(format!("{}dpi", (96. * scale) as u32)),
            frames,
        )?;
    }
    Ok(())
}

#[test]
fn selector_readback() -> TestResult {
    for scale in SCALES {
        let mut d = Desktop::new(scale, false)?;
        let mut policy = PluginPolicy {
            name: Some("计时器".into()),
            ..Default::default()
        };
        policy.channels.insert(
            "default".into(),
            ChannelPolicy::Activity {
                resident: Residency::OnDemand,
            },
        );
        policy.channel_meta.insert(
            "default".into(),
            island_core::prefs::ChannelMeta {
                label: Some("倒计时".into()),
                description: None,
            },
        );
        d.input(Input::Configure("test".into(), policy.clone()));
        let mut frames = vec![];
        let names = [
            "专注", "咖啡", "阅读", "写作", "午休", "听力", "跑步", "散步", "烘焙", "拉伸", "小憩",
            "背词", "泡茶", "通勤", "洗衣", "练琴", "冥想", "健身", "会议", "晚餐",
        ];
        for (i, name) in names.iter().enumerate() {
            d.activity(
                name,
                100 - i as u8,
                ActivityViews {
                    compact_leading: Some(View::text(name, TextStyle::Label)),
                    compact_trailing: Some(View::text("25:00", TextStyle::Metric)),
                    ..Default::default()
                },
            );
            match i + 1 {
                1 => {
                    d.settle();
                    d.open();
                    d.settle();
                    frames.push(("single", d.capture(None)?));
                }
                count @ (2 | 5) => {
                    d.settle();
                    let p = entry(&d).midpoint();
                    click(&mut d, p);
                    d.settle();
                    let card = d.blob(CARD);
                    assert_eq!(card.stack_depth, if count == 2 { 1 } else { 2 });
                    let center = card.contour.center;
                    let y = card.contour.rect().bottom() + 6. * f32::from(card.stack_depth);
                    let image = d.capture(None)?;
                    assert_eq!(
                        d.pixel(&image, Point::new(center.x, y - 3.)),
                        [0, 0, 0, 255]
                    );
                    assert!(d.pixel(&image, Point::new(center.x, y + 2.))[3] < 255);
                    frames.push((if count == 2 { "two" } else { "five" }, image));
                    d.input(Input::Key(NavigationKey::Escape));
                    d.settle();
                }
                _ => {}
            }
        }
        let p = entry(&d).midpoint();
        let blank = Point::new(p.x, p.y - 7.);
        d.input(Input::Move(Point::new(p.x - 15., p.y)));
        d.settle();
        let rest = d.capture(None)?;
        d.input(Input::Move(p));
        d.settle();
        let hover = d.capture(None)?;
        d.input(Input::Down(p, Gesture::Left));
        d.settle();
        let press = d.capture(None)?;
        for image in [&rest, &hover, &press] {
            assert_eq!(d.pixel(image, blank), [0, 0, 0, 255]);
        }
        assert!(d.pixel(&rest, p)[0] < d.pixel(&hover, p)[0]);
        assert_eq!(d.stage.segments(&DOCK).last().unwrap().scale, 0.96);
        frames.extend([("after", rest), ("hover", hover), ("press", press)]);
        d.input(Input::Up(p));
        assert!(d.stage.selector_open() && !d.stage.menu_open());
        for name in [
            "open-016", "open-032", "open-048", "open-064", "open-080", "open-096", "open-112",
            "open-128",
        ] {
            d.advance(Duration::from_millis(16));
            frames.push((name, d.capture(None)?));
        }
        d.settle();
        let card = d.blob(CARD).contour.rect();
        let point = card.midpoint();
        assert_eq!(card.width, 380.);
        assert_eq!(card.y - d.blob(DOCK).contour.rect().bottom(), 6.);
        let image = d.capture(None)?;
        let bridge = Point::new(p.x, card.y - 3.);
        assert!(d.stage.frame().hit(bridge).is_some());
        assert_eq!(d.pixel(&image, bridge), [0, 0, 0, 255]);
        frames.push(("twenty", image));
        d.input(Input::Wheel { point, delta: 120 });
        d.advance(Duration::from_millis(80));
        assert!((0. ..1.).contains(&d.blob(CARD).stack_reveal));
        frames.push(("turn", d.capture(None)?));
        d.settle();
        frames.push(("turned", d.capture(None)?));
        let start = Point::new(card.x + 36., card.y + 74.);
        let end = Point::new(card.right() - 36., start.y);
        d.input(Input::Down(start, Gesture::Left));
        d.settle();
        let first = d.capture(None)?;
        assert_eq!(d.pixel(&first, start), bgra(Color::TEXT_PRIMARY));
        d.input(Input::Move(end));
        d.input(Input::Up(end));
        d.settle();
        let last = d.capture(None)?;
        assert_eq!(d.pixel(&last, end), bgra(Color::TEXT_PRIMARY));
        frames.extend([("first", first), ("last", last)]);
        assert_idle(&mut d)?;
        click(&mut d, point);
        assert!(!d.stage.selector_open());
        d.input(Input::Move(p));
        for name in [
            "close-016",
            "close-032",
            "close-048",
            "close-064",
            "close-080",
            "close-096",
            "close-112",
            "close-128",
        ] {
            d.advance(Duration::from_millis(16));
            let image = d.capture(None)?;
            if matches!(name, "close-048" | "close-064") {
                let rect = d.blob(CARD).contour.rect();
                let y = rect.y + rect.height * (74. / 84.);
                // 轨道随实时前景内收，最右端定位点的外半圆必须与轨道同时可见。
                assert!(d.pixel(&image, Point::new(rect.right() - 33., y))[0] > 0);
                assert!(d.pixel(&image, Point::new(rect.midpoint().x, y))[0] > 0);
                assert_eq!(d.pixel(&image, Point::new(rect.right() - 26., y))[0], 0);
            }
            frames.push((name, image));
        }
        d.settle();
        frames.push(("selected", d.capture(None)?));
        d.input(Input::ReducedMotion(true));
        d.input(Input::HighContrast(Some(DARK)));
        d.settle();
        let dots = d.capture(None)?;
        assert_eq!(d.pixel(&dots, p), bgra(DARK.window_text));
        assert_eq!(d.pixel(&dots, blank), bgra(DARK.window));
        frames.push(("dots-high-contrast", dots));
        click(&mut d, p);
        d.settle();
        let contrast = d.capture(None)?;
        assert!(d.stage.frame().hit(bridge).is_none());
        assert_eq!(d.pixel(&contrast, start), bgra(DARK.highlight));
        assert_eq!(
            d.pixel(&contrast, Point::new(point.x, start.y)),
            bgra(DARK.gray_text)
        );
        assert_eq!(
            d.pixel(&contrast, Point::new(point.x, card.bottom() + 11.)),
            bgra(DARK.window_text)
        );
        frames.push(("high-contrast", contrast));
        d.input(Input::ReducedMotion(false));
        d.input(Input::HighContrast(None));
        let work = Rect::new(360., 0., 232., 512.);
        d.input(Input::Viewport(Viewport {
            monitor: work,
            work,
        }));
        d.settle();
        let narrow = d.blob(CARD).contour.rect();
        assert!(narrow.x >= work.x + 8. && narrow.right() <= work.right() - 8.);
        assert_eq!(narrow.width, 200.);
        frames.push(("narrow", d.capture(None)?));
        policy.name = Some("任务提醒与日常专注时间管理工具".repeat(3).into());
        d.input(Input::Configure("test".into(), policy));
        d.settle();
        frames.push(("long-name", d.capture(None)?));
        d.input(Input::Key(NavigationKey::Escape));
        d.input(Input::Move(d.blob(DOCK).contour.center));
        d.restore(
            names[5..15]
                .iter()
                .map(|name| ActivityId::new("test", name))
                .collect(),
            0.5,
            0.5,
        );
        for name in &names[..6] {
            d.input(Input::Command(HostCommand::Upsert(Box::new(
                ActivitySnapshot {
                    id: ActivityId::new("resident", name),
                    channel: "default".into(),
                    priority: 1,
                    views: ActivityViews {
                        compact_leading: Some(View::text(name, TextStyle::Label)),
                        minimal: Some(View::symbol("Clock")),
                        ..Default::default()
                    },
                    accent: None,
                },
            ))));
        }
        d.settle();
        let detached = BlobId::Anchor(
            d.stage
                .anchor_for(&ActivityId::new("test", names[5]))
                .unwrap(),
        );
        let more = |d: &Desktop, id| {
            let dots = d.stage.segments(&id).last().unwrap();
            assert!(matches!(dots.kind, SegmentKind::Overflow(_)));
            dots.rect.midpoint()
        };
        let dock_entry = more(&d, DOCK);
        let remote = more(&d, detached);
        click(&mut d, remote);
        assert!(!d.stage.selector_open());
        d.input(Input::Move(Point::new(dock_entry.x - 15., dock_entry.y)));
        d.settle();
        let folded = d.capture(None)?;
        for p in [dock_entry, remote] {
            for dx in [-6., 0., 6.] {
                assert!(d.pixel(&folded, Point::new(p.x + dx, p.y))[0] > 0);
            }
            assert_eq!(d.pixel(&folded, Point::new(p.x, p.y + 7.)), [0, 0, 0, 255]);
        }
        frames.push(("folded", folded));
        click(&mut d, dock_entry);
        d.settle();
        assert!(d.stage.selector_open());
        frames.push(("folded-open", d.capture(None)?));
        export_stack(scale, frames)?;
    }
    Ok(())
}
