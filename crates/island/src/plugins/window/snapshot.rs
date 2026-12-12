use super::{Window, autostart, tray};
use island_core::prefs::{
    PluginHealth,
    window::{Activity, Plugin},
};
use island_script::{
    Credentials, DiagnosticsSnapshot, LogLevel, PluginDiagnostics, PluginSpec, setting_from_toml,
};
use island_win::HotkeyStatus;
use std::{collections::BTreeSet, fmt::Write, time::UNIX_EPOCH};
use toml::{Table, Value};

fn config_error(line: Option<usize>) -> String {
    let reason = line.map_or_else(
        || "无法读取".into(),
        |n| format!("存在语法错误（第 {n} 行）"),
    );
    format!("config.toml {reason}，当前沿用上次有效配置")
}

fn effective(spec: &PluginSpec, file: Option<&Table>) -> Option<Table> {
    let overrides = file?
        .get("plugins")
        .and_then(|plugins| plugins.get(&spec.id))
        .and_then(|plugin| plugin.get("settings"))
        .and_then(Value::as_table);
    // 也要覆盖“复原最后一项”产生的空表。外部非法值沿用发现阶段逐项校正的结果。
    spec.validate_settings(overrides.unwrap_or(&Table::new()))
        .ok()
}

fn plugin(diagnostic: PluginDiagnostics, file: Option<&Table>, last: Option<&Plugin>) -> Plugin {
    let spec = &diagnostic.spec;
    let mut log = String::new();
    for issue in &spec.settings_diagnostics {
        let _ = writeln!(log, "Settings {}：{}\r", issue.key, issue.reason);
    }
    for entry in diagnostic.recent_log.iter().rev() {
        let time = entry.time.duration_since(UNIX_EPOCH).unwrap_or_default();
        let level = match entry.level {
            LogLevel::Warning => "警告",
            LogLevel::Error => "错误",
        };
        let _ = write!(
            log,
            "{}.{:03} {level}",
            time.as_secs(),
            time.subsec_millis()
        );
        if let Some(generation) = entry.generation {
            let _ = write!(log, " #{generation}");
        }
        let _ = writeln!(log, " {}\r", entry.message);
    }
    // 相同代次的运行状态与日志更新无需反复读文件、解码图标。
    let image = match last.filter(|p| {
        p.generation == diagnostic.generation && p.source == spec.source && p.icon == spec.icon
    }) {
        Some(old) => old.image.clone(),
        None => spec.decode_icon(32.).unwrap_or_else(|error| {
            let _ = writeln!(log, "无法读取插件图标：{error}\r");
            None
        }),
    };
    // 语法错误可能落在实时推送和落盘之间，上次窗口接受的值比磁盘对应的 spec 更新。
    let settings = if file.is_none()
        && let Some(old) = last.filter(|p| p.schema == spec.schema)
    {
        old.settings.clone()
    } else {
        let merged = effective(spec, file);
        let values = merged.as_ref().unwrap_or(&spec.settings);
        spec.schema
            .iter()
            .map(|(key, declaration)| {
                let value = values
                    .get(key)
                    .map(setting_from_toml)
                    .unwrap_or_else(|| declaration.default.clone());
                (key.to_owned(), value)
            })
            .collect()
    };
    let mut secrets = BTreeSet::new();
    for (key, declaration) in spec.schema.iter() {
        // 只查询槽是否存在；旧版未声明键不进入窗口，避免把用户的任意数据带入页面。
        if let Some(slot) = declaration.secret_slot(key, &settings[key]) {
            match Credentials::for_plugin(&spec.id).and_then(|store| store.has(slot)) {
                Ok(true) => {
                    secrets.insert(key.to_owned());
                }
                Ok(false) => {}
                Err(_) => {
                    let _ = writeln!(log, "无法读取本机凭据状态\r");
                }
            }
        }
    }
    Plugin {
        id: spec.id.as_str().into(),
        name: spec.name.clone(),
        version: spec.version.clone(),
        author: spec.author.clone(),
        description: spec.description.clone(),
        source: spec.source.clone(),
        directory_plugin: spec.directory_plugin,
        icon: spec.icon.clone(),
        image,
        policy: spec.policy.clone(),
        channel_meta: spec.channel_meta.clone(),
        schema: spec.schema.clone(),
        settings,
        secrets,
        reported_priority: diagnostic.reported_priority,
        activities: diagnostic
            .activities
            .into_iter()
            .map(|a| Activity {
                id: a.id,
                channel: a.channel,
                presentation: a.presentation,
                detached: a.detached,
            })
            .collect(),
        health: diagnostic.health,
        generation: diagnostic.generation,
        listens_to_settings: diagnostic.listens_to_settings,
        preview: diagnostic.capabilities.preview,
        log,
    }
}

impl Window {
    pub(super) fn update(&mut self, snapshot: DiagnosticsSnapshot) {
        if let Some(diagnostic) = snapshot.plugins.iter().find(|p| {
            self.selected.as_deref() == Some(&p.spec.id) && p.generation == self.generation
        }) {
            self.settings_applied(diagnostic.settings_revision);
        }
        let state = &mut self.state;
        state.error = snapshot.writer_error;
        state.config_error = snapshot.config_error.map(|e| config_error(e.line));
        let environment = &mut state.environment;
        if environment.version.is_empty() {
            environment.version = env!("CARGO_PKG_VERSION").into();
            environment.luajit =
                island_script::verify_runtime().unwrap_or_else(|_| "无法读取".into());
            environment.default_dir = tray::app_dir()
                .map(|dir| dir.join("plugins"))
                .unwrap_or_default();
            match autostart::enabled() {
                Ok(enabled) => environment.autostart = enabled,
                Err(_) => state.error = Some("读取开机自动启动状态失败".into()),
            }
        }
        let globals = snapshot.globals;
        environment.monitor_policy = globals.monitor_policy;
        environment.idle_visible = globals.idle_visible;
        environment.reduced_motion = globals.reduced_motion;
        environment.fullscreen_hide = globals.fullscreen_hide;
        environment.plugin_dirs = globals.plugin_dirs;
        environment.luals_synced = globals.luals_synced;
        environment.hotkey = globals.hotkey;
        let hotkey = self.controls.ui.hotkey_status();
        environment.active_hotkey = match hotkey {
            HotkeyStatus::Registered(key) => Some(key),
            HotkeyStatus::Conflict { active, .. } => active,
            HotkeyStatus::Disabled => None,
        };
        environment.hotkey_error = globals
            .hotkey_error
            .map(|error| {
                let at = error
                    .line
                    .map_or_else(String::new, |line| format!("（第 {line} 行）"));
                format!("config.toml 中的快捷键无效{at}，沿用上次有效快捷键")
            })
            .or_else(|| {
                if let HotkeyStatus::Conflict { requested, active } = hotkey {
                    let suffix = active.map_or_else(
                        || "暂无可用快捷键".into(),
                        |key| format!("保留原快捷键 {key}"),
                    );
                    Some(format!("{requested} 已被其他程序占用，{suffix}"))
                } else {
                    None
                }
            });
        // 到期和撤销都由写入线程主动通知，关窗无需转移计时器。
        state.undo = snapshot.undo.map(|notice| (notice.id, notice.title));
        state.placements = snapshot.placements;
        state.rejected = snapshot
            .rejected
            .into_iter()
            .map(|e| PluginHealth::Unloaded {
                path: e.path,
                reason: match e.line {
                    Some(line) => format!("第 {line} 行：{}", e.reason).into(),
                    None => e.reason.into(),
                },
            })
            .collect();
        // 同一快照只取一次含防抖队列的文档，避免跨插件读到不同版本。
        let file = if state.config_error.is_none() {
            match self.runtime.writers.config.overrides() {
                Ok(file) => Some(file),
                Err(error) => {
                    if let Some(syntax) = error.downcast_ref::<crate::config_writer::SyntaxError>()
                    {
                        state.config_error = Some(config_error(Some(syntax.line)));
                    } else {
                        state.error = Some("读取待保存的偏好失败".into());
                    }
                    None
                }
            }
        } else {
            None
        };
        state.dynamic_preferences.clear();
        let plugins: Vec<_> = snapshot
            .plugins
            .into_iter()
            .map(|mut p| {
                // 停用策略可能先于旧代退役到达，不能再向窗口公布它的动态页或预览能力。
                if !matches!(
                    p.health,
                    PluginHealth::Running | PluginHealth::Warning { .. }
                ) {
                    p.capabilities = Default::default();
                }
                let last = state
                    .plugins
                    .iter()
                    .find(|prev| prev.id.as_ref() == p.spec.id);
                let dynamic = p.capabilities.preferences;
                let plugin = plugin(p, file.as_ref(), last);
                if dynamic {
                    state.dynamic_preferences.insert(plugin.id.clone());
                }
                plugin
            })
            .collect();
        // 全局「打扰与渠道」没有选中会话；试发失败只随发起它的运行代次保留。
        if let Some((id, _)) = &state.trial_error {
            let generation = |list: &[Plugin]| {
                list.iter()
                    .find(|p| p.id == id.plugin && p.preview)
                    .and_then(|p| p.generation)
            };
            if generation(&plugins).is_none_or(|g| Some(g) != generation(&state.plugins)) {
                state.trial_error = None;
            }
        }
        state.plugins = plugins;
    }
}
