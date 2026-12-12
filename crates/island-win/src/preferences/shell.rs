use super::{
    Colors, Command, Service, Snapshot, Target, button, caption,
    channels::{Cards, Filter},
    column,
    fields::Fields,
    key,
    plugins::{Plugins, Tab},
    row,
};
use crate::native;
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, ElementExt, Selectable,
    button::{Button, ButtonGroup, ButtonVariants},
    scroll::ScrollableElement,
};
use island_core::{
    Spring, SpringLimits, SpringPreset,
    prefs::{
        PluginHealth,
        window::{DirectoryEdit, Open},
    },
};
use std::{cell::Cell, rc::Rc, sync::Arc, time::Instant};

// GPUI 的 Div 只裁剪绘制，Tab 仍会遍历屏外控件。沿实际焦点路径把最内层控件交给所在滚动区。
#[derive(Clone, Default, PartialEq, gpui::Action)]
#[action(no_json, no_register)]
pub(super) struct RevealFocus {
    bounds: Cell<Option<Bounds<Pixels>>>,
    align_top: bool,
}

impl RevealFocus {
    pub fn section() -> Self {
        Self {
            align_top: true,
            ..Self::default()
        }
    }

    // 只在排版后复核原焦点；期间切页或移焦时，旧请求不得再滚动新页面。
    pub fn after_layout(self, focus: FocusHandle, window: &Window) {
        window.on_next_frame(move |w, cx| {
            if focus.is_focused(w) {
                focus.dispatch_action(&self, w, cx);
            }
        });
    }
}

pub(super) fn focus_target<T: ParentElement + InteractiveElement>(el: T) -> T {
    let last = Rc::new(Cell::new((Bounds::default(), false)));
    let layout = last.clone();
    let target = last.clone();
    let guard = move |key: &str, w: &mut Window, cx: &mut App| {
        if !last.get().1 && matches!(key, "enter" | "space" | "left" | "right" | "up" | "down") {
            w.prevent_default();
            cx.stop_propagation();
        }
    };
    let release = guard.clone();
    el.on_prepaint(move |bounds, w, _| {
        layout.set((bounds, bounds.intersects(&w.content_mask().bounds)))
    })
    .on_action(move |reveal: &RevealFocus, _, cx| {
        if reveal.bounds.get().is_none() {
            reveal.bounds.set(Some(target.get().0));
        }
        cx.propagate();
    })
    .capture_key_down(move |e, w, cx| guard(&e.keystroke.key, w, cx))
    .capture_key_up(move |e, w, cx| release(&e.keystroke.key, w, cx))
}

fn scroll_area(body: Stateful<Div>, scroll: &ScrollHandle) -> Div {
    let handle = scroll.clone();
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .h_full()
        .child(
            body.size_full()
                .overflow_y_scroll()
                .track_scroll(scroll)
                .on_action(move |reveal: &RevealFocus, w, _| {
                    let Some(target) = reveal.bounds.get() else {
                        return;
                    };
                    let area = handle.bounds();
                    let mut offset = handle.offset();
                    // 直达时顶部对齐，露出后续内容；Tab 和返回只移动到焦点完整可见。
                    let top = area.top() - target.top();
                    offset.y += if reveal.align_top {
                        top
                    } else {
                        top.max(px(0.)) + (area.bottom() - target.bottom()).min(px(0.))
                    };
                    handle.set_offset(offset);
                    w.refresh();
                }),
        )
        .vertical_scrollbar(scroll)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Overview,
    Channels,
    Plugins,
    Environment,
}

#[derive(Clone, Copy, Hash)]
pub(super) enum Choices {
    Segments(u64),
    Filters,
    Tabs,
}

pub(super) struct Panel {
    pub service: Service,
    target: Option<Target>,
    pub snapshot: Arc<Snapshot>,
    pub page: Page,
    pub plugins: Plugins,
    pub fields: Fields,
    pub cards: Cards,
    pub scroll: ScrollHandle,
    pub colors: Colors,
    pub reduced: bool,
    pub system_reduced: bool,
    pub recording: bool,
    pub advanced: bool,
    pub hotkey_error: Option<String>,
    pub error: Option<String>,
    pub(super) focus: FocusHandle,
    transition: Spring,
    slide: f32,
    undo_motion: Spring,
    undo: Option<(u64, String)>,
    previous: Instant,
    #[cfg(test)]
    pub renders: u64,
}

impl Panel {
    pub fn new(
        service: Service,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let colors = Colors::system(window, cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        super::theme::observe(window, cx);
        // Root 的 Tab 动作先于 KeyDown 处理。沿组件库实际移到的焦点滚动，避免重复移焦。
        cx.observe_keystrokes(|_, event, w, cx| {
            if event.keystroke.key == "tab" {
                w.dispatch_action(Box::<RevealFocus>::default(), cx);
            }
        })
        .detach();
        cx.observe_window_visibility(window, |panel, visibility, w, cx| {
            // 最小化会暂停排版，不能等下一帧的裁剪回调才撤销请求和释放纹理。
            if !visibility.is_visible() {
                panel.cards.begin(w);
                panel.finish_cards(w, cx);
            }
            cx.notify();
        })
        .detach();
        Self {
            service,
            target: Some(target),
            snapshot: Arc::default(),
            page: Page::Overview,
            plugins: Plugins::new(window, cx),
            fields: Fields::default(),
            cards: Cards::default(),
            scroll: ScrollHandle::new(),
            colors,
            reduced: false,
            system_reduced: native::reduced_motion().unwrap_or(false),
            recording: false,
            advanced: false,
            hotkey_error: None,
            error: None,
            focus,
            transition: Spring::new(1.),
            slide: 0.,
            undo_motion: Spring::new(0.),
            undo: None,
            previous: Instant::now(),
            #[cfg(test)]
            renders: 0,
        }
    }

    pub fn send(&mut self, command: Command, cx: &mut Context<Self>) {
        if matches!(command, Command::AddDirectory) {
            let prompt = cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some("添加插件目录".into()),
            });
            cx.spawn(async move |this, cx| {
                let result = prompt.await;
                let _ = this.update(cx, |this, cx| match result {
                    Ok(Ok(Some(mut paths))) => {
                        if let Some(path) = paths.pop() {
                            this.send(Command::PluginDirs(DirectoryEdit::Add(path)), cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => {
                        this.error = Some("无法打开目录选择器".into());
                        cx.notify();
                    }
                });
            })
            .detach();
            return;
        }
        if let Err(error) = self.service.send(command) {
            self.error = Some(error.to_string());
            cx.notify();
        }
    }

    pub fn action(
        &self,
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        command: Command,
        cx: &Context<Self>,
    ) -> Button {
        button(id, text).on_click(cx.listener(move |this, _, _, cx| this.send(command.clone(), cx)))
    }

    pub fn segments<T: Copy + PartialEq + 'static>(
        &self,
        id: impl std::hash::Hash,
        current: T,
        choices: &'static [(&'static str, T)],
        change: impl Fn(T) -> Command + Clone + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let selected = choices
            .iter()
            .position(|(_, v)| *v == current)
            .expect("分段覆盖全部枚举值");
        self.choices(
            Choices::Segments(key(id)),
            choices.iter().map(|(label, _)| *label),
            selected,
            move |panel, i, _, cx| panel.send(change(choices[i].1), cx),
            window,
            cx,
        )
    }

    pub fn choices(
        &self,
        style: Choices,
        labels: impl ExactSizeIterator<Item = impl Into<SharedString>>,
        selected: usize,
        change: impl Fn(&mut Panel, usize, &mut Window, &mut Context<Panel>) + Clone + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        // 所有策略和表单共用分段焦点规则；Tab 只停一次，方向键按实际焦点连续切换。
        let n = labels.len();
        let id = key(("choices", style, n));
        let handles = window.use_keyed_state(id, cx, |_, cx| {
            (0..n).map(|_| cx.focus_handle()).collect::<Vec<_>>()
        });
        let policy = matches!(style, Choices::Segments(_));
        let tabs = matches!(style, Choices::Tabs);
        let buttons = labels.enumerate().map(|(i, label)| {
            let change = change.clone();
            let focus = handles.read(cx)[i].clone();
            button(key((id, i)), label)
                .compact()
                .flex_1()
                // 子页尽量等宽；业务标题过长时保留内容宽度，由外层横向滚动。
                .when(tabs, |b| b.min_w(auto()))
                .when(!tabs, |b| b.min_w_0())
                .selected(i == selected)
                .toggled(i == selected)
                .when(i == selected, |b| b.primary())
                .when(!policy && i != selected, |b| b.ghost())
                .track_focus(&focus)
                .tab_stop(i == selected)
                .on_click(cx.listener(move |p, _, window, cx| {
                    if i != selected {
                        change(p, i, window, cx);
                    }
                    focus.focus(window, cx);
                }))
        });
        let group = match style {
            Choices::Segments(_) => row().child(
                ButtonGroup::new(id)
                    .w_full()
                    .disabled(self.snapshot.config_error.is_some())
                    .children(buttons),
            ),
            Choices::Filters => row().gap(px(4.)).children(buttons),
            Choices::Tabs => {
                let scroll = self.plugins.tabs.clone();
                row().child(
                    row()
                        .id("detail-tabs")
                        .gap(px(4.))
                        .w_full()
                        .overflow_x_scroll()
                        .track_scroll(&scroll)
                        .on_action(move |_: &RevealFocus, _, cx| {
                            // Tab 只停在选中子页；横向定位后继续冒泡，让正文同步恢复纵向可见性。
                            scroll.scroll_to_item(selected);
                            cx.propagate();
                        })
                        .children(buttons),
                )
            }
        };
        group.on_key_down(cx.listener(move |p, e: &KeyDownEvent, window, cx| {
            if policy && p.snapshot.config_error.is_some() || e.keystroke.modifiers.modified() {
                return;
            }
            let i = handles
                .read(cx)
                .iter()
                .position(|h| h.is_focused(window))
                .unwrap_or(selected);
            let next = match e.keystroke.key.as_str() {
                "left" | "up" => (i + n - 1) % n,
                "right" | "down" => (i + 1) % n,
                _ => return,
            };
            cx.stop_propagation();
            if next != i {
                change(p, next, window, cx);
            }
            window.focus(&handles.read(cx)[next].clone(), cx);
        }))
    }

    pub fn refresh(
        &mut self,
        request: Option<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let waiting = self.target.is_some();
        if let Some(next) = request {
            window.activate_window();
            if next != Target::Home {
                self.target = Some(next);
            }
        }
        if let Some((through, snapshot)) = self.service.take() {
            self.fields.acknowledge(through);
            if self.plugins.pending.is_some_and(|serial| serial <= through) {
                self.plugins.pending = None;
            }
            let old = self.snapshot.session.as_ref();
            let new = snapshot.session.as_ref();
            let changed = !Arc::ptr_eq(&snapshot.plugins, &self.snapshot.plugins);
            fn source(s: &Snapshot) -> Option<(&str, &std::path::Path)> {
                let id = s.detail.as_ref()?;
                s.plugins
                    .iter()
                    .find(|p| &p.id == id)
                    .map(|p| (p.origin.as_ref(), p.source.as_path()))
            }
            // 离线插件没有会话；同 ID 换源也必须在下一次排版或关窗前撤销旧凭据草稿。
            if self.snapshot.detail != snapshot.detail
                || old.map(|s| s.id) != new.map(|s| s.id)
                || changed && source(&self.snapshot) != source(&snapshot)
            {
                self.discard_fields(window, cx);
            } else if changed || snapshot.config_error.is_some() {
                self.fields.revoke_secrets(&snapshot, window, cx);
            }
            let subview = |s: &Snapshot| {
                s.session
                    .as_ref()
                    .and_then(|s| s.page.as_ref())
                    .is_some_and(|p| p.subview.is_some())
            };
            if self.plugins.showing_business() && subview(&self.snapshot) != subview(&snapshot) {
                self.reset_scroll();
                self.slide = if subview(&snapshot) { 1. } else { -1. };
            }
            if changed {
                self.plugins.sync_icons(&snapshot, window);
            }
            self.snapshot = Arc::new(snapshot);
        } else if waiting || self.target.is_none() {
            // 首次打开等首份快照；已有窗口的直达请求立即使用已载入的快照。
            return;
        }
        match self.target.take() {
            Some(Target::Diagnostic(id)) => {
                self.commit_fields(window, cx);
                self.inspect(id, cx);
            }
            Some(Target::Channel(id)) => {
                self.commit_fields(window, cx);
                self.select_plugin(Some(id.plugin.clone()), Tab::Channels, cx);
                self.cards.highlight = Some(id);
                self.cards.reveal = true;
            }
            _ => {}
        }
        // 首轮扫描的中间快照可能还没有直达目标，保留选择等扫描完成。
        if !self.snapshot.scanning
            && let Some(id) = &self.plugins.selected
            && !self.snapshot.plugins.iter().any(|p| &p.id == id)
        {
            self.select_plugin(None, Tab::First, cx);
            self.error = Some("找不到该插件，请重新扫描".into());
        }
        cx.notify();
    }

    pub fn reset_scroll(&mut self) {
        self.scroll.set_offset(Point::default());
        self.transition = Spring::with_velocity(0., 1., self.transition.velocity());
        self.slide = 0.;
        self.previous = Instant::now();
    }

    pub fn inspect(&mut self, id: Arc<str>, cx: &mut Context<Self>) {
        self.select_plugin(Some(id), Tab::Diagnostics, cx);
    }

    pub fn show_fullscreen(&mut self, cx: &mut Context<Self>) {
        self.page = Page::Channels;
        self.cards.filter = Filter::Fullscreen;
        self.reset_scroll();
        cx.notify();
    }

    pub(super) fn navigate(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == page {
            if page == Page::Plugins && self.plugins.selected.is_some() {
                self.commit_fields(window, cx);
                self.select_plugin(None, Tab::First, cx);
            }
            return;
        }
        self.commit_fields(window, cx);
        self.recording = false;
        if !self.set_selection(None, cx) {
            return;
        }
        self.cards.highlight = None;
        self.cards.reveal = false;
        self.focus.focus(window, cx);
        self.page = page;
        self.reset_scroll();
        cx.notify();
    }

    fn nav(&self, compact: bool, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let mut nav = column()
            .w(px(if compact { 48. } else { 212. }))
            .h_full()
            .flex_shrink_0()
            .px(px(if compact { 4. } else { 12. }))
            .py(px(16.))
            .gap(px(4.));
        for (page, glyph, name) in [
            (Page::Overview, "\u{e80f}", "总览与停靠"),
            (Page::Channels, "\u{ea8f}", "打扰与渠道"),
            (Page::Plugins, "\u{e74c}", "插件"),
            (Page::Environment, "\u{e713}", "岛与环境"),
        ] {
            let active = page == self.page;
            let label = row()
                .w_full()
                .gap(px(12.))
                .when(compact, |r| r.justify_center())
                .child(icon(glyph))
                .when(!compact, |r| r.child(div().flex_1().child(name)))
                .when(!compact && page == Page::Plugins, |r| {
                    r.child(caption(c, self.snapshot.plugins.len().to_string()))
                });
            nav = nav.child(
                div()
                    .relative()
                    .child(
                        Button::new(name)
                            .ghost()
                            .w_full()
                            .h(px(40.))
                            .accessibility_label(name)
                            .toggled(active)
                            .when(compact, |b| b.p_0().tooltip(name))
                            .when(active, |b| {
                                b.bg(c.section).font_weight(FontWeight::SEMIBOLD)
                            })
                            .child(label)
                            .on_click(
                                cx.listener(move |this, _, w, cx| this.navigate(page, w, cx)),
                            ),
                    )
                    .when(active, |d| d.child(indicator(c))),
            );
        }
        let issue = self
            .snapshot
            .plugins
            .iter()
            .filter(|p| {
                matches!(
                    p.health,
                    PluginHealth::SafeMode { .. }
                        | PluginHealth::Fatal { .. }
                        | PluginHealth::Warning { .. }
                )
            })
            .max_by_key(|p| match p.health {
                PluginHealth::SafeMode { .. } => 3,
                PluginHealth::Fatal { .. } => 2,
                _ => 1,
            })
            .map(|p| p.id.clone());
        let count = self
            .snapshot
            .plugins
            .iter()
            .filter(|p| p.health.running())
            .count();
        let warning = issue.is_some() || !self.snapshot.rejected.is_empty();
        let summary = if warning {
            "查看插件异常".to_owned()
        } else {
            format!("{count} 个插件运行中")
        };
        nav.child(div().flex_1())
            .child(
                Button::new("health")
                    .ghost()
                    .w_full()
                    .h(px(40.))
                    .accessibility_label(summary.clone())
                    .when(compact, |b| b.p_0().tooltip(summary.clone()))
                    .when(warning, |b| b.child(icon("\u{e7ba}").text_color(c.warning)))
                    .when(!warning, |b| {
                        b.child(div().size(px(8.)).rounded_full().bg(c.positive))
                    })
                    .when(!compact, |b| b.child(caption(c, summary)))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if let Some(id) = &issue {
                            this.commit_fields(w, cx);
                            this.inspect(id.clone(), cx);
                        } else {
                            this.navigate(Page::Plugins, w, cx);
                            if warning && this.plugins.selected.is_none() {
                                this.plugins.reveal_rejected();
                                cx.notify();
                            }
                        }
                    })),
            )
            .child(
                Button::new("reload-all")
                    .when(!compact, |b| b.label("重载全部"))
                    .when(compact, |b| b.p_0())
                    .on_click(cx.listener(|p, _, _, cx| p.send(Command::ReloadAll, cx)))
                    .child(icon("\u{e72c}"))
                    .accessibility_label("重载全部")
                    .tooltip("重载全部")
                    .h(px(40.)),
            )
    }

    fn banners(&self, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let mut banners = column();
        if self.snapshot.hidden {
            banners = banners.child(
                row()
                    .px(px(16.))
                    .bg(c.elevated)
                    .child(div().flex_1().child("Island 当前已手动隐藏"))
                    .child(self.action("resume", "恢复显示", Command::Resume, cx)),
            );
        }
        if let Some(reason) = &self.snapshot.config_error {
            banners = banners.child(
                row()
                    .px(px(16.))
                    .bg(c.elevated)
                    .child(div().flex_1().text_color(c.warning).child(reason.clone()))
                    .child(self.action(
                        "repair",
                        "编辑 config.toml",
                        Command::Open(Open::Config),
                        cx,
                    )),
            );
        }
        if let Some(error) = self.error.as_deref().or(self.snapshot.error.as_deref()) {
            banners = banners.child(
                row()
                    .px(px(16.))
                    .bg(c.elevated)
                    .child(div().flex_1().text_color(c.danger).child(error.to_owned()))
                    .child(button("dismiss", "关闭").ghost().on_click(cx.listener(
                        |this, _, _, cx| {
                            this.error = None;
                            Arc::make_mut(&mut this.snapshot).error = None;
                            cx.notify();
                        },
                    ))),
            );
        }
        banners
    }

    fn scroll_body(&self, body: Div, compact: bool) -> Div {
        let pad = px(if compact { 16. } else { 24. });
        let scroll = if self.page == Page::Plugins && self.plugins.selected.is_none() {
            &self.plugins.library
        } else {
            &self.scroll
        };
        scroll_area(
            column()
                .id("body")
                .items_center()
                .p(pad)
                .child(body.w_full().max_w(px(680.)).flex_shrink_0()),
            scroll,
        )
    }

    fn animate(&mut self, window: &Window) {
        let dt = self.previous.elapsed().as_secs_f32();
        self.previous = Instant::now();
        if self.snapshot.undo.is_some() {
            self.undo.clone_from(&self.snapshot.undo);
        }
        let undo = f32::from(self.snapshot.undo.is_some());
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
                SpringLimits::NORMALIZED,
            );
            self.undo_motion.advance(
                dt,
                preset(if undo == 0. { 0.12 } else { 0.16 }),
                SpringLimits::NORMALIZED,
            );
        }
        if !self.transition.is_settled() || !self.undo_motion.is_settled() {
            window.request_animation_frame();
        } else if undo == 0. {
            self.undo = None;
        }
    }
}

pub(super) fn icon(glyph: impl Into<SharedString>) -> Div {
    div()
        .font_family("Segoe Fluent Icons")
        .text_size(px(16.))
        .line_height(px(20.))
        .child(glyph.into())
}

fn indicator(c: Colors) -> Div {
    div()
        .absolute()
        .left_0()
        .top_1_2()
        .mt(px(-10.))
        .w(px(4.))
        .h(px(20.))
        .rounded_full()
        .bg(c.accent)
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        self.reduced = self
            .snapshot
            .environment
            .reduced_motion
            .effective(self.system_reduced);
        if cx.reduce_motion() != self.reduced {
            cx.set_reduce_motion(self.reduced);
        }
        self.animate(window);
        let width = window.viewport_size().width;
        let compact = width < px(760.);
        let c = self.colors;
        self.cards.begin(window);
        let page = if self.target.is_some() {
            column()
                .items_center()
                .justify_center()
                .flex_1()
                .child(caption(c, "正在加载偏好…"))
        } else {
            let content_width = width - px(if compact { 80. } else { 260. });
            let body = match self.page {
                Page::Overview => self.overview(window, cx),
                Page::Environment => self.environment(window, cx),
                Page::Channels => self.channels(content_width, window, cx),
                Page::Plugins => {
                    // 用整个插件页界定可见字段；没有设置而回落到渠道时也要销毁旧编辑器。
                    self.fields.visible.clear();
                    let page = self.plugin_page(content_width, window, cx);
                    self.fields.finish(window, cx);
                    page
                }
            };
            self.scroll_body(body, compact)
        };
        self.finish_cards(window, cx);
        column()
            .size_full()
            .gap_0()
            .bg(c.bg)
            .text_color(c.text)
            .text_size(px(13.5))
            .line_height(px(20.))
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                if this.recording {
                    this.record_key(e, w, cx);
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "escape" && this.plugins.selected.is_some() {
                    this.back(w, cx);
                    cx.stop_propagation();
                }
            }))
            .child(self.banners(cx))
            .child(
                row()
                    .flex_1()
                    .min_h_0()
                    .gap_0()
                    .child(self.nav(compact, cx))
                    .child(
                        div()
                            .h_full()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .bg(c.bg)
                            .child(
                                row()
                                    .size_full()
                                    .gap_0()
                                    .opacity(self.transition.value)
                                    .relative()
                                    .left(px(self.slide * 6. * (1. - self.transition.value)))
                                    .child(page),
                            ),
                    ),
            )
            .when_some(self.undo.clone(), |root, (id, name)| {
                root.child(
                    row()
                        .h(px(48. * self.undo_motion.value))
                        .overflow_hidden()
                        .opacity(self.undo_motion.value)
                        .bg(c.elevated)
                        .px(px(16.))
                        .child(div().flex_1().child(format!("已移除「{name}」")))
                        .child(self.action(key(("undo", id)), "撤销", Command::Undo(id), cx)),
                )
            })
    }
}
