use super::*;
use crate::view::TextStyle;
use std::collections::HashSet;

const CARD: BlobId = BlobId::Expanded(Anchor::Dock);
const MORE: Owner = Owner::Overflow(Anchor::Dock);

#[derive(PartialEq)]
struct Choice {
    id: ActivityId,
    plugin: Arc<str>,
    channel: Arc<str>,
}

impl Choice {
    fn visible_id(&self) -> Option<&str> {
        (self.id.id != self.plugin && self.id.id != self.channel).then_some(&self.id.id)
    }
}

pub(super) struct Selector {
    choices: Vec<Choice>,
    labels: Vec<(String, String)>,
    room: f32,
    index: usize,
    pub(super) scrubbing: bool,
}

impl Selector {
    fn front(&self) -> &Choice {
        &self.choices[self.index]
    }

    pub(super) fn depth(&self) -> u8 {
        (self.choices.len() - 1).min(2) as u8
    }

    fn progress(&self) -> Option<f32> {
        let count = self.choices.len();
        (count >= 6).then(|| self.index as f32 / (count - 1) as f32)
    }

    fn layout(&mut self, width: f32, text: &dyn TextMeasurer) -> Layout {
        let room = layout::selector_row(ExpandedTier::S.dimensions(width).0).width;
        // 只在候选或可用宽度变化时重排整组文案，扫选时直接取当前项。
        if self.labels.is_empty() || self.room != room {
            self.labels = labels(&self.choices, room, text);
            self.room = room;
        }
        let (title, subtitle) = &self.labels[self.index];
        layout::selector(width, title, subtitle, self.progress(), text)
    }
}

fn duplicates(rows: &[(String, String)]) -> Vec<Vec<usize>> {
    let mut groups = BTreeMap::new();
    for (i, row) in rows.iter().enumerate() {
        groups.entry(row).or_insert_with(Vec::new).push(i);
    }
    groups.into_values().filter(|g| g.len() > 1).collect()
}

fn common_prefix<'a>(mut names: impl Iterator<Item = &'a str>) -> usize {
    let first = names.next().unwrap_or_default();
    let end = names.fold(first.len(), |end, name| {
        first
            .bytes()
            .take(end)
            .zip(name.bytes())
            .take_while(|(a, b)| a == b)
            .count()
    });
    first.floor_char_boundary(end)
}

fn labels(choices: &[Choice], room: f32, text: &dyn TextMeasurer) -> Vec<(String, String)> {
    let mut raw: Vec<_> = choices
        .iter()
        .map(|c| {
            let plugin = if c.plugin == c.channel { "" } else { &c.plugin };
            (c.channel.to_string(), plugin.to_owned())
        })
        .collect();
    for group in duplicates(&raw) {
        // 同组统一使用短标识或完整标识，避免字面量「test/timer」与补全后的标识撞名。
        let mut seen = HashSet::new();
        let qualify = group.iter().any(|&i| !seen.insert(choices[i].visible_id()));
        for i in group {
            let c = &choices[i];
            let name = if qualify {
                format!("{}/{}", c.id.plugin, c.id.id)
            } else if let Some(id) = c.visible_id() {
                id.to_owned()
            } else {
                continue;
            };
            if !raw[i].1.is_empty() {
                raw[i].1.push_str(" · ");
            }
            raw[i].1.push_str(&name);
        }
    }

    let fits = |s: &str, style| text.measure(s, style, f32::MAX, 1).width <= room;
    let fit = |value: &str, style, tail: usize| {
        if fits(value, style) {
            return value.to_owned();
        }
        // 用最终排版串测量，避免 DirectWrite 再次尾省略掉已保留的差异。
        let (prefix, suffix) = value.split_at(tail);
        let split = !suffix.is_empty() && !fits(&format!("…{suffix}"), style);
        let part = if split { suffix } else { prefix };
        let mut cuts: Vec<_> = part.char_indices().map(|(i, _)| i).collect();
        cuts.push(part.len());
        let candidate = |n: usize| {
            if split {
                // 差异段本身也超宽时保留两端，避免只看到组别、看不到场次。
                let head = &part[..cuts[n.div_ceil(2)]];
                let tail = &part[cuts[cuts.len() - 1 - n / 2]..];
                format!("…{head}…{tail}")
            } else {
                format!("{}…{suffix}", &prefix[..cuts[n]])
            }
        };
        let mut low = 0;
        let mut high = cuts.len() - 1;
        while low < high {
            let n = (low + high).div_ceil(2);
            if fits(&candidate(n), style) {
                low = n;
            } else {
                high = n - 1;
            }
        }
        candidate(low)
    };
    let mut visible = Vec::with_capacity(raw.len());
    for (i, (title, sub)) in raw.iter().enumerate() {
        let c = &choices[i];
        // 长插件名优先让位给完整的「 · 标识」。
        let tail = if c.plugin != c.channel
            && sub.len() > c.plugin.len()
            && !fits(sub, TextStyle::Subtitle)
            && fits(&format!("…{}", &sub[c.plugin.len()..]), TextStyle::Subtitle)
        {
            c.plugin.len()
        } else {
            sub.len()
        };
        visible.push((
            fit(title, TextStyle::Title, title.len()),
            fit(sub, TextStyle::Subtitle, tail),
        ));
    }
    for group in duplicates(&visible) {
        // 只略去整组共有的部分。逐对找最长前缀会把「甲组早场 / 乙组早场」都缩成「…早场」。
        let title = common_prefix(group.iter().map(|&i| raw[i].0.as_str()));
        let sub = common_prefix(group.iter().map(|&i| raw[i].1.as_str()));
        for i in group {
            visible[i] = (
                fit(&raw[i].0, TextStyle::Title, title),
                fit(&raw[i].1, TextStyle::Subtitle, sub),
            );
        }
    }
    // 插件名也可能含有「 · 」分隔符；成对文案仍撞名时直接显示唯一的 ActivityId。
    for group in duplicates(&visible) {
        let names: Vec<_> = group
            .iter()
            .map(|&i| {
                let id = &choices[i].id;
                format!("{}/{}", id.plugin, id.id)
            })
            .collect();
        let prefix = common_prefix(names.iter().map(String::as_str));
        for (i, name) in group.into_iter().zip(names) {
            visible[i].1 = fit(&name, TextStyle::Subtitle, prefix);
        }
    }
    visible
}

impl<M: TextMeasurer> Stage<M> {
    pub fn selector_open(&self) -> bool {
        self.selector.is_some()
    }

    pub(super) fn open_selector(&mut self, point: Point) {
        if !self.arbiter.allows_anchor_click() {
            return;
        }
        self.exit_interaction();
        self.stationary_click = Some((BlobId::Anchor(Anchor::Dock), point));
        self.arbiter.open_selector(self.now);
        self.sync(None);
    }

    pub(super) fn clear_selector(&mut self) {
        if self.selector.take().is_some() {
            self.pressed = None;
            self.wheel_delta = 0;
            self.stationary_click = None;
            self.collapse_at = None;
            if self.cursor.is_none() {
                self.arbiter.dock_hover(false, self.now);
            }
        }
    }

    pub(super) fn selector_layout(&mut self, dock: &[SegmentPlan]) -> Option<Layout> {
        let entry = dock.iter().find(|s| s.owner == MORE)?;
        let mut choices = Vec::new();
        let mut add = |id: &ActivityId| {
            let (channel, _) = self.arbiter.channel(&Owner::Activity(id.clone()))?;
            choices.push(Choice {
                id: id.clone(),
                plugin: self.arbiter.plugin_name(&id.plugin).clone(),
                channel: self.arbiter.channel_label(&channel).clone(),
            });
            Some(())
        };
        // 只收实际折叠的单元。整组归位时，折叠项也可能属于按需候选，保留首次位置。
        let folded = |id: &ActivityId| {
            matches!(entry.form, Form::Overflow(_))
                && !dock
                    .iter()
                    .any(|s| matches!(&s.owner, Owner::Activity(v) if v == id))
        };
        for owner in &self.arbiter.decision().dock {
            if let Owner::Activity(id) = owner
                && folded(id)
            {
                add(id)?;
            }
        }
        for id in self.arbiter.demand_candidates() {
            if !self.arbiter.on_demand().contains(id) || !folded(id) {
                add(id)?;
            }
        }
        if choices.is_empty() {
            return None;
        }
        if let Some(selector) = &mut self.selector {
            if selector.choices != choices {
                // 热更重排只跟随原 ActivityId；取消按压与扫选，不能让松手落到新内容。
                selector.index = choices.iter().position(|c| c.id == selector.front().id)?;
                selector.choices = choices;
                selector.labels.clear();
                self.pressed = None;
                self.wheel_delta = 0;
                // 即使重排后前景和进度都没变，也要按拖动结束时的真实位置恢复阅读倒计时。
                if std::mem::take(&mut selector.scrubbing) {
                    self.resume_pointer();
                }
            }
        } else {
            let current = self.arbiter.on_demand().last();
            let index = choices
                .iter()
                .position(|c| Some(&c.id) == current)
                .map_or(0, |i| (i + 1) % choices.len());
            self.selector = Some(Selector {
                choices,
                labels: Vec::new(),
                room: 0.,
                index,
                scrubbing: false,
            });
        }
        let width = self
            .viewport
            .monitor
            .width
            .min(self.viewport.work.width + 16.);
        Some(self.selector.as_mut()?.layout(width, &self.measurer))
    }

    pub(super) fn turn_card(&mut self, reverse: bool) {
        let Some(s) = &mut self.selector else { return };
        if s.choices.len() > 1 {
            s.index = navigation::cycle(Some(s.index), s.choices.len(), reverse);
            self.wheel_at = self.now.saturating_add(Duration::from_millis(140));
            if !self.reduced
                && let Some(b) = self.body_mut(&CARD)
            {
                b.stack_reveal.target = 0.;
            }
            self.sync(None);
        }
    }

    fn track_rect(&self) -> Option<Rect> {
        let body = self.body(&CARD)?;
        if self.selector.as_ref()?.progress().is_none() {
            // 热删到不足六项后，退场轨道仍遮挡前景；随最后一帧墨迹一起放开热区。
            let mut fading = false;
            self.content.draw(body, self.reduced, |cmd| {
                fading |= *cmd.owner == MORE && cmd.progress.is_some();
            });
            if !fading {
                return None;
            }
        }
        let (bar, opacity) = layout::selector_track(body.contour(self.reduced).rect());
        (bar.width > 0. && opacity > 0.)
            .then(|| Rect::new(bar.x, bar.midpoint().y - 10., bar.width, 20.))
    }

    fn scrub(&mut self, p: Point) {
        self.cursor = Some(p);
        self.collapse_at = None;
        if let Some(bar) = self.track_rect()
            && let Some(s) = &mut self.selector
            && s.progress().is_some()
        {
            let t = ((p.x - bar.x) / bar.width).clamp(0., 1.);
            let index = (t * (s.choices.len() - 1) as f32).round() as usize;
            if s.scrubbing && index == s.index {
                return;
            }
            s.scrubbing = true;
            if index != s.index {
                s.index = index;
                self.sync(None);
            } else if let Some(card) = self.body_mut(&CARD) {
                // 原位按下也会打断尚未完成的滚轮翻层，此时目标布局没变，需主动刷新文字。
                card.invalidate_content();
                self.dirty = true;
            }
            self.content.snap_selector_labels();
        }
    }

    pub(super) fn selector_input(&mut self, input: &Input) -> bool {
        match *input {
            Input::CaptureLost
            | Input::CancelInteraction
            | Input::EndNavigation
            | Input::Key(NavigationKey::Escape) => self.close(),
            Input::Move(p) | Input::Up(p) if self.capturing() => {
                self.scrub(p);
                if matches!(input, Input::Up(_)) {
                    if let Some(s) = &mut self.selector {
                        s.scrubbing = false;
                    }
                    self.pointer_move(p);
                }
            }
            Input::Down(p, gesture) => {
                self.cursor = Some(p);
                let hit = self.frame.hit(p);
                if hit.is_some_and(|b| matches!(b.id, BlobId::Anchor(_))) {
                    // 正文恢复原来的展开、撕出和右键语义，入口本身等同区松手再收起。
                    if gesture != Gesture::Left
                        || self.hit_test(p).is_none_or(|h| h.owner != Some(MORE))
                    {
                        self.close();
                    }
                    return false;
                }
                if gesture != Gesture::Left
                    || !hit.is_some_and(|b| b.id == CARD && b.contour.sdf(p) <= 0.)
                {
                    self.close();
                } else if self.track_rect().is_some_and(|r| r.contains(p.x, p.y)) {
                    self.wheel_delta = 0;
                    self.scrub(p);
                } else {
                    return false;
                }
            }
            Input::Wheel { .. } if self.capturing() => {}
            Input::Wheel { .. } if self.pressed.is_some() => {
                self.pressed = None;
                self.feedback();
                return false;
            }
            _ => return false,
        }
        true
    }

    pub(super) fn confirm_selector(&mut self, p: Point) {
        let Some(s) = &self.selector else { return };
        if self.track_rect().is_some_and(|r| r.contains(p.x, p.y))
            || self
                .body(&CARD)
                .is_none_or(|b| b.contour(self.reduced).sdf(p) > 0.)
        {
            return;
        }
        let id = s.front().id.clone();
        if self.arbiter.on_demand().last() == Some(&id) {
            self.close();
        } else {
            let seat = WheelSeat::Activity(id);
            self.arbiter.close(self.now);
            self.arbiter.show_dock_seat(&seat, self.now);
            self.focus_seat(Anchor::Dock, seat);
        }
    }
}
