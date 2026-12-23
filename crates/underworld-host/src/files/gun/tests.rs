//! The gun among objects, with made-up files.

use super::super::tests::{HAND, Rig, names, place};
use super::super::{Kind, State};
use super::*;
use std::time::{Duration, SystemTime};

/// Where the folder objects are for [`aim_at`].
const CATS: Vec3 = Vec3::new(-0.8, 1.2, -1.4);
const DOGS: Vec3 = Vec3::new(0.9, 1.2, -1.4);
const GUN: Vec3 = Vec3::new(0.2, 1.2, -0.45);
/// The hand that has the gun: the one that the rig moves.
pub(in crate::files) const H: usize = 1;

pub(in crate::files) struct Range {
    rig: Rig,
    pub(in crate::files) dir: PathBuf,
    pub(in crate::files) gun: u32,
    pub(in crate::files) source: u32,
    cats: u32,
    dogs: u32,
}

impl Drop for Range {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl std::ops::Deref for Range {
    type Target = Rig;
    fn deref(&self) -> &Rig {
        &self.rig
    }
}

impl std::ops::DerefMut for Range {
    fn deref_mut(&mut self) -> &mut Rig {
        &mut self.rig
    }
}

impl Range {
    /// Three files to sort, the newest first: 1.png, 2.txt, 3.png.
    pub(in crate::files) fn new(name: &str) -> Self {
        let dir = place(name);
        for d in ["from/inner", "cats", "dogs"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        for (k, f) in ["1.png", "2.txt", "3.png"].iter().enumerate() {
            std::fs::write(dir.join("from").join(f), f).unwrap();
            let old = SystemTime::now() - Duration::from_secs(60 * (k as u64 + 1));
            std::fs::File::options().write(true).open(dir.join("from").join(f)).unwrap().set_modified(old).unwrap();
        }
        std::fs::write(dir.join("from/.hidden"), "").unwrap();
        let mut rig = Rig::new();
        rig.files.add_maker(Box::new(Maker));
        let mut folder = |n: &str, at| rig.real(vec![dir.join(n)], at);
        let (source, cats, dogs) = (folder("from", Vec3::new(0.0, 0.2, -1.0)), folder("cats", CATS), folder("dogs", DOGS));
        let gun = rig.taken(ID, GUN);
        Self { rig, dir, gun, source, cats, dogs }
    }

    pub(in crate::files) fn load(&mut self, node: Node) {
        let (source, gun) = (self.source, self.gun);
        let to = self.at_node(gun, Node::Input(0));
        self.pull(source, node, to, false);
        self.loaded();
    }

    pub(in crate::files) fn loaded(&mut self) {
        let id = self.gun;
        self.until(|f| f.objects[&id].gun().unwrap().magazine.known);
    }

    pub(in crate::files) fn pick_up(&mut self) {
        self.files.grip[H] = Some(self.gun);
        assert!(self.files.grip_down(H, Some(HAND)));
        self.files.grip_up(H);
        self.run(&[], 60);
    }

    /// The laser meets this object, or a window.
    fn aim(&mut self, to: Option<u32>, behind: Behind) -> Beam {
        if let Some(to) = to {
            let (from, _) = self.files.gun_ray(H).unwrap();
            // The object comes before the muzzle, as the hand of the rig is still.
            self.files.objects.get_mut(&to).unwrap().body.pos = from + Vec3::NEG_Z * 0.8;
        }
        let beam = self.files.aim_gun(H, behind, 5.0).unwrap();
        if let Some(to) = to {
            self.files.objects.get_mut(&to).unwrap().body.pos = Vec3::new(to as f32, 1.2, -1.4);
        }
        beam
    }

    fn place(&mut self, id: u32, at: Vec3) {
        self.files.objects.get_mut(&id).unwrap().body.pos = at;
    }

    fn shoot(&mut self, to: u32) {
        self.aim(Some(to), Behind::Nothing);
        self.files.press_held(H);
    }

    pub(in crate::files) fn count(&self) -> usize {
        self.files.objects[&self.gun].gun().unwrap().magazine.place().map_or(0, |p| p.1)
    }

    pub(in crate::files) fn ready(&self) -> String {
        self.files.objects[&self.gun].gun().unwrap().magazine.active().map_or("-".into(), |f| f.name.clone())
    }

    pub(in crate::files) fn says(&self) -> String {
        self.files.objects[&self.gun].gun().unwrap().says.as_ref().map_or(String::new(), |s| s.0.clone())
    }

    fn there(&self, d: &str) -> Vec<String> {
        names(&self.dir.join(d))
    }

    /// Until so many files are in a folder.
    fn wait(&mut self, d: &str, n: usize) {
        let d = self.dir.join(d);
        self.until(|_| names(&d).len() == n);
        self.run(&[], 5);
    }

    fn refused(&mut self) -> bool {
        self.files.take_feel().contains(&Feel::Refuse(H))
    }
}

#[test]
fn a_grip_locks_it_until_the_next_one() {
    let mut r = Range::new("gun-latch");
    r.pick_up();
    assert_eq!(r.body(r.gun).holder(), Some(H));
    let (from, way) = r.files.gun_ray(H).unwrap();
    assert!(way.abs_diff_eq(HAND.1 * Vec3::NEG_Z, 1e-3), "along the laser of the hand");
    assert!(from.distance(HAND.0) < 0.35);
    assert!(!r.files.owns_grip(H));
    assert!(r.files.grip_down(H, Some(HAND)) && r.files.owns_grip(H));
    r.run(&[], 5);
    assert_eq!(r.body(r.gun).holder(), Some(H), "until the button is up");
    r.files.grip_up(H);
    r.run(&[], 5);
    assert_eq!((r.body(r.gun).holder(), r.body(r.gun).state), (None, State::Resting));
    // The other hand may take it, and a hidden dashboard puts it down.
    r.pick_up();
    r.files.grip[0] = Some(r.gun);
    assert!(r.files.grip_down(0, Some(HAND)));
    r.files.grip_up(H);
    r.files.grip_up(0);
    assert_eq!(r.body(r.gun).holder(), Some(0));
    let now = r.now;
    r.files.let_go(now);
    r.run(&[], 2);
    assert_eq!(r.files.objects[&r.gun].gun().unwrap().latch, Latch::Open);
}

#[test]
fn a_wire_says_whether_it_copies_or_moves() {
    let mut r = Range::new("gun-wires");
    assert_eq!(r.files.gun_node(r.gun), Node::Input(0));
    r.load(Node::Copy);
    assert_eq!((r.files.gun_node(r.gun), r.ready()), (Node::Copy, "1.png".into()));
    r.pick_up();
    r.files.stick(H, (1.0, 0.0));
    assert_eq!(r.ready(), "2.txt");
    // Only the other mode: the place in the list stays.
    r.load(Node::Move);
    assert_eq!((r.files.gun_node(r.gun), r.ready()), (Node::Move, "2.txt".into()));
    let says = r.files.gun_says(r.gun).unwrap();
    assert!(says.shot.is_none() && says.skips, "aimed at nothing");
    // From its own input: what it lands on decides.
    let (gun, source) = (r.gun, r.source);
    r.files.let_go(0.0);
    for (node, moves) in [(Some(Node::Copy), Node::Copy), (Some(Node::Move), Node::Move), (None, Node::Copy)] {
        let to = node.map_or(r.body(source).pos, |n| r.at_node(source, n));
        r.pull(gun, Node::Input(0), to, false);
        assert_eq!(r.files.gun_node(gun), moves, "{node:?}");
    }
    // Other gizmos still only read.
    assert!(matches!(r.files.fits(source, Node::Move, gun, None), super::super::wire::Fit::Yes));
}

#[test]
fn brought_together_it_moves_and_stays_connected() {
    let mut r = Range::new("gun-join");
    let at = r.body(r.gun).pos;
    let (source, cats) = (r.source, r.cats);
    r.place(source, at + Vec3::X * 0.05);
    r.files.grip[H] = Some(r.source);
    r.files.grip_down(H, Some(HAND));
    r.run(&[], 3);
    assert!(r.files.meets[H].is_some());
    r.files.grip_up(H);
    r.loaded();
    assert_eq!((r.files.gun_node(r.gun), r.ready()), (Node::Move, "1.png".into()));
    // The gun is carried away, and put down beside another folder.
    r.pick_up();
    r.place(source, Vec3::new(3.0, 1.0, 0.0));
    let near = r.body(r.gun).pos;
    r.place(cats, near);
    r.run(&[], 5);
    assert!(r.files.meets[H].is_none());
    r.files.grip_down(H, Some(HAND));
    r.files.grip_up(H);
    r.run(&[], 5);
    assert_eq!(r.files.objects[&r.gun].gun().unwrap().folder, Some(r.dir.join("from")));
}

#[test]
fn shots_move_files_and_overwrite_nothing() {
    let mut r = Range::new("gun-move");
    std::fs::write(r.dir.join("cats/1.png"), "other").unwrap();
    r.load(Node::Move);
    r.pick_up();
    assert_eq!(r.files.objects[&r.gun].gun().unwrap().magazine.place(), Some((1, 3)), "without the folder and the hidden file");
    let (cats, dogs) = (r.cats, r.dogs);
    // As fast as one can click: nothing waits for the disk.
    r.shoot(cats);
    assert_eq!(r.ready(), "2.txt");
    r.shoot(dogs);
    r.shoot(cats);
    assert_eq!((r.ready(), r.files.bolts().len()), ("-".into(), 3));
    r.wait("cats", 3);
    r.wait("dogs", 1);
    assert_eq!((r.there("cats"), r.there("dogs")), (vec!["1 2.png".into(), "1.png".into(), "3.png".into()], vec!["2.txt".to_owned()]));
    assert_eq!(std::fs::read_to_string(r.dir.join("cats/1.png")).unwrap(), "other");
    assert_eq!(r.there("from"), [".hidden", "inner"]);
    r.files.take_feel();
    r.shoot(cats);
    assert!(r.refused() && r.says() == "No file is loaded");
}

#[test]
fn copies_are_marked_and_not_sent_there_twice() {
    let mut r = Range::new("gun-copy");
    r.load(Node::Copy);
    r.pick_up();
    let (cats, dogs, gun) = (r.cats, r.dogs, r.gun);
    let memory = r.taken(super::super::gizmos::FOLDER, Vec3::new(0.0, 2.2, -1.0));
    r.shoot(cats);
    r.files.stick(H, (-1.0, 0.0));
    r.files.stick(H, (0.0, 0.0));
    assert_eq!(r.ready(), "1.png");
    r.files.take_feel();
    r.shoot(cats);
    assert!(r.refused() && r.ready() == "1.png" && r.says() == "It is already there");
    r.shoot(dogs);
    r.shoot(memory);
    assert_eq!(r.ready(), "3.png");
    r.wait("cats", 1);
    r.wait("dogs", 1);
    let Stuff::Folder(files) = &r.files.objects[&memory].stuff else { panic!() };
    assert_eq!(files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["2.txt"]);
    assert_eq!(r.there("from").len(), 5, "all is still there");
    // A folder in memory can't take a moved one.
    r.load(Node::Move);
    r.files.take_feel();
    r.shoot(memory);
    assert!(r.refused() && r.ready() == "3.png");
    assert!(r.files.objects[&gun].gun().unwrap().bolts.len() <= 3);
}

#[test]
fn a_failure_brings_the_file_back_and_says_so() {
    let mut r = Range::new("gun-fail");
    r.load(Node::Move);
    r.pick_up();
    std::fs::remove_dir(r.dir.join("dogs")).unwrap();
    let dogs = r.dogs;
    r.files.take_feel();
    r.shoot(dogs);
    assert_eq!(r.ready(), "2.txt");
    let gun = r.gun;
    r.until(|f| f.objects[&gun].gun().unwrap().says.is_some());
    assert!(r.says().starts_with("1.png is back") && r.refused());
    assert_eq!(r.ready(), "2.txt", "the next shot is not another file than the user saw");
    r.files.stick(H, (-1.0, 0.0));
    assert_eq!(r.ready(), "1.png");
    // One that vanished meanwhile makes room.
    std::fs::remove_file(r.dir.join("from/1.png")).unwrap();
    std::fs::write(r.dir.join("from/0.txt"), "").unwrap();
    r.until(|f| f.objects[&gun].gun().unwrap().magazine.active().is_some_and(|a| a.name == "2.txt"));
    assert_eq!(r.files.objects[&gun].gun().unwrap().magazine.place(), Some((2, 3)), "and a new one is there");
    // Its own folder is no target, and neither is a file.
    let source = r.source;
    r.shoot(source);
    assert_eq!(r.says(), "It comes from there");
    let file = vec![r.dir.join("a.txt")];
    let file = r.real(file, Vec3::new(0.0, 2.0, -1.0));
    r.shoot(file);
    assert_eq!(r.says(), "That is not a folder");
    r.aim(None, Behind::Panel);
    r.files.press_held(H);
    assert_eq!((r.says(), r.ready()), ("That is not a folder".into(), "2.txt".into()));
}

#[test]
fn a_window_is_asked_for_its_folder_first() {
    let mut r = Range::new("gun-window");
    r.load(Node::Move);
    r.pick_up();
    assert_eq!(r.aim(None, Behind::Window("w")).window.as_deref(), Some("w"));
    r.files.press_held(H);
    r.files.press_held(H);
    assert_eq!((r.ready(), r.there("from").len()), ("3.png".into(), 5), "nothing is moved yet");
    let into = r.dir.join("cats");
    for n in 0..2 {
        r.until(|f| f.shot_due() == Some(H));
        assert!(r.files.start_shot(H) && r.files.shot_ray(H).is_some());
        r.until(|f| f.node.as_ref().is_some_and(|n| n.button == Button::Due));
        assert!(r.files.take_grab());
        let nests = std::fs::read_dir(r.files.cache.join("targets")).unwrap().flatten();
        let probe = nests.flat_map(|n| std::fs::read_dir(n.path()).unwrap().flatten()).next().unwrap().path();
        r.run(&[underworld_dnd::Event::Started], 1);
        assert!(!r.files.shot_lands(true));
        r.run(&[], 30);
        assert!(r.files.shot_lands(true), "after a moment");
        let now = r.now;
        r.files.released(now, true, None);
        if n == 0 {
            assert_eq!(r.there("cats").len(), 0);
        }
        std::fs::rename(&probe, into.join(probe.file_name().unwrap())).unwrap();
        r.run(&[underworld_dnd::Event::Ended { dropped: true }], 1);
        r.until(|f| f.quests.is_empty());
    }
    r.wait("cats", 2);
    assert_eq!(r.there("cats"), ["1.png", "2.txt"]);
    // One that is let go off the windows comes back.
    r.aim(None, Behind::Window("w"));
    r.files.press_held(H);
    r.until(|f| f.shot_due().is_some());
    r.files.start_shot(H);
    let now = r.now;
    r.files.released(now, false, None);
    r.run(&[], 3);
    assert_eq!(r.ready(), "3.png");
    assert!(r.says().starts_with("3.png is back"));
    // Without a desktop it says so at once.
    r.files.pretend = false;
    r.aim(None, Behind::Window("w"));
    r.files.take_feel();
    r.files.press_held(H);
    assert!(r.refused() && r.ready() == "3.png");
}

#[test]
fn a_folder_on_the_page_is_a_target_that_glows() {
    let mut r = Range::new("gun-page");
    r.load(Node::Move);
    r.pick_up();
    r.aim(None, Behind::Panel);
    assert_eq!(r.files.gun_page(H), None);
    let (cats, from) = (r.dir.join("cats"), r.dir.join("from"));
    let gun = r.gun;
    let on = |r: &mut Range, p: &Path| r.files.gun(gun).unwrap().aim.as_mut().unwrap().spot = Spot::Page(p.into());
    on(&mut r, &from);
    assert_eq!(r.files.gun_page(H), None, "it comes from there");
    on(&mut r, &cats);
    assert_eq!(r.files.gun_page(H), Some((gun, true, cats)));
    r.files.press_held(H);
    r.wait("cats", 1);
    // An object is no page.
    let dogs = r.dogs;
    r.aim(Some(dogs), Behind::Panel);
    assert_eq!(r.files.gun_page(H), None);
}

#[test]
fn its_pictures_are_there_and_go_with_it() {
    let mut r = Range::new("gun-pictures");
    r.load(Node::Copy);
    let gun = r.gun;
    r.until(|f| f.objects[&gun].gun().unwrap().pictures.len() == 2);
    let face = r.files.gun_faces().remove(&gun).unwrap();
    assert_eq!((face.name.as_str(), face.place.as_str(), face.moves, face.kind, face.handles), ("1.png", "1 / 3", Some(false), Some(Kind::Image), true));
    r.pick_up();
    assert!(!r.files.gun_faces()[&gun].handles);
    assert!(r.files.faint_wires().is_empty(), "nothing lies across them");
    assert_eq!(r.files.gun_models()[0].mesh, 0);
    r.files.flat_guns = true;
    r.until(|f| f.objects[&gun].gun().unwrap().flat.as_ref().is_some_and(|f| f.len() == 3));
    assert!(r.files.gun_models().is_empty() && r.files.gun_faces()[&gun].flat.is_some());
    // The screens lie on the picture of the gun, in the hand and at rest.
    for held in [true, false] {
        if !held {
            r.files.let_go(0.0);
        }
        let face = r.files.gun_faces().remove(&gun).unwrap();
        let half = face.flat.as_ref().unwrap().1;
        let o = r.files.objects.get_mut(&gun).unwrap();
        assert_eq!(o.body.holder().is_some(), held);
        let (_, [flat, screens @ ..]) = sheets(o, face, &mut Look::new(), Vec3::new(0.0, 1.6, 0.0), 0.0);
        for (k, s) in screens.into_iter().enumerate() {
            let on = flat.1.inverse() * (s.0 - flat.0);
            assert!((0.0..0.012).contains(&on.z) && on.truncate().abs().cmplt(half).all(), "{held} {k}: {on} of {half}");
            assert!(flat.1.dot(s.1).abs() > 0.9999, "{held} {k}");
        }
    }
}

/// The right hand has a gun that is ready to copy a file into a folder.
pub(in crate::files) fn scene(look: impl FnOnce(&Files)) {
    let mut r = Range::new("gun-scene");
    r.load(Node::Copy);
    r.pick_up();
    r.aim(Some(r.cats), Behind::Nothing);
    look(&r.files);
}
