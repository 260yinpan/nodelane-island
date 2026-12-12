use super::{Colors, Panel, button, caption, card, column, heading, key, row, shell::Page, title};
use gpui::{prelude::*, *};
use gpui_component::{Disableable, ElementExt, button::ButtonVariants, tooltip::Tooltip};
use island_core::{
    activity::{ActivityId, ChannelPolicy, DetachedGroup},
    prefs::{
        PluginHealth, PriorityError, PriorityItem, reorder_priorities,
        window::{Command, Plugin, Snapshot},
    },
};
use std::{cmp::Reverse, sync::Arc};

fn priorities(snapshot: &Snapshot) -> Vec<&Plugin> {
    // 与渠道页共用隐含 default 的判定；纯 Alert 插件不参与顺位和复原。
    let mut order: Vec<_> = snapshot
        .plugins
        .iter()
        .filter(|p| {
            p.health.running()
                && p.channels(None)
                    .any(|c| matches!(c.policy, ChannelPolicy::Activity { .. }))
        })
        .collect();
    order.sort_by_key(|p| Reverse(p.policy.priority.or(p.reported_priority).unwrap_or(50)));
    order
}

enum Destination<'a> {
    Previous,
    Next,
    Onto(&'a str),
}

fn reorder(
    snapshot: &Snapshot,
    id: &str,
    target: Destination<'_>,
) -> Result<Option<Command>, PriorityError> {
    // 拖动期间插件可能停用或重载。松手只按身份在最新可见列表中重新定位。
    let order = priorities(snapshot);
    let position = |id: &str| order.iter().position(|p| &*p.id == id);
    let Some(from) = position(id) else {
        return Ok(None);
    };
    let to = match target {
        Destination::Previous => from.checked_sub(1),
        Destination::Next => (from + 1 < order.len()).then_some(from + 1),
        Destination::Onto(id) => position(id),
    };
    let Some(to) = to.filter(|&i| i != from && snapshot.config_error.is_none()) else {
        return Ok(None);
    };
    let items: Vec<_> = order
        .iter()
        .map(|p| PriorityItem {
            id: p.id.clone(),
            default: p.reported_priority.unwrap_or(50),
            override_priority: p.policy.priority,
        })
        .collect();
    let changes = reorder_priorities(&items, from, to)?;
    let patch = changes
        .into_iter()
        .map(|(id, value)| {
            // 未观测的 50 只是排布参考，只有插件确实自报该值才删除覆盖。
            let default = order
                .iter()
                .any(|p| p.id == id && p.reported_priority == Some(value));
            (id, (!default).then_some(value))
        })
        .collect();
    Ok(Some(Command::Priorities(patch)))
}

struct Parked<'a> {
    group: &'a DetachedGroup,
    label: String,
    active: bool,
}

// 归位会删除整组 Placement，总览与诊断均不能替不可见成员决定。
fn can_return(snapshot: &Snapshot, group: &DetachedGroup) -> bool {
    group.members.iter().all(|m| {
        snapshot
            .plugins
            .iter()
            .any(|p| p.id == m.plugin && p.health.running())
    })
}

fn parking(snapshot: &Snapshot) -> (Vec<Parked<'_>>, Vec<ActivityId>) {
    let mut visible = Vec::new();
    let mut missing = Vec::new();
    for group in snapshot.placements.iter() {
        let mut labels = Vec::new();
        let mut active = false;
        for member in &group.members {
            // 先查完整清单再判断运行态；已停用、隔离和致命停用都不是卸载。
            let Some(p) = snapshot.plugins.iter().find(|p| p.id == member.plugin) else {
                if !snapshot.scanning
                    && snapshot.config_error.is_none()
                    && snapshot.rejected.is_empty()
                {
                    missing.push(member.clone());
                }
                continue;
            };
            if !p.health.running() {
                continue;
            }
            labels.push(format!("{} / {}", p.name, member.id));
            // 快照已从 detached 排除关闭的渠道；折叠时可能没有 Presentation。
            active |= p.activities.iter().any(|a| a.id == member.id && a.detached);
        }
        if !labels.is_empty() {
            visible.push(Parked {
                group,
                label: labels.join(" → "),
                active,
            });
        }
    }
    (visible, missing)
}

// 镜面与空闲态示意共用物理 1 px 内描边和双层阴影。
pub(super) fn capsule(window: &Window, compact: bool) -> Div {
    let base = row()
        .gap_0()
        .rounded_full()
        .flex_shrink_0()
        .when(compact, |d| d.h(px(34.)))
        .when(!compact, |d| d.w(px(96.)).h(px(24.)));
    let shadow =
        |y, blur, alpha| BoxShadow::new(px(0.), px(y), black().alpha(alpha)).blur_radius(px(blur));
    base.text_color(white())
        .shadow(if compact {
            vec![shadow(4., 14., 0.28), shadow(1., 3., 0.20)]
        } else {
            vec![shadow(2., 8., 0.22), shadow(1., 2., 0.16)]
        })
        .bg(linear_gradient(
            180.,
            linear_color_stop(rgb(0x2e2e2e), 0.),
            linear_color_stop(rgb(0x141414), 1.),
        ))
        .child(
            div()
                .absolute()
                .inset(px(1. / window.scale_factor()))
                .rounded_full()
                .bg(black()),
        )
}

struct DragPriority {
    id: Arc<str>,
    index: usize,
}

struct DragLabel {
    cursor: Point<Pixels>,
    name: SharedString,
    colors: Colors,
}

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let c = self.colors;
        // GPUI 以整条拖动手柄的左上角为原点；缩小成标签后仍须贴着抓取点。
        div().child(
            row()
                .left(self.cursor.x - px(12.))
                .top(self.cursor.y - px(17.))
                .px(px(12.))
                .h(px(34.))
                .rounded_full()
                .bg(c.elevated)
                .border_1()
                .border_color(c.accent)
                .text_color(c.text)
                .child(div().max_w(px(168.)).truncate().child(self.name.clone())),
        )
    }
}

impl Panel {
    pub(super) fn overview(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let c = self.colors;
        let mut warnings = self
            .snapshot
            .plugins
            .iter()
            .filter(|p| matches!(p.health, PluginHealth::Warning { .. }));
        let mut page = column().gap(px(20.)).child(title("总览与停靠"));
        if let Some(p) = warnings.next() {
            let id = p.id.clone();
            let count = warnings.count() + 1;
            let running = self
                .snapshot
                .plugins
                .iter()
                .filter(|p| p.health.running())
                .count();
            page = page.child(
                card(c)
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .border_color(c.warning)
                    .child(
                        heading(format!("{running} 运行中 · {count} 告警")).text_color(c.warning),
                    )
                    .child(button("inspect-warning", "查看与处理").on_click(
                        cx.listener(move |panel, _, _, cx| panel.inspect(id.clone(), cx)),
                    )),
            );
        }
        let mut count = 0;
        let allow = card(c)
            .children(self.fullscreen_channels().map(|(p, name)| {
                count += 1;
                caption(c, format!("{} · {name}", p.name)).text_color(c.text)
            }))
            .child(
                button(
                    "manage-fullscreen",
                    format!("管理全屏穿透白名单（当前 {count} 项）→"),
                )
                .ghost()
                .on_click(cx.listener(|panel, _, _, cx| panel.show_fullscreen(cx))),
            );
        page.child(self.dock_order(window, cx))
            .child(self.placements(cx))
            .child(column().child(heading("全屏穿透白名单")).child(allow))
    }

    fn dock_order(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let c = self.colors;
        let order = priorities(&self.snapshot);
        let defaults: Vec<_> = order
            .iter()
            .filter(|p| p.policy.priority.is_some())
            .map(|p| (p.id.clone(), None))
            .collect();
        let disabled = defaults.is_empty() || self.snapshot.config_error.is_some();
        let restore = self
            .action(
                "restore-order",
                "恢复全部默认顺位",
                Command::Priorities(defaults),
                cx,
            )
            .ghost()
            .disabled(disabled);
        let mut section = column().child(
            row()
                .justify_between()
                .child(heading("Dock 单元顺位"))
                .child(restore),
        );
        let stage = row()
            .justify_center()
            .h(px(72.))
            .px(px(16.))
            .rounded(px(8.))
            .bg(c.stage);
        if order.is_empty() {
            return section.child(stage.child(capsule(window, false))).child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .child(caption(c, "尚无运行中的插件提供 Activity 渠道。"))
                    .child(
                        button("open-plugins", "管理插件 →")
                            .ghost()
                            .on_click(cx.listener(|panel, _, window, cx| {
                                panel.navigate(Page::Plugins, window, cx)
                            })),
                    ),
            );
        }

        let movement = window.use_state(cx, |_, _| (0usize, 0usize));
        // 用实际可用宽度决定镜面是否只留图标，所有顺位始终可在下方列表操作。
        let width = window.use_state(cx, |_, _| px(680.));
        let available = f32::from(*width.read(cx)) - 8.;
        let slots = order.len().min((available / 30.).floor().max(1.) as usize);
        let names = available / slots as f32 >= 64.;
        let shown = slots - usize::from(slots < order.len());
        let mirror = capsule(window, true)
            .w(px((order.len() as f32 * 112.).max(168.)))
            .max_w_full()
            .overflow_hidden()
            .px(px(4.))
            .on_prepaint(move |bounds, window, cx| {
                if bounds.size.width != *width.read(cx) {
                    window.defer(cx, move |_, cx| width.write(cx, bounds.size.width));
                }
            })
            .children(
                order
                    .iter()
                    .take(shown)
                    .enumerate()
                    .map(|(i, p)| self.priority_slot(p, i, true, names, &movement, cx)),
            )
            .when(shown < order.len(), |d| {
                d.child(
                    row()
                        .id("more-priorities")
                        .flex_1()
                        .justify_center()
                        .text_size(px(12.))
                        .child(format!("+{}", order.len() - shown))
                        .tooltip(|window, cx| {
                            Tooltip::new("下方列表显示全部单元").build(window, cx)
                        }),
                )
            });
        section = section.child(stage.child(mirror)).child(caption(
            c,
            "拖动或按方向键调整顺位。越靠左越优先保留完整 Compact；超宽时从右侧收窄为 Minimal。",
        ));
        section
            .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
            .children(
                order
                    .iter()
                    .enumerate()
                    .map(|(i, p)| self.priority_slot(p, i, false, true, &movement, cx)),
            )
    }

    fn priority_slot(
        &self,
        p: &Plugin,
        i: usize,
        mirror: bool,
        names: bool,
        movement: &Entity<(usize, usize)>,
        cx: &Context<Self>,
    ) -> Div {
        let c = self.colors;
        let locked = self.snapshot.config_error.is_some();
        let id = key((mirror, &p.id));
        let name: SharedString = p.name.clone().into();
        let (from, to) = *movement.read(cx);
        let dragging = cx.has_active_drag();
        let mut handle = super::shell::focus_target(row())
            .id(("priority", id))
            .flex_1()
            .h_full()
            .role(Role::ListItem)
            .aria_position_in_set(i + 1)
            .aria_label(name.clone())
            .aria_description(if locked {
                "配置有误，顺位只读"
            } else {
                "拖动或按方向键调整顺位"
            })
            .when(mirror, |d| {
                d.rounded_full()
                    .justify_center()
                    .gap(px(4.))
                    .h(px(26.))
                    .px(px(if names { 8. } else { 2. }))
                    .text_size(px(12.))
            })
            .when(!mirror, |d| {
                d.rounded(px(6.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(div().font_family("Segoe Fluent Icons").child("\u{e700}"))
            })
            .child(self.plugin_icon(p))
            .when(names, |d| {
                d.child(div().min_w_0().truncate().child(name.clone()))
            });
        if !mirror {
            let source = match (p.policy.priority, p.reported_priority) {
                (Some(n), _) => format!("自定义 {n}"),
                (_, Some(n)) => format!("默认 {n}"),
                _ => "待运行读取（参考 50）".into(),
            };
            handle = handle.child(div().flex_1()).child(
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .child(source)
                    .text_color(c.secondary)
                    .flex_shrink_0()
                    .font_weight(FontWeight::NORMAL)
                    .mr(px(16.)),
            );
        }
        if !locked {
            let plugin = p.id.clone();
            let drag = DragPriority {
                id: plugin.clone(),
                index: i,
            };
            let label = name.clone();
            let start = movement.clone();
            let hover = if mirror { white().alpha(0.16) } else { c.hover };
            let pressed = if mirror {
                white().alpha(0.22)
            } else {
                c.pressed
            };
            let ink = if mirror { white() } else { c.text };
            handle = handle
                .tab_index(0)
                .cursor_grab()
                .when(dragging && from == i, |d| d.bg(pressed).text_color(ink))
                .hover(|s| s.bg(hover).text_color(ink))
                .active(|s| s.bg(pressed).text_color(ink))
                .focus_visible(|s| {
                    s.shadow(vec![
                        BoxShadow::new(px(0.), px(0.), c.accent)
                            .spread_radius(px(2.))
                            .inset(),
                    ])
                })
                .on_drag(drag, move |_, cursor, _, cx| {
                    start.write(cx, (i, i));
                    cx.new(|_| DragLabel {
                        cursor,
                        name: label.clone(),
                        colors: c,
                    })
                })
                .on_key_down(cx.listener(move |panel, e: &KeyDownEvent, window, cx| {
                    let target = match e.keystroke.key.as_str() {
                        "escape" if cx.stop_active_drag(window) => {
                            cx.stop_propagation();
                            return;
                        }
                        "left" | "up" => Destination::Previous,
                        "right" | "down" => Destination::Next,
                        _ => return,
                    };
                    cx.stop_propagation();
                    if !cx.has_active_drag() {
                        panel.move_priority(&plugin, target, cx);
                    }
                }));
        }
        let handle = handle.tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx));
        let item = if mirror {
            row().w_full().h(px(26.)).child(handle)
        } else {
            let reset = self
                .action(
                    ("reset-priority", id),
                    "↺",
                    Command::Priorities(vec![(p.id.clone(), None)]),
                    cx,
                )
                .ghost()
                .w(px(32.))
                .p_0()
                .tooltip("恢复默认顺位")
                .accessibility_label(format!("恢复{}的默认顺位", p.name))
                .disabled(locked || p.policy.priority.is_none());
            card(c)
                .flex_row()
                .items_center()
                .h(px(48.))
                .py_0()
                .child(handle)
                .child(reset)
        };

        // 命中槽固定，只移动其内容；镜面和列表共享同一落点，松手前不写配置。
        let slot = if !dragging {
            i
        } else if i == from {
            to
        } else if from < i && i <= to {
            i - 1
        } else if to <= i && i < from {
            i + 1
        } else {
            i
        };
        let omega = std::f32::consts::TAU / 0.16;
        let spring = SpringAnimation::new(SpringConfig::new(omega * omega, 2. * omega, 1.))
            .to(slot as f32)
            .playback(if self.reduced {
                SpringPlayback::Completed
            } else {
                SpringPlayback::Running
            });
        let item = item.with_spring(("slot", id), spring, move |d, position| {
            let delta = position - i as f32;
            if mirror {
                d.left(relative(delta))
            } else {
                d.top(px(delta * 56.))
            }
        });
        let plugin = p.id.clone();
        let movement = movement.clone();
        div()
            .min_w_0()
            .when(mirror, |d| d.flex_1())
            .child(item)
            .when(!locked, |d| {
                d.on_drag_move::<DragPriority>(move |event, _, cx| {
                    if event.bounds.contains(&event.event.position) {
                        let next = (event.drag(cx).index, i);
                        if *movement.read(cx) != next {
                            movement.write(cx, next);
                        }
                    }
                })
                .on_drop(cx.listener(move |panel, drag: &DragPriority, _, cx| {
                    panel.move_priority(&drag.id, Destination::Onto(&plugin), cx);
                }))
            })
    }

    fn move_priority(&mut self, id: &str, target: Destination<'_>, cx: &mut Context<Self>) {
        match reorder(&self.snapshot, id, target) {
            Ok(Some(command)) => self.send(command, cx),
            Ok(None) => {}
            Err(_) => {
                self.error = Some("Priority 在 0–100 之间已无可用间隔，请先恢复默认顺位。".into());
                cx.notify();
            }
        }
    }

    pub(super) fn return_button(
        &self,
        id: u64,
        group: &DetachedGroup,
        cx: &Context<Self>,
    ) -> gpui_component::button::Button {
        if can_return(&self.snapshot, group) {
            self.action(
                ("return", id),
                "归位到 Dock",
                Command::Return(group.members.clone()),
                cx,
            )
        } else {
            button(("return", id), "归位到 Dock")
                .disabled(true)
                .tooltip("仅支持整组归位，请先恢复组内所有成员。")
        }
    }

    fn placements(&self, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let (groups, missing) = parking(&self.snapshot);
        let all: Vec<_> = groups
            .iter()
            .filter(|g| can_return(&self.snapshot, g.group))
            .flat_map(|g| g.group.members.iter().cloned())
            .collect();
        let disabled = all.is_empty();
        let restore = self
            .action("return-all", "全部归位到 Dock", Command::Return(all), cx)
            .ghost()
            .disabled(disabled);
        column()
            .child(
                row()
                    .justify_between()
                    .child(heading("Detached Blob 停放位置"))
                    .child(restore),
            )
            .when(groups.is_empty(), |d| {
                d.child(caption(c, "暂无已记忆的停放位置。"))
            })
            .children(groups.into_iter().map(|parked| {
                let p = parked.group.placement;
                let map = div()
                    .relative()
                    .flex_shrink_0()
                    .w(px(56.))
                    .h(px(36.))
                    .rounded(px(4.))
                    .bg(c.stage)
                    .border_1()
                    .border_color(c.line)
                    .child(
                        div()
                            .absolute()
                            .left(px(p.fx * 48.))
                            .top(px(p.fy * 28.))
                            .size(px(8.))
                            .rounded_full()
                            .bg(c.accent),
                    );
                let details = column().flex_1().gap_0().child(parked.label).child(caption(
                    c,
                    if parked.active {
                        "已脱离"
                    } else {
                        "已记忆"
                    },
                ));
                let restore = self.return_button(key(&parked.group.members), parked.group, cx);
                card(c)
                    .flex_row()
                    .items_center()
                    .gap(px(16.))
                    .child(map)
                    .child(details)
                    .child(restore)
            }))
            .when(!missing.is_empty(), |d| {
                d.child(
                    self.action(
                        "prune",
                        "清理已卸载插件的停放位置",
                        Command::Prune(missing),
                        cx,
                    )
                    .ghost(),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ActivityId, Arc, ChannelPolicy, Command, Destination, DetachedGroup, Plugin, PluginHealth,
        Snapshot, parking, priorities, reorder,
    };
    use island_core::{activity::Placement, prefs::window::Activity};

    #[test]
    fn hidden_plugins_are_neither_reordered_nor_pruned_as_uninstalled() {
        let plugin = |id: &str, health, priority| Plugin {
            id: id.into(),
            origin: "fixture".into(),
            name: id.into(),
            health,
            reported_priority: Some(priority),
            policy: Default::default(),
            schema: Default::default(),
            settings: Default::default(),
            secrets: Default::default(),
            version: String::new(),
            author: None,
            description: None,
            source: Default::default(),
            directory_plugin: false,
            icon: None,
            image: None,
            activities: vec![],
            generation: None,
            listens_to_settings: false,
            dynamic_preferences: false,
            preview: false,
            settings_revision: 0,
            log: String::new(),
        };
        let mut disabled = plugin("off", PluginHealth::Disabled, 45);
        disabled.policy.priority = Some(70);
        let mut warning = plugin(
            "warning",
            PluginHealth::Warning {
                recent_errors: 1,
                watchdog_hits: 0,
                abandoned_generations: 0,
            },
            20,
        );
        let mut alert = plugin("alert", PluginHealth::Running, 99);
        alert
            .policy
            .channels
            .insert("only".into(), ChannelPolicy::DEFAULT_ALERT);
        // 仅声明了 Alert，但运行时已用隐含 Activity；折叠后的停放成员仍活跃。
        warning.policy.channels.clone_from(&alert.policy.channels);
        warning.activities.push(Activity {
            id: "a".into(),
            channel: "default".into(),
            detached: true,
            presentation: None,
        });
        let group = |ids: &[&str]| DetachedGroup {
            members: ids.iter().map(|id| ActivityId::new(id, "a")).collect(),
            placement: Placement::clamped(0.5, 0.5),
        };
        let mut snapshot = Snapshot {
            plugins: vec![
                disabled,
                alert,
                plugin("top", PluginHealth::Running, 80),
                warning,
                plugin("middle", PluginHealth::Running, 60),
                plugin(
                    "isolated",
                    PluginHealth::SafeMode {
                        reason: "error".into(),
                        module_path: None,
                    },
                    75,
                ),
                plugin(
                    "fatal",
                    PluginHealth::Fatal {
                        error: "error".into(),
                    },
                    65,
                ),
            ]
            .into(),
            placements: [
                group(&["off", "fatal", "isolated"]),
                group(&["off", "top"]),
                group(&["warning"]),
                group(&["gone"]),
            ]
            .into(),
            ..Default::default()
        };
        assert_eq!(
            priorities(&snapshot)
                .iter()
                .map(|p| &*p.id)
                .collect::<Vec<_>>(),
            ["top", "middle", "warning"]
        );
        for target in [Destination::Previous, Destination::Onto("middle")] {
            assert!(matches!(reorder(&snapshot, "warning", target),
                Ok(Some(Command::Priorities(changes))) if changes == vec![(Arc::from("warning"), Some(70))]));
        }
        assert!(matches!(
            reorder(&snapshot, "off", Destination::Next),
            Ok(None)
        ));
        let (groups, missing) = parking(&snapshot);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].label, "top / a");
        assert!(!super::can_return(&snapshot, groups[0].group));
        assert!(super::can_return(&snapshot, groups[1].group));
        assert!(!groups[0].active && groups[1].active);
        assert_eq!(missing, [ActivityId::new("gone", "a")]);
        snapshot.scanning = true;
        assert!(parking(&snapshot).1.is_empty());
        snapshot.scanning = false;
        snapshot.config_error = Some("无效配置".into());
        assert!(matches!(
            reorder(&snapshot, "warning", Destination::Previous),
            Ok(None)
        ));
        assert!(parking(&snapshot).1.is_empty());
    }
}
