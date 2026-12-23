//! With files that ffmpeg makes on the spot, and a sound card that nobody hears.

use std::time::{Duration, Instant};

use super::*;
use crate::film::tests::Folder;
use crate::sound::player::timed;

struct Rig {
    s: Show,
    start: Instant,
}

impl Rig {
    fn new(path: &Path, kind: Kind) -> Self {
        Self { s: Show::open(path, kind, timed(), &crate::film::in_memory()), start: Instant::now() }
    }

    fn frame(&mut self) {
        self.s.step(self.start.elapsed().as_secs_f64());
        std::thread::sleep(Duration::from_millis(5));
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&Show) -> bool) {
        let t = Instant::now();
        while !done(&self.s) {
            assert!(t.elapsed() < Duration::from_secs(20), "{what}: {:?} at {}", self.s.phase, self.s.at());
            self.frame();
        }
    }

    fn run(&mut self, seconds: f64) {
        let t = Instant::now();
        while t.elapsed().as_secs_f64() < seconds {
            self.frame();
        }
    }

    /// How far the picture's clock is from what is heard, at worst.
    fn worst(&mut self, seconds: f64) -> f64 {
        let (t, mut worst) = (Instant::now(), 0.0f64);
        while t.elapsed().as_secs_f64() < seconds {
            self.frame();
            if self.s.phase == Phase::Playing {
                // Heard is this and up to one step more.
                let heard = self.s.sound.now().position - self.s.sound.delay();
                worst = worst.max((self.s.at() - heard - 512.0 / 48e3).abs());
            }
        }
        worst
    }
}

const PICTURE: &str = "-f lavfi -i testsrc2=s=320x180:r=30:d=4";

#[test]
fn a_film_starts_by_itself_and_stays_with_its_sound() {
    let d = Folder::new("show");
    let Some(p) = d.make("a.mkv", &format!("{PICTURE} -f lavfi -i sine=440:d=4 -c:v mpeg4 -c:a flac")) else { return };
    let mut r = Rig::new(&p, Kind::Video);
    r.until("starts", |s| s.at() > 0.1);
    assert!(r.s.shown().is_some() && r.s.size() == Some((320, 180)));
    let w = r.worst(0.8);
    assert!(w < 0.05, "{w}");
    r.s.toggle(&crate::film::in_memory());
    r.run(0.1);
    let at = r.s.at();
    r.run(0.3);
    assert!(!r.s.wanted() && r.s.at() == at, "it stands still");
    r.s.toggle(&crate::film::in_memory());
    r.until("goes on", |s| s.at() > at + 0.05);
    assert!(r.worst(0.4) < 0.05);
    // A drag of the bar, and on.
    for i in 0..30 {
        r.s.drag(0.2 + i as f32 * 0.02);
        r.frame();
    }
    assert!(r.s.strip(Card::Film(320, 180)).held && r.s.phase == Phase::Paused);
    r.s.drop_bar();
    assert!((r.s.at() - 0.78 * 4.0).abs() < 0.1, "{}", r.s.at());
    r.until("goes on there", |s| s.at() > 3.2);
    assert!(r.worst(0.3) < 0.05);
    // At its end it starts over by itself.
    r.until("again", |s| (0.1..1.0).contains(&s.at()));
    assert!(r.s.wanted() && r.s.strip(Card::Film(320, 180)).at < 1.0);
    assert!(r.worst(0.3) < 0.05);
}

#[test]
fn round_after_round_it_stays_with_its_sound_and_always_shows_a_frame() {
    let d = Folder::new("rounds");
    let Some(p) = d.make("a.mkv", "-f lavfi -i testsrc2=s=320x180:r=30:d=1.2 -f lavfi -i sine=440:d=1.2 -c:v mpeg4 -c:a flac") else { return };
    let mut r = Rig::new(&p, Kind::Video);
    r.until("starts", |s| s.at() > 0.1);
    for round in 0..5 {
        let w = r.worst(0.5);
        assert!(w < 0.05, "{round}: {w}");
        let (mut gap, mut last) = (Instant::now(), 0.0);
        r.until("starts over", |s| {
            assert!(s.shown().is_some(), "never empty");
            let back = s.at() < last && s.at() > 0.0;
            if s.at() < last && s.at() == 0.0 {
                return false;
            }
            if s.at() > last && !back {
                gap = Instant::now();
            }
            last = s.at();
            back
        });
        println!("round {round}: {:?} without a new frame", gap.elapsed());
        assert!(gap.elapsed() < Duration::from_millis(900));
    }
}

#[test]
fn a_single_frame_starts_no_crowd_of_programs() {
    let d = Folder::new("single");
    let Some(p) = d.make("a.mkv", "-f lavfi -i testsrc2=s=320x180:r=30:d=0.03 -c:v ffv1") else { return };
    let mut r = Rig::new(&p, Kind::Video);
    r.until("is there", |s| s.shown().is_some());
    let (t, mut starts, mut last) = (Instant::now(), 0, r.s.begun);
    while t.elapsed() < Duration::from_millis(2500) {
        r.frame();
        starts += u32::from(r.s.begun != last);
        last = r.s.begun;
        assert!(r.s.shown().is_some());
    }
    assert!((1..=4).contains(&starts), "{starts}");
}

#[test]
fn paused_at_the_end_it_stays_there() {
    let d = Folder::new("paused-end");
    let Some(p) = d.make("a.mkv", "-f lavfi -i testsrc2=s=320x180:r=30:d=2 -c:v mpeg4") else { return };
    let mut r = Rig::new(&p, Kind::Video);
    r.until("starts", |s| s.at() > 0.1);
    r.s.pause();
    r.s.drag(1.0);
    r.s.drop_bar();
    r.run(1.3);
    assert!(!r.s.wanted() && r.s.at() == 2.0);
    r.s.toggle(&crate::film::in_memory());
    r.until("goes on from the start", |s| (0.05..1.0).contains(&s.at()));
}

#[test]
fn sound_and_picture_need_not_be_as_long() {
    let d = Folder::new("lengths");
    let Some(p) = d.make("short.mkv", &format!("{PICTURE} -f lavfi -i sine=440:d=1 -c:v mpeg4 -c:a flac")) else { return };
    let mut r = Rig::new(&p, Kind::Video);
    r.until("the picture goes on alone", |s| s.at() > 2.0);
    r.until("up to its end", |s| s.at() > 3.8);
    r.until("and both start over", |s| (0.05..1.0).contains(&s.at()));
    assert_eq!(r.s.phase, Phase::Playing);
    let p = d.make("long.mkv", "-f lavfi -i testsrc2=s=320x180:r=30:d=1 -f lavfi -i sine=440:d=2 -c:v mpeg4 -c:a flac").unwrap();
    let mut r = Rig::new(&p, Kind::Video);
    r.until("the sound goes on alone", |s| s.at() > 1.8);
    r.until("and both start over", |s| (0.05..1.0).contains(&s.at()));
}

#[test]
fn without_sound_a_plain_clock_runs() {
    let d = Folder::new("silent");
    let Some(p) = d.make("a.mkv", &format!("{PICTURE} -c:v mpeg4")) else { return };
    let mut r = Rig::new(&p, Kind::Video);
    r.until("starts", |s| s.at() > 0.05);
    let (from, t) = (r.s.at(), Instant::now());
    r.run(1.0);
    assert!((r.s.at() - from - t.elapsed().as_secs_f64()).abs() < 0.05);
    assert_eq!(r.s.strip(Card::Film(320, 180)).message, None, "that it has no sound is nothing wrong");
}

#[test]
fn only_sound_in_a_video_file_plays_as_sound() {
    let d = Folder::new("only-sound");
    let Some(p) = d.make("a.mkv", "-f lavfi -i sine=440:d=2 -c:a flac") else { return };
    let mut r = Rig::new(&p, Kind::Video);
    assert!(r.s.is_film());
    r.until("starts", |s| s.at() > 0.1);
    assert!(!r.s.is_film());
    r.until("ends", |s| s.over);
}

#[test]
fn a_sound_file_plays_and_its_bar_moves() {
    let d = Folder::new("sound");
    let Some(p) = d.make("a.flac", "-f lavfi -i sine=440:d=3") else { return };
    let mut r = Rig::new(&p, Kind::Audio);
    r.until("starts", |s| s.at() > 0.1);
    r.s.drag(0.5);
    r.run(0.05);
    assert_eq!(r.s.strip(Card::Sound).at, 1.5);
    r.s.drop_bar();
    r.until("goes on there", |s| s.at() > 1.6);
    assert!(r.s.at() < 2.0);
    r.s.drag(1.0);
    r.s.drop_bar();
    r.until("ends", |s| s.over);
    // The bar brings it back.
    r.s.drag(0.0);
    r.s.drop_bar();
    r.until("plays again", |s| (0.1..1.0).contains(&s.at()));
}

#[test]
fn what_cannot_be_played_says_so() {
    let d = Folder::new("wrong");
    if d.make("a.flac", "-f lavfi -i sine=440:d=1").is_none() {
        return;
    }
    for (name, kind) in [("a.mp4", Kind::Video), ("b.mp3", Kind::Audio)] {
        let p = d.0.join(name);
        std::fs::write(&p, [7; 3000]).unwrap();
        let mut r = Rig::new(&p, kind);
        r.until("fails", |s| s.trouble.is_some());
        assert!(matches!(r.s.strip(Card::Film(320, 180)).message, Some((_, true))), "{name}");
        assert!(r.s.shown().is_none());
    }
}
