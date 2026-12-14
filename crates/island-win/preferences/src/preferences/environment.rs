use super::{Command, panel::Panel, ui::*};
use gpui::{prelude::*, *};
use gpui_component::{Disableable, button::ButtonVariants};
use island_core::{
    Hotkey, HotkeyConfig, IslandScale, MonitorPolicy, ReducedMotionPolicy,
    prefs::{
        PluginHealth,
        window::{AppUpdate, Open},
    },
};

// 选中项和写回共用同一张表，不依赖策略枚举的声明顺序。
fn policy<T: Copy + Eq + 'static, const N: usize>(
    label: &'static str,
    value: T,
    options: [(T, impl Into<SharedString>); N],
    command: fn(T) -> Command,
    locked: bool,
    cx: &Context<Panel>,
) -> Div {
    let values = options.each_ref().map(|(item, _)| *item);
    let selected = values
        .iter()
        .position(|&item| item == value)
        .expect("选项须包含当前策略");
    combo(
        key(label),
        label,
        options.map(|(_, name)| name.into()).into(),
        selected,
        locked,
        cx.processor(move |p, i: usize, _, cx| p.send(command(values[i]), cx)),
    )
}

impl Panel {
    fn app_update(&self, cx: &Context<Self>) -> Div {
        let busy = self.update_busy();
        let mut actions = row().flex_wrap().child(
            self.action("check-update", "检查更新", Command::CheckUpdate, cx)
                .disabled(busy),
        );
        let status = match &self.snapshot.environment.update {
            AppUpdate::Idle => "尚未检查".into(),
            AppUpdate::Checking => "正在检查更新…".into(),
            AppUpdate::Unpublished => "尚未发布稳定版".into(),
            AppUpdate::Current => "已是最新版本".into(),
            AppUpdate::Available(installer, notes) => {
                let download = Command::DownloadUpdate(installer.clone());
                actions = actions.child(
                    self.action("download-update", "下载安装包", download, cx)
                        .primary()
                        .disabled(busy),
                );
                let size = installer.size as f64 / 1048576.;
                format!("可更新至 {}（{size:.1} MiB）\n{notes}", installer.version)
            }
            AppUpdate::Downloading => "正在下载并校验安装包…".into(),
            AppUpdate::Downloaded(version) => {
                actions = actions.child(self.action(
                    "show-update",
                    "打开所在文件夹",
                    Command::Open(Open::Updates),
                    cx,
                ));
                format!("已校验 {version} 的发布签名和文件摘要。请退出 Island 后手动安装。")
            }
            AppUpdate::Failed(_) => "更新失败，请重新检查".into(),
        };
        setting(self.colors, "应用更新", Some(status.trim_end()), actions)
    }

    pub(super) fn environment(&self, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let env = &self.snapshot.environment;
        let locked = self.snapshot.config_error.is_some();
        let switch = |label: &'static str, checked, command: fn(bool) -> Command| {
            setting(
                c,
                label,
                None,
                toggle(
                    label,
                    label,
                    checked,
                    locked,
                    cx.listener(move |p, &value, _, cx| p.send(command(value), cx)),
                ),
            )
        };
        let monitor = policy(
            "目标显示器",
            env.monitor_policy,
            [
                (MonitorPolicy::Primary, "主显示器"),
                (MonitorPolicy::Cursor, "跟随光标"),
                (MonitorPolicy::Foreground, "跟随前台窗口"),
            ],
            Command::Monitor,
            locked,
            cx,
        );
        let scale = policy(
            "岛的缩放",
            env.scale,
            IslandScale::options().map(|s| match s.percent() {
                Some(p) => (s, format!("{p}%")),
                None => (s, "跟随系统".into()),
            }),
            Command::Scale,
            locked,
            cx,
        );
        let motion = policy(
            "降低动态效果",
            env.reduced_motion,
            [
                (ReducedMotionPolicy::System, "跟随系统"),
                (ReducedMotionPolicy::Reduced, "始终降低动态"),
                (ReducedMotionPolicy::Full, "始终完整动效"),
            ],
            Command::Motion,
            locked,
            cx,
        );
        let system = if self.system_reduced { "关" } else { "开" };
        let effective = if self.reduced {
            "降低动态"
        } else {
            "完整动效"
        };
        let display = group(c)
            .child(setting(c, "目标显示器", None, monitor))
            .child(divider(c))
            .child(setting(
                c,
                "岛的缩放",
                Some("选定百分比后，岛的大小不再随系统缩放变化。"),
                scale,
            ))
            .child(divider(c))
            .child(switch(
                "空闲时显示停靠区",
                env.idle_visible,
                Command::IdleVisible,
            ))
            .child(divider(c))
            .child(switch(
                "全屏时隐藏 Island",
                env.fullscreen_hide,
                Command::FullscreenHide,
            ))
            .child(divider(c))
            .child(setting(
                c,
                "降低动态效果",
                Some(&format!("系统动画：{system} · 当前：{effective}")),
                row()
                    .flex_wrap()
                    .child(self.action("accessibility", "系统设置", Command::Accessibility, cx))
                    .child(motion),
            ));

        // 改绑冲突时 Windows 可能仍保留旧键，实际生效值只取注册结果。
        let hotkey = env.hotkey;
        let active = match env.active_hotkey {
            Some(key) => format!("当前生效：{key}"),
            None if hotkey.enabled => "当前未注册".into(),
            None => "已停用".into(),
        };
        let enabled = toggle(
            "hotkey-enabled",
            "使用快捷键聚焦 Island",
            hotkey.enabled,
            locked,
            cx.listener(move |p, &enabled, _, cx| {
                p.send(Command::Hotkey(HotkeyConfig { enabled, ..hotkey }), cx)
            }),
        );
        let bind = move |binding| Command::Hotkey(HotkeyConfig { binding, ..hotkey });
        let keys = row()
            .flex_wrap()
            .child(shortcut(
                hotkey.binding,
                locked,
                cx.processor(move |p, binding, _, cx| p.send(bind(binding), cx)),
            ))
            .child(
                self.action("reset-hotkey", "复原", bind(Hotkey::default()), cx)
                    .accessibility_label("复原快捷键")
                    .disabled(locked || hotkey.binding == Hotkey::default()),
            );
        let startup = group(c)
            .child(switch("登录时启动", env.autostart, Command::Autostart))
            .child(divider(c))
            .child(setting(c, "使用快捷键聚焦 Island", Some(&active), enabled))
            .child(divider(c))
            .child(setting(c, "组合键", None, keys));
        let shortcuts = section("启动与快捷键", startup)
            .when_some(env.hotkey_error.as_ref(), |s, error| {
                s.child(info_bar(c, Severity::Warning, error.clone()))
            });

        let files = row()
            .flex_wrap()
            .child(self.action("config", "打开配置文件", Command::Open(Open::Config), cx))
            .child(self.action("logs", "打开日志目录", Command::Open(Open::Logs), cx))
            .child(self.action("state", "打开状态目录", Command::Open(Open::State), cx));
        let version = setting(
            c,
            format!("Island {}", env.version),
            Some(&format!(
                "LuaJIT {}",
                env.luajit.trim_start_matches("LuaJIT ")
            )),
            files,
        );
        let about = group(c)
            .child(version)
            .child(divider(c))
            .child(self.app_update(cx));
        let mut diagnostics = section("关于与诊断", about);
        if let AppUpdate::Failed(error) = &env.update {
            diagnostics = diagnostics.child(info_bar(c, Severity::Warning, error.clone()));
        }
        if env.log_failed {
            diagnostics = diagnostics.child(info_bar(
                c,
                Severity::Warning,
                "无法写入日志文件，仍可在插件详情中查看诊断。",
            ));
        }
        for (i, plugin) in self.snapshot.rejected.iter().enumerate() {
            if let PluginHealth::Unloaded { path, reason } = plugin {
                diagnostics = diagnostics.child(div().id(("rejected", i)).child(info_bar(
                    c,
                    Severity::Warning,
                    format!("无法加载插件：{}\n{reason}", path.display()),
                )));
            }
        }

        column()
            .gap(space::SECTION)
            .child(title("岛与环境"))
            .child(section("显示", display))
            .child(shortcuts)
            .child(diagnostics)
    }
}
