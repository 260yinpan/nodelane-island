use super::{
    ActionId, ActionStyle, Binding, Command, Entry, PrefsAction, PrefsActionEvent, PrefsNode,
    PrefsPage, Session, SettingType, Snapshot, Value,
};
use crate::preferences::{
    Backend, Preferences, Target,
    channels::Filter,
    plugins::Tab,
    shell::Page,
    tests::{Fixture, close, probe},
};
use gpui::{
    Focusable, KeyUpEvent, Keystroke, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput,
    point, px, size,
};
use island_core::{
    activity::{ActivityViews, ChannelId, Presentation},
    prefs::{PrefsInput, PreviewResponse, SettingSpec, SettingsSchema, Subpage, Subview},
    view::{TextStyle, View},
};
use std::{
    os::windows::io::BorrowedHandle,
    sync::{Arc, Mutex, PoisonError, mpsc},
    time::{Duration, Instant},
};

// 私有桌面只隔离 USER32；同进程并发启停三个 GPUI 应用曾卡住，按实际单实例生命周期验收。
static GPUI: Mutex<()> = Mutex::new(());

struct BackendProbe {
    state: Arc<Mutex<Snapshot>>,
    sent: mpsc::Sender<Command>,
}

impl Backend for BackendProbe {
    fn snapshot(&mut self) -> Snapshot {
        self.state.lock().unwrap().clone()
    }

    fn command(&mut self, cmd: Command) -> Result<(), String> {
        self.sent.send(cmd).unwrap();
        Ok(())
    }

    fn handles(&self) -> Vec<BorrowedHandle<'_>> {
        Vec::new()
    }
}

fn open_probe(state: Arc<Mutex<Snapshot>>) -> (Preferences, mpsc::Receiver<Command>) {
    let (tx, rx) = mpsc::channel();
    let prefs = Preferences::new(move || {
        Box::new(BackendProbe {
            state: state.clone(),
            sent: tx.clone(),
        })
    });
    prefs.open(Target::Home).unwrap();
    (prefs, rx)
}

fn form() -> Snapshot {
    let mut snapshot = Fixture::new().0;
    let plugins = Arc::make_mut(&mut snapshot.plugins);
    plugins[0].dynamic_preferences = true;
    let spec = |kind| SettingSpec {
        label: "设置".into(),
        description: None,
        group: None,
        default: Value::String(String::new()),
        kind,
    };
    plugins.last_mut().unwrap().schema = SettingsSchema::new(vec![
        (
            "name".into(),
            SettingSpec {
                // 设置前置后不再有渠道卡垫高正文；用长说明覆盖「采用」滚入视口。
                description: Some("较长的离线设置说明\n".repeat(20)),
                ..spec(SettingType::Text {
                    placeholder: None,
                    max_length: Some(8),
                    pattern: None,
                })
            },
        ),
        (
            "token".into(),
            spec(SettingType::SecretRef { placeholder: None }),
        ),
    ])
    .unwrap();
    let action = |label: &str, on_click| PrefsAction {
        label: label.into(),
        icon: None,
        style: ActionStyle::Secondary,
        disabled: false,
        loading: false,
        on_click,
    };
    snapshot.session = Some(Session {
        id: 7,
        plugin: "timer".into(),
        error: None,
        page: Some(Arc::new(PrefsPage {
            tabs: vec![Subpage {
                id: "test".into(),
                title: "账号".into(),
                actions: vec![],
                children: vec![],
            }],
            subview: Some(Subview {
                title: "编辑".into(),
                on_close: ActionId::Inline(1),
                children: vec![
                    PrefsNode::IslandPreview(Arc::new(PreviewResponse {
                        views: ActivityViews {
                            compact_leading: Some(View::text("Test", TextStyle::Title)),
                            minimal: Some(View::ring(0.5, None)),
                            ..Default::default()
                        },
                        accent: None,
                    })),
                    PrefsNode::SecretInput {
                        label: "凭据".into(),
                        has_value: false,
                        masked_hint: None,
                        placeholder: None,
                        on_change: ActionId::Named("secret".into()),
                        on_clear: ActionId::Named("clear".into()),
                    },
                ],
                footer_actions: vec![
                    action("保存", ActionId::Named("save".into())),
                    action("取消", ActionId::Inline(1)),
                ],
            }),
        })),
    });
    snapshot
}

// 等真实排版和焦点事件；不靠固定的显卡初始化或转场耗时猜测输入时机。
fn frame(prefs: &Preferences) {
    let (tx, rx) = mpsc::channel();
    probe(prefs, move |_, w, _| {
        w.on_next_frame(move |w, _| {
            w.on_next_frame(move |_, _| tx.send(()).unwrap());
        })
    });
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
}

fn press(prefs: &Preferences, key: &'static str) {
    probe(prefs, move |_, w, cx| {
        w.defer(cx, move |w, cx| {
            let keystroke = Keystroke::parse(key).unwrap();
            w.dispatch_keystroke(keystroke.clone(), cx);
            w.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
        })
    });
    frame(prefs);
}

fn click(prefs: &Preferences, x: f32, y: f32) {
    probe(prefs, move |_, w, cx| {
        w.defer(cx, move |w, cx| {
            let position = point(px(x), px(y));
            w.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            w.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
        })
    });
    frame(prefs);
}

// refresh 只唤醒后台。等窗口收到本次详情、页面与设置，再等排版，否则 Tab 可能跳过「采用」。
fn refresh_form(prefs: &Preferences, state: &Mutex<Snapshot>) {
    let page = |s: &Snapshot| s.session.as_ref()?.page.as_ref().map(Arc::as_ptr);
    let deadline = Instant::now() + Duration::from_secs(5);
    prefs.refresh();
    loop {
        let seen = probe(prefs, |p, _, _| p.snapshot.clone());
        frame(prefs);
        let expected = state.lock().unwrap();
        if seen.detail == expected.detail
            && Arc::ptr_eq(&seen.plugins, &expected.plugins)
            && page(&seen) == page(&expected)
        {
            break;
        }
        assert!(Instant::now() < deadline, "表单快照未送达");
    }
}

fn type_text(prefs: &Preferences, secret: bool, text: String) {
    probe(prefs, move |p, w, cx| {
        let edit = p
            .fields
            .edits
            .values()
            .find(|e| matches!(e.kind, Entry::Secret) == secret)
            .unwrap();
        let input = edit.state.read(cx);
        assert_eq!(input.presentation().is_masked(), secret);
        assert!(!secret || !input.is_copyable());
        input.focus_handle(cx).focus(w, cx);
        edit.state
            .update(cx, |input, cx| input.replace_all(text, w, cx));
    });
    frame(prefs);
}

fn focus_secret(prefs: &Preferences) {
    probe(prefs, |p, w, cx| {
        p.fields
            .edits
            .values()
            .find(|e| matches!(e.kind, Entry::Secret))
            .unwrap()
            .state
            .focus_handle(cx)
            .focus(w, cx);
    });
}

#[test]
fn gpui_installed_actions_wait_for_detail_and_restore_the_library() {
    let _window = GPUI.lock().unwrap_or_else(PoisonError::into_inner);
    let state = Arc::new(Mutex::new(Fixture::installed().0));
    let (prefs, rx) = open_probe(state.clone());
    let next = || {
        rx.recv_timeout(Duration::from_secs(3))
            .expect("未收到偏好命令")
    };
    let detail = |id: Option<&str>| {
        state.lock().unwrap().detail = id.map(Arc::from);
        refresh_form(&prefs, &state);
    };
    probe(&prefs, |p, w, cx| {
        w.resize(size(px(880.), px(620.)));
        p.navigate(Page::Plugins, w, cx);
    });
    frame(&prefs);
    // 用真实排版下的开关、告警和卡体命中验证三者互斥。只浏览卡片时没有选择或预览请求。
    click(&prefs, 502., 153.);
    assert!(matches!(next(), Command::Enable(id, false) if &*id == "battery"));
    assert!(probe(&prefs, |p, _, _| p.plugins.selected.is_none()));
    click(&prefs, 809., 232.);
    assert!(matches!(next(), Command::Select(Some(id)) if &*id == "devices"));
    detail(Some("devices"));
    // 从返回入口经总开关到更多操作。告警直达诊断，不应先请求渠道预览。
    for key in ["tab", "tab", "enter", "down", "enter"] {
        press(&prefs, key);
    }
    assert!(matches!(next(), Command::Reload(id) if &*id == "devices"));
    press(&prefs, "escape");
    assert!(matches!(next(), Command::Select(None)));
    click(&prefs, 332., 176.);
    assert!(matches!(next(), Command::Select(Some(id)) if &*id == "battery"));
    // 后台暂时仍回传上一插件的详情，不能展示默认值或允许编辑。
    assert!(probe(&prefs, |p, _, _| p.fields.edits.is_empty()));
    {
        let mut snapshot = state.lock().unwrap();
        Arc::make_mut(&mut snapshot.plugins)[0].settings = [
            ("low".into(), Value::Integer(23)),
            ("critical".into(), Value::Integer(11)),
        ]
        .into();
    }
    detail(Some("battery"));
    assert!(probe(&prefs, |p, _, _| p.fields.edits.len() == 2
        && p.scroll.max_offset().y == px(0.)));
    for (y, name, expected) in [(260., "low", 24), (368., "critical", 12)] {
        click(&prefs, 807., y);
        assert!(
            matches!(next(), Command::Setting { key, value: Some(Value::Integer(n)), .. } if key == name && n == expected)
        );
    }
    press(&prefs, "escape");
    assert!(matches!(next(), Command::Select(None)));
    detail(None);

    // 单列搜索命中四张卡，从底部反向 Tab 到最后一张，返回应保留过滤结果、滚动和卡体焦点。
    probe(&prefs, |_, w, _| w.resize(size(px(760.), px(480.))));
    frame(&prefs);
    let full = probe(&prefs, |p, _, _| p.plugins.library.max_offset().y);
    click(&prefs, 330., 88.);
    press(&prefs, "e");
    let search = probe(&prefs, |_, w, cx| w.focused(cx).unwrap());
    press(&prefs, "enter");
    assert!(matches!(next(), Command::Select(Some(id)) if &*id == "battery"));
    click(&prefs, 264., 40.);
    assert!(matches!(next(), Command::Select(None)));
    assert!(probe(&prefs, move |_, w, _| search.is_focused(w)));
    probe(&prefs, |_, w, cx| {
        w.blur(cx);
        w.focus_prev(cx);
    });
    press(&prefs, "shift-tab");
    press(&prefs, "shift-tab");
    let position = || {
        probe(&prefs, |p, w, cx| {
            let library = &p.plugins.library;
            // 分数缩放下复排会产生浮点尾差，按实际绘制的设备像素比较位置。
            (
                w.pixel_snap(library.offset().y),
                library.max_offset().y,
                w.focused(cx).unwrap(),
            )
        })
    };
    let before = position();
    assert!(before.0 < px(0.) && before.1 < full);
    press(&prefs, "enter");
    assert!(matches!(next(), Command::Select(Some(id)) if &*id == "timer"));
    press(&prefs, "escape");
    assert!(matches!(next(), Command::Select(None)));
    assert_eq!(before, position());
    press(&prefs, "tab");
    press(&prefs, "space");
    assert!(matches!(next(), Command::Enable(id, false) if &*id == "timer"));

    let target = ChannelId::new("battery", "low");
    prefs.open(Target::Channel(target.clone())).unwrap();
    assert!(matches!(next(), Command::Select(Some(id)) if &*id == "battery"));
    assert!(probe(&prefs, |p, _, _| p.cards.reveal));
    detail(Some("battery"));
    frame(&prefs);
    let highlight = probe(&prefs, |p, _, _| {
        assert!(!p.cards.reveal && p.scroll.offset().y < px(0.));
        p.cards.highlight.clone()
    });
    assert_eq!(highlight.as_ref(), Some(&target));
    // 首次排版可能先上报顶部可见卡；滚动定位后才轮到目标卡。
    loop {
        let Command::VisibleChannels(ids) = next() else {
            panic!("直达渠道时收到了预览以外的命令");
        };
        if ids.contains(&target) {
            break;
        }
    }
    close(&prefs);
}

#[test]
fn gpui_drafts_preview_and_close_use_the_live_form() {
    let _window = GPUI.lock().unwrap_or_else(PoisonError::into_inner);
    let state = Arc::new(Mutex::new(form()));
    let (prefs, rx) = open_probe(state.clone());
    let refresh = || refresh_form(&prefs, &state);
    let select = |id: &'static str| {
        probe(&prefs, move |p, _, cx| {
            p.select_plugin(Some(id.into()), Tab::First, cx)
        });
        assert!(
            matches!(rx.recv_timeout(Duration::from_secs(2)), Ok(Command::Select(Some(actual))) if &*actual == id)
        );
        state.lock().unwrap().detail = Some(id.into());
        refresh();
    };
    select("timer");
    let image = |expected| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            frame(&prefs);
            match probe(&prefs, |p, _, _| p.cards.single_image()) {
                Some((mode, image)) if mode == expected => break image,
                other => assert!(
                    Instant::now() < deadline,
                    "预览未切换至 {expected:?}，当前为 {:?}",
                    other.map(|(mode, _)| mode)
                ),
            }
        }
    };
    let first = image(Presentation::Compact);
    type_text(&prefs, true, "x".repeat(2561));
    assert!(Arc::ptr_eq(&first, &image(Presentation::Compact)));
    assert!(probe(&prefs, |p, w, cx| {
        let save = Binding::action(
            0,
            p.snapshot.session.as_ref().unwrap(),
            &ActionId::Named("save".into()),
        );
        !p.prepare(&save, w, cx) && p.fields.errors.len() == 1
    }));
    // 离开错误字段后点击保存仍须拒绝，取消则只发 on_close。
    for key in ["tab", "enter", "tab", "enter"] {
        press(&prefs, key);
    }
    let cancelled = || {
        matches!(
            rx.recv_timeout(Duration::from_secs(2)),
            Ok(Command::Action {
                session: 7,
                event: PrefsActionEvent {
                    id: ActionId::Inline(1),
                    payload: None
                }
            })
        )
    };
    assert!(cancelled());
    frame(&prefs);
    type_text(&prefs, true, "draft".into());
    probe(&prefs, |p, w, cx| p.back(w, cx));
    assert!(cancelled());
    frame(&prefs);
    // 业务页自带 View，不允许额外请求 Channel 或派发试发。
    focus_secret(&prefs);
    press(&prefs, "shift-tab");
    press(&prefs, "space");
    assert!(!Arc::ptr_eq(&first, &image(Presentation::Minimal)));
    press(&prefs, "enter");
    image(Presentation::Compact);
    // 同名同回调的两项合并后不能继承任一项的密钥。
    for duplicate in [true, false] {
        let mut s = state.lock().unwrap();
        let page = Arc::make_mut(s.session.as_mut().unwrap().page.as_mut().unwrap());
        let nodes = &mut page.subview.as_mut().unwrap().children;
        if duplicate {
            nodes.push(nodes[1].clone());
        } else {
            nodes.pop();
        }
        drop(s);
        refresh();
        if duplicate {
            assert_eq!(probe(&prefs, |p, _, _| p.fields.edits.len()), 2);
            type_text(&prefs, true, "draft".into());
        }
    }
    assert!(probe(&prefs, |p, _, cx| p.fields.edits.len() == 1
        && p.fields
            .edits
            .values()
            .all(|e| !e.dirty && e.state.read(cx).text().len() == 0)));
    // 行内开关与独立开关应同样跟随焦点滚动，滚出后 Space 不得修改值。
    {
        let mut s = state.lock().unwrap();
        let page = Arc::make_mut(s.session.as_mut().unwrap().page.as_mut().unwrap());
        let nodes = &mut page.subview.as_mut().unwrap().children;
        nodes.extend((0..24).map(|i| PrefsNode::Row {
            title: i.to_string(),
            description: None,
            icon: None,
            badge: None,
            modified: false,
            on_reset: None,
            trailing: (i == 23).then(|| {
                Box::new(PrefsNode::Input {
                    label: None,
                    field: PrefsInput::Toggle(false),
                    on_change: ActionId::Named("toggle".into()),
                })
            }),
        }));
    }
    refresh();
    focus_secret(&prefs);
    press(&prefs, "tab");
    assert!(probe(&prefs, |p, _, _| p.scroll.offset().y < px(-100.)));
    probe(&prefs, |p, _, cx| {
        p.scroll.set_offset(Default::default());
        cx.notify();
    });
    frame(&prefs);
    press(&prefs, "space");
    select("offline");
    type_text(&prefs, false, "草稿".into());
    Arc::make_mut(&mut state.lock().unwrap().plugins)
        .last_mut()
        .unwrap()
        .settings
        .insert("name".into(), Value::String("外部".into()));
    refresh();
    let text = || {
        probe(&prefs, |p, _, cx| {
            p.fields
                .edits
                .values()
                .find(|e| matches!(e.kind, Entry::Text))
                .unwrap()
                .state
                .read(cx)
                .text()
                .to_string()
        })
    };
    assert_eq!(text(), "草稿");
    press(&prefs, "tab");
    assert!(probe(&prefs, |p, w, cx| p.fields.edits.values().any(
        |e| matches!(e.kind, Entry::Text) && e.dirty && e.group.contains_focused(w, cx)
    )));
    assert!(probe(&prefs, |p, _, _| p.scroll.offset().y < px(0.)));
    press(&prefs, "enter");
    assert_eq!(text(), "外部");
    // 插件 ID 和槽名都没变，来源变化也必须丢弃尚未提交的密钥。
    type_text(&prefs, true, "stale".into());
    Arc::make_mut(&mut state.lock().unwrap().plugins)
        .last_mut()
        .unwrap()
        .origin = "replacement".into();
    refresh();
    assert!(probe(&prefs, |p, _, cx| p.fields.edits.values().any(
        |e| matches!(e.kind, Entry::Secret) && !e.dirty && e.state.read(cx).text().len() == 0
    )));
    type_text(&prefs, true, "draft".into());
    close(&prefs);
    assert!(
        matches!(rx.try_recv(), Ok(Command::Secret {plugin, key, expected_slot, value: Some(v)})
        if &*plugin=="offline" && key=="token" && &*expected_slot.origin=="replacement" && expected_slot.name=="token" && v=="draft")
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn gpui_read_only_navigation_respects_the_scroll_mask() {
    let _window = GPUI.lock().unwrap_or_else(PoisonError::into_inner);
    let prefs = Preferences::new(|| {
        let mut snapshot = form();
        let page = Arc::make_mut(snapshot.session.as_mut().unwrap().page.as_mut().unwrap());
        page.tabs.extend((1..=2).map(|i| Subpage {
            id: i.to_string(),
            title: format!("{} {i}", "较长的业务子页标题和详细说明".repeat(2)),
            actions: vec![],
            children: vec![],
        }));
        snapshot.config_error = Some("配置写保护".into());
        Box::new(Fixture(snapshot))
    });
    prefs.open(Target::Home).unwrap();
    probe(&prefs, |p, _, cx| p.show_fullscreen(cx));
    frame(&prefs);
    // 空名单末尾是筛选栏；写保护时只禁用策略，不应禁用筛选或插件子页。
    probe(&prefs, |_, w, cx| {
        w.blur(cx);
        w.focus_prev(cx);
    });
    press(&prefs, "left");
    assert!(probe(&prefs, |p, _, _| p.cards.filter == Filter::Alert));
    probe(&prefs, |p, _, cx| {
        p.scroll.scroll_to_bottom();
        cx.notify();
    });
    frame(&prefs);
    press(&prefs, "left");
    assert!(probe(&prefs, |p, _, _| p.scroll.offset().y < px(-100.)
        && p.cards.filter == Filter::Alert));
    press(&prefs, "shift-tab");
    assert!(probe(&prefs, |p, _, _| p.scroll.offset().y > px(-100.)));
    // 诊断是最后一项；直达、切换和重新 Tab 到它时，横向子页栏都要把它完整露出。
    let diagnostic_visible = || {
        probe(&prefs, |p, w, _| {
            let tabs = &p.plugins.tabs;
            // GPUI 的滚动上限保留两位小数，分数缩放下按实际设备像素核对两侧边界。
            let item = tabs.bounds_for_item(4).unwrap();
            let x = tabs.offset().x;
            x < px(0.)
                && w.pixel_snap(item.left() + x) >= w.pixel_snap(tabs.bounds().left())
                && w.pixel_snap(item.right() + x) <= w.pixel_snap(tabs.bounds().right())
        })
    };
    probe(&prefs, |p, _, cx| p.inspect("timer".into(), cx));
    frame(&prefs);
    assert!(diagnostic_visible());
    probe(&prefs, |p, _, cx| {
        p.select_plugin(Some("timer".into()), Tab::First, cx)
    });
    frame(&prefs);
    assert_eq!(probe(&prefs, |p, _, _| p.fields.edits.len()), 1);
    // 从输入框依次退到预览、返回、子页栏；方向键从首项回绕至诊断，再回到业务页。
    focus_secret(&prefs);
    for key in ["shift-tab", "shift-tab", "shift-tab", "left"] {
        press(&prefs, key);
    }
    assert!(probe(&prefs, |p, _, _| p.fields.edits.is_empty()));
    assert!(diagnostic_visible());
    press(&prefs, "tab");
    probe(&prefs, |p, _, cx| {
        p.plugins.tabs.set_offset(Default::default());
        cx.notify();
    });
    frame(&prefs);
    assert!(!diagnostic_visible());
    press(&prefs, "shift-tab");
    assert!(diagnostic_visible());
    press(&prefs, "right");
    assert_eq!(probe(&prefs, |p, _, _| p.fields.edits.len()), 1);
    close(&prefs);
}
