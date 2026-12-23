//! The sound of an object that is dismissed: something hot goes out. Three takes of it, of which
//! one is in use ([`IN_USE`]). Unlike the ticks in [`super::synth`] these are breaths of noise
//! through a filter that falls while they fade.

use std::f32::consts::{PI, TAU};

use super::synth::{Noise, VARIANTS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // All but the one in use.
pub enum Take {
    /// A soft "shh": one short breath.
    Shh,
    /// A quenched ember: a quick hiss, a tail of steam and a few tiny crackles.
    Ember,
    /// Water on a fire: a low, soft whoomp under a fuller "tsss".
    Quench,
}

/// The one that is heard.
pub const IN_USE: Take = Take::Ember;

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

struct Recipe {
    len_s: f32,
    breaths: &'static [Breath],
    /// Crackles: how many, their level, and the first and last moment (s).
    crackles: (usize, f32, [f32; 2]),
    /// A low thump: level, from and to this frequency (Hz), time constant (s).
    whoomp: (f32, [f32; 2], f32),
    /// The root mean square of its loudest [`EAR_S`], before the volume settings.
    loud: f32,
}

fn recipe(take: Take) -> Recipe {
    match take {
        Take::Shh => Recipe {
            len_s: 0.40,
            breaths: &[Breath { level: 1.0, attack: 0.055, tau: 0.095, centre: [3000.0, 1150.0], fall: 0.14, q: 0.9, flutter: 0.0 }],
            crackles: (0, 0.0, [0.0; 2]),
            whoomp: (0.0, [0.0; 2], 1.0),
            loud: 0.034,
        },
        Take::Ember => Recipe {
            len_s: 0.52,
            breaths: &[
                Breath { level: 1.0, attack: 0.010, tau: 0.040, centre: [3700.0, 2300.0], fall: 0.05, q: 0.9, flutter: 0.0 },
                Breath { level: 0.42, attack: 0.06, tau: 0.15, centre: [2700.0, 1500.0], fall: 0.18, q: 0.8, flutter: 0.35 },
            ],
            crackles: (5, 1.4, [0.07, 0.36]),
            whoomp: (0.0, [0.0; 2], 1.0),
            loud: 0.032,
        },
        Take::Quench => Recipe {
            len_s: 0.66,
            breaths: &[
                Breath { level: 1.0, attack: 0.045, tau: 0.20, centre: [3100.0, 1700.0], fall: 0.22, q: 0.6, flutter: 0.45 },
                Breath { level: 0.9, attack: 0.022, tau: 0.075, centre: [420.0, 220.0], fall: 0.08, q: 0.7, flutter: 0.0 },
            ],
            crackles: (0, 0.0, [0.0; 2]),
            whoomp: (1.2, [170.0, 80.0], 0.065),
            loud: 0.040,
        },
    }
}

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

/// One variant of a take (mono, `rate` Hz).
pub fn synth(take: Take, variant: usize, rate: u32) -> Vec<f32> {
    let r = recipe(take);
    let fs = rate as f32;
    let (pitch, slow) = VARY[variant % VARIANTS];
    let n = (r.len_s * slow * fs) as usize;
    let mut out = vec![0.0f32; n];
    let mut noise = Noise(0x5bd1_e995 ^ ((take as u32 + 1) * 6151 + variant as u32 * 86_028_157));

    for b in r.breaths {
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

    let (level, [from, to], tau) = r.whoomp;
    let mut turn = 0.0f32;
    for (i, o) in out.iter_mut().enumerate().filter(|_| level > 0.0) {
        let t = i as f32 / fs / slow;
        turn += pitch * (to + (from - to) * (-t / tau).exp()) / fs;
        *o += level * 0.3 * (TAU * turn).sin() * ease(t / 0.03) * (-t / tau).exp();
    }

    let (count, level, [first, last]) = r.crackles;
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
    let gain = r.loud / loudest(&out, (EAR_S * fs) as usize).max(1e-9);
    for (i, o) in out.iter_mut().enumerate() {
        *o *= gain * ease((n - 1 - i) as f32 / end as f32);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::{Cue, synth as ticks};
    use super::*;

    const TAKES: [(Take, &str); 3] = [(Take::Shh, "1-shh"), (Take::Ember, "2-ember"), (Take::Quench, "3-quench")];
    const FS: f32 = ticks::RATE as f32;

    fn each(mut look: impl FnMut(&str, &[f32])) {
        for (take, name) in TAKES {
            (0..VARIANTS).for_each(|v| look(&format!("{name}, variant {v}"), &synth(take, v, ticks::RATE)));
        }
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
    fn every_take_is_short_and_has_clean_ends() {
        each(|name, s| {
            let len = s.len() as f32 / FS;
            assert!((0.3..=0.72).contains(&len), "{name}: {len} s");
            assert!(s.iter().all(|x| x.is_finite()), "{name}");
            // It swells rather than starts, and the end is not heard.
            assert!(peak(&s[..24]) < 0.02 && s[0].abs() < 1e-4, "{name}: a click at the start");
            assert!(peak(&s[s.len() - 240..]) < 1e-3, "{name}: a click at the end");
        });
    }

    #[test]
    fn every_take_is_about_as_loud_as_a_click() {
        let click = loud(&ticks::synth(Cue::Click, 0, ticks::RATE));
        each(|name, s| {
            assert!(peak(s) < 0.3, "{name}: peak {}", peak(s));
            let ratio = loud(s) / click;
            assert!((0.7..=1.5).contains(&ratio), "{name}: {ratio} of a click");
        });
    }

    #[test]
    fn no_take_is_sharp() {
        each(|name, s| {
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
            assert!(share < 0.12, "{name}: {share}");
        });
    }

    #[test]
    fn plays_and_takes_differ_and_the_cue_is_the_one_in_use() {
        for (take, name) in TAKES {
            assert_eq!(synth(take, 1, ticks::RATE), synth(take, 1, ticks::RATE), "{name}");
            assert_ne!(synth(take, 0, ticks::RATE), synth(take, 1, ticks::RATE), "{name}");
        }
        assert_ne!(synth(Take::Shh, 0, ticks::RATE), synth(Take::Ember, 0, ticks::RATE));
        assert_eq!(ticks::synth(Cue::Dismiss, 2, ticks::RATE), synth(IN_USE, 2, ticks::RATE));
    }

    /// To listen to the takes: three plays of each in a row, at full volume settings. With
    /// `UNDERWORLD_SOUND_DIR` set to a folder outside the repository:
    /// `cargo test -p underworld-host -- --ignored write_the_takes`.
    #[test]
    #[ignore]
    fn write_the_takes() {
        let dir = std::path::PathBuf::from(std::env::var_os("UNDERWORLD_SOUND_DIR").expect("UNDERWORLD_SOUND_DIR"));
        for (take, name) in TAKES {
            let mut all = vec![0.0f32; 4800];
            for v in 0..3 {
                all.extend(synth(take, v, ticks::RATE));
                all.extend([0.0; 16800]);
            }
            let data = all.len() as u32 * 2;
            let mut wav = Vec::new();
            wav.extend(b"RIFF");
            wav.extend((36 + data).to_le_bytes());
            wav.extend(b"WAVEfmt ");
            wav.extend(16u32.to_le_bytes());
            // PCM, one channel.
            wav.extend([1u16, 1].iter().flat_map(|x| x.to_le_bytes()));
            wav.extend([ticks::RATE, ticks::RATE * 2].iter().flat_map(|x| x.to_le_bytes()));
            wav.extend([2u16, 16].iter().flat_map(|x| x.to_le_bytes()));
            wav.extend(b"data");
            wav.extend(data.to_le_bytes());
            wav.extend(all.iter().flat_map(|x| ((x * 32767.0) as i16).to_le_bytes()));
            std::fs::write(dir.join(format!("{name}.wav")), wav).unwrap();
        }
    }
}
