use super::{
    Panel, button, caption, card,
    channels::{ActivityState, activity_state},
    column, heading, key, row,
    shell::{Choices, Page, focus_target, icon, indicator, scroll_area},
    title,
};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    switch::Switch,
};
use island_core::prefs::{
    PluginHealth, PluginIcon, PrefsActionEvent,
    window::{Command, Open, Plugin, Snapshot},
};
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Tab {
    First,
    Business(String),
    Channels,
    Diagnostics,
}

pub(super) struct Plugins {
    pub selected: Option<Arc<str>>,
    pub tabs: ScrollHandle,
    tab_layout: Option<u64>,
    list: ScrollHandle,
    tab: Tab,
    search: Entity<InputState>,
    log: Entity<TextareaState>,
    icons: HashMap<u64, Arc<RenderImage>>,
    rejected: bool,
}

impl Plugins {
    pub fn new(window: &mut Window, cx: &mut Context<Panel>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索插件"));
        cx.subscribe_in(&search, window, |this, _, event, w, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => {
                let query = this.plugins.search.read(cx).value().trim().to_lowercase();
                if let Some(id) = this
                    .snapshot
                    .plugins
                    .iter()
                    .find(|p| matches_query(p, &query))
                    .map(|p| p.id.clone())
                {
                    this.commit_fields(w, cx);
                    this.select_plugin(Some(id), Tab::First, cx);
                }
            }
            _ => {}
        })
        .detach();
        Self {
            selected: None,
            tabs: ScrollHandle::new(),
            tab_layout: None,
            list: ScrollHandle::new(),
            tab: Tab::First,
            search,
            rejected: false,
            icons: HashMap::new(),
            log: cx.new(|cx| TextareaState::new(window, cx).placeholder("暂无日志")),
        }
    }

    pub fn sync_icons(&mut self, snapshot: &Snapshot, window: &mut Window) {
        let mut old = std::mem::take(&mut self.icons);
        for image in snapshot.plugins.iter().filter_map(|p| p.image.as_ref()) {
            self.icons.entry(image.source_hash).or_insert_with(|| {
                old.remove(&image.source_hash).unwrap_or_else(|| {
                    crate::render::render_image(image.width, image.height, image.bgra.to_vec())
                        .expect("解码图像已校验像素长度")
                })
            });
        }
        for image in old.into_values() {
            let _ = window.drop_image(image);
        }
    }
}

fn matches_query(p: &Plugin, query: &str) -> bool {
    query.is_empty() || p.name.to_lowercase().contains(query) || p.id.to_lowercase().contains(query)
}

impl Panel {
    pub fn plugin_icon(&self, p: &Plugin) -> AnyElement {
        if let Some(image) = p
            .image
            .as_ref()
            .and_then(|i| self.plugins.icons.get(&i.source_hash))
        {
            return img(image.clone())
                .size(px(24.))
                .object_fit(ObjectFit::Contain)
                .into_any_element();
        }
        let glyph = match &p.icon {
            Some(PluginIcon::Symbol(s)) => s.glyph().to_string(),
            _ => "\u{e74c}".into(),
        };
        icon(glyph)
            .w(px(24.))
            .text_center()
            .flex_shrink_0()
            .into_any_element()
    }

    fn status(&self, p: &Plugin) -> (&'static str, Hsla) {
        let c = self.colors;
        match p.health {
            PluginHealth::Running => ("运行中", c.positive),
            PluginHealth::Disabled => ("已停用", c.secondary),
            PluginHealth::Warning { .. } => ("运行中 · 有告警", c.warning),
            PluginHealth::SafeMode { .. } => ("Safe Mode 隔离", c.danger),
            PluginHealth::Fatal { .. } => ("致命异常停用", c.danger),
            PluginHealth::Unloaded { .. } => ("未加载", c.warning),
        }
    }

    pub fn select_plugin(&mut self, id: Option<Arc<str>>, tab: Tab, cx: &mut Context<Self>) {
        self.page = Page::Plugins;
        self.recording = false;
        self.cards.highlight = None;
        if self.plugins.selected != id {
            self.plugins.selected = id.clone();
            self.send(Command::Select(id), cx);
        }
        self.plugins.tab = tab;
        self.plugins.tab_layout = None;
        self.reset_scroll();
        cx.notify();
    }

    pub fn back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = &self.snapshot.session
            && self.plugins.selected.as_ref() == Some(&session.plugin)
            && matches!(self.plugins.tab, Tab::First | Tab::Business(_))
            && let Some(sub) = session.page.as_ref().and_then(|page| page.subview.as_ref())
        {
            let command = Command::Action {
                session: session.id,
                event: PrefsActionEvent {
                    id: sub.on_close.clone(),
                    payload: None,
                },
            };
            // 返回是取消；先发送 on_change 会让同一页面的内联 on_close 失效。
            self.discard_fields(w, cx);
            self.send(command, cx);
        } else {
            self.commit_fields(w, cx);
            self.select_plugin(None, Tab::First, cx);
        }
    }

    fn enable(&self, p: &Plugin, location: &'static str, cx: &Context<Self>) -> Switch {
        let id = p.id.clone();
        Switch::new((location, key(&id)))
            .small()
            .checked(p.policy.enabled)
            .disabled(self.snapshot.config_error.is_some())
            .accessibility_label(format!("启用{}", p.name))
            .on_click(cx.listener(move |this, enabled: &bool, _, cx| {
                this.send(Command::Enable(id.clone(), *enabled), cx)
            }))
    }

    fn plugin_list(&self, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let search = &self.plugins.search;
        let query = search.read(cx).value().trim().to_lowercase();
        let mut list = column().id("plugin-list").gap(px(4.)).w_full().pb(px(16.));
        let mut any = false;
        for p in self
            .snapshot
            .plugins
            .iter()
            .filter(|p| matches_query(p, &query))
        {
            any = true;
            let selected = self.plugins.selected.as_ref() == Some(&p.id);
            let (status, color) = self.status(p);
            let summary = if p.health.running() && !p.activities.is_empty() {
                format!("{status} · {} 项活动", p.activities.len())
            } else {
                status.to_owned()
            };
            let id = p.id.clone();
            list = list.child(
                focus_target(row())
                    .relative()
                    .w_full()
                    .min_h(px(56.))
                    .flex_shrink_0()
                    .rounded(px(6.))
                    .pr(px(8.))
                    .when(selected, |d| d.bg(c.elevated).child(indicator(c)))
                    .child(
                        Button::new(key(("plugin", &p.id)))
                            .ghost()
                            .flex_1()
                            .min_w_0()
                            .h(px(56.))
                            .toggled(selected)
                            .accessibility_label(format!("{}，{summary}", p.name))
                            .tooltip(p.name.clone())
                            .child(
                                row().w_full().child(self.plugin_icon(p)).child(
                                    column()
                                        .gap(px(4.))
                                        .flex_1()
                                        .child(heading(p.name.clone()).truncate())
                                        .child(
                                            row()
                                                .child(div().size(px(8.)).rounded_full().bg(color))
                                                .child(caption(c, summary).truncate()),
                                        ),
                                ),
                            )
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.commit_fields(w, cx);
                                this.select_plugin(Some(id.clone()), Tab::First, cx);
                            })),
                    )
                    .child(self.enable(p, "enable-list", cx)),
            );
        }
        if !any {
            list = list.child(caption(
                c,
                if query.is_empty() {
                    "暂无已安装插件"
                } else {
                    "未找到匹配插件"
                },
            ));
        }
        if !self.snapshot.rejected.is_empty() {
            list = list.child(
                button(
                    "rejected",
                    format!("未加载 ({})", self.snapshot.rejected.len()),
                )
                .aria_expanded(self.plugins.rejected)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.plugins.rejected = !this.plugins.rejected;
                    cx.notify();
                })),
            );
            if self.plugins.rejected {
                for (i, issue) in self.snapshot.rejected.iter().enumerate() {
                    if let PluginHealth::Unloaded { path, reason } = issue {
                        list = list.child(
                            card(c)
                                .child(caption(c, path.display().to_string()))
                                .child(caption(c, reason.to_string()).text_color(c.warning))
                                .child(self.action(
                                    ("source", i),
                                    "打开源码",
                                    Command::Open(Open::Source(path.clone())),
                                    cx,
                                )),
                        );
                    }
                }
            }
        }
        column()
            .h_full()
            .p(px(16.))
            .child(
                Input::new(search)
                    .prefix(icon("\u{e721}"))
                    .cleanable(true)
                    .aria_label("搜索插件"),
            )
            .child(
                row()
                    .child(
                        self.action(
                            "open-plugins",
                            "打开插件目录",
                            Command::Open(Open::Directory(
                                self.snapshot.environment.default_dir.clone(),
                            )),
                            cx,
                        )
                        .flex_1(),
                    )
                    .child(self.action("rescan", "重扫", Command::Rescan, cx)),
            )
            .child(scroll_area(list, &self.plugins.list))
    }

    pub fn plugin_page(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let snapshot = self.snapshot.clone();
        let selected = snapshot
            .plugins
            .iter()
            .find(|p| self.plugins.selected.as_ref() == Some(&p.id));
        let single = compact || window.viewport_size().width < px(212. + 256. + 48. + 252.);
        let mut page = row().size_full().gap_0();
        if !single || selected.is_none() {
            let list = self
                .plugin_list(cx)
                .flex_shrink_0()
                .border_r_1()
                .border_color(self.colors.line);
            page = page.child(if single {
                list.w_full()
            } else {
                list.w(px(256.))
            });
        }
        let Some(p) = selected else {
            return page.when(!single, |d| {
                d.child(
                    caption(self.colors, "选择一个插件以查看配置与诊断")
                        .flex_1()
                        .text_center(),
                )
            });
        };
        let c = self.colors;
        let (status, _) = self.status(p);
        let mut body = column().gap(px(16.));
        if single {
            body = body.child(
                button("back-list", "← 插件清单")
                    .ghost()
                    .self_start()
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.commit_fields(w, cx);
                        this.select_plugin(None, Tab::First, cx);
                    })),
            );
        }
        let kind = if p.directory_plugin {
            "目录插件"
        } else {
            "单文件"
        };
        let mut info = format!("{kind} · v{} · {status}", p.version);
        if let Some(author) = &p.author {
            info.push_str(" · ");
            info.push_str(author);
        }
        body = body.child(
            column()
                .child(
                    focus_target(row())
                        .child(self.plugin_icon(p))
                        .child(title(p.name.clone()).flex_1())
                        .child(self.enable(p, "enable-detail", cx)),
                )
                .child(caption(c, info))
                .when_some(p.description.clone(), |d, s| d.child(caption(c, s)))
                .child(
                    row()
                        .flex_wrap()
                        .child(self.action("reload", "重载", Command::Reload(p.id.clone()), cx))
                        .child(self.action(
                            "source",
                            "打开源码",
                            Command::Open(Open::Source(p.source.clone())),
                            cx,
                        ))
                        .child(self.action(
                            "folder",
                            "打开目录",
                            Command::Open(Open::Directory(
                                p.source.parent().unwrap_or(&p.source).to_owned(),
                            )),
                            cx,
                        )),
                ),
        );
        let session = snapshot
            .session
            .as_ref()
            .filter(|s| s.plugin == p.id && p.health.running());
        let business = session
            .and_then(|s| s.page.as_deref())
            .filter(|page| !page.tabs.is_empty());
        let mounting =
            p.dynamic_preferences && session.is_none_or(|s| s.page.is_none() && s.error.is_none());
        if let Some(issue) = self.health_banner(p, session.and_then(|s| s.error.as_deref()), cx) {
            body = body.child(issue);
        }
        let mut tabs = Vec::new();
        if let Some(page) = business {
            tabs.extend(
                page.tabs
                    .iter()
                    .map(|t| (Tab::Business(t.id.clone()), t.title.clone())),
            );
        }
        tabs.push((
            Tab::Channels,
            if business.is_some() || mounting {
                format!(
                    "渠道与打扰 ({})",
                    p.channels(self.cards.highlight.as_ref()).count()
                )
            } else {
                "配置与渠道".into()
            },
        ));
        tabs.push((Tab::Diagnostics, "运行与诊断".into()));
        let active = tabs
            .iter()
            .position(|(t, _)| *t == self.plugins.tab)
            .unwrap_or_default();
        // 直达诊断时业务子页可能还没挂载。只在选中项或布局变化时定位，保留用户的横向滚动。
        let layout = key((active, &tabs, window.viewport_size().width));
        if self.plugins.tab_layout.replace(layout) != Some(layout) {
            self.plugins.tabs.scroll_to_item(active);
        }
        let tab_ids: Arc<[_]> = tabs.iter().map(|(tab, _)| tab.clone()).collect();
        let nav = self.choices(
            Choices::Tabs,
            tabs.iter().map(|(_, name)| name.clone()),
            active,
            move |this, i, w, cx| {
                this.commit_fields(w, cx);
                this.plugins.tab = tab_ids[i].clone();
                this.reset_scroll();
                cx.notify();
            },
            window,
            cx,
        );
        body = body.child(nav);
        match &tabs[active].0 {
            Tab::Diagnostics => body = body.child(self.diagnostics(p, window, cx)),
            Tab::Business(_) => {
                if let (Some(page), Some(session)) = (business, session) {
                    if let Some(sub) = &page.subview {
                        body = body
                            .child(
                                row()
                                    .child(
                                        button("close-subview", "返回").on_click(
                                            cx.listener(|this, _, w, cx| this.back(w, cx)),
                                        ),
                                    )
                                    .child(heading(sub.title.clone())),
                            )
                            .child(self.nodes(p, session, &sub.children, window, cx))
                            .child(self.field_actions(session, &sub.footer_actions, cx));
                    } else {
                        let tab = &page.tabs[active];
                        if !tab.actions.is_empty() {
                            body = body.child(self.field_actions(session, &tab.actions, cx));
                        }
                        body = body.child(self.nodes(p, session, &tab.children, window, cx));
                    }
                }
            }
            _ => {
                if mounting {
                    body = body.child(caption(c, "正在加载插件偏好页…"));
                }
                body = body.child(self.plugin_channels(p, window, cx));
                if business.is_none() && !mounting {
                    body = body.child(self.settings(p, window, cx));
                }
            }
        }
        page.child(self.scroll_body(body, compact))
    }

    fn health_banner(&self, p: &Plugin, error: Option<&str>, cx: &Context<Self>) -> Option<Div> {
        let (label, color) = self.status(p);
        let c = self.colors;
        let mut banner = card(c).child(
            heading(if error.is_some() {
                "偏好页出现告警"
            } else {
                label
            })
            .text_color(color),
        );
        if let Some(error) = error {
            banner = banner.child(caption(c, error.to_owned()));
        }
        match &p.health {
            PluginHealth::SafeMode {
                reason,
                module_path,
            } => {
                banner = banner
                    .child(caption(c, reason.to_string()))
                    .when_some(module_path.as_ref(), |d, path| {
                        d.child(caption(c, path.display().to_string()))
                    })
                    .child(caption(c, "仅本次会话隔离。重试后将进入 5 秒健康观察期。"))
                    .child(
                        row()
                            .flex_wrap()
                            .child(
                                self.action(
                                    "retry",
                                    "解除隔离并重试",
                                    Command::Retry(p.id.clone()),
                                    cx,
                                )
                                .primary(),
                            )
                            .child(
                                self.action(
                                    "disable",
                                    "永久停用",
                                    Command::Enable(p.id.clone(), false),
                                    cx,
                                )
                                .disabled(self.snapshot.config_error.is_some()),
                            ),
                    );
            }
            PluginHealth::Fatal { error } => banner = banner.child(caption(c, error.to_string())),
            PluginHealth::Warning {
                recent_errors,
                watchdog_hits,
                abandoned_generations,
            } => {
                banner = banner
                    .child(caption(
                        c,
                        format!("近期错误 {recent_errors} 次 · 看门狗告警 {watchdog_hits} 次"),
                    ))
                    .when(*abandoned_generations > 0, |d| {
                        d.child(caption(
                            c,
                            format!(
                                "已放弃 {abandoned_generations} 个卡死旧代线程，退出 Island 时释放"
                            ),
                        ))
                    })
                    .when_some(p.log.lines().next(), |d, line| {
                        d.child(caption(c, line.to_owned()))
                    });
            }
            _ if error.is_none() => return None,
            _ => {}
        }
        Some(banner.when(self.plugins.tab != Tab::Diagnostics, |d| {
            d.child(
                button("view-log", "查看日志").on_click(cx.listener(|this, _, w, cx| {
                    this.commit_fields(w, cx);
                    this.plugins.tab = Tab::Diagnostics;
                    cx.notify();
                })),
            )
        }))
    }

    fn diagnostics(&self, p: &Plugin, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let c = self.colors;
        let mut body = column().child(
            card(c)
                .child(heading("运行与诊断"))
                .when_some(p.generation, |d, g| {
                    d.child(caption(c, format!("运行代次 · {g}")))
                })
                .when(p.health.running(), |d| {
                    d.child(caption(
                        c,
                        if p.listens_to_settings {
                            "监听 Settings · 即时更新"
                        } else {
                            "改参数将热重载"
                        },
                    ))
                })
                .child(super::theme::mono(caption(
                    c,
                    p.source.display().to_string(),
                ))),
        );
        for a in &p.activities {
            let state = activity_state(p, a);
            let mut item = card(c)
                .child(heading(format!("{} · {}", a.id, a.channel)))
                .child(caption(c, self.activity_description(state)));
            if state == ActivityState::Detached
                && let Some(group) = self
                    .snapshot
                    .placements
                    .iter()
                    .find(|g| g.members.iter().any(|m| m.plugin == p.id && m.id == a.id))
            {
                item = item.child(self.return_button(key(&a.id), group, cx));
            }
            body = body.child(item);
        }
        let log = &self.plugins.log;
        if log.read(cx).value().as_ref() != p.log {
            log.update(cx, |log, cx| log.set_value(p.log.clone(), window, cx));
        }
        body.child(heading("过滤日志"))
            .child(
                focus_target(div()).child(super::theme::mono(
                    Textarea::new(log)
                        .readonly(true)
                        .aria_label("过滤日志")
                        .h(px(180.)),
                )),
            )
            .child(self.action("open-logs", "打开日志目录", Command::Open(Open::Logs), cx))
    }
}
