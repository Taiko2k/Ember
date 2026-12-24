//! Haptic feedback (PLAN 4 / TODO "Haptics and sounds for hover"). The frame loop and the modules
//! ask for pulses here; [`Haptics::take`] hands the ones that are due to the OpenXR action once
//! per frame. Hover and click pulses also play their UI sound ([`crate::sound`], own settings),
//! so the trigger points are shared; a module's own pulses ([`Haptics::custom`]) do not (modules
//! ask for sounds with `CommandKind::Sound`, forwarded by [`Haptics::sound`]).
//!
//! Settings (command line): `--no-haptics`, `--no-hover-haptics`, `--haptic-hover S,MS`,
//! `--haptic-click S,MS`, `--haptic-scale X` (global gain).

use std::time::{Duration, Instant};

use crate::sound::{Cue, Sound, SoundCfg};

/// A named kind of pulse; its strength and duration are settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The laser moved onto a new Halcyon control.
    Hover,
    /// The laser moved onto something else in the file manager page: a softer hover, as many files
    /// are close together there.
    FileHover,
    /// A click on a Halcyon control.
    Click,
    /// An object is dismissed: feels like a click and has its own sound.
    Dismiss,
    /// The agent needs the user (approval bubble appears).
    Attention,
    /// Something isn't possible: two short ones.
    Refused,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pulse {
    pub strength: f32,
    pub duration_ms: u32,
}

#[derive(Debug, Clone)]
pub struct HapticCfg {
    pub enabled: bool,
    pub hover_enabled: bool,
    pub hover: Pulse,
    pub click: Pulse,
    pub attention: Pulse,
    /// Global gain applied to every pulse, including those a module asks for.
    pub scale: f32,
}

impl Default for HapticCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            hover_enabled: true,
            hover: Pulse { strength: 0.12, duration_ms: 12 },
            click: Pulse { strength: 0.3, duration_ms: 25 },
            attention: Pulse { strength: 0.45, duration_ms: 60 },
            scale: 1.0,
        }
    }
}

/// How strong [`Kind::FileHover`] is, for a hover of 1.
const FILE_HOVER: f32 = 0.65;
/// Minimum gap between two pulses on one hand (a module cannot buzz the controller).
const MIN_GAP: Duration = Duration::from_millis(30);
/// From one pulse of a pair to the other.
const PAIR: Duration = Duration::from_millis(90);
/// A module's own pulses are limited to this.
const MAX_MS: u32 = 400;

pub struct Haptics {
    pub cfg: HapticCfg,
    last: [Option<Instant>; 2],
    due: Vec<(usize, f32, u32)>,
    /// The second pulse of a pair, and when.
    second: Vec<(Instant, usize)>,
    /// Pulses requested, for the self-test log / GetContext.
    pub requested: u64,
    /// The UI sounds that go with the pulses.
    pub sound: Sound,
}

impl Haptics {
    pub fn new(cfg: HapticCfg) -> Self {
        Self { cfg, last: [None; 2], due: Vec::new(), second: Vec::new(), requested: 0, sound: Sound::silent(SoundCfg { enabled: false, ..Default::default() }) }
    }

    /// Also play the UI sounds (see [`Sound::spawn`]).
    pub fn with_sound(mut self, sound: Sound) -> Self {
        self.sound = sound;
        self
    }

    /// A UI sound without a pulse (a module's `CommandKind::Sound`).
    pub fn sound(&mut self, hand: usize, cue: Cue) {
        self.sound.play(hand, cue);
    }

    /// A pulse of a named kind on `hand` (0 left, 1 right), with its sound.
    pub fn pulse(&mut self, hand: usize, kind: Kind) {
        match kind {
            Kind::Hover | Kind::FileHover => self.sound.play(hand, Cue::Hover),
            Kind::Click => self.sound.play(hand, Cue::Click),
            Kind::Dismiss => self.sound.play(hand, Cue::Dismiss),
            Kind::Attention | Kind::Refused => {}
        }
        if !self.cfg.enabled || (matches!(kind, Kind::Hover | Kind::FileHover) && !self.cfg.hover_enabled) {
            return;
        }
        let p = match kind {
            Kind::Hover => self.cfg.hover,
            Kind::FileHover => Pulse { strength: self.cfg.hover.strength * FILE_HOVER, ..self.cfg.hover },
            Kind::Click | Kind::Dismiss => self.cfg.click,
            Kind::Attention => self.cfg.attention,
            Kind::Refused => {
                self.second.push((Instant::now() + PAIR, hand));
                self.cfg.click
            }
        };
        self.custom(hand, p.strength, p.duration_ms);
    }

    /// A pulse with explicit values (a module's `CommandKind::Haptic`).
    pub fn custom(&mut self, hand: usize, strength: f32, duration_ms: u32) {
        if !self.cfg.enabled || hand > 1 || !strength.is_finite() {
            return;
        }
        let now = Instant::now();
        if self.last[hand].is_some_and(|t| now.duration_since(t) < MIN_GAP) {
            return;
        }
        self.last[hand] = Some(now);
        self.requested += 1;
        self.due.push((hand, (strength * self.cfg.scale).clamp(0.0, 1.0), duration_ms.clamp(1, MAX_MS)));
    }

    /// The pulses to play this frame.
    pub fn take(&mut self) -> Vec<(usize, f32, u32)> {
        let now = Instant::now();
        let (due, later) = std::mem::take(&mut self.second).into_iter().partition(|s: &(Instant, usize)| s.0 <= now);
        self.second = later;
        for (_, hand) in due {
            self.custom(hand, self.cfg.click.strength, self.cfg.click.duration_ms);
        }
        std::mem::take(&mut self.due)
    }
}

/// `--haptic-hover 0.12,12` -> a pulse.
pub fn parse_pulse(s: &str) -> Result<Pulse, String> {
    let (a, b) = s.split_once(',').ok_or("expected STRENGTH,MS (e.g. 0.12,12)")?;
    let strength: f32 = a.trim().parse().map_err(|_| "bad strength")?;
    let duration_ms: u32 = b.trim().parse().map_err(|_| "bad duration")?;
    if !(0.0..=1.0).contains(&strength) {
        return Err("strength must be 0..1".into());
    }
    Ok(Pulse { strength, duration_ms })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulses_are_gated_and_limited() {
        let mut h = Haptics::new(HapticCfg::default());
        h.pulse(1, Kind::Hover);
        h.pulse(1, Kind::Click); // within the minimum gap: dropped
        h.custom(0, 5.0, 10_000);
        let due = h.take();
        assert_eq!(due.len(), 2);
        assert_eq!(due[0], (1, 0.12, 12));
        assert_eq!(due[1], (0, 1.0, MAX_MS));
        assert!(h.take().is_empty());
        h.pulse(0, Kind::Refused);
        assert_eq!(h.take().len(), 0, "too soon after the last one");
        std::thread::sleep(PAIR);
        assert_eq!(h.take().len(), 1, "the second one");
        let mut off = Haptics::new(HapticCfg { enabled: false, ..Default::default() });
        off.pulse(1, Kind::Click);
        assert!(off.take().is_empty());
        let mut nh = Haptics::new(HapticCfg { hover_enabled: false, ..Default::default() });
        nh.pulse(1, Kind::Hover);
        nh.pulse(1, Kind::FileHover);
        nh.pulse(0, Kind::Click);
        assert_eq!(nh.take().len(), 1);
    }

    #[test]
    fn files_are_felt_more_softly_than_other_controls() {
        let mut h = Haptics::new(HapticCfg::default());
        h.pulse(0, Kind::Hover);
        h.pulse(1, Kind::FileHover);
        let due = h.take();
        assert!(due[1].1 > 0.0 && due[1].1 < due[0].1 && due[1].2 == due[0].2, "{due:?}");
    }

    #[test]
    fn pulses_share_their_sound() {
        // Haptics off: the sounds still follow the trigger points (silent: no output thread).
        let mut h = Haptics::new(HapticCfg { enabled: false, ..Default::default() }).with_sound(Sound::silent(SoundCfg::default()));
        h.pulse(1, Kind::Hover);
        h.pulse(0, Kind::Click);
        h.pulse(0, Kind::Attention);
        h.custom(0, 0.3, 20);
        h.sound(1, Cue::Key);
        assert!(h.take().is_empty());
        assert_eq!(h.sound.requested, 3);
    }

    #[test]
    fn parse() {
        assert_eq!(parse_pulse("0.2,15"), Ok(Pulse { strength: 0.2, duration_ms: 15 }));
        assert!(parse_pulse("2,15").is_err() && parse_pulse("x").is_err());
    }
}
