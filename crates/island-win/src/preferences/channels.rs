use super::{
    Panel, button, caption, card, column, heading, key, row,
    shell::{Choices, RevealFocus, focus_target},
    title,
};
use crate::render::PreviewRenderer;
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    switch::Switch,
};
use island_core::{
    activity::{
        ChannelId, ChannelPolicy, ExpandedSize, InterruptionLevel as Level, Presentation, Residency,
    },
    prefs::{
        PreviewResponse, PreviewUnavailable,
        window::{Activity, Channel, ChannelEdit, Command, Plugin},
    },
};
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
};

const STAGE_HEIGHT: f32 = 128.;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Filter {
    #[default]
    All,
    Activity,
    Alert,
    Fullscreen,
}

impl Filter {
    fn includes(self, channel: Channel<'_>) -> bool {
        match self {
            Self::All => true,
            Self::Activity => matches!(channel.policy, ChannelPolicy::Activity { .. }),
            Self::Alert => matches!(channel.policy, ChannelPolicy::Alert { .. }),
            Self::Fullscreen => channel.fullscreen,
        }
    }
}

#[derive(Default)]
pub(super) struct Cards {
    pub filter: Filter,
    pub highlight: Option<ChannelId>,
    pub reveal: bool,
    legend: bool,
    grid: bool,
    visible: Vec<ChannelId>,
    tiles: HashMap<u64, Arc<Tile>>,
    previous: HashMap<u64, Arc<Tile>>,
    cycle: Option<(u64, Presentation)>,
    changed: bool,
    scale: f32,
}

pub(super) struct Tile {
    source: Arc<PreviewResponse>,
    presentation: Presentation,
    level: Option<Level>,
    scale: f32,
    image: OnceLock<Option<Arc<RenderImage>>>,
}

impl Tile {
    // 每套输入拥有独立的结果槽。仅后台线程写入，绘制失败也不在每一帧反复创建设备。
    pub fn draw(&self, renderer: &mut Option<PreviewRenderer>) {
        self.image.get_or_init(|| {
            if renderer.is_none() {
                *renderer = PreviewRenderer::new().ok();
            }
            let pixels = renderer
                .as_mut()?
                .pixels(
                    &self.source,
                    self.presentation,
                    self.level,
                    self.scale,
                    STAGE_HEIGHT,
                )
                .ok()?;
            super::render_image(pixels.width, pixels.height, pixels.bgra)
        });
    }
}

impl Cards {
    #[cfg(test)]
    pub fn single_image(&self) -> Option<(Presentation, Arc<RenderImage>)> {
        assert!(self.tiles.len() <= 1);
        let tile = self.tiles.values().next()?;
        Some((tile.presentation, tile.image.get()?.clone()?))
    }

    pub fn begin(&mut self, window: &Window) {
        self.grid = false;
        self.changed = false;
        std::mem::swap(&mut self.tiles, &mut self.previous);
        self.scale = window.scale_factor().clamp(1., 2.);
    }
}

fn available(response: &PreviewResponse, presentation: Presentation) -> bool {
    let views = &response.views;
    let e = &views.expanded;
    match presentation {
        Presentation::Compact => {
            views.compact_leading.is_some() || views.compact_trailing.is_some()
        }
        Presentation::Minimal => views.minimal.is_some(),
        Presentation::Expanded => {
            e.leading.is_some()
                || e.trailing.is_some()
                || e.center.is_some()
                || e.size != ExpandedSize::S && e.bottom.is_some()
        }
    }
}

fn reason(error: &PreviewUnavailable) -> &'static str {
    match error {
        PreviewUnavailable::NotRunning => "插件未运行",
        PreviewUnavailable::NotImplemented => "此渠道未提供预览视图",
        PreviewUnavailable::TimedOut => "请求超时（300 ms）",
        PreviewUnavailable::Failed(_) => "插件请求失败",
    }
}

// 关闭的渠道仍有停放记忆，不能仅凭 Placement 判断为已脱离。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ActivityState {
    Unpublished,
    Off,
    NotShown,
    Standby,
    Dock,
    Detached,
}

pub(super) fn activity_state(p: &Plugin, activity: &Activity) -> ActivityState {
    match p.policy.activity_channel(&activity.channel).1 {
        Residency::Off => ActivityState::Off,
        _ if activity.detached => ActivityState::Detached,
        _ if activity.presentation.is_some() => ActivityState::Dock,
        Residency::OnDemand => ActivityState::Standby,
        Residency::Always => ActivityState::NotShown,
    }
}

impl Panel {
    pub fn activity_description(&self, state: ActivityState) -> String {
        let env = &self.snapshot.environment;
        match state {
            ActivityState::Unpublished => "未发布",
            ActivityState::Off => "渠道已关闭",
            ActivityState::NotShown => "未显示",
            ActivityState::Dock => "Dock 中",
            ActivityState::Detached => "已脱离",
            ActivityState::Standby if env.idle_visible => "待命 · 单击空闲胶囊或在 Dock 滚动切换",
            ActivityState::Standby
                if self.snapshot.plugins.iter().any(|p| {
                    p.health.running()
                        && p.activities.iter().any(|a| {
                            !a.detached
                                && p.policy.activity_channel(&a.channel).1 == Residency::Always
                        })
                }) =>
            {
                "待命 · 在 Dock 滚动切换"
            }
            ActivityState::Standby => {
                return env.active_hotkey.map_or_else(
                    || "待命 · 请启用空闲胶囊或改为常驻".into(),
                    |k| format!("待命 · 按 {k} 临时唤出首项"),
                );
            }
        }
        .into()
    }

    pub fn fullscreen_channels(&self) -> impl Iterator<Item = (&Plugin, &str)> {
        self.snapshot
            .plugins
            .iter()
            .filter(|p| p.health.running())
            .flat_map(|p| {
                p.channels(None)
                    .filter(|c| c.fullscreen)
                    .map(move |c| (p, c.name))
            })
    }

    pub fn channels(&mut self, width: Pixels, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let c = self.colors;
        let mut page = column().gap(px(20.)).child(
            row().justify_between().child(title("打扰与渠道")).child(
                button(
                    "legend",
                    if self.cards.legend {
                        "收起说明"
                    } else {
                        "打扰等级说明"
                    },
                )
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.cards.legend = !this.cards.legend;
                    cx.notify();
                })),
            ),
        );
        if self.cards.legend {
            page = page.child(
                card(c)
                    .child(caption(
                        c,
                        "轻扫　临时滑入 Dock，1.5 秒后收起。已有展开体时丢弃。",
                    ))
                    .child(caption(
                        c,
                        "横幅　附着展开 3 秒，悬停暂停。排队默认保留 10 秒。",
                    ))
                    .child(caption(
                        c,
                        "强提醒　描边 XL 展开体，抢占当前展开，最长等候 30 秒。可开启全屏穿透。",
                    )),
            );
        }
        let filters = [
            Filter::All,
            Filter::Activity,
            Filter::Alert,
            Filter::Fullscreen,
        ];
        let labels = [
            "全部".into(),
            "常驻与按需".into(),
            "即时提醒".into(),
            format!("全屏穿透 ({})", self.fullscreen_channels().count()),
        ];
        page = page.child(self.choices(
            Choices::Filters,
            labels.into_iter(),
            self.cards.filter as usize,
            move |this, i, _, cx| {
                this.cards.filter = filters[i];
                this.scroll.set_offset(Point::default());
                cx.notify();
            },
            window,
            cx,
        ));
        let plugins = self.snapshot.plugins.clone();
        let filter = self.cards.filter;
        let channels = plugins.iter().filter(|p| p.health.running()).flat_map(|p| {
            p.channels(None)
                .filter(move |ch| filter.includes(*ch))
                .map(move |ch| (p, ch))
        });
        page.child(self.channel_grid(channels, width >= px(524.), window, cx))
    }

    pub fn plugin_channels(
        &mut self,
        p: &Plugin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let channels = p.channels(self.cards.highlight.as_ref()).map(|ch| (p, ch));
        self.channel_grid(channels, false, window, cx)
    }

    fn channel_grid<'a>(
        &mut self,
        channels: impl Iterator<Item = (&'a Plugin, Channel<'a>)>,
        double: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut grid = div()
            .grid()
            .grid_cols(if double { 2 } else { 1 })
            .w_full()
            .gap(px(20.))
            .flex_shrink_0();
        let mut ids = Vec::new();
        for (plugin, channel) in channels {
            let id = ChannelId {
                plugin: plugin.id.clone(),
                channel: channel.name.into(),
            };
            grid = grid.child(self.channel_card(plugin, channel, &id, window, cx));
            ids.push(plugin.preview.then_some(id));
        }
        if ids.is_empty() {
            return card(self.colors).child(caption(
                self.colors,
                if self.cards.filter == Filter::Fullscreen {
                    "暂无全屏穿透渠道。可在即时提醒中为强提醒开启全屏穿透。"
                } else {
                    "当前没有符合条件的渠道。"
                },
            ));
        }
        self.cards.grid = true;
        let panel = cx.weak_entity();
        // 使用 GPUI 最终排版和滚动裁剪结果，长标题换行后也不会多取一排。
        grid.on_children_prepainted(move |bounds, window, cx| {
            let viewport = window.content_mask().bounds;
            let visible: Vec<_> = bounds
                .iter()
                .zip(&ids)
                .filter(|(b, _)| window.is_visible() && b.intersects(&viewport))
                .filter_map(|(_, id)| id.clone())
                .collect();
            let _ = panel.update(cx, |this, cx| this.visible(visible, cx));
        })
    }

    fn visible(&mut self, ids: Vec<ChannelId>, cx: &mut Context<Self>) {
        if self.cards.visible != ids {
            self.cards.visible.clone_from(&ids);
            self.send(Command::VisibleChannels(ids), cx);
        }
    }

    pub fn finish_cards(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.cards.grid {
            self.visible(Vec::new(), cx);
        }
        let cards = &mut self.cards;
        cards.cycle = None;
        if cards.changed || (cards.tiles.is_empty() && !cards.previous.is_empty()) {
            let missing = cards
                .tiles
                .values()
                .filter(|t| t.image.get().is_none())
                .map(Arc::downgrade)
                .collect();
            if let Err(error) = self.service.rasterize(missing) {
                self.error = Some(error.to_string());
            }
        }
        for (_, tile) in cards.previous.drain() {
            if let Some(Some(image)) = tile.image.get() {
                let _ = window.drop_image(image.clone());
            }
        }
    }

    fn channel_card(
        &mut self,
        p: &Plugin,
        channel: Channel<'_>,
        id: &ChannelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = self.colors;
        let k = key(("channel", id));
        let meta = p.policy.channel_meta.get(channel.name);
        let label = meta
            .and_then(|m| m.label.as_deref())
            .unwrap_or(channel.name);
        let name = format!("{} · {label}", p.name);
        let mut desc = p.name.clone();
        if label != channel.name {
            desc.push_str(" · ");
            desc.push_str(channel.name);
        }
        if let ChannelPolicy::Alert { level, .. } = channel.policy {
            desc.push_str(match level {
                Level::Peek => " · 轻扫 1.5 秒",
                Level::Banner => " · 横幅 3 秒",
                Level::Prominent => " · 强提醒最长 30 秒",
            });
        }
        if let Some(detail) = meta.and_then(|m| m.description.as_deref()) {
            desc.push_str(" · ");
            desc.push_str(detail);
        }
        let channel_id = id.clone();
        let edit = move |e| Command::Channel(channel_id.clone(), e);
        let highlight = self.cards.highlight.as_ref() == Some(id);
        let locked = self.snapshot.config_error.is_some();
        let mut header = row()
            .min_h(px(32.))
            .child(self.plugin_icon(p))
            .child(heading(label.to_owned()).flex_1());
        if channel.changed {
            header = header.child(
                self.action(("reset", k), "↺", edit(ChannelEdit::Reset), cx)
                    .ghost()
                    .compact()
                    .disabled(locked)
                    .tooltip("复原渠道策略")
                    .accessibility_label(format!("复原{name}的策略")),
            );
        }
        if let ChannelPolicy::Alert { enabled, .. } = channel.policy {
            let channel = id.clone();
            header = header.child(
                Switch::new(("enabled", k))
                    .small()
                    .checked(enabled)
                    .disabled(locked)
                    .accessibility_label(format!("启用{name}"))
                    .on_change(cx.listener(move |this, value: &bool, _, cx| {
                        this.send(
                            Command::Channel(channel.clone(), ChannelEdit::Enabled(*value)),
                            cx,
                        );
                    })),
            );
        }
        let mut body = card(c)
            .when(highlight, |d| d.border_color(c.accent))
            .child(focus_target(header))
            .child(caption(c, desc));
        let reply = self.snapshot.previews.get(id).cloned();
        let error = reply.as_ref().and_then(|r| r.as_ref().err());
        let trial_error = self
            .snapshot
            .trial_error
            .as_ref()
            .filter(|(ch, _)| ch == id)
            .map(|(_, e)| e.clone());
        let level = match channel.policy {
            ChannelPolicy::Alert { level, .. } => Some(level),
            _ => None,
        };
        let stage = if let Some(Ok(response)) = &reply {
            self.stage(k, response.clone(), level, &name, cx)
        } else {
            let text = if !p.health.running() {
                "启用并运行插件后可预览"
            } else if !p.preview {
                "此插件未提供预览视图"
            } else {
                error.map_or("正在加载预览…", reason)
            };
            self.stage_box().child(caption(c, text))
        };
        body = body.child(stage);
        let (segments, footer) = match channel.policy {
            ChannelPolicy::Activity { resident } => {
                let segments = self.segments(
                    k,
                    resident,
                    &[
                        ("常驻", Residency::Always),
                        ("按需", Residency::OnDemand),
                        ("关闭", Residency::Off),
                    ],
                    move |v| edit(ChannelEdit::Resident(v)),
                    window,
                    cx,
                );
                let status = if resident == Residency::Off {
                    ActivityState::Off
                } else {
                    p.activities
                        .iter()
                        .filter(|a| a.channel == id.channel)
                        .map(|a| activity_state(p, a))
                        .max()
                        .unwrap_or(ActivityState::Unpublished)
                };
                (
                    segments,
                    row()
                        .min_h(px(32.))
                        .child(caption(c, self.activity_description(status))),
                )
            }
            ChannelPolicy::Alert { level, enabled } => {
                let segments = self.segments(
                    k,
                    level,
                    &[
                        ("轻扫", Level::Peek),
                        ("横幅", Level::Banner),
                        ("强提醒", Level::Prominent),
                    ],
                    move |v| edit(ChannelEdit::Level(v)),
                    window,
                    cx,
                );
                let mut footer = row().min_h(px(32.)).justify_between();
                if level == Level::Prominent {
                    let id = id.clone();
                    footer = footer.child(
                        Switch::new(("break", k))
                            .small()
                            .checked(channel.fullscreen)
                            .label("全屏穿透")
                            .accessibility_label(format!("{name}全屏穿透"))
                            .disabled(locked)
                            .on_change(cx.listener(move |this, value: &bool, _, cx| {
                                this.send(
                                    Command::Channel(
                                        id.clone(),
                                        ChannelEdit::BreakFullscreen(*value),
                                    ),
                                    cx,
                                );
                            })),
                    );
                } else {
                    footer = footer.child(caption(c, "仅强提醒可穿透全屏").flex_1());
                }
                let trial = self
                    .action(("trial", k), "试发", Command::TestAlert(id.clone()), cx)
                    .disabled(!enabled || !p.preview || !matches!(reply, Some(Ok(_))))
                    .accessibility_label(format!("在桌面 Island 试发{name}"))
                    .tooltip("在桌面 Island 试发一次");
                (segments, footer.child(trial))
            }
        };
        body = body
            .child(div().flex_1())
            .child(segments)
            .child(focus_target(footer));
        if let Some(error) = &trial_error {
            body = body
                .child(caption(c, format!("试发未完成 · {}", reason(error))).text_color(c.warning));
        }
        if [error, trial_error.as_ref()]
            .into_iter()
            .flatten()
            .any(|e| {
                matches!(
                    e,
                    PreviewUnavailable::TimedOut | PreviewUnavailable::Failed(_)
                )
            })
        {
            let plugin = p.id.clone();
            body = body.child(button(("inspect", k), "查看日志").on_click(cx.listener(
                move |this, _, w, cx| {
                    this.commit_fields(w, cx);
                    this.inspect(plugin.clone(), cx);
                },
            )));
        }
        let mut card = body.id(k).role(Role::Group).aria_label(name);
        if highlight {
            // 卡本身不增加 Tab 停靠点。没有可用控件时，由带渠道名和焦点描边的组承接焦点。
            let group = window
                .use_keyed_state(("channel-focus", k), cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone();
            card = focus_target(card)
                .track_focus(&group)
                .focus(|s| s.border_color(c.text));
            if std::mem::take(&mut self.cards.reveal) {
                group.focus(window, cx);
                window.on_next_frame(move |w, cx| {
                    if !group.is_focused(w) || !group.is_rendered(w) {
                        return;
                    }
                    group.dispatch_action(&RevealFocus::section(), w, cx);
                    // 排版后按实际 Tab 顺序进入卡内；跳过禁用项，不能绕回页首或落到相邻卡。
                    w.focus_next(cx);
                    if !group.contains_focused(w, cx) {
                        group.focus(w, cx);
                    } else if let Some(control) = w.focused(cx) {
                        RevealFocus::default().after_layout(control, w);
                    }
                });
            }
        }
        card
    }

    fn stage_box(&self) -> Div {
        column()
            .w_full()
            .h(px(STAGE_HEIGHT))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(px(6.))
            .bg(self.colors.stage)
    }

    pub(super) fn stage(
        &mut self,
        id: u64,
        response: Arc<PreviewResponse>,
        level: Option<Level>,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        use Presentation::*;
        let c = self.colors;
        let stage = self.stage_box();
        let choices = [Compact, Minimal, Expanded];
        let cards = &mut self.cards;
        let first = match level {
            Some(Level::Peek) => Compact,
            Some(_) => Expanded,
            None => match choices.into_iter().find(|p| available(&response, *p)) {
                Some(p) => p,
                None => return stage.child(caption(c, "此渠道没有可展示的呈现")),
            },
        };
        let previous = cards.previous.get(&id);
        let presentation = cards
            .cycle
            .filter(|(k, _)| *k == id)
            .map(|(_, p)| p)
            .or_else(|| previous.map(|t| t.presentation))
            .filter(|p| level.is_none() && available(&response, *p))
            .unwrap_or(first);
        let tile = if previous.is_some_and(|t| {
            t.presentation == presentation
                && t.level == level
                && t.scale == cards.scale
                && Arc::ptr_eq(&t.source, &response)
        }) {
            cards.previous.remove(&id).expect("已匹配同一份预览")
        } else {
            cards.changed = true;
            Arc::new(Tile {
                source: response,
                level,
                presentation,
                scale: cards.scale,
                image: OnceLock::new(),
            })
        };
        let tile = cards.tiles.entry(id).or_insert(tile);
        // 异步换图只替换按钮内容，卸载按钮会丢失键盘焦点，无法连续轮换。
        let art = match tile.image.get() {
            Some(Some(image)) => {
                let dimensions = image.size(0);
                img(image.clone())
                    .object_fit(ObjectFit::Contain)
                    .w_full()
                    .h_full()
                    .max_w(px(dimensions.width.0 as f32 / cards.scale))
                    .max_h(px(dimensions.height.0 as f32 / cards.scale))
                    .into_any_element()
            }
            Some(None) => caption(c, "无法绘制预览").into_any_element(),
            None => caption(c, "正在加载预览…").into_any_element(),
        };
        if level.is_some() {
            return stage.child(art);
        }
        let next = choices
            .into_iter()
            .cycle()
            .skip_while(|p| *p != presentation)
            .skip(1)
            .take(2)
            .find(|p| available(&tile.source, *p));
        let label = match presentation {
            Compact => "Compact",
            Minimal => "Minimal",
            Expanded => "Expanded",
        };
        let content = column()
            .size_full()
            .items_center()
            .justify_center()
            .child(
                row()
                    .justify_center()
                    .min_h_0()
                    .flex_1()
                    .w_full()
                    .child(art),
            )
            .child(
                caption(
                    c,
                    if next.is_some() {
                        format!("{label} · 点击切换")
                    } else {
                        label.into()
                    },
                )
                .mb(px(8.)),
            );
        if let Some(next) = next {
            stage.child(
                focus_target(Button::new(("cycle", id)))
                    .ghost()
                    .size_full()
                    .p_0()
                    .child(content)
                    .accessibility_label(format!("{name}当前 {label}，切换至 {}", next.as_str()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.cards.cycle = Some((id, next));
                        cx.notify();
                    })),
            )
        } else {
            stage.child(content)
        }
    }
}
