use super::{Library, Screen, Tab};
use crate::preferences::{
    Colors, Command, Panel, button, caption, card, column, heading, key, row,
    shell::{Page, focus_target, icon},
    theme::grid,
};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
    tooltip::Tooltip,
};
use island_core::{
    prefs::store::{Action, Item, Source, Status},
    view::SymbolId,
};
use std::{path::PathBuf, sync::Arc};

mod detail;

fn downloads(count: u64, short: bool) -> String {
    if short && count >= 10_000 {
        return format!("{:.1}万", count as f64 / 10_000.);
    }
    let digits = count.to_string();
    let mut result = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i != 0 && (digits.len() - i).is_multiple_of(3) {
            result.push(',');
        }
        result.push(digit);
    }
    result
}

fn download_label(item: &Item, short: bool) -> Option<String> {
    let count = downloads(item.downloads?, short);
    Some(if item.source.is_empty() {
        format!("{count} 次下载")
    } else {
        format!("{count} 次下载（{}）", item.source)
    })
}

fn sources(item: &Item) -> String {
    item.sources
        .iter()
        .map(|s| s.name.as_str())
        .collect::<Vec<_>>()
        .join("、")
}

fn version(c: Colors, item: &Item) -> Div {
    let updated = item
        .installed
        .as_ref()
        .filter(|v| item.status != Status::Installed && *v != &item.version);
    if let Some(old) = updated {
        row()
            .gap(px(4.))
            .child(caption(c, format!("{old} →")))
            .child(caption(c, item.version.clone()).text_color(c.accent))
    } else {
        caption(c, format!("v{}", item.version))
    }
    .flex_shrink_0()
}

fn badge(c: Colors, text: impl Into<SharedString>) -> Div {
    row()
        .h(px(20.))
        .max_w(px(112.))
        .px(px(6.))
        .rounded(px(4.))
        .bg(c.elevated)
        .border_1()
        .border_color(c.line)
        .text_size(px(11.))
        .line_height(px(14.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(c.secondary)
        .child(div().min_w_0().truncate().child(text.into()))
}

fn tags(c: Colors, item: &Item, detail: bool) -> Option<Div> {
    let tags = item
        .tags
        .iter()
        .filter(|tag| !tag.is_empty() && !tag.eq_ignore_ascii_case("island"));
    let count = tags.clone().count();
    if count == 0 {
        return None;
    }
    Some(
        row()
            .gap(px(6.))
            .when(detail, |r| r.flex_wrap())
            .children(
                tags.take(if detail { count } else { 3 })
                    .map(|t| badge(c, t.clone())),
            )
            .when(!detail && count > 3, |r| {
                r.child(badge(c, format!("+{}", count - 3)).flex_shrink_0())
            }),
    )
}

fn numbers() -> FontFeatures {
    static FEATURES: std::sync::LazyLock<FontFeatures> =
        std::sync::LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".into(), 1)])));
    FEATURES.clone()
}

impl Panel {
    pub(in crate::preferences) fn open_store(&mut self, id: String, cx: &mut Context<Self>) {
        if self.plugins.selected.is_some() && matches!(self.plugins.screen, Screen::Detail { .. }) {
            self.back_from_detail(cx);
            return;
        }
        self.request_detail(Action::Detail(id.clone()), Some(id), cx);
    }

    fn request_detail(&mut self, action: Action, id: Option<String>, cx: &mut Context<Self>) {
        let from_settings = self
            .plugins
            .selected
            .as_ref()
            .map(|_| self.plugins.tab.clone());
        if !self.set_selection(None, cx) {
            return;
        }
        if let Some(request) = self.submit_store(action, cx) {
            self.plugins.screen = Screen::Detail {
                id,
                from_settings,
                pending: Some(request),
            };
            self.plugins.screenshot = 0;
            self.plugins.thumbnails = ScrollHandle::new();
        }
        self.plugin_entry(Tab::First, cx);
    }

    pub(in crate::preferences) fn store_refreshed(
        &mut self,
        through: u64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_source_form(through, w, cx);
        if self
            .plugins
            .uninstall
            .as_ref()
            .is_some_and(|r| r.ready(through, &self.snapshot))
        {
            self.plugins.uninstall = None;
            if self.plugins.is_list()
                && let Some(error) = &self.snapshot.store.error
            {
                self.error = Some(error.clone());
            }
        }
        if self
            .plugins
            .more
            .as_ref()
            .is_some_and(|request| request.ready(through, &self.snapshot))
        {
            self.plugins.more = None;
            self.plugins
                .more_error
                .clone_from(&self.snapshot.store.error);
        }
        let Screen::Detail { id, pending, .. } = &self.plugins.screen else {
            return;
        };
        let catalog = &self.snapshot.store;
        let Some(request) = pending else {
            // 卸载成功或来源移除后，后台会清除已展示的详情；不要把它误作仍在加载。
            if catalog.detail.is_none() {
                if self.plugins.selected.is_some() {
                    self.plugins.screen = Screen::List;
                } else {
                    self.back_from_detail(cx);
                }
            }
            return;
        };
        if !request.ready(through, &self.snapshot) {
            return;
        }
        // 迟到的上次详情不提供操作入口，导入也必须等到后台验签成功。
        if let Some(error) = &self.snapshot.error {
            self.error = Some(error.to_string());
            self.back_from_detail(cx);
        } else if let Some(item) = catalog
            .detail
            .as_ref()
            .filter(|i| id.as_ref().is_none_or(|id| *id == i.id))
        {
            if let Screen::Detail { pending, .. } = &mut self.plugins.screen {
                *pending = None;
            }
            if item
                .screenshots
                .first()
                .is_some_and(|s| s.image.is_none() && !s.failed)
            {
                self.send(Command::Store(Action::Screenshot(0)), cx);
            }
        } else {
            self.error = Some(
                catalog
                    .error
                    .clone()
                    .unwrap_or_else(|| "插件详情已失效，请重新打开".into()),
            );
            self.back_from_detail(cx);
        }
    }

    pub(super) fn import_file(&mut self, cx: &mut Context<Self>) {
        // GPUI 的 PathPromptOptions 不支持扩展名筛选。系统选择器独占 STA，不阻塞窗口或偏好服务。
        let (tx, rx) = async_channel::bounded(1);
        // SAFETY: 只取当前 UI 线程的活动窗口，作为本次文件选择器的所有者。
        let owner =
            unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() }.0 as isize;
        if let Err(error) = std::thread::Builder::new()
            .name("Island import".into())
            .spawn(move || {
                let _ = tx.try_send(pick_package(owner));
            })
        {
            self.error = Some(error.to_string());
            cx.notify();
            return;
        }
        self.plugins.choosing_file = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = rx.recv().await;
            let _ = this.update(cx, |p, cx| {
                p.plugins.choosing_file = false;
                cx.notify();
                if p.page != Page::Plugins
                    || !p.plugins.is_list()
                    || p.plugins.view != Library::Installed
                {
                    return;
                }
                match result {
                    Ok(Ok(Some(path))) => p.import_package(path, cx),
                    Ok(Ok(None)) => {}
                    _ => p.error = Some("无法打开插件包选择器".into()),
                }
            });
        })
        .detach();
    }

    pub(in crate::preferences) fn import_package(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("island"))
        {
            self.request_detail(Action::Import(path), None, cx);
        } else {
            self.error = Some("请选择 .island 插件包".into());
            cx.notify();
        }
    }

    pub(in crate::preferences) fn showing_store_grid(&self) -> bool {
        self.page == Page::Plugins
            && self.plugins.is_list()
            && self.plugins.view != Library::Installed
    }

    pub(in crate::preferences) fn visible_items(
        &mut self,
        items: Vec<(String, u64)>,
        cx: &mut Context<Self>,
    ) {
        // 切换来源或版本时，同一批 ID 可能已对应不同的图标。
        if items != self.plugins.visible {
            let ids = items.iter().map(|(id, _)| id.clone()).collect();
            self.plugins.visible = items;
            self.send(Command::Store(Action::Visible(ids)), cx);
        }
    }

    fn source_filter(
        &self,
        selected: Option<&Source>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let store = self.snapshot.store.clone();
        let name = selected.map_or("全部启用源", |s| s.name.as_str());
        let filter = selected.map(|s| s.url.clone());
        let label = format!("来源：{name}");
        let panel = cx.weak_entity();
        focus_target(Button::new("store-filter"))
            .h(px(32.))
            .max_w(px(200.))
            .accessibility_label(label.clone())
            .child(div().min_w_0().truncate().child(label))
            .child(icon("\u{e70d}").text_size(px(12.)))
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                let choices = std::iter::once(("全部启用源", None)).chain(
                    store
                        .sources
                        .iter()
                        .filter(|s| s.enabled)
                        .map(|s| (s.name.as_str(), Some(s.url.clone()))),
                );
                for (name, url) in choices {
                    let view = panel.clone();
                    menu = menu.item(
                        PopupMenuItem::new(name.to_owned())
                            .checked(url == filter)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |p, cx| {
                                    p.plugins.library().set_offset(Point::default());
                                    p.plugins.more_error = None;
                                    p.send(Command::Store(Action::Filter(url.clone())), cx);
                                });
                            }),
                    );
                }
                menu
            })
    }

    pub(super) fn store_list(
        &mut self,
        mut page: Div,
        toolbar: Div,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = self.colors;
        let catalog = &self.snapshot.store;
        let discover = self.plugins.view == Library::Discover;
        let selected = catalog
            .sources
            .iter()
            .find(|s| s.enabled && Some(&s.url) == catalog.filter.as_ref());
        let reload = |p: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
            p.plugins.more_error = None;
            p.send(Command::Store(Action::Refresh), cx);
        };
        let refresh = focus_target(Button::new("refresh-store"))
            .h(px(32.))
            .disabled(catalog.busy)
            .when(discover, |b| {
                b.w(px(32.))
                    .p_0()
                    .accessibility_label("刷新列表")
                    .tooltip("刷新列表")
                    .child(icon("\u{e72c}"))
            })
            .when(!discover, |b| b.label("检查更新"))
            .on_click(cx.listener(reload));
        page = page.font_features(numbers()).child(
            toolbar
                .child(self.source_filter(selected, cx))
                .child(refresh),
        );
        let offline: Vec<_> = catalog
            .sources
            .iter()
            .filter(|s| {
                s.enabled
                    && selected.is_none_or(|f| f.url == s.url)
                    && catalog.offline.contains_key(&s.url)
            })
            .map(|s| s.name.as_str())
            .collect();
        if !offline.is_empty() {
            page = page.child(
                row()
                    .child(icon("\u{e7ba}").text_color(c.warning))
                    .child(
                        caption(c, format!("来源离线：{}", offline.join("、")))
                            .text_color(c.warning)
                            .flex_1(),
                    )
                    .child(
                        button("retry-store", "重试")
                            .disabled(catalog.busy)
                            .on_click(cx.listener(reload)),
                    ),
            );
        }
        let more_error = catalog
            .error
            .as_ref()
            .filter(|e| Some(*e) == self.plugins.more_error.as_ref());
        if let Some(error) = &catalog.error
            && more_error.is_none()
        {
            page = page.child(caption(c, error.clone()).text_color(c.danger));
        }
        for error in &catalog.check_errors {
            page = page.child(caption(c, error.clone()).text_color(c.warning));
        }
        let query = self.plugins.query(cx);
        let mut grid = grid(width, 280.);
        let mut ids = Vec::new();
        let mut add = |item: &Item| {
            ids.push((item.id.clone(), key(&item.ticket)));
            grid.extend([self.store_card(item, cx).into_any_element()]);
        };
        if discover {
            catalog.items.iter().for_each(&mut add);
        } else {
            self.updates(&query).for_each(&mut add);
        }
        if ids.is_empty() && !(discover && (catalog.more || more_error.is_some())) {
            let mut empty = card(c);
            if catalog.busy {
                empty = empty.child(caption(c, "正在加载插件…"));
            } else if !catalog.sources.iter().any(|s| s.enabled) {
                empty = empty
                    .child(caption(c, "尚未启用任何插件源"))
                    .child(self.manage_sources("empty-manage", cx).self_start());
            } else if !offline.is_empty() || !catalog.check_errors.is_empty() {
                empty = empty.child(caption(c, "暂无可用的缓存结果"));
            } else if !discover && query.is_empty() {
                empty = empty.child(caption(c, "所有已安装插件均已是最新版本"));
            } else {
                empty = empty.child(caption(c, "未找到匹配插件"));
            }
            self.visible_items(Vec::new(), cx);
            return page.child(empty);
        }
        let panel = cx.weak_entity();
        page = page.child(grid.on_children_prepainted(move |bounds, w, cx| {
            let mask = w.content_mask().bounds;
            let visible = bounds
                .iter()
                .zip(&ids)
                .filter(|(b, _)| w.is_visible() && b.intersects(&mask))
                .map(|(_, id)| id.clone())
                .collect();
            let _ = panel.update(cx, |p, cx| p.visible_items(visible, cx));
        }));
        if discover {
            let loading = self.plugins.more.is_some();
            let footer = row().justify_center().flex_wrap();
            page = page.child(if catalog.more || loading || more_error.is_some() {
                let label = if loading {
                    "加载中…"
                } else if more_error.is_some() {
                    "重试"
                } else {
                    "加载更多"
                };
                footer
                    .when_some(more_error, |r, e| {
                        r.child(caption(c, e.clone()).text_color(c.danger))
                    })
                    .child(
                        button("store-more", label)
                            .min_w(px(140.))
                            .disabled(loading || catalog.busy)
                            .loading(loading && !self.reduced)
                            .on_click(cx.listener(|p, _, _, cx| {
                                p.plugins.more = p.submit_store(Action::More, cx);
                            })),
                    )
            } else {
                footer.child(caption(c, "已显示全部插件"))
            });
        }
        page
    }

    fn store_icon(&self, item: &Item, detail: bool) -> Div {
        let c = self.colors;
        let frame = row()
            .justify_center()
            .flex_shrink_0()
            .overflow_hidden()
            .size(px(if detail { 48. } else { 36. }))
            .rounded(px(if detail { 10. } else { 8. }))
            .bg(c.elevated)
            .border_1()
            .border_color(c.line);
        if let Some(image) = item.image.as_ref().and_then(|i| self.plugins.images.get(i)) {
            return frame.child(
                img(image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            );
        }
        let glyph = item
            .icon
            .as_deref()
            .and_then(SymbolId::parse)
            .map_or('\u{e74c}', SymbolId::glyph);
        let size = px(if detail { 24. } else { 20. });
        frame.child(icon(glyph.to_string()).text_size(size).line_height(size))
    }

    fn store_action(&self, item: &Item, local: bool, cx: &Context<Self>) -> Div {
        let id = key(("store-action", &item.id));
        let control = |label: &'static str| button(id, label).min_w(px(68.)).flex_shrink_0();
        let locked = self.snapshot.config_error.is_some();
        let action = match item.status {
            Status::Install | Status::Update => {
                let label = match (item.error.is_some(), local, item.status == Status::Update) {
                    (true, ..) => "重试",
                    (_, true, true) => "更新为此包",
                    (_, true, false) => "安装此包",
                    (_, false, true) => "更新",
                    _ => "安装",
                };
                let ticket = item.ticket.clone();
                control(label)
                    .when(item.error.is_none(), |b| b.primary())
                    .disabled(locked || ticket.is_empty())
                    .accessibility_label(format!("{label} {}", item.name))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send(Command::Store(Action::Install(ticket.clone())), cx)
                    }))
            }
            // 静态副文不占据卡体的独立命中区，也不使用禁用控件的低对比度文字。
            Status::Installed => return caption(self.colors, "已安装"),
            Status::Incompatible => return caption(self.colors, "不兼容"),
            Status::Busy => control(if item.installed.is_some() {
                "更新中…"
            } else {
                "安装中…"
            })
            .loading(!self.reduced)
            .disabled(true),
            Status::Conflict => {
                let plugin = item.id.clone();
                self.list_button(id, move |p, _, cx| p.open_store(plugin.clone(), cx), cx)
                    .label("选择来源")
                    .child(icon("\u{e7ba}").text_color(self.colors.warning))
                    .accessibility_label(format!("为{}选择来源", item.name))
            }
        };
        div().block_mouse_except_scroll().child(action)
    }

    fn store_card(&self, item: &Item, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let id = item.id.clone();
        let link = self
            .list_button(
                key(("store-card", &id)),
                move |p, _, cx| p.open_store(id.clone(), cx),
                cx,
            )
            .absolute()
            .inset_0()
            .size_full()
            .rounded(px(8.))
            .ghost()
            .p_0()
            .accessibility_label(format!(
                "{}，版本 {}，{}，{}",
                item.name,
                item.version,
                item.description.as_deref().unwrap_or_default(),
                download_label(item, false).unwrap_or_else(|| item.source.clone())
            ));
        let identity = row()
            .gap(px(10.))
            .child(self.store_icon(item, false))
            .child(
                column()
                    .flex_1()
                    .gap_0()
                    .child(heading(item.name.clone()).min_w_0().truncate())
                    .child(
                        row()
                            .gap(px(4.))
                            .when_some(
                                item.author.as_ref().filter(|s| !s.is_empty()),
                                |r, author| {
                                    r.child(caption(c, author.clone()).min_w_0().truncate())
                                        .when(!item.version.is_empty(), |r| {
                                            r.child(caption(c, "·"))
                                        })
                                },
                            )
                            .when(!item.version.is_empty(), |r| r.child(version(c, item))),
                    ),
            );
        let meta = |kind, text: String, tooltip: String| {
            caption(c, text)
                .id(key((kind, &item.id)))
                .truncate()
                .tooltip(move |w, cx| Tooltip::new(tooltip.clone()).build(w, cx))
        };
        let mut info = column().gap(px(2.)).min_w(px(120.)).flex_1();
        if let (Some(label), Some(full)) = (download_label(item, true), download_label(item, false))
        {
            info = info.child(meta("downloads", label, full));
        }
        if item.sources.len() > 1 || item.downloads.is_none() && !item.source.is_empty() {
            let label = if item.sources.len() > 1 {
                format!("可用来源：{}", sources(item))
            } else {
                format!("来源：{}", item.source)
            };
            info = info.child(meta("sources", label.clone(), label));
        }
        card(c)
            .relative()
            .child(link)
            .child(identity)
            .child(
                column()
                    .flex_grow(1.)
                    .when_some(item.description.clone(), |d, text| {
                        d.child(caption(c, text).line_clamp(2).text_ellipsis())
                    })
                    .children(tags(c, item, false)),
            )
            .when_some(item.error.clone(), |d, text| {
                d.child(
                    caption(c, text).text_color(if item.status == Status::Incompatible {
                        c.warning
                    } else {
                        c.danger
                    }),
                )
            })
            .child(
                row()
                    .min_h(px(32.))
                    .flex_wrap()
                    .justify_between()
                    .child(info)
                    .child(self.store_action(item, false, cx)),
            )
    }
}

fn pick_package(owner: isize) -> windows::core::Result<Option<PathBuf>> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows::{
        Win32::{
            Foundation::{ERROR_CANCELLED, HWND},
            System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
            UI::Shell::{
                Common::COMDLG_FILTERSPEC, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
                FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
            },
        },
        core::w,
    };
    let _apartment = crate::native::Apartment::init()?;
    // SAFETY: 选择器和结果仅在当前 STA 使用；筛选串为静态宽字符串，路径复制后释放 COM 分配。
    unsafe {
        let picker: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        picker.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("Island 插件包"),
            pszSpec: w!("*.island"),
        }])?;
        picker.SetOptions(FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR)?;
        picker.SetTitle(w!("导入 .island 插件包"))?;
        if let Err(e) = picker.Show(Some(HWND(owner as _))) {
            if e.code() == ERROR_CANCELLED.to_hresult() {
                return Ok(None);
            }
            return Err(e);
        }
        let path = picker.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let file = OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.0.cast()));
        Ok(Some(file.into()))
    }
}
