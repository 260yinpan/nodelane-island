use super::*;

const NAV: [(Page, &str, &str); 4] = [
    (Page::Overview, "\u{e80f}", "总览与停靠"),
    (Page::Channels, "Bell", "打扰与渠道"),
    (Page::Plugins, "\u{e74c}", "插件"),
    (Page::Environment, "\u{e713}", "岛与环境"),
];

impl Ui {
    fn sync(&mut self, snapshot: &Snapshot, size: Size, theme: Theme) {
        self.compact = size.width < 760.;
        self.locked = snapshot.config_error.is_some();
        self.reduced = match snapshot.environment.reduced_motion {
            ReducedMotionPolicy::System => theme.system_reduced,
            ReducedMotionPolicy::Reduced => true,
            ReducedMotionPolicy::Full => false,
        };
        if self.locked {
            self.recording = false;
        }
        if self.page == Page::Plugins {
            let missing = self
                .selected
                .as_ref()
                .is_some_and(|key| !snapshot.plugins.iter().any(|p| &p.id == key));
            if missing || self.selected.is_none() && !self.compact {
                self.select(
                    (!self.compact)
                        .then(|| snapshot.plugins.first().map(|p| p.id.clone()))
                        .flatten(),
                );
            }
        }
        let plugin = snapshot
            .plugins
            .iter()
            .find(|p| self.selected.as_ref() == Some(&p.id));
        let session = snapshot
            .session
            .as_ref()
            .filter(|s| plugin.is_some_and(|p| p.id == s.plugin && running(p)));
        let page = session
            .and_then(|s| s.page.as_deref())
            .filter(|p| !p.tabs.is_empty());
        if self
            .confirm_page
            .as_ref()
            .is_some_and(|old| page.is_none_or(|current| !std::ptr::eq(old.as_ptr(), current)))
        {
            self.confirm_page = None;
        }
        if let Some(page) = page {
            if self.tab == Tab::First
                || matches!(&self.tab, Tab::Business(key) if !page.tabs.iter().any(|t| t.id == *key))
            {
                self.tab = Tab::Business(page.tabs[0].id.clone());
            }
        } else if matches!(self.tab, Tab::Business(_)) {
            self.tab = Tab::First;
        }
        let subview =
            matches!(self.tab, Tab::Business(_)) && page.is_some_and(|p| p.subview.is_some());
        // 不以页面快照地址为键：同一会话每次重建页面都需要保留 EDIT、折叠态与校验信息。
        let scope = plugin
            .filter(|_| {
                self.tab != Tab::Diagnostics && (self.tab != Tab::Channels || page.is_none())
            })
            .map(|p| {
                id((
                    &p.id,
                    // 静态 Settings 失去旧代 VM 仍可编辑；外改引起热重载时必须保留未提交值。
                    session.map(|s| (s.id, p.generation)),
                    &self.tab,
                    subview,
                ))
            });
        if self.field_scope != scope {
            self.reset_fields();
            self.field_scope = scope;
        }
        let route = id((self.page, &self.selected, &self.tab, subview));
        if self.route.replace(route).is_some_and(|old| old != route) {
            self.slide = if subview == self.subview {
                0.
            } else if subview {
                1.
            } else {
                -1.
            };
            self.scroll[BODY].offset = 0.;
            self.previous.clear();
            if !self.reduced {
                // 转场只保留出场的矢量层，不能复制或复活原生 EDIT、凭据和旧插件预览。
                self.previous.extend(
                    self.draw
                        .drain(self.body_range.clone())
                        .filter(|d| !matches!(d, Draw::Edit(_) | Draw::Preview { .. })),
                );
                self.transition = Spring::with_velocity(0., 1., self.transition.velocity());
            }
        }
        self.subview = subview;
        if snapshot.undo.is_some() {
            self.undo.clone_from(&snapshot.undo);
        }
    }

    pub fn frame(
        &mut self,
        snapshot: &Snapshot,
        size: Size,
        theme: Theme,
        dt_seconds: f32,
    ) -> &[Draw] {
        self.sync(snapshot, size, theme);
        let dt = dt_seconds.clamp(0., 0.05);
        self.was_animating = std::mem::take(&mut self.animating);
        self.loading_phase =
            (self.loading_phase + dt * std::f32::consts::TAU) % std::f32::consts::TAU;
        let undo = f32::from(snapshot.undo.is_some());
        self.undo_motion.target = undo;
        if self.reduced {
            self.transition.snap(1.);
            self.undo_motion.snap(undo);
        } else {
            let preset = |response| SpringPreset {
                response,
                damping_fraction: 1.,
            };
            self.transition.advance(
                dt,
                preset(if self.slide == 0. { 0.14 } else { 0.18 }),
                Limits::NORMALIZED,
            );
            self.undo_motion.advance(
                dt,
                preset(if snapshot.undo.is_some() { 0.16 } else { 0.12 }),
                Limits::NORMALIZED,
            );
        }
        self.animating |= !self.transition.is_settled() || !self.undo_motion.is_settled();
        if self.transition.is_settled() {
            self.previous.clear();
        }
        if self.undo_motion.value == 0. && snapshot.undo.is_none() {
            self.undo = None;
        }
        let viewport = Rect::new(0., 0., size.width, size.height);
        let c = Colors::new(theme);
        // 收起分节、清单变短与键盘定位会改变滚动边界；同一帧内重排一次，不留空白帧。
        for pass in 0..2 {
            self.draw.clear();
            self.hits.clear();
            self.tooltip = None;
            self.loading = None;
            for scroll in &mut self.scroll {
                scroll.clip = Rect::default();
                scroll.layout_offset = scroll.offset;
            }
            let mut layout = Layout {
                ui: self,
                snapshot,
                x: 0.,
                y: 0.,
                w: size.width,
                clip: viewport,
                pane: None,
                c,
                system_reduced: theme.system_reduced,
                dt: if pass == 0 { dt } else { 0. },
            };
            layout.window(size);
            layout.focus_ring();
            layout.tooltip(viewport);
            self.reveal = None;
            if self.scroll.iter().all(|s| s.offset == s.layout_offset) {
                break;
            }
        }
        self.stop_hidden_recording();
        self.motions.retain(|_, (_, seen)| std::mem::take(seen));
        self.drafts
            .retain(|_, draft| std::mem::take(&mut draft.seen));
        // 临时消失的按钮或字段不能在下一次重建后重新接收先前的松手。
        if self
            .pressed
            .as_ref()
            .is_some_and(|(old, _)| !self.hits.iter().any(|hit| hit.id == old.id))
        {
            self.cancel_drag();
        }
        &self.draw
    }
}

impl Layout<'_> {
    fn window(&mut self, size: Size) {
        let nav = if self.ui.compact { 48. } else { 212. };
        let title = Rect::new(48., 0., size.width - 48. - 138., 40.);
        self.rect(
            Rect::new(16., 14., 24., 12.),
            6.,
            Color::ISLAND_BG,
            Some((self.c.line, 0.)),
        );
        self.text(title, "Island 插件与偏好", Font::Strong, self.c.text);
        self.navigation(nav, size.height);
        self.x = nav;
        self.w = size.width - nav;
        self.y = 40.;
        self.rect(
            Rect::new(nav, self.y, self.w, size.height - self.y),
            8.,
            Color::rgba(0),
            Some((self.c.line, 0.)),
        );
        if let Some(error) = &self.snapshot.config_error {
            self.banner(
                error,
                self.c.danger,
                Some(("在编辑器中修复", Command::Open(Open::Config))),
            );
        }
        if self.snapshot.hidden {
            self.banner(
                "Island 当前已手动隐藏",
                self.c.secondary,
                Some(("恢复显示", Command::Resume)),
            );
        }
        if let Some(error) = &self.snapshot.error {
            self.banner(error, self.c.danger, None);
        }
        if self.ui.confirm_page.is_some() {
            self.banner("表单已更新，请再次确认操作", self.c.warning, None);
        }
        let undo = self.ui.undo_motion.value;
        let body = Rect::new(
            nav,
            self.y,
            self.w,
            (size.height - self.y - undo * 48.).max(0.),
        );
        let start = self.ui.draw.len();
        if self.ui.page == Page::Plugins {
            self.plugins(body);
        } else {
            let padding = if self.ui.compact { 16. } else { 24. };
            self.scroll(BODY, body, padding, |l| match l.ui.page {
                Page::Overview => l.overview(),
                Page::Channels => l.channels(),
                Page::Environment => l.environment(),
                Page::Plugins => unreachable!(),
            });
        }
        self.ui.body_range = start..self.ui.draw.len();
        let alpha = self.ui.transition.value;
        if alpha < 1. && !self.ui.transition.is_settled() {
            fade(&mut self.ui.draw[start..], alpha);
            let old = self.ui.draw.len();
            self.ui.draw.push(Draw::PushClip(body));
            self.ui.draw.extend(self.ui.previous.iter().cloned());
            self.ui.draw.push(Draw::PopClip);
            fade(&mut self.ui.draw[old..], 1. - alpha);
        }
        if let Some((key, name)) = self.ui.undo.clone() {
            self.x = nav;
            self.y = size.height - 48. * undo;
            self.w = size.width - nav;
            let start = self.ui.draw.len();
            self.banner(
                &format!("已移除「{name}」"),
                self.c.text,
                self.snapshot
                    .undo
                    .as_ref()
                    .map(|_| ("撤销", Command::Undo(key))),
            );
            fade(&mut self.ui.draw[start..], undo);
        }
    }

    fn banner(&mut self, text: &str, color: Color, link: Option<(&str, Command)>) {
        let r = self.line(44.);
        self.rect(r, 8., self.c.elevated, Some((color, 0.)));
        let mut label = Rect::new(r.x + 16., r.y, r.width - 32., r.height);
        if let Some((caption, command)) = link {
            let width = width(caption, Font::Body) + 24.;
            label.width -= width;
            self.button(
                id(("banner", caption)),
                Rect::new(r.right() - 8. - width, r.y + 6., width, 32.),
                caption,
                ActionStyle::Secondary,
                Some(Act::Send(command)),
            );
        }
        self.text(label, text, Font::Body, color);
        if width(text, Font::Body) > label.width {
            self.hint(label, text);
        }
        self.y += 48.;
    }

    fn navigation(&mut self, nav: f32, height: f32) {
        let compact = self.ui.compact;
        let inset = if compact { 4. } else { 12. };
        for (i, (page, icon, title)) in NAV.into_iter().enumerate() {
            let key = id(page);
            let selected = page == self.ui.page;
            let row = Rect::new(inset, 56. + i as f32 * 44., nav - 2. * inset, 40.);
            let fill = if selected {
                self.c.section
            } else {
                Color::rgba(0)
            };
            self.rect(row, 6., self.background(key, row, fill), None);
            if selected {
                self.rect(
                    Rect::new(row.x, row.y + 10., 4., 20.),
                    2.,
                    self.c.accent,
                    None,
                );
            }
            self.icon(Rect { width: 40., ..row }, icon, self.c.text);
            if compact {
                self.hint(row, title);
            } else {
                self.text(
                    Rect::new(row.x + 40., row.y, row.width - 84., 40.),
                    title,
                    if selected { Font::Strong } else { Font::Body },
                    self.c.text,
                );
                if page == Page::Plugins {
                    self.center(
                        Rect::new(row.right() - 44., row.y, 40., 40.),
                        self.snapshot.plugins.len().to_string(),
                        Font::Badge,
                        self.c.secondary,
                    );
                }
            }
            self.hit(key, row, Act::Page(page));
        }
        let r = Rect::new(inset, height - 96., nav - 2. * inset, 40.);
        let (text, color, action) = self.health_summary();
        self.rect(
            r,
            6.,
            self.background(id("status"), r, Color::rgba(0)),
            None,
        );
        self.rect(Rect::new(r.x + 16., r.y + 16., 8., 8.), 4., color, None);
        if !compact {
            self.text(
                Rect::new(r.x + 32., r.y, r.width - 32., 40.),
                &text,
                Font::Caption,
                self.c.secondary,
            );
        }
        self.hint(r, text);
        self.hit(id("status"), r, action.unwrap_or(Act::Page(Page::Plugins)));
        let reload = Rect {
            y: r.bottom() + 4.,
            ..r
        };
        self.button(
            id("reload-all"),
            reload,
            if compact { "" } else { "重载全部" },
            ActionStyle::Secondary,
            Some(Act::Send(Command::ReloadAll)),
        );
        self.icon(
            Rect {
                width: 40.,
                ..reload
            },
            "Refresh",
            self.c.text,
        );
        if compact {
            self.hint(reload, "重载全部");
        }
    }

    pub(super) fn scroll(
        &mut self,
        pane: usize,
        clip: Rect,
        padding: f32,
        content: impl FnOnce(&mut Self),
    ) {
        if clip.height <= 0. || clip.width <= 0. {
            return;
        }
        let previous = (self.x, self.y, self.w, self.clip, self.pane);
        let start = self.ui.hits.len();
        self.clip = clip;
        self.ui.draw.push(Draw::PushClip(clip));
        self.pane = Some(pane);
        self.w = (clip.width - padding * 2.).clamp(0., 680.);
        self.x = clip.center().0 - self.w * 0.5;
        // 右侧让出 Win32 缩放边框；窄窗正文也不能侵入 8 DIP 的拖动区。
        let thumb_x = clip.right()
            - if pane == LIST && !self.ui.compact {
                12.
            } else {
                20.
            };
        self.w = self.w.min(thumb_x - 4. - self.x).max(0.);
        let scroll = &mut self.ui.scroll[pane];
        scroll.clip = clip;
        let offset = scroll.offset;
        self.y = clip.y + padding - offset;
        content(self);
        if let Some(key) = self.ui.reveal
            && let Some(hit) = self.ui.hits[start..].iter().find(|h| h.id == key)
        {
            self.anchor(key, hit.rect);
        }
        let scroll = &mut self.ui.scroll[pane];
        scroll.max = (self.y + padding + offset - clip.bottom()).max(0.);
        scroll.offset = scroll.offset.clamp(0., scroll.max);
        if scroll.max > 0. && clip.height > 40. {
            let track = clip.height - 16.;
            let h = (track * clip.height / (clip.height + scroll.max))
                .max(24.)
                .min(track);
            let y = clip.y + 8. + scroll.offset / scroll.max * (track - h);
            let rect = Rect::new(thumb_x, y, 8., h);
            self.rect(Rect::new(thumb_x + 2., y, 4., h), 2., self.c.disabled, None);
            self.drag(id(("scroll", pane)), rect, Act::Scroll(pane));
        }
        self.ui.draw.push(Draw::PopClip);
        (self.x, self.y, self.w, self.clip, self.pane) = previous;
    }

    pub(super) fn anchor(&mut self, key: u64, r: Rect) {
        if self.ui.reveal == Some(key)
            && let Some(pane) = self.pane
        {
            let delta = if r.y < self.clip.y || r.height > self.clip.height {
                (r.y - self.clip.y) - 4.
            } else {
                (r.bottom() - self.clip.bottom() + 4.).max(0.)
            };
            self.ui.scroll[pane].offset += delta;
        }
    }

    fn focus_ring(&mut self) {
        let Some(hit) = self.ui.hits.iter().find(|hit| self.ui.focused(hit.id)) else {
            self.ui.focus = None;
            return;
        };
        if self.ui.keyboard && intersects(hit.rect, hit.clip) {
            let r = hit.rect;
            self.ui.draw.push(Draw::PushClip(hit.clip));
            self.rect(r, 6., Color::rgba(0), Some((self.c.accent, 2.)));
            self.ui.draw.push(Draw::PopClip);
        }
    }

    fn tooltip(&mut self, screen: Rect) {
        let Some((at, message)) = self.ui.tooltip.take() else {
            return;
        };
        let w = (width(&message, Font::Caption) + 24.).min(screen.width - 32.);
        let x = (at.center().0 - w * 0.5).clamp(0., (screen.width - w).max(0.));
        let y = if at.bottom() + 40. <= screen.bottom() {
            at.bottom() + 4.
        } else {
            at.y - 36.
        };
        let rect = Rect::new(x, y, w, 32.);
        if self
            .ui
            .draw
            .iter()
            .any(|d| matches!(d, Draw::Edit(e) if intersects(e.rect, rect)))
        {
            return;
        }
        self.rect(rect, 6., self.c.elevated, Some((self.c.line, 0.)));
        self.center(rect, message, Font::Caption, self.c.text);
    }
}

fn fade(items: &mut [Draw], alpha: f32) {
    let fade = |color: &mut Color| color.a = (f32::from(color.a) * alpha).round() as u8;
    for item in items {
        match item {
            Draw::Rect { fill, stroke, .. } => {
                fade(fill);
                if let Some((edge, _)) = stroke {
                    fade(edge);
                }
            }
            Draw::Text { color, .. } => fade(color),
            _ => {}
        }
    }
}
