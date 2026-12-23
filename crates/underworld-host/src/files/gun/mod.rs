//! The sort gun: it loads the files of one folder one at a time, and each shot sends one into the
//! folder that the laser points at. A gizmo with one input, which also says whether files are copied
//! or moved. What is only thinking is in [`magazine`], [`latch`] and [`shots`]; here it meets the
//! objects, the hands and the disk.

mod flat;
mod latch;
mod magazine;
mod model;
mod shots;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use glam::{Mat3, Mat4, Quat, Vec2, Vec3};
use underworld_proto::PanelId;
use underworld_proto::display::DisplayList;

use super::desk::{After, Did};
use super::drag::Button;
use super::gizmo::{self, Design, InputDesign, Takes, Value};
use super::look::{GunFace, Kind, Look};
use super::object::{self, Body, EM, NODE_DROP_EM, Node};
use super::preview::{Entry, Found};
use super::{Feel, Files, Object, PANELS, Pose, REPEAT, Stuff, make};
use crate::gfx::icons::Icons;
use crate::gfx::mesh;
use latch::Latch;
use magazine::{Dest, Magazine};
use model::{Model, Screen};
use shots::{Order, Shot, Shots};

pub const ID: &str = "underworld.sort-gun";

/// The middle of the grip in the hand's aim frame, m.
const HOLD: Vec3 = Vec3::new(0.0, -0.03, 0.05);
/// Put down it is seen at an angle: its screens can be read, and its shape is clear.
const REST_TURN: f32 = 0.62;
/// The folder is looked at this often, s.
const RESCAN: f64 = 1.2;
const SAYS: f64 = 5.0;
/// A shot is on its way for this long, s, and this much of the way long.
const BOLT: f64 = 0.16;
const BOLT_LONG: f32 = 0.3;
/// The gun jumps back this far, m, for about this long, s.
const KICK: f32 = 0.014;
const KICK_S: f64 = 0.07;

/// Colour of its lights, linear: copy, move, and without a folder.
const MODES: [[f32; 4]; 3] = [[0.94, 0.38, 0.09, 1.0], [0.92, 0.07, 0.05, 1.0], [0.09, 0.62, 0.86, 1.0]];

/// Shows it in the drawer. All that it does is here, so there is nothing to ask.
pub struct Maker;

impl gizmo::Maker for Maker {
    fn designs(&self) -> Vec<Design> {
        let folder = InputDesign { id: "folder".into(), label: "Folder to sort".into(), takes: Takes::Folder, kinds: Vec::new(), extensions: Vec::new(), moves: true };
        vec![Design { id: ID.into(), label: "Sort gun".into(), icon: "file:gun".into(), inputs: vec![folder], output: false, run: None, menu: Vec::new() }]
    }

    fn ask(&mut self, _: gizmo::Ask) {}

    fn poll(&mut self) -> Option<gizmo::Say> {
        None
    }
}

/// Work on a thread for a gun.
#[derive(Debug)]
pub enum Work {
    Load { object: u32, folder: PathBuf, age: u64 },
    Send { object: u32, path: PathBuf, to: PathBuf, moved: bool },
    Draw { object: u32 },
}

pub enum Done {
    Loaded(Option<Vec<magazine::File>>),
    Drawn(Vec<flat::Drawing>),
}

/// What is behind the objects, as the frame loop knows it.
pub enum Behind<'a> {
    Nothing,
    /// A desktop window, by its key.
    Window(&'a str),
    /// A panel of Underworld.
    Panel,
}

/// What the laser meets first.
#[derive(Clone, Debug, PartialEq)]
enum Spot {
    Nothing,
    Object(u32),
    Window(String),
    /// A folder that the file manager page shows.
    Page(PathBuf),
    Panel,
}

struct Aim {
    spot: Spot,
    ray: (Vec3, Vec3),
    end: Vec3,
}

/// Where a shot would go.
enum Target {
    Folder(PathBuf),
    Memory(u32),
    /// Which folder that is, is found out later.
    Window,
}

/// The gun's laser, for drawing.
pub struct Beam {
    pub len: f32,
    /// For the colour: [`Node::Copy`] or [`Node::Move`], or an input without a folder.
    pub node: Node,
    pub lands: bool,
    /// The key of the window that a shot would go into.
    pub window: Option<String>,
}

struct Bolt {
    from: Vec3,
    to: Vec3,
    since: f64,
    node: Node,
}

pub struct Gun {
    pub latch: Latch,
    magazine: Magazine,
    folder: Option<PathBuf>,
    looked: f64,
    looking: bool,
    aim: Option<Aim>,
    shots: Shots,
    /// Image id and size, px, of the file that is ready and the next one, once they are read. None:
    /// it has no picture.
    pictures: HashMap<PathBuf, Option<(String, (u32, u32))>>,
    wanted: Vec<PathBuf>,
    /// What it says for a while, whether that is bad, and until when.
    says: Option<(String, bool, f64)>,
    bolts: Vec<Bolt>,
    kicked: f64,
    drawn: Option<GunFace>,
    /// Pictures of it for a runtime that shows no models.
    flat: Option<Vec<(String, flat::Drawing)>>,
}

impl Gun {
    pub fn new() -> Self {
        Self {
            latch: Latch::Open,
            magazine: Magazine::default(),
            folder: None,
            looked: f64::NEG_INFINITY,
            looking: false,
            aim: None,
            shots: Shots::default(),
            pictures: HashMap::new(),
            wanted: Vec::new(),
            says: None,
            bolts: Vec::new(),
            kicked: f64::NEG_INFINITY,
            drawn: None,
            flat: None,
        }
    }

    fn say(&mut self, text: &str, bad: bool, now: f64) {
        self.says = Some((text.into(), bad, now + SAYS));
    }

    /// The object is gone.
    pub fn forget(&self, icons: &Icons) {
        let flat = self.flat.iter().flatten().map(|f| &f.0);
        self.pictures.values().flatten().map(|p| &p.0).chain(flat).for_each(|p| icons.drop_cover(p));
    }

    fn kick(&self, now: f64) -> f32 {
        (-((now - self.kicked) / KICK_S)).exp() as f32
    }
}

/// The models and what follows from their size.
struct Shape {
    /// One for each of [`MODES`]; they only differ in colour.
    models: Vec<Model>,
    /// From the origin of the model to the middle of the object, in the model's frame.
    middle: Vec3,
    half: Vec2,
}

fn rest() -> Quat {
    Quat::from_rotation_y(REST_TURN)
}

fn shape() -> &'static Shape {
    static SHAPE: OnceLock<Shape> = OnceLock::new();
    SHAPE.get_or_init(|| {
        let models: Vec<Model> = MODES.iter().map(|m| model::sort_gun(*m)).collect();
        let points = models[0].vertices.iter().map(|v| rest() * Vec3::from(v.pos));
        let (low, high) = points.fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(l, h), p| (l.min(p), h.max(p)));
        Shape { models, middle: rest().inverse() * ((low + high) * 0.5), half: (high - low).truncate() * 0.5 }
    })
}

/// The models for the renderer, one for each mode.
pub fn meshes() -> Vec<mesh::Mesh> {
    let vertex = |v: &model::Vertex| mesh::Vertex { pos: v.pos, normal: v.normal, color: v.color, emissive: v.emissive };
    shape().models.iter().map(|m| mesh::Mesh { vertices: m.vertices.iter().map(vertex).collect(), indices: m.indices.clone(), solid_indices: m.solid_indices, loaded: m.loaded.clone() }).collect()
}

/// The origin of the model and how it is turned.
fn stands(b: &Body, kicked: f32) -> Pose {
    let rot = b.rot * rest();
    (b.pos - rot * shape().middle + rot * Vec3::Z * KICK * kicked, rot)
}

/// Its input hangs below it, in the middle, and is the same from both sides.
pub(super) fn shape_body(b: &mut Body) {
    b.half = shape().half;
    b.gap = 0.02;
    b.ports = Some(vec![(Node::Input(0), Vec2::new(0.0, -b.half.y - NODE_DROP_EM * EM))]);
}

/// In the hand, with the barrel along its laser.
pub(super) fn hold(b: &mut Body, hand: usize, at: Pose) {
    b.hold(hand, at, HOLD + shape().middle, rest().inverse());
}

/// Not for a frame loop. A file goes nowhere if it is there already, by whatever way.
fn deliver(folder: &Path, file: &Path, moved: bool) -> Did {
    use std::os::unix::fs::MetadataExt;
    let place = |p: &Path| p.metadata().ok().map(|m| (m.dev(), m.ino()));
    if place(folder).is_some() && file.parent().and_then(place) == place(folder) {
        return Did::Placed(Vec::new(), Some("It comes from there".into()));
    }
    if !moved {
        let (done, problem) = make::put(folder, &[file.into()], false);
        return Did::Placed(done, problem);
    }
    match make::send(folder, file) {
        Ok(to) => Did::Placed(vec![(file.into(), to)], None),
        Err(why) => Did::Placed(Vec::new(), Some(why)),
    }
}

fn short(p: &Path) -> String {
    p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

fn mode(node: Node) -> usize {
    match node {
        Node::Copy => 0,
        Node::Move => 1,
        _ => 2,
    }
}

impl Object {
    pub(super) fn gun(&self) -> Option<&Gun> {
        if let Stuff::Gizmo(g) = &self.stuff { g.gun.as_deref() } else { None }
    }

    pub(super) fn gun_mut(&mut self) -> Option<&mut Gun> {
        if let Stuff::Gizmo(g) = &mut self.stuff { g.gun.as_deref_mut() } else { None }
    }
}

impl Files {
    // ---- seams, for the orchestrator to connect with `files::Files::browser_target` and
    // `files::Files::show_preview` of the file manager page

    /// SEAM: the folder that the laser of this hand points at on the file manager page.
    fn page_target(&self, _hand: usize) -> Option<PathBuf> {
        None
    }

    /// SEAM: the file that is ready also shows left of the system icons; none without a gun in a
    /// hand. Called every frame.
    fn preview_ready(&mut self, _file: Option<PathBuf>) {}

    /// What a shot now does on that page, for its glow: the gun, whether it moves, and the folder.
    #[allow(dead_code, reason = "for the file manager page, which comes with its own branch")]
    pub(super) fn gun_page(&self, hand: usize) -> Option<(u32, bool, PathBuf)> {
        let id = self.gun_in(hand)?;
        let on_page = matches!(self.objects[&id].gun()?.aim.as_ref()?.spot, Spot::Page(_));
        match self.gun_target(id).ok()? {
            Target::Folder(p) if on_page => Some((id, self.gun_node(id) == Node::Move, p)),
            _ => None,
        }
    }

    // ---- in the hand

    /// The gun that a hand has.
    pub(super) fn gun_in(&self, hand: usize) -> Option<u32> {
        self.objects.iter().find(|(_, o)| o.gun().is_some() && o.body.holder() == Some(hand)).map(|(id, _)| *id)
    }

    /// For the control legend. None: no gun in this hand. Else whether it moves files or copies
    /// them, if it has a folder, and whether one is ready to be shot.
    #[allow(dead_code, reason = "the control legend comes with another branch")]
    pub fn gun_mode(&self, hand: usize) -> Option<(Option<bool>, bool)> {
        let id = self.gun_in(hand)?;
        let node = self.gun_node(id);
        Some(((node != Node::Input(0)).then_some(node == Node::Move), self.objects[&id].gun()?.magazine.active().is_some()))
    }

    fn gun(&mut self, id: u32) -> Option<&mut Gun> {
        self.objects.get_mut(&id)?.gun_mut()
    }

    /// It is one, and has a folder.
    pub(super) fn gun_loaded(&self, id: u32) -> bool {
        self.objects.get(&id).and_then(|o| o.gun()).is_some_and(|g| g.folder.is_some())
    }

    /// The node that gave it its folder; an input without one.
    fn gun_node(&self, id: u32) -> Node {
        match self.objects.get(&id).map(|o| &o.stuff) {
            Some(Stuff::Gizmo(g)) if self.gun_loaded(id) => if g.inputs[0].moves { Node::Move } else { Node::Copy },
            _ => Node::Input(0),
        }
    }

    /// Gripped once more by the hand that has it: with the release it is let go of.
    pub(super) fn grip_again(&mut self, hand: usize) -> bool {
        let Some(gun) = self.gun_in(hand).and_then(|id| self.gun(id)) else { return false };
        gun.latch.gripped_again();
        self.gripping[hand] = true;
        self.feel.push(Feel::Click(hand));
        true
    }

    /// The thumbstick goes from file to file; held aside it goes on.
    pub(super) fn gun_stick(&mut self, hand: usize, was: i8, now: i8) {
        if now == 0 || now == was && self.now < self.repeat[hand] {
            return;
        }
        self.repeat[hand] = self.now + REPEAT[usize::from(now == was)];
        let Some(gun) = self.gun_in(hand).and_then(|id| self.gun(id)) else { return };
        gun.says = None;
        if gun.magazine.skip(now > 0) {
            self.feel.push(Feel::Hover(hand));
        }
    }

    /// The laser of the gun in this hand: from its muzzle, and which way.
    pub fn gun_ray(&self, hand: usize) -> Option<(Vec3, Vec3)> {
        let (pos, rot) = stands(&self.objects[&self.gun_in(hand)?].body, 0.0);
        Some((pos + rot * Vec3::from(shape().models[0].muzzle), rot * Vec3::NEG_Z))
    }

    /// Once per frame for a gun in a hand, with what its laser meets behind the objects, and where.
    pub fn aim_gun(&mut self, hand: usize, behind: Behind, len: f32) -> Option<Beam> {
        let id = self.gun_in(hand)?;
        let (origin, dir) = self.gun_ray(hand)?;
        let at = (origin, Quat::from_rotation_arc(Vec3::NEG_Z, dir));
        let near = object::laser_target(Self::bodies(&self.objects).filter(|b| b.0 != id), at, len);
        let (spot, len) = match (near, behind) {
            (Some((object, d)), _) => (Spot::Object(object), d),
            (None, Behind::Window(key)) => (Spot::Window(key.into()), len),
            (None, Behind::Panel) => (self.page_target(hand).map_or(Spot::Panel, Spot::Page), len),
            (None, Behind::Nothing) => (Spot::Nothing, len),
        };
        let lands = spot != Spot::Nothing;
        let gun = self.gun(id)?;
        let entered = gun.aim.as_ref().is_none_or(|a| a.spot != spot);
        let key = if let Spot::Window(key) = &spot { Some(key.clone()) } else { None };
        gun.aim = Some(Aim { spot, ray: (origin, dir), end: origin + dir * len });
        let fits = self.gun_target(id).is_ok();
        if entered && fits {
            self.feel.push(Feel::Hover(hand));
        }
        Some(Beam { len, node: self.gun_node(id), lands, window: key.filter(|_| fits) })
    }

    /// The folder that a shot would go to now, or why it can't.
    fn gun_target(&self, id: u32) -> Result<Target, &'static str> {
        let gun = self.objects.get(&id).and_then(|o| o.gun()).ok_or("")?;
        let moved = self.gun_node(id) == Node::Move;
        let from = gun.folder.as_deref().ok_or("Connect a folder first")?;
        let file = gun.magazine.active().ok_or("No file is loaded")?;
        let folder = |p: &Path| match p {
            p if p == from => Err("It comes from there"),
            p if !moved && gun.magazine.was_sent_to(&Dest::Folder(p.into())) => Err("It is already there"),
            p => Ok(Target::Folder(p.into())),
        };
        match gun.aim.as_ref().map_or(&Spot::Nothing, |a| &a.spot) {
            Spot::Nothing => Err("Aim at a folder"),
            Spot::Panel => Err("That is not a folder"),
            Spot::Page(p) => folder(p),
            Spot::Window(_) if !self.enabled() => Err("Windows can't take files now"),
            Spot::Window(_) => Ok(Target::Window),
            Spot::Object(to) => {
                let o = self.objects.get(to).ok_or("Aim at a folder")?;
                match &o.stuff {
                    _ if o.busy => Err("It is busy"),
                    _ if o.is_folder() => folder(&o.files[0]),
                    Stuff::Folder(_) if moved => Err("It is only in memory. Use copy"),
                    Stuff::Folder(files) if files.iter().any(|f| f.path == file.path) => Err("It is already there"),
                    Stuff::Folder(_) => Ok(Target::Memory(*to)),
                    _ => Err("That is not a folder"),
                }
            }
        }
    }

    /// The trigger or A.
    pub(super) fn shoot(&mut self, hand: usize, id: u32) {
        let now = self.now;
        let target = match self.gun_target(id) {
            Ok(t) => t,
            Err(why) => {
                if let Some(gun) = self.gun(id) {
                    gun.say(why, true, now);
                }
                return self.feel.push(Feel::Refuse(hand));
            }
        };
        let node = self.gun_node(id);
        let moved = node == Node::Move;
        let dest = match &target {
            Target::Folder(p) => Some(Dest::Folder(p.clone())),
            Target::Memory(o) => Some(Dest::Memory(*o)),
            Target::Window => None,
        };
        let Some(gun) = self.gun(id) else { return };
        let Some((ray, end)) = gun.aim.as_ref().map(|a| (a.ray, a.end)) else { return };
        let kind = gun.magazine.active().map_or(Kind::Document, |f| f.kind);
        let Some(path) = gun.magazine.shoot(moved, dest.as_ref()) else { return };
        (gun.says, gun.kicked) = (None, now);
        gun.bolts.push(Bolt { from: ray.0, to: end, since: now, node });
        match target {
            Target::Folder(folder) => gun.shots.send(Order { path, moved, folder }),
            Target::Window => gun.shots.add(Shot { path, moved, ray }),
            Target::Memory(folder) => {
                if let Some(Stuff::Folder(files)) = self.objects.get_mut(&folder).map(|o| &mut o.stuff) {
                    files.push(Entry { name: short(&path), path, kind });
                }
                self.relist(folder);
            }
        }
        self.feel.push(Feel::Click(hand));
        log::info!("[files] gun {id} shot a file");
    }

    // ---- into windows, with a drag of our own

    /// The hand whose gun is to look into a window now.
    pub fn shot_due(&self) -> Option<usize> {
        let due = |h: &usize| self.gun_in(*h).and_then(|id| self.objects[&id].gun()).is_some_and(|g| g.shots.due(self.now));
        (0..2).find(due).filter(|_| self.node.is_none() && self.enabled())
    }

    /// Like [`Files::start_drag`].
    pub fn start_shot(&mut self, hand: usize) -> bool {
        let Some(id) = self.gun_in(hand) else { return false };
        let now = self.now;
        if !self.drag_node(hand, id, Node::Shot) {
            return false;
        }
        self.gun(id).unwrap().shots.begin(now);
        true
    }

    /// The hand whose button is such a drag.
    fn shot_drag(&self) -> Option<(u32, Button)> {
        self.node.as_ref().filter(|n| n.node == Node::Shot).map(|n| (n.object, n.button))
    }

    /// Where the pointer of that drag has to be: the laser as it was when the shot was made.
    pub fn shot_ray(&self, hand: usize) -> Option<(Vec3, Vec3)> {
        let id = self.gun_in(hand).filter(|id| self.shot_drag().is_some_and(|d| d.0 == *id))?;
        self.objects[&id].gun()?.shots.ray()
    }

    /// Once per frame, with whether the pointer is over a window. True: the button is to go up now.
    pub fn shot_lands(&mut self, over: bool) -> bool {
        let Some((id, button)) = self.shot_drag() else { return false };
        let now = self.now;
        self.gun(id).is_some_and(|g| g.shots.lands(now, over && button == Button::Down))
    }

    /// A window has told its folder, or won't.
    pub(super) fn shot_found(&mut self, id: u32, answer: Result<PathBuf, &str>) {
        let now = self.now;
        let Some(gun) = self.gun(id) else { return };
        let Some(shot) = gun.shots.found(now) else { return };
        let problem = match answer {
            Ok(folder) if gun.folder.as_ref() == Some(&folder) => "It comes from there",
            Ok(folder) if !shot.moved && !gun.magazine.sent_to(&shot.path, &Dest::Folder(folder.clone())) => "It is already there",
            Ok(folder) => return gun.shots.send(Order { path: shot.path, moved: shot.moved, folder }),
            Err(why) => why,
        };
        self.shot_failed(id, &shot.path, None, problem);
    }

    /// The file is back in the list, and the gun says why.
    fn shot_failed(&mut self, id: u32, path: &Path, to: Option<&Dest>, why: &str) {
        let now = self.now;
        let hand = self.objects.get(&id).and_then(|o| o.body.holder());
        let Some(gun) = self.gun(id) else { return };
        gun.magazine.failed(path, to);
        gun.say(&format!("{} is back. {why}", short(path)), true, now);
        self.feel.extend(hand.map(Feel::Refuse));
        log::info!("[files] a shot of gun {id} failed");
    }

    /// Nothing stays in a hand, and no window can be asked.
    pub(super) fn guns_down(&mut self) {
        let ids: Vec<u32> = self.objects.iter().filter(|(_, o)| o.gun().is_some()).map(|(id, _)| *id).collect();
        for id in ids {
            let gun = self.gun(id).unwrap();
            (gun.latch, gun.aim) = (Latch::Open, None);
            for shot in gun.shots.give_up() {
                self.shot_failed(id, &shot.path, None, "It was not sent");
            }
        }
    }

    // ---- once per frame

    pub(super) fn run_guns(&mut self) {
        let now = self.now;
        let (mut failed, mut ready) = (Vec::new(), None);
        let asked: Vec<u32> = self.shot_drag().map(|d| d.0).into_iter().chain(self.quests.iter().filter(|q| q.node == Node::Shot).map(|q| q.object)).collect();
        for (&id, o) in &mut self.objects {
            let held = o.body.holder().is_some();
            let Stuff::Gizmo(g) = &mut o.stuff else { continue };
            let Some(gun) = g.gun.as_deref_mut() else { continue };
            if !held {
                (gun.latch, gun.aim) = (Latch::Open, None);
                failed.extend(gun.shots.give_up().into_iter().map(|s| (id, s.path, "The gun was put down")));
            } else if gun.shots.looking() && !asked.contains(&id) {
                failed.extend(gun.shots.found(now).map(|s| (id, s.path, "The window did not take it")));
            }
            let folder = if let Value::Files(f) = &g.inputs[0].value { f.first().cloned() } else { None };
            if folder != gun.folder {
                gun.folder = folder;
                (gun.magazine, gun.looked, gun.looking, gun.says) = (Magazine::default(), f64::NEG_INFINITY, false, None);
            }
            if let Some(folder) = gun.folder.clone().filter(|_| !gun.looking && now - gun.looked > RESCAN) {
                gun.looking = true;
                let work = Work::Load { object: id, folder: folder.clone(), age: gun.magazine.age };
                self.desk.run(After::Gun(work), move || Did::Gun(Done::Loaded(magazine::load(&folder))));
            }
            for Order { path, moved, folder } in gun.shots.ready() {
                let work = Work::Send { object: id, path: path.clone(), to: folder.clone(), moved };
                self.desk.run(After::Gun(work), move || deliver(&folder, &path, moved));
            }
            gun.says = gun.says.take().filter(|s| now < s.2);
            gun.bolts.retain(|b| now - b.since < BOLT);
            // The picture of the next one is there before it is needed.
            let near: Vec<PathBuf> = gun.magazine.active().into_iter().chain(gun.magazine.after()).map(|f| f.path.clone()).collect();
            if near != gun.wanted {
                gun.pictures.retain(|p, shown| {
                    let keep = near.contains(p);
                    if let (false, Some(s)) = (keep, shown) {
                        self.icons.drop_cover(&s.0);
                    }
                    keep
                });
                self.loader.only(id, near.iter().filter(|p| !gun.pictures.contains_key(*p)).cloned());
                gun.wanted = near;
            }
            if held && ready.is_none() {
                ready = gun.magazine.active().map(|f| f.path.clone());
            }
            if self.flat_guns && gun.flat.is_none() {
                gun.flat = Some(Vec::new());
                self.desk.run(After::Gun(Work::Draw { object: id }), || Did::Gun(Done::Drawn(flat::drawings(&shape().models, rest()))));
            }
        }
        for (id, path, why) in failed {
            self.shot_failed(id, &path, None, why);
        }
        self.preview_ready(ready);
    }

    /// A picture that was asked for.
    pub(super) fn gun_picture(&mut self, id: u32, path: &Path, found: Found) {
        let icons = self.icons.clone();
        let Some(gun) = self.gun(id).filter(|g| g.wanted.iter().any(|p| p == path)) else { return };
        let new = if let Found::Picture { png, size } = found { Some((icons.add_cover(png), size)) } else { None };
        if let Some(Some(old)) = gun.pictures.insert(path.into(), new) {
            icons.drop_cover(&old.0);
        }
    }

    pub(super) fn gun_worked(&mut self, work: Work, did: Did) {
        let now = self.now;
        match (work, did) {
            (Work::Load { object, folder, age }, Did::Gun(Done::Loaded(files))) => {
                let Some(gun) = self.gun(object).filter(|g| g.folder.as_ref() == Some(&folder)) else { return };
                gun.looking = false;
                if gun.magazine.age != age {
                    // Something arrived while it looked: once more, at once.
                    return;
                }
                gun.looked = now;
                if files.is_none() {
                    gun.say("This folder can't be read", true, now);
                }
                if !gun.magazine.known {
                    log::info!("[files] gun {object} has {} files", files.as_ref().map_or(0, Vec::len));
                }
                gun.magazine.refresh(files.unwrap_or_default());
            }
            (Work::Send { object, path, to, moved }, Did::Placed(done, problem)) => {
                if moved {
                    done.iter().for_each(|(from, to)| self.now_at(from, to));
                }
                self.came_into(&done);
                if let Some(why) = problem {
                    return self.shot_failed(object, &path, Some(&Dest::Folder(to)), &why);
                }
                log::info!("[files] a file of gun {object} is {}", if moved { "moved" } else { "copied" });
                if let Some(gun) = self.gun(object) {
                    gun.magazine.arrived(&path);
                }
            }
            (Work::Draw { object }, Did::Gun(Done::Drawn(drawings))) => {
                let icons = self.icons.clone();
                if let Some(gun) = self.gun(object) {
                    gun.flat = Some(drawings.into_iter().map(|mut d| (icons.add_cover(std::mem::take(&mut d.png)), d)).collect());
                }
            }
            _ => {}
        }
    }

    // ---- drawing

    /// Folder objects that a shot would go to now, and whether it moves.
    pub(super) fn gun_drops(&self) -> Vec<(u32, bool)> {
        let drop = |id: u32| match &self.objects[&id].gun()?.aim.as_ref()?.spot {
            Spot::Object(to) if self.gun_target(id).is_ok() => Some((*to, self.gun_node(id) == Node::Move)),
            _ => None,
        };
        (0..2).filter_map(|h| self.gun_in(h)).filter_map(drop).collect()
    }

    /// Shots on their way: from, to, and for the colour.
    pub fn bolts(&self) -> Vec<(Vec3, Vec3, Node)> {
        let all = self.objects.values().filter_map(|o| o.gun()).flat_map(|g| &g.bolts);
        all.map(|b| {
            let head = ((self.now - b.since) / BOLT) as f32 * (1.0 + BOLT_LONG);
            let at = |t: f32| b.from.lerp(b.to, t.clamp(0.0, 1.0));
            (at(head - BOLT_LONG), at(head), b.node)
        })
        .collect()
    }

    /// The models to draw.
    pub fn gun_models(&self) -> Vec<mesh::Instance> {
        let of = |(id, o): (&u32, &Object)| {
            let gun = o.gun()?;
            let (pos, rot) = stands(&o.body, gun.kick(self.now));
            let size = Vec3::splat(o.body.presence(self.now).max(0.001));
            Some(mesh::Instance { mesh: mode(self.gun_node(*id)), loaded: gun.magazine.active().is_some(), picture: PanelId(id * PANELS), model: Mat4::from_scale_rotation_translation(size, rot, pos) })
        };
        if self.flat_guns { Vec::new() } else { self.objects.iter().filter_map(of).collect() }
    }

    /// The faces of all guns, by their objects.
    pub(super) fn gun_faces(&self) -> HashMap<u32, GunFace> {
        self.objects.iter().filter_map(|(id, o)| Some((*id, self.gun_face(*id, o)?))).collect()
    }

    fn gun_face(&self, id: u32, o: &Object) -> Option<GunFace> {
        let gun = o.gun()?;
        let (m, node, model) = (&gun.magazine, self.gun_node(id), &shape().models[0]);
        let active = m.active();
        let name = match active {
            Some(f) => f.name.clone(),
            None if gun.folder.is_none() => "Sort gun".into(),
            None if !m.known => "Reading".into(),
            None if m.len() == 0 => "Empty".into(),
            None => "Done".into(),
        };
        let target = gun.aim.as_ref().filter(|a| !matches!(a.spot, Spot::Nothing | Spot::Panel) && active.is_some()).map(|_| self.gun_target(id));
        let line = match (&gun.says, target) {
            (Some((text, bad, _)), _) => (text.clone(), *bad),
            (_, Some(Err(why))) => (why.into(), true),
            (_, Some(Ok(Target::Folder(p)))) => (format!("To {}", short(&p)), false),
            (_, Some(Ok(Target::Memory(to)))) => (format!("To {}", self.objects[&to].about.name), false),
            (_, Some(Ok(Target::Window))) => ("Into this window".into(), false),
            _ if gun.folder.is_none() => ("Connect a folder".into(), false),
            _ if !m.known => Default::default(),
            _ if active.is_none() && m.left() > 0 => (format!("{} skipped. Stick left goes back", m.left()), false),
            _ if active.is_none() => ("No files left".into(), false),
            _ if m.was_sent() => ("Sent before".into(), false),
            _ => Default::default(),
        };
        let held = o.body.holder().is_some();
        let flat = gun.flat.as_ref().and_then(|f| f.iter().find(|f| f.1.top == held && f.1.mode == mode(node))).map(|f| (f.0.clone(), f.1.half));
        Some(GunFace {
            sizes: [Vec2::from(model.picture_screen.half), Vec2::from(model.name_screen.half), o.body.half],
            name,
            place: m.place().map(|(at, all)| format!("{at} / {all}")).unwrap_or_default(),
            line,
            moves: gun.folder.is_some().then_some(node == Node::Move),
            sent: m.was_sent(),
            kind: active.map(|f| f.kind),
            picture: active.and_then(|f| gun.pictures.get(&f.path).cloned().flatten()),
            // In the hand it has no handles, but for a wire that looks for it.
            handles: !held || self.wired().is_some(),
            input: self.glow(id, Node::Input(0)),
            joins: self.meets.iter().flatten().any(|m| m.inputs.len() == 1 && (m.item == id || m.to == id)),
            lit: self.grip.contains(&Some(id)),
            dots: super::Dots::Idle,
            flat,
        })
    }
}

/// The sheets of a gun: what is new on them, and where they are. The picture, the name, and all that
/// is no part of the model.
pub(super) fn sheets(o: &mut Object, face: GunFace, look: &mut Look, eye: Vec3, now: f64) -> ([Option<DisplayList>; 3], [Pose; 3]) {
    let model = &shape().models[0];
    let gun = o.gun().expect("only called for guns");
    let (pos, rot) = stands(&o.body, gun.kick(now));
    let screen = |s: &Screen| {
        let (right, up) = (Vec3::from(s.right), Vec3::from(s.up));
        (pos + rot * Vec3::from(s.center), (rot * Quat::from_mat3(&Mat3::from_cols(right, up, right.cross(up)))).normalize())
    };
    let frame = match (&face.flat, gun.flat.iter().flatten().find(|f| f.1.top)) {
        // Seen from above, lying along the barrel.
        (Some(_), Some((_, d))) if o.body.holder().is_some() => (pos + rot * d.middle, rot * Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2)),
        _ => (o.body.pos, o.body.shown_rot(eye)),
    };
    let flat = face.flat.is_some();
    let mut lists = look.gun(&face, gun.drawn.as_ref().filter(|d| d.flat.is_some() == flat));
    let mut poses = [screen(&model.picture_screen), screen(&model.name_screen), frame];
    if flat {
        // Sheets are drawn in their order: a picture of the gun comes behind its screens.
        lists.rotate_right(1);
        poses.rotate_right(1);
    }
    o.gun_mut().unwrap().drawn = Some(face);
    (lists, poses)
}

