use super::*;
use crate::spring::Spring;

impl<M: TextMeasurer> Stage<M> {
    pub(super) fn has_pages(&self) -> bool {
        self.content.pager.as_ref().is_some_and(|p| p.last() > 0)
    }

    pub(super) fn turning_page(&self) -> bool {
        self.content
            .pager
            .as_ref()
            .is_some_and(|p| p.drag_origin.is_some())
    }

    pub(super) fn reset_page_input(&mut self) {
        // 起拖前的按压和半格滚轮也属于旧页面，不能留给重排后的内容。
        if self
            .button_press
            .as_ref()
            .is_some_and(|p| matches!(p.hit.blob, BlobId::Expanded(_)))
        {
            self.cancel_button();
        }
        self.pressed
            .take_if(|p| matches!(p.hit.blob, BlobId::Expanded(_)));
        if self
            .hover
            .as_ref()
            .is_some_and(|h| matches!(h.blob, BlobId::Expanded(_)))
        {
            self.wheel_delta = 0;
        }
    }

    pub(super) fn turn_page(&mut self, forward: bool) {
        let Some(page) = &mut self.content.pager else {
            return;
        };
        if page.last() == 0 {
            return;
        }
        // 连续输入累进目标页，保留当前页坐标和速度，不排队播放。
        let next = if forward {
            (page.index + 1).min(page.last())
        } else {
            page.index.saturating_sub(1)
        };
        if next == page.index && !self.reduced && page.position.is_settled() {
            let speed = if forward { 3. } else { -3. };
            page.position = Spring::with_velocity(page.position.value, page.position.target, speed);
        }
        page.index = next;
        page.position.target = f32::from(next);
        self.cancel_button();
        self.reconcile_interaction();
    }

    pub(super) fn begin_page_drag(&mut self, origin: Point, point: Point) {
        if !self.has_pages() {
            return;
        }
        // 横向滑块已在按下时独占指针。纵向起拖接管普通按压，松手不能误点按钮。
        self.pressed = None;
        self.hover = None;
        self.hover_at = None;
        self.hold_reading();
        self.dirty |= self.navigating();
        if let Some(page) = &mut self.content.pager {
            // 打断未结束的滚轮或吸附动效时，从手指碰到的实时位置接续。
            page.drag_origin = Some((origin.y, page.position.value));
        }
        self.drag_page(point);
    }

    fn drag_page(&mut self, point: Point) {
        self.cursor = Some(point);
        if let Some(page) = &mut self.content.pager
            && let Some((y, start)) = page.drag_origin
        {
            let offset = ((y - point.y) / page.travel()).clamp(-1., 1.);
            let wanted = start + offset;
            let limit = wanted.clamp(0., f32::from(page.last()));
            // 首尾越拉越紧，超出部分渐近 0.18 页，松手回到原页。
            let excess = if self.reduced { 0. } else { wanted - limit };
            page.position.target = limit + 0.18 * excess / (0.5 + excess.abs());
        }
    }

    pub(super) fn finish_page_drag(&mut self, release: Option<Point>) {
        let Some(page) = &mut self.content.pager else {
            return;
        };
        let Some((origin, start)) = page.drag_origin.take() else {
            return;
        };
        // 接管连续翻页时，以手指抓住的页为基准，不能再从原本排在远处的目标加减。
        let mut index = start.round();
        if let Some(point) = release {
            self.cursor = Some(point);
            let dy = origin - point.y;
            if dy.abs() >= (page.travel() * 0.25).clamp(12., 32.) {
                index += dy.signum();
            }
        }
        page.index = index.clamp(0., f32::from(page.last())) as u8;
        page.position.target = f32::from(page.index);
        // 拖回原位时弹簧可能已静止，仍需重绘刚恢复的焦点环。
        self.dirty |= self.navigating();
        self.reconcile_interaction();
        self.resume_pointer();
        self.feedback();
    }

    pub(super) fn page_input(&mut self, input: &Input) -> bool {
        if let Input::Reload(plugin) = input
            && self
                .content
                .pager
                .as_ref()
                .is_some_and(|p| matches!(&p.owner, Owner::Activity(id) if &id.plugin == plugin))
        {
            self.reset_page_input();
            self.finish_page_drag(None);
            return false;
        }
        if !self.turning_page() {
            return false;
        }
        match input {
            Input::Move(point) => self.drag_page(*point),
            Input::Up(point) => self.finish_page_drag(Some(*point)),
            Input::Leave | Input::Down(..) | Input::Wheel { .. } => {}
            Input::CaptureLost | Input::Key(NavigationKey::Escape) => self.finish_page_drag(None),
            Input::CancelInteraction
            | Input::EndNavigation
            | Input::OutsideDown
            | Input::Hidden(true) => {
                self.finish_page_drag(None);
                return false;
            }
            _ => return false,
        }
        true
    }
}
