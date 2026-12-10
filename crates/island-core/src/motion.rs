use crate::{
    SpringPreset,
    geometry::Point,
    spring::{Limits, Spring},
    view::{Rect, Size},
};

/// Centers and extents have independent velocity, including during a reversal.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BoxMotion {
    pub x: Spring,
    pub y: Spring,
    pub width: Spring,
    pub height: Spring,
    pub radius: Spring,
}

impl BoxMotion {
    pub fn new(rect: Rect, radius: f32) -> Self {
        let center = rect.midpoint();
        Self {
            x: Spring::new(center.x),
            y: Spring::new(center.y),
            width: Spring::new(rect.width),
            height: Spring::new(rect.height),
            radius: Spring::new(radius),
        }
    }
    pub fn target(&mut self, rect: Rect, radius: f32) {
        let center = rect.midpoint();
        self.x.target = center.x;
        self.y.target = center.y;
        self.width.target = rect.width;
        self.height.target = rect.height;
        self.radius.target = radius;
    }
    pub fn center(self) -> Point {
        Point::new(self.x.value, self.y.value)
    }
    pub fn rect(self) -> Rect {
        Rect::around(
            self.center(),
            Size::new(self.width.value.max(0.), self.height.value.max(0.)),
        )
    }
    pub fn target_rect(self) -> Rect {
        Rect::around(
            Point::new(self.x.target, self.y.target),
            Size::new(self.width.target, self.height.target),
        )
    }
    pub fn advance(&mut self, dt: f32, shape: SpringPreset, position: SpringPreset) {
        self.x.advance(dt, position, Limits::DIP);
        self.y.advance(dt, position, Limits::DIP);
        for s in [&mut self.width, &mut self.height, &mut self.radius] {
            s.advance(dt, shape, Limits::DIP);
        }
    }
    pub fn settled(&self) -> bool {
        [&self.x, &self.y, &self.width, &self.height, &self.radius]
            .into_iter()
            .all(Spring::is_settled)
    }
}

pub(crate) fn translated(rect: Rect, x: f32, y: f32) -> Rect {
    Rect {
        x: rect.x + x,
        y: rect.y + y,
        ..rect
    }
}
pub(crate) fn scaled(rect: Rect, center: Point, scale: f32) -> Rect {
    Rect::new(
        center.x + (rect.x - center.x) * scale,
        center.y + (rect.y - center.y) * scale,
        rect.width * scale,
        rect.height * scale,
    )
}
