mod sources;
mod store;

use super::{
    Panel, Snapshot, button, caption, card,
    channels::{ActivityState, activity_state},
    column, heading, key, row,
    service::Images,
    shell::{Choices, Page, RevealFocus, focus_target, icon},
    title,
};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu, PopupMenuItem},
    switch::Switch,
};
use island_core::prefs::{
    PluginHealth, PluginIcon, PrefsActionEvent,
    store::{Action, Catalog, Item},
    window::{Command, Open, Plugin},
};
use sources::Inline;
use std::{
    path::{Component, Path},
    sync::Arc,
};

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Tab {
    First,
    Business(String),
    Channels,
    Diagnostics,
}

enum EntryFocus {
    Back,
    Library,
    Rejected,
    Cancel,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Library {
    #[default]
    Installed,
    Discover,
    Updates,
}

impl Library {
    const ALL: [Self; 3] = [Self::Installed, Self::Discover, Self::Updates];

    fn label(self) -> &'static str {
        match self {
            Self::Installed => "已安装",
            Self::Discover => "发现",
            Self::Updates => "可更新",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::Discover => "搜索名称、ID、作者或标签，按 Enter 搜索",
            _ => "搜索名称、ID 或作者",
        }
    }
}

#[derive(Default)]
enum Screen {
    #[default]
    List,
    Sources,
    Detail {
        // 本地导入在验签前没有可信 ID。
        id: Option<String>,
        from_settings: Option<Tab>,
        pending: Option<Pending>,
    },
}

struct List {
    search: Entity<InputState>,
    scroll: ScrollHandle,
}

// 服务的序号只确认命令已转交；商店在自己的线程异步发布新 Catalog。
struct Pending {
    serial: u64,
    before: Arc<Catalog>,
}

impl Pending {
    fn ready(&self, through: u64, snapshot: &Snapshot) -> bool {
        through >= self.serial
            && (snapshot.error.is_some()
                || !snapshot.store.busy && !Arc::ptr_eq(&self.before, &snapshot.store))
    }
}

pub(super) struct Plugins {
    pub selected: Option<Arc<str>>,
    pub pending: Option<u64>,
    view: Library,
    lists: [List; 3],
    discovered: bool,
    more: Option<Pending>,
    more_error: Option<String>,
    uninstall: Option<Pending>,
    screen: Screen,
    inline: Option<Inline>,
    cancel: FocusHandle,
    choosing_file: bool,
    visible: Vec<(String, u64)>,
    screenshot: usize,
    thumbnails: ScrollHandle,
    pub tabs: ScrollHandle,
    tab_layout: Option<u64>,
    origin: Option<(u64, FocusHandle)>,
    back: FocusHandle,
    rejected_focus: FocusHandle,
    entry: Option<EntryFocus>,
    tab: Tab,
    log: Entity<TextareaState>,
    pub images: Images,
    rejected: bool,
}

impl Plugins {
    pub fn new(window: &mut Window, cx: &mut Context<Panel>) -> Self {
        let lists = Library::ALL.map(|view| {
            let search = cx.new(|cx| InputState::new(window, cx).placeholder(view.placeholder()));
            cx.subscribe_in(&search, window, move |this, input, event, _, cx| {
                if this.page != Page::Plugins
                    || !this.plugins.is_list()
                    || this.plugins.view != view
                {
                    return;
                }
                match event {
                    InputEvent::Change if view != Library::Discover => {
                        this.plugins.library().set_offset(Point::default());
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } if !input.read(cx).is_composing() => {
                        this.plugins.origin = None;
                        this.search_plugins(cx);
                    }
                    _ => {}
                }
            })
            .detach();
            List {
                search,
                scroll: ScrollHandle::new(),
            }
        });
        Self {
            selected: None,
            pending: None,
            view: Library::Installed,
            lists,
            discovered: false,
            more: None,
            more_error: None,
            uninstall: None,
            screen: Screen::List,
            inline: None,
            choosing_file: false,
            visible: Vec::new(),
            screenshot: 0,
            thumbnails: ScrollHandle::new(),
            cancel: cx.focus_handle(),
            tabs: ScrollHandle::new(),
            tab_layout: None,
            origin: None,
            back: cx.focus_handle(),
            rejected_focus: cx.focus_handle(),
            entry: None,
            tab: Tab::First,
            rejected: false,
            images: Images::default(),
            log: cx.new(|cx| TextareaState::new(window, cx).placeholder("暂无日志")),
        }
    }

    pub fn showing_business(&self) -> bool {
        self.selected.is_some() && matches!(self.tab, Tab::First | Tab::Business(_))
    }

    pub fn reveal_rejected(&mut self) {
        self.view = Library::Installed;
        self.rejected = true;
        self.entry = Some(EntryFocus::Rejected);
    }

    pub fn is_list(&self) -> bool {
        self.selected.is_none() && matches!(self.screen, Screen::List)
    }

    pub fn library(&self) -> &ScrollHandle {
        &self.lists[self.view as usize].scroll
    }

    fn search(&self) -> &Entity<InputState> {
        &self.lists[self.view as usize].search
    }

    fn query(&self, cx: &App) -> String {
        self.search().read(cx).value().trim().to_lowercase()
    }
}

fn matches_query(name: &str, id: &str, author: Option<&str>, query: &str) -> bool {
    query.is_empty()
        || [name, id, author.unwrap_or_default()]
            .iter()
            .any(|s| s.to_lowercase().contains(query))
}

// 首份商店快照可能晚于插件列表，不能把缺少安装记录当作开发入口。
fn dev_source(snapshot: &Snapshot, path: &Path, id: Option<&str>) -> bool {
    let Some(root) = snapshot.dev_root.as_deref() else {
        return false;
    };
    !id.is_some_and(|id| snapshot.store.managed.contains(id))
        && root.is_absolute()
        && path.starts_with(root)
        && !path.components().any(|c| c == Component::ParentDir)
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lua"))
}

impl Panel {
    fn submit_store(&mut self, action: Action, cx: &mut Context<Self>) -> Option<Pending> {
        cx.notify();
        match self.service.send(Command::Store(action)) {
            Ok(serial) => Some(Pending {
                serial,
                before: self.snapshot.store.clone(),
            }),
            Err(error) => {
                self.error = Some(error.to_string());
                None
            }
        }
    }

    fn installed(&self, query: &str) -> impl Iterator<Item = &Plugin> {
        self.snapshot
            .plugins
            .iter()
            .filter(move |p| matches_query(&p.name, &p.id, p.author.as_deref(), query))
    }

    fn updates(&self, query: &str) -> impl Iterator<Item = &Item> {
        self.snapshot
            .store
            .updates
            .iter()
            .filter(move |p| matches_query(&p.name, &p.id, p.author.as_deref(), query))
    }

    pub fn switch_library(&mut self, view: Library, cx: &mut Context<Self>) {
        self.plugins.view = view;
        self.plugins.origin = None;
        if view == Library::Discover && !self.plugins.discovered {
            self.search_plugins(cx);
        }
        self.reset_scroll();
        cx.notify();
    }

    fn search_plugins(&mut self, cx: &mut Context<Self>) {
        match self.plugins.view {
            Library::Installed => {
                let id = self
                    .installed(&self.plugins.query(cx))
                    .next()
                    .map(|p| p.id.clone());
                if id.is_some() {
                    self.select_plugin(id, Tab::First, cx);
                }
            }
            Library::Discover => {
                self.plugins.discovered = true;
                self.plugins.more_error = None;
                self.plugins.library().set_offset(Point::default());
                let query = self.plugins.search().read(cx).value().trim().to_owned();
                self.send(Command::Store(Action::Discover(query)), cx);
            }
            Library::Updates => {
                let id = self
                    .updates(&self.plugins.query(cx))
                    .next()
                    .map(|p| p.id.clone());
                if let Some(id) = id {
                    self.open_store(id, cx);
                }
            }
        }
    }

    pub fn plugin_icon(&self, p: &Plugin) -> AnyElement {
        if let Some(image) = p.image.as_ref().and_then(|i| self.plugins.images.get(i)) {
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

    pub fn set_selection(&mut self, id: Option<Arc<str>>, cx: &mut Context<Self>) -> bool {
        if self.plugins.selected != id {
            // 快速返回再打开同一个插件时，旧快照的 ID 也相同，必须等到本次选择已处理。
            match self.service.send(Command::Select(id.clone())) {
                Ok(serial) => self.plugins.pending = id.as_ref().map(|_| serial),
                Err(error) => {
                    self.error = Some(error.to_string());
                    cx.notify();
                    return false;
                }
            }
            self.plugins.selected = id;
        }
        true
    }

    pub fn select_plugin(&mut self, id: Option<Arc<str>>, tab: Tab, cx: &mut Context<Self>) {
        if !self.set_selection(id.clone(), cx) {
            return;
        }
        self.close_store(cx);
        if id.is_some() {
            self.plugins.view = Library::Installed;
        }
        self.plugin_entry(tab, cx);
    }

    pub fn close_store(&mut self, cx: &mut Context<Self>) {
        if matches!(self.plugins.screen, Screen::Detail { .. }) {
            self.send(Command::Store(Action::CloseDetail), cx);
        }
        self.plugins.screen = Screen::List;
        self.plugins.inline = None;
    }

    fn plugin_entry(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.page = Page::Plugins;
        self.recording = false;
        self.cards.highlight = None;
        self.cards.reveal = false;
        self.plugins.tab = tab;
        self.plugins.tab_layout = None;
        self.plugins.inline = None;
        self.plugins.entry = Some(if self.plugins.is_list() {
            EntryFocus::Library
        } else {
            EntryFocus::Back
        });
        self.reset_scroll();
        cx.notify();
    }

    pub fn back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.plugins.inline.is_some() {
            self.cancel_inline(w, cx);
            return;
        } else if self.snapshot.config_error.is_some() {
            // 写保护也会拒绝 on_close；撤销选择即可释放会话，不能为退出草稿放开写入。
            self.discard_fields(w, cx);
        } else if self.plugins.showing_business()
            && self.plugins.pending.is_none()
            && let Some(session) = &self.snapshot.session
            && self.snapshot.detail.as_ref() == Some(&session.plugin)
            && self.plugins.selected.as_ref() == Some(&session.plugin)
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
            return;
        } else {
            self.commit_fields(w, cx);
        }
        self.back_from_detail(cx);
    }

    fn back_from_detail(&mut self, cx: &mut Context<Self>) {
        // 互跳只保留上一层详情；从商店打开设置时保留导入票据与当前截图。
        if let Screen::Detail {
            id, from_settings, ..
        } = &self.plugins.screen
        {
            if self.plugins.selected.is_some() {
                if self.set_selection(None, cx) {
                    self.plugin_entry(Tab::First, cx);
                }
                return;
            }
            if let (Some(id), Some(tab)) = (id, from_settings)
                && self.snapshot.store.managed.contains(id)
                && self.snapshot.plugins.iter().any(|p| &*p.id == id)
            {
                self.select_plugin(Some(Arc::from(id.as_str())), tab.clone(), cx);
                return;
            }
        }
        self.select_plugin(None, Tab::First, cx);
    }

    fn back_button(&self, cx: &Context<Self>) -> Button {
        let label = match &self.plugins.screen {
            Screen::Sources => "插件",
            Screen::Detail { from_settings, .. }
                if from_settings.is_some() || self.plugins.selected.is_some() =>
            {
                "返回"
            }
            _ => self.plugins.view.label(),
        };
        focus_target(Button::new("plugins-back"))
            .ghost()
            .self_start()
            .h(px(32.))
            .px(px(8.))
            .track_focus(&self.plugins.back)
            .accessibility_label(format!("返回，{label}"))
            .child(icon("\u{e72b}"))
            .child(label)
            .on_click(cx.listener(|this, _, w, cx| this.back(w, cx)))
    }

    fn enable(&self, p: &Plugin, cx: &Context<Self>) -> Switch {
        let id = p.id.clone();
        Switch::new(("enable-plugin", key(&id)))
            .checked(p.policy.enabled)
            .disabled(self.snapshot.config_error.is_some())
            .accessibility_label(format!("启用{}", p.name))
            .on_click(cx.listener(move |this, enabled: &bool, _, cx| {
                this.send(Command::Enable(id.clone(), *enabled), cx)
            }))
    }

    fn health(&self, p: &Plugin) -> Div {
        let c = self.colors;
        let (status, color) = self.status(p);
        if matches!(p.health, PluginHealth::Running | PluginHealth::Disabled) {
            row()
                .child(div().size(px(8.)).rounded_full().bg(color))
                .child(caption(c, status))
        } else {
            row()
                .gap(px(4.))
                .child(icon("\u{e7ba}").text_size(px(14.)).text_color(color))
                .child(caption(c, status).text_color(color))
        }
    }

    fn list_button(
        &self,
        id: u64,
        open: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> Button {
        let origin = self.plugins.origin.as_ref().filter(|(key, _)| *key == id);
        focus_target(Button::new(id))
            .h(px(32.))
            .when_some(origin, |b, (_, focus)| b.track_focus(focus))
            .on_click(cx.listener(move |this, event, w, cx| {
                // GPUI 按钮的鼠标按下不取焦点；返回时也要落在点过的入口，而非此前的输入框。
                let focus = match event {
                    ClickEvent::Keyboard(_) => w.focused(cx),
                    _ => None,
                }
                .unwrap_or_else(|| cx.focus_handle());
                this.plugins.origin = Some((id, focus));
                open(this, w, cx);
            }))
    }

    fn library_link(&self, p: &Plugin, tab: Tab, cx: &Context<Self>) -> Button {
        let id = p.id.clone();
        self.list_button(
            key(("plugin", &id, &tab)),
            move |this, _, cx| this.select_plugin(Some(id.clone()), tab.clone(), cx),
            cx,
        )
        .ghost()
        .p_0()
    }

    fn plugin_card(&self, p: &Plugin, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let issue = !matches!(p.health, PluginHealth::Running | PluginHealth::Disabled);
        let description = p.description.as_deref().unwrap_or(&p.id);
        let arrow = icon("\u{e76c}").text_size(px(12.)).text_color(c.secondary);
        let diagnostics = self
            .library_link(p, Tab::Diagnostics, cx)
            .h(px(24.))
            .accessibility_label(format!("{}，{}，查看诊断", p.name, self.status(p).0))
            .tooltip("查看诊断")
            .child(self.health(p))
            .when(issue, |b| {
                b.w_full().child(div().flex_1()).child(
                    row()
                        .gap(px(4.))
                        .child(caption(c, "查看诊断").text_color(c.text))
                        .child(icon("\u{e76c}").text_size(px(12.)).text_color(c.text)),
                )
            });
        // 整卡入口、开关和诊断是平级命中区域；后两者不嵌套在可激活按钮内。
        card(c)
            .relative()
            .min_h(px(132.))
            .child(
                self.library_link(p, Tab::First, cx)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .rounded(px(8.))
                    .accessibility_label(format!("打开{}，{description}", p.name)),
            )
            .child(
                row()
                    .min_h(px(32.))
                    .child(self.plugin_icon(p))
                    .child(heading(p.name.clone()).flex_1().min_w_0())
                    .child(
                        focus_target(div())
                            .block_mouse_except_scroll()
                            .child(self.enable(p, cx)),
                    ),
            )
            .child(caption(c, description.to_owned()).flex_grow(1.))
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .block_mouse_except_scroll()
                            .when(issue, |d| d.w_full())
                            .child(diagnostics),
                    )
                    .when(!issue, |r| r.child(arrow)),
            )
    }

    fn library(&mut self, width: Pixels, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let c = self.colors;
        let view = self.plugins.view;
        let store = &self.snapshot.store;
        let labels = [
            format!("已安装（{}）", self.snapshot.plugins.len()),
            "发现".to_owned(),
            if store.updates.is_empty() {
                "可更新".to_owned()
            } else {
                format!("可更新（{}）", store.updates.len())
            },
        ];
        let mut page = column()
            .gap(px(20.))
            .child(
                row()
                    .justify_between()
                    .child(title("插件"))
                    .child(self.manage_sources("manage", cx)),
            )
            .child(self.choices(
                Choices::Filters,
                labels.into_iter(),
                view as usize,
                |this, i, _, cx| this.switch_library(Library::ALL[i], cx),
                window,
                cx,
            ));
        let toolbar = row().flex_wrap().child(
            focus_target(div()).min_w(px(200.)).flex_1().child(
                Input::new(self.plugins.search())
                    .min_h(px(32.))
                    .bg(c.elevated)
                    .prefix(icon("\u{e721}"))
                    .cleanable(true)
                    .aria_label(view.placeholder()),
            ),
        );
        if view != Library::Installed {
            return self.store_list(page, toolbar, width, cx);
        }
        page = page.child(
            toolbar.child(
                self.list_button(key("import"), |this, _, cx| this.import_file(cx), cx)
                    .label("导入 .island…")
                    .disabled(self.plugins.choosing_file || self.snapshot.config_error.is_some()),
            ),
        );
        let query = self.plugins.query(cx);
        let mut grid = super::theme::grid(width, 252.);
        let mut any = false;
        for p in self.installed(&query) {
            any = true;
            grid = grid.child(self.plugin_card(p, cx));
        }
        page = page.child(if any {
            grid
        } else {
            card(c).child(caption(
                c,
                if query.is_empty() {
                    "暂无已安装插件"
                } else {
                    "未找到匹配插件"
                },
            ))
        });
        if !self.snapshot.rejected.is_empty() {
            page = page.child(
                button(
                    "rejected",
                    format!("未加载（{}）", self.snapshot.rejected.len()),
                )
                .ghost()
                .self_start()
                .track_focus(&self.plugins.rejected_focus)
                .child(icon(if self.plugins.rejected {
                    "\u{e70e}"
                } else {
                    "\u{e70d}"
                }))
                .aria_expanded(self.plugins.rejected)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.plugins.rejected = !this.plugins.rejected;
                    cx.notify();
                })),
            );
            if self.plugins.rejected {
                for (i, issue) in self.snapshot.rejected.iter().enumerate() {
                    if let PluginHealth::Unloaded { path, reason } = issue {
                        page = page.child(
                            card(c)
                                .child(super::theme::mono(caption(c, path.display().to_string())))
                                .child(caption(c, reason.to_string()).text_color(c.warning))
                                .when(dev_source(&self.snapshot, path, None), |d| {
                                    d.child(self.action(
                                        ("source", i),
                                        "打开源码",
                                        Command::Open(Open::Source(path.clone())),
                                        cx,
                                    ))
                                }),
                        );
                    }
                }
            }
        }
        page
    }

    fn more(&self, p: &Plugin, cx: &Context<Self>) -> impl IntoElement + use<> {
        let managed = self.snapshot.store.managed.contains(&*p.id);
        let mut actions = vec![("重载", Command::Reload(p.id.clone()))];
        if dev_source(&self.snapshot, &p.source, Some(&p.id)) {
            actions.push(("打开源码", Command::Open(Open::Source(p.source.clone()))));
        }
        if p.schema.is_empty() {
            actions.push(("编辑 config.toml", Command::Open(Open::Config)));
        }
        let id = p.id.clone();
        let locked = self.snapshot.config_error.is_some();
        let panel = cx.weak_entity();
        focus_target(Button::new(key(("more", &p.id, &p.source))))
            .size(px(32.))
            .p_0()
            .child(icon("\u{e712}"))
            .accessibility_label("更多操作")
            .tooltip("更多操作")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                for (label, command) in &actions {
                    let panel = panel.clone();
                    let command = command.clone();
                    menu = menu.item(PopupMenuItem::new(*label).on_click(move |_, _, cx| {
                        let _ = panel.update(cx, |p, cx| p.send(command.clone(), cx));
                    }));
                }
                if managed {
                    let plugin = id.clone();
                    let view = panel.clone();
                    menu = menu.item(PopupMenuItem::new("查看商店详情").on_click(
                        move |_, w, cx| {
                            let _ = view.update(cx, |p, cx| {
                                p.commit_fields(w, cx);
                                p.open_store(plugin.to_string(), cx);
                            });
                        },
                    ));
                    let view = panel.clone();
                    let plugin = id.clone();
                    menu = menu.item(
                        PopupMenuItem::new("卸载")
                            .danger()
                            .disabled(locked)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |p, cx| {
                                    p.confirm_uninstall(plugin.to_string(), cx)
                                });
                            }),
                    );
                }
                menu
            })
    }

    pub fn plugin_page(
        &mut self,
        width: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let snapshot = self.snapshot.clone();
        match self.plugins.entry.take() {
            Some(EntryFocus::Back) => self.plugins.back.focus(window, cx),
            Some(EntryFocus::Cancel) => {
                let focus = self.plugins.cancel.clone();
                focus.focus(window, cx);
                RevealFocus::default().after_layout(focus, window);
            }
            Some(EntryFocus::Rejected) if !snapshot.rejected.is_empty() => {
                let focus = self.plugins.rejected_focus.clone();
                focus.focus(window, cx);
                RevealFocus::section().after_layout(focus, window);
            }
            Some(EntryFocus::Library | EntryFocus::Rejected) => {
                let fallback = self.plugins.search().focus_handle(cx);
                let focus = self
                    .plugins
                    .origin
                    .as_ref()
                    .map_or_else(|| fallback.clone(), |(_, focus)| focus.clone());
                focus.focus(window, cx);
                window.on_next_frame(move |w, cx| {
                    if focus.is_focused(w) {
                        let target = if focus.is_rendered(w) {
                            focus
                        } else {
                            fallback
                        };
                        target.focus(w, cx);
                        target.dispatch_action(&RevealFocus::default(), w, cx);
                    }
                });
            }
            None => {}
        }
        let Some(id) = &self.plugins.selected else {
            return match self.plugins.screen {
                Screen::List => self.library(width, window, cx),
                Screen::Sources => self.sources(cx),
                Screen::Detail { .. } => self.store_detail(window, cx),
            };
        };
        let c = self.colors;
        let mut body = column().gap(px(20.)).child(self.back_button(cx));
        // 摘要不含真实设置、凭据状态或日志；在详情就绪前也不能提前请求渠道预览。
        let Some(p) = snapshot
            .plugins
            .iter()
            .find(|p| &p.id == id)
            .filter(|_| self.plugins.pending.is_none() && snapshot.detail.as_ref() == Some(id))
        else {
            return body.child(caption(c, "正在加载插件详情…"));
        };
        let managed = snapshot.store.managed.contains(&*p.id);
        let info = if dev_source(&snapshot, &p.source, Some(&p.id)) {
            format!("v{} · 开发模式", p.version)
        } else {
            format!("v{}", p.version)
        };
        let info = match &p.author {
            Some(author) => format!("{author} · {info}"),
            None => info,
        };
        body = body.child(
            column()
                .child(
                    focus_target(row())
                        .child(self.plugin_icon(p))
                        .child(title(p.name.clone()).min_w_0())
                        .child(self.health(p).flex_shrink_0())
                        .child(div().flex_1())
                        .child(self.enable(p, cx))
                        .child(self.more(p, cx)),
                )
                .when_some(p.description.clone(), |d, s| d.child(div().child(s)))
                .child(caption(c, info))
                .when(!p.health.running(), |d| {
                    d.child(caption(
                        c,
                        "可离线编辑已声明的设置和渠道。插件运行后才可使用动态偏好页、预览和试发。",
                    ))
                }),
        );
        if managed {
            if let Some(confirm) = self.uninstall_prompt(&p.id, &p.name, cx) {
                body = body.child(confirm);
            } else if let Some(update) = snapshot.store.updates.iter().find(|u| u.id == *p.id) {
                let plugin = p.id.clone();
                body = body.child(
                    row()
                        .justify_between()
                        .flex_wrap()
                        .child(caption(c, format!("{} → {}", p.version, update.version)))
                        .child(button("view-update", "查看商店详情 →").ghost().on_click(
                            cx.listener(move |p, _, w, cx| {
                                p.commit_fields(w, cx);
                                p.open_store(plugin.to_string(), cx);
                            }),
                        )),
                );
            }
        }
        let session = snapshot
            .session
            .as_ref()
            .filter(|s| s.plugin == p.id && p.health.running());
        let business = session
            .and_then(|s| s.page.as_deref())
            .filter(|page| !page.tabs.is_empty());
        let mounting = p.health.running()
            && p.dynamic_preferences
            && session.is_none_or(|s| s.page.is_none() && s.error.is_none());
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
        } else if mounting || !p.schema.is_empty() {
            // 动态页挂载期间保留首项，避免短暂选中渠道、请求预览后又跳回业务页。
            tabs.push((Tab::First, "设置".into()));
        }
        tabs.push((
            Tab::Channels,
            format!(
                "渠道与打扰（{}）",
                p.channels(self.cards.highlight.as_ref()).count()
            ),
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
            Tab::First if mounting => body = body.child(caption(c, "正在加载插件偏好页…")),
            Tab::First => body = body.child(self.settings(p, window, cx)),
            Tab::Channels => body = body.child(self.plugin_channels(p, window, cx)),
        }
        body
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
            PluginHealth::Fatal { error } => {
                banner = banner.child(caption(c, error.to_string())).child(
                    self.action("retry-fatal", "重新加载", Command::Reload(p.id.clone()), cx)
                        .self_start(),
                );
            }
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
                    this.reset_scroll();
                    this.plugins.back.focus(w, cx);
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
