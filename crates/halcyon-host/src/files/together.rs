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

/// The folder "from" of the page is out in the hand, dragged with the trigger.
fn folder_in_hand(b: &mut Both) -> u32 {
    b.aim(b.r.files.browser.item("from"));
    let now = b.r.now;
    assert!(b.r.files.start_drag(H, now));
    b.on = None;
    b.frame();
    let out = b.r.files.node.as_ref().unwrap().out.unwrap();
    b.until(|f| f.objects[&out].about.kind == Kind::Folder);
    out
}

#[test]
fn a_folder_from_the_page_loads_the_gun_by_the_laser_or_when_it_is_close() {
    for close in [false, true] {
        let mut b = Both::new(if close { "page-gun-close" } else { "page-gun-aimed" });
        let (gun, dir) = (b.r.gun, b.r.dir.clone());
        if !close {
            b.r.files.objects.get_mut(&gun).unwrap().body.pos = Vec3::new(3.0, 1.2, -1.0);
        }
        let out = folder_in_hand(&mut b);
        for _ in 0..90 {
            b.frame();
        }
        let node = b.r.at_node(gun, Node::Input(0));
        let aim = if close {
            // Beside the hand, with the laser on nothing.
            let at = b.r.files.objects[&out].body.pos;
            b.r.files.objects.get_mut(&gun).unwrap().body.pos = at + Vec3::X * 0.05;
            (at, glam::Quat::from_rotation_x(1.5))
        } else {
            (node + Vec3::Z * 0.8, Default::default())
        };
        b.frame();
        assert!(b.r.files.catch_wire(H, aim, 9.0).is_some());
        assert_eq!(b.r.files.caught[H].as_ref().map(|o| (o.object, o.node, o.fit.clone())), Some((gun, Some(Node::Input(0)), wire::Fit::Yes)), "{close}");
        let now = b.r.now;
        // Behind it is a window, which gets nothing.
        b.r.files.released(now, true, None);
        b.r.loaded();
        assert_eq!((b.r.files.gun_node(gun), b.r.ready()), (Node::Move, "1.png".into()));
        b.until(|f| f.objects[&out].body.state == State::Resting);
        assert!(dir.join("from/1.png").exists());
    }
}

#[test]
fn out_of_reach_of_the_gun_a_folder_only_lands() {
    let mut b = Both::new("page-gun-miss");
    let gun = b.r.gun;
    let out = folder_in_hand(&mut b);
    b.r.files.objects.get_mut(&gun).unwrap().body.pos = Vec3::Y * 9.0;
    b.frame();
    assert!(b.r.files.catch_wire(H, (Vec3::Y * 5.0, glam::Quat::from_rotation_x(-1.5)), 0.5).is_none());
    let now = b.r.now;
    b.r.files.released(now, false, None);
    b.until(|f| f.objects[&out].body.state == State::Resting);
    assert!(b.r.files.objects[&gun].input(Node::Input(0)).unwrap().from.is_none());
}

/// Drags the wire of an input to this place on the page, and lets go. What glowed there.
fn wire_to(b: &mut Both, gizmo: u32, on: String) -> Option<(String, bool)> {
    b.on = None;
    b.frame();
    assert!(b.r.files.drag_node(H, gizmo, Node::Input(0)));
    for _ in 0..40 {
        b.frame();
    }
    b.aim(on);
    b.r.files.wire(H, Some(TIP));
    let glows = b.r.files.browser.glows();
    let now = b.r.now;
    b.r.files.released(now, false, None);
    b.frame();
    glows
}

#[test]
fn the_gun_s_input_goes_to_a_folder_of_the_page_or_the_one_that_is_shown() {
    let mut b = Both::new("page-input-gun");
    let (gun, dir) = (b.r.gun, b.r.dir.clone());
    std::fs::write(dir.join("note.txt"), "x").unwrap();
    b.until(|f| f.browser.lists("note.txt"));
    let objects = b.r.files.objects.len();
    for (on, folder, glow) in [("from", dir.join("from"), None), ("note.txt", dir.clone(), Some("shown"))] {
        let on = b.r.files.browser.item(on);
        let glows = wire_to(&mut b, gun, on).unwrap();
        assert!(!glows.1 && glow.map_or(glows.0.starts_with('i'), |g| glows.0 == g), "{glows:?}");
        let input = b.r.files.objects[&gun].input(Node::Input(0)).unwrap();
        assert_eq!((&input.value, input.from, input.moves), (&gizmo::Value::Files(vec![folder.clone()]), None, false));
        b.until(|f| f.objects[&gun].gun().unwrap().folder.as_ref() == Some(&folder));
    }
    assert_eq!(b.r.files.objects.len(), objects, "no object came of it");
    assert!(dir.join("note.txt").exists());
}

#[test]
fn other_inputs_go_to_files_of_the_page_and_in_an_open_folder() {
    let mut b = Both::new("page-input-crop");
    let dir = b.r.dir.clone();
    let temp = b.r.files.temp.clone();
    b.r.files.add_maker(Box::new(crop::Cropper::new(temp.clone(), None)));
    b.r.files.add_maker(Box::new(convert::Converter::new(temp, dir.join("cache"))));
    for f in ["a.png", "b.mp4"] {
        std::fs::write(dir.join(f), "not a real one").unwrap();
    }
    // Not refused by the cropper.
    image::RgbImage::new(8, 8).save(dir.join("a.png")).unwrap();
    b.until(|f| f.browser.lists("a.png") && f.browser.lists("b.mp4"));
    let video = b.r.taken(convert::VIDEO, Vec3::new(-3.0, 1.2, -1.0));
    for (on, glows) in [("a.png", false), ("b.mp4", true)] {
        let on = b.r.files.browser.item(on);
        assert_eq!(wire_to(&mut b, video, on).is_some(), glows);
    }
    assert_eq!(b.r.files.objects[&video].input(Node::Input(0)).unwrap().value, gizmo::Value::Files(vec![dir.join("b.mp4")]));
    let crop = b.r.taken(crop::CROP, Vec3::new(3.0, 1.2, -1.0));
    let value = |b: &Both| b.r.files.objects[&crop].input(Node::Input(0)).unwrap().value.clone();
    // A folder is no picture.
    let on = b.r.files.browser.item("cats");
    assert_eq!(wire_to(&mut b, crop, on), None);
    assert_eq!(value(&b), gizmo::Value::None);
    assert!(b.r.files.objects[&crop].note.is_some());
    let on = b.r.files.browser.item("a.png");
    assert!(wire_to(&mut b, crop, on).is_some_and(|g| g.0.starts_with('i')));
    assert_eq!(value(&b), gizmo::Value::Files(vec![dir.join("a.png")]));
    // A file in the frame of an open folder.
    b.on = None;
    let folder = b.r.source;
    // In the other hand for a moment, which opens it.
    let at = b.r.files.objects[&folder].body.pos;
    b.r.files.objects.get_mut(&folder).unwrap().body.grip(0, (at, Default::default()));
    b.r.files.press_held(0);
    b.r.files.objects.get_mut(&folder).unwrap().body.state = State::Resting;
    b.until(|f| f.objects[&folder].open_folder().is_some_and(|o| o.files.len() == 4));
    let o = &b.r.files.objects[&folder];
    let k = o.open_folder().unwrap().files.iter().position(|f| f.entry.name == "3.png").unwrap();
    let at = o.body.place(o.page(None, &[]).unwrap().center(k).unwrap().extend(0.0), b.r.files.eye);
    let way = o.body.shown_rot(b.r.files.eye);
    assert!(b.r.files.drag_node(H, crop, Node::Input(0)));
    b.frame();
    assert!(b.r.files.catch_wire(H, (at + way * Vec3::Z * 0.3, way), 9.0).is_some());
    assert_eq!(b.r.files.on_tile[H], Some((folder, k)), "it lights up");
    let now = b.r.now;
    b.r.files.released(now, false, None);
    assert_eq!(value(&b), gizmo::Value::Files(vec![dir.join("from/3.png")]));
}

#[test]
fn a_held_folder_is_sent_to_the_gun() {
    let mut b = Both::new("send-gun");
    let (gun, source) = (b.r.gun, b.r.source);
    b.r.files.objects.get_mut(&gun).unwrap().body.pos = Vec3::new(3.0, 1.2, -1.0);
    let hand = (Vec3::new(3.0, 1.2, 0.5), Default::default());
    b.r.files.grip[H] = Some(source);
    assert!(b.r.files.grip_down(H, Some(hand)));
    assert!(b.r.files.aim_held(H, hand, None).is_some() && b.r.files.aims_at_object(H));
    assert!(b.r.files.stick(H, (0.0, 1.0)) && b.r.files.sent(H));
    b.r.files.grip_up(H);
    b.r.loaded();
    assert!(b.r.files.objects[&gun].input(Node::Input(0)).unwrap().from.is_some_and(|f| f.0 == source));
}
