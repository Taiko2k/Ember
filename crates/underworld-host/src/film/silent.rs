//! A video that plays over its still picture while something rests on it: without sound, again and
//! again. For previews: sweeping over many files starts nothing, and the program of the last film
//! has ended before the next one starts.

use std::path::{Path, PathBuf};
use std::sync::Weak;

use super::{Clock, Film, ROUND, Shared, Shown, Soft, Stores};

/// It must be wanted for so long, s.
const REST: f64 = 0.4;
/// Longest side of the picture, px.
const LARGEST: u32 = 640;
/// It floats without a frame: its corners are cut like those of the still picture (the dashboard's
/// `LARGE_CORNER`), and it fades in over it for this long, s.
const SOFT: Soft = Soft { corner: 0.022, fade: 0.12 };
#[derive(Default)]
pub struct Silent {
    /// What is wanted, and since when.
    file: Option<(PathBuf, f64)>,
    film: Option<Film>,
    /// The threads of those before end their programs, and then themselves.
    last: Weak<Shared>,
    clock: Clock,
    waits: bool,
    begun: f64,
    /// It can't be played: the still picture stays.
    failed: bool,
}

impl Silent {
    /// For each frame, with the file that is wanted now.
    pub fn step(&mut self, file: Option<&Path>, now: f64, stores: &Stores) {
        if self.file.as_ref().map(|f| f.0.as_path()) != file {
            self.stop();
            self.file = file.map(|f| (f.into(), now));
        }
        let Some((path, since)) = &self.file else { return };
        let Some(film) = &mut self.film else {
            if !self.failed && now - since >= REST && self.last.strong_count() == 0 {
                let film = Film::open_soft(path, stores.clone(), LARGEST, SOFT);
                self.last = std::sync::Arc::downgrade(&film.shared);
                (self.film, self.waits, self.begun) = (Some(film), true, now);
                self.clock.set(0.0);
            }
            return;
        };
        if film.trouble().is_some() || film.facts().is_some_and(|f| f.size.is_none()) {
            (self.film, self.failed) = (None, true);
            return;
        }
        if self.waits {
            self.waits = !film.gathered();
        } else if film.late(self.clock.at()) {
            self.waits = true;
        } else if film.over() && now - self.begun >= ROUND {
            film.seek(0.0);
            self.clock.set(0.0);
            (self.waits, self.begun) = (true, now);
        }
        if self.waits {
            self.clock.rest();
        } else {
            self.clock.go(now, None);
            film.pick(self.clock.at());
        }
    }

    /// At once. What is wanted has to rest again.
    pub fn stop(&mut self) {
        (self.film, self.file, self.failed) = (None, None, false);
    }

    pub fn failed(&self) -> bool {
        self.failed
    }

    pub fn shown(&self) -> Option<Shown> {
        self.film.as_ref()?.shown()
    }

    pub fn length(&self) -> Option<f64> {
        self.film.as_ref()?.facts()?.seconds
    }

    /// How much of it has been shown, 0 to 1.
    pub fn part(&self) -> f64 {
        self.length().map_or(0.0, |l| (self.clock.at() / l).clamp(0.0, 1.0))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::tests::{Folder, alive};
    use super::super::in_memory;
    use super::*;

    struct Rig {
        s: Silent,
        now: f64,
    }

    impl Rig {
        fn frame(&mut self, file: Option<&Path>) {
            self.now += 0.01;
            self.s.step(file, self.now, &in_memory());
            std::thread::sleep(Duration::from_millis(3));
        }

        fn until(&mut self, file: &Path, what: &str, done: impl Fn(&Silent) -> bool) {
            for _ in 0..4000 {
                self.frame(Some(file));
                if done(&self.s) {
                    return;
                }
            }
            panic!("{what}");
        }

        fn pid(&self) -> Option<u32> {
            self.s.film.as_ref()?.pid()
        }
    }

    fn rig() -> Rig {
        Rig { s: Silent::default(), now: 5.0 }
    }

    const FILM: &str = "-f lavfi -i testsrc2=s=960x540:r=25:d=1.2 -c:v mpeg4";

    #[test]
    fn it_starts_after_a_rest_and_goes_round() {
        let d = Folder::new("rest");
        let Some(p) = d.make("a.mp4", FILM) else { return };
        let mut r = rig();
        (0..38).for_each(|_| r.frame(Some(&p)));
        assert!(r.s.film.is_none(), "not yet");
        r.until(&p, "plays", |s| s.part() > 0.7);
        assert_eq!((r.s.shown().unwrap().size, r.s.length().map(|l| (l * 10.0).round())), ((640, 360), Some(12.0)));
        r.until(&p, "starts over", |s| (0.01..0.4).contains(&s.part()));
        assert!(r.s.shown().is_some(), "without a gap");
    }

    #[test]
    fn sweeping_starts_nothing_and_off_the_file_it_stops() {
        let d = Folder::new("sweep");
        let Some(p) = d.make("a.mp4", FILM) else { return };
        let q = d.0.join("b.mp4");
        std::fs::copy(&p, &q).unwrap();
        let mut r = rig();
        for i in 0..60 {
            let f = if i % 2 == 0 { &p } else { &q };
            (0..20).for_each(|_| r.frame(Some(f)));
            assert!(r.s.film.is_none());
        }
        r.until(&p, "plays", |s| s.shown().is_some());
        let first = r.pid().unwrap();
        // Another one: only when the first program is gone.
        for _ in 0..4000 {
            r.frame(Some(&q));
            assert!(r.pid().is_none() || !alive(first));
            if r.s.shown().is_some() {
                break;
            }
        }
        let second = r.pid().unwrap();
        r.frame(None);
        assert!(r.s.shown().is_none(), "at once");
        for _ in 0..1000 {
            r.frame(None);
        }
        assert!(!alive(first) && !alive(second) && r.s.last.strong_count() == 0);
    }

    #[test]
    fn a_damaged_file_is_tried_once_and_shows_nothing() {
        let d = Folder::new("silent-damaged");
        if d.make("a.mp4", FILM).is_none() {
            return;
        }
        let p = d.0.join("noise.mp4");
        std::fs::write(&p, [7; 4000]).unwrap();
        let mut r = rig();
        r.until(&p, "gives up", |s| s.failed);
        (0..100).for_each(|_| r.frame(Some(&p)));
        assert!(r.s.film.is_none() && r.s.shown().is_none());
    }
}
