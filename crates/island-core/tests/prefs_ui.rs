use island_core::{
    MonitorPolicy, ReducedMotionPolicy,
    activity::{
        ActivityId, ActivityViews, ChannelId, ChannelPolicy, DetachedGroup, InterruptionLevel,
        Placement, Residency,
    },
    arbiter::{ChannelOverride, PluginPolicy},
    prefs::{
        Action, ActionId, ActionStyle, ChannelMeta, PluginHealth, PrefsInput, PrefsNode, PrefsPage,
        PreviewResponse, PreviewUnavailable, SettingSpec, SettingType, SettingValue,
        SettingsSchema, Subpage,
        window::{
            ChannelEdit, Command, Open, Plugin, Preview, Session, Snapshot, Target,
            ui::{Draw, Edit, EditKind, Font, Input, Theme, Ui},
        },
    },
    view::{Color, HighContrastPalette, Rect, Size, View},
};
use std::sync::Arc;

#[path = "prefs_ui/channel_status.rs"]
mod channel_status;

fn plugin(id: &str, priority: u8) -> Plugin {
    Plugin {
        id: id.into(),
        name: id.into(),
        version: "1.2".into(),
        author: None,
        description: None,
        source: format!(r"C:\test\{id}.lua").into(),
        directory_plugin: false,
        icon: None,
        image: None,
        policy: PluginPolicy::default(),
        schema: Default::default(),
        settings: Default::default(),
        secrets: Default::default(),
        reported_priority: Some(priority),
        activities: Vec::new(),
        health: PluginHealth::Running,
        generation: Some(1),
        listens_to_settings: true,
        dynamic_preferences: false,
        preview: true,
        log: String::new(),
    }
}

struct Window {
    ui: Ui,
    state: Snapshot,
    size: Size,
    theme: Theme,
}

impl Window {
    fn new(width: f32, height: f32, plugins: Vec<Plugin>) -> Self {
        Self {
            ui: Ui::default(),
            state: Snapshot {
                plugins: plugins.into(),
                ..Snapshot::default()
            },
            size: Size::new(width, height),
            theme: Theme {
                system_reduced: true,
                ..Theme::default()
            },
        }
    }

    fn plugins_mut(&mut self) -> &mut [Plugin] {
        Arc::make_mut(&mut self.state.plugins)
    }

    fn draw(&mut self) -> &[Draw] {
        self.ui.frame(&self.state, self.size, self.theme, 1. / 60.)
    }

    fn send(&mut self, event: Input) {
        self.ui.input(&self.state, event);
    }

    fn label(&mut self, name: &str) -> Rect {
        let labels: Vec<_> = self
            .draw()
            .iter()
            .filter_map(|d| match d {
                Draw::Text { text, rect, .. } => Some((text.as_str(), *rect)),
                _ => None,
            })
            .collect();
        labels
            .iter()
            .find(|(s, _)| *s == name)
            .map(|(_, r)| *r)
            .unwrap_or_else(|| panic!("missing {name}: {labels:?}"))
    }

    fn has(&mut self, word: &str) -> bool {
        self.draw()
            .iter()
            .any(|d| matches!(d, Draw::Text { text, .. } if text.contains(word)))
    }

    fn click(&mut self, (x, y): (f32, f32)) {
        self.send(Input::Down(x, y));
        self.draw();
        self.send(Input::Up(x, y));
        self.draw();
    }

    fn choose(&mut self, name: &str) {
        let rect = self.label(name);
        self.click(rect.center());
    }

    fn key(&mut self, vk: u32) {
        self.send(Input::Key { vk, modifiers: 0 });
        self.draw();
    }

    fn edit(&mut self, kind: EditKind) -> Edit {
        self.draw()
            .iter()
            .find_map(|d| match d {
                Draw::Edit(e) if e.kind == kind => Some(e.clone()),
                _ => None,
            })
            .expect("可见的原生 EDIT")
    }

    fn actions(&mut self) -> Vec<Command> {
        self.ui.take_commands()
    }
}

#[test]
fn compact_master_detail_and_wide_search_keep_selection_and_end_the_session_once() {
    let mut w = Window::new(680., 480., vec![plugin("clock", 10), plugin("Music", 20)]);
    w.draw();
    w.click((24., 164.));
    assert!(w.actions().is_empty());
    let search = w.edit(EditKind::Search);
    assert_eq!(w.label("搜索插件"), search.rect);
    w.choose("搜索插件");
    assert!(w.edit(EditKind::Search).focused);
    assert!(!w.has("搜索插件"));
    w.send(Input::Change(search.id, "muS".into()));
    assert!(!w.has("clock"));
    w.key(13);
    assert!(matches!(w.actions().as_slice(), [Command::Select(Some(key))] if **key == *"Music"));
    assert!(w.has("← 插件清单"));
    assert!(!w.has("打开插件目录"));
    w.size.width = 760.;
    assert!(w.has("打开插件目录"));
    assert_eq!(w.edit(EditKind::Search).value, "muS");
    assert!(w.actions().is_empty());
    w.size.width = 759.;
    w.draw();
    w.key(27);
    assert!(matches!(w.actions().as_slice(), [Command::Select(None)]));
    assert!(w.has("打开插件目录"));
}

#[test]
fn interrupted_drag_is_inert_and_both_dock_views_send_only_the_moved_priority() {
    let mut alert = plugin("AlertOnly", 96);
    alert
        .policy
        .channels
        .insert("a".into(), ChannelPolicy::DEFAULT_ALERT);
    let mut w = Window::new(
        880.,
        620.,
        vec![
            plugin("first", 90),
            alert,
            plugin("second", 70),
            plugin("third", 10),
        ],
    );
    assert!(!w.has("AlertOnly"));
    for font in [Font::Strong, Font::Caption] {
        let position = |w: &mut Window, name: &str| {
            w.draw()
                .iter()
                .find_map(|d| match d {
                    Draw::Text {
                        text,
                        font: f,
                        rect,
                        ..
                    } if *f == font && text == name => Some(rect.center()),
                    _ => None,
                })
                .unwrap()
        };
        let (x, y) = position(&mut w, "third");
        let (a, b) = position(&mut w, "second");
        w.send(Input::Down(x, y));
        w.send(Input::Move(a, b));
        w.draw();
        w.send(Input::Cancel);
        w.send(Input::Up(a, b));
        assert!(w.actions().is_empty());
        w.draw();
        w.send(Input::Down(x, y));
        w.send(Input::Move(a, b));
        w.draw();
        w.send(Input::Up(a, b));
        assert!(
            matches!(w.actions().as_slice(), [Command::Priorities(patch)] if patch == &vec![(Arc::from("third"), Some(80))])
        );
    }
}

#[test]
fn placement_prune_and_return_keep_exact_members_and_do_not_confuse_unpublished_activities() {
    let members = vec![
        ActivityId::new("alive", "idle"),
        ActivityId::new("gone", "old"),
    ];
    let mut w = Window::new(880., 800., vec![plugin("alive", 20)]);
    w.state.placements.push(DetachedGroup {
        members: members.clone(),
        placement: Placement::clamped(0., 1.),
    });
    w.choose("清理已卸载插件的停放位置");
    assert!(matches!(w.actions().as_slice(), [Command::Prune(items)] if items == &members[1..]));
    w.choose("归位到 Dock");
    assert!(matches!(w.actions().as_slice(), [Command::Return(items)] if *items == members));
}

#[test]
fn all_channel_actions_use_effective_policy_and_no_placeholder_preview() {
    let mut w = Window::new(880., 740., vec![plugin("clock", 10)]);
    w.choose("打扰与渠道");
    w.choose("收起打扰等级说明");
    w.choose("按需");
    assert!(
        matches!(w.actions().as_slice(), [Command::Channel(key, ChannelEdit::Resident(Residency::OnDemand))] if *key == ChannelId::new("clock","default"))
    );
    let shield = w.label("全屏穿透");
    let point = (shield.right() + 24., shield.center().1);
    w.click(point);
    assert!(w.actions().is_empty());
    w.choose("强提醒");
    assert!(matches!(
        w.actions().as_slice(),
        [Command::Channel(
            _,
            ChannelEdit::Level(InterruptionLevel::Prominent)
        )]
    ));
    w.plugins_mut()[0].policy.overrides.insert(
        "alert".into(),
        ChannelOverride {
            level: Some(InterruptionLevel::Prominent),
            ..Default::default()
        },
    );
    w.draw();
    w.click(point);
    assert!(matches!(
        w.actions().as_slice(),
        [Command::Channel(_, ChannelEdit::BreakFullscreen(true))]
    ));
    w.choose("试发");
    assert!(
        matches!(w.actions().as_slice(), [Command::TestAlert(key)] if *key == ChannelId::new("clock","alert"))
    );
    w.state.trial_error = Some((
        ChannelId::new("clock", "alert"),
        PreviewUnavailable::TimedOut,
    ));
    assert!(w.has("预览超时"));
    w.plugins_mut()[0]
        .policy
        .overrides
        .get_mut("alert")
        .unwrap()
        .enabled = Some(false);
    w.choose("试发");
    assert!(w.actions().is_empty());
    w.plugins_mut()[0].preview = false;
    let (x, y) = w.label("试发").center();
    w.send(Input::Move(x, y));
    assert!(w.has("未提供预览视图"));
    assert!(!w.draw().iter().any(|d| matches!(d, Draw::Preview { .. })));
}

#[test]
fn end_then_arrow_cannot_change_a_hidden_channel_even_in_one_message_batch() {
    let mut p = plugin("sample", 50);
    p.policy.channels = (0..10)
        .map(|i| (format!("ch-{i}").into(), ChannelPolicy::DEFAULT_ACTIVITY))
        .collect();
    let mut w = Window::new(880., 480., vec![p]);
    w.choose("打扰与渠道");
    w.choose("收起打扰等级说明");
    let first = ChannelId::new("sample", "ch-0");
    for (redraw, modifiers, neighbor) in [(true, 0, "关闭"), (false, 4, "常驻")] {
        w.choose("按需");
        assert!(matches!(
            w.actions().as_slice(),
            [Command::Channel(key, ChannelEdit::Resident(Residency::OnDemand))] if *key == first
        ));
        w.send(Input::Key {
            vk: 35,
            modifiers: 0,
        });
        if redraw {
            assert!(!w.has("ch-0"));
        }
        w.key(39);
        assert!(w.actions().is_empty());
        assert!(w.has("ch-9"));
        w.send(Input::Key { vk: 9, modifiers });
        assert!(w.has("ch-0"));
        let target = w.label(neighbor);
        assert!(w.draw().iter().any(
            |d| matches!(d, Draw::Rect { rect, stroke: Some((_, 2.)), .. } if *rect == target)
        ));
        assert!(w.actions().is_empty());
    }
    // 按下后翻页，仍在原处松手也不能按上一帧的命中区域触发。
    let (x, y) = w.label("按需").center();
    w.send(Input::Down(x, y));
    w.send(Input::Key {
        vk: 34,
        modifiers: 0,
    });
    w.send(Input::Up(x, y));
    assert!(!w.has("ch-0"));
    assert!(w.actions().is_empty());
    w.key(33);
    w.key(39);
    assert!(matches!(
        w.actions().as_slice(),
        [Command::Channel(key, ChannelEdit::Resident(Residency::Off))] if *key == first
    ));
}

#[test]
fn hidden_plugin_switch_is_inert_and_page_keys_stay_in_the_list() {
    let mut w = Window::new(
        880.,
        480.,
        (0..12).map(|i| plugin(&format!("row-{i}"), 50)).collect(),
    );
    w.choose("插件");
    w.choose("row-0");
    w.actions();
    // Tab 移到同一行的开关，在重绘前滚动，不能被 Tab 的待定位请求拉回。
    w.send(Input::Key {
        vk: 9,
        modifiers: 0,
    });
    w.send(Input::Wheel {
        x: 300.,
        y: 300.,
        lines: -100.,
    });
    w.key(32);
    assert!(w.has("row-11"));
    w.key(13);
    assert!(w.actions().is_empty());
    w.key(36);
    assert!(!w.has("row-11"));
    w.key(32);
    assert!(matches!(w.actions().as_slice(), [Command::Enable(key, _)] if &**key == "row-0"));
}

#[test]
fn failed_trial_does_not_displace_the_live_activity_or_mark_another_row() {
    let mut w = Window::new(880., 1080., vec![plugin("clock", 10)]);
    let live = Arc::new(PreviewResponse {
        views: ActivityViews {
            compact_leading: Some(View::symbol("Clock")),
            ..Default::default()
        },
        accent: None,
    });
    w.state.preview = Some((ChannelId::new("clock", "default"), Ok(live.clone())));
    w.state.trial_error = Some((
        ChannelId::new("clock", "alert"),
        PreviewUnavailable::TimedOut,
    ));
    w.choose("插件");
    assert!(w.has("预览超时"));
    assert!(w.draw().iter().any(|d| matches!(d, Draw::Preview {
        kind: Preview::Island { response, .. }, ..
    } if Arc::ptr_eq(response, &live))));
    w.state.trial_error.as_mut().unwrap().0 = ChannelId::new("other", "alert");
    assert!(!w.has("预览超时"));
}

fn page(value: &str) -> Arc<PrefsPage> {
    Arc::new(PrefsPage {
        tabs: ["业务页一", "业务页二", "业务页三"]
            .into_iter()
            .map(|title| Subpage {
                id: title.into(),
                title: title.into(),
                actions: Vec::new(),
                children: vec![PrefsNode::Input {
                    label: Some("服务端点".into()),
                    field: PrefsInput::Text {
                        value: value.into(),
                        placeholder: Some("地址".into()),
                        validation_error: None,
                    },
                    on_change: ActionId::Named("update".into()),
                }],
            })
            .collect(),
        subview: None,
    })
}

#[test]
fn dirty_edit_survives_external_change_adoption_preempts_blur_and_old_sessions_cannot_commit() {
    let mut w = Window::new(880., 620., vec![plugin("sample", 1)]);
    w.state.session = Some(Session {
        plugin: "sample".into(),
        id: 7,
        page: Some(page("initial")),
        error: None,
    });
    w.choose("插件");
    let key = w.edit(EditKind::Text).id;
    w.actions();
    w.send(Input::Focus(key));
    w.send(Input::Change(key, "草稿".into()));
    w.state.session.as_mut().unwrap().page = Some(page("external"));
    assert_eq!(w.edit(EditKind::Text).value, "草稿");
    assert!(w.has("外部已更新为 external"));
    let (x, y) = w.label("采用").center();
    w.send(Input::Down(x, y));
    w.send(Input::Commit(key));
    w.send(Input::Up(x, y));
    assert_eq!(w.edit(EditKind::Text).value, "external");
    assert!(w.actions().is_empty());
    w.send(Input::Focus(key));
    w.send(Input::Change(key, "新版".into()));
    w.key(9);
    w.send(Input::Commit(key));
    assert!(
        matches!(w.actions().as_slice(), [Command::Action { session: 7, event }] if event.payload == Some(SettingValue::String("新版".into())))
    );
    w.send(Input::Focus(key));
    w.send(Input::Change(key, "过期".into()));
    w.state.session.as_mut().unwrap().id = 8;
    assert_ne!(w.edit(EditKind::Text).id, key);
    w.send(Input::Commit(key));
    assert!(w.actions().is_empty());
}

#[test]
fn blur_defers_only_the_following_inline_click_until_confirmation_or_a_new_page() {
    let form = |action| {
        let mut form = page("initial");
        Arc::make_mut(&mut form).tabs[0].actions.push(Action {
            label: "保存".into(),
            style: ActionStyle::Primary,
            icon: None,
            disabled: false,
            loading: false,
            on_click: action,
        });
        form
    };
    let mut w = Window::new(880., 620., vec![plugin("sample", 1)]);
    w.state.session = Some(Session {
        plugin: "sample".into(),
        id: 7,
        page: Some(form(ActionId::Inline(1))),
        error: None,
    });
    w.choose("插件");
    w.actions();
    let change_and_save = |w: &mut Window| {
        let edit = w.edit(EditKind::Text);
        w.send(Input::Focus(edit.id));
        w.send(Input::Change(edit.id, "修改".into()));
        w.choose("保存");
    };
    change_and_save(&mut w);
    assert!(
        matches!(w.actions().as_slice(), [Command::Action { event, .. }] if event.id == ActionId::Named("update".into()))
    );
    assert!(w.has("表单已更新，请再次确认操作"));
    w.key(13);
    assert!(
        matches!(w.actions().as_slice(), [Command::Action { event, .. }] if event.id == ActionId::Inline(1))
    );
    assert!(!w.has("再次确认"));
    change_and_save(&mut w);
    assert!(w.has("再次确认"));
    w.actions();
    w.state.session.as_mut().unwrap().page = Some(form(ActionId::Named("save".into())));
    assert!(!w.has("再次确认"));
    w.key(13);
    assert!(w.actions().is_empty());
    change_and_save(&mut w);
    assert!(
        matches!(w.actions().as_slice(), [Command::Action { .. }, Command::Action { event, .. }] if event.id == ActionId::Named("save".into()))
    );
}

#[test]
fn light_high_contrast_mirror_uses_window_ink_then_highlight_ink_even_during_drag() {
    let mut w = Window::new(880., 620., vec![plugin("clock", 1)]);
    let palette = HighContrastPalette {
        window: Color::TEXT_PRIMARY,
        window_text: Color::ISLAND_BG,
        button_text: Color::ISLAND_BG,
        gray_text: Color::rgb(0x555555),
        highlight: Color::rgb(0x000060),
        highlight_text: Color::rgb(0xffff00),
    };
    w.theme.contrast = Some(palette);
    let mirror = |w: &mut Window| {
        w.draw()
            .iter()
            .find_map(|d| match d {
                Draw::Text {
                    text,
                    font: Font::Caption,
                    rect,
                    color,
                    ..
                } if text == "clock" => Some((rect.center(), *color)),
                _ => None,
            })
            .unwrap()
    };
    let ((x, y), ink) = mirror(&mut w);
    assert_eq!(ink, palette.window_text);
    w.send(Input::Move(x, y));
    assert_eq!(mirror(&mut w).1, palette.highlight_text);
    assert!(w.draw().iter().any(|d| matches!(d, Draw::Rect { rect, fill, .. } if rect.contains(x,y) && *fill == palette.highlight)));
    w.send(Input::Down(x, y));
    w.send(Input::Move(x, y + 100.));
    assert_eq!(mirror(&mut w).1, palette.highlight_text);
}

#[test]
fn placeholder_is_drawn_until_focus_and_close_commits_secret_once_without_echoing_it() {
    let mut p = plugin("account", 1);
    p.schema = SettingsSchema::new(vec![(
        "token".into(),
        SettingSpec {
            label: "令牌".into(),
            description: None,
            group: None,
            default: SettingValue::String(String::new()),
            kind: SettingType::SecretRef {
                placeholder: Some("输入新令牌".into()),
            },
        },
    )])
    .unwrap();
    p.settings = p.schema.defaults();
    let mut w = Window::new(760., 1000., vec![p]);
    w.choose("插件");
    w.actions();
    let entry = w.edit(EditKind::Secret);
    assert!(entry.shows_placeholder());
    assert_eq!(w.label("输入新令牌"), entry.rect);
    w.choose("输入新令牌");
    assert!(!w.has("输入新令牌"));
    w.send(Input::Change(entry.id, "sample-input".into()));
    assert!(!w.has("sample-input"));
    assert!(w.actions().is_empty());
    w.send(Input::Blur);
    w.send(Input::Commit(entry.id));
    w.send(Input::Blur);
    assert!(
        matches!(w.actions().as_slice(), [Command::Secret { value: Some(value), .. }] if value == "sample-input")
    );
    assert!(w.edit(EditKind::Secret).value.is_empty());
    w.send(Input::Focus(entry.id));
    w.send(Input::Change(entry.id, "撤销的草稿".into()));
    w.state.config_error = Some("写保护".into());
    assert!(w.edit(EditKind::Secret).value.is_empty());
    w.state.config_error = None;
    assert!(w.edit(EditKind::Secret).value.is_empty());
    w.send(Input::Blur);
    assert!(w.actions().is_empty());
}

#[test]
fn scrolling_past_a_focused_edit_keeps_its_commit_target_until_the_native_blur() {
    let mut w = Window::new(880., 480., vec![plugin("sample", 1)]);
    let mut content = page("");
    let tab = &mut Arc::make_mut(&mut content).tabs[0];
    tab.children = vec![tab.children[0].clone(); 12];
    w.state.session = Some(Session {
        plugin: "sample".into(),
        id: 7,
        page: Some(content),
        error: None,
    });
    w.choose("插件");
    w.actions();
    let edit = w.edit(EditKind::Text);
    w.click(edit.rect.center());
    w.send(Input::Change(edit.id, "刚输入".into()));
    w.send(Input::Wheel {
        x: 700.,
        y: 300.,
        lines: -100.,
    });
    assert!(
        !w.draw()
            .iter()
            .any(|d| matches!(d, Draw::Edit(e) if e.id == edit.id))
    );
    w.key(13);
    assert!(w.actions().is_empty());
    w.key(27);
    w.send(Input::Commit(edit.id));
    w.send(Input::Blur);
    assert!(
        matches!(w.actions().as_slice(), [Command::Action { session: 7, event }] if event.payload == Some(SettingValue::String("刚输入".into())))
    );
}

#[test]
fn right_scrollbar_drags_clear_of_resize_border_and_narrow_content() {
    for width in [680., 760., 880.] {
        let plugins = (0..20)
            .map(|i| plugin(&format!("Plugin {i:02}"), 50))
            .collect();
        let mut w = Window::new(width, 480., plugins);
        w.draw();
        let compact = width < 760.;
        w.click((24., if compact { 164. } else { 208. }));
        let last = if compact {
            "Plugin 19"
        } else {
            "打开 state 目录"
        };
        assert!(!w.has(last));
        let thumb = w
            .draw()
            .iter()
            .find_map(|d| match d {
                Draw::Rect { rect, .. }
                    if rect.width == 4. && rect.height >= 24. && rect.x > width - 24. =>
                {
                    Some(*rect)
                }
                _ => None,
            })
            .expect("滚动条在窗口缩放区外");
        assert!(thumb.right() <= width - 12.);
        let (x, y) = thumb.center();
        w.send(Input::Down(x, y));
        w.send(Input::Move(x, 470.));
        w.send(Input::Up(x, 470.));
        assert!(w.label(last).right() < thumb.x);
        assert!(w.actions().is_empty());
    }
}

#[test]
fn late_channel_target_scrolls_to_the_named_row_and_protects_both_host_tabs() {
    for width in [680., 760., 880., 1560.] {
        let mut p = plugin("活动栏", 20);
        for i in 0..18 {
            let name = format!("channel_{i:02}");
            p.policy
                .channels
                .insert(name.as_str().into(), ChannelPolicy::DEFAULT_ALERT);
            p.policy.channel_meta.insert(
                name.as_str().into(),
                ChannelMeta {
                    label: Some(format!("提示 {i}").into()),
                    description: Some(
                        "一段需要按可用宽度折行的说明，用以检查特别窄的双栏详情区域。".into(),
                    ),
                },
            );
        }
        let mut w = Window::new(width, 480., vec![p]);
        w.state.session = Some(Session {
            plugin: "活动栏".into(),
            id: 3,
            page: Some(page("v")),
            error: None,
        });
        w.send(Input::Open(Target::Channel(ChannelId::new(
            "活动栏",
            "channel_17",
        ))));
        assert!(w.has("提示 17"));
        let mut depth = 0;
        let mut tabs = 0;
        for item in w.draw() {
            match item {
                Draw::PushClip(_) => depth += 1,
                Draw::PopClip => {
                    depth -= 1;
                    assert!(depth >= 0);
                }
                Draw::Text { rect, text, .. } => {
                    assert!(
                        rect.x >= 0. && rect.right() <= width + 0.01 && rect.height > 0.,
                        "{rect:?}: {text}"
                    );
                    if text.starts_with("业务页")
                        || text.starts_with("渠道")
                        || matches!(text.as_str(), "运行与诊断" | "诊断")
                    {
                        tabs += 1;
                    }
                }
                _ => {}
            }
        }
        assert_eq!(depth, 0);
        assert_eq!(tabs, 5);
        w.actions();
        let trial = w
            .draw()
            .iter()
            .rev()
            .find_map(|d| match d {
                Draw::Text { text, rect, .. } if text == "试发" => Some(rect.center()),
                _ => None,
            })
            .unwrap();
        w.click(trial);
        assert!(
            matches!(w.actions().as_slice(), [Command::TestAlert(key)] if *key == ChannelId::new("活动栏","channel_17"))
        );
    }
}

#[test]
fn diagnostics_stay_accessible_when_offline_or_in_safe_mode_and_log_is_a_read_only_edit() {
    let mut p = plugin("fault", 1);
    p.health = PluginHealth::SafeMode {
        reason: "初始化中断".into(),
        module_path: Some("shadow/fault/x.dll".into()),
    };
    p.log = "module log".into();
    let mut w = Window::new(880., 1000., vec![p]);
    w.choose("查看与处理");
    assert!(w.has("初始化中断"));
    assert!(w.has("shadow/fault/x.dll"));
    assert_eq!(w.edit(EditKind::Log).value, "module log");
    w.actions();
    w.choose("解除隔离并重试");
    assert!(matches!(w.actions().as_slice(), [Command::Retry(key)] if &**key == "fault"));
    w.choose("永久停用");
    assert!(matches!(
        w.actions().as_slice(),
        [Command::Enable(_, false)]
    ));
    w.plugins_mut()[0].health = PluginHealth::Warning {
        recent_errors: 2,
        watchdog_hits: 1,
        abandoned_generations: 1,
    };
    assert!(w.has("旧代卡死线程"));
    w.plugins_mut()[0].health = PluginHealth::Fatal {
        error: "C++ exception".into(),
    };
    w.choose("重新加载");
    assert!(matches!(w.actions().as_slice(), [Command::Reload(_)]));
    w.plugins_mut()[0].health = PluginHealth::Disabled;
    w.choose("配置与渠道");
    assert!(w.has("启用插件后可查看真实预览与试发"));
    assert!(!w.draw().iter().any(|d| matches!(
        d,
        Draw::Preview {
            kind: Preview::Island { .. },
            ..
        }
    )));
    w.state.rejected.push(PluginHealth::Unloaded {
        path: "bad.lua".into(),
        reason: "第 3 行：Header".into(),
    });
    w.choose("展开 未加载（1）");
    assert!(w.has("第 3 行"));
    w.choose("重新扫描");
    assert!(matches!(w.actions().as_slice(), [Command::Rescan]));
}

#[test]
fn hotkey_errors_are_local_and_config_lock_covers_click_and_keyboard() {
    let mut w = Window::new(880., 1100., vec![]);
    w.choose("岛与环境");
    w.choose("Win + Alt + I");
    assert!(w.ui.recording());
    w.send(Input::Key {
        vk: b'L'.into(),
        modifiers: 8,
    });
    assert!(w.has("系统保留"));
    w.key(8);
    assert!(!w.has("系统保留"));
    w.send(Input::Key {
        vk: b'J'.into(),
        modifiers: 2,
    });
    assert!(
        matches!(w.actions().as_slice(), [Command::Hotkey(h)] if h.binding.to_string() == "Ctrl+J")
    );
    w.choose("跟随鼠标光标");
    assert!(matches!(
        w.actions().as_slice(),
        [Command::Monitor(MonitorPolicy::Cursor)]
    ));
    w.key(39);
    assert!(matches!(
        w.actions().as_slice(),
        [Command::Monitor(MonitorPolicy::Foreground)]
    ));
    let (x, y) = w.label("跟随鼠标光标").center();
    w.send(Input::Down(x, y));
    w.state.config_error = Some("config.toml 存在语法错误（第 3 行）".into());
    w.send(Input::Up(x, y));
    w.choose("始终完整动效");
    assert!(w.actions().is_empty());
    w.choose("在编辑器中修复");
    assert!(matches!(
        w.actions().as_slice(),
        [Command::Open(Open::Config)]
    ));
}

#[test]
fn scrolling_away_from_the_recorder_stops_key_capture() {
    let mut w = Window::new(880., 480., vec![]);
    w.choose("岛与环境");
    w.key(35);
    w.choose("Win + Alt + I");
    assert!(w.ui.recording());
    w.send(Input::Wheel {
        x: 600.,
        y: 300.,
        lines: 100.,
    });
    assert!(!w.ui.recording());
    assert!(!w.has("请按下快捷键组合…"));
    w.send(Input::Key {
        vk: b'J'.into(),
        modifiers: 2,
    });
    assert!(w.actions().is_empty());
}

#[test]
fn focus_ring_tracks_offscreen_items_and_all_springs_stop_on_reduced_motion() {
    let mut w = Window::new(880., 480., vec![]);
    let highlight = Color::rgb(0x00ff00);
    w.theme.contrast = Some(HighContrastPalette {
        window: Color::ISLAND_BG,
        window_text: Color::TEXT_PRIMARY,
        button_text: Color::TEXT_PRIMARY,
        gray_text: Color::rgb(0xaaaaaa),
        highlight,
        highlight_text: Color::ISLAND_BG,
    });
    w.choose("岛与环境");
    w.send(Input::Key {
        vk: 9,
        modifiers: 4,
    });
    assert!(w.has("打开 state 目录"));
    let target = w.label("打开 state 目录");
    assert!(w.draw().iter().any(|d| matches!(d, Draw::Rect { rect, stroke: Some((c, 2.)), .. } if *rect == target && *c == highlight)));
    w.key(13);
    assert!(matches!(
        w.actions().as_slice(),
        [Command::Open(Open::State)]
    ));
    w.theme.system_reduced = false;
    w.choose("总览与停靠");
    assert!(w.ui.animating());
    for _ in 0..60 {
        w.draw();
    }
    assert!(!w.ui.animating());
    w.state.undo = Some((8, "entity".into()));
    w.draw();
    assert!(w.ui.animating());
    w.state.environment.reduced_motion = ReducedMotionPolicy::Reduced;
    w.draw();
    assert!(!w.ui.animating());
    w.choose("撤销");
    assert!(matches!(w.actions().as_slice(), [Command::Undo(8)]));
    w.state.undo = None;
    assert!(!w.has("已移除"));
}

#[test]
fn master_and_detail_scroll_independently_and_content_shrink_clamps_in_one_frame() {
    let plugins = (0..20)
        .map(|i| plugin(&format!("Plugin {i:02}"), 50))
        .collect();
    let mut w = Window::new(880., 480., plugins);
    w.choose("插件");
    let header = w.label("配置与渠道");
    w.send(Input::Wheel {
        x: 300.,
        y: 300.,
        lines: -100.,
    });
    assert!(w.has("Plugin 19"));
    assert_eq!(w.label("配置与渠道"), header);
    assert!(w.has("试发"));
    w.send(Input::Wheel {
        x: 700.,
        y: 300.,
        lines: -100.,
    });
    assert!(w.has("Plugin 19"));
    assert!(w.has("编辑 config.toml"));
    w.state.plugins = w.state.plugins[..1].into();
    assert!(w.draw().iter().any(
        |d| matches!(d, Draw::Text { text, rect, .. } if text == "Plugin 00" && rect.x < 468.)
    ));
    assert!(w.has("编辑 config.toml"));
}

fn text_plugin() -> Plugin {
    let mut p = plugin("static", 20);
    p.schema = SettingsSchema::new(vec![(
        "title".into(),
        SettingSpec {
            label: "标题".into(),
            description: None,
            group: None,
            default: SettingValue::String("原值".into()),
            kind: SettingType::Text {
                placeholder: None,
                max_length: None,
                pattern: None,
            },
        },
    )])
    .unwrap();
    p.settings = p.schema.defaults();
    p
}

#[test]
fn mounting_shows_host_channels_and_diagnostics_but_no_disposable_edit() {
    let mut w = Window::new(1120., 900., vec![text_plugin()]);
    w.plugins_mut()[0].dynamic_preferences = true;
    w.choose("插件");
    assert!(!w.has("标题"));
    w.state.session = Some(Session {
        plugin: "static".into(),
        id: 7,
        page: None,
        error: None,
    });
    assert!(!w.has("标题"));
    assert!(
        !w.draw()
            .iter()
            .any(|d| matches!(d, Draw::Edit(e) if e.kind == EditKind::Text))
    );
    assert!(w.has("正在加载"));
    w.actions();
    w.choose("按需");
    assert!(matches!(
        w.actions().as_slice(),
        [Command::Channel(
            _,
            ChannelEdit::Resident(Residency::OnDemand)
        )]
    ));
    w.choose("运行与诊断");
    assert!(w.has("过滤日志"));
    w.state.session.as_mut().unwrap().page = Some(page("动态值"));
    assert!(w.has("过滤日志"));
    w.choose("业务页一");
    assert_eq!(w.edit(EditKind::Text).value, "动态值");

    let session = w.state.session.as_mut().unwrap();
    session.page = None;
    session.error = Some("无法加载插件偏好页".into());
    assert!(w.has("偏好页出现告警"));
    assert_eq!(w.edit(EditKind::Text).value, "原值");
}

#[test]
fn static_edit_survives_reload_and_keyboard_can_adopt_before_committing() {
    let mut w = Window::new(880., 1000., vec![text_plugin()]);
    w.choose("插件");
    w.actions();
    let key = w.edit(EditKind::Text).id;
    w.send(Input::Focus(key));
    w.send(Input::Change(key, "我的输入".into()));
    w.plugins_mut()[0].generation = Some(2);
    w.plugins_mut()[0]
        .settings
        .insert("title".into(), SettingValue::String("外部值".into()));
    assert_eq!(w.edit(EditKind::Text).value, "我的输入");
    w.key(9);
    assert!(w.has("采用"));
    w.key(13);
    assert_eq!(w.edit(EditKind::Text).value, "外部值");
    assert!(w.actions().is_empty());
}

#[test]
fn loading_damage_is_local_only_after_page_motion_settles_and_stops_when_clipped() {
    let mut w = Window::new(880., 480., vec![plugin("network", 1)]);
    let mut content = page("v");
    let tab = &mut Arc::make_mut(&mut content).tabs[0];
    let loading = Action {
        label: "正在检测".into(),
        icon: None,
        style: ActionStyle::Primary,
        loading: true,
        disabled: false,
        on_click: ActionId::Named("check".into()),
    };
    tab.actions = vec![loading.clone(), loading];
    tab.children = vec![tab.children[0].clone(); 12];
    w.state.session = Some(Session {
        plugin: "network".into(),
        id: 5,
        page: Some(content),
        error: None,
    });
    w.theme.system_reduced = false;
    w.choose("插件");
    assert!(w.ui.animating());
    assert!(w.ui.loading_region().is_none());
    for _ in 0..60 {
        w.draw();
    }
    let region = w.ui.loading_region().expect("旋转指示器持续可见");
    assert!(region.x >= 468. && region.width > 96. && region.height == 32.);
    w.send(Input::Wheel {
        x: 700.,
        y: 300.,
        lines: -100.,
    });
    w.draw();
    assert!(w.ui.loading_region().is_none());
    assert!(!w.ui.animating());
    w.send(Input::Wheel {
        x: 700.,
        y: 300.,
        lines: 100.,
    });
    w.theme.system_reduced = true;
    assert!(w.has("处理中…"));
    assert!(!w.ui.animating());
    assert!(w.ui.loading_region().is_none());
}
