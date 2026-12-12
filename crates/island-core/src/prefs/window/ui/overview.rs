use super::*;
use std::cmp::Reverse;

fn priorities(snapshot: &Snapshot) -> Vec<&Plugin> {
    let mut order: Vec<_> = snapshot
        .plugins
        .iter()
        .filter(|p| {
            p.policy.channels.is_empty()
                || p.policy
                    .channels
                    .values()
                    .any(|c| matches!(c, ChannelPolicy::Activity { .. }))
        })
        .collect();
    order.sort_by_key(|p| Reverse(p.policy.priority.or(p.reported_priority).unwrap_or(50)));
    order
}

impl Ui {
    fn reorder(&mut self, order: &[&Plugin], from: usize, to: usize) {
        self.priority_move = None;
        if from == to || self.locked {
            return;
        }
        let values: Vec<_> = order
            .iter()
            .map(|p| PriorityItem {
                id: p.id.clone(),
                default: p.reported_priority.unwrap_or(50),
                override_priority: p.policy.priority,
            })
            .collect();
        self.priority_error = false;
        match reorder_priorities(&values, from, to) {
            Ok(changes) => {
                let patch = changes
                    .into_iter()
                    .map(|(key, value)| {
                        // 未观测过的默认值 50 只是排布参考，不能据此删除真实覆盖。
                        let use_default = order
                            .iter()
                            .any(|p| p.id == key && p.reported_priority == Some(value));
                        (key, (!use_default).then_some(value))
                    })
                    .collect();
                self.send(Command::Priorities(patch));
            }
            Err(_) => self.priority_error = true,
        }
    }

    pub(super) fn priority_step(&mut self, snapshot: &Snapshot, plugin: &str, previous: bool) {
        let order = priorities(snapshot);
        if let Some(from) = order.iter().position(|p| &*p.id == plugin) {
            let to = if previous {
                from.saturating_sub(1)
            } else {
                (from + 1).min(order.len() - 1)
            };
            self.reorder(&order, from, to);
        }
    }

    pub(super) fn priority_drag(
        &mut self,
        snapshot: &Snapshot,
        plugin: &str,
        horizontal: bool,
        start: (f32, f32),
        at: (f32, f32),
        done: bool,
    ) {
        let order = priorities(snapshot);
        let Some(from) = order.iter().position(|p| &*p.id == plugin) else {
            self.priority_move = None;
            return;
        };
        let Some((hit, _)) = &self.pressed else {
            return;
        };
        let distance = if horizontal {
            (at.0 - start.0) / hit.rect.width
        } else {
            (at.1 - start.1) / 56.
        };
        let to = (from as f32 + distance)
            .round()
            .clamp(0., (order.len() - 1) as f32) as usize;
        if done {
            self.reorder(&order, from, to);
        } else {
            self.priority_move = Some((from, to));
        }
    }
}

impl Layout<'_> {
    pub(super) fn health_summary(&self) -> (String, Color, Option<Act>) {
        let plugins = &self.snapshot.plugins;
        let count = plugins.iter().filter(|p| running(p)).count();
        let mut label = format!("{count} 运行中");
        let fault = plugins
            .iter()
            .filter_map(|p| {
                let (rank, name) = match p.health {
                    PluginHealth::SafeMode { .. } => (3, "隔离"),
                    PluginHealth::Fatal { .. } => (2, "致命停用"),
                    PluginHealth::Warning { .. } => (1, "告警"),
                    _ => return None,
                };
                Some((rank, name, p))
            })
            .max_by_key(|(rank, _, _)| *rank);
        if let Some((rank, name, plugin)) = fault {
            let faults = plugins
                .iter()
                .filter(|p| {
                    std::mem::discriminant(&p.health) == std::mem::discriminant(&plugin.health)
                })
                .count();
            label.push_str(&format!(" · {faults} {name}"));
            let color = if rank > 1 {
                self.c.danger
            } else {
                self.c.warning
            };
            (label, color, Some(Act::Inspect(plugin.id.clone())))
        } else if !self.snapshot.rejected.is_empty() {
            label.push_str(&format!(" · {} 未加载", self.snapshot.rejected.len()));
            (label, self.c.warning, Some(Act::ShowRejected))
        } else {
            (
                label,
                if count == 0 {
                    self.c.disabled
                } else {
                    self.c.positive
                },
                None,
            )
        }
    }

    pub(super) fn overview(&mut self) {
        self.heading("总览与停靠");
        if let (summary, color, Some(action)) = self.health_summary() {
            let r = self.line(44.);
            self.rect(r, 8., self.c.section, Some((color, 0.)));
            self.text(
                Rect::new(r.x + 16., r.y, r.width - 144., 44.),
                summary,
                Font::Strong,
                color,
            );
            self.button(
                id("inspect"),
                Rect::new(r.right() - 120., r.y + 6., 112., 32.),
                "查看与处理",
                ActionStyle::Secondary,
                Some(action),
            );
            self.y += 64.;
        }
        let order = priorities(self.snapshot);
        let all_defaults: Vec<_> = order
            .iter()
            .filter(|p| p.policy.priority.is_some())
            .map(|p| (p.id.clone(), None))
            .collect();
        self.text(self.line(32.), "Dock 单元顺位", Font::Section, self.c.text);
        self.button(
            id("restore-order"),
            Rect::new(self.x + self.w - 156., self.y, 156., 32.),
            "恢复全部默认顺位",
            ActionStyle::Subtle,
            (!all_defaults.is_empty()).then_some(Act::Send(Command::Priorities(all_defaults))),
        );
        self.y += 40.;
        self.mirror(&order);
        self.caption("拖动调整顺位。越靠左，越优先保留完整 Compact；超宽时最右侧低 Priority 单元最先收窄为 Minimal。", self.c.secondary);
        if self.ui.priority_error {
            self.caption(
                "Priority 在 0–100 之间已无可用间隔，请先恢复默认顺位。",
                self.c.danger,
            );
        }
        self.priority_rows(&order);
        self.y += 20.;
        self.placements();
        self.section("全屏穿透白名单");
        let allow = self.fullscreen_channels();
        self.card(self.c.line, |l| {
            let count = allow.len();
            for (p, channel) in allow {
                l.caption(&format!("{} · {}", p.name, channel), l.c.text);
            }
            l.button(
                id("show-allow"),
                l.line(32.),
                &format!("管理全屏穿透白名单（当前 {count} 项）→"),
                ActionStyle::Subtle,
                Some(Act::Filter(Filter::Fullscreen)),
            );
            l.y += 32.;
        });
    }

    // 两个视图共用同一目标顺位；仅抓起的一项直接跟手，其余项以 160 ms 弹簧让位。
    fn slot_offset(&mut self, key: u64, i: usize, step: f32, horizontal: bool) -> f32 {
        let mut slot = i;
        if let Some((from, to)) = self.ui.priority_move {
            if i == from {
                if let Some((hit, start)) = &self.ui.pressed
                    && let Act::Priority {
                        horizontal: source, ..
                    } = hit.act
                    && source == horizontal
                    && let Some(at) = self.ui.pointer
                {
                    let delta = if horizontal {
                        at.0 - start.0
                    } else {
                        at.1 - start.1 + self.ui.drag_scroll
                    };
                    return i as f32 * step + delta;
                }
                slot = to;
            } else if from < i && i <= to {
                slot -= 1;
            } else if to <= i && i < from {
                slot += 1;
            }
        }
        self.reorder_motion(key, slot as f32 * step)
    }

    fn mirror(&mut self, order: &[&Plugin]) {
        let stage = self.line(72.);
        self.rect(stage, 8., self.c.stage, None);
        if order.is_empty() {
            self.preview(
                Rect::new(stage.center().0 - 48., self.y + 24., 96., 24.),
                Preview::Capsule,
            );
        } else {
            let width = (order.len() as f32 * 112.).max(168.).min(self.w - 32.);
            let r = Rect::new(
                stage.center().0 - width * 0.5,
                stage.center().1 - 17.,
                width,
                34.,
            );
            self.preview(r, Preview::Capsule);
            let capacity = ((width - 8.) / 30.).floor().max(1.) as usize;
            let n = order.len().min(capacity);
            let step = (r.width - 8.) / n as f32;
            for (i, plugin) in order.iter().take(n).enumerate() {
                let key = id(("mirror", &plugin.id));
                let offset = self
                    .slot_offset(key, i, step, true)
                    .clamp(0., (n - 1) as f32 * step);
                let cell = Rect::new(r.x + 4. + offset, r.y + 4., step, 26.);
                let pressed = self.ui.priority_move.is_some_and(|(from, _)| from == i);
                let hovered = self.hovered(cell);
                // 高对比度胶囊由同源渲染器填充 Window，前景必须跟随实际底色，而非假定为黑。
                let (fill, ink) = if self.c.contrast {
                    if pressed || hovered {
                        (self.c.accent, self.c.on_accent)
                    } else {
                        (Color::rgba(0), self.c.text)
                    }
                } else {
                    let fill = if pressed {
                        Color::SURFACE_PRESSED
                    } else if hovered {
                        Color::SURFACE_HOVER
                    } else {
                        Color::rgba(0)
                    };
                    (fill, Color::TEXT_PRIMARY)
                };
                self.rect(cell, 13., fill, None);
                if i + 1 == n && order.len() > n {
                    self.center(cell, format!("+{}", order.len() - i), Font::Caption, ink);
                    self.hint(cell, "下方列表显示全部单元");
                    continue;
                }
                self.plugin_icon(
                    plugin,
                    Rect::new(
                        cell.x + if step < 64. { (step - 20.) * 0.5 } else { 8. },
                        cell.y + 3.,
                        20.,
                        20.,
                    ),
                    ink,
                );
                if step >= 64. {
                    self.text(
                        Rect::new(cell.x + 32., cell.y, step - 40., 26.),
                        &plugin.name,
                        Font::Caption,
                        ink,
                    );
                }
                self.hint(cell, &plugin.name);
                self.drag(
                    key,
                    cell,
                    Act::Priority {
                        plugin: plugin.id.clone(),
                        horizontal: true,
                    },
                );
            }
        }
        self.y += 84.;
    }

    fn priority_rows(&mut self, order: &[&Plugin]) {
        if order.is_empty() {
            self.caption("尚无提供 Activity 渠道的插件。", self.c.secondary);
            return;
        }
        let moving = self.ui.priority_move.map(|(from, _)| from);
        for i in (0..order.len())
            .filter(|i| Some(*i) != moving)
            .chain(moving.filter(|i| *i < order.len()))
        {
            let p = order[i];
            let key = id(("priority", &p.id));
            let offset = self
                .slot_offset(key, i, 56., false)
                .clamp(0., (order.len() - 1) as f32 * 56.);
            let r = Rect::new(self.x, self.y + offset, self.w, 52.);
            let moving = moving == Some(i);
            let fill = if moving {
                self.c.elevated
            } else {
                self.background(key, r, self.c.section)
            };
            self.rect(
                r,
                8.,
                fill,
                Some((if moving { self.c.accent } else { self.c.line }, 0.)),
            );
            self.icon(
                Rect::new(r.x + 12., r.y, 24., r.height),
                "\u{e700}",
                self.c.secondary,
            );
            self.plugin_icon(p, Rect::new(r.x + 48., r.y + 16., 20., 20.), self.c.text);
            let name = Rect::new(r.x + 80., r.y, r.width - 324., r.height);
            self.text(name, &p.name, Font::Strong, self.c.text);
            if width(&p.name, Font::Strong) > name.width {
                self.hint(name, &p.name);
            }
            let source = match (p.policy.priority, p.reported_priority) {
                (Some(n), _) => format!("自定义 {n}"),
                (_, Some(n)) => format!("默认 {n}"),
                _ => "待运行读取（参考 50）".to_string(),
            };
            self.center(
                Rect::new(r.right() - 236., r.y, 176., r.height),
                source,
                Font::Caption,
                self.c.secondary,
            );
            self.drag(
                key,
                Rect {
                    width: r.width - 52.,
                    ..r
                },
                Act::Priority {
                    plugin: p.id.clone(),
                    horizontal: false,
                },
            );
            self.reset(
                id(("reset", key)),
                Rect::new(r.right() - 44., r.y + 10., 32., 32.),
                p.policy
                    .priority
                    .map(|_| Act::Send(Command::Priorities(vec![(p.id.clone(), None)]))),
            );
        }
        self.y += order.len() as f32 * 56.;
    }

    fn placements(&mut self) {
        let groups = &self.snapshot.placements;
        let members = || groups.iter().flat_map(|g| g.members.iter());
        self.text(
            self.line(32.),
            "Detached Blob 停放位置",
            Font::Section,
            self.c.text,
        );
        self.button(
            id("return-all"),
            Rect::new(self.x + self.w - 148., self.y, 148., 32.),
            "全部归位到 Dock",
            ActionStyle::Subtle,
            (!groups.is_empty()).then(|| Act::Send(Command::Return(members().cloned().collect()))),
        );
        self.y += 40.;
        if groups.is_empty() {
            self.caption("暂无已记忆的停放位置。", self.c.secondary);
        }
        let plugin = |key: &str| self.snapshot.plugins.iter().find(|p| p.id.as_ref() == key);
        for group in groups {
            self.card(self.c.line, |l| {
                let active = group.members.iter().any(|a| {
                    plugin(&a.plugin).is_some_and(|p| {
                        p.activities.iter().any(|b| {
                            b.id == a.id && p.activity_state(b) == channels::ActivityState::Detached
                        })
                    })
                });
                let p = group.placement;
                let map = Rect::new(l.x, l.y, 56., 36.);
                l.rect(map, 4., l.c.stage, Some((l.c.line, 0.)));
                l.rect(
                    Rect::new(map.x + p.fx * 48., map.y + p.fy * 28., 8., 8.),
                    4.,
                    l.c.accent,
                    None,
                );
                let labels: Vec<_> = group
                    .members
                    .iter()
                    .map(|a| {
                        format!(
                            "{} / {}",
                            plugin(&a.plugin).map_or(&*a.plugin, |p| &p.name),
                            a.id
                        )
                    })
                    .collect();
                let label = Rect::new(l.x + 72., l.y, l.w - 212., 0.);
                let h = l.wrap(label, &labels.join(" → "), Font::Body, l.c.text);
                l.text(
                    Rect::new(label.x, label.y + h, label.width, 16.),
                    if active { "已脱离" } else { "已记忆" },
                    Font::Caption,
                    l.c.secondary,
                );
                l.button(
                    id(("return", &group.members)),
                    Rect::new(l.x + l.w - 128., l.y + 2., 128., 32.),
                    "归位到 Dock",
                    ActionStyle::Secondary,
                    Some(Act::Send(Command::Return(group.members.clone()))),
                );
                l.y += h + 16.;
            });
        }
        let missing: Vec<_> = members()
            .filter(|a| plugin(&a.plugin).is_none())
            .cloned()
            .collect();
        // 文件未加载时尚不能确认其插件已经卸载，等重扫成功后再开放清理。
        if !missing.is_empty() && self.snapshot.rejected.is_empty() && !self.ui.locked {
            self.button(
                id("prune"),
                self.line(32.),
                "清理已卸载插件的停放位置",
                ActionStyle::Subtle,
                Some(Act::Send(Command::Prune(missing))),
            );
            self.y += 32.;
        }
        self.y += 16.;
    }
}
