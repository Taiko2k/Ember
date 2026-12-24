//! What features do with each other: the sort gun, the file manager page, players and gizmos.

use std::path::{Path, PathBuf};

use glam::Vec3;

use super::gun::Behind;
use super::gun::tests::{H, Range};
use super::object::State;
use super::*;

const TIP: Vec3 = Vec3::new(0.0, 1.2, -1.5);

/// The range, and the page open on its folder.
struct Both {
    r: Range,
    on: Option<String>,
    px: f32,
}

impl Both {
    fn new(name: &str) -> Self {
        let mut r = Range::new(name);
        let dir = r.dir.clone();
        r.files.browser.go_home(dir);
        let mut b = Self { r, on: None, px: 100.0 };
        b.until(|f| f.browser.lists("cats"));
        b
    }

    /// As in the app: the page hears of the laser, or of the gun's beam, before the gun aims.
    fn frame(&mut self) {
        self.r.run(&[], 1);
        self.r.files.show_page(true);
        if let Some(on) = &self.on {
            self.r.files.on_page(H, Some(on), (self.px, 100.0), TIP);
        }
        let behind = if self.on.is_some() { Behind::Panel } else { Behind::Nothing };
        self.r.files.aim_gun(H, behind, 1.0);
        self.r.files.frame_page();
    }

    fn until(&mut self, done: impl Fn(&Files) -> bool) {
        for _ in 0..3000 {
            self.frame();
            if done(&self.r.files) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("it never came to that: {}", self.r.says());
    }

    fn aim(&mut self, on: String) {
        self.on = Some(on);
        self.frame();
        self.frame();
    }

    /// Shoots, and waits until this file is there.
    fn shoot(&mut self, file: &str) {
        let now = self.r.now;
        assert!(!self.r.files.start_drag(H, now), "the page doesn't take the trigger");
        self.r.files.press_held(H);
        let file = self.r.dir.join(file);
        self.until(|_| file.exists());
    }

    fn goes_to(&self) -> Option<PathBuf> {
        self.r.files.browser_target(H)
    }
}

fn is_there(dir: &Path, file: &str) -> bool {
    dir.join(file).exists()
}

#[test]
fn a_gun_shoots_into_what_the_page_shows() {
    let mut b = Both::new("page-gun");
    b.r.load(Node::Copy);
    b.r.pick_up();
    let dir = b.r.dir.clone();
    // A folder's tile: it glows, and the file that is loaded is in the large preview.
    b.aim(b.r.files.browser.item("cats"));
    assert_eq!(b.goes_to(), Some(dir.join("cats")));
    assert!(b.r.files.browser.glows().is_some_and(|(on, moves)| on.starts_with('i') && !moves));
    assert_eq!(b.r.files.browser.previewed(), Some(dir.join("from/1.png")));
    b.shoot("cats/1.png");
    assert_eq!(b.r.ready(), "2.txt");
    // The folder that is shown, and a crumb.
    b.aim("shown".into());
    assert_eq!(b.goes_to(), Some(dir.clone()));
    b.shoot("2.txt");
    b.aim(b.r.files.browser.last_crumb());
    assert_eq!(b.goes_to(), Some(dir.clone()));
    b.shoot("3.png");
    assert!(is_there(&dir, "from/3.png"));
    assert!(b.r.files.bolts().len() <= 3 && b.r.files.objects.len() == 4, "no object came of it");
}

#[test]
fn a_video_in_the_gun_is_previewed_and_shot_though_it_plays() {
    let mut b = Both::new("page-gun-video");
    let dir = b.r.dir.clone();
    // Newer than the others, so it comes first. It needs not be a real one.
    std::fs::write(dir.join("from/0.mkv"), "no video").unwrap();
    let film = b.r.real(vec![dir.join("from/0.mkv")], Vec3::new(2.0, 1.2, -1.0));
    b.r.load(Node::Move);
    // Its own object plays it.
    b.r.files.objects.get_mut(&film).unwrap().body.grip(0, (Vec3::new(2.0, 1.2, -1.0), Default::default()));
    b.r.files.press_held(0);
    b.r.files.grip_up(0);
    b.r.files.objects.get_mut(&film).unwrap().body.state = State::Resting;
    assert!(b.r.files.objects[&film].show.is_some());
    b.r.pick_up();
    assert_eq!(b.r.ready(), "0.mkv");
    b.aim(b.r.files.browser.item("dogs"));
    assert_eq!(b.r.files.browser.previewed(), Some(dir.join("from/0.mkv")));
    b.shoot("dogs/0.mkv");
    assert!(!is_there(&dir, "from/0.mkv"));
    b.until(|f| f.objects.get(&film).is_none_or(|o| o.files[0] == dir.join("dogs/0.mkv")));
}

#[test]
fn a_folder_dragged_out_of_the_page_loads_the_gun() {
    let mut b = Both::new("page-out-gun");
    let dir = b.r.dir.clone();
    b.on = Some(b.r.files.browser.item("from"));
    b.frame();
    let now = b.r.now;
    assert!(b.r.files.start_drag(H, now));
    b.on = None;
    b.frame();
    b.r.files.released(now, false, None);
    b.until(|f| f.objects.values().all(|o| o.body.state == State::Resting));
    let out = *b.r.files.objects.keys().last().unwrap();
    assert_eq!((b.r.files.objects.len(), b.r.files.objects[&out].files.clone()), (5, vec![dir.join("from")]));
    b.until(|f| f.objects[&out].about.kind == Kind::Folder);
    let (gun, to) = (b.r.gun, b.r.at_node(b.r.gun, Node::Input(0)));
    b.r.pull(out, Node::Move, to, false);
    b.r.loaded();
    assert_eq!((b.r.files.gun_node(gun), b.r.ready()), (Node::Move, "1.png".into()));
}

#[test]
fn a_result_of_a_gizmo_goes_into_the_page_and_into_the_gun_s_folder() {
    let mut b = Both::new("page-result");
    let dir = b.r.dir.clone();
    b.r.load(Node::Copy);
    // Temporary files, as the cropper and the converter make them.
    let place = b.r.files.temp.folder().unwrap();
    let made: Vec<_> = ["part.png", "film.mp4"].iter().map(|n| place.join(n)).collect();
    for m in &made {
        std::fs::write(m, "made").unwrap();
    }
    // Sent to the page from the hand.
    let id = b.r.real(vec![made[0].clone()], Vec3::new(2.0, 1.2, -1.0));
    b.r.files.grip[H] = Some(id);
    let hand = (Vec3::new(0.2, 1.2, -0.3), Default::default());
    assert!(b.r.files.grip_down(H, Some(hand)));
    b.aim(b.r.files.browser.item("cats"));
    // Past the gun, which floats in front of the hand.
    let aim = (hand.0 + Vec3::Y * 0.3, hand.1);
    assert!(b.r.files.aim_held(H, aim, Some((1.2, Some(Surface::Page)))).is_some());
    assert!(b.r.files.stick(H, (0.0, 1.0)));
    b.frame();
    b.r.files.grip_up(H);
    b.until(|f| !f.objects.contains_key(&id));
    assert!(is_there(&dir, "cats/part.png"));
    b.on = None;
    // Into the object of the folder that the gun is loaded with, which it notices.
    let id = b.r.real(vec![made[1].clone()], Vec3::new(2.0, 1.2, -1.0));
    let source = b.r.source;
    let at = b.r.files.objects[&source].body.pos;
    b.r.pull(id, Node::Move, at, false);
    b.until(|_| is_there(&dir, "from/film.mp4"));
    for _ in 0..2000 {
        if b.r.count() == 4 {
            return;
        }
        b.frame();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("the gun has {} files", b.r.count());
}
