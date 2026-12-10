//! Island geometry, input, Activity model and View trees, in device-independent pixels.

#![forbid(unsafe_code)]

pub mod activity;
pub mod arbiter;
mod content;
mod digits;
pub mod geometry;
pub mod layout;
mod motion;
pub mod placement;
pub mod scene;
mod spring;
pub mod stage;
pub mod view;

pub use content::DrawCommand;
pub use layout::TextMeasurer;
pub use stage::Stage;

use std::time::Duration;

pub use spring::SpringPreset;
use spring::{Limits, Spring};

pub const TOP_MARGIN: f32 = 8.0;
const LEAVE_MARGIN: f32 = 12.0;
const HOVER_DELAY: Duration = Duration::from_millis(80);
const COLLAPSE_DELAY: Duration = Duration::from_millis(450);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presentation {
    Compact,
    Expanded,
}

impl Presentation {
    fn width(self, monitor_width: f32) -> f32 {
        let (width, margin) = match self {
            Self::Compact => (216.0_f32, 64.0),
            Self::Expanded => (380.0_f32, 32.0),
        };
        width.min((monitor_width - margin).max(0.0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Blob {
    pub width: f32,
    pub height: f32,
    pub radius: f32,
    pub exponent: f32,
    /// Compact outline highlight, from 0 to 1.
    pub hover: f32,
    /// Compact to Expanded shadow interpolation, from 0 to 1.
    pub morph: f32,
}

impl Blob {
    /// Raw SDF used by the shader. Both coordinates are relative to the Blob center.
    pub fn sdf_distance(&self, x: f32, y: f32) -> f32 {
        if !x.is_finite() || !y.is_finite() {
            return f32::INFINITY;
        }
        let qx = x.abs() - (self.width * 0.5 - self.radius);
        let qy = y.abs() - (self.height * 0.5 - self.radius);
        let distance = if qx <= 0.0 || qy <= 0.0 {
            qx.max(qy)
        } else if self.exponent == 2.0 {
            qx.hypot(qy)
        } else {
            (qx.powf(self.exponent) + qy.powf(self.exponent)).powf(self.exponent.recip())
        };
        distance - self.radius
    }

    fn contains(&self, x: f32, y: f32) -> bool {
        self.width > 0.0 && self.sdf_distance(x, y - TOP_MARGIN - self.height * 0.5) <= 0.0
    }

    fn within_leave_margin(&self, x: f32, y: f32) -> bool {
        x.abs() <= self.width * 0.5 + LEAVE_MARGIN
            && (TOP_MARGIN - LEAVE_MARGIN..=TOP_MARGIN + self.height + LEAVE_MARGIN).contains(&y)
    }
}

#[derive(Clone, Copy)]
enum Hover {
    Outside,
    Pending(Duration),
    Active,
}

#[derive(Clone, Copy)]
enum Interaction {
    Compact { hover: Hover, pressed: bool },
    Expanded { collapse_at: Option<Duration> },
}

const COMPACT: Interaction = Interaction::Compact {
    hover: Hover::Outside,
    pressed: false,
};

pub struct Island {
    monitor_width: f32,
    reduced_motion: bool,
    interaction: Interaction,
    cursor: (f32, f32),
    width: Spring,
    height: Spring,
    radius: Spring,
    exponent: Spring,
    scale: Spring,
    outline: Spring,
}

impl Island {
    pub fn new(monitor_width_dip: f32, reduced_motion: bool) -> Self {
        Self {
            monitor_width: monitor_width_dip,
            reduced_motion,
            interaction: COMPACT,
            cursor: (0.0, 0.0),
            width: Spring::new(Presentation::Compact.width(monitor_width_dip)),
            height: Spring::new(34.0),
            radius: Spring::new(17.0),
            exponent: Spring::new(2.0),
            scale: Spring::new(1.0),
            outline: Spring::new(0.0),
        }
    }

    pub fn set_monitor_width(&mut self, monitor_width_dip: f32) {
        self.monitor_width = monitor_width_dip;
        self.width.target = self.presentation().width(monitor_width_dip);
    }

    pub fn set_reduced_motion(&mut self, reduced_motion: bool) {
        self.reduced_motion = reduced_motion;
        if reduced_motion {
            self.scale = Spring::new(1.0);
        }
        self.update_feedback();
    }

    pub fn presentation(&self) -> Presentation {
        match self.interaction {
            Interaction::Compact { .. } => Presentation::Compact,
            Interaction::Expanded { .. } => Presentation::Expanded,
        }
    }

    /// Dimensions include interaction scale. The top edge stays at `TOP_MARGIN`.
    pub fn blob(&self) -> Blob {
        let scale = self.scale.value;
        let width = self.width.value.max(0.0) * scale;
        let height = self.height.value * scale;
        Blob {
            width,
            height,
            radius: (self.radius.value * scale).min(width.min(height) * 0.5),
            exponent: self.exponent.value,
            hover: self.outline.value.clamp(0.0, 1.0),
            morph: ((self.height.value - 34.0) / (144.0 - 34.0)).clamp(0.0, 1.0),
        }
    }

    /// Pointer coordinates use the horizontal center and the work area's top edge as origin.
    pub fn pointer_move(&mut self, x: f32, y: f32, now: Duration) {
        self.expire(now);
        self.cursor = (x, y);
        let blob = self.blob();
        match &mut self.interaction {
            Interaction::Compact { hover, pressed } => {
                if !blob.contains(x, y) {
                    *pressed = false;
                    *hover = Hover::Outside;
                } else if matches!(hover, Hover::Outside) {
                    *hover = Hover::Pending(now.saturating_add(HOVER_DELAY));
                }
            }
            Interaction::Expanded { collapse_at } => {
                if blob.within_leave_margin(x, y) {
                    *collapse_at = None;
                } else {
                    collapse_at.get_or_insert_with(|| now.saturating_add(COLLAPSE_DELAY));
                }
            }
        }
        self.update_feedback();
    }

    pub fn pointer_down(&mut self, x: f32, y: f32) {
        self.cursor = (x, y);
        if self.blob().contains(x, y) {
            match &mut self.interaction {
                Interaction::Compact { pressed, .. } => *pressed = true,
                Interaction::Expanded { collapse_at } => *collapse_at = None,
            }
            self.update_feedback();
        } else {
            self.outside_down();
        }
    }

    pub fn pointer_up(&mut self, x: f32, y: f32, now: Duration) {
        self.pointer_move(x, y, now);
        if matches!(self.interaction, Interaction::Compact { pressed: true, .. }) {
            self.present(Presentation::Expanded);
        }
    }

    pub fn outside_down(&mut self) {
        self.present(Presentation::Compact);
    }

    pub fn cancel_press(&mut self) {
        if let Interaction::Compact { pressed, .. } = &mut self.interaction {
            *pressed = false;
            self.update_feedback();
        }
    }

    pub fn expire(&mut self, now: Duration) {
        let (x, y) = self.cursor;
        match self.interaction {
            Interaction::Compact {
                hover: Hover::Pending(at),
                pressed,
            } if now >= at => {
                let hit = self.blob().contains(x, y);
                self.interaction = Interaction::Compact {
                    hover: if hit { Hover::Active } else { Hover::Outside },
                    pressed: pressed && hit,
                };
                self.update_feedback();
            }
            Interaction::Expanded {
                collapse_at: Some(at),
            } if now >= at => {
                if self.blob().within_leave_margin(x, y) {
                    self.interaction = Interaction::Expanded { collapse_at: None };
                } else {
                    self.outside_down();
                }
            }
            _ => {}
        }
    }

    /// Absolute monotonic time of the next input deadline. It does not require animation frames.
    pub fn next_deadline(&self) -> Option<Duration> {
        match self.interaction {
            Interaction::Compact {
                hover: Hover::Pending(at),
                ..
            }
            | Interaction::Expanded {
                collapse_at: Some(at),
            } => Some(at),
            _ => None,
        }
    }

    /// Advance by elapsed seconds from the compositor clock.
    pub fn advance(&mut self, dt: f32) {
        let shape = match (self.reduced_motion, self.presentation()) {
            (true, _) => SpringPreset::REDUCED_MORPH,
            (false, Presentation::Compact) => SpringPreset::MORPH_COLLAPSE,
            (false, Presentation::Expanded) => SpringPreset::MORPH_EXPAND,
        };
        let micro = if self.reduced_motion {
            SpringPreset::REDUCED_MICRO
        } else {
            SpringPreset::MICRO
        };
        let scale = if matches!(self.interaction, Interaction::Compact { pressed: true, .. }) {
            SpringPreset::PRESS
        } else {
            micro
        };
        self.width.advance(dt, shape, Limits::DIP);
        self.height.advance(dt, shape, Limits::DIP);
        self.radius.advance(dt, shape, Limits::DIP);
        self.exponent.advance(dt, shape, Limits::NORMALIZED);
        self.scale.advance(dt, scale, Limits::NORMALIZED);
        self.outline.advance(dt, micro, Limits::NORMALIZED);
    }

    pub fn is_settled(&self) -> bool {
        self.width.is_settled()
            && self.height.is_settled()
            && self.radius.is_settled()
            && self.exponent.is_settled()
            && self.scale.is_settled()
            && self.outline.is_settled()
    }

    fn present(&mut self, presentation: Presentation) {
        self.interaction = match presentation {
            Presentation::Compact => COMPACT,
            // A Compact button-up inside the live Blob is already an entry into Expanded.
            Presentation::Expanded => Interaction::Expanded { collapse_at: None },
        };
        self.width.target = presentation.width(self.monitor_width);
        let (height, radius, exponent) = match presentation {
            Presentation::Compact => (34.0, 17.0, 2.0),
            Presentation::Expanded => (144.0, 38.0, 3.6),
        };
        self.height.target = height;
        self.radius.target = radius;
        self.exponent.target = exponent;
        self.update_feedback();
    }

    fn update_feedback(&mut self) {
        let (hovered, pressed) = match self.interaction {
            Interaction::Compact { hover, pressed } => (matches!(hover, Hover::Active), pressed),
            Interaction::Expanded { .. } => (false, false),
        };
        self.scale.target = if self.reduced_motion {
            1.0
        } else if pressed {
            0.96
        } else if hovered {
            1.025
        } else {
            1.0
        };
        self.outline.target = if hovered || (self.reduced_motion && pressed) {
            1.0
        } else {
            0.0
        };
    }
}

#[cfg(test)]
mod tests;
