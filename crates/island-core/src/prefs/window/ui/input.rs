use super::*;
use crate::prefs::ActionId;

impl Act {
    fn inline_session(&self) -> Option<u64> {
        match self {
            Act::Send(Command::Action { session, event })
                if matches!(event.id, ActionId::Inline(_)) =>
            {
                Some(*session)
            }
            Act::Field(action) => action.inline_session(),
            _ => None,
        }
    }
}

fn writable(command: &Command) -> bool {
    matches!(
        command,
        Command::Enable(..)
            | Command::Priorities(_)
            | Command::Channel(..)
            | Command::Setting { .. }
            | Command::Secret { .. }
            | Command::Action { .. }
            | Command::Undo(_)
            | Command::Monitor(_)
            | Command::IdleVisible(_)
            | Command::Motion(_)
            | Command::FullscreenHide(_)
            | Command::Autostart(_)
            | Command::Hotkey(_)
            | Command::AddDirectory
            | Command::AddDirectoryPath(_)
            | Command::PluginDirs(_)
    )
}

impl Ui {
    pub(super) fn allowed(&self, act: &Act) -> bool {
        !self.locked
            || match act {
                Act::Send(command) => !writable(command),
                Act::Field(action) => action.allowed(self.locked),
                Act::Record | Act::Priority { .. } => false,
                _ => true,
            }
    }

    pub(super) fn send(&mut self, command: Command) {
        // 热改可能发生在按下与松开之间；禁用外观之外再守住最后的写入口。
        if !self.locked || !writable(&command) {
            if matches!(command, Command::Action { .. }) {
                self.confirm_page = None;
            }
            self.commands.push(command);
        }
    }

    pub(super) fn focused(&self, key: u64) -> bool {
        self.focus == Some(key)
    }

    pub(super) fn draft(&self, key: u64) -> Option<&str> {
        self.drafts.get(&key).map(|d| d.value.as_str())
    }

    pub(super) fn clear_edit(&mut self, key: u64) {
        self.drafts.remove(&key);
    }

    pub(super) fn select(&mut self, plugin: Option<Arc<str>>) {
        if self.selected != plugin {
            self.selected = plugin.clone();
            self.send(Command::Select(plugin));
            self.reset_fields();
        }
        self.highlight = None;
        self.tab = Tab::First;
        self.scroll[BODY].offset = 0.;
    }

    fn navigate(&mut self, page: Page) {
        if page == self.page {
            if page == Page::Plugins && self.compact {
                self.select(None);
            }
            return;
        }
        if self.page == Page::Plugins {
            self.select(None);
            self.search.clear();
        }
        self.page = page;
        self.scroll = Default::default();
        self.focus = None;
        self.recording = false;
        self.hotkey_error = None;
        self.filter = Filter::All;
    }

    fn open(&mut self, target: Target) {
        if target == Target::Home {
            return;
        }
        if self.page != Page::Plugins {
            self.navigate(Page::Plugins);
        }
        self.search.clear();
        match target {
            Target::Home => {}
            Target::Channel(channel) => {
                self.select(Some(channel.plugin.clone()));
                self.tab = Tab::Channels;
                self.reveal = Some(id(("channel", &channel)));
                self.highlight = Some(channel);
            }
            Target::Diagnostic(plugin) => {
                self.select(Some(plugin));
                self.tab = Tab::Diagnostics;
            }
        }
    }

    pub(super) fn reset_fields(&mut self) {
        self.fields = Default::default();
        self.drafts.clear();
        self.blur_session = None;
        self.confirm_page = None;
        self.pressed = None;
        if self.focus.is_some_and(|key| {
            self.hits
                .iter()
                .any(|h| h.id == key && matches!(h.act, Act::Field(_)))
        }) {
            self.focus = None;
        }
    }

    fn click(&mut self, snapshot: &Snapshot, hit: Hit) {
        if !self.allowed(&hit.act) {
            return;
        }
        match hit.act {
            Act::Send(command) => self.send(command),
            Act::Field(action) => self.field(snapshot, hit.id, action, Event::Click),
            Act::Page(page) => self.navigate(page),
            Act::Filter(filter) => {
                self.navigate(Page::Channels);
                self.filter = filter;
                self.scroll[BODY].offset = 0.;
            }
            Act::Legend => self.legend_closed = !self.legend_closed,
            Act::Rejected => self.rejected_open = !self.rejected_open,
            Act::ShowRejected => {
                self.navigate(Page::Plugins);
                self.select(None);
                self.rejected_open = true;
                self.reveal = Some(id("rejected"));
            }
            Act::Select(plugin) => self.select(plugin),
            Act::Inspect(plugin) => self.open(Target::Diagnostic(plugin)),
            Act::Tab(tab) => {
                self.tab = tab;
                self.highlight = None;
                self.scroll[BODY].offset = 0.;
            }
            Act::ClearSearch => {
                self.search.clear();
                self.scroll[LIST].offset = 0.;
                self.focus = Some(id("search"));
            }
            Act::Record => {
                self.recording = true;
                self.hotkey_error = None;
            }
            Act::Adopt(key) => self.cancel_edit(snapshot, key),
            Act::Priority { .. } | Act::Scroll(_) | Act::Search | Act::Log => {}
        }
    }

    // 同一批 Win32 消息可能先滚动再触发。控件在上次布局和待绘视口内都可见才允许操作。
    fn visible(&self, hit: &Hit) -> bool {
        let mut rect = hit.rect;
        if let Some(pane) = hit.pane
            && !matches!(hit.act, Act::Scroll(_))
        {
            let scroll = &self.scroll[pane];
            rect.y += scroll.layout_offset - scroll.offset;
        }
        intersects(hit.rect, hit.clip) && intersects(rect, hit.clip)
    }

    // Win32 在下一条消息分派前就会询问是否要截获系统组合键。
    pub(super) fn stop_hidden_recording(&mut self) {
        if self.recording {
            self.recording = self
                .hits
                .iter()
                .any(|h| matches!(h.act, Act::Record) && self.visible(h));
        }
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<&Hit> {
        self.hits
            .iter()
            .rev()
            .find(|h| h.rect.contains(x, y) && h.clip.contains(x, y) && self.visible(h))
    }

    fn change(&mut self, snapshot: &Snapshot, key: u64, value: String) {
        let Some(hit) = self.hits.iter().find(|h| h.id == key && h.edit.is_some()) else {
            return;
        };
        match &hit.act {
            Act::Search => {
                self.search = value;
                self.scroll[LIST].offset = 0.;
            }
            Act::Field(action) => {
                let draft = self.drafts.entry(key).or_insert_with(|| {
                    let original = self
                        .draw
                        .iter()
                        .find_map(|d| match d {
                            Draw::Edit(e) if e.id == key => Some(e.value.clone()),
                            _ => None,
                        })
                        .unwrap_or_default();
                    Draft {
                        original,
                        value: String::new(),
                        seen: false,
                    }
                });
                draft.value = value;
                if hit.edit != Some(EditKind::Secret) {
                    let event = Event::Change(draft.value.clone());
                    self.field(snapshot, key, action.clone(), event);
                }
            }
            _ => {}
        }
    }

    fn commit(&mut self, snapshot: &Snapshot, key: u64) {
        let Some(draft) = self.drafts.get(&key) else {
            return;
        };
        if let Some(Hit {
            act: Act::Field(action),
            ..
        }) = self.hits.iter().find(|h| h.id == key)
        {
            self.field(
                snapshot,
                key,
                action.clone(),
                Event::Commit(draft.value.clone()),
            );
        }
    }

    fn cancel_edit(&mut self, snapshot: &Snapshot, key: u64) {
        self.clear_edit(key);
        if let Some(Hit {
            act: Act::Field(action),
            ..
        }) = self.hits.iter().find(|h| h.id == key)
        {
            self.field(snapshot, key, action.clone(), Event::Cancel);
        }
        if self.focused(key) {
            self.focus = None;
        }
    }

    fn set_focus(&mut self, snapshot: &Snapshot, next: Option<u64>) {
        if self.focus == next {
            return;
        }
        if let Some(previous) = self.focus.take() {
            // 键盘 Tab 到「采用」仍属同一编辑上下文；直接提交会在用户按 Enter 前覆盖外改。
            let owner = |key| match self.hits.iter().find(|h| h.id == key).map(|h| &h.act) {
                Some(Act::Adopt(edit)) => *edit,
                _ => key,
            };
            let editing = owner(previous);
            if next.map(owner) != Some(editing) {
                let before = self.commands.len();
                self.commit(snapshot, editing);
                if let Some(Command::Action { session, .. }) = self.commands.get(before) {
                    self.blur_session = Some(*session);
                }
            }
        }
        self.focus = next;
        self.recording = false;
    }

    pub(super) fn cancel_drag(&mut self) {
        self.priority_move = None;
        self.drag_scroll = 0.;
        self.pressed = None;
        self.fields.cancel_drag();
    }

    fn scroll_to(&mut self, pane: usize, offset: f32) {
        let scroll = &mut self.scroll[pane];
        let next = offset.clamp(0., scroll.max);
        // 同批消息中，后到的手动滚动只取代本栏尚未执行的焦点定位。
        if next != scroll.offset
            && let Some(key) = self.reveal
            && self
                .hits
                .iter()
                .any(|h| h.id == key && h.pane == Some(pane))
        {
            self.reveal = None;
        }
        scroll.offset = next;
        self.stop_hidden_recording();
    }

    fn drag_at(&mut self, snapshot: &Snapshot, mut at: (f32, f32), done: bool) {
        let Some((hit, start)) = self.pressed.as_ref() else {
            return;
        };
        if !hit.drag {
            return;
        }
        let rect = hit.rect;
        let start = *start;
        // 排序依据按下时冻结的槽位；滚轮跨屏拖动时将指针还原到同一个内容坐标系。
        if !matches!(hit.act, Act::Scroll(_)) {
            at.1 += self.drag_scroll;
        }
        match hit.act.clone() {
            Act::Field(action) => {
                self.field(
                    snapshot,
                    hit.id,
                    action,
                    Event::Drag {
                        start,
                        at,
                        rect,
                        done,
                    },
                );
            }
            Act::Priority { plugin, horizontal } => {
                self.priority_drag(snapshot, &plugin, horizontal, start, at, done);
            }
            Act::Scroll(pane) => {
                let scroll = &self.scroll[pane];
                let track = scroll.clip.height - 16. - rect.height;
                if track > 0. {
                    let fraction = (rect.y + at.1 - start.1 - scroll.clip.y - 8.) / track;
                    self.scroll_to(pane, fraction * scroll.max);
                }
            }
            _ => {}
        }
    }

    pub fn input(&mut self, snapshot: &Snapshot, input: Input) {
        self.locked = snapshot.config_error.is_some();
        match input {
            Input::Open(target) => {
                if target != Target::Home {
                    self.set_focus(snapshot, None);
                    self.cancel_drag();
                    self.open(target);
                }
            }
            Input::Move(x, y) => {
                self.pointer = Some((x, y));
                self.drag_at(snapshot, (x, y), false);
            }
            Input::Leave => self.pointer = None,
            Input::Cancel => {
                self.cancel_drag();
                self.recording = false;
            }
            Input::Down(x, y) => {
                self.pointer = Some((x, y));
                self.keyboard = false;
                let hit = self.hit_at(x, y).cloned();
                // 采用外改先撤销本地草稿；随后 Win32 的 EN_KILLFOCUS 不得再提交旧值。
                if let Some(Hit {
                    act: Act::Adopt(key),
                    ..
                }) = hit
                {
                    self.cancel_edit(snapshot, key);
                    self.pressed = None;
                    return;
                }
                self.set_focus(
                    snapshot,
                    hit.as_ref()
                        .filter(|h| !matches!(h.act, Act::Scroll(_)))
                        .map(|h| h.id),
                );
                // 失焦的 on_change 可同步重建页面，紧跟的内联动作将指向已撤销的函数。
                // 只拦同批同会话的这次点击；未调用 session:set 时也允许用户再次确认。
                if let Some(session) = self.blur_session.take()
                    && hit.as_ref().and_then(|h| h.act.inline_session()) == Some(session)
                    && let Some(page) = snapshot
                        .session
                        .as_ref()
                        .filter(|s| s.id == session)
                        .and_then(|s| s.page.as_ref())
                {
                    self.confirm_page = Some(Arc::downgrade(page));
                    self.reveal = self.focus;
                    self.pressed = None;
                    return;
                }
                self.drag_scroll = 0.;
                self.pressed = hit.map(|h| (h, (x, y)));
                self.drag_at(snapshot, (x, y), false);
            }
            Input::Up(x, y) => {
                self.pointer = Some((x, y));
                self.drag_at(snapshot, (x, y), true);
                let released = self.hit_at(x, y).cloned();
                let release_id = released.as_ref().map(|hit| hit.id);
                if let Some((pressed, _)) = self.pressed.take()
                    && !pressed.drag
                    && pressed.edit.is_none()
                    && let Some(hit) = released.filter(|h| h.id == pressed.id)
                {
                    // 取松手时最新的回调，避免热同步后调用上一个页面的内联动作。
                    self.click(snapshot, hit);
                }
                self.field_dismiss(release_id);
            }
            Input::Wheel { x, y, lines: steps } | Input::WheelPages { x, y, pages: steps } => {
                if let Some((pane, scroll)) = self
                    .scroll
                    .iter()
                    .enumerate()
                    .find(|(_, s)| s.clip.contains(x, y))
                {
                    // 插件清单与详情的固定栏高度不同，翻页距离只取命中的滚动视口。
                    let unit = if matches!(input, Input::WheelPages { .. }) {
                        scroll.clip.height
                    } else {
                        Font::Body.height()
                    };
                    let previous = scroll.offset;
                    self.scroll_to(pane, previous - steps * unit);
                    if self
                        .pressed
                        .as_ref()
                        .is_some_and(|(hit, _)| hit.pane == Some(pane))
                    {
                        self.drag_scroll += self.scroll[pane].offset - previous;
                    }
                    self.drag_at(snapshot, (x, y), false);
                }
            }
            Input::Key { vk, modifiers } => self.key(snapshot, vk, modifiers),
            Input::Focus(key) => {
                if self.hits.iter().any(|h| h.id == key && h.edit.is_some()) {
                    self.field_dismiss(Some(key));
                    self.set_focus(snapshot, Some(key));
                }
            }
            Input::Blur => self.set_focus(snapshot, None),
            Input::Change(key, text) => self.change(snapshot, key, text),
            Input::Commit(key) => {
                // 晚到的失焦通知不能把 Tab 已移交的新焦点清掉。
                if self.focused(key) {
                    self.set_focus(snapshot, None);
                }
            }
        }
    }

    fn move_focus(&mut self, snapshot: &Snapshot, backwards: bool, group: Option<u64>) {
        let len = self.hits.len();
        if len == 0 {
            return;
        }
        let current = self
            .hits
            .iter()
            .position(|h| self.focused(h.id))
            .unwrap_or(if backwards { 0 } else { len - 1 });
        for step in 1..=len {
            let i = (current + if backwards { len - step } else { step }) % len;
            let hit = &self.hits[i];
            if matches!(hit.act, Act::Scroll(_))
                || group.is_some() && (group != hit.group || !self.visible(hit))
            {
                continue;
            }
            let next = hit.clone();
            self.set_focus(snapshot, Some(next.id));
            self.reveal = Some(next.id);
            if group.is_some() {
                self.click(snapshot, next);
            }
            break;
        }
    }

    fn key(&mut self, snapshot: &Snapshot, vk: u32, modifiers: u32) {
        self.keyboard = true;
        if self.recording {
            self.record(snapshot, vk, modifiers);
            return;
        }
        // 屏外焦点仍是 Tab 顺序、翻页所属栏和原生 EDIT 失焦提交的依据，不能从命中表删除。
        let current = self.hits.iter().find(|h| self.focused(h.id)).cloned();
        let hidden = current.as_ref().is_some_and(|h| !self.visible(h));
        match vk {
            9 => self.move_focus(snapshot, modifiers & 4 != 0, None),
            27 => {
                if self.pressed.is_some() {
                    self.cancel_drag();
                } else if let Some(hit) = current.filter(|h| h.edit.is_some()) {
                    if hidden {
                        return;
                    }
                    if matches!(hit.act, Act::Search) {
                        self.search.clear();
                    }
                    self.cancel_edit(snapshot, hit.id);
                } else if self.field_scope.is_some() && self.field_escape(snapshot) {
                    self.scroll[BODY].offset = 0.;
                } else if self.page == Page::Plugins && self.compact && self.selected.is_some() {
                    self.select(None);
                } else {
                    self.focus = None;
                }
            }
            13 | 32 if !hidden => {
                if let Some(hit) = current {
                    if hit.edit.is_some() {
                        if vk == 13 {
                            self.commit(snapshot, hit.id);
                            if matches!(hit.act, Act::Search)
                                && let Some(p) = snapshot.plugins.iter().find(|p| self.matches(p))
                            {
                                self.select(Some(p.id.clone()));
                                self.focus = None;
                            }
                        }
                    } else {
                        self.click(snapshot, hit);
                    }
                }
            }
            37..=40 if !hidden => {
                let previous = vk <= 38;
                if let Some(hit) = current {
                    if hit.group.is_some() {
                        self.move_focus(snapshot, previous, hit.group);
                        return;
                    }
                    match hit.act {
                        Act::Field(action) if hit.drag => {
                            self.field(snapshot, hit.id, action, Event::Key { vk, modifiers });
                            return;
                        }
                        Act::Priority { plugin, .. } => {
                            self.priority_step(snapshot, &plugin, previous);
                            self.reveal = Some(hit.id);
                            return;
                        }
                        _ => {}
                    }
                }
                self.move_focus(snapshot, previous, None);
            }
            33..=36 => {
                let pane = current.and_then(|h| h.pane).unwrap_or(BODY);
                let s = &self.scroll[pane];
                let offset = match vk {
                    33 => s.offset - s.clip.height,
                    34 => s.offset + s.clip.height,
                    35 => s.max,
                    _ => 0.,
                };
                self.scroll_to(pane, offset);
            }
            _ => {}
        }
    }
}
