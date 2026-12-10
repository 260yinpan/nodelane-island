mod app;
mod cluster_spike;
mod hook;
mod mailbox;
mod native;
mod probe;
mod region;
mod render;
mod spike;

use std::time::Duration;

pub use app::run;
pub use cluster_spike::cluster_spike;
pub use mailbox::InputSender;
pub use probe::{DesktopProbe, Sample, export_frames, process_cpu};
pub use spike::{hit_test_spike, spike_backdrop};

#[derive(Default)]
pub struct Options<'a> {
    pub stats: bool,
    pub probe: Option<&'a mut dyn DesktopProbe>,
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
pub struct DisplayCounts {
    pub presents: u64,
    pub refreshes: u64,
    pub misses: u64,
    pub skipped: u64,
}

#[derive(Clone, Copy, Default)]
pub struct Stats {
    pub frame: u64,
    pub interval_ms: f32,
    pub fps: f32,
    pub dropped: u64,
    pub displayed: Option<DisplayCounts>,
    pub ticks: u64,
    pub active_time: Duration,
}

pub struct Pixels {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}
