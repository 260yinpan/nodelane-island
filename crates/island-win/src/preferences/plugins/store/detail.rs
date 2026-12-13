use super::{download_label, numbers, sources, tags, version};
use crate::preferences::{
    Colors, Command, Panel, button, caption, card, column, heading, key,
    plugins::{EntryFocus, Screen, Tab},
    row,
    shell::{focus_target, icon},
    theme::mono,
    title,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable,
    button::{Button, ButtonVariants},
};
use island_core::prefs::store::{Action, Item, Status};
use std::sync::Arc;

fn repository(url: &str) -> bool {
    if !url.starts_with("https://")
        || url.contains(['\\', '"'])
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    windows::Foundation::Uri::CreateUri(&url.into()).is_ok_and(|uri| {
        uri.Host().is_ok_and(|host| !host.is_empty())
            && uri.UserName().is_ok_and(|name| name.is_empty())
            && uri.Password().is_ok_and(|secret| secret.is_empty())
    })
}

// 只识别后台保留的行首标记，正文中的 HTML、图片和链接始终是普通文字。
fn readme(c: Colors, text: &str) -> Div {
    let mut body = card(c).py(px(16.)).gap_0();
    let mut lines = text.lines().enumerate().peekable();
    let mut gap = 0.;
    while let Some((index, line)) = lines.next() {
        if line.trim().is_empty() {
            continue;
        }
        let mut top = gap;
        gap = 10.;
        let block = if let Some((marks, title)) = line.split_once(' ').filter(|(prefix, _)| {
            (1..=6).contains(&prefix.len()) && prefix.bytes().all(|b| b == b'#')
        }) {
            if top != 0. {
                top = 16.;
            }
            gap = 6.;
            if marks.len() <= 2 {
                heading(title.to_owned())
            } else {
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_owned())
            }
        } else if let Some(item) = line.strip_prefix("• ") {
            // 独立符号列让长列表项的续行对齐首行正文。
            row()
                .items_start()
                .pl(px(16.))
                .gap(px(6.))
                .child(div().flex_shrink_0().child("•"))
                .child(div().flex_1().min_w_0().child(item.to_owned()))
        } else if let Some(prefix) = ["    ", "│ "].into_iter().find(|p| line.starts_with(p)) {
            // 相邻代码行共用一个横向滚动区；连续引用只画一条竖线。
            let mut content = line[prefix.len()..].to_owned();
            while let Some((_, next)) = lines.next_if(|(_, s)| s.starts_with(prefix)) {
                content.push('\n');
                content.push_str(&next[prefix.len()..]);
            }
            if prefix == "│ " {
                div()
                    .border_l_2()
                    .border_color(c.line)
                    .pl(px(12.))
                    .text_color(c.secondary)
                    .child(content)
            } else {
                div()
                    .min_w_0()
                    .bg(c.elevated)
                    .rounded(px(6.))
                    .border_1()
                    .border_color(c.line)
                    .px(px(12.))
                    .py(px(10.))
                    .child(
                        div()
                            .id(("readme-code", index))
                            .flex()
                            .overflow_x_scroll()
                            .child(
                                mono(div())
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .child(content),
                            ),
                    )
            }
        } else {
            div().child(line.to_owned())
        };
        body = body.child(block.mt(px(top)));
    }
    body
}

impl Panel {
    pub(in crate::preferences::plugins) fn store_detail(
        &self,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let c = self.colors;
        let catalog = &self.snapshot.store;
        let mut page = column()
            .font_features(numbers())
            .gap(px(20.))
            .child(self.back_button(cx));
        let Screen::Detail { id, pending, .. } = &self.plugins.screen else {
            return page;
        };
        let Some(item) = catalog
            .detail
            .as_ref()
            .filter(|i| pending.is_none() && id.as_ref().is_none_or(|s| *s == i.id))
        else {
            return page.child(caption(
                c,
                if id.is_none() {
                    "正在验证插件包…"
                } else {
                    "正在加载商店详情…"
                },
            ));
        };
        let local = id.is_none();
        let installed = self.snapshot.plugins.iter().any(|p| *p.id == item.id);
        let can_uninstall = !local && catalog.managed.contains(&item.id);
        let mut actions = row().flex_wrap().min_h(px(32.));
        // 冲突快照也有默认来源和票据；等选源回包解除冲突后才绑定安装操作。
        if item.status == Status::Conflict {
            let label = if item.installed.is_some() {
                "更新"
            } else {
                "安装"
            };
            actions = actions.child(
                button("await-source", label)
                    .primary()
                    .min_w(px(68.))
                    .disabled(true)
                    .tab_stop(false)
                    .tooltip("请先选择来源"),
            );
        } else {
            actions = actions.child(self.store_action(item, local, cx));
        }
        if installed {
            let plugin = Arc::from(item.id.as_str());
            actions = actions.child(button("open-settings", "打开设置 →").on_click(cx.listener(
                move |p, _, _, cx| {
                    if matches!(
                        p.plugins.screen,
                        Screen::Detail {
                            from_settings: Some(_),
                            ..
                        }
                    ) {
                        p.back_from_detail(cx);
                    } else if p.set_selection(Some(Arc::clone(&plugin)), cx) {
                        p.plugin_entry(Tab::First, cx);
                    }
                },
            )));
        }
        if can_uninstall {
            let plugin = item.id.clone();
            let locked = self.snapshot.config_error.is_some() || item.status == Status::Busy;
            actions = actions.child(
                button("uninstall", "卸载")
                    .danger()
                    .outline()
                    .when(!locked && cx.theme().is_dark(), |b| {
                        b.text_color(c.danger.blend(c.disabled))
                    })
                    .disabled(locked)
                    .on_click(
                        cx.listener(move |p, _, _, cx| p.confirm_uninstall(plugin.clone(), cx)),
                    ),
            );
        }
        let identity = row()
            .gap(px(12.))
            .flex_wrap()
            .child(
                row()
                    .gap(px(12.))
                    .min_w(px(252.))
                    .flex_1()
                    .child(self.store_icon(item, true))
                    .child(
                        column()
                            .flex_1()
                            .gap(px(4.))
                            .child(title(item.name.clone()))
                            .when_some(
                                item.description.as_ref().filter(|s| !s.is_empty()),
                                |d, text| d.child(text.clone()),
                            ),
                    ),
            )
            .child(actions);
        let meta = row()
            .flex_wrap()
            .gap(px(12.))
            .when_some(item.author.as_ref().filter(|s| !s.is_empty()), |r, v| {
                r.child(caption(c, v.clone()))
            })
            .child(mono(caption(c, item.id.clone())))
            .when(!item.version.is_empty(), |r| r.child(version(c, item)))
            .when(local && !item.source.is_empty(), |r| {
                r.child(caption(c, format!("来源：{}", item.source)))
            })
            .when_some(download_label(item, false), |r, v| r.child(caption(c, v)))
            .when_some(item.license.as_ref().filter(|s| !s.is_empty()), |r, v| {
                r.child(caption(c, v.clone()))
            })
            .when_some(
                item.repository.as_ref().filter(|url| repository(url)),
                |r, url| {
                    let url = url.clone();
                    r.child(
                        focus_target(Button::new("repository"))
                            .ghost()
                            .p_0()
                            .h(px(20.))
                            .child(
                                caption(c, "仓库地址 ↗")
                                    .text_color(c.accent)
                                    .hover(|d| d.underline()),
                            )
                            .accessibility_label(format!("在浏览器中打开仓库地址 {url}"))
                            .tooltip(url.clone())
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    )
                },
            );
        page = page.child(
            column()
                .gap(px(12.))
                .child(identity)
                .child(meta)
                .children(tags(c, item, true)),
        );
        if can_uninstall {
            page = page.children(self.uninstall_prompt(&item.id, &item.name, cx));
        }
        if let Some(error) = item.error.as_ref().or(catalog.error.as_ref()) {
            page = page.child(caption(c, error.clone()).text_color(
                if item.status == Status::Incompatible {
                    c.warning
                } else {
                    c.danger
                },
            ));
        }
        if item.status == Status::Conflict || item.selected_url.is_some() {
            page = page.child(self.source_chooser(item, cx));
        } else if !local && item.sources.len() > 1 {
            page = page.child(caption(
                c,
                format!("本次下载：{} · 可用来源：{}", item.source, sources(item)),
            ));
        }
        if !item.screenshots.is_empty() {
            page = page.child(self.gallery(item, w, cx));
        }
        if let Some(text) = item.readme.as_ref().filter(|text| !text.trim().is_empty()) {
            page = page.child(column().child(heading("详细介绍")).child(readme(c, text)));
        }
        page
    }

    fn source_chooser(&self, item: &Item, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let mut block = card(c);
        if item.status == Status::Conflict {
            block = block
                .border_color(c.warning)
                .child("多个来源提供了不同的同版插件，请先选择来源");
        } else {
            block = block.child(caption(c, format!("本次下载：{}", item.source)));
        }
        block.child(
            row()
                .flex_wrap()
                .children(item.sources.iter().map(|source| {
                    let id = item.id.clone();
                    let url = source.url.clone();
                    // 来源名可重复；只按后台确认的地址标记选中项。
                    let active = item.selected_url.as_ref() == Some(&url);
                    button(key(("choose", &url)), source.name.clone())
                        .toggled(active)
                        .when(active, |b| {
                            b.border_color(c.accent)
                                .child(icon("\u{e73e}").text_color(c.accent))
                        })
                        .disabled(item.status == Status::Busy)
                        .on_click(cx.listener(move |p, _, _, cx| {
                            if active {
                                return;
                            }
                            let choose = Action::Choose {
                                id: id.clone(),
                                url: url.clone(),
                            };
                            if let Some(request) = p.submit_store(choose, cx)
                                && let Screen::Detail { pending, .. } = &mut p.plugins.screen
                            {
                                *pending = Some(request);
                                // 切源时丢弃上一源的画廊位置，焦点不直接落到安装按钮。
                                p.plugins.entry = Some(EntryFocus::Back);
                                p.plugins.screenshot = 0;
                                p.plugins.thumbnails.set_offset(Point::default());
                            }
                        }))
                })),
        )
    }

    fn show_shot(&mut self, index: usize, cx: &mut Context<Self>) {
        self.plugins.screenshot = index;
        self.plugins.thumbnails.scroll_to_item(index);
        self.send(Command::Store(Action::Screenshot(index)), cx);
        cx.notify();
    }

    fn gallery(&self, item: &Item, w: &Window, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let total = item.screenshots.len();
        let index = self.plugins.screenshot.min(total - 1);
        let shot = &item.screenshots[index];
        let mut stage = column()
            .w_full()
            .h(px(if w.viewport_size().width < px(760.) {
                220.
            } else {
                280.
            }))
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(c.stage)
            .rounded(px(8.))
            .border_1()
            .border_color(c.line);
        if let Some(image) = shot.image.as_ref().and_then(|i| self.plugins.images.get(i)) {
            let size = image.size(0);
            stage = stage.child(
                img(image.clone())
                    .object_fit(ObjectFit::Contain)
                    .size_full()
                    .max_w(px(size.width.0 as f32 / w.scale_factor()))
                    .max_h(px(size.height.0 as f32 / w.scale_factor())),
            );
        } else if shot.failed {
            stage = stage
                .child(caption(c, shot.alt.clone()))
                .child(caption(c, "截图未能加载"));
        } else {
            stage = stage.child(caption(c, "正在加载截图…"));
        }
        let mut gallery = column().child(heading("截图")).child(stage);
        if !shot.failed && !shot.alt.is_empty() {
            gallery = gallery.child(caption(c, shot.alt.clone()));
        }
        if total < 2 {
            return gallery;
        }
        let previous = (index + total - 1) % total;
        let next = (index + 1) % total;
        let arrow = |label: &'static str, glyph, target| {
            focus_target(Button::new(label))
                .size(px(32.))
                .p_0()
                .child(icon(glyph))
                .accessibility_label(label)
                .tooltip(label)
                .on_click(cx.listener(move |p, _, _, cx| p.show_shot(target, cx)))
        };
        let thumbs = row()
            .id("thumbnails")
            .flex_1()
            .overflow_x_scroll()
            .track_scroll(&self.plugins.thumbnails)
            .children(item.screenshots.iter().enumerate().map(|(i, preview)| {
                let image = preview
                    .image
                    .as_ref()
                    .and_then(|img| self.plugins.images.get(img));
                focus_target(Button::new(("thumbnail", i)))
                    .ghost()
                    .p_0()
                    .w(px(72.))
                    .h(px(44.))
                    .flex_shrink_0()
                    .rounded(px(4.))
                    .overflow_hidden()
                    .bg(c.stage)
                    .border_2()
                    .border_color(if i == index { c.accent } else { c.line })
                    .toggled(i == index)
                    .tab_stop(i == index)
                    .accessibility_label(format!("截图 {}，{}", i + 1, preview.alt))
                    .tooltip(preview.alt.clone())
                    .when_some(image, |b, image| {
                        b.child(
                            img(image.clone())
                                .size_full()
                                .object_fit(ObjectFit::Contain),
                        )
                    })
                    .when(image.is_none(), |b| {
                        b.child(icon("\u{e91b}").text_color(c.secondary))
                    })
                    .on_click(cx.listener(move |p, _, _, cx| p.show_shot(i, cx)))
            }));
        gallery
            .child(
                row()
                    .child(arrow("上一张", "\u{e76b}", previous))
                    .child(caption(c, format!("{} / {total}", index + 1)))
                    .child(arrow("下一张", "\u{e76c}", next))
                    .child(thumbs),
            )
            .on_key_down(cx.listener(move |p, e: &KeyDownEvent, _, cx| {
                if e.keystroke.modifiers.modified() {
                    return;
                }
                let target = match e.keystroke.key.as_str() {
                    "left" => previous,
                    "right" => next,
                    "home" => 0,
                    "end" => total - 1,
                    _ => return,
                };
                cx.stop_propagation();
                p.show_shot(target, cx);
            }))
    }
}
