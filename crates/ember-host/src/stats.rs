//! Frame-time HUD, phase 1: one log line a second and a JSON snapshot for `GetStats`.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::Serialize;

#[derive(Default)]
pub struct Window {
    pub frames: u32,
    pub hidden: u32,
    pub cpu_ms: Vec<f32>,
    pub gpu_ms: Vec<f32>,
    pub wait_ms: Vec<f32>,
    pub filter_ms: Vec<f32>,
    pub env_ms: Vec<f32>,
    pub lasers_ms: Vec<f32>,
    pub period_ms: f32,
    pub copies: u32,
    pub filtered: u32,
    pub module_outputs: u32,
    /// CPU time of frames that re-rendered module panels (renderer submit + wait included).
    pub ui_ms: Vec<f32>,
}

#[derive(Serialize, Clone, Copy, Default, Debug)]
pub struct Summary {
    pub avg: f32,
    pub max: f32,
}

fn sum(v: &[f32]) -> Summary {
    if v.is_empty() {
        return Summary::default();
    }
    Summary { avg: v.iter().sum::<f32>() / v.len() as f32, max: v.iter().copied().fold(0.0, f32::max) }
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct Snapshot {
    pub uptime_s: f32,
    pub mode: String,
    pub fps: f32,
    pub hidden_frames: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_sync_timeouts: Option<u64>,
    pub period_ms: f32,
    pub cpu_ms: Summary,
    pub gpu_ms: Summary,
    pub wait_ms: Summary,
    pub gpu_filter_ms: Summary,
    pub gpu_env_ms: Summary,
    pub gpu_lasers_ms: Summary,
    pub stream_fps: f32,
    pub stream_received: u64,
    pub stream_superseded: u64,
    pub imports_total: u64,
    pub window_passes: u32,
    pub windows: i64,
    pub module_panels: usize,
    pub module_outputs: u32,
    /// Module panel redraws since start, and the time of the frames that redrew this second.
    pub ui_redraws: u64,
    pub ui_ms: Summary,
    pub dashboard_visible: bool,
    pub env_mode: String,
    pub layers: usize,
    pub validation_errors: usize,
    pub validation_warnings: usize,
    pub shaders: String,
}

pub struct Stats {
    pub w: Window,
    since: Instant,
    start: Instant,
    pub shared: Arc<Mutex<Snapshot>>,
}

impl Stats {
    pub fn new(shared: Arc<Mutex<Snapshot>>) -> Self {
        Self { w: Window::default(), since: Instant::now(), start: Instant::now(), shared }
    }

    pub fn due(&self) -> bool {
        self.since.elapsed().as_secs_f32() >= 1.0
    }

    /// Closes the one-second window: fills `snap` (the caller set the non-timing fields), logs,
    /// publishes for GetStats.
    pub fn roll(&mut self, mut snap: Snapshot) {
        let secs = self.since.elapsed().as_secs_f32();
        let w = std::mem::take(&mut self.w);
        snap.uptime_s = self.start.elapsed().as_secs_f32();
        snap.fps = w.frames as f32 / secs;
        snap.hidden_frames = w.hidden;
        snap.period_ms = w.period_ms;
        snap.cpu_ms = sum(&w.cpu_ms);
        snap.gpu_ms = sum(&w.gpu_ms);
        snap.wait_ms = sum(&w.wait_ms);
        snap.gpu_filter_ms = sum(&w.filter_ms);
        snap.gpu_env_ms = sum(&w.env_ms);
        snap.gpu_lasers_ms = sum(&w.lasers_ms);
        snap.stream_fps = w.copies as f32 / secs;
        snap.window_passes = w.filtered;
        snap.module_outputs = w.module_outputs;
        snap.ui_ms = sum(&w.ui_ms);
        snap.validation_errors = crate::gfx::device::VALIDATION_ERRORS.load(std::sync::atomic::Ordering::Relaxed);
        snap.validation_warnings = crate::gfx::device::VALIDATION_WARNINGS.load(std::sync::atomic::Ordering::Relaxed);
        let f = |s: Summary| format!("{:.2}/{:.2}", s.avg, s.max);
        log::info!(
            "1s: {} {:.0} fps ({} hidden) period {:.2} | cpu {} gpu {} [filter {} env {} lasers {}] wait {} ms avg/max | stream {:.1} fps, {} passes | windows {} panels {} (ui {}) layers {} | {} {}",
            snap.mode,
            snap.fps,
            snap.hidden_frames,
            snap.period_ms,
            f(snap.cpu_ms),
            f(snap.gpu_ms),
            f(snap.gpu_filter_ms),
            f(snap.gpu_env_ms),
            f(snap.gpu_lasers_ms),
            f(snap.wait_ms),
            snap.stream_fps,
            snap.window_passes,
            snap.windows,
            snap.module_panels,
            f(snap.ui_ms),
            snap.layers,
            snap.env_mode,
            if snap.dashboard_visible { "shown" } else { "HIDDEN" },
        );
        *self.shared.lock().unwrap() = snap;
        self.since = Instant::now();
    }
}
