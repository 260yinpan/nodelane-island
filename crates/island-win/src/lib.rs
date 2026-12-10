mod app;
mod cluster_spike;
mod hook;
mod mailbox;
mod native;
mod region;
mod render;
pub use cluster_spike::cluster_spike;
pub use mailbox::InputSender;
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
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}
