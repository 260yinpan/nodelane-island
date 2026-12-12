use super::*;

const CARD: BlobId = BlobId::Expanded(Anchor::Dock);
const MORE: Owner = Owner::Overflow(Anchor::Dock);

#[derive(PartialEq)]
struct Choice {
    id: ActivityId,
    plugin: Arc<str>,
    channel: Arc<str>,
}

pub(super) struct Selector {
    choices: Vec<Choice>,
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

    fn layout(&self, width: f32, text: &dyn TextMeasurer) -> Layout {
        let item = self.front();
        let mut subtitle = String::new();
        if item.plugin != item.channel {
            subtitle.push_str(&item.plugin);
        }
        let mut same = self
            .choices
            .iter()
            .filter(|other| {
                other.plugin == item.plugin && other.channel == item.channel && other.id != item.id
            })
            .peekable();
        if same.peek().is_some() {
            let mut name = item.id.id.to_string();
            if same.any(|other| other.id.id == item.id.id) {
                name = format!("{}/{}", item.id.plugin, name);
            }
            if name != subtitle && name != item.channel.as_ref() {
                if !subtitle.is_empty() {
                    subtitle.push_str(" · ");
                }
                subtitle.push_str(&name);
            }
        }
        layout::selector(width, &item.channel, &subtitle, self.progress(), text)
    }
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
                selector.scrubbing = false;
                self.pressed = None;
                self.wheel_delta = 0;
            }
        } else {
            let current = self.arbiter.on_demand().last();
            let index = choices
                .iter()
                .position(|c| Some(&c.id) == current)
                .map_or(0, |i| (i + 1) % choices.len());
            self.selector = Some(Selector {
                choices,
                index,
                scrubbing: false,
            });
        }
        let width = self
            .viewport
            .monitor
            .width
            .min(self.viewport.work.width + 16.);
        Some(self.selector.as_ref()?.layout(width, &self.measurer))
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
        self.selector.as_ref()?.progress()?;
        let b = self.body(&CARD)?;
        let card = Rect::around(
            b.geom.center(),
            self.last_targets.iter().find(|t| t.id == CARD)?.segments[0]
                .layout
                .size,
        );
        let bar = layout::selector_track(card.width);
        (bar.width > 0.).then(|| {
            Rect::new(
                card.x + bar.x,
                card.y + bar.midpoint().y - 10.,
                bar.width,
                20.,
            )
        })
    }

    fn scrub(&mut self, p: Point) {
        self.cursor = Some(p);
        self.collapse_at = None;
        if let Some(bar) = self.track_rect()
            && let Some(s) = &mut self.selector
        {
            let t = ((p.x - bar.x) / bar.width).clamp(0., 1.);
            let index = (t * (s.choices.len() - 1) as f32).round() as usize;
            if index != s.index {
                s.index = index;
                self.sync(None);
            }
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
                    self.selector.as_mut().expect("open selector").scrubbing = true;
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
