//! What time it is in a film or a sound file, and when to look for another place in it. No files
//! and no real time in here: both are told the time.

/// The sound's position comes in steps of what PipeWire takes at once. Between two of them the time
/// goes on by itself, for at most this long, s.
const STEP: f64 = 0.06;
/// Further off than this it jumps, s; less is evened out.
const JUMP: f64 = 0.1;
/// No further ahead of the sound than this, s: it may have stopped.
const AHEAD: f64 = 0.03;
const EVEN: f64 = 0.2;
/// A picture after a long wait of the frame loop is not a jump in the film, s.
const LONGEST: f64 = 0.25;

/// Follows the sound. Without sound it goes by itself.
#[derive(Debug, Default)]
pub struct Clock {
    at: f64,
    last: Option<f64>,
    /// What was heard last, and since when.
    heard: Option<(f64, f64)>,
    /// The sound has moved since it was started.
    moves: bool,
}

impl Clock {
    pub fn at(&self) -> f64 {
        self.at
    }

    pub fn set(&mut self, at: f64) {
        *self = Self { at, ..Self::default() };
    }

    /// Standing still.
    pub fn rest(&mut self) {
        (self.last, self.heard, self.moves) = (None, None, false);
    }

    /// It is `now`, and this second of the sound is heard. Returns the time in the film.
    pub fn go(&mut self, now: f64, heard: Option<f64>) -> f64 {
        let dt = self.last.replace(now).map_or(0.0, |l| (now - l).clamp(0.0, LONGEST));
        let Some(heard) = heard else {
            (self.heard, self.moves) = (None, false);
            self.at += dt;
            return self.at;
        };
        let since = match self.heard {
            Some((h, since)) if h == heard => since,
            before => {
                self.moves |= before.is_some();
                self.heard = Some((heard, now));
                now
            }
        };
        if !self.moves {
            // Started, but nothing has come out yet.
            return self.at;
        }
        let sound = heard + (now - since).min(STEP);
        let next = self.at + dt;
        let off = sound - next;
        self.at = if off.abs() > JUMP { sound } else { (next + off * (1.0 - (-dt / EVEN).exp())).min(sound + AHEAD).max(self.at) };
        self.at
    }
}

/// How often a film looks for another place while the bar is dragged, s.
const OFTEN: f64 = 0.12;

/// The bar in a hand. Each place that is asked for starts a program, so the next one waits until
/// the picture of the last one is there; of those in between only the latest counts.
#[derive(Debug, Default)]
pub struct Scrub {
    to: f64,
    asked: Option<(f64, f64)>,
}

impl Scrub {
    pub fn to(&self) -> f64 {
        self.to
    }

    pub fn drag(&mut self, to: f64) {
        self.to = to;
    }

    /// The place to look for now, if any. `settled`: the last one is there.
    pub fn due(&mut self, now: f64, settled: bool) -> Option<f64> {
        let wait = self.asked.is_some_and(|(t, to)| !settled || now - t < OFTEN || to == self.to);
        if wait {
            return None;
        }
        self.asked = Some((now, self.to));
        Some(self.to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f64 = 1.0 / 90.0;

    /// Sound that PipeWire takes `quantum` seconds of at once.
    fn steps(t: f64, quantum: f64) -> f64 {
        (t / quantum).floor() * quantum
    }

    #[test]
    fn it_follows_the_sound_evenly() {
        for quantum in [256.0 / 48e3, 1024.0 / 48e3, 2048.0 / 48e3] {
            let (mut c, mut before) = (Clock::default(), 0.0);
            for i in 0..900 {
                let t = i as f64 * FRAME;
                // It starts a little later.
                let sound = (t - 0.08).max(0.0);
                let at = c.go(t, Some(steps(sound, quantum)));
                // Until the first step it can't know.
                let most = if t < 0.3 { 0.05 } else { 0.03 };
                assert!((at - sound).abs() < most, "{quantum}: {at} at {sound}");
                assert!(at >= before && at - before < 0.05, "{quantum}: from {before} to {at}");
                before = at;
            }
        }
    }

    #[test]
    fn it_follows_a_sound_card_that_is_slow_or_hangs() {
        let mut c = Clock::default();
        let mut sound = 0.0;
        for i in 0..5400 {
            // One percent off.
            sound += FRAME * 0.99;
            let at = c.go(i as f64 * FRAME, Some(steps(sound, 0.021)));
            assert!((at - sound).abs() < 0.03, "{at} at {sound}");
        }
        let hangs = sound;
        for i in 5400..5600 {
            let at = c.go(i as f64 * FRAME, Some(steps(hangs, 0.021)));
            assert!(at - hangs < 0.1, "{at} at {hangs}");
        }
    }

    #[test]
    fn it_goes_by_itself_without_sound_and_rests() {
        let mut c = Clock::default();
        c.set(5.0);
        for i in 0..=90 {
            c.go(100.0 + i as f64 * FRAME, None);
        }
        assert!((c.at() - 6.0).abs() < 1e-6);
        c.rest();
        // An hour later it goes on from there.
        assert!((c.go(3700.0, None) - 6.0).abs() < 1e-6);
        // The headset was taken off for a moment.
        assert!(c.go(3710.0, None) < 6.3);
    }

    #[test]
    fn a_dragged_bar_starts_few_searches_and_ends_where_it_is() {
        let mut s = Scrub::default();
        let (mut asked, mut ready_at) = (Vec::new(), 0.0);
        for i in 0..180 {
            let t = i as f64 * FRAME;
            s.drag((i / 2) as f64);
            if let Some(to) = s.due(t, t >= ready_at) {
                asked.push(to);
                ready_at = t + 0.3;
            }
        }
        assert!((5..=8).contains(&asked.len()), "{asked:?}");
        assert!(asked.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(s.due(9.0, true), Some(89.0));
        assert_eq!(s.due(10.0, true), None, "it has not moved");
    }
}
