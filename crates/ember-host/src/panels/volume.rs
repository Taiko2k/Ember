//! Speaker volume and mute for the dashboard's volume panel (TODO "Settings: component
//! toggles"; FEATURES 8.3's audio control, master output only): the desktop's default output
//! device, through `pactl` (PipeWire's PulseAudio interface) on a worker thread so the frame
//! loop never waits for a child process.
//!
//! Requests are coalesced newest-first: while the slider is dragged, only the latest volume is
//! applied. After every batch the worker reads the device back and reports it. The app polls
//! every [`POLL`] while the panel is shown, so changes made elsewhere (GNOME, media keys) show up.
//!
//! In: `CommandKind::Host` `audio.set_volume {"volume": 0..1}` and `audio.set_mute
//! {"muted": bool}` (capability `Other("audio")`). Out: the `Volume` bus signal,
//! `{"available": bool, "volume": 0..1.5, "muted": bool}`.

use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const SIGNAL: &str = "Volume";
pub const POLL: Duration = Duration::from_millis(1500);
/// pactl accepts more than 100%; the panel's slider stops at 100%, the readout shows the rest.
const MAX_SET: f32 = 1.0;
const SINK: &str = "@DEFAULT_SINK@";

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct State {
    pub available: bool,
    pub volume: f32,
    pub muted: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Batch {
    volume: Option<f32>,
    muted: Option<bool>,
}

enum Req {
    Volume(f32),
    Mute(bool),
    Poll,
}

pub struct Volume {
    tx: Sender<Req>,
    rx: Receiver<State>,
    next_poll: Instant,
    last: Option<State>,
}

impl Volume {
    pub fn spawn() -> Self {
        let (tx, req_rx) = mpsc::channel::<Req>();
        let (state_tx, rx) = mpsc::channel::<State>();
        let spawned = std::thread::Builder::new().name("volume".into()).spawn(move || worker(req_rx, state_tx));
        if let Err(e) = spawned {
            log::warn!("[volume] cannot start the worker ({e}); the volume panel shows no device");
        }
        Self { tx, rx, next_poll: Instant::now(), last: None }
    }

    /// `audio.*` host calls from the dashboard module.
    pub fn call(&mut self, name: &str, args_json: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            volume: Option<f32>,
            muted: Option<bool>,
        }
        let a: Args = serde_json::from_str(args_json).map_err(|e| format!("bad arguments: {e}"))?;
        let req = match name {
            "audio.set_volume" => {
                let v = a.volume.filter(|v| v.is_finite()).ok_or("volume must be a number")?;
                Req::Volume(v.clamp(0.0, MAX_SET))
            }
            "audio.set_mute" => Req::Mute(a.muted.ok_or("muted must be true or false")?),
            "audio.poll" => Req::Poll,
            other => return Err(format!("unknown host call {other}")),
        };
        self.tx.send(req).map_err(|_| "the volume worker stopped".to_string())?;
        Ok(String::new())
    }

    /// Once a frame: asks for a poll when due (only while `shown`) and returns the new state's
    /// JSON when it changed.
    pub fn tick(&mut self, now: Instant, shown: bool) -> Option<String> {
        if shown && now >= self.next_poll {
            self.next_poll = now + POLL;
            let _ = self.tx.send(Req::Poll);
        }
        let mut latest = None;
        while let Ok(s) = self.rx.try_recv() {
            latest = Some(s);
        }
        let s = latest.filter(|s| Some(*s) != self.last)?;
        self.last = Some(s);
        serde_json::to_string(&s).ok()
    }

    /// The last state's JSON (sent to a freshly loaded module).
    pub fn last_json(&self) -> Option<String> {
        self.last.and_then(|s| serde_json::to_string(&s).ok())
    }

    /// Poll at the next tick (the panel was just turned on).
    pub fn poll_soon(&mut self) {
        self.next_poll = Instant::now();
    }
}

/// Folds queued requests into one batch: the newest volume and mute win.
fn fold(first: Req, rest: impl Iterator<Item = Req>) -> Batch {
    let mut b = Batch::default();
    for r in std::iter::once(first).chain(rest) {
        match r {
            Req::Volume(v) => b.volume = Some(v),
            Req::Mute(m) => b.muted = Some(m),
            Req::Poll => {}
        }
    }
    b
}

fn worker(rx: Receiver<Req>, tx: Sender<State>) {
    let mut warned = false;
    while let Ok(first) = rx.recv() {
        let b = fold(first, std::iter::from_fn(|| rx.try_recv().ok()));
        if let Some(v) = b.volume {
            let pct = format!("{}%", (v * 100.0).round() as i32);
            run(&["set-sink-volume", SINK, &pct], &mut warned);
        }
        if let Some(m) = b.muted {
            run(&["set-sink-mute", SINK, if m { "1" } else { "0" }], &mut warned);
        }
        let volume = run(&["get-sink-volume", SINK], &mut warned).as_deref().and_then(parse_volume);
        let muted = run(&["get-sink-mute", SINK], &mut warned).as_deref().and_then(parse_mute);
        let state = match (volume, muted) {
            (Some(volume), Some(muted)) => State { available: true, volume, muted },
            _ => State { available: false, volume: 0.0, muted: false },
        };
        if tx.send(state).is_err() {
            return;
        }
    }
}

/// Runs `pactl` in the C locale (its output is parsed); stdout on success.
fn run(args: &[&str], warned: &mut bool) -> Option<String> {
    let out = Command::new("pactl").args(args).env("LC_ALL", "C").output();
    match out {
        Ok(o) if o.status.success() => Some(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(o) => {
            if !*warned {
                *warned = true;
                log::warn!("[volume] pactl {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim());
            }
            None
        }
        Err(e) => {
            if !*warned {
                *warned = true;
                log::warn!("[volume] cannot run pactl ({e}); the volume panel shows no device");
            }
            None
        }
    }
}

/// `pactl get-sink-volume`: the mean of the channels' percentages, as 0..1(+).
/// `Volume: front-left: 26214 /  40% / -23.88 dB,   front-right: 26214 /  40% / -23.88 dB`
pub fn parse_volume(text: &str) -> Option<f32> {
    let line = text.lines().find(|l| l.trim_start().starts_with("Volume:"))?;
    let pcts: Vec<f32> = line
        .split('/')
        .filter_map(|part| part.trim().strip_suffix('%'))
        .filter_map(|n| n.trim().parse::<f32>().ok())
        .collect();
    (!pcts.is_empty()).then(|| pcts.iter().sum::<f32>() / pcts.len() as f32 / 100.0)
}

/// `pactl get-sink-mute`: `Mute: yes` / `Mute: no`.
pub fn parse_mute(text: &str) -> Option<bool> {
    let v = text.lines().find_map(|l| l.trim().strip_prefix("Mute:"))?.trim();
    match v {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pactl_output() {
        let stereo = "Volume: front-left: 26214 /  40% / -23.88 dB,   front-right: 32768 /  50% / -18.06 dB\n        balance 0.10\n";
        assert!((parse_volume(stereo).unwrap() - 0.45).abs() < 1e-6);
        assert_eq!(parse_volume("Volume: mono: 65536 / 100% / 0.00 dB\n"), Some(1.0));
        assert_eq!(parse_volume("Volume: front-left: 98304 / 150% / 10.57 dB, front-right: 98304 / 150% / 10.57 dB"), Some(1.5));
        assert_eq!(parse_volume("No such entity\n"), None);
        assert_eq!(parse_mute("Mute: yes\n"), Some(true));
        assert_eq!(parse_mute("Mute: no"), Some(false));
        assert_eq!(parse_mute("Stumm: nein"), None);
    }

    #[test]
    fn requests_fold_newest_first() {
        let b = fold(Req::Volume(0.2), [Req::Mute(true), Req::Volume(0.6), Req::Poll, Req::Mute(false)].into_iter());
        assert_eq!(b, Batch { volume: Some(0.6), muted: Some(false) });
        assert_eq!(fold(Req::Poll, std::iter::empty()), Batch::default());
    }

    #[test]
    fn host_calls_are_checked() {
        let (tx, rx) = mpsc::channel();
        let (_stx, srx) = mpsc::channel();
        let mut v = Volume { tx, rx: srx, next_poll: Instant::now(), last: None };
        assert!(v.call("audio.set_volume", r#"{"volume":1.7}"#).is_ok());
        assert!(matches!(rx.try_recv(), Ok(Req::Volume(x)) if x == MAX_SET));
        assert!(v.call("audio.set_mute", r#"{"muted":true}"#).is_ok());
        assert!(matches!(rx.try_recv(), Ok(Req::Mute(true))));
        assert!(v.call("audio.set_volume", "{}").is_err());
        assert!(v.call("audio.set_mute", r#"{"muted":1}"#).is_err());
        assert!(v.call("audio.explode", "{}").is_err());
        // Polls only while shown, at most every POLL.
        let t = Instant::now();
        v.next_poll = t;
        assert!(v.tick(t, false).is_none());
        assert!(rx.try_recv().is_err());
        v.tick(t, true);
        assert!(matches!(rx.try_recv(), Ok(Req::Poll)));
        v.tick(t + Duration::from_millis(100), true);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn state_is_reported_once_per_change() {
        let (tx, _rx) = mpsc::channel();
        let (stx, srx) = mpsc::channel();
        let mut v = Volume { tx, rx: srx, next_poll: Instant::now() + POLL, last: None };
        let s = State { available: true, volume: 0.4, muted: false };
        stx.send(s).unwrap();
        let j = v.tick(Instant::now(), true).unwrap();
        assert_eq!(j, r#"{"available":true,"volume":0.4,"muted":false}"#);
        stx.send(s).unwrap();
        assert!(v.tick(Instant::now(), true).is_none());
        assert_eq!(v.last_json().unwrap(), j);
    }
}
