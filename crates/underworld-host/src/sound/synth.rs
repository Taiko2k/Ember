//! The UI sounds, synthesised once at start (no asset files), and the mixer that plays them.
//! Pure code: no PipeWire, no clock, so it is unit-tested.
//!
//! Every sound is a few tens of milliseconds long: a short raised-cosine attack (no click at the
//! start), an exponential decay and a short fade at the end (no click at the cut). The partials
//! are damped sines (the "pitch" of the tick) plus a little band-limited noise (its "texture").
//! Each cue has a few variants (slightly different pitch and noise) that the mixer rotates
//! through, so repeated ticks and key presses do not sound mechanical.

use super::{CUES, Cue, dismiss};

/// The playback rate the stream asks for; PipeWire converts if the device differs.
pub const RATE: u32 = 48_000;
/// Variants per cue.
pub const VARIANTS: usize = 4;
/// Voices beyond this drop the oldest (a laser sweep cannot pile up sound).
pub const MAX_VOICES: usize = 12;
/// A voice that could not start within this long is dropped (e.g. while the stream resumes).
pub const STALE_NS: u64 = 150_000_000;

const PITCH: [f32; VARIANTS] = [1.0, 0.972, 1.031, 0.988];

/// One damped sine partial: frequency (Hz), level, decay time constant (s).
struct Partial(f32, f32, f32);

/// The recipe of one cue.
struct Recipe {
    len_s: f32,
    attack_s: f32,
    partials: &'static [Partial],
    /// Noise: level, decay time constant (s), low-pass and high-pass corners (Hz).
    noise: (f32, f32, f32, f32),
    /// Peak amplitude after normalisation (before the volume settings).
    peak: f32,
}

fn recipe(cue: Cue) -> Recipe {
    match cue {
        // A soft, high, very short tick: barely there.
        Cue::Hover => Recipe {
            len_s: 0.020,
            attack_s: 0.0006,
            partials: &[Partial(2300.0, 1.0, 0.0035), Partial(4100.0, 0.25, 0.0015)],
            noise: (0.25, 0.0015, 6000.0, 1500.0),
            peak: 0.16,
        },
        // A rounder, slightly lower and longer tick with a little more body.
        Cue::Click => Recipe {
            len_s: 0.032,
            attack_s: 0.0005,
            partials: &[Partial(1450.0, 1.0, 0.0055), Partial(2900.0, 0.35, 0.0022), Partial(700.0, 0.3, 0.008)],
            noise: (0.35, 0.002, 5000.0, 800.0),
            peak: 0.30,
        },
        // A crisp detent: bright and very short.
        Cue::Tick => Recipe {
            len_s: 0.016,
            attack_s: 0.0003,
            partials: &[Partial(3200.0, 1.0, 0.0022), Partial(5400.0, 0.3, 0.001)],
            noise: (0.2, 0.001, 8000.0, 2500.0),
            peak: 0.24,
        },
        // A key: a short noisy "tack" over a low, quickly damped body.
        Cue::Key => Recipe {
            len_s: 0.038,
            attack_s: 0.0004,
            partials: &[Partial(520.0, 0.55, 0.009), Partial(1900.0, 0.3, 0.003)],
            noise: (1.0, 0.003, 4200.0, 600.0),
            peak: 0.30,
        },
        // A camera shutter: a bright "tk" and a slightly lower, longer "chk" (the second
        // part is added in `synth`), both mostly noise over a short wooden body.
        Cue::Shutter => Recipe {
            len_s: 0.150,
            attack_s: 0.0004,
            partials: &[Partial(1250.0, 0.5, 0.006), Partial(3100.0, 0.25, 0.003)],
            noise: (1.0, 0.006, 7000.0, 1400.0),
            peak: 0.34,
        },
        Cue::Dismiss => unreachable!("made in super::dismiss"),
    }
}

/// Small deterministic noise source (xorshift32), so the sounds are the same every run.
pub(super) struct Noise(pub(super) u32);

impl Noise {
    pub(super) fn next(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

/// One-pole low-pass coefficient for a corner frequency.
fn one_pole(corner_hz: f32, rate: f32) -> f32 {
    1.0 - (-2.0 * std::f32::consts::PI * corner_hz / rate).exp()
}

/// Synthesise one variant of a cue (mono, `rate` Hz).
pub fn synth(cue: Cue, variant: usize, rate: u32) -> Vec<f32> {
    if cue == Cue::Dismiss {
        return dismiss::synth(dismiss::IN_USE, variant, rate);
    }
    let r = recipe(cue);
    let fs = rate as f32;
    let pitch = PITCH[variant % VARIANTS];
    let n = (r.len_s * fs) as usize;
    let fade = ((0.002 * fs) as usize).min(n / 2).max(1);
    let mut noise = Noise(0x9e37_79b9 ^ ((cue as u32 + 1) * 7919 + variant as u32 * 104_729));
    let (n_level, n_tau, lp_hz, hp_hz) = r.noise;
    let (a_lp, a_hp) = (one_pole(lp_hz * pitch, fs), one_pole(hp_hz * pitch, fs));
    let (mut lp, mut hp_state) = (0.0f32, 0.0f32);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f32 / fs;
        // Band-limited noise: low-pass, then subtract a lower low-pass (= high-pass).
        lp += a_lp * (noise.next() - lp);
        hp_state += a_hp * (lp - hp_state);
        let mut s = n_level * (lp - hp_state) * (-t / n_tau).exp();
        for p in r.partials {
            s += p.1 * (2.0 * std::f32::consts::PI * p.0 * pitch * t).sin() * (-t / p.2).exp();
        }
        // Raised-cosine attack and end fade.
        let attack = if t < r.attack_s { 0.5 - 0.5 * (std::f32::consts::PI * t / r.attack_s).cos() } else { 1.0 };
        let tail = if i + fade >= n { 0.5 - 0.5 * (std::f32::consts::PI * (n - 1 - i) as f32 / fade as f32).cos() } else { 1.0 };
        out.push(s * attack * tail);
    }
    if cue == Cue::Shutter {
        // The second half of the shutter: the same click again, lower and softer, 55 ms later.
        let delay = (0.055 * fs) as usize;
        let first = out.clone();
        for (i, s) in first.iter().enumerate() {
            if let Some(o) = out.get_mut(i + delay) {
                *o += 0.7 * s;
            }
        }
    }
    let max = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if max > 0.0 {
        let g = r.peak / max;
        out.iter_mut().for_each(|s| *s *= g);
    }
    out
}

/// All variants of all cues at one rate.
pub struct Bank {
    clips: Vec<Vec<Vec<f32>>>,
}

impl Bank {
    pub fn new(rate: u32) -> Self {
        Self { clips: CUES.iter().map(|c| (0..VARIANTS).map(|v| synth(*c, v, rate)).collect()).collect() }
    }

    fn clip(&self, cue: Cue, variant: usize) -> &[f32] {
        &self.clips[cue as usize][variant % VARIANTS]
    }
}

/// A sound to start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Play {
    pub cue: Cue,
    /// -1 (left) .. 1 (right); constant-power pan.
    pub pan: f32,
    /// Linear gain (volume settings already applied).
    pub gain: f32,
}

struct Voice {
    cue: Cue,
    variant: usize,
    pos: usize,
    gl: f32,
    gr: f32,
    born_ns: u64,
}

/// Mixes the playing voices into interleaved f32 frames.
pub struct Mixer {
    bank: Bank,
    voices: Vec<Voice>,
    next_variant: [usize; CUES.len()],
}

impl Mixer {
    pub fn new(bank: Bank) -> Self {
        Self { bank, voices: Vec::with_capacity(MAX_VOICES), next_variant: [0; CUES.len()] }
    }

    /// Start a sound; `now_ns` is any monotonic clock, also used by [`Mixer::fill`].
    pub fn start(&mut self, p: Play, now_ns: u64) {
        if !(p.gain.is_finite() && p.gain > 0.0) {
            return;
        }
        if self.voices.len() >= MAX_VOICES {
            self.voices.remove(0);
        }
        let v = &mut self.next_variant[p.cue as usize];
        let variant = *v;
        *v = (*v + 1) % VARIANTS;
        let theta = (p.pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
        let g = p.gain.min(2.0) * std::f32::consts::SQRT_2;
        self.voices.push(Voice { cue: p.cue, variant, pos: 0, gl: g * theta.cos(), gr: g * theta.sin(), born_ns: now_ns });
    }

    pub fn idle(&self) -> bool {
        self.voices.is_empty()
    }

    /// Mix into `out` (interleaved, `channels` per frame; 1 = mono mixdown, 2+ = L, R, then
    /// silence). Overwrites `out`. Voices that never started within [`STALE_NS`] are dropped.
    pub fn fill(&mut self, out: &mut [f32], channels: usize, now_ns: u64) {
        out.fill(0.0);
        let channels = channels.max(1);
        let frames = out.len() / channels;
        let bank = &self.bank;
        self.voices.retain(|v| v.pos > 0 || now_ns.saturating_sub(v.born_ns) <= STALE_NS);
        for v in &mut self.voices {
            let clip = bank.clip(v.cue, v.variant);
            let n = (clip.len() - v.pos.min(clip.len())).min(frames);
            for (i, s) in clip[v.pos..v.pos + n].iter().enumerate() {
                let f = &mut out[i * channels..(i + 1) * channels];
                if channels == 1 {
                    f[0] += s * 0.5 * (v.gl + v.gr);
                } else {
                    f[0] += s * v.gl;
                    f[1] += s * v.gr;
                }
            }
            v.pos += n;
        }
        self.voices.retain(|v| v.pos < bank.clip(v.cue, v.variant).len());
        for s in out.iter_mut() {
            *s = s.clamp(-1.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutter_is_two_clicks_and_clean() {
        let s = synth(Cue::Shutter, 0, RATE);
        let ms = s.len() as f32 * 1000.0 / RATE as f32;
        assert!((100.0..=200.0).contains(&ms), "{ms} ms");
        assert!(s[0].abs() < 1e-3 && s[s.len() - 1].abs() < 1e-3);
        let peak = s.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak > 0.2 && peak <= 0.36, "peak {peak}");
        // Energy around 55 ms (the second click) and little in between the two.
        let at = |ms: f32, w: usize| {
            let i = (ms * RATE as f32 / 1000.0) as usize;
            s[i..i + w].iter().map(|x| x * x).sum::<f32>()
        };
        assert!(at(55.0, 400) > 4.0 * at(30.0, 400));
        assert!(s.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn sounds_are_short_soft_and_clean() {
        for cue in CUES.into_iter().filter(|c| !matches!(c, Cue::Shutter | Cue::Dismiss)) {
            for v in 0..VARIANTS {
                let s = synth(cue, v, RATE);
                let ms = s.len() as f32 * 1000.0 / RATE as f32;
                assert!((10.0..=40.0).contains(&ms), "{cue:?} is {ms} ms");
                let peak = s.iter().fold(0.0f32, |m, x| m.max(x.abs()));
                assert!(peak > 0.1 && peak <= 0.31, "{cue:?} peak {peak}");
                // Starts and ends at (near) silence: no click at either edge.
                assert!(s[0].abs() < 1e-3 && s[s.len() - 1].abs() < 1e-3, "{cue:?} edges");
                // Decays: the last quarter is far quieter than the first.
                let q = s.len() / 4;
                let rms = |x: &[f32]| (x.iter().map(|a| a * a).sum::<f32>() / x.len() as f32).sqrt();
                assert!(rms(&s[3 * q..]) < 0.1 * rms(&s[..q]), "{cue:?} does not decay");
                assert!(s.iter().all(|x| x.is_finite()));
            }
        }
        // Deterministic, and the variants differ.
        assert_eq!(synth(Cue::Key, 1, RATE), synth(Cue::Key, 1, RATE));
        assert_ne!(synth(Cue::Key, 0, RATE), synth(Cue::Key, 1, RATE));
    }

    #[test]
    fn hover_is_the_quietest() {
        let energy = |c| synth(c, 0, RATE).iter().map(|a| a * a).sum::<f32>();
        assert!(energy(Cue::Hover) < energy(Cue::Click));
        assert!(energy(Cue::Hover) < energy(Cue::Key));
    }

    #[test]
    fn mixer_mixes_pans_and_finishes() {
        let mut m = Mixer::new(Bank::new(RATE));
        let mut buf = vec![0.0f32; 256 * 2];
        m.fill(&mut buf, 2, 0);
        assert!(buf.iter().all(|s| *s == 0.0) && m.idle());

        // Hard left: nothing on the right.
        m.start(Play { cue: Cue::Click, pan: -1.0, gain: 1.0 }, 0);
        m.fill(&mut buf, 2, 0);
        let (l, r): (Vec<f32>, Vec<f32>) = buf.chunks(2).map(|f| (f[0], f[1])).unzip();
        assert!(l.iter().any(|s| s.abs() > 0.01) && r.iter().all(|s| s.abs() < 1e-6));

        // Two overlapping sounds add up.
        let mut one = Mixer::new(Bank::new(RATE));
        one.start(Play { cue: Cue::Key, pan: 0.0, gain: 0.5 }, 0);
        let mut a = vec![0.0f32; 128];
        one.fill(&mut a, 1, 0);
        let mut two = Mixer::new(Bank::new(RATE));
        two.start(Play { cue: Cue::Key, pan: 0.0, gain: 0.5 }, 0);
        two.next_variant[Cue::Key as usize] = 0;
        two.start(Play { cue: Cue::Key, pan: 0.0, gain: 0.5 }, 0);
        let mut b = vec![0.0f32; 128];
        two.fill(&mut b, 1, 0);
        for (x, y) in a.iter().zip(&b) {
            assert!((2.0 * x - y).abs() < 1e-5);
        }

        // Played to the end across several buffers, then idle.
        let mut m = Mixer::new(Bank::new(RATE));
        m.start(Play { cue: Cue::Key, pan: 0.3, gain: 1.0 }, 0);
        let mut chunk = vec![0.0f32; 64 * 2];
        let mut frames = 0;
        while !m.idle() {
            m.fill(&mut chunk, 2, 0);
            frames += 64;
            assert!(frames < RATE as usize, "never finished");
        }
        assert_eq!(frames.div_ceil(64), synth(Cue::Key, 0, RATE).len().div_ceil(64));
    }

    #[test]
    fn voices_are_capped_and_stale_ones_dropped() {
        let mut m = Mixer::new(Bank::new(RATE));
        for _ in 0..MAX_VOICES + 5 {
            m.start(Play { cue: Cue::Hover, pan: 0.0, gain: 1.0 }, 0);
        }
        assert_eq!(m.voices.len(), MAX_VOICES);
        m.start(Play { cue: Cue::Hover, pan: 0.0, gain: 0.0 }, 0); // silent: not started
        assert_eq!(m.voices.len(), MAX_VOICES);
        // A stream that resumes late does not play a burst of old ticks.
        let mut buf = vec![0.0f32; 64];
        m.fill(&mut buf, 1, STALE_NS + 1);
        assert!(m.idle() && buf.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn output_is_limited() {
        let mut m = Mixer::new(Bank::new(RATE));
        for _ in 0..MAX_VOICES {
            m.next_variant[Cue::Click as usize] = 0;
            m.start(Play { cue: Cue::Click, pan: 0.0, gain: 2.0 }, 0);
        }
        let mut buf = vec![0.0f32; 512 * 2];
        m.fill(&mut buf, 2, 0);
        assert!(buf.iter().all(|s| s.abs() <= 1.0));
    }
}
