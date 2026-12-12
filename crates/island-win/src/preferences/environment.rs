use super::{Panel, button, caption, card, column, heading, key, overview::capsule, row, title};
use gpui::{prelude::*, *};
use gpui_component::{Disableable, ElementExt, button::ButtonVariants, switch::Switch};
use island_core::{
    Hotkey, HotkeyConfig, MonitorPolicy, ReducedMotionPolicy,
    hotkey::HotkeyError,
    prefs::window::{Command, DirectoryEdit, Open},
};
use std::{collections::HashMap, sync::Arc};

impl Panel {
    pub(super) fn environment(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let c = self.colors;
        let env = &self.snapshot.environment;
        let displays = column()
            .child(heading("显示与多显示器"))
            .child(
                card(c)
                    .child("多显示器策略")
                    .child(self.segments(
                        "monitor",
                        env.monitor_policy,
                        &[
                            ("仅主显示器", MonitorPolicy::Primary),
                            ("跟随鼠标光标", MonitorPolicy::Cursor),
                            ("跟随前台窗口", MonitorPolicy::Foreground),
                        ],
                        Command::Monitor,
                        window,
                        cx,
                    ))
                    .child(caption(
                        c,
                        "切换显示器时，Detached Blob 会在新工作区内自动重排。",
                    )),
            )
            .child(
                card(c).child("空闲态显示").child(
                    row()
                        .child(
                            self.segments(
                                "idle",
                                env.idle_visible,
                                &[("显示极小待命胶囊", true), ("隐藏空闲 Dock", false)],
                                Command::IdleVisible,
                                window,
                                cx,
                            )
                            .flex_1(),
                        )
                        .child(
                            row()
                                .w(px(128.))
                                .h(px(40.))
                                .flex_shrink_0()
                                .rounded(px(8.))
                                .bg(c.stage)
                                .justify_center()
                                .when(env.idle_visible, |stage| {
                                    stage.child(capsule(window, false))
                                }),
                        ),
                ),
            );

        let motion = column()
            .child(heading("动态效果、全屏与无障碍"))
            .child(
                card(c)
                    .child("降低动态效果")
                    .child(self.segments(
                        "motion",
                        env.reduced_motion,
                        &[
                            ("跟随系统", ReducedMotionPolicy::System),
                            ("始终降低动态", ReducedMotionPolicy::Reduced),
                            ("始终完整动效", ReducedMotionPolicy::Full),
                        ],
                        Command::Motion,
                        window,
                        cx,
                    ))
                    .child(
                        row()
                            .justify_between()
                            .child(caption(
                                c,
                                if self.system_reduced {
                                    "当前系统动画效果：已关闭"
                                } else {
                                    "当前系统动画效果：已开启"
                                },
                            ))
                            .child(
                                self.action(
                                    "accessibility",
                                    "Windows 辅助功能 →",
                                    Command::Accessibility,
                                    cx,
                                )
                                .ghost(),
                            ),
                    ),
            )
            .child(
                card(c)
                    .child(self.switch_row(
                        "全屏应用自动隐藏",
                        env.fullscreen_hide,
                        Command::FullscreenHide,
                        cx,
                    ))
                    .child(
                        row()
                            .justify_between()
                            .child(caption(c, "进入全屏时自动隐藏 Island。"))
                            .child(
                                button(
                                    "fullscreen-list",
                                    format!("全屏穿透（{}）→", self.fullscreen_channels().count()),
                                )
                                .ghost()
                                .on_click(cx.listener(|panel, _, _, cx| panel.show_fullscreen(cx))),
                            ),
                    ),
            );

        let integration = column()
            .child(heading("系统集成与全局快捷键"))
            .child(card(c).child(self.switch_row(
                "开机自动启动",
                env.autostart,
                Command::Autostart,
                cx,
            )))
            .child(self.recorder(window, cx));
        column()
            .gap(px(20.))
            .child(title("岛与环境"))
            .child(displays)
            .child(motion)
            .child(integration)
            .when(self.snapshot.environment.log_failed, |d| {
                d.child(
                    caption(
                        c,
                        "无法写入日志文件，可在插件的「运行与诊断」查看本次运行记录。",
                    )
                    .text_color(c.warning),
                )
            })
            .child(
                button(
                    "advanced",
                    if self.advanced {
                        "收起高级设置"
                    } else {
                        "高级设置 · 目录与版本"
                    },
                )
                .ghost()
                .on_click(cx.listener(|panel, _, _, cx| {
                    panel.advanced = !panel.advanced;
                    cx.notify();
                })),
            )
            .when(self.advanced, |d| d.child(self.directories(cx)))
    }

    fn switch_row(
        &self,
        label: &'static str,
        checked: bool,
        change: impl Fn(bool) -> Command + 'static,
        cx: &Context<Self>,
    ) -> Div {
        super::shell::focus_target(row())
            .min_h(px(24.))
            .justify_between()
            .child(label)
            .child(
                Switch::new(label)
                    .accessibility_label(label)
                    .checked(checked)
                    .disabled(self.snapshot.config_error.is_some())
                    .on_change(cx.listener(move |panel, checked: &bool, _, cx| {
                        panel.send(change(*checked), cx)
                    })),
            )
    }

    fn recorder(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let c = self.colors;
        let env = &self.snapshot.environment;
        let hotkey = env.hotkey;
        let locked = self.snapshot.config_error.is_some();
        let focus = window
            .use_state(cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        if self.recording && (locked || !focus.is_focused(window) || !window.is_window_active()) {
            self.recording = false;
            self.hotkey_error = None;
        }
        // 注册冲突时显示 Windows 实际保留的组合；关闭开关仍可编辑保存的组合。
        let label = if self.recording {
            "请按下快捷键组合…".into()
        } else if hotkey.enabled && env.hotkey_error.is_some() && env.active_hotkey.is_none() {
            "点击录制快捷键".into()
        } else {
            env.active_hotkey
                .unwrap_or(hotkey.binding)
                .to_string()
                .replace('+', " + ")
        };
        let record = button("record", label)
            .flex_1()
            .disabled(locked)
            .track_focus(&focus)
            .when(self.recording, |b| {
                b.primary()
                    .on_mouse_down_out(cx.listener(|panel, _, _, cx| {
                        panel.recording = false;
                        panel.hotkey_error = None;
                        cx.notify();
                    }))
            })
            .on_click(cx.listener(move |panel, _, window, cx| {
                // Button 默认阻止鼠标移焦，录制需要显式接管键盘。
                focus.focus(window, cx);
                panel.recording = true;
                panel.hotkey_error = None;
                cx.notify();
            }));
        let reset = self
            .action(
                "reset-hotkey",
                "↺",
                Command::Hotkey(HotkeyConfig {
                    binding: Hotkey::default(),
                    ..hotkey
                }),
                cx,
            )
            .ghost()
            .w(px(32.))
            .p_0()
            .tooltip("恢复默认快捷键")
            .accessibility_label("恢复默认快捷键")
            .disabled(locked || hotkey.binding == Hotkey::default());
        let editor = row()
            .child(record)
            .child(reset)
            .when(self.recording, |editor| {
                let panel = cx.weak_entity();
                editor.on_prepaint(move |bounds, window, cx| {
                    // 滚出视口后即使按钮仍持有焦点，也不能继续截获全局组合键。
                    if !bounds.intersects(&window.content_mask().bounds) {
                        window.defer(cx, move |_, cx| {
                            let _ = panel.update(cx, |panel, cx| {
                                panel.recording = false;
                                panel.hotkey_error = None;
                                cx.notify();
                            });
                        });
                    }
                })
            });
        card(c)
            .child(self.switch_row(
                "键盘聚焦快捷键",
                hotkey.enabled,
                move |enabled| Command::Hotkey(HotkeyConfig { enabled, ..hotkey }),
                cx,
            ))
            .child(editor)
            .when(self.recording, |card| {
                card.child(caption(c, "按 Esc 取消录制，Backspace 清空后重新输入。"))
            })
            .when_some(
                self.hotkey_error.as_ref().or(env.hotkey_error.as_ref()),
                |card, error| card.child(caption(c, error.clone()).text_color(c.danger)),
            )
    }

    pub(super) fn record_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.recording {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
        if event.is_held || event.keystroke.is_modifier_key() {
            return;
        }
        self.hotkey_error = None;
        cx.notify();
        if self.snapshot.config_error.is_some()
            || event.keystroke.key == "escape" && !event.keystroke.modifiers.modified()
        {
            self.recording = false;
            return;
        }
        if event.keystroke.key == "backspace" {
            return;
        }
        // Windows 下 GPUI 会把 Shift + 数字折叠成符号，按当前键盘布局还原后共用宿主校验。
        let keys = cx
            .keyboard_mapper()
            .map_key_equivalent(event.keystroke.clone(), false);
        match keys
            .unparse(cx.platform_info().os)
            .replace('-', "+")
            .parse::<Hotkey>()
        {
            Ok(binding) => {
                self.recording = false;
                self.send(
                    Command::Hotkey(HotkeyConfig {
                        binding,
                        ..self.snapshot.environment.hotkey
                    }),
                    cx,
                );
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

    fn directories(&self, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let env = &self.snapshot.environment;
        let locked = self.snapshot.config_error.is_some();
        // 目录操作按路径定位。重复行不能区分，避免热改后误操作剩余的同名行。
        let mut counts = HashMap::<_, usize>::new();
        for path in &env.plugin_dirs {
            *counts.entry(path).or_default() += 1;
        }
        let paths = std::iter::once(&env.default_dir).chain(&env.plugin_dirs);
        column()
            .child(heading("插件目录与配置入口"))
            .child(caption(
                c,
                "随包插件优先，其次按下列目录顺序加载。同 ID 冲突见「插件」中的未加载文件。",
            ))
            .children(paths.enumerate().map(|(i, path)| {
                let id = key((i, path));
                let duplicate = i != 0 && counts[path] > 1;
                let mut controls = row().child(self.action(
                    ("open-dir", id),
                    "打开目录",
                    Command::Open(Open::Directory(path.clone())),
                    cx,
                ));
                if i == 0 {
                    controls = controls.child(caption(
                        c,
                        if env.luals_synced {
                            "默认目录 · LuaLS 类型定义已同步"
                        } else {
                            "默认目录 · LuaLS 类型定义待同步"
                        },
                    ));
                } else {
                    controls = controls.child(div().flex_1()).children(
                        [
                            ("上移", i > 1, DirectoryEdit::MoveUp(path.clone())),
                            (
                                "下移",
                                i < env.plugin_dirs.len(),
                                DirectoryEdit::MoveDown(path.clone()),
                            ),
                            ("移除", true, DirectoryEdit::Remove(path.clone())),
                        ]
                        .into_iter()
                        .map(|(label, enabled, edit)| {
                            let remove = matches!(edit, DirectoryEdit::Remove(_));
                            self.action((label, id), label, Command::PluginDirs(edit), cx)
                                .when(remove, |b| b.danger().outline())
                                .disabled(locked || duplicate || !enabled)
                        }),
                    );
                }
                card(c)
                    .child(super::theme::mono(div()).child(path.to_string_lossy().into_owned()))
                    .child(controls)
                    .when(duplicate, |d| {
                        d.child(
                            caption(c, "目录重复，请在 config.toml 中去重。").text_color(c.warning),
                        )
                    })
            }))
            .child(
                self.action("add-dir", "添加目录…", Command::AddDirectory, cx)
                    .disabled(locked),
            )
            .child(
                row().children(
                    [
                        ("编辑 config.toml", Open::Config),
                        ("打开 logs 日志目录", Open::Logs),
                        ("打开 state 目录", Open::State),
                    ]
                    .into_iter()
                    .map(|(label, open)| {
                        self.action(label, label, Command::Open(open), cx).flex_1()
                    }),
                ),
            )
            .child(
                caption(
                    c,
                    format!(
                        "Island {} · 内核 API 1 · 原生 ABI 2 · lua51.dll {}",
                        env.version, env.luajit
                    ),
                )
                .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)]))),
            )
    }
}
