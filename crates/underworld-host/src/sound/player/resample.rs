//! From a file's sample rate to the output's: a windowed sinc (Kaiser) with 64 zero crossings to
//! each side, read from a table with linear interpolation. Noise and aliases are below -85 dB; the
//! treble is full up to 91 % of the lower of the two rates' limits (20 kHz of 44.1 kHz).

use super::ring::{Frame, RATE};

const CROSSINGS: usize = 64;
const PHASES: usize = 512;
const BETA: f64 = 9.0;
/// The middle of the slope, of the lower limit.
const CUTOFF: f64 = 0.955;

pub struct Resampler {
    from: u32,
    /// Half of the kernel, `PHASES` points per zero crossing.
    table: Vec<f32>,
    /// Points of the table per input frame, and input frames to each side.
    scale: f64,
    reach: usize,
    /// Input not used up yet, and where the next output is: frame, and `RATE`ths of one.
    input: Vec<Frame>,
    at: usize,
    part: u32,
}

fn bessel(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..60 {
        term *= (x / 2.0 / k as f64).powi(2);
        sum += term;
    }
    sum
}

impl Resampler {
    pub fn new(from: u32) -> Self {
        let size = CROSSINGS * PHASES;
        let cutoff = CUTOFF * (RATE as f64 / from as f64).min(1.0);
        let table = (0..=size + 1)
            .map(|i| {
                let x = i as f64 / PHASES as f64;
                let sinc = if i == 0 { 1.0 } else { (x * std::f64::consts::PI).sin() / (x * std::f64::consts::PI) };
                let window = bessel(BETA * (1.0 - (i as f64 / size as f64).powi(2)).max(0.0).sqrt()) / bessel(BETA);
                (sinc * window * cutoff) as f32 * (i < size) as u8 as f32
            })
            .collect();
        let reach = (CROSSINGS as f64 / cutoff).ceil() as usize;
        let mut r = Self { from, table, scale: cutoff * PHASES as f64, reach, input: Vec::new(), at: 0, part: 0 };
        r.clear();
        r
    }

    pub fn from(&self) -> u32 {
        self.from
    }

    /// Before something that doesn't follow on.
    pub fn clear(&mut self) {
        self.input.clear();
        self.input.resize(self.reach, [0.0; 2]);
        (self.at, self.part) = (self.reach, 0);
    }

    /// Appends to `out` what can be made so far.
    pub fn run(&mut self, input: &[Frame], out: &mut Vec<Frame>) {
        if self.from == RATE {
            return out.extend_from_slice(input);
        }
        self.input.extend_from_slice(input);
        while self.at + self.reach < self.input.len() {
            let part = self.part as f64 / RATE as f64;
            let first = self.at + 1 - self.reach;
            let mut sum = [0f32; 2];
            for (i, f) in self.input[first..=self.at + self.reach].iter().enumerate() {
                let point = ((first + i) as f64 - self.at as f64 - part).abs() * self.scale;
                let n = (point as usize).min(self.table.len() - 2);
                let w = self.table[n] + (self.table[n + 1] - self.table[n]) * (point - n as f64) as f32;
                sum[0] += f[0] * w;
                sum[1] += f[1] * w;
            }
            out.push(sum);
            self.part += self.from;
            self.at += (self.part / RATE) as usize;
            self.part %= RATE;
        }
        let used = (self.at + 1).saturating_sub(self.reach).min(self.input.len());
        self.input.drain(..used);
        self.at -= used;
    }

    /// The last ones, which waited for what follows.
    pub fn finish(&mut self, out: &mut Vec<Frame>) {
        if self.from != RATE {
            self.run(&vec![[0.0; 2]; self.reach], out);
            self.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, hz: f64, n: usize) -> Vec<Frame> {
        (0..n).map(|i| (i as f64 / rate as f64 * hz * std::f64::consts::TAU).sin() as f32).map(|s| [s, -s]).collect()
    }

    fn db(sum: f64, n: usize) -> f64 {
        10.0 * (sum / n as f64 * 2.0).max(1e-20).log10()
    }

    #[test]
    fn a_tone_stays_the_same_tone() {
        for (from, hz) in [(44_100, 1000.0), (44_100, 19_500.0), (8000, 3000.0), (22_050, 440.0), (96_000, 18_000.0), (192_000, 1000.0), (44_099, 5000.0), (48_000, 5000.0)] {
            let mut r = Resampler::new(from);
            let input = tone(from, hz, from as usize / 2);
            let mut out = Vec::new();
            for part in input.chunks(777) {
                r.run(part, &mut out);
            }
            r.finish(&mut out);
            assert!(out.len().abs_diff(RATE as usize / 2) <= 2, "{from}: {}", out.len());
            let ideal = tone(RATE, hz, out.len());
            let inner = 2000..out.len() - 2000;
            let error: f64 = inner.clone().map(|i| (out[i][0] - ideal[i][0]) as f64).map(|e| e * e).sum();
            let noise = db(error, inner.len());
            println!("{from} Hz, {hz} Hz: {noise:.0} dB");
            assert!(noise < -80.0, "{from} {hz}: {noise}");
            assert_eq!(out[5000][0], -out[5000][1]);
        }
    }

    #[test]
    fn what_is_too_high_vanishes() {
        for (from, hz) in [(96_000, 25_000.0), (192_000, 60_000.0)] {
            let mut out = Vec::new();
            Resampler::new(from).run(&tone(from, hz, from as usize / 2), &mut out);
            let rest = db(out[2000..].iter().map(|f| (f[0] as f64).powi(2)).sum(), out.len() - 2000);
            println!("{hz} Hz from {from}: {rest:.0} dB");
            assert!(rest < -80.0);
        }
    }
}
