//! Voice (PLAN 4, "Priority track"): the gesture recogniser's dictate / agent start and stop
//! drive crates/ember-voice (PipeWire capture + whisper.cpp on ROCm). Nothing here blocks the
//! frame thread: the model loads on voice's worker thread and `poll` only drains events.
//!
//! One recording at a time. Each recording is a [`Job`] (mode, what the laser pointed at, the
//! context snapshot taken at the B press, the label shown in the widget). When the final text
//! arrives it becomes a [`Delivery`] for the app: type it into a window, hand it to a Ember
//! module, or send it to the agent. `--fake-voice` replaces the recogniser with a scripted one
//! (no microphone, no model) for tests without a headset.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use ember_voice::{Discard, Voice, VoiceConfig, VoiceEvent};

use crate::panels::notice::Notice;

/// Key of voice's notice in [`crate::panels::notice::Notices`].
pub const NOTICE_KEY: &str = "voice";
/// Key of the "no speech model" notice (dictate pressed with voice unavailable).
pub const NO_MODEL_KEY: &str = "voice-model";

/// The notice for a voice worker error (`None`: nothing to tell the user, e.g. the small
/// partial model failed and the main model is used instead).
pub fn error_notice(e: &str) -> Option<Notice> {
    let l = e.to_lowercase();
    if l.starts_with("partial model") {
        None
    } else if l.starts_with("pipewire") || l.starts_with("capture") {
        Some(Notice::new("Microphone unavailable", "Check that a microphone is connected and not muted."))
    } else if l.starts_with("model load") {
        Some(Notice::new("Speech model failed to load", "The model file may be damaged or incomplete. Download it again (see the README)."))
    } else if l.starts_with("model not loaded") {
        Some(Notice::new("Speech model not ready", "It is still loading. Try again in a moment."))
    } else {
        Some(Notice::new("Speech recognition failed", "Try again. If it keeps happening, restart Ember."))
    }
}

/// The notice for the voice worker's informational message.
pub fn info_notice(n: &str) -> Notice {
    if n.starts_with("Speech runs on the CPU") {
        Notice::new("Speech runs on the CPU", "The GPU backend is unavailable, so dictation is slower.")
    } else {
        Notice::new("Speech", n.to_string())
    }
}

/// The notice for dictate / agent pressed with no speech model.
pub fn no_model_notice(model: &std::path::Path) -> Notice {
    let name = model.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| ember_voice::MODEL_FILE.into());
    let dir = model.parent().map(|d| d.display().to_string()).unwrap_or_default();
    Notice::new("Speech model not found", format!("Dictation needs {name} in {dir}. See the README for where to get it."))
}

/// Where the laser pointed when the gesture started.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    /// A desktop window, at dashboard-monitor logical px.
    Window { x: f64, y: f64 },
    /// A module panel (a Ember text field later).
    Panel { module: u32, panel: u32, x: f32, y: f32 },
    Nothing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Dictate,
    Agent,
}

/// What the text is for. An agent request keeps what the laser pointed at when B was pressed;
/// dictation follows the laser while recording ([`VoiceCtl::aim`]) and keeps the window aimed
/// at on release while the text is transcribed. Released off any window, it goes back to the
/// window it started on.
#[derive(Debug, Clone)]
pub struct Job {
    pub mode: Mode,
    pub target: Target,
    /// `FocusWindow` / `TypeText` target (`win:<id>`), if the laser was on a window.
    pub window_id: Option<String>,
    /// Context snapshot id (`Recorder::snapshot`) from the B press.
    pub snapshot: u64,
    /// Widget label: "Files — ~/Documents", "Agent", ...
    pub label: String,
    /// The window (target, id, label) the laser was on at the B press.
    start: Option<(Target, String, String)>,
    stopped: Option<Instant>,
}

impl Job {
    pub fn new(mode: Mode, target: Target, window_id: Option<String>, snapshot: u64, label: String) -> Self {
        let start = window_id.clone().map(|id| (target, id, label.clone()));
        Self { mode, target, window_id, snapshot, label, start, stopped: None }
    }
}

/// Final text for a finished job.
#[derive(Debug, Clone)]
pub struct Delivery {
    pub job: Job,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Hidden,
    Recording,
    Transcribing,
    Final,
    /// No speech in the recording.
    Empty,
    Cancelled,
    Error,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Hidden => "hidden",
            Phase::Recording => "recording",
            Phase::Transcribing => "transcribing",
            Phase::Final => "final",
            Phase::Empty => "empty",
            Phase::Cancelled => "cancelled",
            Phase::Error => "error",
        }
    }
}

/// How long the widget stays after the end of a recording.
const FINAL_SHOWN: Duration = Duration::from_millis(2600);
const CANCEL_SHOWN: Duration = Duration::from_millis(1200);
const EMPTY_SHOWN: Duration = Duration::from_millis(1200);
/// Fallback: a stopped job with no `Text` / `Discarded` / `Error` is dropped after this.
const JOB_TIMEOUT: Duration = Duration::from_secs(10);

pub struct FakeVoice {
    phrase: String,
    started: Option<Instant>,
    stop_at: Option<Instant>,
    sent_words: usize,
    last_level: Instant,
    out: VecDeque<VoiceEvent>,
    pub ready_at: Instant,
    announced: bool,
    /// Recorded length at stop, checked against the minimum like the real worker does.
    recorded: Duration,
}

impl FakeVoice {
    fn new(phrase: &str) -> Self {
        Self { phrase: phrase.into(), started: None, stop_at: None, sent_words: 0, last_level: Instant::now(), out: VecDeque::new(), ready_at: Instant::now() + Duration::from_millis(300), announced: false, recorded: Duration::ZERO }
    }
}

enum Backend {
    Real(Voice),
    Fake(FakeVoice),
}

pub struct VoiceCtl {
    backend: Backend,
    pub ready: bool,
    cur: Option<Job>,
    queue: VecDeque<Job>,
    phase: Phase,
    phase_since: Instant,
    /// Recordings shorter than this produce nothing (ember-voice's `min_press_secs`).
    min_clip: Duration,
    rec_started: Instant,
    label: String,
    text: String,
    level: f32,
    note: String,
    /// One-time info from the voice worker (e.g. GPU fallback), shown with the first dictation.
    notice: String,
    /// A headset notice for the app to show ([`VoiceCtl::take_notice`]).
    host_notice: Option<Notice>,
    /// Bumped when the widget's JSON changes.
    pub rev: u64,
    last_json: String,
}

impl VoiceCtl {
    /// Loads the models on voice's worker thread (returns at once).
    pub fn new(cfg: VoiceConfig) -> Self {
        log::info!("[voice] loading {} (partials: {:?}) on the worker thread", cfg.model_path.display(), cfg.partial_model.as_ref().map(|p| p.display().to_string()));
        let min = Duration::from_secs_f32(cfg.min_press_secs.max(0.0));
        Self::with(Backend::Real(Voice::new(cfg)), min)
    }

    /// `--fake-voice`: scripted events, `phrase` is "recognised".
    pub fn fake(phrase: &str) -> Self {
        let min = Duration::from_secs_f32(VoiceConfig::default().min_press_secs);
        Self::with(Backend::Fake(FakeVoice::new(phrase)), min)
    }

    fn with(backend: Backend, min_clip: Duration) -> Self {
        let now = Instant::now();
        Self { backend, ready: false, cur: None, queue: VecDeque::new(), phase: Phase::Hidden, phase_since: now, min_clip, rec_started: now, label: String::new(), text: String::new(), level: 0.0, note: String::new(), notice: String::new(), host_notice: None, rev: 0, last_json: String::new() }
    }

    /// The newest failure or hint worth a headset notice (once).
    pub fn take_notice(&mut self) -> Option<Notice> {
        self.host_notice.take()
    }

    /// No recording or transcription is going on, and the voice is a real one.
    pub fn can_reload(&self) -> bool {
        !matches!(self.backend, Backend::Fake(_)) && !self.active() && self.queue.is_empty()
    }

    /// Loads the models of `cfg` on a fresh worker, replacing the old one (models just arrived or
    /// changed). Returns false, doing nothing, while a recording or transcription is going on.
    pub fn reload(&mut self, cfg: VoiceConfig) -> bool {
        if !self.can_reload() {
            return false;
        }
        log::info!("[voice] reloading {} (partials: {:?})", cfg.model_path.display(), cfg.partial_model.as_ref().map(|p| p.display().to_string()));
        let old = std::mem::replace(&mut self.backend, Backend::Real(Voice::new(cfg)));
        self.ready = false;
        // Dropping the old voice waits for its worker (up to seconds): not on the frame thread.
        let _ = std::thread::Builder::new().name("voice-reload".into()).spawn(move || drop(old));
        true
    }

    pub fn is_fake(&self) -> bool {
        matches!(self.backend, Backend::Fake(_))
    }

    pub fn set_fake_phrase(&mut self, p: &str) {
        if let Backend::Fake(f) = &mut self.backend {
            f.phrase = p.into();
        }
    }

    /// Recording (B held).
    pub fn active(&self) -> bool {
        self.cur.is_some()
    }

    /// Recording a dictation (not an agent request).
    pub fn dictating(&self) -> bool {
        self.cur.as_ref().is_some_and(|j| j.mode == Mode::Dictate)
    }

    /// Dictating: the text goes wherever the laser points when B is released, so the target
    /// follows the laser (called every frame while recording, and on the release frame).
    /// Off any window (empty space or a module panel) it is the window dictation started on,
    /// if there was one. No-op for agent requests.
    pub fn aim(&mut self, target: Target, window_id: Option<String>, label: String) {
        let Some(job) = self.cur.as_mut().filter(|j| j.mode == Mode::Dictate) else { return };
        let (target, window_id, label) = match (&window_id, &job.start) {
            (None, Some((t, id, l))) => (*t, Some(id.clone()), l.clone()),
            _ => (target, window_id, label),
        };
        if job.target == target && job.window_id == window_id && job.label == label {
            return;
        }
        job.target = target;
        job.window_id = window_id;
        job.label = label.clone();
        self.label = label;
    }

    pub fn begin(&mut self, job: Job) {
        if self.cur.is_some() {
            return;
        }
        log::info!("[voice] start {:?} -> {:?} (snapshot {})", job.mode, job.label, job.snapshot);
        self.label = job.label.clone();
        self.text.clear();
        self.note = std::mem::take(&mut self.notice);
        self.level = 0.0;
        self.rec_started = Instant::now();
        self.set_phase(Phase::Recording);
        match &mut self.backend {
            Backend::Real(v) => v.start(),
            Backend::Fake(f) => {
                f.started = Some(Instant::now());
                f.stop_at = None;
                f.sent_words = 0;
                f.announced = false;
            }
        }
        self.cur = Some(job);
    }

    /// B released: transcribe.
    pub fn end(&mut self) {
        let Some(mut job) = self.cur.take() else { return };
        let now = Instant::now();
        job.stopped = Some(now);
        let held = now.duration_since(self.rec_started);
        log::info!("[voice] stop ({:?}) after {} ms", job.mode, held.as_millis());
        match &mut self.backend {
            Backend::Real(v) => v.stop(),
            Backend::Fake(f) => {
                f.recorded = held;
                f.stop_at = Some(now + Duration::from_millis(350));
            }
        }
        let busy = !self.queue.is_empty();
        // The job stays queued so the worker's answer (`Discarded`) still pairs with it.
        self.queue.push_back(job);
        if held < self.min_clip && !busy {
            // Too short to say anything: the widget just goes away, nothing is typed or sent.
            self.text.clear();
            self.set_phase(Phase::Hidden);
        } else {
            self.set_phase(Phase::Transcribing);
        }
    }

    /// While B is held, A: discard everything.
    pub fn cancel(&mut self) {
        if self.cur.is_none() && self.queue.is_empty() {
            return;
        }
        log::info!("[voice] cancel");
        self.cur = None;
        self.queue.clear();
        match &mut self.backend {
            Backend::Real(v) => v.cancel(),
            Backend::Fake(f) => {
                f.started = None;
                f.stop_at = None;
                f.out.clear();
                f.out.push_back(VoiceEvent::Cancelled);
            }
        }
        self.set_phase(Phase::Cancelled);
    }

    fn set_phase(&mut self, p: Phase) {
        self.phase = p;
        self.phase_since = Instant::now();
    }

    /// Once per frame: drain events, advance the widget, return finished texts.
    pub fn poll(&mut self, now: Instant) -> Vec<Delivery> {
        let mut events: Vec<VoiceEvent> = Vec::new();
        match &mut self.backend {
            Backend::Real(v) => events.extend(v.events()),
            Backend::Fake(f) => {
                if !f.announced && now >= f.ready_at {
                    f.announced = true;
                    f.out.push_back(VoiceEvent::Ready { load_ms: 0 });
                }
                if let Some(t0) = f.started {
                    if now.duration_since(f.last_level) > Duration::from_millis(50) && f.stop_at.is_none() {
                        f.last_level = now;
                        let t = now.duration_since(t0).as_secs_f32();
                        f.out.push_back(VoiceEvent::Recording { level: (0.5 + 0.4 * (t * 7.0).sin() * (t * 2.3).cos()).clamp(0.0, 1.0) });
                        let words: Vec<&str> = f.phrase.split_whitespace().collect();
                        let n = ((t / 0.45) as usize).min(words.len());
                        if n > f.sent_words {
                            f.sent_words = n;
                            f.out.push_back(VoiceEvent::Partial(words[..n].join(" ")));
                        }
                    }
                    if let Some(s) = f.stop_at {
                        if now >= s {
                            f.started = None;
                            f.stop_at = None;
                            let audio_secs = f.recorded.as_secs_f32();
                            f.out.push_back(if f.recorded < self.min_clip {
                                VoiceEvent::Discarded { audio_secs, reason: Discard::TooShort }
                            } else if f.phrase.trim().is_empty() {
                                VoiceEvent::Discarded { audio_secs, reason: Discard::Silent }
                            } else {
                                VoiceEvent::Text(f.phrase.clone())
                            });
                        }
                    }
                }
                events.extend(f.out.drain(..));
            }
        }
        let mut done = Vec::new();
        for ev in events {
            match ev {
                VoiceEvent::Ready { load_ms } => {
                    self.ready = true;
                    log::info!("[voice] model ready ({load_ms} ms)");
                }
                VoiceEvent::Recording { level } => {
                    if self.phase == Phase::Recording {
                        self.level = level;
                    }
                }
                VoiceEvent::Partial(t) => {
                    if matches!(self.phase, Phase::Recording | Phase::Transcribing) {
                        self.text = t;
                    }
                }
                VoiceEvent::Transcribing | VoiceEvent::Stats { .. } => {}
                VoiceEvent::Text(t) => {
                    log::info!("[voice] text: {t:?}");
                    if let Some(job) = self.queue.pop_front() {
                        self.text = t.clone();
                        self.label = job.label.clone();
                        if self.cur.is_none() {
                            self.set_phase(Phase::Final);
                        }
                        done.push(Delivery { job, text: t });
                    }
                }
                VoiceEvent::Discarded { audio_secs, reason } => {
                    log::info!("[voice] {reason:?} recording ({audio_secs:.2} s): nothing delivered");
                    if self.queue.pop_front().is_some() && self.cur.is_none() && self.queue.is_empty() {
                        self.text.clear();
                        match reason {
                            Discard::TooShort => self.set_phase(Phase::Hidden),
                            Discard::Silent => {
                                self.note.clear();
                                self.set_phase(Phase::Empty);
                            }
                        }
                    }
                }
                VoiceEvent::Cancelled => {
                    if self.cur.is_none() {
                        self.set_phase(Phase::Cancelled);
                    }
                }
                VoiceEvent::Notice(n) => {
                    log::warn!("[voice] {n}");
                    self.host_notice = Some(info_notice(&n));
                    self.notice = n;
                }
                VoiceEvent::Error(e) => {
                    log::error!("[voice] {e}");
                    if let Some(n) = error_notice(&e) {
                        self.host_notice = Some(n);
                    }
                    self.note = e;
                    self.queue.pop_front();
                    if self.cur.is_none() {
                        self.set_phase(Phase::Error);
                    }
                }
            }
        }
        // Silent or too-short recordings produce no text: drop stale jobs, hide the widget.
        while self.queue.front().is_some_and(|j| j.stopped.is_some_and(|t| now.duration_since(t) > JOB_TIMEOUT)) {
            self.queue.pop_front();
            if self.cur.is_none() && self.queue.is_empty() {
                self.text.clear();
                self.set_phase(Phase::Hidden);
            }
        }
        let shown = match self.phase {
            Phase::Final => Some(FINAL_SHOWN),
            Phase::Cancelled => Some(CANCEL_SHOWN),
            Phase::Empty => Some(EMPTY_SHOWN),
            Phase::Error => Some(FINAL_SHOWN),
            _ => None,
        };
        if shown.is_some_and(|d| now.duration_since(self.phase_since) > d) {
            self.set_phase(Phase::Hidden);
        }
        done
    }

    /// Text typed / sent, or why not: shown under the final text.
    pub fn note(&mut self, s: &str) {
        self.note = s.into();
    }

    /// Orb input while recording an agent request (and for dictation too: the orb listens).
    pub fn level(&self) -> f32 {
        if self.phase == Phase::Recording { self.level } else { 0.0 }
    }

    /// The widget state for the agent module; `Some` only when it changed (level is quantized).
    pub fn widget_json(&mut self) -> Option<String> {
        let v: Value = json!({
            "phase": self.phase.name(),
            "target": self.label,
            "text": self.text,
            "note": self.note,
            "level": (self.level * 12.0).round() / 12.0,
            "mode": self.cur.as_ref().map(|j| if j.mode == Mode::Agent { "agent" } else { "dictate" }),
        });
        let s = v.to_string();
        if s == self.last_json {
            return None;
        }
        self.last_json = s.clone();
        self.rev += 1;
        Some(s)
    }

    pub fn phase_name(&self) -> &'static str {
        self.phase.name()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_map_to_hints() {
        let n = error_notice("pipewire: connect failed").unwrap();
        assert_eq!(n.title, "Microphone unavailable");
        assert_eq!(error_notice("capture: no device").unwrap(), n);
        assert_eq!(error_notice("model load: bad magic").unwrap().title, "Speech model failed to load");
        assert_eq!(error_notice("transcribe: oops").unwrap().title, "Speech recognition failed");
        assert!(error_notice("partial model: x (using main model)").is_none());
        assert_eq!(info_notice("Speech runs on the CPU (GPU backend unavailable): slower").title, "Speech runs on the CPU");
        let m = no_model_notice(std::path::Path::new("/d/models/ggml-large-v3-turbo.bin"));
        assert_eq!(m.title, "Speech model not found");
        assert!(m.body.contains("ggml-large-v3-turbo.bin in /d/models"));
    }

    fn job(mode: Mode) -> Job {
        Job::new(mode, Target::Nothing, None, 1, "Files — ~/Documents".into())
    }

    fn pump(v: &mut VoiceCtl, ms: u64) -> Vec<Delivery> {
        let end = Instant::now() + Duration::from_millis(ms);
        let mut out = Vec::new();
        while Instant::now() < end {
            out.extend(v.poll(Instant::now()));
            std::thread::sleep(Duration::from_millis(10));
        }
        out
    }

    #[test]
    fn fake_dictation_flow() {
        let mut v = VoiceCtl::fake("hello from the headset");
        v.begin(job(Mode::Dictate));
        pump(&mut v, 1200);
        let w: Value = serde_json::from_str(&v.widget_json().unwrap()).unwrap();
        assert_eq!(w["phase"], "recording");
        assert!(w["text"].as_str().unwrap().starts_with("hello"));
        v.end();
        let d = pump(&mut v, 800);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].text, "hello from the headset");
        assert_eq!(v.phase_name(), "final");
    }

    #[test]
    fn short_clip_hides_at_once_and_delivers_nothing() {
        let mut v = VoiceCtl::fake("should not be typed");
        v.begin(job(Mode::Agent));
        pump(&mut v, 100);
        v.end();
        assert_eq!(v.phase_name(), "hidden");
        let d = pump(&mut v, 700);
        assert!(d.is_empty());
        assert_eq!(v.phase_name(), "hidden");
        assert!(v.queue.is_empty(), "the discarded job is dropped, not left to time out");
    }

    #[test]
    fn silent_clip_says_nothing_heard() {
        let mut v = VoiceCtl::fake("   ");
        v.begin(job(Mode::Dictate));
        pump(&mut v, 500);
        v.end();
        assert_eq!(v.phase_name(), "transcribing");
        let d = pump(&mut v, 600);
        assert!(d.is_empty());
        assert_eq!(v.phase_name(), "empty");
        pump(&mut v, 1300);
        assert_eq!(v.phase_name(), "hidden");
    }

    #[test]
    fn dictation_target_follows_the_laser_until_release() {
        let mut v = VoiceCtl::fake("hello there");
        v.begin(job(Mode::Dictate));
        pump(&mut v, 400);
        v.aim(Target::Window { x: 10.0, y: 20.0 }, Some("win:2".into()), "Console".into());
        v.end();
        // pointing elsewhere after release changes nothing
        v.aim(Target::Nothing, None, "Nothing under the laser".into());
        let d = pump(&mut v, 600);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].job.window_id.as_deref(), Some("win:2"));
        assert_eq!(d[0].job.label, "Console");
    }

    #[test]
    fn dictation_released_off_any_window_returns_to_the_starting_one() {
        let start = Target::Window { x: 5.0, y: 6.0 };
        let mut v = VoiceCtl::fake("hello there");
        v.begin(Job::new(Mode::Dictate, start, Some("win:1".into()), 1, "Files".into()));
        // another window still wins while the laser is on it
        v.aim(Target::Window { x: 10.0, y: 20.0 }, Some("win:2".into()), "Console".into());
        assert_eq!(v.cur.as_ref().unwrap().window_id.as_deref(), Some("win:2"));
        for off in [Target::Panel { module: 1, panel: 1, x: 0.0, y: 0.0 }, Target::Nothing] {
            v.aim(off, None, "elsewhere".into());
            let j = v.cur.as_ref().unwrap();
            assert_eq!((j.target, j.window_id.as_deref(), j.label.as_str()), (start, Some("win:1"), "Files"));
            assert_eq!(v.label, "Files");
        }
    }

    #[test]
    fn dictation_started_and_released_off_any_window_has_no_target() {
        let mut v = VoiceCtl::fake("hello there");
        v.begin(job(Mode::Dictate));
        v.aim(Target::Window { x: 10.0, y: 20.0 }, Some("win:2".into()), "Console".into());
        v.aim(Target::Nothing, None, "Nothing under the laser".into());
        let j = v.cur.as_ref().unwrap();
        assert_eq!((j.target, j.window_id.as_deref()), (Target::Nothing, None));
    }

    #[test]
    fn agent_target_stays_at_the_press() {
        let mut v = VoiceCtl::fake("dim the sky");
        v.begin(job(Mode::Agent));
        v.aim(Target::Window { x: 1.0, y: 1.0 }, Some("win:9".into()), "Files".into());
        pump(&mut v, 400);
        v.end();
        let d = pump(&mut v, 600);
        assert_eq!(d[0].job.window_id, None);
    }

    #[test]
    fn cancel_delivers_nothing() {
        let mut v = VoiceCtl::fake("never typed");
        v.begin(job(Mode::Agent));
        pump(&mut v, 400);
        v.cancel();
        let d = pump(&mut v, 800);
        assert!(d.is_empty());
        assert_eq!(v.phase_name(), "cancelled");
        assert!(!v.active());
    }
}
