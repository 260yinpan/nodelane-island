use super::{EntryFocus, Pending, Screen, Tab};
use crate::preferences::{
    Command, Panel, button, caption, card, column, key, row,
    shell::{RevealFocus, focus_target, icon},
    theme::mono,
    title,
};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    switch::Switch,
};
use island_core::prefs::store::{Action, Source};

pub(super) enum Inline {
    Edit {
        previous: Option<String>,
        name: Entity<InputState>,
        url: Entity<InputState>,
        saving: Option<Pending>,
        error: Option<String>,
    },
    Remove(String),
    Uninstall(String),
}

impl Panel {
    pub(super) fn manage_sources(&self, id: &'static str, cx: &Context<Self>) -> Button {
        let store = &self.snapshot.store;
        let offline = store
            .sources
            .iter()
            .any(|s| s.enabled && store.offline.contains_key(&s.url));
        self.list_button(
            key(id),
            |p, _, cx| {
                p.plugins.screen = Screen::Sources;
                p.plugin_entry(Tab::First, cx);
            },
            cx,
        )
        .label("管理源")
        .when(offline, |b| {
            b.accessibility_label("管理源，有来源离线")
                .child(icon("\u{e7ba}").text_color(self.colors.warning))
        })
    }

    fn edit_source(&mut self, source: Option<&Source>, w: &mut Window, cx: &mut Context<Self>) {
        let mut field = |value: &str, hint| {
            let input = cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder(hint)
                    .default_value(value.to_owned())
            });
            cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            input
        };
        let name = field(source.map_or("", |s| &s.name), "来源名称");
        let url = field(source.map_or("", |s| &s.url), "https://…/v3/index.json");
        let focus = name.focus_handle(cx);
        self.plugins.inline = Some(Inline::Edit {
            previous: source.map(|s| s.url.clone()),
            name,
            url,
            saving: None,
            error: None,
        });
        focus.focus(w, cx);
        RevealFocus::default().after_layout(focus, w);
        cx.notify();
    }

    fn save_source(&mut self, cx: &mut Context<Self>) {
        let Some(Inline::Edit {
            previous,
            name,
            url,
            saving,
            ..
        }) = &self.plugins.inline
        else {
            return;
        };
        if self.snapshot.config_error.is_some()
            || saving.is_some()
            || name.read(cx).is_composing()
            || url.read(cx).is_composing()
        {
            return;
        }
        let current = self
            .snapshot
            .store
            .sources
            .iter()
            .find(|s| Some(&s.url) == previous.as_ref());
        let source = Source {
            name: name.read(cx).value().trim().to_owned(),
            url: url.read(cx).value().trim().to_owned(),
            enabled: current.is_none_or(|s| s.enabled),
        };
        // 规范化、去重和连接测试由后台一次完成，失败时保留原表单供修改。
        let action = Action::SaveSource {
            previous: previous.clone(),
            source,
        };
        let request = self.submit_store(action, cx);
        if let Some(Inline::Edit { saving, error, .. }) = &mut self.plugins.inline {
            *saving = request;
            *error = None;
        }
    }

    pub(super) fn refresh_source_form(
        &mut self,
        through: u64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = &self.snapshot.store;
        match &mut self.plugins.inline {
            Some(Inline::Edit {
                previous,
                saving,
                error,
                name,
                ..
            }) => {
                let Some(request) = saving.as_ref().filter(|r| r.ready(through, &self.snapshot))
                else {
                    return;
                };
                // 地址由后台规范化；只认实际新增或替换的来源，其他源离线不代表保存失败。
                let name = name.read(cx).value();
                let saved = store.sources.iter().any(|s| {
                    s.name == name.trim()
                        && (!request.before.sources.contains(s)
                            || previous.as_ref() == Some(&s.url) && store.error.is_none())
                });
                if saved && self.snapshot.error.is_none() {
                    self.cancel_inline(w, cx);
                } else if self.snapshot.error.is_some() || store.error.is_some() {
                    *saving = None;
                    error.clone_from(&store.error);
                }
            }
            Some(Inline::Uninstall(id)) if !store.managed.contains(id) => self.cancel_inline(w, cx),
            Some(Inline::Remove(url)) if !store.sources.iter().any(|s| s.url == *url) => {
                self.cancel_inline(w, cx)
            }
            _ => {}
        }
    }

    pub(super) fn cancel_inline(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(Inline::Edit { name, url, .. }) = &self.plugins.inline
            && (name.read(cx).is_composing() || url.read(cx).is_composing())
        {
            return;
        }
        self.plugins.inline = None;
        self.plugins.back.focus(w, cx);
        RevealFocus::default().after_layout(self.plugins.back.clone(), w);
        cx.notify();
    }

    fn cancel_button(&self, cx: &Context<Self>) -> Button {
        button("cancel-inline", "取消")
            .ghost()
            .track_focus(&self.plugins.cancel)
            .on_click(cx.listener(|p, _, w, cx| p.cancel_inline(w, cx)))
    }

    fn source_editor(&self, cx: &Context<Self>) -> Div {
        let Some(Inline::Edit {
            previous,
            name,
            url,
            saving,
            error,
        }) = &self.plugins.inline
        else {
            return div();
        };
        let c = self.colors;
        let busy = saving.is_some();
        let locked = busy || self.snapshot.config_error.is_some();
        let address = url.read(cx).value();
        let empty = name.read(cx).value().trim().is_empty() || address.trim().is_empty();
        let changed = previous.as_ref().is_some_and(|old| old != address.trim());
        let label = if busy {
            "正在测试…"
        } else {
            "测试并保存"
        };
        card(c)
            .child("名称")
            .child(focus_target(div()).child(Input::new(name).aria_label("名称").disabled(locked)))
            .child("索引地址")
            .child(focus_target(div()).child(mono(
                Input::new(url).aria_label("索引地址").disabled(locked),
            )))
            .child(caption(
                c,
                "支持 HTTPS 或本地回环 HTTP，连接测试通过后保存。",
            ))
            .when(changed, |d| {
                d.child(caption(c, "修改地址将替换此源。已安装的插件保留。").text_color(c.warning))
            })
            .when_some(error.as_ref(), |d, e| {
                d.child(caption(c, e.clone()).text_color(c.danger))
            })
            .child(
                row()
                    .child(
                        button("save-source", label)
                            .primary()
                            .disabled(locked || empty)
                            .loading(busy && !self.reduced)
                            .on_click(cx.listener(|p, _, _, cx| p.save_source(cx))),
                    )
                    .child(self.cancel_button(cx).disabled(busy)),
            )
    }

    pub(super) fn confirm_uninstall(&mut self, id: String, cx: &mut Context<Self>) {
        self.plugins.inline = Some(Inline::Uninstall(id));
        self.plugins.entry = Some(EntryFocus::Cancel);
        cx.notify();
    }

    fn confirmation(&self, label: &'static str, action: Action, cx: &Context<Self>) -> Div {
        row()
            .child(
                button("confirm-remove", label)
                    .danger()
                    .disabled(self.snapshot.config_error.is_some())
                    .on_click(cx.listener(move |p, _, w, cx| {
                        if p.snapshot.config_error.is_some() {
                            return;
                        }
                        if matches!(action, Action::Uninstall(_)) && p.plugins.selected.is_some() {
                            // 先退出设置会话；卸载失败时仍要在返回的已安装列表给出原因。
                            let Some(request) = p.submit_store(action.clone(), cx) else {
                                return;
                            };
                            p.plugins.uninstall = Some(request);
                            p.back_from_detail(cx);
                        } else {
                            p.cancel_inline(w, cx);
                            p.send(Command::Store(action.clone()), cx);
                        }
                    })),
            )
            .child(self.cancel_button(cx))
    }

    pub(super) fn uninstall_prompt(&self, id: &str, name: &str, cx: &Context<Self>) -> Option<Div> {
        if !matches!(&self.plugins.inline, Some(Inline::Uninstall(plugin)) if plugin == id) {
            return None;
        }
        Some(
            card(self.colors)
                .child(format!("确定卸载「{name}」？"))
                .child(caption(
                    self.colors,
                    "将停止运行并移除安装包，保留设置、渠道策略和停放位置。",
                ))
                .child(self.confirmation("确认卸载", Action::Uninstall(id.to_owned()), cx)),
        )
    }

    pub(super) fn sources(&self, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let locked = self.snapshot.config_error.is_some();
        let editing = matches!(self.plugins.inline, Some(Inline::Edit { .. }));
        let mut page = column()
            .gap(px(20.))
            .child(self.back_button(cx))
            .child(
                row().justify_between().child(title("管理源")).child(
                    button("add-source", "添加源")
                        .primary()
                        .disabled(locked || editing)
                        .on_click(cx.listener(|p, _, w, cx| p.edit_source(None, w, cx))),
                ),
            )
            .child(caption(c, "添加即信任。调整来源不影响已安装插件。"));
        if !editing && let Some(error) = &self.snapshot.store.error {
            page = page.child(caption(c, error.clone()).text_color(c.warning));
        }
        let mut list = column().gap(px(12.));
        if matches!(
            self.plugins.inline,
            Some(Inline::Edit { previous: None, .. })
        ) {
            list = list.child(self.source_editor(cx));
        }
        if self.snapshot.store.sources.is_empty() && !editing {
            list = list.child(card(c).child(caption(
                c,
                "暂无插件源，添加 NuGet V3 索引地址后可在「发现」浏览插件。",
            )));
        }
        for source in &self.snapshot.store.sources {
            if matches!(&self.plugins.inline, Some(Inline::Edit { previous: Some(url), .. }) if url == &source.url)
            {
                list = list.child(self.source_editor(cx));
                continue;
            }
            let id = key(&source.url);
            let url = source.url.clone();
            let mut entry = card(c)
                .child(
                    focus_target(row())
                        .justify_between()
                        .child(
                            div()
                                .flex_1()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(source.name.clone()),
                        )
                        .child(
                            Switch::new(("enable-source", id))
                                .checked(source.enabled)
                                .disabled(locked)
                                .accessibility_label(format!("启用{}", source.name))
                                .on_change(cx.listener(move |p, enabled: &bool, _, cx| {
                                    p.send(
                                        Command::Store(Action::EnableSource(url.clone(), *enabled)),
                                        cx,
                                    );
                                })),
                        ),
                )
                .child(mono(caption(c, source.url.clone())))
                .when_some(
                    self.snapshot
                        .store
                        .offline
                        .get(&source.url)
                        .filter(|_| source.enabled),
                    |d, message| d.child(caption(c, message.clone()).text_color(c.warning)),
                );
            if matches!(&self.plugins.inline, Some(Inline::Remove(url)) if url == &source.url) {
                entry = entry
                    .child("移除后将不再从此源发现和下载插件。已安装的插件保留。")
                    .child(self.confirmation(
                        "确认移除",
                        Action::RemoveSource(source.url.clone()),
                        cx,
                    ));
            } else {
                let url = source.url.clone();
                let source = source.clone();
                entry = entry.child(
                    row()
                        .child(
                            button(("edit-source", id), "编辑")
                                .disabled(locked || editing)
                                .on_click(cx.listener(move |p, _, w, cx| {
                                    p.edit_source(Some(&source), w, cx)
                                })),
                        )
                        .child(
                            button(("remove-source", id), "移除")
                                .danger()
                                .outline()
                                .disabled(locked || editing)
                                .on_click(cx.listener(move |p, _, _, cx| {
                                    p.plugins.inline = Some(Inline::Remove(url.clone()));
                                    p.plugins.entry = Some(EntryFocus::Cancel);
                                    cx.notify();
                                })),
                        ),
                );
            }
            list = list.child(entry);
        }
        page.child(list)
    }
}
