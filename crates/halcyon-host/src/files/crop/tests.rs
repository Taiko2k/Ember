use std::path::Path;

use glam::Quat;
use image::{DynamicImage, Rgba, RgbaImage};

use super::cut::tests::{Place, png};
use super::*;
use crate::files::menu;
use crate::files::object::Node;
use crate::gfx::icons::Icons;
use halcyon_ui::render::ImageSource;

const EYE: Vec3 = Vec3::new(0.0, 1.6, 0.0);

struct Rig {
    files: Files,
    now: f64,
    place: Place,
    hands: [Option<Pose>; 2],
    /// What the dashboard was told last.
    preview: serde_json::Value,
}

fn picture(w: u32, h: u32) -> RgbaImage {
    RgbaImage::from_fn(w, h, |x, y| Rgba([x as u8, y as u8, (x / 256) as u8, 255]))
}

impl Rig {
    fn new(name: &str) -> Self {
        let place = Place::new(name);
        let mut files = Files::with_cache(Icons::default(), false, place.0.join("cache"));
        files.pretend = true;
        files.add_maker(Box::new(Cropper::new(files.temp.clone(), Some(place.0.join("config")))));
        Self { files, now: 1.0, place, hands: [None; 2], preview: serde_json::Value::Null }
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.now += 1.0 / 90.0;
            self.files.frame(self.now, 1.0 / 90.0, self.hands, Some(EYE), None);
            self.files.frame_page();
            for (name, json) in self.files.page_signals() {
                if name == crate::files::browser::PREVIEW_SIGNAL {
                    self.preview = serde_json::from_str(&json).unwrap();
                }
            }
        }
    }

    /// Frames until something is so; the threads have real time.
    fn until(&mut self, what: impl Fn(&Files) -> bool) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !what(&self.files) {
            assert!(std::time::Instant::now() < end, "it never came");
            self.frames(1);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    fn object(&mut self, path: &Path, at: Vec3) -> u32 {
        let id = self.files.add(vec![path.into()], at, Some(EYE), State::Resting, self.now, None);
        self.frames(1);
        id
    }

    fn cropper(&mut self, at: Vec3) -> u32 {
        self.files.take(CROP, 1, at, None).unwrap();
        self.frames(2);
        *self.files.objects.keys().last().unwrap()
    }

    /// A cropper with a picture of 400 x 300.
    fn loaded(name: &str) -> (Self, u32, u32) {
        let mut r = Self::new(name);
        let path = r.place.write("photo.png", &png(&picture(400, 300).into()));
        let item = r.object(&path, Vec3::new(-0.6, 1.4, -0.7));
        let id = r.cropper(Vec3::new(0.0, 1.4, -0.7));
        r.files.give(item, id, 0, false, false);
        r.until(|f| area(f, id).is_some());
        r.frames(30);
        (r, item, id)
    }

    /// Where a place in the picture is.
    fn place_of(&self, id: u32, at: [f64; 2]) -> Vec3 {
        let face = self.files.crop_face(id).unwrap();
        self.files.objects[&id].body.place(face.to_sheet(at).extend(self.files.objects[&id].body.gap), EYE)
    }

    /// The laser of a hand from here to a place in the picture; what it is on.
    fn aim(&mut self, hand: usize, from: Vec3, id: u32, at: [f64; 2]) -> Option<(u32, Part)> {
        let pose = (from, Quat::from_rotation_arc(Vec3::NEG_Z, (self.place_of(id, at) - from).normalize()));
        self.hands[hand] = Some(pose);
        self.frames(1);
        self.files.point(hand, pose, 10.0);
        self.files.on_part[hand]
    }
}

fn area(f: &Files, id: u32) -> Option<Area> {
    match &f.objects.get(&id)?.stuff {
        Stuff::Gizmo(g) => Some(g.crop.as_ref()?.area),
        _ => None,
    }
}

/// With its button, or in the list of settings.
fn press(r: &mut Rig, id: u32, control: Control) {
    match control {
        Control::Shape(i) => r.files.set(id, SHAPE.into(), SHAPES[i].0.into()),
        Control::Format(f) => r.files.set(id, FORMAT.into(), f.map_or("Original", Format::label).into()),
        _ => r.files.press_button(1, id, CONTROLS.iter().position(|c| *c == control).unwrap()),
    }
}

fn note(f: &Files, id: u32) -> String {
    f.objects[&id].note.as_ref().map(|n| n.text.clone()).unwrap_or_default()
}

fn results(f: &Files) -> Vec<PathBuf> {
    f.objects.values().flat_map(|o| &o.files).filter(|p| f.temp.holds(p)).cloned().collect()
}

const FAR: Vec3 = Vec3::new(0.2, 1.1, 0.1);
const TOP_LEFT: Handle = Handle { x: -1, y: -1 };
const BOTTOM_RIGHT: Handle = Handle { x: 1, y: 1 };

#[test]
fn without_a_picture_it_says_what_it_needs_and_does_nothing() {
    let mut r = Rig::new("needs");
    let id = r.cropper(Vec3::new(0.0, 1.4, -0.7));
    assert!(r.files.gizmo(id).unwrap().needs.is_some());
    r.files.activate(1, id);
    r.frames(3);
    assert!(r.files.take_feel().contains(&Feel::Refuse(1)) && r.files.objects.len() == 1);
}

#[test]
fn a_laser_pulls_the_corners_without_a_jump_and_the_crop_is_that_part() {
    let (mut r, _, id) = Rig::loaded("laser");
    assert_eq!(area(&r.files, id), Some(Area::all([400, 300])));
    // A little beside the corner.
    assert_eq!(r.aim(1, FAR, id, [3.0, 2.0]), Some((id, Part::Crop(TOP_LEFT))));
    assert!(r.files.take_feel().contains(&Feel::Hover(1)));
    assert!(r.files.press(1));
    r.aim(1, FAR, id, [3.0, 2.0]);
    assert_eq!(area(&r.files, id), Some(Area::all([400, 300])), "taken, not moved");
    let before = r.files.objects[&id].body.pos;
    r.aim(1, FAR, id, [103.0, 52.0]);
    assert_eq!(area(&r.files, id), Some(Area { x: 100, y: 50, w: 300, h: 250 }));
    // Far off the gizmo it is still in the hand.
    let wide = r.aim(1, FAR, id, [-900.0, 60.0]);
    assert_eq!((wide, area(&r.files, id).unwrap().x), (Some((id, Part::Crop(TOP_LEFT))), 0));
    r.aim(1, FAR, id, [103.0, 52.0]);
    r.files.drop_handle(1);
    r.aim(1, FAR, id, [200.0, 200.0]);
    assert_eq!(area(&r.files, id), Some(Area { x: 100, y: 50, w: 300, h: 250 }));
    assert_eq!((r.files.objects[&id].body.pos, r.files.objects.len()), (before, 2), "it was neither moved nor activated");

    // The other corner, and then all of it.
    r.aim(1, FAR, id, [400.0, 300.0]);
    r.files.press(1);
    r.aim(1, FAR, id, [250.0, 170.0]);
    r.files.drop_handle(1);
    assert_eq!(r.aim(1, FAR, id, [175.0, 110.0]), Some((id, Part::Crop(Handle::INSIDE))));
    r.files.press(1);
    r.aim(1, FAR, id, [185.0, 100.0]);
    r.files.drop_handle(1);
    assert_eq!(area(&r.files, id), Some(Area { x: 110, y: 40, w: 150, h: 120 }));

    // Its button, twice: two files. It has to come first.
    for _ in 0..20 {
        r.aim(1, FAR, id, [185.0, 100.0]);
    }
    let button = r.files.aim_button(1, 0).unwrap();
    let pose = (FAR, Quat::from_rotation_arc(Vec3::NEG_Z, (button - FAR).normalize()));
    r.files.point(1, pose, 10.0);
    assert_eq!(r.files.on_part[1], Some((id, Part::Button(0))));
    r.files.press(1);
    r.until(|f| results(f).len() == 1);
    r.files.point(1, pose, 10.0);
    r.files.press(1);
    r.until(|f| results(f).len() == 2);
    for f in results(&r.files) {
        assert_eq!(f.file_name().unwrap(), "photo crop.png");
        let got = image::open(f).unwrap().into_rgba8();
        assert_eq!((got.dimensions(), got.get_pixel(0, 0).0[..2].to_vec()), ((150, 120), vec![110, 40]));
    }
    assert_eq!(image::open(r.place.0.join("photo.png")).unwrap().into_rgba8(), picture(400, 300));
}

#[test]
fn the_other_hand_grips_a_corner_while_one_holds_it() {
    let (mut r, _, id) = Rig::loaded("hands");
    let hold = (r.files.objects[&id].body.pos + Vec3::new(-0.2, -0.2, 0.05), Quat::IDENTITY);
    r.hands[0] = Some(hold);
    r.files.point(0, hold, 0.01);
    assert!(r.files.grip_down(0, Some(hold)) && r.files.holding(0));
    r.frames(2);
    // The hand itself at the corner.
    let corner = r.place_of(id, [400.0, 300.0]);
    let at = |p: Vec3| (p, Quat::IDENTITY);
    r.files.point(1, at(corner), 10.0);
    assert_eq!(r.files.on_part[1], Some((id, Part::Crop(BOTTOM_RIGHT))));
    assert!(r.files.grip_down(1, Some(at(corner))));
    assert!(r.files.holding(0) && !r.files.holding(1) && r.files.owns_grip(1));
    let to = r.place_of(id, [300.0, 200.0]);
    r.files.point(1, at(to), 10.0);
    r.files.grip_up(1);
    let a = area(&r.files, id).unwrap();
    assert!(a.w.abs_diff(300) <= 1 && a.h.abs_diff(200) <= 1, "{a:?}");
    assert!(r.files.holding(0));
    // The trigger of the hand that holds it crops.
    r.files.press_held(0);
    r.until(|f| results(f).len() == 1);
    // In the middle a grip takes the gizmo.
    let middle = at(r.place_of(id, [150.0, 100.0]));
    r.files.point(1, middle, 10.0);
    assert!(r.files.grip_down(1, Some(middle)) && r.files.holding(1));
}

#[test]
fn a_hand_that_reaches_for_the_gizmo_gets_that_though_its_laser_is_on_a_corner() {
    let (mut r, _, id) = Rig::loaded("reach");
    let corner = r.place_of(id, [400.0, 300.0]);
    let rot = r.files.objects[&id].body.shown_rot(EYE);
    let near = (corner + rot * Vec3::Z * 0.09, rot);
    r.files.point(1, near, 10.0);
    assert_eq!(r.files.on_part[1], Some((id, Part::Crop(BOTTOM_RIGHT))));
    assert!(r.files.grip_down(1, Some(near)) && r.files.holding(1));
    r.files.grip_up(1);
    r.frames(1);
    // From further away the laser grips the corner.
    let far = (corner + rot * Vec3::Z * 0.6, rot);
    r.files.point(1, far, 10.0);
    assert!(r.files.grip_down(1, Some(far)) && !r.files.holding(1));
}

#[test]
fn shapes_are_kept_while_pulling() {
    let (mut r, _, id) = Rig::loaded("shapes");
    press(&mut r, id, Control::Shape(2));
    assert_eq!(area(&r.files, id), Some(Area { x: 50, y: 0, w: 300, h: 300 }));
    r.aim(1, FAR, id, [350.0, 300.0]);
    r.files.press(1);
    r.aim(1, FAR, id, [250.0, 200.0]);
    r.files.drop_handle(1);
    let a = area(&r.files, id).unwrap();
    assert!(a.w == a.h && a.w.abs_diff(200) <= 1, "{a:?}");
    press(&mut r, id, Control::Shape(0));
    assert_eq!(area(&r.files, id), Some(a), "Free changes nothing");
}

#[test]
fn the_menu_of_a_picture_brings_one_that_has_it() {
    let mut r = Rig::new("menu");
    let path = r.place.write("photo.png", &png(&picture(400, 300).into()));
    let item = r.object(&path, Vec3::new(0.3, 1.4, -0.6));
    let text = r.place.write("notes.txt", b"x");
    let items = |p: &Path| menu::items_for(&[], &[p.into()], &crate::files::preview::about(&[p.into()])).into_iter().filter(|i| i.id == menu::CROP).count();
    assert_eq!((items(&path), items(&text), items(Path::new("/nowhere/a.svg"))), (1, 0, 0));
    r.files.carry_out(0, item, menu::CROP);
    let id = *r.files.objects.keys().last().unwrap();
    r.until(|f| area(f, id).is_some());
    r.frames(90);
    let (a, b) = (&r.files.objects[&item].body, &r.files.objects[&id].body);
    assert!(a.pos.distance(b.pos) > a.half.x + b.half.x && a.pos.distance(b.pos) < 0.6, "beside it");
    // The object may go; the picture stays.
    r.files.carry_out(0, item, menu::PUT_AWAY);
    r.frames(60);
    r.files.activate(1, id);
    r.until(|f| results(f).len() == 1);
}

#[test]
fn brought_together_it_takes_the_picture_and_keeps_it_when_pulled_apart() {
    let mut r = Rig::new("together");
    let path = r.place.write("photo.png", &png(&picture(400, 300).into()));
    let item = r.object(&path, Vec3::new(0.05, 1.4, -0.68));
    let id = r.cropper(Vec3::new(0.0, 1.4, -0.7));
    let hand = (r.files.objects[&item].body.pos, Quat::IDENTITY);
    r.hands[1] = Some(hand);
    r.files.objects.get_mut(&item).unwrap().body.grip(1, hand);
    r.frames(2);
    r.files.grip_up(1);
    r.until(|f| area(f, id).is_some());
    r.frames(60);
    let (a, b) = (&r.files.objects[&item].body, &r.files.objects[&id].body);
    assert!(a.pos.x < b.pos.x - b.half.x, "it made way");
    let hand = (r.files.objects[&id].body.pos, Quat::IDENTITY);
    r.hands[1] = Some(hand);
    r.files.objects.get_mut(&id).unwrap().body.grip(1, hand);
    r.hands[1] = Some((hand.0 + Vec3::new(0.6, 0.0, 0.0), hand.1));
    r.frames(30);
    assert!(area(&r.files, id).is_some());
}

#[test]
fn a_picture_that_cannot_be_read_leaves_the_one_before() {
    let (mut r, _, id) = Rig::loaded("damaged");
    let bad = r.place.write("bad.png", b"\x89PNG\r\n\x1a\nno");
    let bad = r.object(&bad, Vec3::new(0.6, 1.4, -0.7));
    r.files.give(bad, id, 0, false, false);
    r.until(|f| note(f, id) == "This picture is damaged");
    r.frames(3);
    let g = r.files.gizmo(id).unwrap();
    assert!(g.busy.is_none() && g.crop.is_some() && g.inputs[0].short() == "photo.png");
    // Changed under it: it says so, and shows the new one.
    r.place.write("photo.png", &png(&DynamicImage::from(picture(200, 100))));
    r.files.activate(1, id);
    r.until(|f| note(f, id).starts_with("The picture has changed"));
    r.until(|f| area(f, id) == Some(Area::all([200, 100])));
    std::fs::remove_file(r.place.0.join("photo.png")).unwrap();
    r.files.activate(1, id);
    r.until(|f| note(f, id) == crate::files::make::GONE);
    r.frames(3);
    assert!(results(&r.files).is_empty() && r.files.gizmo(id).unwrap().jobs.is_empty());
    // Emptied, it asks for one again.
    r.files.set_input(id, 0, Value::None, None);
    r.until(|f| area(f, id).is_none());
    assert!(r.files.gizmo(id).unwrap().needs.is_some());
}

#[test]
fn results_go_where_its_output_points() {
    let (mut r, _, id) = Rig::loaded("goal");
    let to = r.place.0.join("to");
    std::fs::create_dir(&to).unwrap();
    std::fs::write(to.join("photo crop.png"), "taken").unwrap();
    r.files.set_goal(id, crate::files::gizmo::Goal::Folder(to.clone()));
    r.files.activate(1, id);
    r.until(|_| to.join("photo crop 2.png").exists());
    assert_eq!(std::fs::read(to.join("photo crop.png")).unwrap(), b"taken");
    assert!(r.files.objects[&id].body.ports().iter().any(|p| p.0 == Node::Output));
}

#[test]
fn every_look_of_it_is_a_valid_panel() {
    let (mut r, _, id) = Rig::loaded("look");
    r.aim(1, FAR, id, [0.0, 0.0]);
    let mut retained = Default::default();
    r.files.sync(&mut retained, EYE, r.now);
    assert!(retained.panels.len() >= 6, "both objects are drawn");
    press(&mut r, id, Control::Shape(4));
    r.files.gizmo(id).unwrap().busy = Some((None, "Cropping".into()));
    let count = retained.panels.len();
    r.files.sync(&mut retained, EYE, r.now);
    assert_eq!(retained.panels.len(), count);
}

/// What its button would do now, as it is written there.
fn verb(r: &Rig, id: u32) -> String {
    r.files.objects[&id].face(r.now, &|_| Glow::Idle, None).unwrap().buttons[0].0.clone()
}

#[test]
fn cropping_can_be_off_and_the_selection_comes_back() {
    let (mut r, _, id) = Rig::loaded("switch");
    let part = Area { x: 40, y: 30, w: 200, h: 100 };
    r.files.crop(id).unwrap().area = part;
    assert_eq!(verb(&r, id), "Crop");
    press(&mut r, id, Control::Switch);
    assert_eq!(verb(&r, id), "Copy");
    assert_eq!(r.aim(1, FAR, id, [40.0, 30.0]).map(|p| p.1), None, "no handles");
    r.files.activate(1, id);
    r.until(|f| results(f).len() == 1);
    let out = results(&r.files).remove(0);
    assert_eq!(out.file_name().unwrap(), "photo.png");
    assert_eq!(std::fs::read(out).unwrap(), std::fs::read(r.place.0.join("photo.png")).unwrap());
    press(&mut r, id, Control::Format(Some(Format::Jpeg)));
    assert_eq!(verb(&r, id), "Convert");
    press(&mut r, id, Control::Switch);
    assert_eq!((area(&r.files, id), verb(&r, id).as_str()), (Some(part), "Crop"));
}

#[test]
fn it_turns_with_its_selection_and_stays_where_it_is() {
    let (mut r, _, id) = Rig::loaded("turn");
    r.files.crop(id).unwrap().area = Area { x: 10, y: 20, w: 100, h: 50 };
    let at = r.files.objects[&id].body.pos;
    r.frames(200);
    press(&mut r, id, Control::Turn(Turn::RIGHT));
    r.frames(200);
    // What was at the bottom is at the left.
    assert_eq!(area(&r.files, id), Some(Area { x: 230, y: 10, w: 50, h: 100 }));
    let body = &r.files.objects[&id].body;
    assert!(body.pos == at && body.half.y > body.half.x, "the pane has the shape of the picture");
    assert!((body.half * 2.0).cmple(pane::LARGEST + 1e-4).all());
    r.files.activate(1, id);
    r.until(|f| results(f).len() == 1);
    let got = image::open(results(&r.files).remove(0)).unwrap().into_rgba8();
    assert_eq!((got.dimensions(), got.get_pixel(0, 0).0[..2].to_vec()), ((50, 100), vec![10, 69]));
    press(&mut r, id, Control::Turn(Turn::LEFT));
    assert_eq!(area(&r.files, id), Some(Area { x: 10, y: 20, w: 100, h: 50 }));
    // Four times round, and both flips make half a turn.
    for _ in 0..4 {
        press(&mut r, id, Control::Turn(Turn::LEFT));
    }
    assert_eq!(r.files.crop(id).unwrap().turn, Turn::NONE);
    press(&mut r, id, Control::Turn(Turn::FLIP));
    press(&mut r, id, Control::Turn(Turn::FLOP));
    assert_eq!(r.files.crop(id).unwrap().turn, Turn::RIGHT.then(Turn::RIGHT));
}

#[test]
fn the_next_one_starts_with_the_last_format_but_with_nothing_else() {
    let (mut r, item, id) = Rig::loaded("remember");
    press(&mut r, id, Control::Turn(Turn::LEFT));
    press(&mut r, id, Control::Switch);
    press(&mut r, id, Control::Format(Some(Format::WebP)));
    let kept = r.place.0.join("config").join(REMEMBERED);
    r.until(|_| std::fs::read_to_string(&kept).is_ok_and(|t| t.contains("WebP")));
    r.files.carry_out(0, item, menu::CROP);
    let new = *r.files.objects.keys().last().unwrap();
    r.until(|f| area(f, new).is_some());
    let c = r.files.crop(new).unwrap();
    assert_eq!((c.format, c.on, c.turn), (Some(Format::WebP), true, Turn::NONE));
}

#[test]
fn without_the_program_jxl_cannot_be_chosen() {
    let (mut r, _, id) = Rig::loaded("no-jxl");
    r.files.crop(id).unwrap().jxl = false;
    press(&mut r, id, Control::Format(Some(Format::Jxl)));
    assert_eq!(r.files.crop(id).unwrap().format, None);
}

/// The live result as the dashboard shows it: its size and the first pixel.
fn shown(r: &Rig) -> Option<((u32, u32), [u8; 4])> {
    let id = r.preview["image"]["id"].as_str()?;
    let p = r.files.icons.clone().picture(id).expect("it is still there");
    Some((p.size().into(), p.rgba()[..4].try_into().unwrap()))
}

#[test]
fn the_parts_beside_it_show_only_while_a_hand_is_there() {
    let (mut r, _, id) = Rig::loaded("beside");
    let count = |r: &Rig| CONTROLS.iter().enumerate().filter(|(i, _)| {
        let face = r.files.objects[&id].face(r.now, &|_| Glow::Idle, None).unwrap();
        face.aside_at(face.button_center(*i).unwrap()) == Some(Some(*i))
    }).count();
    r.frames(200);
    assert_eq!(count(&r), 0, "at rest");
    for _ in 0..20 {
        r.aim(1, FAR, id, [200.0, 150.0]);
    }
    assert_eq!(count(&r), CONTROLS.len(), "pointed at");
    // On its way from the pane to the tools above it the laser is on nothing.
    let pane = r.files.pane(id).unwrap();
    let between = Vec3::new(0.0, (pane.size.y * 0.5 + 10.0) / 10.0 * EM, 0.0);
    let to = r.files.objects[&id].body.place(between, EYE);
    r.hands[1] = Some((FAR, Quat::from_rotation_arc(Vec3::NEG_Z, (to - FAR).normalize())));
    for _ in 0..200 {
        r.frames(1);
        r.files.point(1, r.hands[1].unwrap(), 10.0);
        assert_eq!(r.files.on_part[1], None);
    }
    assert_eq!(count(&r), CONTROLS.len(), "between its parts");
    // While a handle is pulled no laser meets them.
    r.aim(1, FAR, id, [3.0, 2.0]);
    r.files.press(1);
    for _ in 0..200 {
        r.aim(1, FAR, id, [50.0, 40.0]);
    }
    assert_eq!(count(&r), 0, "pulling");
    r.files.drop_handle(1);
    r.aim(1, FAR, id, [200.0, 150.0]);
    r.frames(1);
    assert_eq!(count(&r), CONTROLS.len());
    r.hands[1] = None;
    r.frames(200);
    assert_eq!(count(&r), 0, "and gone again");
    // Held, without any laser on it.
    let hand = (r.files.objects[&id].body.pos, Quat::IDENTITY);
    r.hands[0] = Some(hand);
    r.files.objects.get_mut(&id).unwrap().body.grip(0, hand);
    r.frames(200);
    assert_eq!(count(&r), CONTROLS.len(), "held");
}

#[test]
fn the_large_preview_shows_what_would_be_written() {
    let (mut r, _, id) = Rig::loaded("live");
    r.frames(200);
    assert_eq!(r.preview["name"], serde_json::Value::Null, "nobody uses it");
    r.files.crop(id).unwrap().area = Area { x: 100, y: 50, w: 200, h: 120 };
    r.aim(1, FAR, id, [200.0, 110.0]);
    let stay = |r: &mut Rig, what: &dyn Fn(&Rig) -> bool| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !what(r) {
            assert!(std::time::Instant::now() < end, "it never came: {}", r.preview);
            r.aim(1, FAR, id, [200.0, 110.0]);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    stay(&mut r, &|r| shown(r).is_some());
    assert_eq!(shown(&r), Some(((200, 120), [100, 50, 0, 255])));
    assert_eq!([&r.preview["name"], &r.preview["label"], &r.preview["size"]], ["photo crop.png", "200 × 120 px", "PNG"]);
    // Turned: the lower left corner is now the first.
    press(&mut r, id, Control::Turn(Turn::RIGHT));
    stay(&mut r, &|r| shown(r).is_some_and(|s| s.0 == (120, 200)));
    assert_eq!(shown(&r).unwrap().1, [100, 169, 0, 255]);
    assert_eq!(r.preview["label"], "120 × 200 px");
    press(&mut r, id, Control::Switch);
    stay(&mut r, &|r| shown(r).is_some_and(|s| s.0 == (300, 400)));
    assert_eq!(r.preview["name"], "photo rotated.png");

    // The files of the gun and the page go first, at once.
    let folder = r.place.0.join("page");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("other.txt"), "x").unwrap();
    r.files.browser.go_home(folder.clone());
    r.files.show_page(true);
    stay(&mut r, &|r| r.files.browser.lists("other.txt"));
    let item = r.files.browser.item("other.txt");
    r.files.on_page(0, Some(&item), (5.0, 5.0), Vec3::ZERO);
    r.aim(1, FAR, id, [200.0, 110.0]);
    assert_eq!(r.preview["name"], "other.txt", "of the page");
    r.files.show_page(true);
    r.aim(1, FAR, id, [200.0, 110.0]);
    assert_eq!(r.preview["name"], "other.txt", "not for the moment between two files");
    stay(&mut r, &|r| r.preview["name"] == "photo rotated.png");
    r.files.show_preview(crate::files::browser::PreviewOwner::Gun, Some(folder.join("other.txt")));
    r.files.frame_page();
    let told = r.files.page_signals();
    assert!(told.iter().any(|s| s.1.contains("other.txt")) && !r.files.browser.shows_made(), "of the gun");
    // The gun's own step takes that back.
    r.preview = serde_json::Value::Null;
    stay(&mut r, &|r| r.preview["name"] == "photo rotated.png");
    r.files.show_large(false);
    r.aim(1, FAR, id, [200.0, 110.0]);
    assert_eq!(r.preview["name"], serde_json::Value::Null, "the dashboard is away");
    r.files.show_large(true);
    stay(&mut r, &|r| shown(r).is_some());
    let image = r.preview["image"]["id"].as_str().unwrap().to_owned();
    r.hands[1] = None;
    r.frames(120);
    assert_eq!(r.preview["name"], serde_json::Value::Null, "a second after the last hand");
    r.files.carry_out(1, id, menu::PUT_AWAY);
    r.frames(60);
    assert!(r.files.icons.clone().picture(&image).is_none(), "nothing stays behind");
}

#[test]
fn a_file_of_the_page_is_cropped_without_an_object_and_the_wire_to_it_sees_the_page() {
    let (mut r, _, id) = Rig::loaded("linked");
    let folder = r.place.0.join("page");
    std::fs::create_dir(&folder).unwrap();
    let path = folder.join("other.png");
    std::fs::write(&path, png(&picture(200, 80).into())).unwrap();
    let objects = r.files.objects.len();
    r.files.link(id, 0, path.clone());
    let live = |r: &mut Rig, size: (u32, u32)| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !shown(r).is_some_and(|s| s.0 == size) {
            assert!(std::time::Instant::now() < end, "it never came: {}", r.preview);
            r.aim(1, FAR, id, [100.0, 40.0]);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    live(&mut r, (200, 80));
    assert_eq!(r.preview["name"], "other crop.png");
    let input = |r: &Rig| r.files.objects[&id].input(Node::Input(0)).unwrap().clone();
    assert_eq!((input(&r).value, input(&r).from, r.files.objects.len()), (Value::Files(vec![path.clone()]), None, objects));

    // Its wire goes to the page: what it makes is out of the way, though the gizmo is in use.
    r.files.browser.go_home(folder);
    assert!(r.files.drag_node(0, id, Node::Input(0)));
    r.aim(1, FAR, id, [100.0, 40.0]);
    r.aim(1, FAR, id, [100.0, 40.0]);
    assert!(r.files.browser.shows_made(), "no page is open");
    r.files.show_page(true);
    r.aim(1, FAR, id, [100.0, 40.0]);
    assert_eq!(r.preview["name"], serde_json::Value::Null);
    r.files.released(r.now, false, None);
    live(&mut r, (200, 80));
    assert!(path.exists());
}

#[test]
fn only_the_newest_wish_is_made_and_one_at_a_time() {
    let wish = |x: u32| Wish { part: Some(Area { x, y: 0, w: 9, h: 9 }), turn: Turn::NONE, format: Format::Png };
    let mut l = Crop::made_up([400, 300]).live;
    let made = |n: u32| Some((format!("cover:{n}"), (9, 9)));
    assert_eq!(l.next(wish(1), false, 1.0), Some((wish(1), false)));
    // Those that come while the thread is busy are never asked for, but the last one.
    assert!((2..50).all(|x| l.next(wish(x), false, 1.0 + f64::from(x)).is_none()));
    assert_eq!(l.came(made(1)), None);
    assert_eq!(l.next(wish(50), false, 51.0), Some((wish(50), false)));
    assert_eq!(l.came(made(2)).as_deref(), Some("cover:1"), "the old one goes");
    // The same again, finer, once it is let go; and then nothing more.
    assert_eq!((l.next(wish(50), false, 60.0), l.next(wish(50), true, 60.0)), (None, Some((wish(50), true))));
    l.came(made(3));
    assert_eq!((l.next(wish(50), true, 70.0), l.next(wish(50), false, 70.0)), (None, None));
    // Not too often. What can't be made is not asked for again and again.
    assert!(l.next(wish(51), true, 60.0 + LIVE_S * 0.5).is_none() && l.next(wish(51), true, 71.0).is_some());
    assert_eq!((l.came(None), l.next(wish(51), true, 80.0), l.shown.as_ref().unwrap().0.as_str()), (None, None, "cover:3"));
}

/// The right laser is on a corner of the frame.
pub(in crate::files) fn scene(look: impl FnOnce(&Files)) {
    let (mut r, _, id) = Rig::loaded("crop-scene");
    assert!(matches!(r.aim(1, FAR, id, [3.0, 2.0]), Some((_, Part::Crop(TOP_LEFT)))));
    look(&r.files);
}
