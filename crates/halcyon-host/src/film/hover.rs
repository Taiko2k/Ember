//! A video that plays over its still picture while something rests on it, again and again, with its
//! sound unless something else can be heard. For previews: sweeping over many files starts nothing,
//! and the program of the last film has ended before the next one starts. What plays is the same
//! [`Show`] as in a hand.

use std::path::{Path, PathBuf};
use std::sync::Weak;

use halcyon_proto::DEFAULT_MEDIA_VOLUME;

use super::{Film, Shared, Shown, Soft, Stores};
use crate::files::player::Show;
use crate::sound::player::Player;

/// It must be wanted for so long, s.
const REST: f64 = 0.4;
/// Longest side of the picture, px.
const LARGEST: u32 = 768;
/// It floats without a frame: its corners are cut like those of the still picture (the dashboard's
/// `LARGE_CORNER`), and it fades in over it for this long, s.
const SOFT: Soft = Soft { corner: 0.022, fade: 0.12 };
/// The sound fades for this long when it goes, s: a little more than [`Player::fade_to`] takes.
const FADE: f64 = 0.25;

pub struct Hover {
    /// What is wanted, and since when.
    file: Option<(PathBuf, f64)>,
    show: Option<Show>,
    /// Only its sound is left, and only until then.
    leaves: Option<(Show, f64)>,
    /// The threads of those before end their programs, and then themselves.
    last: Weak<Shared>,
    /// It can't be played: the still picture stays.
    failed: bool,
    sound: fn() -> Player,
    volume: f32,
}

impl Default for Hover {
    fn default() -> Self {
        #[cfg(test)]
        let sound = crate::sound::player::timed;
        #[cfg(not(test))]
        let sound = Player::new;
        Self { file: None, show: None, leaves: None, last: Weak::new(), failed: false, sound, volume: f32::from(DEFAULT_MEDIA_VOLUME) / 100.0 }
    }
}

impl Hover {
    pub fn set_volume(&mut self, level: f32) {
        self.volume = level;
    }


    /// For each frame, with the file that is wanted now. `quiet`: something else can be heard.
    pub fn step(&mut self, file: Option<&Path>, now: f64, quiet: bool, stores: &Stores) {
        self.leaves.take_if(|l| now >= l.1);
        if self.file.as_ref().map(|f| f.0.as_path()) != file {
            if let Some(mut s) = self.show.take() {
                s.fade_to(0.0);
                self.leaves = Some((s, now + FADE));
            }
            (self.file, self.failed) = (file.map(|f| (f.into(), now)), false);
        }
        let Some((path, since)) = &self.file else { return };
        let Some(show) = &mut self.show else {
            if !self.failed && now - since >= REST && self.leaves.is_none() && self.last.strong_count() == 0 {
                let film = Film::open_soft(path, stores.clone(), LARGEST, SOFT);
                self.last = std::sync::Arc::downgrade(&film.shared);
                let mut sound = (self.sound)();
                sound.fade_to(0.0);
                self.show = Some(Show::with(path, Some(film), sound));
            }
            return;
        };
        show.fade_to(if quiet { 0.0 } else { self.volume });
        show.step(now);
        if show.failed() {
            (self.show, self.failed) = (None, true);
        }
    }

    /// At once, with its sound. What is wanted has to rest again.
    pub fn stop(&mut self) {
        (self.show, self.leaves, self.file, self.failed) = (None, None, None, false);
    }

    pub fn failed(&self) -> bool {
        self.failed
    }

    pub fn shown(&self) -> Option<Shown> {
        self.show.as_ref()?.shown()
    }

    pub fn length(&self) -> Option<f64> {
        self.show.as_ref()?.length()
    }

    /// How much of it has been shown, 0 to 1.
    pub fn part(&self) -> f64 {
        self.show.as_ref().map_or(0.0, Show::part)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::tests::{Folder, alive};
    use super::super::in_memory;
    use super::*;

    struct Rig {
        s: Hover,
        now: f64,
        quiet: bool,
    }

    impl Rig {
        fn frame(&mut self, file: Option<&Path>) {
            self.now += 0.01;
            self.s.step(file, self.now, self.quiet, &in_memory());
            std::thread::sleep(Duration::from_millis(3));
        }

        fn until(&mut self, file: &Path, what: &str, done: impl Fn(&Hover) -> bool) {
            for _ in 0..4000 {
                self.frame(Some(file));
                if done(&self.s) {
                    return;
                }
            }
            panic!("{what}");
        }

        fn pid(&self) -> Option<u32> {
            self.s.show.as_ref()?.film()?.pid()
        }
    }

    fn rig() -> Rig {
        Rig { s: Hover::default(), now: 5.0, quiet: false }
    }

    const FILM: &str = "-f lavfi -i testsrc2=s=960x540:r=25:d=1.2 -c:v mpeg4";

    #[test]
    fn it_starts_after_a_rest_and_goes_round() {
        let d = Folder::new("rest");
        let Some(p) = d.make("a.mp4", FILM) else { return };
        let mut r = rig();
        (0..38).for_each(|_| r.frame(Some(&p)));
        assert!(r.s.show.is_none(), "not yet");
        r.until(&p, "plays", |s| s.part() > 0.7);
        assert_eq!((r.s.shown().unwrap().size, r.s.length().map(|l| (l * 10.0).round())), ((768, 432), Some(12.0)));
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
            assert!(r.s.show.is_none());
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

    const LOUD: &str = "-f lavfi -i testsrc2=s=320x180:r=25:d=1.2 -f lavfi -i sine=d=1.2 -c:v mpeg4";

    #[test]
    fn its_sound_goes_round_with_it_and_gives_way() {
        let d = Folder::new("hover-sound");
        let Some(p) = d.make("a.mp4", LOUD) else { return };
        let mut r = rig();
        let loud = |s: &Hover| s.show.as_ref().and_then(Show::loud);
        let default = f32::from(DEFAULT_MEDIA_VOLUME) / 100.0;
        r.until(&p, "is heard", |s| loud(s) == Some(default));
        assert!(r.s.shown().is_some(), "not before the picture");
        for _ in 0..2 {
            r.until(&p, "comes to its end", |s| s.part() > 0.7);
            r.until(&p, "is heard again", |s| s.part() < 0.4 && s.part() > 0.05 && loud(s) == Some(default));
        }
        r.quiet = true;
        r.frame(Some(&p));
        assert_eq!(loud(&r.s), Some(0.0), "it plays on without a sound");
        r.s.set_volume(0.35);
        r.quiet = false;
        r.frame(Some(&p));
        assert_eq!(loud(&r.s), Some(0.35));
        r.frame(None);
        assert!(r.s.shown().is_none() && r.s.leaves.is_some(), "the sound fades");
        (0..30).for_each(|_| r.frame(None));
        assert!(r.s.leaves.is_none());
        r.until(&p, "the next preview uses the new level", |s| loud(s) == Some(0.35));
        r.s.stop();
        assert!(r.s.show.is_none() && r.s.leaves.is_none(), "at once");
    }

    #[test]
    fn a_film_without_sound_goes_by_itself() {
        let d = Folder::new("hover-mute");
        let Some(p) = d.make("a.mp4", FILM) else { return };
        let mut r = rig();
        r.until(&p, "plays", |s| s.part() > 0.5);
        assert!(r.s.show.as_ref().is_some_and(|s| !s.sounds() && s.loud().is_none()));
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
        assert!(r.s.show.is_none() && r.s.shown().is_none());
    }
}
