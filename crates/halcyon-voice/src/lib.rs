//! Push-to-talk speech-to-text for Halcyon.
//!
//! ```no_run
//! use halcyon_voice::{Voice, VoiceConfig, VoiceEvent};
//! let mut voice = Voice::new(VoiceConfig::default());   // the model loads on a worker thread, with the first recording
//! voice.start();                                    // button down: capture from PipeWire
//! // ... every frame: for ev in voice.events() { match ev { VoiceEvent::Text(t) => .. , _ => {} } }
//! voice.stop();                                     // button up: transcribe on the worker
//! ```
//!
//! `Partial(text)` events arrive about once a second while recording; `cancel()` discards
//! everything and emits `Cancelled`.
//!
//! Recording controls and event polling return without waiting for the worker.
//! Shutdown (including dropping the handle) waits up to five seconds for worker cleanup.

mod audio;
mod capture;
pub mod models;
mod transcribe;

pub use audio::{clean_transcript, prepare_utterance, resample_linear};
pub use transcribe::{Output, Transcriber};

#[cfg(all(feature = "hip", feature = "vulkan"))]
compile_error!("halcyon-voice: enable only one GPU backend feature (`hip` or `vulkan`), not both");

/// The whisper.cpp GPU backend this build was compiled with: "hip", "vulkan" or "cpu".
pub const BACKEND: &str = if cfg!(feature = "hip") {
    "hip"
} else if cfg!(feature = "vulkan") {
    "vulkan"
} else {
    "cpu"
};

use std::path::PathBuf;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Where whisper runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    /// The compiled-in GPU backend (`BACKEND`: `hip` or `vulkan`). If it fails to initialise,
    /// the worker retries on the CPU and sends a `Notice`. A CPU-only build always runs on the CPU.
    Gpu,
    Cpu,
}

/// How the error begins when [`Room::begin`] refuses.
pub const NO_ROOM: &str = "Insufficient VRAM";

/// Whoever shares out the graphics memory. Called on the worker thread.
pub trait Room: Send + Sync {
    /// The models are needed from now on. This may wait. `Err`, which begins with [`NO_ROOM`]: they can't be loaded.
    fn begin(&self) -> Result<(), String>;
    /// They are loaded.
    fn loaded(&self);
    /// They are not needed for now, but still there.
    fn end(&self);
    /// They take no graphics memory any more.
    fn freed(&self);
}

#[derive(Clone)]
pub struct VoiceConfig {
    /// ggml model file.
    pub model_path: PathBuf,
    /// PipeWire node name of the capture source. `None` = the default source.
    pub source: Option<String>,
    pub device: Device,
    /// Small model used only for live `Partial` passes (final `Text` always uses `model_path`).
    /// `None` = partials use the main model.
    pub partial_model: Option<PathBuf>,
    /// ISO code ("en", "de", ...) or `None` for automatic detection.
    pub language: Option<String>,
    /// CPU threads for whisper (also helps the GPU path's CPU-side work).
    pub threads: i32,
    /// Recordings with less audio than this are discarded before the final pass
    /// (`Discarded { reason: TooShort }`): no text, no agent request.
    pub min_press_secs: f32,
    /// Interval between live partial passes while recording; `None` disables them.
    /// Shrink whisper's encoder window to the utterance length (much faster for short
    /// speech, slight accuracy cost). Default false (hurts accuracy: "dock" became "knock", GPU garbage on 2 s clips).
    pub shrink_audio_ctx: bool,
    pub partial_interval: Option<Duration>,
    /// The models are loaded for the first recording, while it is being spoken: capture doesn't wait for them.
    /// After this long without another they are freed, with the graphics memory they take, until the next one.
    /// `None` loads them at once and keeps them.
    pub unload_after: Option<Duration>,
    /// Asked before the models are loaded onto the graphics card.
    pub room: Option<Arc<dyn Room>>,
}

/// File name of the final-text model inside [`models_dir`].
pub const MODEL_FILE: &str = "ggml-large-v3-turbo.bin";
/// File name of the live-partials model inside [`models_dir`].
pub const PARTIAL_MODEL_FILE: &str = "ggml-base.en.bin";

/// `$XDG_DATA_HOME/halcyon/models` (default `~/.local/share/halcyon/models`).
pub fn models_dir() -> PathBuf {
    models_dir_in(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"))
}

fn models_dir_in(xdg: Option<std::ffi::OsString>, home: Option<std::ffi::OsString>) -> PathBuf {
    let base = match xdg.filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute()) {
        Some(x) => x,
        None => PathBuf::from(home.unwrap_or_default()).join(".local/share"),
    };
    base.join("halcyon/models")
}

impl Default for VoiceConfig {
    fn default() -> Self {
        let dir = models_dir();
        Self {
            model_path: dir.join(MODEL_FILE),
            partial_model: Some(dir.join(PARTIAL_MODEL_FILE)),
            source: Some("beyond_mic_boosted".into()),
            device: Device::Gpu,
            language: None,
            threads: 4,
            min_press_secs: 0.3,
            shrink_audio_ctx: false,
            partial_interval: Some(Duration::from_millis(1000)),
            unload_after: Some(Duration::from_secs(5 * 60)),
            room: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum VoiceEvent {
    /// The models are being loaded for a recording that has begun; `Ready` follows, or an `Error` once the
    /// recording ends.
    Loading,
    /// The models were freed after [`VoiceConfig::unload_after`], or by a [`Unloader`].
    Unloaded,
    /// Model loaded; `load_ms` is the load time.
    Ready { load_ms: u64 },
    /// Capturing; `level` is 0..1 (log-scaled RMS), ~20 Hz, for a UI meter.
    Recording { level: f32 },
    /// Live text of the recording so far (full re-pass of the growing buffer, ~1 Hz).
    Partial(String),
    Transcribing,
    /// Timing of the final pass that precedes a `Text`.
    Stats { audio_secs: f32, transcribe_ms: u64 },
    /// Final text. Not sent for too-short or silent recordings (those get `Discarded`), or
    /// after a cancel.
    Text(String),
    /// A stopped recording produced no text; exactly one `Text`, `Discarded` or `Error`
    /// follows each `stop()` unless it is cancelled.
    Discarded { audio_secs: f32, reason: Discard },
    /// `cancel()` was called; no `Text` follows for that recording.
    Cancelled,
    /// Informational, not a failure (e.g. the GPU backend was unavailable and speech runs on
    /// the CPU). Sent at most once per cause.
    Notice(String),
    Error(String),
}

/// Why a recording produced no text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Discard {
    /// Less audio than `min_press_secs`.
    TooShort,
    /// No speech found (silent audio or an empty transcript).
    Silent,
}

enum Cmd {
    Begin { cap: capture::Capture, frozen: Arc<AtomicBool>, epoch: u64 },
    Stop,
    Cancel,
    Free,
    Shutdown,
}

/// Frees the models of a [`Voice`], unless it is recording: they are loaded again when they are needed.
#[derive(Clone)]
pub struct Unloader(Sender<Cmd>);

impl Unloader {
    pub fn free(&self) {
        let _ = self.0.send(Cmd::Free);
    }
}

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Voice {
    cfg: VoiceConfig,
    tx_events: Sender<VoiceEvent>,
    rx_events: Receiver<VoiceEvent>,
    stash: VecDeque<VoiceEvent>,
    tx_cmd: Sender<Cmd>,
    frozen: Option<Arc<AtomicBool>>,
    epoch: Arc<AtomicU64>,
    /// Recordings stopped but not yet fully transcribed.
    pending: Arc<AtomicUsize>,
    shutting_down: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Voice {
    /// Spawns the worker thread, which loads the models when they are needed ([`VoiceConfig::unload_after`]).
    pub fn new(cfg: VoiceConfig) -> Self {
        let (tx_events, rx_events) = mpsc::channel();
        let (tx_cmd, rx_cmd) = mpsc::channel::<Cmd>();
        let epoch = Arc::new(AtomicU64::new(0));
        let pending = Arc::new(AtomicUsize::new(0));
        let shutting_down = Arc::new(AtomicBool::new(false));
        let (wcfg, wev, we, wp) = (cfg.clone(), tx_events.clone(), epoch.clone(), pending.clone());
        let worker_shutdown = shutting_down.clone();
        let worker = std::thread::Builder::new()
            .name("voice-worker".into())
            .spawn(move || {
                worker_main(wcfg, &rx_cmd, wev, we, wp, worker_shutdown, &mut load);
                // Shutdown may leave captures queued behind an in-flight pass.
                for cmd in rx_cmd.try_iter() {
                    if let Cmd::Begin { cap, .. } = cmd {
                        cap.request_stop();
                        cap.join();
                    }
                }
            })
            .expect("spawn voice worker");
        Self {
            cfg,
            tx_events,
            rx_events,
            stash: VecDeque::new(),
            tx_cmd,
            frozen: None,
            epoch,
            pending,
            shutting_down,
            worker: Some(worker),
        }
    }

    /// Begin capturing (no-op if already recording).
    pub fn start(&mut self) {
        if self.frozen.is_some() {
            return;
        }
        let frozen = Arc::new(AtomicBool::new(false));
        match capture::Capture::spawn(self.cfg.source.clone(), self.tx_events.clone(), frozen.clone()) {
            Ok(cap) => {
                let epoch = self.epoch.load(Ordering::SeqCst);
                let _ = self.tx_cmd.send(Cmd::Begin { cap, frozen: frozen.clone(), epoch });
                self.frozen = Some(frozen);
            }
            Err(e) => {
                let _ = self.tx_events.send(VoiceEvent::Error(format!("capture: {e}")));
            }
        }
    }

    /// End capturing and start the final transcription. Returns immediately.
    pub fn stop(&mut self) {
        if let Some(f) = self.frozen.take() {
            f.store(true, Ordering::SeqCst);
            self.pending.fetch_add(1, Ordering::SeqCst);
            let _ = self.tx_cmd.send(Cmd::Stop);
        }
    }

    /// Discard the recording and any in-flight transcription. Emits `Cancelled`
    /// (if something was recording or transcribing); no `Text` follows, and
    /// already-queued `Partial`/`Text` events are dropped.
    pub fn cancel(&mut self) {
        let was_active = self.frozen.is_some() || self.pending.load(Ordering::SeqCst) > 0;
        self.epoch.fetch_add(1, Ordering::SeqCst);
        if let Some(f) = self.frozen.take() {
            f.store(true, Ordering::SeqCst);
        }
        let _ = self.tx_cmd.send(Cmd::Cancel);
        for e in self.rx_events.try_iter() {
            self.stash.push_back(e);
        }
        self.stash.retain(|e| {
            !matches!(
                e,
                VoiceEvent::Partial(_) | VoiceEvent::Text(_) | VoiceEvent::Stats { .. } | VoiceEvent::Transcribing | VoiceEvent::Recording { .. }
            )
        });
        if was_active {
            self.stash.push_back(VoiceEvent::Cancelled);
        }
    }

    pub fn unloader(&self) -> Unloader {
        Unloader(self.tx_cmd.clone())
    }

    pub fn is_recording(&self) -> bool {
        self.frozen.is_some()
    }

    /// Drain pending events (non-blocking).
    pub fn events(&mut self) -> impl Iterator<Item = VoiceEvent> + '_ {
        let Self { stash, rx_events, .. } = self;
        std::iter::from_fn(move || stash.pop_front().or_else(|| rx_events.try_recv().ok()))
    }

    /// Blocking wait for one event (for CLIs/tests, not for frame loops).
    pub fn wait_event(&mut self, timeout: Duration) -> Option<VoiceEvent> {
        self.stash.pop_front().or_else(|| self.rx_events.recv_timeout(timeout).ok())
    }

    /// Stop capture, cancel transcription and wait up to five seconds for the
    /// worker to free its Whisper models and exit.
    ///
    /// Returns whether the worker joined successfully. On timeout the worker
    /// continues cleanup in the background.
    pub fn shutdown(mut self) -> bool {
        self.shutdown_worker()
    }

    fn shutdown_worker(&mut self) -> bool {
        let Some(worker) = self.worker.take() else {
            return true;
        };
        self.shutting_down.store(true, Ordering::SeqCst);
        if let Some(f) = self.frozen.take() {
            f.store(true, Ordering::SeqCst);
        }
        let _ = self.tx_cmd.send(Cmd::Shutdown);

        // Joining can still block after the worker function returns while native
        // thread-local destructors run. Bound the wait for the join itself.
        let (joined, result) = mpsc::channel();
        if let Err(e) = std::thread::Builder::new()
            .name("voice-join".into())
            .spawn(move || {
                let _ = joined.send(worker.join().is_ok());
            })
        {
            log::error!("could not spawn voice join thread: {e}");
            return false;
        }
        match result.recv_timeout(SHUTDOWN_TIMEOUT) {
            Ok(true) => true,
            Ok(false) | Err(RecvTimeoutError::Disconnected) => {
                log::error!("voice worker join failed");
                false
            }
            Err(RecvTimeoutError::Timeout) => {
                log::error!("voice worker did not finish within {SHUTDOWN_TIMEOUT:?}; cleanup is still pending");
                false
            }
        }
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.shutdown_worker();
    }
}

struct Active {
    cap: capture::Capture,
    frozen: Arc<AtomicBool>,
    epoch: u64,
    last_partial: Instant,
    last_text: String,
}

/// What turns speech into text; a stand-in in the tests.
trait Speech {
    fn hear(&mut self, audio: &[f32], epoch: Arc<AtomicU64>, stop: Arc<AtomicBool>) -> anyhow::Result<Option<Output>>;
}

impl Speech for Transcriber {
    fn hear(&mut self, audio: &[f32], epoch: Arc<AtomicU64>, stop: Arc<AtomicBool>) -> anyhow::Result<Option<Output>> {
        self.transcribe_abortable(audio, Some(epoch), Some(stop))
    }
}

struct Models {
    /// For partials; without it they use the main one.
    partial: Option<Box<dyn Speech>>,
    main: Box<dyn Speech>,
    /// Things worth telling, but not failures of a recording.
    notice: Option<String>,
    partial_error: Option<String>,
    on_cpu: bool,
}

fn load(cfg: &VoiceConfig, shutting_down: &AtomicBool) -> anyhow::Result<Models> {
    // The GPU is tried each time: it may only have been full.
    let mut cfg = cfg.clone();
    let mut notice = None;
    let mut main = Transcriber::load(&cfg);
    if let (Err(e), Device::Gpu) = (&main, cfg.device) {
        // Not a missing/truncated model (the CPU would fail the same way): the GPU backend itself.
        if cfg.model_path.is_file() && BACKEND != "cpu" {
            log::warn!("[voice] GPU init failed on backend {BACKEND} ({e:#}); retrying on the CPU");
            cfg.device = Device::Cpu;
            main = Transcriber::load(&cfg);
            if main.is_ok() {
                notice = Some("Speech runs on the CPU (GPU backend unavailable): slower".into());
            }
        }
    }
    let main = Box::new(main?);
    let (mut partial, mut partial_error) = (None, None);
    if let Some(p) = cfg.partial_model.as_ref().filter(|_| !shutting_down.load(Ordering::SeqCst)) {
        match Transcriber::load_path(&cfg, p) {
            Ok(t) => partial = Some(Box::new(t) as Box<dyn Speech>),
            Err(e) => partial_error = Some(format!("partial model: {e:#} (using main model)")),
        }
    }
    Ok(Models { partial, main, notice, partial_error, on_cpu: cfg.device == Device::Cpu || BACKEND == "cpu" })
}

fn worker_main(
    cfg: VoiceConfig,
    rx: &Receiver<Cmd>,
    ev: Sender<VoiceEvent>,
    epoch: Arc<AtomicU64>,
    pending: Arc<AtomicUsize>,
    shutting_down: Arc<AtomicBool>,
    load: &mut dyn FnMut(&VoiceConfig, &AtomicBool) -> anyhow::Result<Models>,
) {
    if shutting_down.load(Ordering::SeqCst) {
        return;
    }
    log::info!("[voice] whisper backend compiled in: {BACKEND}");
    let mut noticed = false;
    // `Err`: not loaded, or why that didn't work.
    let mut models: Result<Models, String> = Err("not loaded".into());
    let room = cfg.room.clone();
    let end = || room.iter().for_each(|r| r.end());
    let freed = || room.iter().for_each(|r| r.freed());
    let mut load = |cfg: &VoiceConfig, shutting_down: &AtomicBool| {
        if let Some(r) = &room {
            r.begin().map_err(anyhow::Error::msg)?;
        }
        let m = load(cfg, shutting_down);
        // On the CPU after all: nothing on the card is ours.
        if m.as_ref().is_ok_and(|m| !m.on_cpu) { room.iter().for_each(|r| r.loaded()) } else { freed() }
        m
    };
    if cfg.unload_after.is_none() {
        let t0 = Instant::now();
        let loaded = load(&cfg, &shutting_down);
        end();
        match loaded {
            Ok(m) => {
                noticed = m.notice.is_some();
                if let Some(n) = &m.notice {
                    let _ = ev.send(VoiceEvent::Notice(n.clone()));
                }
                if let Some(e) = &m.partial_error {
                    let _ = ev.send(VoiceEvent::Error(e.clone()));
                }
                let _ = ev.send(VoiceEvent::Ready { load_ms: t0.elapsed().as_millis() as u64 });
                models = Ok(m);
            }
            Err(e) => {
                let _ = ev.send(VoiceEvent::Error(load_error(&format!("{e:#}"))));
                models = Err(format!("{e:#}"));
            }
        }
    } else if let Err(e) = transcribe::check(&cfg.model_path) {
        // Told now, not only when somebody speaks.
        let _ = ev.send(VoiceEvent::Error(format!("model load: {e:#}")));
    }
    let mut last_used = Instant::now();
    let interval = cfg.partial_interval;
    let mut active: Option<Active> = None;

    while !shutting_down.load(Ordering::SeqCst) {
        // Wait for a command; while recording, wake up to run partial passes.
        let cmd = if active.is_some() {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            let idle = cfg.unload_after.filter(|_| models.is_ok());
            let got = match idle {
                Some(after) => rx.recv_timeout(after.saturating_sub(last_used.elapsed())),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match got {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => {
                    models = Err("freed".into());
                    freed();
                    let _ = ev.send(VoiceEvent::Unloaded);
                    None
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        };
        let cmd_seen = cmd.is_some();
        match cmd {
            Some(Cmd::Shutdown) => break,
            Some(Cmd::Free) => {
                if active.is_none() && models.is_ok() {
                    models = Err("freed".into());
                    freed();
                    let _ = ev.send(VoiceEvent::Unloaded);
                }
            }
            Some(Cmd::Begin { cap, frozen, epoch }) => {
                if let Some(old) = active.take() {
                    old.cap.request_stop();
                    old.cap.join();
                    end();
                }
                active = Some(Active { cap, frozen, epoch, last_partial: Instant::now(), last_text: String::new() });
                if models.is_err() {
                    let _ = ev.send(VoiceEvent::Loading);
                    let t0 = Instant::now();
                    match load(&cfg, &shutting_down) {
                        Ok(m) => {
                            if let Some(n) = m.notice.as_ref().filter(|_| !noticed) {
                                let _ = ev.send(VoiceEvent::Notice(n.clone()));
                            }
                            noticed = m.notice.is_some();
                            // An `Error` would count as the end of a recording.
                            if let Some(e) = &m.partial_error {
                                log::warn!("[voice] {e}");
                            }
                            models = Ok(m);
                            let _ = ev.send(VoiceEvent::Ready { load_ms: t0.elapsed().as_millis() as u64 });
                        }
                        // Told when the recording ends. The next one tries again.
                        Err(e) => models = Err(format!("{e:#}")),
                    }
                } else if let Some(Err(e)) = room.as_ref().map(|r| r.begin()) {
                    // They are there, so this can only be a mix-up; they go on working.
                    log::warn!("[voice] {e}");
                }
            }
            Some(Cmd::Cancel) => {
                if let Some(a) = active.take() {
                    a.cap.request_stop();
                    a.cap.join();
                    end();
                }
                // Any in-flight pass was aborted via the epoch; its job was already dropped.
                pending.store(0, Ordering::SeqCst);
            }
            Some(Cmd::Stop) => {
                if let Some(a) = active.take() {
                    a.cap.request_stop();
                    let raw = a.cap.join();
                    match &mut models {
                        Ok(m) => finalize(&cfg, m.main.as_mut(), &ev, &epoch, a.epoch, &raw, &shutting_down),
                        Err(e) if epoch.load(Ordering::SeqCst) == a.epoch => {
                            let _ = ev.send(VoiceEvent::Error(load_error(e)));
                        }
                        Err(_) => {}
                    }
                    end();
                }
                pending.fetch_sub(1, Ordering::SeqCst);
            }
            None => {}
        }
        if cmd_seen {
            last_used = Instant::now();
        }
        // Partial pass: only when idle in the command queue, one at a time (we are the only runner).
        if let (Some(a), Some(iv), Ok(m)) = (active.as_mut(), interval, models.as_mut()) {
            if a.last_partial.elapsed() >= iv
                && !a.frozen.load(Ordering::SeqCst)
                && !shutting_down.load(Ordering::SeqCst)
            {
                let raw = a.cap.snapshot();
                if raw.len() as f32 / 16_000.0 >= cfg.min_press_secs.max(0.5) {
                    if let Some(audio) = prepare_utterance(&raw) {
                        let r = m.partial.as_mut().unwrap_or(&mut m.main).hear(&audio, epoch.clone(), a.frozen.clone());
                        if let Ok(Some(o)) = r {
                            if epoch.load(Ordering::SeqCst) == a.epoch && !o.text.is_empty() && o.text != a.last_text {
                                a.last_text = o.text.clone();
                                let _ = ev.send(VoiceEvent::Partial(o.text));
                            }
                        }
                    }
                }
                a.last_partial = Instant::now();
            }
        }
    }
    // The main and partial models are both released on this worker before it exits.
    drop(models);
    end();
    freed();
    if let Some(a) = active {
        a.cap.request_stop();
        a.cap.join();
    }
}

fn load_error(e: &str) -> String {
    if e.starts_with(NO_ROOM) { e.into() } else { format!("model load: {e}") }
}

fn finalize(
    cfg: &VoiceConfig,
    tr: &mut dyn Speech,
    ev: &Sender<VoiceEvent>,
    epoch: &Arc<AtomicU64>,
    job_epoch: u64,
    raw: &[f32],
    shutting_down: &Arc<AtomicBool>,
) {
    let live = || epoch.load(Ordering::SeqCst) == job_epoch && !shutting_down.load(Ordering::SeqCst);
    // Cancelled: the caller already dropped this job, so nothing is reported for it.
    if !live() {
        return;
    }
    if let Some(path) = std::env::var_os("HALCYON_VOICE_DUMP") {
        // Debug aid: save the raw 16 kHz capture.
        let spec = hound::WavSpec { channels: 1, sample_rate: 16_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        if let Ok(mut w) = hound::WavWriter::create(path, spec) {
            for s in raw {
                let _ = w.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16);
            }
        }
    }
    let secs = raw.len() as f32 / 16_000.0;
    let discard = |reason| {
        log::info!("recording of {secs:.2}s discarded: {reason:?}");
        let _ = ev.send(VoiceEvent::Discarded { audio_secs: secs, reason });
    };
    if secs < cfg.min_press_secs {
        return discard(Discard::TooShort);
    }
    let Some(audio) = prepare_utterance(raw) else {
        return discard(Discard::Silent);
    };
    let _ = ev.send(VoiceEvent::Transcribing);
    match tr.hear(&audio, epoch.clone(), shutting_down.clone()) {
        Ok(Some(out)) if live() => {
            let _ = ev.send(VoiceEvent::Stats { audio_secs: audio.len() as f32 / 16_000.0, transcribe_ms: out.millis });
            if out.text.is_empty() {
                discard(Discard::Silent);
            } else {
                let _ = ev.send(VoiceEvent::Text(out.text));
            }
        }
        Err(e) if live() => {
            let _ = ev.send(VoiceEvent::Error(format!("transcribe: {e:#}")));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_dir_follows_xdg_data_home() {
        use std::ffi::OsString as O;
        assert_eq!(models_dir_in(Some(O::from("/x/data")), Some(O::from("/h"))), PathBuf::from("/x/data/halcyon/models"));
        assert_eq!(models_dir_in(None, Some(O::from("/h"))), PathBuf::from("/h/.local/share/halcyon/models"));
        assert_eq!(models_dir_in(Some(O::from("")), Some(O::from("/h"))), PathBuf::from("/h/.local/share/halcyon/models"));
        assert_eq!(models_dir_in(Some(O::from("rel")), Some(O::from("/h"))), PathBuf::from("/h/.local/share/halcyon/models"));
    }

    #[test]
    fn shutdown_joins_worker_after_model_load_failure() {
        let mut voice = Voice::new(VoiceConfig {
            model_path: PathBuf::new(),
            ..VoiceConfig::default()
        });
        assert!(matches!(
            voice.wait_event(Duration::from_secs(5)),
            Some(VoiceEvent::Error(_))
        ));
        assert!(voice.shutdown());
    }

    /// Says how many samples it heard; `alive` counts the loaded ones.
    struct Counter(Arc<AtomicUsize>);

    impl Speech for Counter {
        fn hear(&mut self, audio: &[f32], _: Arc<AtomicU64>, _: Arc<AtomicBool>) -> anyhow::Result<Option<Output>> {
            Ok(Some(Output { text: format!("{} s", audio.len() / 16_000), millis: 0 }))
        }
    }

    impl Drop for Counter {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    struct Rig {
        tx: Sender<Cmd>,
        ev: Receiver<VoiceEvent>,
        alive: Arc<AtomicUsize>,
        /// The next loads fail.
        full: Arc<AtomicBool>,
        epoch: Arc<AtomicU64>,
        worker: JoinHandle<()>,
    }

    impl Rig {
        /// Loading takes 150 ms; the models are freed after `idle`.
        fn new(idle: Option<Duration>) -> Self {
            Self::with(idle, None)
        }

        fn with(idle: Option<Duration>, room: Option<Arc<dyn Room>>) -> Self {
            let (tx, rx) = mpsc::channel();
            let (tx_ev, ev) = mpsc::channel();
            let (alive, full, epoch) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
            let (a, f, e) = (alive.clone(), full.clone(), epoch.clone());
            // Something large enough to pass for a model.
            let model_path = std::env::current_exe().unwrap();
            let cfg = VoiceConfig { model_path, unload_after: idle, partial_interval: None, room, ..VoiceConfig::default() };
            let worker = std::thread::spawn(move || {
                let mut load = |_: &VoiceConfig, _: &AtomicBool| {
                    std::thread::sleep(Duration::from_millis(150));
                    anyhow::ensure!(!f.load(Ordering::SeqCst), "no memory");
                    a.fetch_add(1, Ordering::SeqCst);
                    Ok(Models { partial: None, main: Box::new(Counter(a.clone())), notice: None, partial_error: Some("none".into()), on_cpu: false })
                };
                worker_main(cfg, &rx, tx_ev, e, Arc::new(AtomicUsize::new(9)), Arc::default(), &mut load);
            });
            Self { tx, ev, alive, full, epoch, worker }
        }

        fn next(&self) -> VoiceEvent {
            self.ev.recv_timeout(Duration::from_secs(5)).expect("an event")
        }

        /// A recording of `secs`, over before anything is loaded.
        fn say(&self, secs: usize) {
            // With a pause after it: an even tone alone counts as background noise.
            let mut sound: Vec<f32> = (0..secs * 16_000).map(|i| (i as f32 * 0.08).sin() * 0.3).collect();
            sound.resize(secs * 24_000, 0.0);
            let epoch = self.epoch.load(Ordering::SeqCst);
            self.tx.send(Cmd::Begin { cap: capture::Capture::of(sound), frozen: Arc::default(), epoch }).unwrap();
            self.tx.send(Cmd::Stop).unwrap();
        }

        /// All events up to the end of one recording, without the timing.
        fn answer(&self) -> Vec<VoiceEvent> {
            let mut all = Vec::new();
            loop {
                match self.next() {
                    VoiceEvent::Stats { .. } | VoiceEvent::Transcribing => {}
                    VoiceEvent::Ready { .. } => all.push(VoiceEvent::Ready { load_ms: 0 }),
                    e => {
                        let end = matches!(e, VoiceEvent::Text(_) | VoiceEvent::Error(_) | VoiceEvent::Discarded { .. });
                        all.push(e);
                        if end {
                            return all;
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn idle_models_are_freed_and_nothing_said_meanwhile_is_lost() {
        let rig = Rig::new(Some(Duration::from_millis(200)));
        std::thread::sleep(Duration::from_millis(400));
        assert!(rig.alive.load(Ordering::SeqCst) == 0 && rig.ev.try_recv().is_err(), "nothing is loaded at the start");
        let heard = |s: &str| VoiceEvent::Text(s.into());
        rig.say(4);
        assert_eq!(rig.answer(), [VoiceEvent::Loading, VoiceEvent::Ready { load_ms: 0 }, heard("4 s")]);
        rig.say(2);
        assert_eq!(rig.answer(), [heard("2 s")], "no loading while they are there");
        assert_eq!(rig.next(), VoiceEvent::Unloaded);
        assert_eq!(rig.alive.load(Ordering::SeqCst), 0, "freed");
        // Two in a row, both over before the models are back.
        rig.say(3);
        rig.say(1);
        assert_eq!(rig.answer(), [VoiceEvent::Loading, VoiceEvent::Ready { load_ms: 0 }, heard("3 s")]);
        assert_eq!(rig.answer(), [heard("1 s")], "loaded once");
        assert_eq!(rig.next(), VoiceEvent::Unloaded, "and freed again");
        rig.tx.send(Cmd::Shutdown).unwrap();
        rig.worker.join().unwrap();
    }

    #[test]
    fn a_failed_reload_is_told_once_per_recording_and_tried_again() {
        let rig = Rig::new(Some(Duration::from_millis(50)));
        rig.full.store(true, Ordering::SeqCst);
        rig.say(1);
        assert_eq!(rig.answer(), [VoiceEvent::Loading, VoiceEvent::Error("model load: no memory".into())]);
        rig.full.store(false, Ordering::SeqCst);
        rig.say(1);
        assert_eq!(rig.answer().last(), Some(&VoiceEvent::Text("1 s".into())));
        drop(rig.tx);
        rig.worker.join().unwrap();
        assert_eq!(rig.alive.load(Ordering::SeqCst), 0);
    }

    #[derive(Default)]
    struct Told(std::sync::Mutex<Vec<&'static str>>, AtomicBool);

    impl Told {
        fn took(&self) -> Vec<&'static str> {
            std::mem::take(&mut *self.0.lock().unwrap())
        }
    }

    impl Room for Told {
        fn begin(&self) -> Result<(), String> {
            self.0.lock().unwrap().push("begin");
            if self.1.load(Ordering::SeqCst) { Err(format!("{NO_ROOM}: no")) } else { Ok(()) }
        }
        fn loaded(&self) {
            self.0.lock().unwrap().push("loaded");
        }
        fn end(&self) {
            self.0.lock().unwrap().push("end");
        }
        fn freed(&self) {
            self.0.lock().unwrap().push("freed");
        }
    }

    #[test]
    fn it_asks_for_room_and_makes_room() {
        let told = Arc::new(Told::default());
        let rig = Rig::with(Some(Duration::from_secs(60)), Some(told.clone()));
        rig.say(1);
        assert_eq!(rig.answer().last(), Some(&VoiceEvent::Text("1 s".into())));
        rig.say(2);
        rig.answer();
        // Not while it records.
        rig.tx.send(Cmd::Begin { cap: capture::Capture::of(vec![0.3; 16_000]), frozen: Arc::default(), epoch: 0 }).unwrap();
        rig.tx.send(Cmd::Free).unwrap();
        rig.tx.send(Cmd::Cancel).unwrap();
        rig.tx.send(Cmd::Free).unwrap();
        assert_eq!(rig.next(), VoiceEvent::Unloaded);
        assert_eq!(rig.alive.load(Ordering::SeqCst), 0);
        assert_eq!(told.took(), ["begin", "loaded", "end", "begin", "end", "begin", "end", "freed"]);
        // Refused: nothing is loaded, and the reason is told as it is.
        told.1.store(true, Ordering::SeqCst);
        rig.say(1);
        assert_eq!(rig.answer(), [VoiceEvent::Loading, VoiceEvent::Error(format!("{NO_ROOM}: no"))]);
        assert_eq!(rig.alive.load(Ordering::SeqCst), 0);
        told.1.store(false, Ordering::SeqCst);
        rig.say(1);
        assert_eq!(rig.answer().last(), Some(&VoiceEvent::Text("1 s".into())));
    }

    #[test]
    fn models_stay_during_a_long_recording_and_without_a_limit() {
        let rig = Rig::new(Some(Duration::from_millis(100)));
        rig.tx.send(Cmd::Begin { cap: capture::Capture::of(vec![0.3; 16_000]), frozen: Arc::default(), epoch: 0 }).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(rig.alive.load(Ordering::SeqCst), 1);
        assert!(matches!((rig.next(), rig.next()), (VoiceEvent::Loading, VoiceEvent::Ready { .. })));
        rig.tx.send(Cmd::Cancel).unwrap();
        assert_eq!(rig.next(), VoiceEvent::Unloaded, "the time counts from the end");

        let rig = Rig::new(None);
        std::thread::sleep(Duration::from_millis(400));
        assert!(matches!((rig.next(), rig.next()), (VoiceEvent::Error(_), VoiceEvent::Ready { .. })), "loaded at once");
        assert_eq!((rig.alive.load(Ordering::SeqCst), rig.ev.try_recv().is_err()), (1, true));
    }

    #[test]
    fn a_missing_model_is_told_at_the_start() {
        for unload_after in [None, Some(Duration::from_secs(9))] {
            let mut voice = Voice::new(VoiceConfig { model_path: "/nowhere/model.bin".into(), unload_after, ..VoiceConfig::default() });
            let said = voice.wait_event(Duration::from_secs(5));
            assert!(matches!(&said, Some(VoiceEvent::Error(e)) if e.starts_with("model load")), "{said:?}");
        }
    }

    /// With real models: HALCYON_VOICE_TEST_MODEL and HALCYON_VOICE_TEST_WAV (16 kHz mono).
    #[test]
    #[ignore]
    fn real_models_come_back_and_hear_the_same() {
        let path = |n| std::env::var(n).expect("see the comment");
        let sound: Vec<f32> = hound::WavReader::open(path("HALCYON_VOICE_TEST_WAV")).unwrap().samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect();
        let cfg = VoiceConfig { model_path: path("HALCYON_VOICE_TEST_MODEL").into(), unload_after: Some(Duration::from_millis(500)), partial_interval: None, ..VoiceConfig::default() };
        let (tx, rx) = mpsc::channel();
        let (tx_ev, ev) = mpsc::channel();
        let worker = std::thread::spawn(move || worker_main(cfg, &rx, tx_ev, Arc::default(), Arc::new(AtomicUsize::new(9)), Arc::default(), &mut load));
        let vram = || -> u64 {
            // Of this process, as the driver counts it (MiB).
            let all = std::fs::read_dir("/proc/self/fdinfo").unwrap().flatten().filter_map(|f| std::fs::read_to_string(f.path()).ok());
            let field = |t: &str, n: &str| t.lines().find_map(|l| l.strip_prefix(n)).map(|v| v.trim().trim_end_matches(" KiB").to_string());
            let one: std::collections::BTreeMap<_, _> = all.filter_map(|t| Some((field(&t, "drm-client-id:")?, field(&t, "drm-memory-vram:")?.parse::<u64>().ok()?))).collect();
            one.values().sum::<u64>() / 1024
        };
        let mut texts = Vec::new();
        for _ in 0..3 {
            tx.send(Cmd::Begin { cap: capture::Capture::of(sound.clone()), frozen: Arc::default(), epoch: 0 }).unwrap();
            tx.send(Cmd::Stop).unwrap();
            loop {
                match ev.recv_timeout(Duration::from_secs(40)).unwrap() {
                    VoiceEvent::Text(t) => {
                        println!("heard {t:?}, VRAM {} MiB", vram());
                        texts.push(t);
                    }
                    VoiceEvent::Unloaded => break println!("freed, VRAM {} MiB", vram()),
                    e => println!("{e:?}"),
                }
            }
        }
        assert!(!texts[0].is_empty() && texts.iter().all(|t| *t == texts[0]), "{texts:?}");
        tx.send(Cmd::Shutdown).unwrap();
        worker.join().unwrap();
    }
}
