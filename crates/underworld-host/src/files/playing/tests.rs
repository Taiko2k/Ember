//! What hands do with players. The files don't have to exist: a player that failed is one too.

use std::path::PathBuf;

use glam::Quat;

use super::super::object::State;
use super::*;
use crate::gfx::icons::Icons;
use crate::modules::retained::Retained;

const EYE: Vec3 = Vec3::new(0.0, 1.6, 0.0);

struct Rig {
    files: Files,
    retained: Retained,
    now: f64,
}

impl Rig {
    fn new(names: &[&str]) -> Self {
        static RIGS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = RIGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let cache = std::env::temp_dir().join(format!("underworld-playing-test-{}-{n}", std::process::id()));
        let mut files = Files::with_cache(Icons::default(), false, cache);
        for (i, name) in names.iter().enumerate() {
            files.add(vec![PathBuf::from(name)], Vec3::new(i as f32, 1.5, -1.0), Some(EYE), State::Resting, 0.0, None);
        }
        Self { files, retained: Retained::default(), now: 1.0 }
    }

    /// Hand 1 is in front of the first object, and `aim` is where its laser goes.
    fn frame(&mut self, hand: usize, aim: Option<Vec3>) {
        self.now += 1.0 / 90.0;
        self.files.frame(self.now, 1.0 / 90.0, [None; 2], Some(EYE), None);
        if let Some(to) = aim {
            self.files.point(hand, Self::ray(to), 9.0);
        }
        self.files.sync(&mut self.retained, EYE, self.now);
        self.files.take_screens();
    }

    fn ray(to: Vec3) -> Pose {
        let from = Vec3::new(0.2, 1.3, 0.0);
        (from, Quat::from_rotation_arc(Vec3::NEG_Z, (to - from).normalize()))
    }

    fn hold(&mut self, id: u32, hand: usize) {
        self.files.objects.get_mut(&id).unwrap().body.grip(hand, (Vec3::new(0.0, 1.4, -0.6), Quat::IDENTITY));
    }

    fn open(&mut self, id: u32) {
        self.hold(id, 0);
        self.files.press_held(0);
        self.files.grip_up(0);
        self.files.objects.get_mut(&id).unwrap().body.state = State::Resting;
        self.frame(1, None);
    }

    fn show(&mut self, id: u32) -> &mut Show {
        self.files.objects.get_mut(&id).unwrap().show.as_mut().unwrap()
    }

    fn at(&self, id: u32, button: usize) -> Vec3 {
        let o = &self.files.objects[&id];
        o.body.place(o.aim_strip(button).unwrap(), EYE)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.files.cache);
    }
}

#[test]
fn a_click_opens_it_and_another_one_closes_it() {
    let mut r = Rig::new(&["/nowhere/a.flac", "/nowhere/b.mkv", "/nowhere/c.png"]);
    let compact = r.files.objects[&1].body.half;
    r.open(1);
    assert!(r.show(1).wanted(), "it plays by itself");
    assert!(r.files.objects[&1].body.half.x > compact.x);
    let strip = PanelId(PANELS + STRIP);
    assert!(r.retained.panels.contains_key(&(super::super::MODULE, strip)));
    // Another one: only that one plays.
    r.open(2);
    assert!(!r.show(1).wanted() && r.show(2).wanted());
    r.open(1);
    assert!(r.files.objects[&1].show.is_none() && !r.files.objects[&1].expanded);
    assert!(!r.retained.panels.contains_key(&(super::super::MODULE, strip)));
    assert_eq!(r.files.objects[&1].body.half, compact);
    r.open(3);
    assert!(r.files.objects[&3].show.is_none());
}

#[test]
fn one_that_only_passes_through_does_not_play() {
    let mut r = Rig::new(&["/nowhere/a.flac"]);
    r.files.objects.get_mut(&1).unwrap().body.state = State::Transient { hand: 1, tip: None };
    assert!(!r.files.holding(1));
    r.files.press_held(1);
    r.files.toggle_player(1, 1);
    assert!(r.files.objects[&1].show.is_none());
}

#[test]
fn the_laser_presses_play_and_drags_the_bar_and_nothing_else() {
    let mut r = Rig::new(&["/nowhere/a.mkv"]);
    r.open(1);
    // Its nodes and what is behind it get nothing.
    r.files.pretend = true;
    for hand in [0, 1] {
        r.files.show_works(1, 10.0);
        let was = r.show(1).wanted();
        r.frame(hand, Some(r.at(1, 0)));
        assert_eq!(r.files.on_part[hand], Some((1, Part::Player(Button::Play))));
        assert!(r.files.on_node[hand].is_none() && r.files.press(hand));
        assert_ne!(r.show(1).wanted(), was);
        r.files.release_bar(hand);
        r.files.show_works(1, 10.0);
        r.frame(hand, Some(r.at(1, 30)));
        assert!(r.files.press(hand) && !r.files.start_drag(hand, r.now));
        r.frame(hand, Some(r.at(1, 60)));
        assert!((r.show(1).strip(Card::Film(320, 180)).at - 6.0).abs() < 0.1);
        // Past its end, and off the object.
        r.frame(hand, Some(r.at(1, 100) + Vec3::X * 0.5));
        assert!((r.show(1).strip(Card::Film(320, 180)).at - 10.0).abs() < 0.1);
        // The other hand can't take it away.
        r.frame(1 - hand, Some(r.at(1, 10)));
        assert!(r.files.press(1 - hand));
        r.files.release_bar(1 - hand);
        assert!(r.show(1).strip(Card::Film(320, 180)).held);
        r.files.release_bar(hand);
        assert!(!r.show(1).strip(Card::Film(320, 180)).held);
        r.frame(hand, Some(r.at(1, 50)));
        assert!(!r.show(1).strip(Card::Film(320, 180)).held, "it is let go");
    }
}

#[test]
fn the_stick_to_the_left_plays_and_pauses_what_the_same_hand_holds() {
    let mut r = Rig::new(&["/nowhere/a.flac", "/nowhere/b.png"]);
    r.open(1);
    r.files.show_works(1, 10.0);
    r.hold(1, 1);
    let ahead = r.files.held_ahead(1);
    for wanted in [false, true] {
        for _ in 0..5 {
            assert!(r.files.stick(1, (-0.9, 0.2)));
        }
        assert_eq!(r.show(1).wanted(), wanted, "once for each push");
        r.files.stick(1, (0.0, 0.0));
    }
    assert!(r.files.held_ahead(1) == ahead && r.files.menu.is_none());
    // The menu has the stick for itself.
    r.files.stick(1, (0.9, 0.0));
    r.files.stick(1, (0.0, 0.0));
    assert!(r.files.menu.is_some());
    r.files.stick(1, (-0.9, 0.0));
    assert!(r.show(1).wanted());
}

#[test]
fn dismissed_or_out_of_sight_it_is_silent() {
    let mut r = Rig::new(&["/nowhere/a.flac"]);
    r.open(1);
    r.files.show_works(1, 10.0);
    r.files.pause_all();
    assert!(!r.show(1).wanted());
    r.files.toggle_play(1, 1);
    assert!(r.show(1).wanted());
    let now = r.now;
    r.files.objects.get_mut(&1).unwrap().body.vanish(now);
    r.frame(1, None);
    assert!(!r.show(1).wanted());
    (0..40).for_each(|_| r.frame(1, None));
    assert!(r.files.objects.is_empty());
}

impl Files {
    /// As if the file were there and this long, s.
    fn show_works(&mut self, id: u32, seconds: f64) {
        self.objects.get_mut(&id).unwrap().show.as_mut().unwrap().pretend(seconds);
    }
}

/// The right hand holds a film that plays.
pub(in crate::files) fn scene(look: impl FnOnce(&Files)) {
    let mut r = Rig::new(&["/nowhere/a.mkv"]);
    r.hold(1, 1);
    r.files.press_held(1);
    r.frame(1, None);
    assert!(r.show(1).wanted());
    look(&r.files);
}

#[test]
fn a_dismissed_video_is_heard_and_leaves_no_program() {
    let dir = crate::film::tests::Folder::new("dismissed");
    let Some(film) = dir.make("a film.mkv", "-f lavfi -i testsrc2=s=320x240:r=30:d=20 -f lavfi -i sine=d=20 -preset ultrafast") else { return };
    // Other programs that have this file open.
    let film = film.canonicalize().unwrap();
    let programs = || std::fs::read_dir("/proc").unwrap().flatten().filter(|p| {
        let own = p.file_name().to_str().and_then(|n| n.parse().ok()) == Some(std::process::id());
        !own && std::fs::read_dir(p.path().join("fd")).into_iter().flatten().flatten().any(|f| std::fs::read_link(f.path()).is_ok_and(|to| to == film))
    }).count();
    let mut r = Rig::new(&[film.to_str().unwrap()]);
    r.open(1);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while programs() == 0 {
        assert!(std::time::Instant::now() < end, "it never played");
        r.frame(1, None);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    r.files.take_feel();
    assert!(r.files.dismiss_with_back(1, 1));
    assert!(matches!(r.files.take_feel()[..], [Feel::Dismiss { hand: Some(1), .. }]));
    while programs() > 0 || !r.files.objects.is_empty() {
        assert!(std::time::Instant::now() < end, "{} are left", programs());
        r.frame(1, None);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
