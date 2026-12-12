use Number::Integer as Int;
use SettingType as Kind;
use SettingValue as V;
use island_core::{
    activity::{ActivityViews, Presentation},
    prefs::{
        window::{ui::*, *},
        *,
    },
    view::{Color, Rect, Size, View},
};
use std::sync::Arc;

fn fixture(settings: Vec<(&str, Kind, V)>) -> Snapshot {
    let schema = SettingsSchema::new(
        settings
            .into_iter()
            .map(|(key, kind, default)| {
                (
                    key.into(),
                    SettingSpec {
                        label: key.into(),
                        group: None,
                        description: None,
                        default,
                        kind,
                    },
                )
            })
            .collect(),
    )
    .unwrap();
    Snapshot {
        plugins: Arc::new([Plugin {
            id: "test".into(),
            name: "测试".into(),
            version: "1".into(),
            author: None,
            description: None,
            source: "test.lua".into(),
            directory_plugin: false,
            icon: None,
            image: None,
            policy: Default::default(),
            settings: schema.defaults(),
            schema,
            secrets: Default::default(),
            reported_priority: None,
            activities: vec![],
            health: PluginHealth::Running,
            generation: Some(1),
            listens_to_settings: false,
            dynamic_preferences: false,
            preview: false,
            log: String::new(),
        }]),
        ..Default::default()
    }
}

fn name(s: &str) -> ActionId {
    ActionId::Named(s.into())
}

fn page(children: Vec<PrefsNode>, subview: Option<Subview>) -> Session {
    Session {
        plugin: "test".into(),
        id: 12,
        page: Some(
            PrefsPage {
                tabs: vec![Subpage {
                    id: "tab".into(),
                    title: "首选项".into(),
                    actions: vec![],
                    children,
                }],
                subview,
            }
            .into(),
        ),
        error: None,
    }
}

// 取宽窗主从布局最窄一档，直接对宿主交付的 DIP 命中框发输入。
fn draw(ui: &mut Ui, s: &Snapshot) -> Vec<Draw> {
    ui.frame(
        s,
        Size::new(760., 1800.),
        Theme {
            system_reduced: true,
            ..Default::default()
        },
        0.,
    )
    .to_vec()
}

fn label(d: &[Draw], name: &str) -> Rect {
    d.iter()
        .rev()
        .find_map(|item| match item {
            Draw::Text { rect, text, .. } if name == text => Some(*rect),
            _ => None,
        })
        .unwrap_or_else(|| panic!("找不到 {name}"))
}

fn edit(d: &[Draw], kind: EditKind) -> &Edit {
    d.iter()
        .find_map(|item| match item {
            Draw::Edit(e) if e.kind == kind => Some(e),
            _ => None,
        })
        .unwrap()
}

fn track(d: &[Draw]) -> Rect {
    let number = edit(d, EditKind::Number);
    d.iter()
        .find_map(|item| match item {
            Draw::Rect { rect, .. }
                if rect.y > number.rect.bottom() && rect.height == 4. && rect.width >= 120. =>
            {
                Some(*rect)
            }
            _ => None,
        })
        .unwrap()
}

fn click(ui: &mut Ui, s: &Snapshot, r: Rect) {
    let (x, y) = r.center();
    ui.input(s, Input::Down(x, y));
    ui.input(s, Input::Up(x, y));
}

fn open(s: &Snapshot) -> (Ui, Vec<Draw>) {
    let mut ui = Ui::default();
    let r = label(&draw(&mut ui, s), "插件");
    click(&mut ui, s, r);
    let d = draw(&mut ui, s);
    ui.take_commands();
    (ui, d)
}

fn type_in(ui: &mut Ui, s: &Snapshot, key: u64, text: &str) {
    ui.input(s, Input::Focus(key));
    ui.input(s, Input::Change(key, text.into()));
    ui.input(s, Input::Commit(key));
}

fn setting(ui: &mut Ui, key: &str, expected: Option<V>) {
    assert!(
        matches!(&ui.take_commands()[..], [Command::Setting { plugin, key: k, value }]
        if &**plugin == "test" && k == key && *value == expected)
    );
}

fn callback(ui: &mut Ui, key: &str, expected: Option<V>) {
    assert!(
        matches!(&ui.take_commands()[..], [Command::Action { session: 12, event }]
        if event.id == name(key) && event.payload == expected)
    );
}

#[test]
fn linked_slider_clamps_to_grid_and_only_streams_to_listeners() {
    let mut s = fixture(vec![
        (
            "a",
            Kind::Slider(NumericConstraints {
                min: Int(0),
                max: Int(100),
                step: Some(Int(5)),
                unit: Some("%".into()),
                lte: None,
                gte: None,
            }),
            V::Integer(10),
        ),
        (
            "b",
            Kind::Number(NumericConstraints {
                gte: Some("a".into()),
                ..Default::default()
            }),
            V::Integer(33),
        ),
    ]);
    for live in [false, true] {
        Arc::make_mut(&mut s.plugins)[0].listens_to_settings = live;
        let (mut ui, d) = open(&s);
        let r = track(&d);
        ui.input(&s, Input::Down(r.x + r.width * 0.1, r.y));
        ui.input(&s, Input::Move(r.right(), r.y));
        assert_eq!(edit(&draw(&mut ui, &s), EditKind::Number).value, "30");
        if live {
            setting(&mut ui, "a", Some(V::Integer(30)));
        } else {
            assert!(ui.take_commands().is_empty());
        }
        ui.input(&s, Input::Up(r.right(), r.y));
        if !live {
            setting(&mut ui, "a", Some(V::Integer(30)));
        }
        let d = draw(&mut ui, &s);
        type_in(&mut ui, &s, edit(&d, EditKind::Number).id, "35");
        assert!(ui.take_commands().is_empty());
        let d = draw(&mut ui, &s);
        assert_eq!(edit(&d, EditKind::Number).value, "35");
        label(&d, "b不能低于a");
    }
}

#[test]
fn managed_fields_in_dynamic_pages_use_settings_and_adopt_only_explicit_external_changes() {
    let mut s = fixture(vec![
        ("notify", Kind::Toggle, V::Bool(false)),
        (
            "offset",
            Kind::Number(NumericConstraints {
                step: Some(Number::Float(0.1)),
                min: Some(Number::Float(0.1)),
                max: Some(Number::Float(0.3)),
                ..Default::default()
            }),
            V::Float(0.2),
        ),
    ]);
    s.session = Some(page(
        vec![PrefsNode::ManagedSettingsSection {
            title: Some("托管".into()),
            keys: Some(vec!["notify".into(), "offset".into()]),
        }],
        None,
    ));
    let (mut ui, d) = open(&s);
    let toggle = label(&d, "notify");
    let (x, y) = d
        .iter()
        .find_map(|item| match item {
            Draw::Rect { rect, .. }
                if rect.width == 40.
                    && rect.height == 20.
                    && rect.center().1 == toggle.center().1 =>
            {
                Some(rect.center())
            }
            _ => None,
        })
        .unwrap();
    ui.input(&s, Input::Down(x, y));
    ui.input(&s, Input::Up(x, y));
    setting(&mut ui, "notify", Some(V::Bool(true)));
    click(&mut ui, &s, label(&d, "+"));
    setting(&mut ui, "offset", Some(V::Float(0.3)));
    let d = draw(&mut ui, &s);
    let key = edit(&d, EditKind::Number).id;
    assert_eq!(edit(&d, EditKind::Number).value, "0.3");
    ui.input(&s, Input::Focus(key));
    ui.input(&s, Input::Change(key, "0.12".into()));
    Arc::make_mut(&mut s.plugins)[0]
        .settings
        .insert("offset".into(), V::Float(0.3));
    let d = draw(&mut ui, &s);
    assert!(
        !d.iter()
            .any(|d| matches!(d, Draw::Text {text,..} if text == "采用"))
    );
    Arc::make_mut(&mut s.plugins)[0]
        .settings
        .insert("offset".into(), V::Float(0.1));
    let d = draw(&mut ui, &s);
    assert_eq!(edit(&d, EditKind::Number).value, "0.12");
    label(&d, "外部已更新为 0.1");
    click(&mut ui, &s, label(&d, "采用"));
    ui.input(&s, Input::Commit(key));
    let d = draw(&mut ui, &s);
    assert_eq!(edit(&d, EditKind::Number).value, "0.1");
    assert!(ui.take_commands().is_empty());
    click(&mut ui, &s, label(&d, "↺"));
    setting(&mut ui, "offset", None);
}

#[test]
fn enter_and_repeated_steps_survive_the_pre_dispatch_frame_and_intermediate_acks() {
    let mut s = fixture(vec![
        (
            "名称",
            Kind::Text {
                placeholder: None,
                max_length: None,
                pattern: None,
            },
            V::String("旧".into()),
        ),
        ("n", Kind::Number(Default::default()), V::Integer(1)),
    ]);
    let (mut ui, d) = open(&s);
    let key = edit(&d, EditKind::Text).id;
    ui.input(&s, Input::Focus(key));
    for value in ["新", "新版"] {
        ui.input(&s, Input::Change(key, value.into()));
        ui.input(
            &s,
            Input::Key {
                vk: 13,
                modifiers: 0,
            },
        );
        // Win32 先绘制、同步原生 EDIT，之后才取走命令。
        let d = draw(&mut ui, &s);
        let field = edit(&d, EditKind::Text);
        assert!(field.focused);
        assert_eq!(field.value, value);
        setting(&mut ui, "名称", Some(V::String(value.into())));
    }
    ui.input(&s, Input::Commit(key));
    assert!(ui.take_commands().is_empty());
    for ack in ["旧", "新", "新版"] {
        Arc::make_mut(&mut s.plugins)[0]
            .settings
            .insert("名称".into(), V::String(ack.into()));
        let d = draw(&mut ui, &s);
        assert_eq!(edit(&d, EditKind::Text).value, "新版");
    }
    let d = draw(&mut ui, &s);
    let n = edit(&d, EditKind::Number).id;
    let plus = label(&d, "+");
    ui.input(&s, Input::Focus(n));
    ui.input(&s, Input::Change(n, "10".into()));
    ui.input(
        &s,
        Input::Key {
            vk: 13,
            modifiers: 0,
        },
    );
    setting(&mut ui, "n", Some(V::Integer(10)));
    for expected in [11, 12, 13] {
        click(&mut ui, &s, plus);
        let d = draw(&mut ui, &s);
        assert_eq!(edit(&d, EditKind::Number).value, expected.to_string());
        setting(&mut ui, "n", Some(V::Integer(expected)));
    }
    Arc::make_mut(&mut s.plugins)[0]
        .settings
        .insert("n".into(), V::Integer(11));
    assert_eq!(edit(&draw(&mut ui, &s), EditKind::Number).value, "13");
    s.error = Some("写入失败".into());
    let d = draw(&mut ui, &s);
    assert_eq!(edit(&d, EditKind::Number).value, "11");
    assert!(ui.take_commands().is_empty());
}

#[test]
fn an_existing_failure_banner_does_not_repeatedly_rollback_a_retry_between_mouse_events() {
    let mut s = fixture(vec![(
        "n",
        Kind::Number(Default::default()),
        V::Integer(10),
    )]);
    s.error = Some("写入失败".into());
    let (mut ui, d) = open(&s);
    let field = edit(&d, EditKind::Number).id;
    let (x, y) = label(&d, "+").center();
    ui.input(&s, Input::Focus(field));
    ui.input(&s, Input::Change(field, "30".into()));
    ui.input(&s, Input::Down(x, y));
    let d = draw(&mut ui, &s);
    assert_eq!(edit(&d, EditKind::Number).value, "30");
    setting(&mut ui, "n", Some(V::Integer(30)));
    ui.input(&s, Input::Up(x, y));
    setting(&mut ui, "n", Some(V::Integer(31)));
    assert_eq!(
        edit(&draw(&mut ui, &s.clone()), EditKind::Number).value,
        "31"
    );
    // 重试又被拒绝；中间没有收到清空横幅的帧，失败文案也完全相同。
    s.error = Some("写入失败".into());
    assert_eq!(edit(&draw(&mut ui, &s), EditKind::Number).value, "10");
}

#[test]
fn a_dynamic_edit_stays_visible_until_the_plugin_returns_its_canonical_value() {
    let mut s = fixture(vec![]);
    let text = |value: &str| {
        page(
            vec![PrefsNode::Input {
                label: None,
                on_change: name("name"),
                field: PrefsInput::Text {
                    value: value.into(),
                    placeholder: None,
                    validation_error: None,
                },
            }],
            None,
        )
    };
    s.session = Some(text("旧"));
    let (mut ui, d) = open(&s);
    type_in(&mut ui, &s, edit(&d, EditKind::Text).id, " 新 ");
    assert_eq!(edit(&draw(&mut ui, &s), EditKind::Text).value, " 新 ");
    callback(&mut ui, "name", Some(V::String(" 新 ".into())));
    s.session = Some(text("新"));
    assert_eq!(edit(&draw(&mut ui, &s), EditKind::Text).value, "新");
    for value in ["重试一", "重试二"] {
        type_in(&mut ui, &s, edit(&d, EditKind::Text).id, value);
        callback(&mut ui, "name", Some(V::String(value.into())));
        assert_eq!(
            edit(&draw(&mut ui, &s.clone()), EditKind::Text).value,
            value
        );
        s.session.as_mut().unwrap().error = Some("请重试".into());
        assert_eq!(edit(&draw(&mut ui, &s), EditKind::Text).value, "新");
    }
}

#[test]
fn offline_settings_respect_unicode_reset_and_credential_boundaries() {
    let mut s = fixture(vec![
        (
            "title",
            Kind::Text {
                placeholder: None,
                max_length: Some(2),
                pattern: None,
            },
            V::String("甲".into()),
        ),
        (
            "token",
            Kind::SecretRef { placeholder: None },
            V::String(String::new()),
        ),
        (
            "accounts",
            Kind::Custom,
            V::Array(vec![V::String("private".into())]),
        ),
    ]);
    let p = &mut Arc::make_mut(&mut s.plugins)[0];
    p.health = PluginHealth::Disabled;
    p.generation = None;
    p.settings.insert("title".into(), V::String("乙".into()));
    p.settings
        .insert("undeclared".into(), V::String("private".into()));
    p.secrets.insert("token".into());
    let (mut ui, d) = open(&s);
    label(&d, "数组 · 1 项");
    assert!(!d.iter().any(|v| matches!(v, Draw::Text { text, .. } if text.contains("private") || text.contains("undeclared"))));
    let title = edit(&d, EditKind::Text).id;
    type_in(&mut ui, &s, title, "甲乙丙");
    assert!(ui.take_commands().is_empty());
    label(&draw(&mut ui, &s), "最多可输入 2 个字符");
    type_in(&mut ui, &s, title, "甲🌏");
    setting(&mut ui, "title", Some(V::String("甲🌏".into())));
    let d = draw(&mut ui, &s);
    click(&mut ui, &s, label(&d, "↺"));
    setting(&mut ui, "title", None);
    let secret = edit(&d, EditKind::Secret);
    assert!(secret.value.is_empty());
    type_in(&mut ui, &s, secret.id, "");
    assert!(ui.take_commands().is_empty());
    type_in(&mut ui, &s, secret.id, "new-secret");
    assert!(
        matches!(&ui.take_commands()[..], [Command::Secret { key, expected_slot, value: Some(v), .. }]
            if key == "token" && expected_slot == "token" && v == "new-secret")
    );
    let d = draw(&mut ui, &s);
    assert!(edit(&d, EditKind::Secret).value.is_empty());
    click(&mut ui, &s, label(&d, "清除"));
    assert!(matches!(
        &ui.take_commands()[..],
        [Command::Secret { expected_slot, value: None, .. }] if expected_slot == "token"
    ));
    ui.input(&s, Input::Focus(secret.id));
    ui.input(&s, Input::Change(secret.id, "temporary".into()));
    Arc::make_mut(&mut s.plugins)[0]
        .settings
        .insert("token".into(), V::String("another".into()));
    let d = draw(&mut ui, &s);
    let next = edit(&d, EditKind::Secret);
    assert_ne!(next.id, secret.id);
    assert!(next.value.is_empty());
    ui.input(&s, Input::Commit(secret.id));
    assert!(ui.take_commands().is_empty());
    type_in(&mut ui, &s, next.id, "replacement");
    assert!(
        matches!(&ui.take_commands()[..], [Command::Secret { expected_slot, value: Some(v), .. }]
        if expected_slot == "another" && v == "replacement")
    );
    click(&mut ui, &s, label(&d, "清除"));
    assert!(
        matches!(&ui.take_commands()[..], [Command::Secret { expected_slot, value: None, .. }]
        if expected_slot == "another")
    );
}

#[test]
fn tags_validate_add_remove_and_drag_across_wrapped_rows() {
    let values = |ns: &[i64]| V::Array(ns.iter().copied().map(V::Integer).collect());
    let mut s = fixture(vec![(
        "presets",
        Kind::Tags {
            item_type: TagItemType::Int,
            unit: Some("分钟".into()),
            unique: true,
            min: Some(Int(1)),
            max: Some(Int(60)),
            max_items: Some(4),
        },
        values(&[5, 15, 25]),
    )]);
    let (mut ui, d) = open(&s);
    let field = edit(&d, EditKind::Tags).id;
    for value in ["5", "0", "4.5"] {
        type_in(&mut ui, &s, field, value);
        assert!(ui.take_commands().is_empty());
    }
    type_in(&mut ui, &s, field, "30");
    setting(&mut ui, "presets", Some(values(&[5, 15, 25, 30])));
    let d = draw(&mut ui, &s);
    let (x, y) = label(&d, "5分钟").center();
    let (tx, ty) = label(&d, "25分钟").center();
    assert!(ty > y);
    ui.input(&s, Input::Down(x, y));
    ui.input(&s, Input::Move(tx, ty));
    assert!(ui.take_commands().is_empty());
    ui.input(&s, Input::Up(tx, ty));
    setting(&mut ui, "presets", Some(values(&[15, 25, 5, 30])));
    let d = draw(&mut ui, &s);
    click(&mut ui, &s, label(&d, "×"));
    setting(&mut ui, "presets", Some(values(&[15, 25, 5])));
    let d = draw(&mut ui, &s);
    // 拖动时外部更新了数组，松手不得将整份旧配置写回。
    let (x, y) = label(&d, "5分钟").center();
    let (tx, ty) = label(&d, "15分钟").center();
    ui.input(&s, Input::Down(x, y));
    ui.input(&s, Input::Move(tx, ty));
    Arc::make_mut(&mut s.plugins)[0]
        .settings
        .insert("presets".into(), values(&[5, 10, 25]));
    draw(&mut ui, &s);
    ui.input(&s, Input::Up(tx, ty));
    assert!(ui.take_commands().is_empty());
}

#[test]
fn removing_or_reordering_from_old_hit_boxes_keeps_just_appended_tags() {
    let values = |ns: &[i64]| V::Array(ns.iter().copied().map(V::Integer).collect());
    let s = fixture(vec![(
        "tags",
        Kind::Tags {
            item_type: TagItemType::Int,
            unit: None,
            unique: true,
            min: None,
            max: None,
            max_items: None,
        },
        values(&[5, 15]),
    )]);
    for reorder in [false, true] {
        let (mut ui, d) = open(&s);
        let key = edit(&d, EditKind::Tags).id;
        ui.input(&s, Input::Focus(key));
        ui.input(&s, Input::Change(key, "30".into()));
        ui.input(
            &s,
            Input::Key {
                vk: 13,
                modifiers: 0,
            },
        );
        setting(&mut ui, "tags", Some(values(&[5, 15, 30])));
        let first = label(&d, "5");
        if reorder {
            let (x, y) = first.center();
            let (tx, ty) = label(&d, "15").center();
            ui.input(&s, Input::Down(x, y));
            draw(&mut ui, &s);
            ui.input(&s, Input::Up(tx, ty));
            setting(&mut ui, "tags", Some(values(&[15, 5, 30])));
        } else {
            let remove = d
                .iter()
                .find_map(|item| match item {
                    Draw::Text { rect, text, .. } if text == "×" && rect.x == first.right() => {
                        Some(*rect)
                    }
                    _ => None,
                })
                .unwrap();
            click(&mut ui, &s, remove);
            setting(&mut ui, "tags", Some(values(&[15, 30])));
            click(&mut ui, &s, remove);
            assert!(ui.take_commands().is_empty());
        }
    }
}

#[test]
fn mixed_tags_append_the_selected_type_without_guessing_or_converting_other_values() {
    let mut s = fixture(vec![]);
    s.session = Some(page(
        vec![PrefsNode::Input {
            label: None,
            field: PrefsInput::Tags(vec![PrefsTag::String("A".into()), PrefsTag::Float(1.5)]),
            on_change: name("tags"),
        }],
        None,
    ));
    let (mut ui, d) = open(&s);
    let key = edit(&d, EditKind::Tags).id;
    type_in(&mut ui, &s, key, "001");
    let result = |v| Some(V::Array(vec![V::String("A".into()), V::Float(1.5), v]));
    callback(&mut ui, "tags", result(V::String("001".into())));
    click(&mut ui, &s, label(&d, "数字"));
    draw(&mut ui, &s);
    type_in(&mut ui, &s, key, "2");
    callback(
        &mut ui,
        "tags",
        Some(V::Array(vec![
            V::String("A".into()),
            V::Float(1.5),
            V::String("001".into()),
            V::Integer(2),
        ])),
    );
}

#[test]
fn replaced_inline_slider_and_write_protection_cancel_the_local_position() {
    let mut s = fixture(vec![]);
    let slider = |id| {
        page(
            vec![PrefsNode::Input {
                label: None,
                field: PrefsInput::Slider {
                    value: 10.,
                    bounds: NumberBounds {
                        min: Some(0.),
                        max: Some(100.),
                        step: Some(5.),
                        unit: None,
                    },
                },
                on_change: ActionId::Inline(id),
            }],
            None,
        )
    };
    s.session = Some(slider(1));
    let (mut ui, d) = open(&s);
    let r = track(&d);
    ui.input(&s, Input::Down(r.x, r.y));
    ui.input(&s, Input::Move(r.right(), r.y));
    s.session = Some(slider(2));
    draw(&mut ui, &s);
    assert!(ui.take_commands().is_empty());
    ui.input(&s, Input::Up(r.right(), r.y));
    assert!(ui.take_commands().is_empty());
    draw(&mut ui, &s);
    ui.input(&s, Input::Down(r.right(), r.y));
    s.config_error = Some("语法错误".into());
    ui.input(&s, Input::Up(r.right(), r.y));
    let d = draw(&mut ui, &s);
    let field = edit(&d, EditKind::Number);
    assert!(!field.enabled);
    assert_eq!(field.value, "10");
    assert!(ui.take_commands().is_empty());
}

#[test]
fn hiding_the_first_of_two_identical_secrets_never_redirects_its_draft_to_the_second() {
    let secret = |id| PrefsNode::SecretInput {
        label: "令牌".into(),
        has_value: false,
        masked_hint: None,
        placeholder: None,
        on_change: ActionId::Inline(id),
        on_clear: name("clear"),
    };
    let mut s = fixture(vec![]);
    s.session = Some(page(vec![secret(1), secret(2)], None));
    let (mut ui, d) = open(&s);
    let key = edit(&d, EditKind::Secret).id;
    ui.input(&s, Input::Focus(key));
    ui.input(&s, Input::Change(key, "discard".into()));
    s.session = Some(page(vec![secret(3)], None));
    let d = draw(&mut ui, &s);
    let second = edit(&d, EditKind::Secret);
    assert_ne!(second.id, key);
    assert!(!second.focused && second.value.is_empty());
    ui.input(&s, Input::Commit(key));
    ui.input(&s, Input::Commit(second.id));
    assert!(ui.take_commands().is_empty());
}

#[test]
fn replacing_a_pressed_footer_action_does_not_activate_its_replacement() {
    let sub = |label| {
        page(
            vec![],
            Some(Subview {
                title: "账号".into(),
                children: vec![],
                on_close: name("close"),
                footer_actions: vec![button(label)],
            }),
        )
    };
    let mut s = fixture(vec![]);
    s.session = Some(sub("保存"));
    let (mut ui, d) = open(&s);
    let (x, y) = label(&d, "保存").center();
    ui.input(&s, Input::Down(x, y));
    s.session = Some(sub("删除"));
    let d = draw(&mut ui, &s);
    assert!(label(&d, "删除").contains(x, y));
    ui.input(&s, Input::Up(x, y));
    assert!(ui.take_commands().is_empty());
    click(&mut ui, &s, label(&d, "删除"));
    callback(&mut ui, "删除", None);
}

#[test]
fn picker_uses_guard_only_on_black_and_select_keeps_integer_values() {
    let s = fixture(vec![
        (
            "accent",
            Kind::Color { presets: vec![] },
            V::String("#000000".into()),
        ),
        (
            "mode",
            Kind::Select {
                options: vec![
                    SelectOption {
                        value: SelectValue::String("a".into()),
                        label: "自动".into(),
                    },
                    SelectOption {
                        value: SelectValue::Integer(2),
                        label: "手动".into(),
                    },
                ],
                style: SelectStyle::Dropdown,
            },
            V::String("a".into()),
        ),
    ]);
    let (mut ui, d) = open(&s);
    label(&d, "黑底自动提亮");
    assert!(d.iter().any(
        |v| matches!(v, Draw::Text { color, .. } if *color == Color::ISLAND_BG.guarded_accent())
    ));
    let key = edit(&d, EditKind::Text).id;
    type_in(&mut ui, &s, key, "#010203");
    setting(&mut ui, "accent", Some(V::String("#010203".into())));
    click(&mut ui, &s, label(&d, "自动  ⌄"));
    let d = draw(&mut ui, &s);
    click(&mut ui, &s, label(&d, "手动"));
    setting(&mut ui, "mode", Some(V::Integer(2)));
}

fn button(label: &str) -> Action {
    Action {
        label: label.into(),
        icon: None,
        style: ActionStyle::Primary,
        loading: false,
        disabled: false,
        on_click: name(label),
    }
}

#[test]
fn subview_only_sends_session_draft_actions_and_non_crossing_range_pairs() {
    let mut s = fixture(vec![]);
    s.session = Some(page(
        vec![PrefsNode::Action(button("后台"))],
        Some(Subview {
            title: "草稿".into(),
            on_close: name("cancel"),
            children: vec![
                PrefsNode::SecretInput {
                    label: "凭据".into(),
                    has_value: false,
                    masked_hint: None,
                    placeholder: None,
                    on_change: name("draft"),
                    on_clear: name("clear"),
                },
                PrefsNode::RangePair {
                    low: 20.,
                    high: 50.,
                    bounds: NumberBounds {
                        min: Some(0.),
                        max: Some(100.),
                        step: Some(5.),
                        unit: Some("%".into()),
                    },
                    on_change: name("pair"),
                    on_reset: Some(name("reset")),
                },
            ],
            footer_actions: vec![
                button("保存"),
                Action {
                    loading: true,
                    ..button("连接")
                },
            ],
        }),
    ));
    let (mut ui, d) = open(&s);
    assert!(
        !d.iter()
            .any(|v| matches!(v, Draw::Text { text, .. } if text == "后台"))
    );
    type_in(&mut ui, &s, edit(&d, EditKind::Secret).id, "temporary");
    callback(&mut ui, "draft", Some(V::String("temporary".into())));
    click(&mut ui, &s, label(&d, "处理中…"));
    assert!(ui.take_commands().is_empty());
    let r = track(&d);
    ui.input(&s, Input::Down(r.x + r.width * 0.2, r.y));
    ui.input(&s, Input::Up(r.right(), r.y));
    callback(
        &mut ui,
        "pair",
        Some(V::Table(
            [
                ("low".into(), V::Float(50.)),
                ("high".into(), V::Float(50.)),
            ]
            .into(),
        )),
    );
    click(&mut ui, &s, label(&d, "↺"));
    callback(&mut ui, "reset", None);
    click(&mut ui, &s, label(&d, "保存"));
    callback(&mut ui, "保存", None);
    ui.input(
        &s,
        Input::Key {
            vk: 27,
            modifiers: 0,
        },
    );
    callback(&mut ui, "cancel", None);
}

#[test]
fn collection_sends_ordered_entity_ids_and_real_preview_switches_only_to_existing_views() {
    let mut s = fixture(vec![]);
    let items = ["A", "B"].map(|item| EntityItem {
        id: item.into(),
        title: item.into(),
        icon: None,
        subtitle: None,
        badges: vec![],
        meter: None,
        status_tone: PrefsTone::Neutral,
        enabled: None,
        on_toggle: None,
        on_edit: None,
        on_delete: Some(name("delete")),
        quick_actions: vec![],
    });
    s.session = Some(page(
        vec![
            PrefsNode::Collection {
                items: items.into(),
                empty: None,
                reorderable: true,
                on_reorder: Some(name("order")),
            },
            PrefsNode::IslandPreview(Box::new(PreviewResponse {
                views: ActivityViews {
                    minimal: Some(View::symbol("Clock")),
                    compact_leading: Some(View::symbol("Bell")),
                    ..Default::default()
                },
                accent: Some(Color::ACCENT_DEFAULT),
            })),
        ],
        None,
    ));
    let (mut ui, d) = open(&s);
    let (x, y) = label(&d, "⠿").center();
    ui.input(&s, Input::Down(x, y));
    ui.input(&s, Input::Up(x, label(&d, "A").center().1));
    callback(
        &mut ui,
        "order",
        Some(V::Array(vec![V::String("B".into()), V::String("A".into())])),
    );
    click(&mut ui, &s, label(&d, "删除"));
    callback(&mut ui, "delete", None);
    for mode in ["Minimal", "Expanded"] {
        click(&mut ui, &s, label(&d, mode));
        let d = draw(&mut ui, &s);
        assert!(d.iter().any(|item| matches!(item, Draw::Preview { kind: Preview::Island {
            presentation: Presentation::Minimal, response }, .. } if response.accent == Some(Color::ACCENT_DEFAULT))));
    }
    assert!(ui.take_commands().is_empty());
}
