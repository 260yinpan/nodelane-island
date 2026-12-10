mod app;
mod hook;
mod native;
mod render;
mod smoke;
mod spike;

use std::{path::PathBuf, time::Duration};

pub use app::run;
pub use spike::{hit_test_spike, spike_backdrop};

#[derive(Default)]
pub struct Options {
    pub stats: bool,
    pub smoke: Option<Smoke>,
}

pub struct Smoke {
    pub directory: Option<PathBuf>,
    pub idle: Duration,
}

impl Default for Smoke {
    fn default() -> Self {
        Self {
            directory: None,
            idle: Duration::from_secs(1),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Windows(#[from] windows::core::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Check(&'static str),
}

#[derive(Clone, Copy, PartialEq)]
struct Scene {
    center_x: f32,
    top: f32,
    width: f32,
    height: f32,
    radius: f32,
    exponent: f32,
    hover: f32,
    morph: f32,
    dpi_scale: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DisplayCounts {
    presents: u64,
    refreshes: u64,
    misses: u64,
    skipped: u64,
}

#[derive(Clone, Copy, Default)]
struct Stats {
    frame: u64,
    interval_ms: f32,
    fps: f32,
    dropped: u64,
    displayed: Option<DisplayCounts>,
    ticks: u64,
    active_time: Duration,
}

struct Pixels {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}
