use super::*;
use crate::plugins::{
    Request, Services,
    tests::{isolated_installation, start_runtime},
};
use island_core::{
    MonitorPolicy, ReducedMotionPolicy,
    activity::{ActivityId, ChannelId, InterruptionLevel, Residency},
    prefs::{
        ActionId, PluginHealth, PrefsActionEvent, PrefsNode, PreviewUnavailable, SettingValue,
        window::{ChannelEdit, SecretSlot},
    },
    stage::MenuAction,
    view::Color,
};
use island_script::Credentials;
use std::{
    env, fs, process, thread,
    time::{Duration, Instant},
};

const PLUGIN: &str = r##"--[[
==IslandPlugin==
@id probe
@name 偏好探针
@api 1
@version 1
==/IslandPlugin==
==Settings==
count = { type = "number", label = "数量", min = 1, max = 10, default = 1 }
==/Settings==
==Channels==
empty = { kind = "activity" }
live = { kind = "activity" }
second = { kind = "activity" }
notice = { kind = "alert", level = "peek" }
unavailable = { kind = "alert" }
==/Channels==
]]
local ui, p = island.ui, island.prefs
local function alert(label)
  local text = ui.text(label)
  return {view = {compact = {leading = text}, expanded = {center = text}}}
end
local count = 1
island.on("settings", function(s) count = s.count end)
island.preferences {
  mount = function(ctx)
    local draft = 0
    return {
      actions = {
        edit = function(n) draft = n; ctx.session:set({}) end,
        remove = function()
          ctx.config.commit {
            settings = {count=1},
            remove = {title="条目", slots={"missing-" .. os.getenv("APPDATA")}},
          }
        end,
        fail = function() error("action failed") end,
      },
      view = function()
        return p.page { tabs = {{id="main", title="草稿" .. draft, children = {
          p.number {value=draft, on_change="edit"},
          p.action {label="保存", on_click=function() ctx.config.commit {settings={count=draft}} end},
          p.action {label="移除", on_click="remove"},
          p.action {label="出错", on_click="fail"},
        }}} }
      end,
    }
  end,
  preview = function(r)
    if r.channel == "empty" or r.channel == "unavailable" then return nil end
    if r.channel == "alert" then
      assert(r.kind == "alert" and r.level == "banner")
      return alert("隐含试发")
    end
    if r.kind == "alert" then
      if r.channel == "notice" and r.level == "peek" then
        return alert("轻扫")
      end
      assert(r.channel == "notice" and r.level == "prominent")
      return alert("试发")
    end
    assert(r.channel == "live" or r.channel == "second" or r.channel == "default")
    return {accent = count == 7 and "#abcdef" or "#123456", view = {minimal = ui.text("预览")}}
  end,
}
island.activity { id = "ready", channel = "live", priority = 26 }
island.activity { id = "another", channel = "second", priority = 26 }
"##;

#[track_caller]
fn until(window: &mut Window, check: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = window.snapshot();
        if check(&snapshot) {
            return snapshot;
        }
        assert!(
            Instant::now() < end,
            "等待插件快照超时：{:?}，{:?}，{:?}",
            snapshot.error,
            snapshot.rejected,
            snapshot.plugins.first().map(|p| (&p.health, &p.log))
        );
        thread::yield_now();
    }
}

fn title(snapshot: &Snapshot) -> Option<&str> {
    Some(&snapshot.session.as_ref()?.page.as_ref()?.tabs[0].title)
}

fn accent(snapshot: &Snapshot) -> Option<Color> {
    snapshot
        .previews
        .values()
        .find_map(|r| r.as_ref().ok()?.accent)
}

fn finish_trial(window: &mut Window) {
    let end = Instant::now() + Duration::from_secs(5);
    while window.trial.is_some() {
        assert!(Instant::now() < end, "试发结果超时");
        window.snapshot();
        thread::yield_now();
    }
    assert!(window.snapshot().trial_error.is_none());
}

fn global_trial_across_reload(window: &mut Window, source: &std::path::Path) -> Result<()> {
    window.dispatch(Command::Select(None))?;
    let trial = Command::TestAlert(ChannelId::new("probe", "unavailable"));
    window.dispatch(trial.clone())?;
    let failed = until(window, |s| s.trial_error.is_some());
    let old = failed.plugins[0].generation;
    window.runtime.routes.notify_diagnostics();
    assert_eq!(window.snapshot().trial_error, failed.trial_error);

    // 全局页没有选中插件，补齐原本返回 nil 的渠道后也应能再次试发。
    fs::write(
        source,
        PLUGIN.replace(
            r#"if r.channel == "empty" or r.channel == "unavailable" then return nil end"#,
            r#"if r.channel == "empty" then return nil end
               if r.channel == "unavailable" then return alert("已支持") end"#,
        ),
    )?;
    let loaded = until(window, |s| {
        s.plugins[0].generation != old && s.plugins[0].preview
    });
    assert!(loaded.trial_error.is_none(), "{:?}", loaded.trial_error);
    window.dispatch(trial.clone())?;
    finish_trial(window);

    // 故意到下一代就绪后才消费旧请求；旧代的 NotRunning 不得再次置灰新行。
    window.dispatch(trial)?;
    window.dispatch(Command::Reload("probe".into()))?;
    let routes = &window.runtime.routes;
    let end = Instant::now() + Duration::from_secs(5);
    while !routes.generation("probe").is_some_and(|g| {
        Some(g.handle) != loaded.plugins[0].generation
            && routes
                .prefs_capabilities("probe")
                .is_some_and(|c| c.preview)
    }) {
        assert!(Instant::now() < end, "等待重载超时");
        thread::yield_now();
    }
    assert!(window.snapshot().trial_error.is_none());
    Ok(())
}

fn stale_secret_commands(
    window: &mut Window,
    plugin: &str,
    config: &std::path::Path,
) -> Result<()> {
    let spec = window.runtime.routes.plugin_spec(plugin).unwrap();
    let store = Credentials::for_plugin(&spec)?;
    assert!(!store.has("token")? && !store.has("other")?);
    let queued = |slot: &str| {
        [None, Some("private-draft".into())].map(|value| Command::Secret {
            plugin: plugin.into(),
            key: "token".into(),
            expected_slot: SecretSlot {
                origin: spec.origin.clone(),
                name: slot.into(),
            },
            value,
        })
    };
    let reject = |window: &mut Window, commands| -> Result<()> {
        for command in commands {
            assert_eq!(
                window.command(command).unwrap_err(),
                "凭据引用已变更，请重新确认后操作"
            );
        }
        assert!(!store.has("token")? && !store.has("other")?);
        Ok(())
    };
    // 空引用解析为键名；两条命令均已入队，外部改指新槽后不消费任何窗口快照。
    let from_header = queued("token");
    let mut stale = queued("token")[0].clone();
    if let Command::Secret { expected_slot, .. } = &mut stale {
        expected_slot.origin = "other".into();
    }
    assert!(window.command(stale).unwrap_err().contains("来源已变更"));
    let text = fs::read_to_string(config)?;
    fs::write(
        config,
        format!("{text}[plugins.{plugin}.settings]\ntoken = \"other\"\n"),
    )?;
    reject(window, from_header)?;
    window.dispatch(Command::Select(Some(plugin.into())))?;
    until(window, |s| {
        s.plugins.iter().any(|p| {
            p.id.as_ref() == plugin && p.settings["token"] == SettingValue::String("other".into())
        })
    });
    // 反向复原仍在写入队列，磁盘和上次发现结果都指向旧槽。
    let from_file = queued("other");
    window
        .runtime
        .writers
        .config
        .set_setting(plugin, "token", &"".into(), None)?;
    reject(window, from_file)
}

fn exercise(controls: Arc<tray::Tray>, dir: PathBuf) -> Result<()> {
    let config = dir.join("config.toml");
    let state = PathBuf::from(env::var_os("LOCALAPPDATA").unwrap()).join("Island/state");
    fs::create_dir_all(&state)?;
    fs::write(state.join("initializing.plugin"), "suspect\n")?;
    fs::write(dir.join("plugins/probe.lua"), PLUGIN)?;
    let credential_plugin = format!("z-island-window-test-{}", process::id());
    fs::write(
        dir.join("plugins/credentials.lua"),
        format!(
            "--[[\n==IslandPlugin==\n@id {credential_plugin}\n@name 凭据探针\n@api 1\n@version 1\n==/IslandPlugin==\n==Settings==\ntoken = {{type='secret_ref', label='凭据', default=''}}\n==/Settings==\n]]"
        ),
    )?;
    fs::write(
        dir.join("plugins/suspect.lua"),
        "--[[\n==IslandPlugin==\n@id suspect\n@name 隔离探针\n@api 1\n@version 1\n==/IslandPlugin==\n==Settings==\ncount = {type='number', label='数量', default=8}\n==/Settings==\n]]\nerror('初始化失败:' .. island.settings.count)",
    )?;
    fs::write(
        dir.join("plugins/bad.lua"),
        "--[[\n==IslandPlugin==\n@api invalid\n==/IslandPlugin==\n]]",
    )?;
    fs::write(
        &config,
        format!(
            "# user comment\n[plugins.probe.channels.live]\nextra = 9 # keep\n[plugins.{credential_plugin}]\nenabled = false\n"
        ),
    )?;
    let runtime = Ok(Arc::new(start_runtime(|_| true)?));
    let services = Services {
        window: installed(controls.clone(), &runtime),
        controls: controls.clone(),
        tray: Ok(None),
        runtime,
    };
    let mut window = Window::connect(controls, services.runtime.as_ref().unwrap().clone())?;
    let first = until(&mut window, |s| {
        s.plugins
            .iter()
            .any(|p| p.preview && p.reported_priority == Some(26))
            && s.plugins
                .iter()
                .any(|p| matches!(p.health, PluginHealth::SafeMode { .. }))
            && s.plugins.iter().any(|p| p.id.as_ref() == credential_plugin)
    });
    assert_eq!(first.plugins[0].health, PluginHealth::Running);
    assert!(first.detail.is_none() && first.session.is_none());
    assert!(
        first
            .plugins
            .iter()
            .all(|p| p.settings.is_empty() && p.secrets.is_empty() && p.log.is_empty())
    );
    assert!(
        matches!(first.rejected.as_ref(), [PluginHealth::Unloaded{reason, ..}] if reason.contains("行"))
    );
    assert_eq!(first.environment.default_dir, dir.join("plugins"));
    assert!(first.plugins[0].dynamic_preferences);
    assert_eq!(window.handles().len(), 1);
    // 普通诊断刷新沿用失败事件；相同文案的下一次异步写入失败必须单独通知。
    let routes = window.runtime.routes.clone();
    routes.report_writer_error(Some("写入失败".into()));
    let error = window.snapshot().error.unwrap();
    routes.notify_diagnostics();
    assert!(Arc::ptr_eq(&error, &window.snapshot().error.unwrap()));
    routes.report_writer_error(Some("写入失败".into()));
    assert!(!Arc::ptr_eq(&error, &window.snapshot().error.unwrap()));
    routes.report_writer_error(None);
    assert!(window.snapshot().error.is_none());
    assert!(window.dispatch(Command::Retry("probe".into())).is_err());
    // 在实时推送和落盘前立即重试；首次执行必须看到刚接受的离线修改。
    window.dispatch(Command::Setting {
        plugin: "suspect".into(),
        key: "count".into(),
        value: Some(SettingValue::Integer(9)),
    })?;
    window.dispatch(Command::Retry("suspect".into()))?;
    let retried = until(&mut window, |s| {
        s.plugins
            .iter()
            .any(|p| matches!(p.health, PluginHealth::Fatal { .. }) && !p.preview)
    });
    assert!(
        matches!(&retried.plugins[1].health, PluginHealth::Fatal { error }
        if error.contains("初始化失败:9"))
    );
    assert_eq!(retried.plugins[0].generation, first.plugins[0].generation);
    stale_secret_commands(&mut window, &credential_plugin, &config)?;
    services.dispatch(Request::Menu(MenuAction::HideIsland))?;
    assert!(window.snapshot().hidden);
    window.dispatch(Command::Resume)?;
    assert!(!window.snapshot().hidden);
    let select = Command::Select(Some("probe".into()));
    let live = ChannelId::new("probe", "live");
    let empty = ChannelId::new("probe", "empty");
    let notice = ChannelId::new("probe", "notice");
    // 在消费回包前滚出前四张，迟到的结果不能进入新视口，也不能占用等待句柄。
    let visible = [
        "default",
        "second",
        "alert",
        "unavailable",
        "live",
        "empty",
        "notice",
    ]
    .map(|name| ChannelId::new("probe", name));
    window.dispatch(Command::VisibleChannels(visible.into()))?;
    window.drain_previews();
    assert_eq!(window.handles().len(), 1 + 4);
    window.dispatch(Command::VisibleChannels(vec![
        live.clone(),
        empty.clone(),
        notice.clone(),
    ]))?;
    let peek = until(&mut window, |s| s.previews.len() == 3);
    assert!(
        peek.previews[&notice]
            .as_ref()
            .unwrap()
            .views
            .compact_leading
            .is_some()
    );
    assert_eq!(window.handles().len(), 1);
    window.dispatch(Command::VisibleChannels(vec![live.clone(), empty.clone()]))?;
    let cards = until(&mut window, |s| s.previews.len() == 2);
    assert!(cards.session.is_none());
    assert_eq!(
        cards.previews[&empty],
        Err(PreviewUnavailable::NotImplemented)
    );
    assert!(cards.previews[&live].is_ok());
    assert!(!cards.previews.contains_key(&notice));
    assert!(
        window
            .dispatch(Command::Return(vec![
                ActivityId::new("probe", "ready"),
                ActivityId::new(&credential_plugin, "hidden")
            ]))
            .is_err()
    );
    window.dispatch(Command::VisibleChannels(vec![live.clone()]))?;
    window.dispatch(select.clone())?;
    let first = until(&mut window, |s| {
        title(s) == Some("草稿0") && accent(s) == Some(Color::rgb(0x123456))
    });
    assert_eq!(first.previews.len(), 1);
    assert!(Arc::ptr_eq(&first.plugins, &window.state.plugins));
    assert_eq!(window.handles().len(), 2);
    let action = |session, id: &str, payload| Command::Action {
        session,
        event: PrefsActionEvent {
            id: ActionId::Named(id.into()),
            payload,
        },
    };
    let session = first.session.unwrap();
    let old = session.id;
    let page = session.page.unwrap();
    let PrefsNode::Action(save) = &page.tabs[0].children[1] else {
        panic!("缺少内联保存动作");
    };
    window.dispatch(action(old, "edit", Some(SettingValue::Integer(4))))?;
    until(&mut window, |s| title(s) == Some("草稿4"));
    // 失焦先重绘，再送达同一会话上一页的保存；不得执行新页回调或丢掉草稿。
    let save = Command::Action {
        session: old,
        event: PrefsActionEvent {
            id: save.on_click.clone(),
            payload: None,
        },
    };
    window.dispatch(save.clone())?;
    let stale = until(&mut window, |s| {
        s.session.as_ref().is_some_and(|p| p.error.is_some())
    });
    assert_eq!(title(&stale), Some("草稿4"));
    let error = stale.session.unwrap().error.unwrap();
    assert_eq!(&*error, "偏好页操作未完成，请重新确认后重试");
    window.dispatch(save.clone())?;
    let repeated = until(&mut window, |s| {
        s.session
            .as_ref()
            .and_then(|s| s.error.as_ref())
            .is_some_and(|e| !Arc::ptr_eq(&error, e))
    });
    assert_eq!(repeated.session.unwrap().error.unwrap(), error);
    assert_eq!(stale.plugins[0].health, PluginHealth::Running);
    assert!(
        window
            .runtime
            .writers
            .config
            .settings_overrides("probe")?
            .is_empty()
    );
    window.dispatch(Command::Select(None))?;
    assert_eq!(window.handles().len(), 1);
    window.dispatch(select.clone())?;
    let before_rejection = until(&mut window, |s| title(s) == Some("草稿0"))
        .session
        .unwrap()
        .id;
    assert_ne!(old, before_rejection);
    assert!(window.dispatch(save).is_err());
    // 输入被 VM 拒绝后，即便旧保存仍在偏好服务中排队也不能越过错误。
    window.dispatch(action(
        before_rejection,
        "removed",
        Some(SettingValue::Integer(1)),
    ))?;
    let rejected = until(&mut window, |s| {
        s.session
            .as_ref()
            .is_some_and(|p| p.id != before_rejection && p.error.is_some())
    });
    assert_eq!(title(&rejected), Some("草稿0"));
    assert!(
        window
            .dispatch(action(before_rejection, "remove", None))
            .is_err()
    );
    let current = rejected.session.unwrap().id;
    window.dispatch(action(current, "fail", None))?;
    let failed = until(&mut window, |s| {
        s.session.as_ref().is_some_and(|p| p.error.is_some())
            && matches!(s.plugins[0].health, PluginHealth::Warning { .. })
    });
    assert_eq!(title(&failed), Some("草稿0"));
    assert!(failed.plugins[0].preview);
    assert_eq!(
        failed.session.unwrap().error.as_deref(),
        Some("偏好页操作未完成，请重新确认后重试")
    );
    let setting = |n| Command::Setting {
        plugin: "probe".into(),
        key: "count".into(),
        value: Some(SettingValue::Integer(n)),
    };
    assert!(window.dispatch(setting(22)).is_err());
    window.dispatch(setting(7))?;
    assert_eq!(
        window.snapshot().plugins[0].settings["count"],
        SettingValue::Integer(7)
    );
    until(&mut window, |s| accent(s) == Some(Color::rgb(0xabcdef)));
    let secret = "debug-must-never-show-this";
    let error = window
        .command(Command::Secret {
            plugin: "probe".into(),
            key: "count".into(),
            expected_slot: SecretSlot {
                origin: failed.plugins[0].origin.clone(),
                name: "count".into(),
            },
            value: Some(secret.into()),
        })
        .unwrap_err();
    assert!(!error.contains(secret));
    window.dispatch(Command::VisibleChannels(vec![live.clone(), notice.clone()]))?;
    until(&mut window, |s| {
        s.previews.get(&notice).is_some_and(Result::is_ok)
    });
    services.dispatch(Request::Menu(MenuAction::SetResidency(
        live.clone(),
        Residency::OnDemand,
    )))?;
    window.dispatch(Command::Channel(
        ChannelId::new("probe", "second"),
        ChannelEdit::Resident(Residency::OnDemand),
    ))?;
    services.dispatch(Request::Menu(MenuAction::HideIdle))?;
    window.dispatch(Command::Channel(
        notice.clone(),
        ChannelEdit::Level(InterruptionLevel::Prominent),
    ))?;
    window.dispatch(Command::Priorities(vec![("probe".into(), Some(42))]))?;
    window.dispatch(Command::Monitor(MonitorPolicy::Foreground))?;
    window.dispatch(Command::Motion(ReducedMotionPolicy::Reduced))?;
    window.dispatch(Command::FullscreenHide(false))?;
    until(&mut window, |s| {
        let p = &s.plugins[0].policy;
        p.priority == Some(42)
            && p.overrides.get("live").and_then(|o| o.resident) == Some(Residency::OnDemand)
            && p.overrides.get("second").and_then(|o| o.resident) == Some(Residency::OnDemand)
            && p.overrides.get("notice").and_then(|o| o.level) == Some(InterruptionLevel::Prominent)
            && s.environment.monitor_policy == MonitorPolicy::Foreground
            && s.environment.reduced_motion == ReducedMotionPolicy::Reduced
            && !s.environment.idle_visible
            && !s.environment.fullscreen_hide
    });
    // 紧凑菜单和偏好窗口连续设置两个按需渠道：从磁盘重新发现也必须同时生效。
    window.runtime.writers.config.flush()?;
    let saved = island_script::discover(&dir)?;
    let probe = saved.plugins.iter().find(|p| p.id == "probe").unwrap();
    for name in ["live", "second"] {
        assert_eq!(
            probe.policy.overrides[name].resident,
            Some(Residency::OnDemand)
        );
    }
    let cards = until(&mut window, |s| {
        s.previews.get(&notice).is_some_and(Result::is_ok)
    });
    assert!(
        cards.previews[&notice]
            .as_ref()
            .unwrap()
            .views
            .expanded
            .center
            .is_some()
    );
    assert!(cards.trial_error.is_none() && window.trial.is_none());
    window.dispatch(Command::TestAlert(notice.clone()))?;
    finish_trial(&mut window);
    assert_eq!(accent(&window.snapshot()), Some(Color::rgb(0xabcdef)));
    let unavailable = ChannelId::new("probe", "unavailable");
    window.dispatch(Command::TestAlert(unavailable.clone()))?;
    let failed_trial = until(&mut window, |s| s.trial_error.is_some());
    assert_eq!(accent(&failed_trial), Some(Color::rgb(0xabcdef)));
    assert_eq!(
        failed_trial.trial_error,
        Some((unavailable, PreviewUnavailable::NotImplemented))
    );
    // 不消费旧试发直到同代 Settings 已生效；撤销后不得重新发起桌面请求。
    window.dispatch(Command::TestAlert(notice.clone()))?;
    let generation = window.runtime.routes.generation("probe").unwrap();
    let revision = generation.settings_revision();
    window.dispatch(setting(5))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while generation.settings_revision() == revision {
        assert!(Instant::now() < deadline, "等待插件应用 Settings 超时");
        thread::yield_now();
    }
    window.update(window.runtime.routes.diagnostics());
    assert!(window.trial.is_none());
    let refreshed = until(&mut window, |s| accent(s) == Some(Color::rgb(0x123456)));
    assert!(refreshed.previews.contains_key(&live));
    assert!(refreshed.trial_error.is_none());
    window.dispatch(setting(7))?;
    until(&mut window, |s| accent(s) == Some(Color::rgb(0xabcdef)));
    services.dispatch(Request::Menu(MenuAction::DisableAlerts(notice.clone())))?;
    until(&mut window, |s| {
        s.plugins[0].policy.overrides["notice"].enabled == Some(false)
    });
    window.dispatch(Command::TestAlert(notice.clone()))?;
    assert!(
        matches!(window.snapshot().trial_error, Some((id, PreviewUnavailable::Failed(_))) if id == notice)
    );
    assert_eq!(accent(&window.snapshot()), Some(Color::rgb(0xabcdef)));
    // 真实事务只查询当前临时目录独有的空槽，无需写入任何凭据；撤销应独立于页面会话。
    window.dispatch(action(current, "remove", None))?;
    let removed = until(&mut window, |s| s.undo.is_some());
    let (id, label) = removed.undo.unwrap();
    assert_eq!(label, "条目");
    assert_eq!(
        removed.plugins[0].settings["count"],
        SettingValue::Integer(1)
    );
    window.dispatch(Command::Select(None))?;
    assert!(window.dispatch(Command::Undo(id + 1)).is_err());
    window.dispatch(Command::Undo(id))?;
    let restored = window.snapshot();
    assert!(restored.undo.is_none());
    assert!(restored.detail.is_none() && restored.plugins[0].settings.is_empty());
    window.dispatch(select.clone())?;
    assert_eq!(
        window.snapshot().plugins[0].settings["count"],
        SettingValue::Integer(7)
    );
    let before = until(&mut window, |s| title(s).is_some())
        .session
        .unwrap()
        .id;
    window.dispatch(Command::Reload("probe".into()))?;
    until(&mut window, |s| {
        s.session
            .as_ref()
            .is_some_and(|s| s.id != before && s.page.is_some())
    });
    assert!(window.dispatch(action(before, "remove", None)).is_err());
    global_trial_across_reload(&mut window, &dir.join("plugins/probe.lua"))?;
    window.dispatch(select)?;
    let implicit = ChannelId::new("probe", "default");
    window.dispatch(Command::VisibleChannels(vec![implicit.clone()]))?;
    let preview = until(&mut window, |s| s.previews.contains_key(&implicit));
    assert!(accent(&preview).is_some());
    window.dispatch(Command::TestAlert(ChannelId::new("probe", "alert")))?;
    finish_trial(&mut window);
    window.dispatch(Command::Channel(live, ChannelEdit::Reset))?;
    window.dispatch(Command::Enable("probe".into(), false))?;
    let offline = until(&mut window, |s| {
        matches!(s.plugins[0].health, PluginHealth::Disabled) && s.session.is_none()
    });
    assert!(offline.previews.is_empty());
    assert!(!offline.plugins[0].dynamic_preferences);
    assert!(
        window
            .dispatch(Command::Priorities(vec![("probe".into(), None)]))
            .is_err()
    );
    window.dispatch(setting(3))?;
    assert_eq!(
        window.snapshot().plugins[0].settings["count"],
        SettingValue::Integer(3)
    );
    window.runtime.writers.config.flush()?;
    let text = fs::read_to_string(&config)?;
    // 新增的根字段必须排在表之前，原表的前置注释和行尾注释仍附着在原位置。
    assert!(
        text.contains("# user comment\n[plugins.probe.channels.live]\nextra = 9 # keep"),
        "{text}"
    );
    assert!(!text.contains(secret));
    let file = text.parse::<toml::Table>()?;
    let plugin = &file["plugins"]["probe"];
    assert_eq!(plugin["settings"]["count"].as_integer(), Some(3));
    assert_eq!(
        plugin["channels"]["notice"]["enabled"].as_bool(),
        Some(false)
    );
    assert!(plugin["channels"]["live"].get("resident").is_none());
    assert_eq!(
        plugin["channels"]["second"]["resident"].as_str(),
        Some("on_demand")
    );
    fs::write(&config, "# broken\nbad = ]\n")?;
    let locked = until(&mut window, |s| {
        s.config_error
            .as_ref()
            .is_some_and(|e| e.contains("第 2 行"))
    });
    assert_eq!(
        locked.plugins[0].settings["count"],
        SettingValue::Integer(3)
    );
    assert!(window.dispatch(setting(6)).is_err());
    assert!(
        services
            .dispatch(Request::Menu(MenuAction::HideIdle))
            .is_err()
    );
    assert_eq!(fs::read_to_string(config)?, "# broken\nbad = ]\n");
    drop(window);
    services.shutdown()
}

#[test]
fn write_protection_keeps_delivered_settings_when_reopening_detail() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;

    isolated_window(|controls, dir| {
        let config = dir.join("config.toml");
        fs::write(&config, "")?;
        // 允许模拟外部编辑，但阻止写入器在制造语法错误之前用原子替换完成落盘。
        let pin = fs::File::options().read(true).share_mode(3).open(&config)?;
        fs::write(dir.join("plugins/probe.lua"), PLUGIN)?;
        let runtime = Arc::new(start_runtime(|_| true)?);
        let mut window = Window::connect(controls, runtime.clone())?;
        let detail = Command::Select(Some("probe".into()));
        window.dispatch(detail.clone())?;
        until(&mut window, |s| title(s).is_some());
        window.dispatch(Command::Setting {
            plugin: "probe".into(),
            key: "count".into(),
            value: Some(SettingValue::Integer(7)),
        })?;
        until(&mut window, |s| s.plugins[0].settings_revision > 0);
        window.dispatch(Command::Select(None))?;
        assert!(window.snapshot().plugins[0].settings.is_empty());
        // 固定监听器尚未报告错误的快照，先让详情自己撞到坏文件。
        let before = runtime.routes.diagnostics();
        assert!(before.config_error.is_none());
        fs::write(&config, "[unfinished")?;
        window.dispatch(detail.clone())?;
        window.update(before);
        assert!(window.state.config_error.is_some());
        assert_eq!(
            window.state.plugins[0].settings["count"],
            SettingValue::Integer(7)
        );
        until(&mut window, |_| runtime.routes.has_config_error());
        assert_eq!(
            window.snapshot().plugins[0].settings["count"],
            SettingValue::Integer(7)
        );
        window.dispatch(Command::Select(None))?;
        assert!(window.snapshot().plugins[0].settings.is_empty());
        window.dispatch(detail)?;
        assert_eq!(
            window.snapshot().plugins[0].settings["count"],
            SettingValue::Integer(7)
        );
        drop(pin);
        fs::write(config, "")?;
        until(&mut window, |s| s.config_error.is_none());
        drop(window);
        Arc::into_inner(runtime).unwrap().supervisor.shutdown()?;
        Ok(())
    })
}

#[test]
fn unavailable_disk_log_keeps_preferences_and_in_memory_diagnostics() -> Result<()> {
    isolated_window(|controls, dir| {
        let local = PathBuf::from(env::var_os("LOCALAPPDATA").unwrap());
        fs::create_dir_all(local.join("Island/logs/island.log"))?;
        fs::write(
            dir.join("plugins/probe.lua"),
            PLUGIN.replace(
                "local count = 1",
                "local count = 1; island.log.warn('memory-only')",
            ),
        )?;
        let runtime = Arc::new(start_runtime(|_| true)?);
        let routes = runtime.routes.clone();
        let log = crate::logging::Log::start(move || routes.notify_diagnostics()).unwrap();
        let mut window = Window::connect(controls, runtime.clone())?;
        window.dispatch(Command::Select(Some("probe".into())))?;
        until(&mut window, |s| {
            s.environment.log_failed
                && s.plugins
                    .first()
                    .is_some_and(|p| p.log.contains("memory-only"))
                && title(s).is_some()
        });
        drop(window);
        Arc::into_inner(runtime).unwrap().supervisor.shutdown()?;
        Ok(log.finish()?)
    })
}

#[test]
fn installed_window_tracks_sessions_previews_and_shared_writes() -> Result<()> {
    isolated_window(exercise)
}

#[test]
fn implicit_activity_accepts_the_same_priority_as_a_declared_channel() -> Result<()> {
    isolated_window(|controls, dir| {
        fs::write(
            dir.join("plugins/probe.lua"),
            r#"--[[
==IslandPlugin==
@id probe
@name 隐含渠道
@api 1
@version 1
==/IslandPlugin==
==Channels==
notice = { kind = "alert" }
==/Channels==
]]
island.activity { id = "implicit" }
"#,
        )?;
        let runtime = Arc::new(start_runtime(|_| true)?);
        let mut window = Window::connect(controls, runtime.clone())?;
        let shown = until(&mut window, |s| {
            s.plugins.first().is_some_and(|p| !p.activities.is_empty())
        });
        assert!(shown.plugins[0].channels(None).any(|c| c.name == "default"));
        window.dispatch(Command::Priorities(vec![("probe".into(), Some(73))]))?;
        until(&mut window, |s| s.plugins[0].policy.priority == Some(73));
        drop(window);
        Arc::into_inner(runtime).unwrap().supervisor.shutdown()?;
        Ok(())
    })
}

#[test]
fn directory_commands_use_latest_config() -> Result<()> {
    use island_core::prefs::window::DirectoryEdit;
    use std::os::windows::fs::OpenOptionsExt;

    isolated_window(|controls, dir| {
        let config = dir.join("config.toml");
        fs::write(&config, "plugin_dirs = ['A', 'B', 'C']")?;
        let runtime = Arc::new(start_runtime(|_| true)?);
        let mut window = Window::connect(controls, runtime.clone())?;
        let snapshot = until(&mut window, |s| s.environment.plugin_dirs.len() == 3);

        // 按钮绑定同一份旧快照，后台处理前用户又手写了一个目录。
        let old = &snapshot.environment.plugin_dirs;
        let remove_a = Command::PluginDirs(DirectoryEdit::Remove(old[0].clone()));
        let remove_b = Command::PluginDirs(DirectoryEdit::Remove(old[1].clone()));
        let up_c = Command::PluginDirs(DirectoryEdit::MoveUp(old[2].clone()));
        fs::write(&config, "plugin_dirs = ['A', '手写', 'B', 'C']")?;
        // 固定磁盘版本，确保后续命令消费的是待写编辑。
        let pinned = fs::File::options().read(true).share_mode(1).open(&config)?;
        let writer = &runtime.writers.config;
        let dirs = || -> Result<Vec<PathBuf>> {
            Ok(writer
                .overrides()?
                .remove("plugin_dirs")
                .unwrap()
                .try_into()?)
        };
        window.dispatch(remove_a.clone())?;
        window.dispatch(remove_b)?;
        assert_eq!(dirs()?, ["手写", "C"].map(PathBuf::from));
        assert!(window.dispatch(remove_a.clone()).is_err());
        window.dispatch(up_c.clone())?;
        assert!(window.dispatch(up_c.clone()).is_err());

        let extra = dir.join("新增");
        fs::create_dir(&extra)?;
        let add = |path| Command::PluginDirs(DirectoryEdit::Add(path));
        window.dispatch(add(extra.clone()))?;
        assert!(window.dispatch(add(extra.clone())).is_err());
        assert!(window.dispatch(add(dir.join("plugins"))).is_err());
        let expected = ["C".into(), "手写".into(), extra.clone()];
        assert_eq!(dirs()?, expected);
        let current = until(&mut window, |s| s.environment.plugin_dirs == expected);
        window.dispatch(Command::PluginDirs(DirectoryEdit::MoveDown(
            current.environment.plugin_dirs[0].clone(),
        )))?;
        drop(pinned);
        writer.flush()?;
        assert_eq!(dirs()?, ["手写".into(), "C".into(), extra]);

        // 旧按钮遇到重复路径不能任选一行；重复行自身也不能绑定可能误投的命令。
        fs::write(&config, "plugin_dirs = ['A', 'C', 'A', 'C']")?;
        assert!(window.dispatch(remove_a).is_err());
        assert!(window.dispatch(up_c).is_err());
        let repeated = until(&mut window, |s| s.environment.plugin_dirs.len() == 4);
        assert!(
            window
                .dispatch(Command::PluginDirs(DirectoryEdit::Remove(
                    repeated.environment.plugin_dirs[0].clone()
                )))
                .is_err()
        );
        assert!(!writer.flush()?);
        drop(window);
        Arc::into_inner(runtime).unwrap().supervisor.shutdown()?;
        Ok(())
    })
}

fn isolated_window(exercise: fn(Arc<tray::Tray>, PathBuf) -> Result<()>) -> Result<()> {
    let Some(dir) = isolated_installation()? else {
        return Ok(());
    };
    // 只借用消息队列；首帧前退出，既不显示窗口，也不注册快捷键。插件输出交给无头接收端。
    let mut result = None;
    island_win::run(
        island_win::Options {
            skip_global_hotkey: true,
            ..Default::default()
        },
        |ui| {
            ui.quit()?;
            result = Some(
                thread::spawn(move || exercise(Arc::new(tray::Tray::new(ui)), dir))
                    .join()
                    .unwrap(),
            );
            Ok(|_| {})
        },
    )?;
    result.unwrap()
}
