use super::channels::{ActivityState, policies};
use super::*;

pub(super) fn running(p: &Plugin) -> bool {
    matches!(
        p.health,
        PluginHealth::Running | PluginHealth::Warning { .. }
    )
}

impl Ui {
    pub(super) fn matches(&self, p: &Plugin) -> bool {
        let search = self.search.trim().to_lowercase();
        search.is_empty()
            || p.name.to_lowercase().contains(&search)
            || p.id.to_lowercase().contains(&search)
    }
}

impl Layout<'_> {
    pub(super) fn plugins(&mut self, mut body: Rect) {
        let selected = self
            .snapshot
            .plugins
            .iter()
            .find(|p| self.ui.selected.as_ref() == Some(&p.id));
        if !self.ui.compact || selected.is_none() {
            let w = if self.ui.compact { body.width } else { 256. };
            self.x = body.x + 16.;
            self.y = body.y + 16.;
            self.w = w - 32.;
            self.edit(
                id("search"),
                self.line(32.),
                EditKind::Search,
                &self.ui.search.clone(),
                "搜索插件",
                Some(Act::Search),
            );
            self.icon(
                Rect::new(self.x, self.y, 32., 32.),
                "\u{e721}",
                self.c.secondary,
            );
            if !self.ui.search.is_empty() {
                let r = Rect::new(self.x + self.w - 32., self.y, 32., 32.);
                self.button(
                    id("clear-search"),
                    r,
                    "×",
                    ActionStyle::Subtle,
                    Some(Act::ClearSearch),
                );
                self.hint(r, "清空搜索");
            }
            self.y += 40.;
            self.button(
                id("plugins-dir"),
                self.line(32.),
                "打开插件目录",
                ActionStyle::Secondary,
                Some(Act::Send(Command::Open(Open::Directory(
                    self.snapshot.environment.default_dir.clone(),
                )))),
            );
            let list = Rect::new(body.x, body.y + 92., w, body.height - 92.);
            self.scroll(LIST, list, 16., |l| l.plugin_list());
            if self.ui.compact {
                return;
            }
            body.x += w;
            body.width -= w;
            self.rect(Rect { width: 1., ..body }, 0., self.c.line, None);
        }
        if let Some(plugin) = selected {
            self.detail(body, plugin);
        } else {
            self.center(
                body,
                "选择一个插件以查看配置与诊断",
                Font::Body,
                self.c.secondary,
            );
        }
    }

    pub(super) fn plugin_icon(&mut self, p: &Plugin, rect: Rect, color: Color) {
        if let Some(image) = &p.image {
            if intersects(rect, self.clip) {
                self.ui.draw.push(Draw::Image {
                    rect,
                    image: image.clone(),
                });
            }
        } else if let Some(PluginIcon::Symbol(icon)) = p.icon {
            self.center(rect, icon.glyph().to_string(), Font::Icon, color);
        } else {
            self.icon(rect, "\u{e74c}", color);
        }
    }

    fn status(&self, p: &Plugin) -> (&'static str, Color) {
        match p.health {
            PluginHealth::Running => ("运行中", self.c.positive),
            PluginHealth::Disabled => ("已停用", self.c.disabled),
            PluginHealth::Warning { .. } => ("运行中（有告警）", self.c.warning),
            PluginHealth::SafeMode { .. } => ("Safe Mode 隔离", self.c.danger),
            PluginHealth::Fatal { .. } => ("致命异常停用", self.c.danger),
            PluginHealth::Unloaded { .. } => ("未加载（发现异常）", self.c.warning),
        }
    }

    fn enable(&mut self, p: &Plugin, r: Rect, key: u64) {
        self.toggle(
            key,
            r,
            p.policy.enabled,
            Some(Act::Send(Command::Enable(p.id.clone(), !p.policy.enabled))),
        );
        self.hint(
            r,
            if p.policy.enabled {
                "停用插件"
            } else {
                "启用插件"
            },
        );
    }

    fn plugin_list(&mut self) {
        let mut any = false;
        for p in &self.snapshot.plugins {
            if !self.ui.matches(p) {
                continue;
            }
            any = true;
            let key = id(("plugin", &p.id));
            let row = self.line(56.);
            let selected = self.ui.selected.as_ref() == Some(&p.id);
            let base = if selected {
                self.c.section
            } else {
                Color::rgba(0)
            };
            self.rect(
                row,
                8.,
                self.background(key, row, base),
                selected.then_some((self.c.accent, 0.)),
            );
            let (status, color) = self.status(p);
            let dot = Rect::new(self.x + 8., self.y + 24., 8., 8.);
            match p.health {
                PluginHealth::SafeMode { .. } => self.icon(
                    Rect::new(self.x + 2., self.y + 18., 20., 20.),
                    "\u{ea18}",
                    color,
                ),
                PluginHealth::Disabled => self.rect(dot, 4., Color::rgba(0), Some((color, 1.))),
                _ => self.rect(dot, 4., color, None),
            }
            self.plugin_icon(
                p,
                Rect::new(self.x + 24., self.y + 18., 20., 20.),
                self.c.text,
            );
            let title = Rect::new(self.x + 52., self.y + 8., self.w - 108., 20.);
            self.text(title, &p.name, Font::Strong, self.c.text);
            let states = p.activities.iter().map(|a| p.activity_state(a));
            let detached = states
                .clone()
                .filter(|s| *s == ActivityState::Detached)
                .count();
            let detail = if !matches!(p.health, PluginHealth::Running) {
                status.to_owned()
            } else if detached != 0 {
                format!("{detached} 个已脱离")
            } else if let Some(state) = states.max() {
                state.label().into()
            } else if policies(p, None).all(|(_, c, _)| matches!(c, ChannelPolicy::Alert { .. })) {
                "仅 Alert".into()
            } else {
                "运行中 · 未发布".into()
            };
            self.text(
                Rect {
                    y: title.bottom(),
                    ..title
                },
                detail,
                Font::Caption,
                self.c.secondary,
            );
            self.hit(
                key,
                Rect {
                    width: self.w - 52.,
                    ..row
                },
                Act::Select(Some(p.id.clone())),
            );
            if width(&p.name, Font::Strong) > title.width {
                self.hint(title, &p.name);
            }
            self.enable(
                p,
                Rect::new(row.right() - 48., self.y + 12., 40., 32.),
                id(("enable", &p.id)),
            );
            self.y += 60.;
        }
        if !any {
            self.caption("没有匹配的插件", self.c.secondary);
        }
        if self.snapshot.rejected.is_empty() {
            return;
        }
        self.y += 16.;
        let open = self.ui.rejected_open;
        let title = format!(
            "{} 未加载（{}）",
            if open { "收起" } else { "展开" },
            self.snapshot.rejected.len()
        );
        self.button(
            id("rejected"),
            self.line(36.),
            &title,
            ActionStyle::Secondary,
            Some(Act::Rejected),
        );
        self.icon(
            Rect::new(self.x + 8., self.y, 24., 36.),
            "Warning",
            self.c.warning,
        );
        self.y += 44.;
        if open {
            for issue in &self.snapshot.rejected {
                if let PluginHealth::Unloaded { path, reason } = issue {
                    self.card(self.c.line, |l| {
                        l.y +=
                            l.wrap(l.line(0.), &path.to_string_lossy(), Font::Mono, l.c.text) + 8.;
                        l.caption(reason, l.c.warning);
                        l.button(
                            id(("source", path)),
                            l.line(32.),
                            "打开源码",
                            ActionStyle::Secondary,
                            Some(Act::Send(Command::Open(Open::Source(path.clone())))),
                        );
                        l.y += 32.;
                    });
                }
            }
            self.button(
                id("rescan"),
                self.line(32.),
                "重新扫描",
                ActionStyle::Secondary,
                Some(Act::Send(Command::Rescan)),
            );
            self.y += 32.;
        }
    }

    fn detail(&mut self, body: Rect, p: &Plugin) {
        let padding = if self.ui.compact { 16. } else { 24. };
        self.w = (body.width - padding * 2.).min(680.);
        self.x = body.center().0 - self.w * 0.5;
        self.y = body.y + 16.;
        let (status, color) = self.status(p);
        let key = id(("detail", &p.id));
        if self.ui.compact {
            self.button(
                id("back"),
                Rect::new(self.x, self.y, 112., 32.),
                "← 插件清单",
                ActionStyle::Subtle,
                Some(Act::Select(None)),
            );
            self.y += 36.;
        }
        self.plugin_icon(p, Rect::new(self.x, self.y + 2., 24., 24.), self.c.text);
        let title = Rect::new(self.x + 32., self.y, self.w - 84., 28.);
        self.text(title, &p.name, Font::Title, self.c.text);
        if width(&p.name, Font::Title) > title.width {
            self.hint(title, &p.name);
        }
        self.enable(
            p,
            Rect::new(self.x + self.w - 40., self.y, 40., 28.),
            id((key, "power")),
        );
        self.y += 32.;
        let badge = if p.directory_plugin {
            "目录插件"
        } else {
            "单文件"
        };
        self.rect(
            Rect::new(self.x, self.y, 56., 20.),
            4.,
            self.c.section,
            Some((self.c.line, 0.)),
        );
        self.center(
            Rect::new(self.x, self.y, 56., 20.),
            badge,
            Font::Badge,
            self.c.secondary,
        );
        let mut metadata = format!("v{} · {status}", p.version);
        let mut author = p.author.as_deref();
        if let Some(name) = author {
            let line = format!("{metadata} · {name}");
            if width(&line, Font::Caption) <= self.w - 80. {
                metadata = line;
                author = None;
            }
        }
        self.rect(
            Rect::new(self.x + 68., self.y + 6., 8., 8.),
            4.,
            color,
            None,
        );
        let info = Rect::new(self.x + 84., self.y, self.w - 84., 20.);
        self.text(info, &metadata, Font::Caption, self.c.secondary);
        if width(&metadata, Font::Caption) > info.width {
            self.hint(info, metadata);
        }
        self.y += 28.;
        // 普通描述留在固定身份栏；长描述或矮屏移入正文完整折行，避免挤掉交互视口。
        let mut description = p.description.as_deref();
        if let Some(text) = description
            && !text.contains(['\n', '\r'])
            && width(text, Font::Caption) <= self.w
            && body.height >= 400.
        {
            self.caption(text, self.c.secondary);
            description = None;
        }
        let folder = p.source.parent().unwrap_or(&p.source);
        let w = (self.w - 16.) / 3.;
        for (i, (label, command)) in [
            ("重载", Command::Reload(p.id.clone())),
            ("打开源码", Command::Open(Open::Source(p.source.clone()))),
            (
                "打开目录",
                Command::Open(Open::Directory(folder.to_owned())),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            self.button(
                id((key, label)),
                Rect::new(self.x + i as f32 * (w + 8.), self.y, w, 32.),
                label,
                ActionStyle::Secondary,
                Some(Act::Send(command)),
            );
        }
        self.y += 44.;
        let session = self
            .snapshot
            .session
            .as_ref()
            .filter(|s| s.plugin == p.id && running(p));
        let page = session
            .and_then(|s| s.page.as_deref())
            .filter(|p| !p.tabs.is_empty());
        // mount 等待时保留宿主两页；此时开放静态输入会在动态页到达时丢掉草稿。
        let mounting = running(p)
            && session.map_or_else(
                || self.snapshot.dynamic_preferences.contains(&p.id),
                |s| s.page.is_none() && s.error.is_none(),
            );
        let mut tabs = Vec::new();
        if let Some(page) = page {
            for tab in page.tabs.iter().take(3) {
                tabs.push((Tab::Business(tab.id.clone()), tab.title.clone()));
            }
        }
        if page.is_some() || mounting {
            tabs.push((
                Tab::Channels,
                format!(
                    "渠道与打扰 ({})",
                    policies(p, self.ui.highlight.as_ref()).count()
                ),
            ));
        } else {
            tabs.push((Tab::Channels, "配置与渠道".into()));
        }
        tabs.push((Tab::Diagnostics, "运行与诊断".into()));
        let selected = tabs
            .iter()
            .position(|(tab, _)| self.ui.tab == *tab)
            .unwrap_or_default();
        let cell = self.w / tabs.len() as f32;
        // 760 DIP 双栏时正文只有 244 DIP；短名仍在一排，悬停揭示完整页名与渠道数。
        let labels: Vec<_> = tabs
            .iter()
            .map(|(tab, title)| match tab {
                Tab::Channels if cell < 64. => "渠道",
                Tab::Diagnostics if cell < 64. => "诊断",
                Tab::Channels if cell < 92. => "渠道与打扰",
                _ => title.as_str(),
            })
            .collect();
        let r = self.line(36.);
        self.segments(id((key, "tabs")), r, &labels, selected, |i| {
            Some(Act::Tab(tabs[i].0.clone()))
        });
        if cell < 92. {
            for (i, (_, name)) in tabs.iter().enumerate() {
                if labels[i] != name {
                    self.hint(Rect::new(r.x + i as f32 * cell, r.y, cell, r.height), name);
                }
            }
        }
        self.y += 40.;
        let clip = Rect::new(body.x, self.y, body.width, body.bottom() - self.y);
        self.scroll(BODY, clip, padding, |l| {
            if let Some(author) = author {
                l.caption(&format!("作者 · {author}"), l.c.secondary);
            }
            if let Some(description) = description {
                l.caption(description, l.c.secondary);
            }
            l.health_banner(p, session.and_then(|s| s.error.as_deref()));
            match (&l.ui.tab.clone(), page) {
                (Tab::Diagnostics, _) => l.diagnostics(p),
                (Tab::Business(tab), Some(page)) => {
                    l.x += (1. - l.ui.transition.value) * l.w * l.ui.slide;
                    l.page(p, page, tab);
                }
                _ => {
                    if mounting {
                        l.caption("正在加载插件偏好页…", l.c.secondary);
                    }
                    l.plugin_channels(p);
                    if page.is_none() && !mounting {
                        l.settings(p);
                    }
                }
            }
        });
    }

    fn health_banner(&mut self, p: &Plugin, error: Option<&str>) {
        let (label, color) = self.status(p);
        if matches!(p.health, PluginHealth::Running | PluginHealth::Disabled) && error.is_none() {
            return;
        }
        let color = if error.is_some() {
            self.c.warning
        } else {
            color
        };
        self.card(color, |l| {
            l.section(if error.is_some() { "偏好页出现告警" } else { label });
            if let Some(message) = error {
                l.caption(message, color);
            }
            let mut actions = Vec::new();
            let source = Command::Open(Open::Source(p.source.clone()));
            match &p.health {
                PluginHealth::SafeMode { reason, module_path } => {
                    l.caption(reason, color);
                    if let Some(path) = module_path {
                        l.y += l.wrap(l.line(0.), &path.to_string_lossy(), Font::Mono, l.c.text) + 8.;
                    }
                    l.caption("仅本次会话隔离此插件，其余插件正常运行。重试后将进入 5 s 健康观察期。", l.c.text);
                    actions.push(("打开源码", source, ActionStyle::Secondary));
                    actions.push(("解除隔离并重试", Command::Retry(p.id.clone()), ActionStyle::Primary));
                    actions.push(("永久停用", Command::Enable(p.id.clone(), false), ActionStyle::Destructive));
                }
                PluginHealth::Fatal { error } => {
                    l.caption(error, color);
                    actions.push(("打开源码", source, ActionStyle::Secondary));
                    actions.push(("重新加载", Command::Reload(p.id.clone()), ActionStyle::Primary));
                }
                _ => {
                    if let PluginHealth::Warning { recent_errors, watchdog_hits, abandoned_generations } = p.health {
                        l.caption(&format!("近期错误 {recent_errors} 次 · 看门狗告警 {watchdog_hits} 次"), color);
                        if abandoned_generations != 0 {
                            l.caption(&format!("{abandoned_generations} 个旧代卡死线程已放弃，将在退出 Island 时释放"), color);
                        }
                        if let Some(latest) = p.log.lines().next() { l.caption(latest, l.c.text); }
                    }
                    actions.push(("重载", Command::Reload(p.id.clone()), ActionStyle::Secondary));
                }
            }
            if l.ui.tab != Tab::Diagnostics {
                l.button(id(("logs", &p.id)), l.line(32.), "查看日志", ActionStyle::Secondary, Some(Act::Tab(Tab::Diagnostics)));
                l.y += 40.;
            }
            for (label, cmd, style) in actions {
                l.button(id(("diagnose", &p.id, label)), l.line(32.), label, style, Some(Act::Send(cmd)));
                l.y += 40.;
            }
        });
        self.y += 16.;
    }

    fn diagnostics(&mut self, p: &Plugin) {
        self.section("运行与诊断");
        self.card(self.c.line, |l| {
            let (status, color) = l.status(p);
            l.caption(status, color);
            if let Some(generation) = p.generation {
                l.caption(&format!("运行代次 · {generation}"), l.c.text);
            }
            if running(p) {
                l.caption(
                    if p.listens_to_settings {
                        "监听 settings · 即时更新"
                    } else {
                        "改参数将热重载"
                    },
                    l.c.secondary,
                );
            }
            l.y += l.wrap(
                l.line(0.),
                &p.source.to_string_lossy(),
                Font::Mono,
                l.c.text,
            );
        });
        for a in &p.activities {
            self.card(self.c.line, |l| {
                let state = p.activity_state(a);
                let status = l.activity_description(state);
                l.caption(&format!("{} · {} · {status}", a.id, a.channel), l.c.text);
                if state == ActivityState::Detached
                    && let Some(group) = l
                        .snapshot
                        .placements
                        .iter()
                        .find(|g| g.members.iter().any(|m| m.plugin == p.id && m.id == a.id))
                {
                    l.button(
                        id(("return", &p.id, &a.id)),
                        l.line(32.),
                        "归位到 Dock",
                        ActionStyle::Secondary,
                        Some(Act::Send(Command::Return(group.members.clone()))),
                    );
                    l.y += 32.;
                }
            });
        }
        self.y += 16.;
        self.section("过滤日志");
        self.edit(
            id(("log", &p.id)),
            self.line(180.),
            EditKind::Log,
            &p.log,
            "暂无日志",
            Some(Act::Log),
        );
        self.y += 188.;
        self.button(
            id("open-log"),
            self.line(32.),
            "打开 logs 日志目录",
            ActionStyle::Secondary,
            Some(Act::Send(Command::Open(Open::Logs))),
        );
        self.y += 32.;
    }
}
