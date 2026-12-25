//! A video that plays over its still picture while something rests on it, again and again, with its
//! sound unless something else can be heard. For previews: sweeping over many files starts no film,
//! only looks at what they are, one at a time; and the program of the last film has ended before the
//! next one starts. What plays is the same
//! [`Show`] as in a hand. A sound file plays the same way, only without a picture.

use std::path::{Path, PathBuf};
use std::sync::Weak;

use halcyon_proto::DEFAULT_MEDIA_VOLUME;

use super::known::Looks;
use super::{Film, Shared, Shown, Soft, Stores};
use crate::files::look::Kind;
use crate::files::{player::Show, preview};
use crate::sound::player::Player;

/// It must be wanted for so long before anyone looks at the file, and before it starts, s.
const LOOK: f64 = 0.02;
const REST: f64 = 0.1;
/// A sound file is there at once, and a sweep over a list of songs should not be heard.
const REST_SOUND: f64 = 0.25;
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
    /// Only their sound is left, and only until then.
    leaves: Vec<(Show, f64)>,
    looks: Looks,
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
        Self { file: None, show: None, leaves: Vec::new(), looks: Looks::default(), last: Weak::new(), failed: false, sound, volume: f32::from(DEFAULT_MEDIA_VOLUME) / 100.0 }
    }
}

impl Hover {
    pub fn set_volume(&mut self, level: f32) {
        self.volume = level;
    }


    /// For each frame, with the file that is wanted now. `quiet`: something else can be heard.
    pub fn step(&mut self, file: Option<&Path>, now: f64, quiet: bool, stores: &Stores) {
        self.leaves.retain(|l| now < l.1);
        if self.file.as_ref().map(|f| f.0.as_path()) != file {
            if let Some(mut s) = self.show.take() {
                s.fade_to(0.0);
                s.end_film();
                self.leaves.push((s, now + FADE));
            }
            self.looks.stop();
            self.looks.forget_failed();
            (self.file, self.failed) = (file.map(|f| (f.into(), now)), false);
        }
        let Some((path, since)) = &self.file else { return };
        let sound_only = preview::kind(path) == Kind::Audio;
        let Some(show) = &mut self.show else {
            if self.failed || now - since < if sound_only { REST_SOUND } else { LOOK } {
                return;
            }
            if sound_only {
                let mut sound = (self.sound)();
                sound.fade_to(0.0);
                self.show = Some(Show::with(path, None, sound));
                return;
            }
            // What can't be found out now the film finds out itself, and says why not.
            if let Some(known) = self.looks.at(path)
                && now - since >= REST
                && self.last.strong_count() == 0
            {
                let film = Film::open_soft(path, stores.clone(), LARGEST, SOFT, known);
                self.last = std::sync::Arc::downgrade(&film.shared);
                let mut sound = (self.sound)();
                sound.fade_to(0.0);
                self.show = Some(Show::with(path, Some(film), sound));
            }
            return;
        };
        show.fade_to(if quiet { 0.0 } else { self.volume });
        show.step(now);
        if sound_only && show.over() {
            show.again();
        }
        if if sound_only { show.broken() } else { show.failed() } {
            (self.show, self.failed) = (None, true);
        }
    }

    /// At once, with its sound. What is wanted has to rest again.
    pub fn stop(&mut self) {
        (self.show, self.file, self.failed) = (None, None, false);
        self.leaves.clear();
        self.looks.stop();
    }

    pub fn failed(&self) -> bool {
        self.failed
    }

    pub fn shown(&self) -> Option<Shown> {
        self.show.as_ref()?.shown()
    }

    /// It plays, with a picture or without one.
    pub fn plays(&self) -> bool {
        self.show.as_ref().is_some_and(|s| if s.is_film() { s.shown().is_some() } else { s.opened() })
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
    fn it_starts_after_a_short_rest_and_goes_round() {
        let d = Folder::new("rest");
        let Some(p) = d.make("a.mp4", FILM) else { return };
        let mut r = rig();
        (0..9).for_each(|_| r.frame(Some(&p)));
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
            (0..9).for_each(|_| r.frame(Some(f)));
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

    #[test]
    fn a_file_is_looked_at_once_unless_it_changes() {
        let d = Folder::new("known");
        let (Some(p), Some(q)) = (d.make("a.mp4", FILM), d.make("b.mp4", "-f lavfi -i testsrc2=s=320x180:r=25:d=1.2 -c:v mpeg4")) else { return };
        let mut looks = Looks::default();
        let mut found = |path: &Path| {
            for _ in 0..4000 {
                if let Some(k) = looks.at(path) {
                    return k;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            panic!("it never ends");
        };
        let known = found(&p).unwrap();
        assert!(found(&d.0.join("none.mp4")).is_none());
        let open = |p: &Path| std::fs::File::open(p).unwrap();
        assert_eq!(known.clone().of(&open(&p)).unwrap().size, Some((960, 540)));
        std::fs::copy(&q, &p).unwrap();
        assert!(known.clone().of(&open(&p)).is_none());
        // The old facts don't spoil the film.
        let f = Film::open_soft(&p, in_memory(), LARGEST, SOFT, Some(known));
        for _ in 0..4000 {
            if f.gathered() {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(f.facts().unwrap().size, Some((320, 180)));
    }

    /// `cargo test --release -p halcyon-host -- --ignored --nocapture time_to_the_first_frame`
    #[test]
    #[ignore = "measures"]
    fn time_to_the_first_frame() {
        let d = Folder::new("hover-time");
        let kinds = [
            ("1080p H.264 with sound", "-f lavfi -i testsrc2=s=1920x1080:r=30:d=4 -f lavfi -i sine=d=4 -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac"),
            ("4K60 HEVC", "-f lavfi -i testsrc2=s=3840x2160:r=60:d=2 -c:v libx265 -preset ultrafast -pix_fmt yuv420p"),
        ];
        for (what, args) in kinds {
            let Some(p) = d.make("a.mp4", args) else { continue };
            let files: Vec<PathBuf> = (0..8).map(|i| d.0.join(format!("{i}.mp4"))).collect();
            for f in &files {
                std::fs::copy(&p, f).unwrap();
            }
            let start = std::time::Instant::now();
            let mut s = Hover::default();
            // From one to the next, each until it has played for a moment; and all of them again.
            for round in ["first", "again"] {
                let mut times = [Vec::new(), Vec::new()];
                for f in &files {
                    let since = start.elapsed().as_secs_f64();
                    let mut seen = [None; 2];
                    while seen[1].is_none_or(|t: f64| start.elapsed().as_secs_f64() - since < t + 0.2) {
                        let now = start.elapsed().as_secs_f64();
                        assert!(now - since < 5.0);
                        s.step(Some(f), now, false, &in_memory());
                        let is = [s.shown().is_some(), s.part() > 0.0];
                        seen.iter_mut().zip(is).filter(|(t, is)| t.is_none() && *is).for_each(|(t, _)| *t = Some(now - since));
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    times.iter_mut().zip(seen).for_each(|(t, s)| t.push(s.unwrap()));
                }
                let median = |t: &mut Vec<f64>| { t.sort_by(f64::total_cmp); t[t.len() / 2] * 1e3 };
                println!("{what}, {round}: first frame after {:.0} ms, moves after {:.0} ms", median(&mut times[0]), median(&mut times[1]));
            }
        }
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
        assert!(r.s.shown().is_none() && !r.s.leaves.is_empty(), "the sound fades");
        (0..30).for_each(|_| r.frame(None));
        assert!(r.s.leaves.is_empty());
        r.until(&p, "the next preview uses the new level", |s| loud(s) == Some(0.35));
        r.s.stop();
        assert!(r.s.show.is_none() && r.s.leaves.is_empty(), "at once");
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
    fn a_sound_file_is_heard_after_a_rest_and_goes_round() {
        let d = Folder::new("hover-song");
        let Some(p) = d.make("a.wav", "-f lavfi -i sine=d=1.2") else { return };
        let mut r = rig();
        let loud = |s: &Hover| s.show.as_ref().and_then(Show::loud);
        (0..20).for_each(|_| r.frame(Some(&p)));
        assert!(r.s.show.is_none(), "a sweep is not heard");
        let default = f32::from(DEFAULT_MEDIA_VOLUME) / 100.0;
        r.until(&p, "is heard", |s| s.plays() && loud(s) == Some(default));
        assert!(r.s.shown().is_none() && r.s.length().is_some_and(|l| (l - 1.2).abs() < 0.05));
        for _ in 0..2 {
            r.until(&p, "comes to its end", |s| s.part() > 0.7);
            r.until(&p, "is heard again", |s| (0.05..0.4).contains(&s.part()) && loud(s) == Some(default));
        }
        r.quiet = true;
        r.frame(Some(&p));
        assert_eq!(loud(&r.s), Some(0.0), "it gives way");
        r.frame(None);
        assert!(!r.s.plays() && !r.s.leaves.is_empty(), "the sound fades");
        (0..30).for_each(|_| r.frame(None));
        assert!(r.s.leaves.is_empty());
        let bad = d.0.join("bad.mp3");
        std::fs::write(&bad, [7; 4000]).unwrap();
        r.until(&bad, "gives up", |s| s.failed);
        (0..100).for_each(|_| r.frame(Some(&bad)));
        assert!(r.s.show.is_none());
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
