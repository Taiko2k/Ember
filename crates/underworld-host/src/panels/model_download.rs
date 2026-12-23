//! In-headset download of the speech models. A dictate press with a model missing offers the
//! download on a notice (three sizes plus "Not now"); a choice starts a worker-thread download
//! ([`underworld_voice::models::Download`]) with progress and Cancel above the dashboard's notification
//! area. The download goes on while the dashboard is closed. When
//! a file lands the app is asked to (re)load the speech models without restarting Underworld.
//!
//! This file holds the state machine and the notice texts; the app wires the effects
//! ([`Effect`]) to the voice controller and the settings.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use underworld_voice::models::{self, Download, Event, Item, ModelSize, ModelSpec, Progress};

use super::notice::{Notice, Notices};

/// Key of the flow's notice in [`Notices`].
pub const KEY: &str = "voice-models";
/// Key of the short "Dictation ready" toast.
pub const READY_KEY: &str = "voice-models-ready";

const READY_SHOWN: Duration = Duration::from_secs(3);
/// An unanswered offer goes away after this (the next dictate press offers it again).
const OFFER_SHOWN: Duration = Duration::from_secs(90);

/// What the app has to do for the flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Remember the chosen main model size (settings.toml `voice_model_size`).
    SaveSize(ModelSize),
    /// A model file arrived: load the speech models again (when no recording is going on).
    ReloadVoice,
}

/// What is fixed at start-up.
#[derive(Clone, Debug)]
pub struct Setup {
    pub dir: PathBuf,
    /// Voice is on and real (not `--no-voice` / `--fake-voice`).
    pub enabled: bool,
    /// `--voice-model` was given: the main model is the user's business.
    pub user_main: bool,
    /// The live-text model is wanted (not switched off or replaced on the command line).
    pub want_partial: bool,
    pub base_url: String,
}

enum Phase {
    Idle,
    Offer { until: Instant },
    Running { dl: Download, last: Option<Progress>, cancelling: bool },
    Failed(String),
}

pub struct ModelFlow {
    setup: Setup,
    /// The backend's default size (or the CPU's for `--voice-cpu`).
    default_size: ModelSize,
    saved: Option<ModelSize>,
    phase: Phase,
    /// "Not now" was pressed this session.
    declined: bool,
    /// The notice last pushed (so notices are only touched when it changes).
    pushed: Option<Notice>,
    toast: Option<(Notice, Instant)>,
    toast_shown: bool,
}

pub fn fmt_size(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else {
        format!("{} MB", (bytes as f64 / 1e6).round() as u64)
    }
}

fn fmt_speed(bps: f64) -> String {
    if bps >= 1e6 {
        format!("{:.0} MB/s", bps / 1e6)
    } else {
        format!("{:.0} KB/s", bps / 1e3)
    }
}

/// "512 / 1600 MB · 12 MB/s" (the speed is left out until measured).
pub fn progress_text(done: u64, total: u64, bps: f64) -> String {
    let mb = |b: u64| (b as f64 / 1e6).round() as u64;
    let head = format!("{} / {} MB", mb(done), mb(total));
    if bps >= 1000.0 { format!("{head} · {}", fmt_speed(bps)) } else { head }
}

fn size_name(s: ModelSize) -> &'static str {
    match s {
        ModelSize::Large => "Large",
        ModelSize::Medium => "Medium",
        ModelSize::Small => "Small",
    }
}

impl ModelFlow {
    pub fn new(setup: Setup, backend: &str, saved: Option<ModelSize>) -> Self {
        Self { setup, default_size: ModelSize::default_for(backend), saved, phase: Phase::Idle, declined: false, pushed: None, toast: None, toast_shown: false }
    }

    /// The main model size in use: the saved choice, else the backend's default.
    pub fn size(&self) -> ModelSize {
        self.saved.unwrap_or(self.default_size)
    }

    #[allow(dead_code)] // tests
    pub fn downloading(&self) -> bool {
        matches!(self.phase, Phase::Running { .. })
    }

    /// A main model is in the models folder (any size), or the user named their own.
    fn main_available(&self) -> bool {
        self.setup.user_main || ModelSize::ALL.iter().any(|m| self.setup.dir.join(m.spec().name).is_file())
    }

    /// Files to fetch for `size` (the live-text model first).
    fn plan(&self, size: ModelSize) -> Vec<ModelSpec> {
        let want_main = !self.main_available();
        models::missing_in(&self.setup.dir, size, self.setup.want_partial, want_main)
    }

    /// Whether anything is worth offering.
    pub fn something_missing(&self) -> bool {
        self.setup.enabled && !self.plan(self.size()).is_empty()
    }

    /// A dictate / agent press. `voice_up`: the speech models are loaded (dictation works).
    pub fn on_press(&mut self, voice_up: bool, now: Instant) {
        if !matches!(self.phase, Phase::Idle) || !self.something_missing() {
            return;
        }
        if self.declined && voice_up {
            return;
        }
        self.phase = Phase::Offer { until: now + OFFER_SHOWN };
    }

    /// A notice button was pressed.
    pub fn click(&mut self, id: &str) -> Vec<Effect> {
        let mut fx = Vec::new();
        match (&self.phase, id) {
            (Phase::Offer { .. }, "later") | (Phase::Failed(_), "later") => {
                self.declined = true;
                self.phase = Phase::Idle;
            }
            (Phase::Offer { .. }, "partial") => self.start(self.size()),
            (Phase::Offer { .. }, id) if id.starts_with("size:") => {
                if let Some(size) = ModelSize::parse(&id["size:".len()..]) {
                    self.saved = Some(size);
                    fx.push(Effect::SaveSize(size));
                    self.start(size);
                }
            }
            (Phase::Failed(_), "retry") => self.start(self.size()),
            (Phase::Running { dl, .. }, "cancel") => {
                dl.cancel();
                if let Phase::Running { cancelling, .. } = &mut self.phase {
                    *cancelling = true;
                }
            }
            _ => {}
        }
        fx
    }

    fn start(&mut self, size: ModelSize) {
        let specs = self.plan(size);
        if specs.is_empty() {
            self.phase = Phase::Idle;
            return;
        }
        let items: Vec<Item> = specs.iter().map(|s| Item::from_spec(s, &self.setup.base_url)).collect();
        log::info!("[models] downloading {} into {}", specs.iter().map(|s| s.name).collect::<Vec<_>>().join(", "), self.setup.dir.display());
        self.phase = Phase::Running { dl: Download::start(self.setup.dir.clone(), items), last: None, cancelling: false };
    }

    /// Once per frame: drains download events, updates the notices. `visible`: the dashboard is
    /// open (buttons can only be pressed then); `voice_up`: dictation works right now.
    pub fn tick(&mut self, now: Instant, visible: bool, voice_up: bool, notices: &mut Notices) -> Vec<Effect> {
        let mut fx = Vec::new();
        let mut next: Option<Phase> = None;
        if let Phase::Running { dl, last, .. } = &mut self.phase {
            for e in dl.poll() {
                match e {
                    Event::Progress(p) => *last = Some(p),
                    Event::FileDone { name } => {
                        log::info!("[models] {name} is in place");
                        fx.push(Effect::ReloadVoice);
                        let more = last.as_ref().is_some_and(|p| p.index + 1 < p.files);
                        if name == models::PARTIAL.name && !voice_up && more {
                            self.toast = Some((Notice::new("Dictation ready", "Using the English live-text model until the main model has downloaded."), now + READY_SHOWN));
                            self.toast_shown = false;
                        } else if name != models::PARTIAL.name {
                            self.toast = Some((Notice::new("Dictation ready", "The speech models are installed."), now + READY_SHOWN));
                            self.toast_shown = false;
                        }
                    }
                    Event::Finished => next = Some(Phase::Idle),
                    Event::Cancelled => next = Some(Phase::Idle),
                    Event::Failed { reason } => next = Some(Phase::Failed(reason)),
                }
            }
        }
        if let Some(p) = next {
            self.phase = p;
        }
        if let Phase::Offer { until } = self.phase {
            if now >= until {
                self.phase = Phase::Idle;
            }
        }
        self.update_notices(now, visible, notices);
        fx
    }

    fn current_notice(&self, visible: bool) -> Option<Notice> {
        match &self.phase {
            Phase::Idle | Phase::Running { .. } => None,
            Phase::Offer { .. } if !visible => Some(Notice::new("Speech models missing", "Open the Underworld dashboard to download them.")),
            Phase::Offer { .. } => Some(self.offer_notice()),
            Phase::Failed(_) if !visible => None,
            Phase::Failed(reason) => Some(
                Notice::new("Speech model download failed", format!("{}. A partial download is kept and resumes on retry.", capitalise(reason)))
                    .button("retry", "Retry", None, true)
                    .button("later", "Not now", None, false),
            ),
        }
    }

    pub fn progress(&self) -> Option<Notice> {
        let Phase::Running { last, cancelling, .. } = &self.phase else { return None };
        Some(self.progress_notice(last.as_ref(), *cancelling))
    }

    fn update_notices(&mut self, now: Instant, visible: bool, notices: &mut Notices) {
        let toast_up = match &self.toast {
            Some((n, until)) if now < *until => {
                if !self.toast_shown {
                    notices.set_for(READY_KEY, n.clone(), *until);
                    self.toast_shown = true;
                }
                true
            }
            _ => {
                self.toast = None;
                false
            }
        };
        let want = self.current_notice(visible);
        // While the toast is up, keep off the top spot: a (re)set would cover it.
        if want == self.pushed || (toast_up && want.is_some()) {
            return;
        }
        match &want {
            Some(n) => notices.set(KEY, n.clone()),
            None => notices.clear(KEY),
        }
        self.pushed = want;
    }

    /// The offer: sizes to choose from (or just the live-text model).
    pub fn offer_notice(&self) -> Notice {
        let partial_missing = self.setup.want_partial && !self.setup.dir.join(models::PARTIAL.name).is_file();
        let partial = models::PARTIAL;
        if self.main_available() {
            return Notice::new("Download the live-text model?", format!("Live text while you speak uses {} ({}). Dictation works without it.", partial.name, fmt_size(partial.bytes)))
                .button("partial", format!("Download · {}", fmt_size(partial.bytes)), None, true)
                .button("later", "Not now", None, false);
        }
        let extra = if partial_missing { partial.bytes } else { 0 };
        let totals: Vec<String> = ModelSize::ALL.iter().map(|s| format!("{} {}", size_name(*s), fmt_size(s.spec().bytes + extra))).collect();
        let body = if partial_missing {
            format!("Dictation needs speech models. Underworld downloads the live-text model first ({}, {}), then the main model you pick. Totals: {}.", partial.name, fmt_size(partial.bytes), totals.join(", "))
        } else {
            format!("Dictation needs a main speech model. Pick a size to download: {}.", totals.join(", "))
        };
        let rec = self.size();
        let mut n = Notice::new("Download speech models?", body);
        for s in ModelSize::ALL {
            let hint = (s == rec).then_some("recommended");
            n = n.button(&format!("size:{}", s.as_str()), format!("{} · {}", size_name(s), fmt_size(s.spec().bytes)), hint, s == rec);
        }
        n.button("later", "Not now", None, false)
    }

    fn progress_notice(&self, p: Option<&Progress>, cancelling: bool) -> Notice {
        let Some(p) = p else {
            let body = if cancelling { "Cancelling…" } else { "Connecting…" };
            let notice = Notice::new("Downloading speech models", body).progress(0.0, "");
            return if cancelling { notice } else { notice.button("cancel", "Cancel", None, false) };
        };
        let what = if p.name == models::PARTIAL.name { "Live-text model".to_string() } else { format!("Main model ({})", main_label(&p.name)) };
        let body = if cancelling {
            "Cancelling…".to_string()
        } else if p.verifying {
            format!("{what}, file {} of {}: checking it", p.index + 1, p.files)
        } else {
            format!("{what}, file {} of {}", p.index + 1, p.files)
        };
        let frac = if p.total == 0 { 0.0 } else { p.done as f32 / p.total as f32 };
        let n = Notice::new("Downloading speech models", body).progress(frac, progress_text(p.done, p.total, p.bytes_per_sec));
        if cancelling { n } else { n.button("cancel", "Cancel", None, false) }
    }
}

fn main_label(file: &str) -> &'static str {
    ModelSize::ALL.iter().find(|s| s.spec().name == file).map(|s| size_name(*s)).unwrap_or("custom")
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("underworld-flow-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn setup(d: &PathBuf) -> Setup {
        // Nothing listens on port 1: a started download fails at once.
        Setup { dir: d.clone(), enabled: true, user_main: false, want_partial: true, base_url: "http://127.0.0.1:1".into() }
    }

    fn labels(n: &Notice) -> Vec<(String, Option<String>)> {
        n.buttons.iter().map(|b| (b.label.clone(), b.hint.clone())).collect()
    }

    #[test]
    fn progress_text_format() {
        assert_eq!(progress_text(512_000_000, 1_600_000_000, 12_300_000.0), "512 / 1600 MB · 12 MB/s");
        assert_eq!(progress_text(0, 148_000_000, 0.0), "0 / 148 MB");
        assert_eq!(progress_text(5_000_000, 10_000_000, 800_000.0), "5 / 10 MB · 800 KB/s");
        assert_eq!(fmt_size(1_624_555_275), "1.6 GB");
        assert_eq!(fmt_size(190_085_487), "190 MB");
    }

    #[test]
    fn offer_lists_the_three_sizes_and_marks_the_backend_default() {
        let d = dir("offer");
        for (backend, rec) in [("hip", "Large"), ("vulkan", "Medium"), ("cpu", "Small")] {
            let f = ModelFlow::new(setup(&d), backend, None);
            let n = f.offer_notice();
            assert_eq!(n.title, "Download speech models?");
            let l = labels(&n);
            assert_eq!(l.len(), 4);
            assert_eq!(l[0].0, "Large · 1.6 GB");
            assert_eq!(l[1].0, "Medium · 574 MB");
            assert_eq!(l[2].0, "Small · 190 MB");
            assert_eq!(l[3].0, "Not now");
            for (label, hint) in &l[..3] {
                assert_eq!(hint.as_deref() == Some("recommended"), label.starts_with(rec), "{backend}: {label}");
            }
            assert!(n.body.contains("ggml-base.en.bin") && n.body.contains("Large 1.8 GB"), "{}", n.body);
        }
        // a saved choice becomes the recommended one
        let f = ModelFlow::new(setup(&d), "hip", Some(ModelSize::Small));
        assert_eq!(labels(&f.offer_notice())[2].1.as_deref(), Some("recommended"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn nothing_to_offer_when_models_are_there_or_voice_is_off() {
        let d = dir("have");
        let mut f = ModelFlow::new(setup(&d), "hip", None);
        std::fs::write(d.join(models::PARTIAL.name), b"x").unwrap();
        std::fs::write(d.join(models::SMALL.name), b"x").unwrap(); // another size counts
        assert!(!f.something_missing());
        f.on_press(false, Instant::now());
        assert!(matches!(f.phase, Phase::Idle));
        let mut off = setup(&d);
        off.enabled = false;
        std::fs::remove_file(d.join(models::PARTIAL.name)).unwrap();
        assert!(!ModelFlow::new(off, "hip", None).something_missing());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn voice_model_flag_offers_only_the_partial_model() {
        let d = dir("flag");
        let mut s = setup(&d);
        s.user_main = true;
        let f = ModelFlow::new(s.clone(), "hip", None);
        assert_eq!(f.plan(ModelSize::Large).iter().map(|m| m.name).collect::<Vec<_>>(), [models::PARTIAL.name]);
        let n = f.offer_notice();
        assert_eq!(labels(&n).iter().map(|l| l.0.clone()).collect::<Vec<_>>(), ["Download · 148 MB", "Not now"]);
        // partial switched off too: nothing at all
        s.want_partial = false;
        assert!(!ModelFlow::new(s, "hip", None).something_missing());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn plan_puts_the_partial_model_first() {
        let d = dir("plan");
        let f = ModelFlow::new(setup(&d), "vulkan", None);
        let names: Vec<_> = f.plan(f.size()).iter().map(|m| m.name).collect();
        assert_eq!(names, [models::PARTIAL.name, models::MEDIUM.name]);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn not_now_dismisses_and_only_nags_when_dictation_is_down() {
        let d = dir("later");
        let mut f = ModelFlow::new(setup(&d), "hip", None);
        let mut ns = Notices::new();
        let t = Instant::now();
        f.on_press(false, t);
        f.tick(t, true, false, &mut ns);
        assert_eq!(ns.current().map(|n| n.title.as_str()), Some("Download speech models?"));
        assert!(f.click("later").is_empty());
        f.tick(t, true, false, &mut ns);
        assert_eq!(ns.current(), None);
        f.on_press(true, t); // dictation works (e.g. on the live-text model): quiet
        assert!(matches!(f.phase, Phase::Idle));
        f.on_press(false, t); // dictation is down: offer again
        assert!(matches!(f.phase, Phase::Offer { .. }));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn closed_dashboard_hides_the_buttons() {
        let d = dir("closed");
        let mut f = ModelFlow::new(setup(&d), "hip", None);
        let mut ns = Notices::new();
        let t = Instant::now();
        f.on_press(false, t);
        f.tick(t, false, false, &mut ns);
        let n = ns.current().unwrap();
        assert!(n.buttons.is_empty() && n.title == "Speech models missing");
        f.tick(t, true, false, &mut ns);
        assert_eq!(ns.current().unwrap().buttons.len(), 4);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn choosing_a_size_saves_it_and_a_failure_offers_retry() {
        let d = dir("choose");
        let mut f = ModelFlow::new(setup(&d), "hip", None);
        let mut ns = Notices::new();
        let t = Instant::now();
        f.on_press(false, t);
        let fx = f.click("size:medium");
        assert_eq!(fx, vec![Effect::SaveSize(ModelSize::Medium)]);
        assert_eq!(f.size(), ModelSize::Medium);
        assert!(f.downloading());
        // the unreachable server fails the job
        let mut fx = Vec::new();
        for _ in 0..200 {
            fx.extend(f.tick(Instant::now(), true, false, &mut ns));
            if matches!(f.phase, Phase::Failed(_)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(matches!(f.phase, Phase::Failed(_)), "{:?}", ns.current());
        let n = ns.current().unwrap();
        assert_eq!(n.title, "Speech model download failed");
        assert!(n.body.starts_with("Offline"), "{}", n.body);
        assert_eq!(n.buttons.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["retry", "later"]);
        assert!(fx.is_empty());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn progress_notice_shows_partial_then_main() {
        let d = dir("prog");
        let f = ModelFlow::new(setup(&d), "hip", None);
        let p = |name: &str, index, done| Progress { name: name.into(), index, files: 2, done, total: 1_772_519_486, bytes_per_sec: 12e6, verifying: false };
        let n = f.progress_notice(Some(&p(models::PARTIAL.name, 0, 50_000_000)), false);
        assert!(n.body.starts_with("Live-text model, file 1 of 2"));
        assert_eq!(n.progress.as_ref().unwrap().text, "50 / 1773 MB · 12 MB/s");
        assert_eq!(n.buttons[0].id, "cancel");
        let n = f.progress_notice(Some(&p(models::LARGE.name, 1, 900_000_000)), false);
        assert!(n.body.starts_with("Main model (Large), file 2 of 2"));
        let n = f.progress_notice(Some(&p(models::LARGE.name, 1, 900_000_000)), true);
        assert!(n.buttons.is_empty() && n.body == "Cancelling…");
        let _ = std::fs::remove_dir_all(d);
    }
}
