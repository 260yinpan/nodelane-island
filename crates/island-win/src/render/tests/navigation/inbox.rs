use super::*;
use island_core::{
    activity::{AlertSnapshot, ChannelPolicy, InterruptionLevel, Residency},
    arbiter::Owner,
    layout::{Identity, NodeId},
    view::ViewKind,
};

const DOCK: BlobId = BlobId::Anchor(Anchor::Dock);
const CARD: BlobId = BlobId::Expanded(Anchor::Dock);

fn timeout(d: &mut Desktop, plugin: &str, title: &str, subtitle: &str) -> TestResult {
    d.input(Input::Leave);
    let mut a = AlertSnapshot::new(
        ActivityId::new(plugin, "alert"),
        ActivityViews {
            compact_leading: Some(View::text(title, TextStyle::Label)),
            expanded: ExpandedViews {
                leading: Some(View::symbol_with(
                    "Clock",
                    Some(28.),
                    Some(Color::ACCENT_DEFAULT),
                )),
                center: Some(View::vstack(
                    2.,
                    vec![
                        View::text(title, TextStyle::Title),
                        View::text_with(
                            subtitle,
                            TextStyle::Subtitle,
                            Some(Color::TEXT_SECONDARY),
                            None,
                        ),
                    ],
                )),
                trailing: Some(View::button(View::symbol("Dismiss"))),
                bottom: Some(View::button(View::text("再来一次", TextStyle::Label))),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    a.duration = Some(Duration::from_millis(800));
    d.input(Input::Command(HostCommand::Alert(Box::new(a))));
    // 先向合成器提交实际的 Alert，避免跨过整段动效后复用上一张静止图。
    d.advance(Duration::from_millis(300));
    d.gpu.draw(&d.stage, None)?;
    d.settle();
    Ok(())
}

fn click(d: &mut Desktop, key: &str) {
    let mut p = None;
    if key == "entry" {
        p = d
            .stage
            .segments(&DOCK)
            .find(|s| s.owner == &Owner::Inbox)
            .map(|s| s.rect.midpoint());
    } else {
        d.stage.draw_commands(|c| {
            if *c.owner == Owner::Inbox
                && c.interactive
                && matches!(c.paint, Paint::Button(_))
                && matches!(c.node, NodeId::Stable(Identity::Key(k)) if k.0.starts_with(key))
                && p.is_none()
            {
                p = Some(c.rect.midpoint());
            }
        });
    }
    let point = p.unwrap_or_else(|| panic!("未找到可点击的 {key}"));
    d.input(Input::Down(point, Gesture::Left));
    d.input(Input::Up(point));
}

#[test]
fn inbox_readback() -> TestResult {
    for scale in SCALES {
        let mut d = Desktop::new(scale, false)?;
        d.activity(
            "music",
            50,
            ActivityViews {
                compact_leading: Some(View::hstack(
                    6.,
                    vec![View::symbol("Music"), View::text("夜航", TextStyle::Label)],
                )),
                compact_trailing: Some(View::text("02:18", TextStyle::Metric)),
                ..Default::default()
            },
        );
        d.settle();
        let mut frames = vec![("before", d.capture(None)?)];
        timeout(&mut d, "计时器", "专注结束", "已完成 25 分钟")?;
        frames.push(("badge", d.capture(None)?));
        assert_ne!(frames[0].1.bgra, frames[1].1.bgra);
        click(&mut d, "entry");
        for name in [
            "open-032", "open-064", "open-096", "open-128", "open-160", "open-192", "open-224",
        ] {
            d.advance(Duration::from_millis(32));
            frames.push((name, d.capture(None)?));
        }
        d.settle();
        assert_eq!(d.blob(CARD).stack_depth, 0);
        frames.push(("one", d.capture(None)?));
        click(&mut d, "show:");
        d.settle();
        frames.push(("detail", d.capture(None)?));
        assert_idle(&mut d)?;
        click(&mut d, "clear:");
        for name in [
            "close-032",
            "close-064",
            "close-096",
            "close-128",
            "close-160",
        ] {
            d.advance(Duration::from_millis(32));
            frames.push((name, d.capture(None)?));
        }
        d.settle();
        assert!(!d.stage.inbox_open());
        assert!(d.stage.segments(&DOCK).all(|s| *s.owner != Owner::Inbox));
        frames.push(("cleared", d.capture(None)?));

        timeout(&mut d, "计时器", "午休结束", "20 分钟")?;
        timeout(&mut d, "计时器", "专注结束", "45 分钟")?;
        click(&mut d, "entry");
        d.settle();
        assert_eq!(d.blob(CARD).stack_depth, 1);
        frames.push(("two", d.capture(None)?));
        d.input(Input::Key(NavigationKey::Escape));
        timeout(&mut d, "日历", "设计评审", "会议室 03")?;
        timeout(&mut d, "日历", "晚间阅读", "今天 20:00")?;
        click(&mut d, "entry");
        for (position, name) in [
            (DockPosition::TopCenter, "many"),
            (DockPosition::BottomLeft, "bottom-left"),
        ] {
            d.input(Input::DockPosition(position));
            d.settle();
            assert_eq!(d.blob(CARD).stack_depth, 2);
            let card = d.blob(CARD).contour.rect();
            let dock = d.blob(DOCK).contour.rect();
            let (arc_y, bridge_y) = if position == DockPosition::BottomLeft {
                assert_eq!(card.bottom() + 6., dock.y);
                (card.y - 9., dock.y - 3.)
            } else {
                assert_eq!(card.y, dock.bottom() + 6.);
                (card.bottom() + 9., dock.bottom() + 3.)
            };
            let image = d.capture(None)?;
            // 背弧只绘制，液桥还要能命中。
            for (point, hit) in [
                (Point::new(card.midpoint().x, arc_y), false),
                (Point::new(dock.midpoint().x, bridge_y), true),
            ] {
                assert_eq!(d.pixel(&image, point), [0, 0, 0, 255]);
                assert_eq!(d.stage.frame().hit(point).is_some(), hit);
            }
            frames.push((name, image));
            assert_idle(&mut d)?;
        }
        d.input(Input::DockPosition(DockPosition::TopCenter));
        d.settle();
        let point = d.blob(CARD).contour.center;
        d.input(Input::Wheel { point, delta: -120 });
        d.settle();
        frames.push(("scrolled", d.capture(None)?));
        d.input(Input::Wheel { point, delta: 120 });
        d.settle();
        click(&mut d, "source:日历");
        d.settle();
        frames.push(("folded", d.capture(None)?));
        click(&mut d, "source:日历");
        d.settle();
        d.input(Input::ReducedMotion(true));
        d.settle();
        frames.push(("reduced", d.capture(None)?));
        d.input(Input::Key(NavigationKey::Escape));
        d.input(Input::Leave);
        d.settle();

        let mut policy = PluginPolicy::default();
        policy.channels.insert(
            "default".into(),
            ChannelPolicy::Activity {
                resident: Residency::OnDemand,
            },
        );
        d.input(Input::Configure("test".into(), policy));
        d.activity(
            "power",
            20,
            ActivityViews {
                compact_leading: Some(View::symbol("Battery")),
                compact_trailing: Some(View::text("83%", TextStyle::Metric)),
                ..Default::default()
            },
        );
        d.settle();
        d.input(Input::Wheel {
            point: d.blob(DOCK).contour.center,
            delta: 120,
        });
        d.settle();
        assert!(
            d.stage
                .segments(&DOCK)
                .any(|s| matches!(s.owner, Owner::Overflow(_)))
        );
        frames.push(("with-more", d.capture(None)?));
        d.input(Input::Unload("test".into()));
        d.input(Input::Leave);
        d.input(Input::ReducedMotion(false));
        let source = "项目组会议日程与工作安排";
        let mut policy = PluginPolicy::default();
        policy.channels.insert(
            "alert".into(),
            ChannelPolicy::Alert {
                level: InterruptionLevel::Prominent,
                enabled: true,
            },
        );
        d.input(Input::Configure(source.into(), policy));
        let mut body = View::text(
            "设计评审已调整至下周三 15:00。\n地点改为 3 楼会议室，远程参会链接保持不变。\n请提前确认材料，并在会前 10 分钟完成投影测试。\n会议结束后，整理并分享本次会议的行动清单。",
            TextStyle::Subtitle,
        );
        if let ViewKind::Text(t) = &mut body.kind {
            t.lines = 5;
        }
        let mut a = AlertSnapshot::new(
            ActivityId::new(source, "agenda"),
            ActivityViews {
                expanded: ExpandedViews {
                    center: Some(View::text("会议时间变更", TextStyle::Title)),
                    trailing: Some(View::button(View::text("知道了", TextStyle::Label))),
                    bottom: Some(body),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        a.duration = Some(Duration::from_millis(800));
        d.input(Input::Command(HostCommand::Alert(Box::new(a))));
        for _ in 0..60 {
            d.advance(Duration::from_millis(8));
        }
        frames.push(("prominent", d.capture(None)?));
        d.settle();
        click(&mut d, "entry");
        d.settle();
        click(&mut d, "show:");
        d.settle();
        d.stage.draw_commands(|c| {
            assert!(!matches!(c.paint, Paint::Text(t) if t.text.content.contains("知道了")));
        });
        frames.push(("detail-long", d.capture(None)?));
        d.input(Input::Move(d.blob(DOCK).contour.center));
        let area = Rect::new(360., 0., 232., 424.);
        d.input(Input::Viewport(Viewport {
            monitor: area,
            work: area,
        }));
        d.settle();
        let mut reflowed = false;
        d.stage.draw_commands(|c| match c.paint {
            Paint::Text(t) if t.text.content.starts_with("设计评审已调整") => {
                reflowed = t.text.lines > 5 && c.rect.bottom() < area.bottom();
            }
            Paint::Text(t) if t.text.content.as_ref() == "只读" => assert!(c.rect.width >= 22.),
            Paint::Button(_) => assert!(c.rect.width >= 35.),
            _ => {}
        });
        assert!(reflowed);
        frames.push(("detail-narrow", d.capture(None)?));
        click(&mut d, "back");
        d.settle();
        frames.push(("narrow", d.capture(None)?));
        export_dpi("ISLAND_EXPORT_INBOX_FRAMES", scale, frames)?;
    }
    Ok(())
}
