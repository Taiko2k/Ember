//! Push-to-talk speech-to-text for Ember.
//!
//! ```no_run
//! use ember_voice::{Voice, VoiceConfig, VoiceEvent};
//! let mut voice = Voice::new(VoiceConfig::default());   // model loads on a worker thread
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
compile_error!("ember-voice: enable only one GPU backend feature (`hip` or `vulkan`), not both");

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

#[derive(Clone, Debug)]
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
}

/// File name of the final-text model inside [`models_dir`].
pub const MODEL_FILE: &str = "ggml-large-v3-turbo.bin";
/// File name of the live-partials model inside [`models_dir`].
pub const PARTIAL_MODEL_FILE: &str = "ggml-base.en.bin";

/// `$XDG_DATA_HOME/ember/models` (default `~/.local/share/ember/models`).
pub fn models_dir() -> PathBuf {
    models_dir_in(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"))
}

fn models_dir_in(xdg: Option<std::ffi::OsString>, home: Option<std::ffi::OsString>) -> PathBuf {
    let base = match xdg.filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute()) {
        Some(x) => x,
        None => PathBuf::from(home.unwrap_or_default()).join(".local/share"),
    };
    base.join("ember/models")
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
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum VoiceEvent {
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
    Shutdown,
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
    /// Spawns the worker thread, which loads the model (emits `Ready`).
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
                worker_main(wcfg, &rx_cmd, wev, we, wp, worker_shutdown);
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

fn worker_main(
    cfg: VoiceConfig,
    rx: &Receiver<Cmd>,
    ev: Sender<VoiceEvent>,
    epoch: Arc<AtomicU64>,
    pending: Arc<AtomicUsize>,
    shutting_down: Arc<AtomicBool>,
) {
    if shutting_down.load(Ordering::SeqCst) {
        return;
    }
    let t0 = Instant::now();
    log::info!("[voice] whisper backend compiled in: {BACKEND}");
    let mut cfg = cfg;
    let mut loaded = Transcriber::load(&cfg);
    if let (Err(e), Device::Gpu) = (&loaded, cfg.device) {
        // Not a missing/truncated model (the CPU would fail the same way): the GPU backend itself.
        if cfg.model_path.is_file() && BACKEND != "cpu" {
            log::warn!("[voice] GPU init failed on backend {BACKEND} ({e:#}); retrying on the CPU");
            cfg.device = Device::Cpu;
            loaded = Transcriber::load(&cfg);
            if loaded.is_ok() {
                let _ = ev.send(VoiceEvent::Notice("Speech runs on the CPU (GPU backend unavailable): slower".into()));
            }
        }
    }
    let mut tr = match loaded {
        Ok(t) => t,
        Err(e) => {
            let _ = ev.send(VoiceEvent::Error(format!("model load: {e:#}")));
            let mut act: Option<capture::Capture> = None;
            while !shutting_down.load(Ordering::SeqCst) {
                let Ok(cmd) = rx.recv() else { break };
                match cmd {
                    Cmd::Begin { cap, .. } => act = Some(cap),
                    Cmd::Shutdown => break,
                    Cmd::Stop | Cmd::Cancel => {
                        if let Some(c) = act.take() {
                            c.request_stop();
                            c.join();
                        }
                        if matches!(cmd, Cmd::Stop) {
                            pending.fetch_sub(1, Ordering::SeqCst);
                            let _ = ev.send(VoiceEvent::Error("model not loaded".into()));
                        }
                    }
                }
            }
            if let Some(c) = act {
                c.request_stop();
                c.join();
            }
            return;
        }
    };
    // Optional small model for partials; if it fails to load, partials use the main model.
    let mut ptr = if shutting_down.load(Ordering::SeqCst) {
        None
    } else {
        cfg.partial_model.as_ref().and_then(|p| match Transcriber::load_path(&cfg, p) {
            Ok(t) => Some(t),
            Err(e) => {
                let _ = ev.send(VoiceEvent::Error(format!("partial model: {e:#} (using main model)")));
                None
            }
        })
    };
    let _ = ev.send(VoiceEvent::Ready { load_ms: t0.elapsed().as_millis() as u64 });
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
            match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => break,
            }
        };
        match cmd {
            Some(Cmd::Shutdown) => break,
            Some(Cmd::Begin { cap, frozen, epoch }) => {
                if let Some(old) = active.take() {
                    old.cap.request_stop();
                    old.cap.join();
                }
                active = Some(Active { cap, frozen, epoch, last_partial: Instant::now(), last_text: String::new() });
            }
            Some(Cmd::Cancel) => {
                if let Some(a) = active.take() {
                    a.cap.request_stop();
                    a.cap.join();
                }
                // Any in-flight pass was aborted via the epoch; its job was already dropped.
                pending.store(0, Ordering::SeqCst);
            }
            Some(Cmd::Stop) => {
                if let Some(a) = active.take() {
                    a.cap.request_stop();
                    let raw = a.cap.join();
                    finalize(&cfg, &mut tr, &ev, &epoch, a.epoch, &raw, &shutting_down);
                }
                pending.fetch_sub(1, Ordering::SeqCst);
            }
            None => {}
        }
        // Partial pass: only when idle in the command queue, one at a time (we are the only runner).
        if let (Some(a), Some(iv)) = (active.as_mut(), interval) {
            if a.last_partial.elapsed() >= iv
                && !a.frozen.load(Ordering::SeqCst)
                && !shutting_down.load(Ordering::SeqCst)
            {
                let raw = a.cap.snapshot();
                if raw.len() as f32 / 16_000.0 >= cfg.min_press_secs.max(0.5) {
                    if let Some(audio) = prepare_utterance(&raw) {
                        let r = ptr.as_mut().unwrap_or(&mut tr).transcribe_abortable(&audio, Some(epoch.clone()), Some(a.frozen.clone()));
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
    drop(ptr);
    drop(tr);
    if let Some(a) = active {
        a.cap.request_stop();
        a.cap.join();
    }
}

fn finalize(
    cfg: &VoiceConfig,
    tr: &mut Transcriber,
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
    if let Some(path) = std::env::var_os("EMBER_VOICE_DUMP") {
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
    match tr.transcribe_abortable(&audio, Some(epoch.clone()), Some(shutting_down.clone())) {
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
        assert_eq!(models_dir_in(Some(O::from("/x/data")), Some(O::from("/h"))), PathBuf::from("/x/data/ember/models"));
        assert_eq!(models_dir_in(None, Some(O::from("/h"))), PathBuf::from("/h/.local/share/ember/models"));
        assert_eq!(models_dir_in(Some(O::from("")), Some(O::from("/h"))), PathBuf::from("/h/.local/share/ember/models"));
        assert_eq!(models_dir_in(Some(O::from("rel")), Some(O::from("/h"))), PathBuf::from("/h/.local/share/ember/models"));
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
}
