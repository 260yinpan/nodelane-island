use super::*;
use crate::activity::{DEFAULT_ACTIVITY_CHANNEL, DEFAULT_ALERT_CHANNEL};
use crate::prefs::window::Activity;

// 同一插件或渠道发布多个 Activity 时，优先报告已脱离和 Dock 中的单元。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ActivityState {
    Unpublished,
    Off,
    NotShown,
    Standby,
    Dock,
    Detached,
}

impl ActivityState {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Unpublished => "未发布",
            Self::Off => "渠道已关闭",
            Self::NotShown => "未显示",
            Self::Standby => "待命",
            Self::Dock => "Dock 中",
            Self::Detached => "已脱离",
        }
    }
}

impl Plugin {
    fn residency(&self, key: &str) -> Residency {
        if !self.policy.enabled || !running(self) {
            return Residency::Off;
        }
        self.policy
            .overrides
            .get(key)
            .and_then(|o| o.resident)
            .unwrap_or_else(|| match self.policy.channels.get(key) {
                Some(ChannelPolicy::Activity { resident }) => *resident,
                _ => Residency::Always,
            })
    }

    pub(super) fn activity_state(&self, a: &Activity) -> ActivityState {
        // 关闭渠道保留 Placement；折叠或 Hidden 也没有 Presentation，不能单凭它判断脱离。
        match self.residency(&a.channel) {
            Residency::Off => ActivityState::Off,
            _ if a.detached => ActivityState::Detached,
            _ if a.presentation.is_some() => ActivityState::Dock,
            Residency::OnDemand => ActivityState::Standby,
            Residency::Always => ActivityState::NotShown,
        }
    }
}

// 手写表可能只有额外键，或只有另一类 Channel 的字段；都不是本行的策略覆盖。
fn overridden(plugin: &Plugin, key: &str, kind: ChannelPolicy) -> bool {
    plugin
        .policy
        .overrides
        .get(key)
        .is_some_and(|o| match kind {
            ChannelPolicy::Activity { .. } => o.resident.is_some(),
            ChannelPolicy::Alert { .. } => {
                o.enabled.is_some() || o.level.is_some() || o.break_fullscreen.is_some()
            }
        })
}

// 停用时仍显示用户保存的策略，而非 Arbiter 为停止呈现而临时计算出的 off。
pub(super) fn policies<'a>(
    plugin: &'a Plugin,
    target: Option<&ChannelId>,
) -> impl Iterator<Item = (&'a str, ChannelPolicy, bool)> + use<'a> {
    let policy = &plugin.policy;
    let implicit = [
        (DEFAULT_ACTIVITY_CHANNEL, ChannelPolicy::DEFAULT_ACTIVITY),
        (DEFAULT_ALERT_CHANNEL, ChannelPolicy::DEFAULT_ALERT),
    ]
    .map(|(key, kind)| {
        // 有声明时只补实际引用、菜单直达或有覆盖的隐含渠道。同名声明即使类型相反也优先。
        let needed = policy.channels.is_empty()
            || target.is_some_and(|id| id.plugin == plugin.id && &*id.channel == key)
            || overridden(plugin, key, kind)
            || key == DEFAULT_ACTIVITY_CHANNEL
                && plugin.activities.iter().any(|a| &*a.channel == key);
        (needed && !policy.channels.contains_key(key)).then_some((key, kind))
    });
    policy
        .channels
        .iter()
        .map(|(key, channel)| (key.as_ref(), *channel))
        .chain(implicit.into_iter().flatten())
        .map(move |(key, channel)| {
            let prefs = policy.overrides.get(key).copied().unwrap_or_default();
            let resolved = match channel {
                ChannelPolicy::Activity { resident } => ChannelPolicy::Activity {
                    resident: prefs.resident.unwrap_or(resident),
                },
                ChannelPolicy::Alert { enabled, level } => ChannelPolicy::Alert {
                    enabled: prefs.enabled.unwrap_or(enabled),
                    level: prefs.level.unwrap_or(level),
                },
            };
            let prominent = matches!(
                resolved,
                ChannelPolicy::Alert {
                    level: InterruptionLevel::Prominent,
                    ..
                }
            );
            (
                key,
                resolved,
                prominent && prefs.break_fullscreen == Some(true),
            )
        })
}

fn reason(plugin: &Plugin) -> Option<&'static str> {
    if matches!(plugin.health, PluginHealth::SafeMode { .. }) {
        Some("解除 Safe Mode 隔离后可用")
    } else if !running(plugin) {
        Some("启用插件后可查看真实预览与试发")
    } else if !plugin.preview {
        Some("此插件未提供预览视图")
    } else {
        None
    }
}

impl<'a> Layout<'a> {
    pub(super) fn activity_description(&self, state: ActivityState) -> String {
        if state != ActivityState::Standby {
            return state.label().into();
        }
        let env = &self.snapshot.environment;
        // 已脱离的常驻单元不占 Dock；空闲胶囊关闭时，须先把首个按需单元唤出。
        if env.idle_visible
            || self.snapshot.plugins.iter().any(|p| {
                p.activities
                    .iter()
                    .any(|a| !a.detached && p.residency(&a.channel) == Residency::Always)
            })
        {
            "待命 · 在 Dock 上滚动切换".into()
        } else if let Some(key) = env.active_hotkey {
            format!("待命 · 按 {key} 临时唤出首项，再在 Dock 上滚动切换")
        } else {
            "待命 · 请启用空闲胶囊或改为常驻".into()
        }
    }

    pub(super) fn fullscreen_channels(&self) -> Vec<(&'a Plugin, &'a str)> {
        self.snapshot
            .plugins
            .iter()
            .flat_map(|p| {
                policies(p, None).filter_map(move |(key, _, allow)| allow.then_some((p, key)))
            })
            .collect()
    }

    pub(super) fn channels(&mut self) {
        self.text(self.line(28.), "打扰与渠道", Font::Title, self.c.text);
        let legend = Rect::new(self.x + self.w - 168., self.y, 168., 32.);
        self.button(
            id("legend"),
            legend,
            if self.ui.legend_closed {
                "展开打扰等级说明"
            } else {
                "收起打扰等级说明"
            },
            ActionStyle::Subtle,
            Some(Act::Legend),
        );
        self.icon(
            Rect::new(legend.right() - 28., legend.y, 20., 32.),
            if self.ui.legend_closed {
                "\u{e70d}"
            } else {
                "\u{e70e}"
            },
            self.c.secondary,
        );
        self.y += 48.;
        if !self.ui.legend_closed {
            self.card(self.c.line, |l| {
                for (n, (label, explanation)) in [
                    (
                        "轻扫 (peek)",
                        "首单元滑入 Dock，1.5 s 后闭合，不展开；已有展开体时丢弃。",
                    ),
                    (
                        "横幅 (banner)",
                        "附着 S/M/L 展开体，3 s，悬停暂停；排队 ttl 10 s。",
                    ),
                    (
                        "强提醒 (prominent)",
                        "描边 XL 展开体，抢占当前展开，最长等候 30 s；仅此等级可穿透全屏。",
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    let edge = if n == 2 { l.c.accent } else { l.c.secondary };
                    let top = l.y;
                    l.rect(
                        Rect::new(l.x + 12., top + 4., 32., 8.),
                        4.,
                        Color::rgba(0),
                        Some((edge, 0.)),
                    );
                    if n == 0 {
                        l.rect(Rect::new(l.x + 16., top + 6., 8., 4.), 2., l.c.accent, None);
                    } else {
                        l.rect(Rect::new(l.x + 24., top + 12., 8., 4.), 2., edge, None);
                        l.rect(
                            Rect::new(l.x, top + 16., 56., if n == 1 { 16. } else { 24. }),
                            8.,
                            Color::rgba(0),
                            Some((edge, 0.)),
                        );
                    }
                    let r = Rect::new(l.x + 72., top, l.w - 72., 20.);
                    l.text(r, label, Font::Strong, l.c.text);
                    l.y += 20.
                        + l.wrap(
                            Rect { y: top + 20., ..r },
                            explanation,
                            Font::Caption,
                            l.c.secondary,
                        );
                    l.y = l.y.max(top + 40.) + if n < 2 { 12. } else { 0. };
                }
            });
            self.y += 16.;
        }
        let filters = [
            Filter::All,
            Filter::Activity,
            Filter::Alert,
            Filter::Fullscreen,
        ];
        let active = filters
            .iter()
            .position(|f| *f == self.ui.filter)
            .unwrap_or_default();
        self.segments(
            id("filters"),
            self.line(36.),
            &[
                "全部",
                "常驻与按需 (Activity)",
                "即时提醒 (Alert)",
                &format!("全屏穿透白名单 ({})", self.fullscreen_channels().len()),
            ],
            active,
            |i| Some(Act::Filter(filters[i])),
        );
        self.y += 56.;
        let mut any = false;
        for plugin in &self.snapshot.plugins {
            let mut group = false;
            for (key, policy, allow) in policies(plugin, None) {
                let show = match self.ui.filter {
                    Filter::All => true,
                    Filter::Activity => matches!(policy, ChannelPolicy::Activity { .. }),
                    Filter::Alert => matches!(policy, ChannelPolicy::Alert { .. }),
                    Filter::Fullscreen => allow,
                };
                if !show {
                    continue;
                }
                if !group {
                    self.section(&plugin.name);
                    group = true;
                    any = true;
                }
                self.channel(plugin, key, policy, allow, false);
            }
            if group {
                self.y += 16.;
            }
        }
        if !any {
            self.caption(
                if self.ui.filter == Filter::Fullscreen {
                    "暂无全屏穿透渠道。在「即时提醒」中为强提醒开启全屏穿透。"
                } else {
                    "当前没有符合条件的渠道。"
                },
                self.c.secondary,
            );
        }
    }

    pub(super) fn plugin_channels(&mut self, p: &Plugin) {
        self.section("渠道与打扰");
        for (key, policy, allow) in policies(p, self.ui.highlight.as_ref()) {
            self.channel(p, key, policy, allow, true);
        }
        self.y += 16.;
        if let Some(reason) = reason(p) {
            self.caption(reason, self.c.secondary);
        } else if let Some((channel, Ok(response))) = &self.snapshot.preview
            && channel.plugin == p.id
            && policies(p, self.ui.highlight.as_ref()).any(|(key, kind, _)| {
                key == &*channel.channel && matches!(kind, ChannelPolicy::Activity { .. })
            })
        {
            self.section(&format!("实景预览 · {}", channel.channel));
            self.island_preview(id(("live", channel)), response.clone());
        }
    }

    fn channel(&mut self, p: &Plugin, key: &str, policy: ChannelPolicy, allow: bool, detail: bool) {
        let channel = ChannelId {
            plugin: p.id.clone(),
            channel: key.into(),
        };
        let anchor = id(("channel", &channel));
        let meta = p.channel_meta.get(key);
        let label = meta.and_then(|m| m.label.as_deref()).unwrap_or(key);
        let description = meta.and_then(|m| m.description.as_deref()).unwrap_or("");
        let info = match (key != label, description.is_empty()) {
            (true, false) => format!("{key} · {description}"),
            (true, true) => key.to_owned(),
            _ => description.to_owned(),
        };
        // 试发和窗内预览独立完成；失败只标在对应的渠道行。
        let failed = match policy {
            ChannelPolicy::Activity { .. } => self
                .snapshot
                .preview
                .as_ref()
                .filter(|(failed, _)| *failed == channel)
                .and_then(|(_, response)| response.as_ref().err()),
            ChannelPolicy::Alert { .. } => self
                .snapshot
                .trial_error
                .as_ref()
                .filter(|(failed, _)| *failed == channel)
                .map(|(_, error)| error),
        };
        let unavailable = reason(p).or(match failed {
            Some(PreviewUnavailable::NotImplemented) => Some("此渠道未提供预览视图"),
            Some(PreviewUnavailable::NotRunning) => Some("启用插件后可查看真实预览与试发"),
            _ => None,
        });
        let edit = |value| Act::Send(Command::Channel(channel.clone(), value));
        let highlight = self.ui.highlight.as_ref() == Some(&channel);
        let select = id((anchor, "level"));
        let top = self.y;
        self.card(
            if highlight {
                self.c.accent
            } else {
                self.c.line
            },
            |l| {
                let activity = matches!(policy, ChannelPolicy::Activity { .. });
                let controls = if activity {
                    if detail { 272. } else { 208. }
                } else {
                    432.
                };
                let inline = l.w >= controls + 144.;
                let label_width = if inline {
                    l.w - controls - 12.
                } else {
                    l.w - 40.
                };
                let title = Rect::new(l.x, l.y, label_width, 20.);
                l.y += l.wrap(title, label, Font::Strong, l.c.text);
                let mut description = info;
                if activity {
                    let state = p
                        .activities
                        .iter()
                        .filter(|a| a.channel == channel.channel)
                        .map(|a| p.activity_state(a))
                        .max()
                        .unwrap_or(ActivityState::Unpublished);
                    l.rect(
                        Rect::new(l.x, l.y + 4., 8., 8.),
                        4.,
                        if matches!(state, ActivityState::Dock | ActivityState::Detached) {
                            l.c.positive
                        } else {
                            l.c.disabled
                        },
                        None,
                    );
                    let status = l.activity_description(state);
                    description = if description.is_empty() {
                        status
                    } else {
                        format!("{status} · {description}")
                    };
                }
                let inset = if activity { 12. } else { 0. };
                if !description.is_empty() {
                    l.y += l.wrap(
                        Rect::new(l.x + inset, l.y, label_width - inset, 16.),
                        &description,
                        Font::Caption,
                        l.c.secondary,
                    );
                }
                l.y = l.y.max(title.y + 32.);
                let y = if inline { title.y + 2. } else { l.y + 8. };
                let x = if inline { l.x + l.w - controls } else { l.x };
                let right = l.x + l.w - if inline { 40. } else { 0. };
                let selected = match policy {
                    ChannelPolicy::Activity { resident } => {
                        let options = [Residency::Always, Residency::OnDemand, Residency::Off];
                        let active = options
                            .iter()
                            .position(|r| *r == resident)
                            .unwrap_or_default();
                        let w = if detail {
                            (right - x - 64.).min(184.)
                        } else {
                            (right - x).min(184.)
                        };
                        l.segments(
                            select,
                            Rect::new(x, y, w, 32.),
                            &["常驻", "按需", "关闭"],
                            active,
                            |i| Some(edit(ChannelEdit::Resident(options[i]))),
                        );
                        if detail {
                            let r = Rect::new(right - 56., y, 56., 32.);
                            l.button(
                                id((anchor, "preview")),
                                r,
                                "预览",
                                ActionStyle::Secondary,
                                unavailable
                                    .is_none()
                                    .then(|| Act::Send(Command::Preview(channel.clone()))),
                            );
                            if let Some(reason) = unavailable {
                                l.hint(r, reason);
                            }
                        }
                        l.y = l.y.max(y + 32.);
                        active
                    }
                    ChannelPolicy::Alert { level, enabled } => {
                        let options = [
                            InterruptionLevel::Peek,
                            InterruptionLevel::Banner,
                            InterruptionLevel::Prominent,
                        ];
                        let active = options.iter().position(|v| *v == level).unwrap_or_default();
                        l.toggle(
                            id((anchor, "enabled")),
                            Rect::new(x, y, 40., 32.),
                            enabled,
                            Some(edit(ChannelEdit::Enabled(!enabled))),
                        );
                        let split = right - x < 384.;
                        let w = if split {
                            (right - x - 48.).min(172.)
                        } else {
                            160.
                        };
                        l.segments(
                            select,
                            Rect::new(x + 48., y, w, 32.),
                            &["轻扫", "横幅", "强提醒"],
                            active,
                            |i| Some(edit(ChannelEdit::Level(options[i]))),
                        );
                        let x = if split { x } else { right - 176. };
                        let y = if split { y + 40. } else { y };
                        let prominent = level == InterruptionLevel::Prominent;
                        let color = if prominent { l.c.text } else { l.c.disabled };
                        l.icon(Rect::new(x, y, 16., 32.), "\u{ea18}", color);
                        l.text(
                            Rect::new(x + 20., y, 52., 32.),
                            "全屏穿透",
                            Font::Caption,
                            color,
                        );
                        l.toggle(
                            id((anchor, "allow")),
                            Rect::new(x + 76., y, 40., 32.),
                            allow,
                            prominent.then(|| edit(ChannelEdit::BreakFullscreen(!allow))),
                        );
                        if !prominent {
                            l.hint(
                                Rect::new(x, y, 116., 32.),
                                "仅强提醒（prominent）支持全屏穿透",
                            );
                        }
                        let disabled =
                            unavailable.or((!enabled).then_some("启用此提醒渠道后可试发"));
                        let test = Rect::new(right - 52., y, 52., 32.);
                        l.button(
                            id((anchor, "test")),
                            test,
                            "试发",
                            ActionStyle::Secondary,
                            disabled
                                .is_none()
                                .then(|| Act::Send(Command::TestAlert(channel.clone()))),
                        );
                        if let Some(reason) = disabled {
                            l.hint(test, reason);
                        }
                        l.y = l.y.max(y + 32.);
                        active
                    }
                };
                if highlight && l.ui.reveal == Some(anchor) && !l.ui.locked {
                    l.ui.focus = Some(id((select, selected)));
                }
                if overridden(p, key, policy) {
                    l.reset(
                        id((anchor, "reset")),
                        Rect::new(l.x + l.w - 32., title.y, 32., 32.),
                        Some(edit(ChannelEdit::Reset)),
                    );
                }
                if let Some(error) = failed
                    && reason(p).is_none()
                {
                    l.y += 8.;
                    let message = match error {
                        PreviewUnavailable::NotRunning => "插件未运行，无法预览或试发",
                        PreviewUnavailable::NotImplemented => "此插件未提供预览视图",
                        PreviewUnavailable::TimedOut => "预览超时（300 ms）",
                        PreviewUnavailable::Failed(error) => error,
                    };
                    l.caption(message, l.c.danger);
                    l.button(
                        id((anchor, "log")),
                        l.line(32.),
                        "查看日志",
                        ActionStyle::Secondary,
                        Some(Act::Inspect(p.id.clone())),
                    );
                    l.y += 32.;
                }
            },
        );
        let row = Rect::new(self.x, top, self.w, self.y - top - 4.);
        if highlight {
            self.rect(row, 8., Color::rgba(0), Some((self.c.accent, 2.)));
        }
        self.anchor(anchor, row);
    }
}
