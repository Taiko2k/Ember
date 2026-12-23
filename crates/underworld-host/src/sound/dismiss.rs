//! The sound of an object that is dismissed: an ember is quenched, with a quick hiss, a tail of
//! steam and a few tiny crackles. Unlike the ticks in [`super::synth`] it is made of breaths of
//! noise through a filter that falls while they fade.

use std::f32::consts::{PI, TAU};

use super::synth::{Noise, VARIANTS};

/// Per variant: how high it is, and how long it takes.
const VARY: [(f32, f32); VARIANTS] = [(1.0, 1.0), (0.93, 1.07), (1.06, 0.94), (0.97, 0.98)];
/// The level is measured over this time, as the ear does: a peak says little about noise. s
const EAR_S: f32 = 0.1;

/// A band of noise: it swells for `attack` s, then fades with the time constant `tau`, while its
/// centre falls from the first to the second frequency (Hz) with the time constant `fall`.
struct Breath {
    level: f32,
    attack: f32,
    tau: f32,
    centre: [f32; 2],
    fall: f32,
    /// How narrow the band is.
    q: f32,
    /// How unsteady it is, 0..1.
    flutter: f32,
}

const LEN_S: f32 = 0.52;
/// The hiss, and the steam after it.
const BREATHS: [Breath; 2] = [
    Breath { level: 1.0, attack: 0.010, tau: 0.040, centre: [3700.0, 2300.0], fall: 0.05, q: 0.9, flutter: 0.0 },
    Breath { level: 0.42, attack: 0.06, tau: 0.15, centre: [2700.0, 1500.0], fall: 0.18, q: 0.8, flutter: 0.35 },
];
/// How many crackles, their level, and the first and last moment (s).
const CRACKLES: (usize, f32, [f32; 2]) = (5, 1.4, [0.07, 0.36]);
/// The root mean square of its loudest [`EAR_S`], before the volume settings.
const LOUD: f32 = 0.032;

/// A resonant filter with two poles whose frequency may change with every sample.
#[derive(Default)]
struct Filter {
    band: f32,
    low: f32,
}

impl Filter {
    /// What passes: around `hz`, and below it.
    fn step(&mut self, x: f32, hz: f32, q: f32, rate: f32) -> (f32, f32) {
        let g = (PI * (hz / rate).min(0.45)).tan();
        let k = 1.0 / q;
        let high = (x - (k + g) * self.band - self.low) / (1.0 + g * (g + k));
        let band = self.band + g * high;
        let low = self.low + g * band;
        self.band = band + g * high;
        self.low = low + g * band;
        (band * k, low)
    }
}

/// From 0 to 1 without a corner.
fn ease(x: f32) -> f32 {
    0.5 - 0.5 * (PI * x.clamp(0.0, 1.0)).cos()
}

/// The root mean square of the loudest `span` samples.
fn loudest(s: &[f32], span: usize) -> f32 {
    let span = span.clamp(1, s.len().max(1));
    let sum = |w: &[f32]| w.iter().map(|x| x * x).sum::<f32>();
    (s.windows(span).step_by((span / 16).max(1)).map(sum).fold(0.0, f32::max) / span as f32).sqrt()
}

/// One variant (mono, `rate` Hz).
pub fn synth(variant: usize, rate: u32) -> Vec<f32> {
    let fs = rate as f32;
    let (pitch, slow) = VARY[variant % VARIANTS];
    let n = (LEN_S * slow * fs) as usize;
    let mut out = vec![0.0f32; n];
    let mut noise = Noise(0x5bd1_e995 ^ (12_302 + variant as u32 * 86_028_157));

    for b in &BREATHS {
        let (mut band, mut soft, mut sway) = (Filter::default(), Filter::default(), Filter::default());
        for (i, o) in out.iter_mut().enumerate() {
            let t = i as f32 / fs / slow;
            let hz = pitch * (b.centre[1] + (b.centre[0] - b.centre[1]) * (-t / b.fall).exp());
            let (s, _) = band.step(noise.next(), hz, b.q, fs);
            // Nothing sharp above it.
            let (_, s) = soft.step(s, hz * 1.35, 0.7, fs);
            // Slow noise makes it bubble.
            let (_, w) = sway.step(noise.next(), 22.0, 0.7, fs);
            let bubble = 1.0 + b.flutter * (w * 28.0).clamp(-1.0, 1.0);
            *o += b.level * s * bubble * ease(t / b.attack) * (-(t - b.attack).max(0.0) / b.tau).exp();
        }
    }

    let (count, level, [first, last]) = CRACKLES;
    for k in 0..count {
        // One in each part of the time, somewhere: never in a rhythm.
        let part = (k as f32 + 0.5 + 0.45 * noise.next()) / count as f32;
        let start = ((first + (last - first) * part) * slow * fs) as usize;
        let hz = pitch * (2100.0 + 700.0 * noise.next());
        let loud = level * 0.3 * (1.0 - 0.6 * part) * (0.75 + 0.25 * noise.next());
        for (i, o) in out.iter_mut().skip(start).take((0.012 * fs) as usize).enumerate() {
            let t = i as f32 / fs;
            *o += loud * (TAU * hz * t).sin() * ease(t / 0.0006) * (-t / 0.0016).exp();
        }
    }

    // The last quarter goes to nothing, whatever is left of it.
    let end = n / 4;
    let gain = LOUD / loudest(&out, (EAR_S * fs) as usize).max(1e-9);
    for (i, o) in out.iter_mut().enumerate() {
        *o *= gain * ease((n - 1 - i) as f32 / end as f32);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::{Cue, synth as ticks};
    use super::*;

    const FS: f32 = ticks::RATE as f32;

    fn each(mut look: impl FnMut(usize, &[f32])) {
        (0..VARIANTS).for_each(|v| look(v, &synth(v, ticks::RATE)));
    }

    fn peak(s: &[f32]) -> f32 {
        s.iter().fold(0.0, |m, x| m.max(x.abs()))
    }

    /// As loud as the ear takes it, also when it is shorter than that.
    fn loud(s: &[f32]) -> f32 {
        let span = (EAR_S * FS) as usize;
        let mut s = s.to_vec();
        s.resize(s.len().max(span), 0.0);
        loudest(&s, span)
    }

    #[test]
    fn it_is_short_and_has_clean_ends() {
        each(|v, s| {
            let len = s.len() as f32 / FS;
            assert!((0.3..=0.72).contains(&len), "variant {v}: {len} s");
            assert!(s.iter().all(|x| x.is_finite()), "variant {v}");
            // It swells rather than starts, and the end is not heard.
            assert!(peak(&s[..24]) < 0.02 && s[0].abs() < 1e-4, "variant {v}: a click at the start");
            assert!(peak(&s[s.len() - 240..]) < 1e-3, "variant {v}: a click at the end");
        });
    }

    #[test]
    fn it_is_about_as_loud_as_a_click() {
        let click = loud(&ticks::synth(Cue::Click, 0, ticks::RATE));
        each(|v, s| {
            assert!(peak(s) < 0.3, "variant {v}: peak {}", peak(s));
            let ratio = loud(s) / click;
            assert!((0.7..=1.5).contains(&ratio), "variant {v}: {ratio} of a click");
        });
    }

    #[test]
    fn it_is_not_sharp() {
        each(|v, s| {
            // The power at every 100 Hz, and the share of it that hurts close to the ear.
            let power = |hz: usize| {
                let (c, mut a, mut b) = (2.0 * (TAU * hz as f32 / FS).cos(), 0.0f32, 0.0f32);
                for x in s {
                    (a, b) = (x + c * a - b, a);
                }
                a * a + b * b - c * a * b
            };
            let sum = |from: usize, to: usize| (from..to).step_by(100).map(power).sum::<f32>();
            let share = sum(5000, 9000) / sum(100, 16000);
            assert!(share < 0.12, "variant {v}: {share}");
        });
    }

    #[test]
    fn plays_differ() {
        assert_eq!(synth(1, ticks::RATE), synth(1, ticks::RATE));
        assert_ne!(synth(0, ticks::RATE), synth(1, ticks::RATE));
        assert_eq!(ticks::synth(Cue::Dismiss, 2, ticks::RATE), synth(2, ticks::RATE));
    }
}
