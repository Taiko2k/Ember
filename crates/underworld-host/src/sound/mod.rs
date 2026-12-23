//! UI feedback sounds (TODO "Haptics and sounds for hover", FEATURES 7.5 key sounds): a soft
//! tick when the laser moves onto a control, a slightly stronger one on a click, a bright tick at
//! a slider detent (the window-scale 1×), a key click per on-screen keyboard press and a short
//! hiss when an object is dismissed ([`dismiss`]).
//!
//! The frame thread calls [`Sound::play`]; it only checks the settings and rate limits, then
//! hands the request to a PipeWire thread through a `pipewire::channel` (never blocks). That
//! thread owns one long-lived playback stream, "Underworld" (`media.role` Event, so GNOME's volume
//! controls see it), and mixes overlapping sounds ([`synth::Mixer`]). The sounds are synthesised
//! at start ([`synth`]), there are no asset files. The stream starts inactive, wakes on the
//! first sound and goes inactive again after a few idle seconds, so it does not keep the sink
//! awake. If PipeWire cannot be reached, this logs once and becomes a no-op.
//!
//! Hover and click sounds follow [`crate::haptics::Haptics::pulse`] (the same trigger points);
//! modules ask with `CommandKind::Sound` (the dashboard's mode/scale controls, the scale
//! detent, keyboard keys).
//!
//! Settings (command line): `--no-sounds` / `--sounds` (default on, except with `--headless`
//! or `--fake-aim`: self-tests stay silent), `--sound-volume X` (master gain, default 0.5),
//! `--no-hover-sound`, `--no-click-sound` (also the detent tick
//! and the dismissal), `--no-key-sounds`,
//! `--sound-hover G`, `--sound-click G`, `--sound-key G` (per-sound gain, default 1, 0..2).

mod dismiss;
pub mod synth;
mod pw_out;
// Not in use yet. Remove the attribute with the first use.
#[cfg_attr(not(test), expect(dead_code))]
pub mod player;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub use underworld_proto::SoundCue as Cue;
use synth::Play;

/// Every cue, in `Cue as usize` order.
pub const CUES: [Cue; 6] = [Cue::Hover, Cue::Click, Cue::Tick, Cue::Key, Cue::Shutter, Cue::Dismiss];

#[derive(Debug, Clone)]
pub struct SoundCfg {
    pub enabled: bool,
    pub hover_enabled: bool,
    /// Clicks, the detent tick, the shutter and what is dismissed.
    pub click_enabled: bool,
    pub key_enabled: bool,
    /// Master gain (0..1 is the useful range; the desktop's volume applies on top).
    pub volume: f32,
    pub hover: f32,
    pub click: f32,
    pub key: f32,
}

impl Default for SoundCfg {
    fn default() -> Self {
        Self { enabled: true, hover_enabled: true, click_enabled: true, key_enabled: true, volume: 0.5, hover: 1.0, click: 1.0, key: 1.0 }
    }
}

/// Minimum gap between two sounds of one cue (a laser sweeping over the dock, key repeat).
fn min_gap(cue: Cue) -> Duration {
    Duration::from_millis(match cue {
        Cue::Hover => 35,
        Cue::Click => 30,
        Cue::Tick => 25,
        Cue::Key => 15,
        Cue::Shutter => 300,
        Cue::Dismiss => 80,
    })
}

/// Pan towards the hand that asked (0 left, 1 right, anything else centred).
const HAND_PAN: f32 = 0.35;

enum Msg {
    Play(Play),
    Quit,
}

pub struct Sound {
    pub cfg: SoundCfg,
    tx: Option<pipewire::channel::Sender<Msg>>,
    dead: Arc<AtomicBool>,
    last: [Option<Instant>; CUES.len()],
    /// Sounds requested (passed the settings and rate limits), for the self-test state.
    pub requested: u64,
}

impl Sound {
    /// No output thread (sounds off, or tests). [`Sound::play`] still counts requests.
    pub fn silent(cfg: SoundCfg) -> Self {
        Self { cfg, tx: None, dead: Arc::new(AtomicBool::new(false)), last: [None; CUES.len()], requested: 0 }
    }

    /// Start the PipeWire output thread if sounds are on.
    pub fn spawn(cfg: SoundCfg) -> Self {
        let mut s = Self::silent(cfg);
        if !s.cfg.enabled {
            log::info!("[sound] UI sounds off");
            return s;
        }
        let (tx, rx) = pipewire::channel::channel::<Msg>();
        let dead = s.dead.clone();
        let spawned = std::thread::Builder::new().name("sound-out".into()).spawn(move || {
            if let Err(e) = pw_out::run(rx, dead.clone()) {
                log::warn!("[sound] no PipeWire playback ({e}); UI sounds off");
            }
            dead.store(true, Ordering::Relaxed);
        });
        match spawned {
            Ok(_) => s.tx = Some(tx),
            Err(e) => log::warn!("[sound] cannot start the output thread ({e}); UI sounds off"),
        }
        s
    }

    /// Play `cue`, panned towards `hand`. Never blocks.
    pub fn play(&mut self, hand: usize, cue: Cue) {
        let Some(p) = self.gate(hand, cue, Instant::now()) else { return };
        if self.dead.load(Ordering::Relaxed) {
            self.tx = None;
        }
        if let Some(tx) = &self.tx
            && tx.send(Msg::Play(p)).is_err()
        {
            self.tx = None;
        }
    }

    /// Settings and rate limit: what to play, if anything.
    fn gate(&mut self, hand: usize, cue: Cue, now: Instant) -> Option<Play> {
        let c = &self.cfg;
        let (on, gain) = match cue {
            Cue::Hover => (c.hover_enabled, c.hover),
            Cue::Click | Cue::Tick | Cue::Shutter | Cue::Dismiss => (c.click_enabled, c.click),
            Cue::Key => (c.key_enabled, c.key),
        };
        let gain = (gain * c.volume).clamp(0.0, 2.0);
        if !c.enabled || !on || gain.is_nan() || gain <= 0.0 {
            return None;
        }
        let last = &mut self.last[cue as usize];
        if last.is_some_and(|t| now.duration_since(t) < min_gap(cue)) {
            return None;
        }
        *last = Some(now);
        self.requested += 1;
        let pan = match hand {
            0 => -HAND_PAN,
            1 => HAND_PAN,
            _ => 0.0,
        };
        Some(Play { cue, pan, gain })
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Msg::Quit);
        }
    }
}

/// A gain value for `--sound-*`: 0..2.
pub fn parse_gain(s: &str) -> Result<f32, String> {
    let v: f32 = s.trim().parse().map_err(|_| format!("bad gain {s:?}"))?;
    if !(0.0..=2.0).contains(&v) {
        return Err("gain must be 0..2".into());
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cue_order_matches_the_index() {
        for (i, c) in CUES.iter().enumerate() {
            assert_eq!(*c as usize, i);
        }
    }

    #[test]
    fn settings_and_rate_limits() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut s = Sound::silent(SoundCfg::default());
        let p = s.gate(0, Cue::Hover, t).unwrap();
        assert_eq!((p.cue, p.pan, p.gain), (Cue::Hover, -HAND_PAN, 0.5));
        assert!(s.gate(1, Cue::Hover, ms(10)).is_none()); // too soon after the last hover
        assert!(s.gate(1, Cue::Click, ms(10)).is_some()); // other cues are independent
        assert!(s.gate(1, Cue::Hover, ms(40)).is_some());
        assert!(s.gate(2, Cue::Key, ms(40)).is_some_and(|p| p.pan == 0.0));
        assert_eq!(s.requested, 4);

        let mut off = Sound::silent(SoundCfg { enabled: false, ..Default::default() });
        assert!(CUES.iter().all(|c| off.gate(1, *c, t).is_none()));

        let mut s = Sound::silent(SoundCfg { hover_enabled: false, click_enabled: false, ..Default::default() });
        assert!(s.gate(1, Cue::Hover, t).is_none() && s.gate(1, Cue::Click, t).is_none() && s.gate(1, Cue::Tick, t).is_none());
        assert!(s.gate(1, Cue::Dismiss, t).is_none(), "it goes with the clicks");
        assert!(s.gate(1, Cue::Key, t).is_some());

        let mut s = Sound::silent(SoundCfg { key_enabled: false, volume: 0.8, click: 0.5, ..Default::default() });
        assert!(s.gate(1, Cue::Key, t).is_none());
        assert!((s.gate(1, Cue::Tick, t).unwrap().gain - 0.4).abs() < 1e-6);
        let mut mute = Sound::silent(SoundCfg { volume: 0.0, ..Default::default() });
        assert!(mute.gate(1, Cue::Click, t).is_none());

        // Several at once are one sound, and without a hand it is in the middle.
        let mut s = Sound::silent(SoundCfg { click: 0.5, ..Default::default() });
        let p = s.gate(2, Cue::Dismiss, t).unwrap();
        assert_eq!((p.pan, p.gain), (0.0, 0.25));
        assert!(s.gate(1, Cue::Dismiss, ms(20)).is_none());
    }

    #[test]
    fn silent_play_is_a_no_op() {
        let mut s = Sound::silent(SoundCfg::default());
        s.play(1, Cue::Key);
        assert_eq!(s.requested, 1);
    }

    /// Connects to the user's PipeWire and runs the stream with a zero-gain request: nothing is
    /// audible. Not run by default: `cargo test -p underworld-host -- --ignored pipewire_silent`.
    #[test]
    #[ignore]
    fn pipewire_silent_smoke() {
        let s = Sound::spawn(SoundCfg::default());
        let before = pw_out::CYCLES.load(Ordering::Relaxed);
        // Gain 0 passes the gate only through the raw path: send it directly.
        let p = Play { cue: Cue::Key, pan: 0.0, gain: 0.0 };
        for _ in 0..10 {
            if let Some(tx) = &s.tx {
                let _ = tx.send(Msg::Play(p));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!s.dead.load(Ordering::Relaxed), "PipeWire playback failed (see the log)");
        assert!(pw_out::CYCLES.load(Ordering::Relaxed) > before, "the stream never ran");
    }

    #[test]
    fn parse() {
        assert_eq!(parse_gain("0.3"), Ok(0.3));
        assert!(parse_gain("3").is_err() && parse_gain("x").is_err() && parse_gain("-1").is_err());
    }
}
