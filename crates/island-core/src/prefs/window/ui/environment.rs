use super::*;
use crate::{hotkey::HotkeyError, prefs::window::DirectoryEdit};

impl Ui {
    pub(super) fn record(&mut self, snapshot: &Snapshot, vk: u32, modifiers: u32) {
        let key = match vk {
            0x10..=0x12 | 0x5b | 0x5c | 0xa0..=0xa5 => return,
            8 => {
                self.hotkey_error = None;
                return;
            }
            27 if modifiers == 0 => {
                self.recording = false;
                self.hotkey_error = None;
                return;
            }
            9 => "Tab".into(),
            27 => "Esc".into(),
            32 => "Space".into(),
            37..=40 => ["Left", "Up", "Right", "Down"][(vk - 37) as usize].into(),
            44 => "PrintScreen".into(),
            46 => "Delete".into(),
            0x30..=0x39 | 0x41..=0x5a => char::from(vk as u8).to_string(),
            0x70..=0x87 => format!("F{}", vk - 0x70 + 1),
            _ => String::new(),
        };
        let mut binding = String::new();
        for (bit, prefix) in [(8, "Win+"), (2, "Ctrl+"), (1, "Alt+"), (4, "Shift+")] {
            if modifiers & bit != 0 {
                binding.push_str(prefix);
            }
        }
        binding.push_str(&key);
        // 保留键和合法组合只认全局 Hotkey 的同一套规则；注册成功后才由宿主回显。
        match binding.parse::<Hotkey>() {
            Ok(binding) => {
                self.send(Command::Hotkey(HotkeyConfig {
                    binding,
                    ..snapshot.environment.hotkey
                }));
                self.recording = false;
                self.hotkey_error = None;
            }
            Err(error) => {
                self.hotkey_error = Some(
                    match error {
                        HotkeyError::Reserved => "此快捷键由系统保留，请换一个组合。",
                        HotkeyError::MissingModifier => "请至少按住 Win、Ctrl 或 Alt 之一。",
                        _ => "请使用字母、数字、方向键、功能键或空格键。",
                    }
                    .into(),
                )
            }
        }
    }
}

impl Layout<'_> {
    pub(super) fn environment(&mut self) {
        let env = &self.snapshot.environment;
        self.heading("岛与环境");
        self.section("显示与多显示器");
        self.card(self.c.line, |l| {
            let options = [
                MonitorPolicy::Primary,
                MonitorPolicy::Cursor,
                MonitorPolicy::Foreground,
            ];
            l.text(l.line(20.), "多显示器策略", Font::Body, l.c.text);
            l.y += 28.;
            l.segments(
                id("monitor"),
                l.line(32.),
                &["仅主显示器", "跟随鼠标光标", "跟随前台窗口"],
                options
                    .iter()
                    .position(|m| *m == env.monitor_policy)
                    .unwrap_or_default(),
                |i| Some(Act::Send(Command::Monitor(options[i]))),
            );
            l.y += 40.;
            l.caption(
                "切换显示器时，已脱离的 Detached Blob 按新工作区自动重排且不会越界。",
                l.c.secondary,
            );
        });
        self.card(self.c.line, |l| {
            l.text(l.line(20.), "空闲态显示", Font::Body, l.c.text);
            l.y += 28.;
            l.segments(
                id("idle"),
                Rect::new(l.x, l.y, l.w - 144., 32.),
                &["显示极小待命胶囊", "无活动时完全隐藏"],
                usize::from(!env.idle_visible),
                |i| Some(Act::Send(Command::IdleVisible(i == 0))),
            );
            let x = l.x + l.w - 128.;
            l.rect(Rect::new(x, l.y - 4., 128., 40.), 8., l.c.stage, None);
            if env.idle_visible {
                l.preview(Rect::new(x + 16., l.y + 4., 96., 24.), Preview::Capsule);
            }
            l.y += 36.;
        });
        self.y += 16.;
        self.section("动态效果、全屏与无障碍");
        self.card(self.c.line, |l| {
            let options = [
                ReducedMotionPolicy::System,
                ReducedMotionPolicy::Reduced,
                ReducedMotionPolicy::Full,
            ];
            l.text(l.line(20.), "降低动态效果", Font::Body, l.c.text);
            l.y += 28.;
            l.segments(
                id("motion"),
                l.line(32.),
                &["跟随系统", "始终降低动态", "始终完整动效"],
                options
                    .iter()
                    .position(|m| *m == env.reduced_motion)
                    .unwrap_or_default(),
                |i| Some(Act::Send(Command::Motion(options[i]))),
            );
            l.y += 40.;
            l.text(
                l.line(32.),
                if l.system_reduced {
                    "当前系统动画效果：已关闭"
                } else {
                    "当前系统动画效果：已开启"
                },
                Font::Caption,
                l.c.secondary,
            );
            l.button(
                id("accessibility"),
                Rect::new(l.x + l.w - 172., l.y, 172., 32.),
                "Windows 辅助功能 →",
                ActionStyle::Subtle,
                Some(Act::Send(Command::Accessibility)),
            );
            l.y += 32.;
        });
        self.card(self.c.line, |l| {
            l.switch_row(
                "全屏应用自动隐藏",
                env.fullscreen_hide,
                Command::FullscreenHide(!env.fullscreen_hide),
            );
            l.text(
                l.line(32.),
                "按全屏状态变化自动响应，无需轮询。",
                Font::Caption,
                l.c.secondary,
            );
            l.button(
                id("allow"),
                Rect::new(l.x + l.w - 228., l.y, 228., 32.),
                &format!(
                    "全屏穿透白名单（当前 {} 项）→",
                    l.fullscreen_channels().len()
                ),
                ActionStyle::Subtle,
                Some(Act::Filter(Filter::Fullscreen)),
            );
            l.y += 32.;
        });
        self.card(self.c.line, |l| {
            l.text(
                l.line(24.),
                if l.c.contrast {
                    "Windows 高对比度 · 跟随系统，已开启"
                } else {
                    "Windows 高对比度 · 跟随系统，已关闭"
                },
                Font::Body,
                l.c.text,
            );
            l.y += 24.;
        });
        self.y += 16.;
        self.section("系统集成与全局快捷键");
        self.card(self.c.line, |l| {
            l.switch_row(
                "开机自动启动",
                env.autostart,
                Command::Autostart(!env.autostart),
            )
        });
        self.card(self.c.line, |l| {
            let hotkey = env.hotkey;
            l.switch_row(
                "键盘聚焦快捷键",
                hotkey.enabled,
                Command::Hotkey(HotkeyConfig {
                    enabled: !hotkey.enabled,
                    ..hotkey
                }),
            );
            l.y += 8.;
            let label = if l.ui.recording {
                "请按下快捷键组合…".into()
            } else {
                hotkey.binding.to_string().replace('+', " + ")
            };
            l.button(
                id("record"),
                Rect::new(l.x, l.y, l.w - 44., 32.),
                &label,
                ActionStyle::Secondary,
                Some(Act::Record),
            );
            l.reset(
                id("reset-key"),
                Rect::new(l.x + l.w - 32., l.y, 32., 32.),
                (hotkey.binding != Hotkey::default()).then_some(Act::Send(Command::Hotkey(
                    HotkeyConfig {
                        binding: Hotkey::default(),
                        ..hotkey
                    },
                ))),
            );
            l.y += 40.;
            if l.ui.recording {
                l.caption("按 Esc 取消录制，Backspace 清空后重新输入。", l.c.secondary);
            }
            if let Some(message) =
                l.ui.hotkey_error
                    .clone()
                    .or_else(|| env.hotkey_error.clone())
            {
                l.caption(&message, l.c.danger);
            }
        });
        self.y += 16.;
        self.section("插件目录与配置入口");
        self.caption("同 @id 按自上而下顺位先发现者生效。", self.c.secondary);
        // 重复行没有独立身份；即使命令送达时只剩一行，也不能代替被点击的那一行。
        let mut counts = HashMap::<_, usize>::with_capacity(env.plugin_dirs.len());
        for path in &env.plugin_dirs {
            *counts.entry(path).or_default() += 1;
        }
        for (i, path) in std::iter::once(&env.default_dir)
            .chain(&env.plugin_dirs)
            .enumerate()
        {
            self.card(self.c.line, |l| {
                let key = id((path, i));
                l.y += l.wrap(l.line(0.), &path.to_string_lossy(), Font::Mono, l.c.text) + 8.;
                l.button(
                    id(("open", key)),
                    Rect::new(l.x, l.y, 100., 32.),
                    "打开目录",
                    ActionStyle::Secondary,
                    Some(Act::Send(Command::Open(Open::Directory(path.clone())))),
                );
                if i == 0 {
                    l.text(
                        Rect::new(l.x + 112., l.y, l.w - 112., 32.),
                        if env.luals_synced {
                            "默认目录 · LuaLS 类型定义已同步"
                        } else {
                            "默认目录 · LuaLS 类型定义待同步"
                        },
                        Font::Caption,
                        l.c.secondary,
                    );
                } else {
                    let unique = counts[path] == 1;
                    for (j, (label, change)) in [
                        (
                            "上移",
                            (unique && i > 1).then(|| DirectoryEdit::MoveUp(path.clone())),
                        ),
                        (
                            "下移",
                            (unique && i < env.plugin_dirs.len())
                                .then(|| DirectoryEdit::MoveDown(path.clone())),
                        ),
                        ("移除", unique.then(|| DirectoryEdit::Remove(path.clone()))),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        l.button(
                            id(("dir", key, j)),
                            Rect::new(l.x + l.w - 208. + j as f32 * 72., l.y, 64., 32.),
                            label,
                            if j == 2 {
                                ActionStyle::Destructive
                            } else {
                                ActionStyle::Secondary
                            },
                            change.map(|edit| Act::Send(Command::PluginDirs(edit))),
                        );
                    }
                }
                l.y += 32.;
            });
        }
        self.button(
            id("add-dir"),
            self.line(32.),
            "添加目录…",
            ActionStyle::Secondary,
            Some(Act::Send(Command::AddDirectory)),
        );
        self.y += 52.;
        let w = (self.w - 16.) / 3.;
        for (i, (label, open)) in [
            ("编辑 config.toml", Open::Config),
            ("打开 logs 日志目录", Open::Logs),
            ("打开 state 目录", Open::State),
        ]
        .into_iter()
        .enumerate()
        {
            self.button(
                id(("file", i)),
                Rect::new(self.x + i as f32 * (w + 8.), self.y, w, 32.),
                label,
                ActionStyle::Secondary,
                Some(Act::Send(Command::Open(open))),
            );
        }
        self.y += 52.;
        self.caption(
            &format!(
                "Island {} · 内核 API 1 · 原生 ABI 2 · lua51.dll {}",
                env.version, env.luajit
            ),
            self.c.secondary,
        );
    }

    fn switch_row(&mut self, label: &str, checked: bool, command: Command) {
        self.text(self.line(24.), label, Font::Body, self.c.text);
        self.toggle(
            id(label),
            Rect::new(self.x + self.w - 40., self.y, 40., 24.),
            checked,
            Some(Act::Send(command)),
        );
        self.y += 24.;
    }
}
