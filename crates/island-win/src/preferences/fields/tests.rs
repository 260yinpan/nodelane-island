use super::{
    ActionId, ActionStyle, Binding, Command, Entry, PrefsAction, PrefsActionEvent, PrefsNode,
    PrefsPage, Session, SettingType, Snapshot, Value,
};
use crate::preferences::{
    Backend, Preferences, Target,
    channels::Filter,
    plugins::Tab,
    shell::Page,
    tests::{Fixture, click, close, frame, press, probe, store::catalog},
};
use gpui::{Focusable, px, size};
use island_core::{
    activity::{ActivityViews, ChannelId, Presentation},
    prefs::{
        PluginHealth, PrefsInput, PreviewResponse, SettingSpec, SettingsSchema, Subpage, Subview,
        store::{Action, Screenshot, Status},
        window::{ChannelEdit, Open},
    },
    view::{TextStyle, View},
};
use std::{
    os::windows::io::BorrowedHandle,
    sync::{Arc, Mutex, PoisonError, mpsc},
    time::{Duration, Instant},
};

// 私有桌面只隔离 USER32；同进程并发启停 GPUI 应用曾卡住，按实际单实例生命周期验收。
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

fn open_probe(
    state: Arc<Mutex<Snapshot>>,
    target: Target,
) -> (Preferences, mpsc::Receiver<Command>) {
    let (tx, rx) = mpsc::channel();
    let prefs = Preferences::new(move || {
        Box::new(BackendProbe {
            state: state.clone(),
            sent: tx.clone(),
        })
    });
    prefs.open(target).unwrap();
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
                        on_change: ActionId::SecretNamed("secret".into()),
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

// refresh 只唤醒后台。等窗口收到本次详情、页面与设置，再等排版，否则 Tab 可能跳过「采用」。
fn refresh_form(prefs: &Preferences, state: &Mutex<Snapshot>) {
    let page = |s: &Snapshot| s.session.as_ref()?.page.as_ref().map(Arc::as_ptr);
    let deadline = Instant::now() + Duration::from_secs(5);
    prefs.refresh();
    loop {
        let (seen, pending) = probe(prefs, |p, _, _| (p.snapshot.clone(), p.plugins.pending));
        frame(prefs);
        let expected = state.lock().unwrap();
        if pending.is_none()
            && seen.detail == expected.detail
            && seen.scanning == expected.scanning
            && seen.config_error == expected.config_error
            && Arc::ptr_eq(&seen.plugins, &expected.plugins)
            && Arc::ptr_eq(&seen.store, &expected.store)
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

fn open_library(state: &Arc<Mutex<Snapshot>>) -> (Preferences, mpsc::Receiver<Command>) {
    let (prefs, rx) = open_probe(state.clone(), Target::Home);
    refresh_form(&prefs, state);
    probe(&prefs, |p, w, cx| {
        w.resize(size(px(880.), px(620.)));
        p.navigate(Page::Plugins, w, cx);
    });
    frame(&prefs);
    (prefs, rx)
}

#[test]
fn gpui_store_visits_only_visible_cards_and_installs_the_displayed_ticket() {
    let _window = GPUI.lock().unwrap_or_else(PoisonError::into_inner);
    let state = Arc::new(Mutex::new(Fixture::installed().0));
    state.lock().unwrap().store = catalog(None);
    let (prefs, rx) = open_library(&state);
    let next = || {
        rx.recv_timeout(Duration::from_secs(3))
            .expect("未收到商店命令")
    };
    let keys = |keys: &[&'static str]| {
        for key in keys {
            press(&prefs, key);
        }
    };
    let update = || refresh_form(&prefs, &state);
    click(&prefs, 545., 91.);
    assert!(matches!(next(), Command::Store(Action::Discover(q)) if q.is_empty()));
    assert!(
        matches!(next(), Command::Store(Action::Visible(ids)) if ids.len() < 9 && ids.iter().any(|id| id == "focus"))
    );
    click(&prefs, 362., 146.);
    press(&prefs, "f");
    assert!(rx.try_recv().is_err(), "发现页输入时不发起网络查询");
    press(&prefs, "enter");
    assert!(matches!(next(), Command::Store(Action::Discover(q)) if q == "f"));
    // 同一组可见 ID 在刷新后换了发行包，需要按新票据重取图标。
    let mut changed = catalog(None);
    Arc::get_mut(&mut changed).unwrap().items[1].ticket = "new-focus".into();
    state.lock().unwrap().store = changed;
    update();
    assert!(
        matches!(next(), Command::Store(Action::Visible(ids)) if ids.iter().any(|s| s == "focus"))
    );
    // 安装按钮与卡体命中互斥；浏览与验签不打开已安装插件会话。
    click(&prefs, 805., 319.);
    assert!(matches!(next(), Command::Store(Action::Install(t)) if t == "new-focus"));
    click(&prefs, 363., 413.);
    assert!(matches!(next(), Command::Store(Action::Detail(id)) if id == "timer"));
    assert!(matches!(next(), Command::Store(Action::Visible(ids)) if ids.is_empty()));
    let mut detail = catalog(Some("timer"));
    let item = Arc::get_mut(&mut detail).unwrap().detail.as_mut().unwrap();
    item.screenshots = vec![Screenshot::default(); 3];
    item.repository = None;
    item.ticket = "chosen-release".into();
    state.lock().unwrap().store = detail;
    update();
    assert!(matches!(next(), Command::Store(Action::Screenshot(0))));
    keys(&["tab", "space"]);
    assert!(matches!(next(), Command::Store(Action::Install(t)) if t == "chosen-release"));
    keys(&["tab", "enter"]);
    assert!(matches!(next(), Command::Select(Some(id)) if &*id == "timer"));
    press(&prefs, "escape");
    assert!(matches!(next(), Command::Select(None)));
    // Esc 返回同一商店详情，卸载默认聚焦取消；确认前不投递卸载。
    keys(&["tab", "tab", "tab", "enter", "enter"]);
    assert!(rx.try_recv().is_err());
    keys(&["tab", "tab", "tab", "tab", "end"]);
    assert!(matches!(next(), Command::Store(Action::Screenshot(2))));
    press(&prefs, "home");
    assert!(matches!(next(), Command::Store(Action::Screenshot(0))));
    press(&prefs, "escape");
    assert!(matches!(next(), Command::Store(Action::CloseDetail)));
    assert!(matches!(next(), Command::Store(Action::Visible(ids)) if !ids.is_empty()));
    press(&prefs, "enter");
    assert!(matches!(next(), Command::Store(Action::Detail(id)) if id == "timer"));
    assert!(matches!(next(), Command::Store(Action::Visible(ids)) if ids.is_empty()));
    state.lock().unwrap().store = catalog(Some("timer"));
    update();
    keys(&["tab", "tab", "tab", "enter", "shift-tab", "enter"]);
    assert!(matches!(next(), Command::Store(Action::Uninstall(id)) if id == "timer"));
    let mut uninstalled = catalog(None);
    Arc::get_mut(&mut uninstalled)
        .unwrap()
        .managed
        .remove("timer");
    state.lock().unwrap().store = uninstalled;
    update();
    assert!(
        probe(&prefs, |p, _, _| p.plugins.is_list()),
        "卸载后不能停在已清空的详情页"
    );
    close(&prefs);
}

#[test]
fn gpui_store_returns_to_managed_settings_and_reports_failed_uninstall() {
    let _window = GPUI.lock().unwrap_or_else(PoisonError::into_inner);
    let mut installed = Fixture::installed().0;
    // 即使开发目录覆盖了当前文件，受管包的更多操作也不能出现「打开源码」。
    installed.dev_root = Some(r"C:\Island Test\plugins".into());
    installed.store = catalog(None);
    let state = Arc::new(Mutex::new(installed));
    let (prefs, rx) = open_library(&state);
    let next = || rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let settings = || {
        assert!(matches!(next(), Command::Select(Some(id)) if &*id == "battery"));
        state.lock().unwrap().detail = Some("battery".into());
        refresh_form(&prefs, &state);
    };
    click(&prefs, 332., 232.);
    settings();
    // 从更新条进入商店；更新只提交票据，不额外启用或重载插件。
    for key in ["tab", "tab", "tab", "enter"] {
        press(&prefs, key);
    }
    assert!(matches!(next(), Command::Select(None)));
    assert!(matches!(next(), Command::Store(Action::Detail(id)) if id == "battery"));
    {
        let mut s = state.lock().unwrap();
        s.detail = None;
        s.store = catalog(Some("battery"));
    }
    refresh_form(&prefs, &state);
    press(&prefs, "tab");
    press(&prefs, "enter");
    assert!(
        matches!(next(), Command::Store(Action::Install(ticket)) if ticket == "ticket-battery")
    );
    press(&prefs, "escape");
    settings();
    assert!(matches!(next(), Command::Store(Action::CloseDetail)));
    for key in [
        "tab",
        "tab",
        "enter",
        "down",
        "down",
        "down",
        "enter",
        "shift-tab",
        "enter",
    ] {
        press(&prefs, key);
    }
    assert!(matches!(next(), Command::Store(Action::Uninstall(id)) if id == "battery"));
    assert!(matches!(next(), Command::Select(None)));
    let mut failed = catalog(None);
    Arc::get_mut(&mut failed).unwrap().error = Some("卸载失败".into());
    state.lock().unwrap().store = failed;
    refresh_form(&prefs, &state);
    assert!(probe(&prefs, |p, _, _| p.plugins.is_list()
        && p.error.as_deref() == Some("卸载失败")));
    close(&prefs);
}

#[test]
fn gpui_store_retries_the_page_and_waits_for_the_chosen_source() {
    let _window = GPUI.lock().unwrap_or_else(PoisonError::into_inner);
    let state = Arc::new(Mutex::new(Fixture::installed().0));
    let page = |error: bool| {
        let mut data = catalog(None);
        let store = Arc::get_mut(&mut data).unwrap();
        store.items.retain(|i| i.id == "tasks");
        store.more = !error;
        if error {
            store.error = Some("加载下一页失败".into());
            store
                .offline
                .insert(store.sources[1].url.clone(), "请求中断".into());
        }
        data
    };
    state.lock().unwrap().store = page(false);
    let (prefs, rx) = open_library(&state);
    let next = || rx.recv_timeout(Duration::from_secs(3)).unwrap();
    click(&prefs, 545., 91.);
    assert!(matches!(next(), Command::Store(Action::Discover(_))));
    assert!(matches!(next(), Command::Store(Action::Visible(ids)) if ids == ["tasks"]));
    click(&prefs, 742., 144.);
    for key in ["down", "down", "enter"] {
        press(&prefs, key);
    }
    assert!(
        matches!(next(), Command::Store(Action::Filter(Some(url))) if url == "https://main.example.org/v3/index.json")
    );
    // 末尾重试仍然翻页，不能用 Refresh 把已加载内容清空。
    for failed in [false, true] {
        state.lock().unwrap().store = page(failed);
        refresh_form(&prefs, &state);
        probe(&prefs, |_, w, cx| {
            w.blur(cx);
            w.focus_prev(cx);
        });
        press(&prefs, "enter");
        assert!(matches!(next(), Command::Store(Action::More)));
    }
    state.lock().unwrap().store = page(false);
    refresh_form(&prefs, &state);
    click(&prefs, 478., 278.);
    assert!(matches!(next(), Command::Store(Action::Detail(id)) if id == "tasks"));
    assert!(matches!(next(), Command::Store(Action::Visible(ids)) if ids.is_empty()));
    // 两个同名源只能靠地址区分，选中后另一项必须仍然可用。
    let conflict = |selected: Option<usize>| {
        let mut data = catalog(Some("tasks"));
        let store = Arc::get_mut(&mut data).unwrap();
        store.sources[1].name = "主站".into();
        let item = store.detail.as_mut().unwrap();
        item.sources.clone_from(&store.sources);
        if let Some(index) = selected {
            item.status = Status::Install;
            item.selected_url = Some(item.sources[index].url.clone());
            item.ticket = format!("tasks-{index}");
        }
        data
    };
    state.lock().unwrap().store = conflict(None);
    refresh_form(&prefs, &state);
    let back = probe(&prefs, |_, w, cx| w.focused(cx).unwrap());
    click(&prefs, 822., 102.);
    assert!(rx.try_recv().is_err(), "未选来源时不能使用默认票据");
    for key in ["tab", "tab", "tab", "enter"] {
        press(&prefs, key);
    }
    assert!(
        matches!(next(), Command::Store(Action::Choose { id, url }) if id == "tasks" && url == "https://labs.example.org/v3/index.json")
    );
    state.lock().unwrap().store = conflict(Some(1));
    refresh_form(&prefs, &state);
    assert!(rx.try_recv().is_err(), "选源不等于确认安装");
    assert!(probe(&prefs, move |_, w, _| back.is_focused(w)));
    click(&prefs, 325., 235.);
    assert!(rx.try_recv().is_err(), "重复点击当前来源无需重新加载详情");
    // 已选来源仍能切换；新来源回包前，旧票据也不能再提交。
    click(&prefs, 275., 235.);
    assert!(
        matches!(next(), Command::Store(Action::Choose { id, url }) if id == "tasks" && url == "https://main.example.org/v3/index.json")
    );
    click(&prefs, 822., 102.);
    assert!(rx.try_recv().is_err());
    state.lock().unwrap().store = conflict(Some(0));
    refresh_form(&prefs, &state);
    assert!(rx.try_recv().is_err());
    click(&prefs, 822., 102.);
    assert!(matches!(next(), Command::Store(Action::Install(ticket)) if ticket == "tasks-0"));
    close(&prefs);
}

#[test]
fn gpui_store_sources_confirm_removal_and_import_only_after_inspection() {
    let _window = GPUI.lock().unwrap_or_else(PoisonError::into_inner);
    let state = Arc::new(Mutex::new(Fixture::installed().0));
    state.lock().unwrap().store = catalog(None);
    let (prefs, rx) = open_library(&state);
    let next = || {
        rx.recv_timeout(Duration::from_secs(3))
            .expect("未收到来源命令")
    };
    let update = || refresh_form(&prefs, &state);
    click(&prefs, 820., 40.);
    for key in ["tab", "tab", "space"] {
        press(&prefs, key);
    }
    assert!(
        matches!(next(), Command::Store(Action::EnableSource(url, false)) if url == "https://main.example.org/v3/index.json")
    );
    // 首次确认 Enter 选择取消；再次移除并确认才提交。
    for key in ["tab", "tab", "enter", "enter"] {
        press(&prefs, key);
    }
    assert!(rx.try_recv().is_err());
    for key in ["tab", "tab", "tab", "tab", "enter", "shift-tab", "enter"] {
        press(&prefs, key);
    }
    assert!(
        matches!(next(), Command::Store(Action::RemoveSource(url)) if url == "https://main.example.org/v3/index.json")
    );
    for key in [
        "tab", "tab", "tab", "enter", "ctrl-a", "x", "tab", "tab", "enter",
    ] {
        press(&prefs, key);
    }
    assert!(
        matches!(next(), Command::Store(Action::SaveSource { previous: Some(old), source }) if old == "https://main.example.org/v3/index.json" && source.name == "x" && source.url == old && source.enabled)
    );
    let mut failed = catalog(None);
    Arc::get_mut(&mut failed).unwrap().error = Some("连接测试失败".into());
    state.lock().unwrap().store = failed;
    update();
    press(&prefs, "escape");
    assert!(
        probe(&prefs, |p, _, _| !p.plugins.is_list()),
        "测试失败后表单应保留"
    );
    // 后端规范化掉末尾斜杠并保存成功，另一源的离线错误不应阻止收起表单。
    for key in [
        "tab", "tab", "tab", "enter", "ctrl-a", "x", "tab", "end", "/", "tab", "enter",
    ] {
        press(&prefs, key);
    }
    assert!(
        matches!(next(), Command::Store(Action::SaveSource { previous: Some(old), source }) if source.url == format!("{old}/"))
    );
    let mut saved = catalog(None);
    let data = Arc::get_mut(&mut saved).unwrap();
    data.sources[0].name = "x".into();
    data.offline
        .insert(data.sources[1].url.clone(), "无法连接插件源".into());
    state.lock().unwrap().store = saved;
    update();
    press(&prefs, "escape");
    assert!(probe(&prefs, |p, _, _| p.plugins.is_list()));
    state.lock().unwrap().store = catalog(Some("timer"));
    update();
    // 模拟系统文件选择器交付路径；客户端不能在验签快照前使用旧的详情票据。
    probe(&prefs, |p, _, cx| {
        p.import_package("test.island".into(), cx)
    });
    assert!(
        matches!(next(), Command::Store(Action::Import(path)) if path.ends_with("test.island"))
    );
    let mut verifying = catalog(Some("timer"));
    let loading = Arc::get_mut(&mut verifying).unwrap();
    loading.busy = true;
    loading
        .detail
        .as_mut()
        .unwrap()
        .screenshots
        .push(Screenshot::default());
    state.lock().unwrap().store = verifying;
    update();
    assert!(rx.try_recv().is_err());
    let mut imported = catalog(Some("timer"));
    let item = Arc::get_mut(&mut imported)
        .unwrap()
        .detail
        .as_mut()
        .unwrap();
    item.source = "test.island".into();
    item.ticket = "verified-local".into();
    item.sources.clear();
    item.downloads = None;
    item.repository = None;
    item.screenshots = vec![Screenshot::default(); 2];
    state.lock().unwrap().store = imported;
    update();
    assert!(matches!(next(), Command::Store(Action::Screenshot(0))));
    assert!(rx.try_recv().is_err());
    // 已安装同 ID 包时，确认页的「更新为此包」「打开设置」后直接进入画廊，无卸载入口。
    for key in ["tab", "tab", "tab", "end"] {
        press(&prefs, key);
    }
    assert!(matches!(next(), Command::Store(Action::Screenshot(1))));
    for key in ["shift-tab", "shift-tab", "enter"] {
        press(&prefs, key);
    }
    assert!(matches!(next(), Command::Store(Action::Install(t)) if t == "verified-local"));
    press(&prefs, "escape");
    assert!(matches!(next(), Command::Store(Action::CloseDetail)));
    assert!(rx.try_recv().is_err());
    probe(&prefs, |p, _, cx| p.import_package("bad.island".into(), cx));
    assert!(matches!(next(), Command::Store(Action::Import(_))));
    let mut failed = catalog(None);
    Arc::get_mut(&mut failed).unwrap().error = Some("验签失败".into());
    state.lock().unwrap().store = failed;
    update();
    assert!(matches!(next(), Command::Store(Action::CloseDetail)));
    assert!(probe(&prefs, |p, _, _| p.plugins.is_list()
        && p.error.as_deref() == Some("验签失败")));
    close(&prefs);
}

#[test]
fn gpui_installed_actions_wait_for_detail_and_restore_the_library() {
    let _window = GPUI.lock().unwrap_or_else(PoisonError::into_inner);
    let state = Arc::new(Mutex::new(Fixture::installed().0));
    let (prefs, rx) = open_library(&state);
    let next = || {
        rx.recv_timeout(Duration::from_secs(3))
            .expect("未收到偏好命令")
    };
    let detail = |id: Option<&str>| {
        state.lock().unwrap().detail = id.map(Arc::from);
        refresh_form(&prefs, &state);
    };
    // 用真实排版下的开关、告警和卡体命中验证三者互斥。只浏览卡片时没有选择或预览请求。
    click(&prefs, 502., 209.);
    assert!(matches!(next(), Command::Enable(id, false) if &*id == "battery"));
    assert!(probe(&prefs, |p, _, _| p.plugins.selected.is_none()));
    click(&prefs, 809., 288.);
    assert!(matches!(next(), Command::Select(Some(id)) if &*id == "devices"));
    detail(Some("devices"));
    // 从返回入口经总开关到更多操作。告警直达诊断，不应先请求渠道预览。
    for key in ["tab", "tab", "enter", "escape", "enter", "down", "enter"] {
        press(&prefs, key);
    }
    assert!(matches!(next(), Command::Reload(id) if &*id == "devices"));
    press(&prefs, "escape");
    assert!(matches!(next(), Command::Select(None)));
    click(&prefs, 332., 232.);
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
    // 首次 Esc 取消输入而不写回，第二次才从静态设置回库。
    type_text(&prefs, false, "25".into());
    press(&prefs, "escape");
    assert!(probe(&prefs, |p, _, _| p.plugins.selected.is_some()
        && p.fields.edits.values().all(|e| !e.dirty)));
    press(&prefs, "escape");
    assert!(matches!(next(), Command::Select(None)));
    detail(None);

    // 单列搜索命中四张卡，从底部反向 Tab 到最后一张，返回应保留过滤结果、滚动和卡体焦点。
    probe(&prefs, |_, w, _| w.resize(size(px(760.), px(480.))));
    frame(&prefs);
    let full = probe(&prefs, |p, _, _| p.plugins.library().max_offset().y);
    click(&prefs, 330., 144.);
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
            let library = p.plugins.library();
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
    let (highlight, revealed) = probe(&prefs, |p, _, _| {
        (
            p.cards.highlight.clone(),
            !p.cards.reveal && p.scroll.offset().y < px(0.),
        )
    });
    assert!(revealed && highlight.as_ref() == Some(&target));
    // 首次排版可能先上报顶部可见卡；滚动定位后才轮到目标卡。
    loop {
        let Command::VisibleChannels(ids) = next() else {
            panic!("直达渠道时收到了预览以外的命令");
        };
        if ids.contains(&target) {
            break;
        }
    }
    // 直达末卡后无需再按 Tab 就能切换它的开关；快照刷新不能把后续焦点拉回去。
    press(&prefs, "space");
    assert!(matches!(next(), Command::Channel(id, ChannelEdit::Enabled(false)) if id == target));
    press(&prefs, "tab");
    {
        let mut s = state.lock().unwrap();
        s.plugins = Arc::from(s.plugins.as_ref());
    }
    refresh_form(&prefs, &state);
    press(&prefs, "right");
    assert!(matches!(next(), Command::Channel(id, ChannelEdit::Level(_)) if id == target));
    assert!(probe(&prefs, |p, _, _| p.scroll.offset().y < px(0.)));

    // 写保护且无可试发预览时，焦点留在有可访问名称的卡组，不绕回页首。
    state.lock().unwrap().config_error = Some("配置写保护".into());
    refresh_form(&prefs, &state);
    prefs.open(Target::Channel(target)).unwrap();
    frame(&prefs);
    assert!(probe(&prefs, |p, w, cx| p.scroll.offset().y < px(0.)
        && w.focused(cx).is_some_and(|h| h != p.focus
            && !h.tab_stop
            && h.is_rendered(w))));
    press(&prefs, "escape");
    // 写保护横幅缩小了可用高度，焦点仍应回到库中原来的卡体。
    assert_eq!(before.2, position().2);
    close(&prefs);
}

#[test]
fn gpui_scan_preserves_diagnostics_and_health_reveals_rejected_files() {
    let _window = GPUI.lock().unwrap_or_else(PoisonError::into_inner);
    let state = Arc::new(Mutex::new(Snapshot {
        scanning: true,
        ..Default::default()
    }));
    let (prefs, rx) = open_probe(state.clone(), Target::Diagnostic("timer".into()));
    let next = || rx.recv_timeout(Duration::from_secs(3)).unwrap();
    refresh_form(&prefs, &state);
    assert!(matches!(next(), Command::Select(Some(id)) if &*id == "timer"));
    assert!(probe(&prefs, |p, _, _| p.plugins.selected.as_deref()
        == Some("timer")
        && p.error.is_none()));

    let mut scanned = Fixture::new().0;
    for plugin in Arc::make_mut(&mut scanned.plugins) {
        plugin.preview = false;
    }
    scanned.detail = Some("timer".into());
    scanned.dev_root = Some(r"C:\Island Test\plugins".into());
    scanned.rejected = [
        r"C:\Island Test\cache\init.lua",
        r"C:\Island Test\plugins\config.toml",
        r"C:\Island Test\plugins\..\cache\init.lua",
        r"C:\Island Test\plugins\broken-0.lua",
        r"C:\Island Test\plugins\broken-1.lua",
        r"C:\Island Test\plugins\broken-2.lua",
    ]
    .into_iter()
    .map(|path| PluginHealth::Unloaded {
        path: path.into(),
        reason: "Header 缺失".into(),
    })
    .collect();
    *state.lock().unwrap() = scanned;
    probe(&prefs, |_, w, _| w.resize(size(px(760.), px(480.))));
    refresh_form(&prefs, &state);
    // 从实际诊断页末尾打开日志目录，确认直达没有丢失或落在默认子页。
    probe(&prefs, |p, w, cx| p.focus.focus(w, cx));
    press(&prefs, "shift-tab");
    press(&prefs, "enter");
    assert!(matches!(next(), Command::Open(Open::Logs)));

    // 先从详情进入，再从已打开的库及其余三个一级页重复直达。
    for from in [
        None,
        Some(Page::Plugins),
        Some(Page::Channels),
        Some(Page::Environment),
        Some(Page::Overview),
    ] {
        if let Some(page) = from {
            probe(&prefs, move |p, w, cx| {
                p.navigate(page, w, cx);
                p.plugins.library().set_offset(Default::default());
                cx.notify();
            });
            frame(&prefs);
        }
        click(&prefs, 100., 400.);
        if from.is_none() {
            assert!(matches!(next(), Command::Select(None)));
            state.lock().unwrap().detail = None;
            refresh_form(&prefs, &state);
        }
        assert!(probe(&prefs, |p, _, _| p.page == Page::Plugins
            && p.plugins.selected.is_none()
            && p.plugins.library().offset().y < px(0.)));
        // 跳过受管缓存、配置文件和越界路径，首个源码入口只能是开发目录里的 Lua 文件。
        let expanded = probe(&prefs, |p, _, _| p.plugins.library().max_offset().y);
        press(&prefs, "enter");
        assert!(probe(&prefs, |p, _, _| p.plugins.library().max_offset().y) < expanded);
        for key in ["space", "tab", "enter"] {
            press(&prefs, key);
        }
        assert!(
            matches!(next(), Command::Open(Open::Source(path)) if path.ends_with("broken-0.lua"))
        );
    }
    prefs.open(Target::Diagnostic("missing".into())).unwrap();
    assert!(matches!(next(), Command::Select(Some(id)) if &*id == "missing"));
    assert!(matches!(next(), Command::Select(None)));
    assert!(probe(&prefs, |p, _, _| p.plugins.selected.is_none()
        && p.error.is_some()));
    close(&prefs);
}

#[test]
fn gpui_offline_replacement_cannot_restore_or_submit_a_stale_secret() {
    let _window = GPUI.lock().unwrap_or_else(PoisonError::into_inner);
    let mut snapshot = form();
    snapshot.session = None;
    snapshot.detail = Some("offline".into());
    let original = snapshot.plugins.clone();
    let state = Arc::new(Mutex::new(snapshot));
    let (prefs, rx) = open_probe(state.clone(), Target::Home);
    probe(&prefs, |p, _, cx| {
        p.select_plugin(Some("offline".into()), Tab::First, cx)
    });
    refresh_form(&prefs, &state);
    assert!(matches!(rx.try_recv(), Ok(Command::Select(Some(id))) if &*id == "offline"));
    // 同一轮消息泵中撤下再恢复声明，关窗前不再排版，也绝不能提交原槽的草稿。
    type_text(&prefs, true, "stale".into());
    probe(&prefs, |p, w, cx| {
        let mut missing = (*p.snapshot).clone();
        Arc::make_mut(&mut missing.plugins)
            .last_mut()
            .unwrap()
            .schema = SettingsSchema::default();
        p.fields.revoke_secrets(&missing, w, cx);
        p.fields.revoke_secrets(&p.snapshot, w, cx);
        p.commit_fields(w, cx);
        cx.notify();
    });
    frame(&prefs);
    // A → 无设置的同 ID B → A；再分别覆盖只撤掉表单、只更换路径、只更换来源。
    for (path, origin, remove) in [
        (true, true, true),
        (false, false, true),
        (true, false, false),
        (false, true, false),
    ] {
        type_text(&prefs, true, "stale".into());
        assert!(probe(&prefs, |p, _, _| p
            .fields
            .edits
            .values()
            .any(|e| e.dirty)));
        {
            let mut s = state.lock().unwrap();
            let b = Arc::make_mut(&mut s.plugins).last_mut().unwrap();
            if path {
                b.source = "other/offline.lua".into();
            }
            if origin {
                b.origin = "replacement".into();
            }
            if remove {
                b.schema = SettingsSchema::default();
            }
        }
        refresh_form(&prefs, &state);
        if remove {
            assert!(probe(&prefs, |p, _, _| p.fields.edits.is_empty()));
        }
        state.lock().unwrap().plugins = original.clone();
        refresh_form(&prefs, &state);
        assert!(probe(&prefs, |p, _, cx| p.fields.edits.values().any(
            |e| matches!(e.kind, Entry::Secret) && !e.dirty && e.state.read(cx).text().len() == 0
        )));
    }
    close(&prefs);
    assert!(rx.try_recv().is_err(), "换源或关窗时不应提交旧草稿");
}

#[test]
fn gpui_drafts_preview_and_close_use_the_live_form() {
    let _window = GPUI.lock().unwrap_or_else(PoisonError::into_inner);
    let state = Arc::new(Mutex::new(form()));
    let (prefs, rx) = open_probe(state.clone(), Target::Home);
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
    type_text(&prefs, true, "cancel".into());
    press(&prefs, "escape");
    assert!(probe(&prefs, |p, _, cx| p.fields.edits.values().any(
        |e| matches!(e.kind, Entry::Secret) && !e.dirty && e.state.read(cx).text().len() == 0
    )));
    assert!(rx.try_recv().is_err());
    press(&prefs, "escape");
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
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            // 一帧不保证后台已处理 Select。只等确认和真实排版，不把可见性本身作为等待条件。
            if let Some(visible) = probe(&prefs, |p, w, _| {
                if p.plugins.pending.is_some() || p.snapshot.detail.as_deref() != Some("timer") {
                    return None;
                }
                let tabs = &p.plugins.tabs;
                let item = tabs.bounds_for_item(4)?;
                let x = tabs.offset().x;
                // 分数缩放下按实际设备像素核对两侧边界。
                Some(
                    x < px(0.)
                        && w.pixel_snap(item.left() + x) >= w.pixel_snap(tabs.bounds().left())
                        && w.pixel_snap(item.right() + x) <= w.pixel_snap(tabs.bounds().right()),
                )
            }) {
                break visible;
            }
            assert!(Instant::now() < deadline, "未收到详情或诊断子页未排版");
            frame(&prefs);
        }
    };
    probe(&prefs, |p, _, cx| p.inspect("timer".into(), cx));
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
    // 写保护时 on_close 也被禁止；夹具只接受撤销选择，不接受普通动作。
    press(&prefs, "escape");
    assert!(probe(&prefs, |p, _, _| p.page == Page::Plugins
        && p.plugins.selected.is_none()
        && p.fields.edits.is_empty()));
    close(&prefs);
}
