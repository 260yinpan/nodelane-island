use super::*;

#[derive(Clone, Copy)]
pub(super) struct Colors {
    pub bg: Color,
    pub section: Color,
    pub elevated: Color,
    pub hover: Color,
    pub pressed: Color,
    pub line: Color,
    pub text: Color,
    pub secondary: Color,
    pub disabled: Color,
    pub positive: Color,
    pub warning: Color,
    pub danger: Color,
    pub stage: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub contrast: bool,
}

impl Colors {
    pub fn new(theme: Theme) -> Self {
        if let Some(p) = theme.contrast {
            return Self {
                bg: p.window,
                section: p.window,
                elevated: p.window,
                hover: p.window,
                pressed: p.window,
                line: p.button_text,
                text: p.window_text,
                secondary: p.window_text,
                disabled: p.gray_text,
                positive: p.window_text,
                warning: p.window_text,
                danger: p.window_text,
                stage: p.window,
                accent: p.highlight,
                on_accent: p.highlight_text,
                contrast: true,
            };
        }
        let pair = |dark, light| Color::rgba(if theme.dark { dark } else { light });
        Self {
            bg: pair(0x202020ff, 0xf3f3f3ff),
            section: pair(0xffffff0d, 0xffffffb3),
            elevated: pair(0x2c2c2eff, 0xffffffff),
            hover: pair(0xffffff14, 0x0000000a),
            pressed: pair(0xffffff0a, 0x0000000f),
            line: pair(0xffffff14, 0x00000012),
            text: pair(0xffffffff, 0x000000e6),
            secondary: pair(0xffffffb8, 0x0000009e),
            disabled: pair(0xffffff5c, 0x0000005c),
            positive: pair(0x30d158ff, 0x15803dff),
            warning: pair(0xff9f0aff, 0xb45309ff),
            danger: pair(0xff453aff, 0xc81e1eff),
            stage: pair(0x121214ff, 0xe5e7ebff),
            accent: theme.accent,
            // 在不改变系统强调色的前提下，选对比度较高的一端。
            on_accent: if theme.accent.contrast_on_black().powi(2) >= 21. {
                Color::ISLAND_BG
            } else {
                Color::TEXT_PRIMARY
            },
            contrast: false,
        }
    }

    pub fn tone(self, tone: PrefsTone) -> Color {
        match tone {
            PrefsTone::Accent => self.accent,
            PrefsTone::Positive => self.positive,
            PrefsTone::Warning => self.warning,
            PrefsTone::Destructive => self.danger,
            PrefsTone::Neutral => self.secondary,
        }
    }
}

// 按全角字、等宽代码和拉丁字符的字面宽度留出排版预算，最终字形仍由 DirectWrite 塑形。
fn advance(ch: char, font: Font) -> f32 {
    let em = match ch {
        '\r' | '\n' | '\u{200d}' | '\u{fe0f}' | '\u{300}'..='\u{36f}' => 0.,
        '\t' => 4.,
        _ if !ch.is_ascii() => 1.,
        _ if font == Font::Mono => 0.625,
        ' ' | '.' | ',' | ':' | 'i' | 'l' | '!' => 0.375,
        'm' | 'w' | 'W' | 'M' | '@' => 1.,
        'A'..='Z' => 0.75,
        _ => 0.625,
    };
    font.size() * em
}

pub(super) fn width(text: &str, font: Font) -> f32 {
    text.chars().map(|ch| advance(ch, font)).sum::<f32>().ceil()
}

pub(super) fn intersects(a: Rect, b: Rect) -> bool {
    a.right() > b.x && a.x < b.right() && a.bottom() > b.y && a.y < b.bottom()
}

impl Layout<'_> {
    pub(super) fn rect(
        &mut self,
        rect: Rect,
        radius: f32,
        fill: Color,
        stroke: Option<(Color, f32)>,
    ) {
        if rect.width > 0. && rect.height > 0. && intersects(rect, self.clip) {
            let stroke = stroke.map(|(color, w)| {
                if self.c.contrast && w == 0. {
                    (self.c.line, 1.)
                } else {
                    (color, w)
                }
            });
            self.ui.draw.push(Draw::Rect {
                rect,
                radius,
                fill,
                stroke,
            });
        }
    }

    pub(super) fn text(&mut self, r: Rect, text: impl Into<String>, font: Font, color: Color) {
        self.label(r, text, font, color, false);
    }

    pub(super) fn center(&mut self, r: Rect, text: impl Into<String>, font: Font, color: Color) {
        self.label(r, text, font, color, true);
    }

    fn label(
        &mut self,
        rect: Rect,
        text: impl Into<String>,
        font: Font,
        color: Color,
        center: bool,
    ) {
        if rect.width > 0. && rect.height > 0. && intersects(rect, self.clip) {
            self.ui.draw.push(Draw::Text {
                rect,
                text: text.into(),
                font,
                color,
                center,
            });
        }
    }

    pub(super) fn icon(&mut self, r: Rect, name: &str, color: Color) {
        self.center(r, symbol_glyph(name).to_string(), Font::Icon, color);
    }

    pub(super) fn preview(&mut self, rect: Rect, kind: Preview) {
        if intersects(self.clip, rect) {
            self.ui.draw.push(Draw::Preview { rect, kind });
        }
    }

    pub(super) fn wrap(&mut self, r: Rect, text: &str, font: Font, color: Color) -> f32 {
        let mut line = Rect {
            height: font.height(),
            ..r
        };
        for paragraph in text.split('\n') {
            let mut rest = paragraph.trim_end();
            if rest.is_empty() {
                line.y += line.height;
            }
            while !rest.is_empty() {
                let mut used = 0.;
                let mut split = rest.len();
                let mut word = 0;
                for (i, ch) in rest.char_indices() {
                    used += advance(ch, font);
                    if used > r.width && i != 0 {
                        // 优先在单词边界换行。目录和错误堆栈没有空格，允许在字符边界折行。
                        split = if ch.is_ascii_alphanumeric() && word != 0 {
                            word
                        } else {
                            i
                        };
                        break;
                    }
                    if !ch.is_ascii_alphanumeric() {
                        word = i + ch.len_utf8();
                    }
                }
                self.text(line, rest[..split].trim_end(), font, color);
                line.y += line.height;
                rest = rest[split..].trim_start();
            }
        }
        line.y - r.y
    }

    pub(super) fn line(&self, height: f32) -> Rect {
        Rect::new(self.x, self.y, self.w, height)
    }

    pub(super) fn heading(&mut self, title: &str) {
        self.text(self.line(28.), title, Font::Title, self.c.text);
        self.y += 48.;
    }

    pub(super) fn section(&mut self, title: &str) {
        self.text(self.line(20.), title, Font::Section, self.c.text);
        self.y += 28.;
    }

    pub(super) fn caption(&mut self, text: &str, color: Color) {
        self.y += self.wrap(self.line(0.), text, Font::Caption, color) + 8.;
    }

    // 先排内容再填回背景，让长路径、翻译和窄栏折行共享同一份高度。
    pub(super) fn card(&mut self, edge: Color, content: impl FnOnce(&mut Self)) {
        let start = self.y;
        let index = self.ui.draw.len();
        self.x += 16.;
        self.w -= 32.;
        self.y += 12.;
        content(self);
        self.x -= 16.;
        self.w += 32.;
        self.y = (self.y + 12.).max(start + 48.);
        let r = Rect::new(self.x, start, self.w, self.y - start);
        if r.width > 0. && intersects(r, self.clip) {
            self.rect(r, 8., self.c.section, Some((edge, 0.)));
            self.ui.draw[index..].rotate_right(1);
        }
        self.y += 4.;
    }

    pub(super) fn hovered(&self, r: Rect) -> bool {
        self.ui
            .pointer
            .is_some_and(|(x, y)| self.clip.contains(x, y) && r.contains(x, y))
    }

    pub(super) fn hint(&mut self, r: Rect, message: impl Into<String>) {
        if self.hovered(r) && self.ui.pressed.is_none() {
            self.ui.tooltip = Some((r, message.into()));
        }
    }

    pub(super) fn hit(&mut self, id: u64, rect: Rect, act: Act) {
        self.ui.hits.push(Hit {
            id,
            rect,
            clip: self.clip,
            pane: self.pane,
            act,
            drag: false,
            edit: None,
            group: None,
        });
    }

    pub(super) fn drag(&mut self, id: u64, r: Rect, act: Act) {
        if self.ui.allowed(&act) {
            self.hit(id, r, act);
            self.last_hit().drag = true;
        }
    }

    fn last_hit(&mut self) -> &mut Hit {
        self.ui.hits.last_mut().expect("刚登记的命中区域")
    }

    pub(super) fn background(&self, key: u64, rect: Rect, base: Color) -> Color {
        if self.ui.pressed.as_ref().is_some_and(|(h, _)| h.id == key) {
            self.c.pressed
        } else if self.hovered(rect) {
            self.c.hover
        } else {
            base
        }
    }

    pub(super) fn button(
        &mut self,
        key: u64,
        r: Rect,
        label: &str,
        style: ActionStyle,
        act: Option<Act>,
    ) {
        let act = act.filter(|a| self.ui.allowed(a));
        let primary = style == ActionStyle::Primary && act.is_some();
        let subtle = style == ActionStyle::Subtle;
        let base = if subtle {
            Color::rgba(0)
        } else {
            self.c.section
        };
        let fill = if primary {
            self.c.accent
        } else if act.is_some() {
            self.background(key, r, base)
        } else {
            base
        };
        let color = if act.is_none() {
            self.c.disabled
        } else if primary {
            self.c.on_accent
        } else if style == ActionStyle::Destructive {
            self.c.danger
        } else {
            self.c.text
        };
        let border = (!subtle || self.c.contrast).then_some((self.c.line, 0.));
        self.rect(r, 6., fill, border);
        if primary && !self.c.contrast && self.hovered(r) {
            self.rect(r, 6., self.background(key, r, self.c.hover), None);
        }
        self.center(r, label, Font::Body, color);
        if width(label, Font::Body) > r.width {
            self.hint(r, label);
        }
        if let Some(act) = act {
            self.hit(key, r, act);
        }
    }

    pub(super) fn reset(&mut self, key: u64, rect: Rect, act: Option<Act>) {
        self.button(key, rect, "↺", ActionStyle::Subtle, act);
        self.hint(rect, "恢复默认值");
    }

    pub(super) fn toggle(&mut self, key: u64, r: Rect, checked: bool, act: Option<Act>) {
        let act = act.filter(|a| self.ui.allowed(a));
        let x = r.center().0 - 20.;
        let y = r.center().1 - 10.;
        let t = self.motion(key, f32::from(checked));
        let (track, knob) = if act.is_none() {
            (self.c.hover, self.c.disabled)
        } else if checked {
            (self.c.accent, self.c.on_accent)
        } else {
            (self.background(key, r, self.c.section), self.c.secondary)
        };
        self.rect(
            Rect::new(x, y, 40., 20.),
            10.,
            track,
            Some((if checked { self.c.line } else { knob }, 0.)),
        );
        self.rect(
            Rect::new(x + 4. + 20. * t, y + 4., 12., 12.),
            6.,
            knob,
            None,
        );
        if let Some(act) = act {
            self.hit(key, r, act);
        }
    }

    pub(super) fn segments(
        &mut self,
        key: u64,
        r: Rect,
        labels: &[&str],
        selected: usize,
        action: impl Fn(usize) -> Option<Act>,
    ) {
        if labels.is_empty() {
            return;
        }
        let w = r.width / labels.len() as f32;
        let pos = self.motion(key, selected as f32 / labels.len() as f32) * r.width;
        self.rect(r, 6., self.c.hover, Some((self.c.line, 0.)));
        let active = Rect::new(r.x + pos, r.y, w, r.height);
        self.rect(
            active,
            6.,
            if self.c.contrast {
                self.c.accent
            } else {
                self.c.elevated
            },
            Some((self.c.line, 0.)),
        );
        if !self.c.contrast {
            self.rect(
                Rect::new(active.x + 8., active.bottom() - 2., w - 16., 2.),
                1.,
                self.c.accent,
                None,
            );
        }
        for (i, label) in labels.iter().enumerate() {
            let cell = Rect::new(r.x + i as f32 * w, r.y, w, r.height);
            let act = action(i).filter(|a| self.ui.allowed(a));
            let font = if width(label, Font::Body) + 4. > w {
                Font::Caption
            } else if i == selected {
                Font::Strong
            } else {
                Font::Body
            };
            let color = if act.is_none() {
                self.c.disabled
            } else if self.c.contrast && i == selected {
                self.c.on_accent
            } else if i == selected {
                self.c.text
            } else {
                self.c.secondary
            };
            if let Some(act) = act {
                if self.hovered(cell) && i != selected {
                    self.rect(cell, 6., self.c.hover, None);
                }
                self.hit(id((key, i)), cell, act);
                self.last_hit().group = Some(key);
            }
            self.center(cell, *label, font, color);
            if width(label, font) + 4. > w {
                self.hint(cell, *label);
            }
        }
    }

    pub(super) fn edit(
        &mut self,
        key: u64,
        r: Rect,
        kind: EditKind,
        value: &str,
        placeholder: &str,
        act: Option<Act>,
    ) -> f32 {
        let act = act.filter(|a| self.ui.allowed(a));
        let focused = self.ui.focused(key) && act.is_some();
        let mut conflict = false;
        // 写保护期间普通草稿按字段身份保留；凭据失去可编辑绑定立即丢弃。
        if kind == EditKind::Secret && act.is_none() {
            self.ui.clear_edit(key);
        }
        if let Some(draft) = self.ui.drafts.get_mut(&key) {
            draft.seen = true;
            // 实时设置回显到达时前移基线。仅外部改过同一字段才展示冲突，密码绝不回显。
            if draft.value == value {
                value.clone_into(&mut draft.original);
            }
            conflict =
                draft.original != value && !matches!(kind, EditKind::Secret | EditKind::Tags);
        }
        let border = if self.hovered(r) {
            self.c.secondary
        } else {
            self.c.line
        };
        self.rect(r, 6., self.c.elevated, Some((border, 0.)));
        if focused {
            self.rect(
                Rect::new(r.x, r.bottom() - 2., r.width, 2.),
                1.,
                self.c.accent,
                None,
            );
        }
        if intersects(self.clip, r) {
            let h = if kind == EditKind::Log {
                r.height - 16.
            } else {
                20.
            };
            // 搜索框两侧留给放大镜和清空按钮，首个字符出现时不移动原生光标或 IME。
            let inset = if kind == EditKind::Search { 32. } else { 8. };
            let edit = Edit {
                rect: Rect::new(
                    r.x + inset,
                    r.center().1 - h * 0.5,
                    (r.width - 2. * inset).max(0.),
                    h,
                ),
                clip: self.clip,
                id: key,
                kind,
                focused,
                value: self.ui.draft(key).unwrap_or(value).to_owned(),
                placeholder: placeholder.to_owned(),
                enabled: act.is_some(),
            };
            // 未启用 Common Controls v6 时 EM_SETCUEBANNER 不生效。
            if edit.shows_placeholder() {
                self.text(edit.rect, &edit.placeholder, Font::Body, self.c.secondary);
            }
            self.ui.draw.push(Draw::Edit(edit));
        }
        if let Some(act) = act {
            self.hit(key, r, act);
            self.last_hit().edit = Some(kind);
        }
        if !conflict {
            return 0.;
        }
        let row = Rect::new(self.x, r.bottom() + 4., self.w, 32.);
        let info = Rect {
            width: row.width - 60.,
            ..row
        };
        let message = format!("外部已更新为 {value}");
        self.text(info, &message, Font::Caption, self.c.warning);
        self.hint(info, message);
        self.button(
            id(("adopt", key)),
            Rect::new(row.right() - 52., row.y, 52., 32.),
            "采用",
            ActionStyle::Secondary,
            Some(Act::Adopt(key)),
        );
        40.
    }

    pub(super) fn motion(&mut self, key: u64, target: f32) -> f32 {
        self.spring(key, target, 0.12, Limits::NORMALIZED)
    }

    pub(super) fn reorder_motion(&mut self, key: u64, target: f32) -> f32 {
        self.spring(key, target, 0.16, Limits::DIP)
    }

    fn spring(&mut self, key: u64, target: f32, response: f64, limits: Limits) -> f32 {
        let (spring, seen) = self
            .ui
            .motions
            .entry(key)
            .or_insert((Spring::new(target), false));
        *seen = true;
        if self.ui.reduced {
            spring.snap(target);
        } else {
            spring.target = target;
            spring.advance(
                self.dt,
                SpringPreset {
                    response,
                    damping_fraction: 1.,
                },
                limits,
            );
            self.ui.animating |= !spring.is_settled();
        }
        spring.value
    }

    pub(super) fn loading(&mut self, r: Rect, color: Color) {
        if !intersects(self.clip, r) {
            return;
        }
        if self.ui.reduced {
            self.center(r, "处理中…", Font::Caption, color);
            return;
        }
        let left = r.x.max(self.clip.x);
        let top = r.y.max(self.clip.y);
        let right = r.right().min(self.clip.right());
        let bottom = r.bottom().min(self.clip.bottom());
        self.ui.loading = Some(if let Some(region) = self.ui.loading {
            let x = left.min(region.x);
            let y = top.min(region.y);
            Rect::new(
                x,
                y,
                right.max(region.right()) - x,
                bottom.max(region.bottom()) - y,
            )
        } else {
            Rect::new(left, top, right - left, bottom - top)
        });
        let (x, y) = r.center();
        for n in 0..8 {
            let angle = self.ui.loading_phase + n as f32 * std::f32::consts::FRAC_PI_4;
            self.rect(
                Rect::new(x + 6. * angle.cos() - 1., y + 6. * angle.sin() - 1., 2., 2.),
                1.,
                color.with_alpha((n + 1) as f32 / 8.),
                None,
            );
        }
    }
}
