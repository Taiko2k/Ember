//! The crop gizmo: a picture in a frame whose edges are pulled into place, by hand or with a laser.
//! It can also turn it, and write it in another format, with cropping or without. Activated, it puts
//! out the result as a temporary file, like any other gizmo; the original is never changed. [`area`]
//! is the geometry, [`wish`] what is set and what follows from it, [`cut`] reads and writes the
//! files, on a thread for each gizmo, and [`super::look`] draws it.

mod area;
mod cut;
mod jxl;
mod wish;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use crate::input::hints::Button as HintButton;
use glam::Vec3;

pub use area::{Area, Handle, Turn};
pub use cut::EXTENSIONS;
use cut::Stamp;
use jxl::Tools;
pub use wish::{Facts, Format, Wish};

use super::gizmo::{Ask, Design, Gizmo, InputDesign, Maker, Say, Takes, Value};
use super::look::{CropFace, Glow, Kind};
use super::object::{self, EM, GRIP_REACH, REACH, TOUCH};
use super::temp::Temp;
use super::{Feel, Files, PROBLEM_S, Part, Pointed, Pose, State, Stuff};

pub const CROP: &str = "underworld.crop";
const IMAGE: &str = "image";
const FORMAT: &str = "format";
/// In [`super::super`]'s settings folder: the last format.
const REMEMBERED: &str = "crop-format.json";
/// Half of the widest sheet, and the gap to what it stands beside, m.
const HALF: f32 = 31.3 * EM;
const GAP: f32 = 0.04;

/// What the frame can be held to, as width to height. The second one is the picture's own.
pub const SHAPES: [(&str, Option<[u32; 2]>); 5] = [("Free", None), ("Original", None), ("1:1", Some([1, 1])), ("4:3", Some([4, 3])), ("16:9", Some([16, 9]))];
const ORIGINAL: usize = 1;

/// What can be pressed on the gizmo, by its place among the buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Run,
    /// Cropping, on or off.
    Switch,
    /// Of [`SHAPES`].
    Shape(usize),
    Turn(Turn),
    /// None: the picture's own.
    Format(Option<Format>),
}

pub const CONTROLS: [Control; 16] = [
    Control::Run,
    Control::Switch,
    Control::Shape(0),
    Control::Shape(1),
    Control::Shape(2),
    Control::Shape(3),
    Control::Shape(4),
    Control::Turn(Turn::LEFT),
    Control::Turn(Turn::RIGHT),
    Control::Turn(Turn::FLIP),
    Control::Turn(Turn::FLOP),
    Control::Format(None),
    Control::Format(Some(Format::Png)),
    Control::Format(Some(Format::Jpeg)),
    Control::Format(Some(Format::WebP)),
    Control::Format(Some(Format::Jxl)),
];

/// A picture for a crop gizmo.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    /// Which one: each has its own.
    pub number: u64,
    /// As PNG with its size, turned in each way of [`Turn::ALL`].
    pub shown: Vec<(Vec<u8>, (u32, u32))>,
    /// As it is seen, in real pixels.
    pub size: [u32; 2],
    pub facts: Facts,
    /// JXL can be written.
    pub jxl: bool,
    /// The format that was chosen last, here or in another gizmo.
    pub format: Option<Format>,
}

/// What a crop gizmo that has a picture shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Crop {
    pub number: u64,
    /// Image ids and sizes, px, for each way of [`Turn::ALL`].
    images: Vec<(String, (u32, u32))>,
    /// Of the real picture as it is turned now.
    pub size: [u32; 2],
    pub turn: Turn,
    pub on: bool,
    /// Kept while cropping is off.
    pub area: Area,
    /// Of [`SHAPES`], and what that means here.
    pub shape: usize,
    ratio: Option<[u32; 2]>,
    pub facts: Facts,
    pub jxl: bool,
    /// None: the picture's own.
    pub format: Option<Format>,
}

impl Crop {
    fn new(p: Picture, images: Vec<(String, (u32, u32))>) -> Self {
        // One that can't be had now shows as not chosen, and stays remembered.
        let format = p.format.filter(|f| *f != Format::Jxl || p.jxl).or(if p.facts.own.is_none() { Some(Format::Png) } else { None });
        Self { number: p.number, images, size: p.size, turn: Turn::NONE, on: true, area: Area::all(p.size), shape: 0, ratio: None, facts: p.facts, jxl: p.jxl, format }
    }

    #[cfg(test)]
    pub fn made_up(size: [u32; 2]) -> Self {
        let facts = Facts { own: Some(Format::Png), clear: false, moving: false };
        let image = |t: Turn| (format!("cover:{}", t.exif()), (t.size(size)[0], t.size(size)[1]));
        Self::new(Picture { number: 1, shown: Vec::new(), size, facts, jxl: true, format: None }, Turn::ALL.map(image).to_vec())
    }

    pub fn image(&self) -> &(String, (u32, u32)) {
        &self.images[usize::from(self.turn.exif()) - 1]
    }

    pub fn images(&self) -> impl Iterator<Item = &String> {
        self.images.iter().map(|i| &i.0)
    }

    pub fn wish(&self) -> Wish {
        Wish { part: self.on.then_some(self.area), turn: self.turn, format: self.format.or(self.facts.own).unwrap_or(Format::Png) }
    }

    /// What its button says.
    pub fn verb(&self) -> &'static str {
        self.wish().verb(self.facts.own)
    }

    /// Of the result, px.
    pub fn result(&self) -> [u32; 2] {
        if self.on { [self.area.w, self.area.h] } else { self.size }
    }

    fn turn(&mut self, by: Turn) {
        self.area = self.area.turned(self.size, by);
        self.size = by.size(self.size);
        self.turn = self.turn.then(by);
        self.ratio = self.ratio.map(|r| by.size(r));
    }

    fn shape(&mut self, shape: usize) {
        self.shape = shape;
        self.ratio = if shape == ORIGINAL { Some(self.size) } else { SHAPES[shape].1.map(|[w, h]| if self.area.h > self.area.w { [h, w] } else { [w, h] }) };
        if let Some(ratio) = self.ratio {
            self.area = self.area.reshaped(self.size, ratio);
        }
    }

    /// Whether it is there at all, and what it needs to be used.
    pub fn offers(&self, control: Control) -> Option<Result<(), &'static str>> {
        match control {
            Control::Shape(_) if !self.on => None,
            Control::Format(None) if self.facts.own.is_none() => None,
            Control::Format(Some(Format::Jxl)) if !self.jxl => Some(Err("needs cjxl")),
            _ => Some(Ok(())),
        }
    }

    pub fn chosen(&self, control: Control) -> bool {
        match control {
            Control::Switch => self.on,
            Control::Shape(i) => self.shape == i,
            Control::Format(f) => self.format == f,
            Control::Run | Control::Turn(_) => false,
        }
    }
}

/// A handle in a hand.
struct Pull {
    object: u32,
    handle: Handle,
    /// From where it was taken to the handle, px of the picture: it doesn't jump.
    off: [f64; 2],
    /// The hand itself is on it, not its laser.
    touch: bool,
}

/// What the hands do with crop gizmos.
#[derive(Default)]
pub(super) struct Hands {
    aims: [Option<Pose>; 2],
    pulls: [Option<Pull>; 2],
}

// ---- the work

enum Work {
    Open { epoch: u64, path: PathBuf },
    Close,
    Cut { job: u64, number: u64, wish: Wish },
    /// The format was chosen: the next gizmo starts with it.
    Remember(Option<Format>),
}

struct Worker {
    work: mpsc::Sender<Work>,
    /// Pictures from before its input was emptied are no longer wanted.
    epoch: u64,
    /// The picture that it shows, and what it is to do with that.
    shown: Option<(u64, Wish)>,
    gone: Arc<AtomicBool>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::Relaxed);
    }
}

/// Makes crop gizmos work.
pub struct Cropper {
    temp: Temp,
    /// The settings folder.
    config: Option<PathBuf>,
    tx: mpsc::Sender<(u32, Option<u64>, Say)>,
    rx: mpsc::Receiver<(u32, Option<u64>, Say)>,
    objects: HashMap<u32, Worker>,
}

impl Cropper {
    pub fn new(temp: Temp, config: Option<PathBuf>) -> Self {
        let (tx, rx) = mpsc::channel();
        Self { temp, config, tx, rx, objects: HashMap::new() }
    }

    fn say(&self, object: u32, say: Say) {
        let _ = self.tx.send((object, None, say));
    }

    fn needs(&self, object: u32) {
        self.say(object, Say::Needs { object, input: Some(IMAGE.into()), text: "Give it a picture to crop, turn or convert".into(), actions: Vec::new() });
    }
}

fn remembered(config: Option<&PathBuf>) -> Option<Format> {
    let text = std::fs::read_to_string(config?.join(REMEMBERED)).ok()?;
    Format::named(&serde_json::from_str::<String>(&text).ok()?)
}

fn remember(config: Option<&PathBuf>, format: Option<Format>) {
    let Some(folder) = config else { return };
    let name = serde_json::json!(format.map_or("Original", Format::label));
    if let Err(e) = crate::panels::dashboard_settings::save(folder.join(REMEMBERED), name) {
        log::warn!("[files] the format is not remembered: {}", e.root_cause());
    }
}

/// The thread of one gizmo, until that is gone. A drive that doesn't answer holds up only this one.
struct Thread<T: Fn(Option<u64>, Say)> {
    object: u32,
    temp: Temp,
    config: Option<PathBuf>,
    gone: Arc<AtomicBool>,
    tell: T,
    /// The picture's number, where it is, that it is still the same, and its format.
    open: Option<(u64, PathBuf, Stamp, Option<Format>)>,
    count: u64,
}

impl<T: Fn(Option<u64>, Say)> Thread<T> {
    fn run(mut self, asked: &mpsc::Receiver<Work>) {
        for w in asked {
            match w {
                Work::Remember(format) => remember(self.config.as_ref(), format),
                _ if self.gone.load(Ordering::Relaxed) => {}
                Work::Open { epoch, path } => self.open(Some(epoch), path),
                Work::Close => self.open = None,
                Work::Cut { job, number, wish } => self.cut(job, number, &wish),
            }
        }
    }

    fn progress(&self, epoch: Option<u64>, text: &str) {
        (self.tell)(epoch, Say::Progress { object: self.object, fraction: None, text: text.into() });
    }

    fn open(&mut self, epoch: Option<u64>, path: PathBuf) {
        if let Some(o) = self.open.as_mut().filter(|o| Stamp::of(&path) == Some(o.2)) {
            // The same one, perhaps by another name.
            o.1 = path;
            return;
        }
        self.progress(epoch, "Opening the picture");
        let (object, tools) = (self.object, Tools::installed());
        match cut::open(&path, &cut::Desk { temp: &self.temp, tools: &tools, gone: &self.gone }) {
            Ok(p) => {
                self.count += 1;
                self.open = Some((self.count, path, p.stamp, p.facts.own));
                let picture = Picture { number: self.count, shown: p.shown, size: p.size, facts: p.facts, jxl: tools.can_write(), format: remembered(self.config.as_ref()) };
                (self.tell)(epoch, Say::Needs { object, input: None, text: String::new(), actions: Vec::new() });
                (self.tell)(epoch, Say::Crop { object, picture: Some(picture) });
            }
            Err(text) => {
                // What was there stays.
                let value = self.open.as_ref().map_or(Value::None, |o| Value::Files(vec![o.1.clone()]));
                (self.tell)(epoch, Say::Set { object, input: IMAGE.into(), value });
                (self.tell)(epoch, Say::Failed { job: None, object, text, inputs: vec![IMAGE.into()] });
            }
        }
        self.progress(epoch, "");
    }

    fn cut(&mut self, job: u64, number: u64, wish: &Wish) {
        let object = self.object;
        let failed = |text: String| Say::Failed { job: Some(job), object, text, inputs: Vec::new() };
        let Some((_, path, stamp, own)) = self.open.clone().filter(|o| o.0 == number) else {
            return (self.tell)(None, failed("The picture has just changed. Look at it again".into()));
        };
        self.progress(None, wish.doing(own));
        match cut::cut(&path, stamp, wish, &cut::Desk { temp: &self.temp, tools: &Tools::installed(), gone: &self.gone }) {
            Ok((file, text)) => (self.tell)(None, Say::Result { job, files: vec![file], text }),
            Err(text) => {
                (self.tell)(None, failed(text));
                // Something else may be there now.
                if Stamp::of(&path).is_some_and(|now| now != stamp) {
                    self.open(None, path);
                }
            }
        }
    }
}

impl Maker for Cropper {
    fn designs(&self) -> Vec<Design> {
        let image = InputDesign { id: IMAGE.into(), label: "Image".into(), takes: Takes::File, kinds: vec![Kind::Image], extensions: Vec::new(), moves: false };
        vec![Design { id: CROP.into(), label: "Crop".into(), icon: "file:crop".into(), inputs: vec![image], output: true, run: Some("Crop".into()), menu: Vec::new() }]
    }

    fn ask(&mut self, ask: Ask) {
        match ask {
            Ask::Taken { object, .. } => {
                let ((to, asked), tx, gone) = (mpsc::channel(), self.tx.clone(), Arc::<AtomicBool>::default());
                let tell = move |epoch, say| drop(tx.send((object, epoch, say)));
                let thread = Thread { object, temp: self.temp.clone(), config: self.config.clone(), gone: gone.clone(), tell, open: None, count: 0 };
                if let Err(e) = std::thread::Builder::new().name("crop".into()).spawn(move || thread.run(&asked)) {
                    log::warn!("[files] no thread: {e}");
                }
                self.objects.insert(object, Worker { work: to, epoch: 0, shown: None, gone });
                self.needs(object);
            }
            Ask::Gone { object } => drop(self.objects.remove(&object)),
            Ask::Input { object, value, .. } => {
                let Some(w) = self.objects.get_mut(&object) else { return };
                if let Value::Files(files) = value && let [path] = &files[..] {
                    let _ = w.work.send(Work::Open { epoch: w.epoch, path: path.clone() });
                } else {
                    w.epoch += 1;
                    let _ = w.work.send(Work::Close);
                    self.say(object, Say::Crop { object, picture: None });
                    self.say(object, Say::Progress { object, fraction: None, text: String::new() });
                    self.needs(object);
                }
            }
            Ask::Crop { object, number, wish } => {
                if let Some(w) = self.objects.get_mut(&object) {
                    w.shown = Some((number, wish));
                }
            }
            Ask::Run { job, object } => {
                let sent = self.objects.get(&object).and_then(|w| w.shown.map(|(number, wish)| w.work.send(Work::Cut { job, number, wish }).is_ok())) == Some(true);
                if !sent {
                    self.say(object, Say::Failed { job: Some(job), object, text: "That didn't work".into(), inputs: Vec::new() });
                }
            }
            Ask::Choose { object, option, choice } if option == FORMAT => {
                if let Some(w) = self.objects.get(&object) {
                    let _ = w.work.send(Work::Remember(Format::named(&choice)));
                }
            }
            Ask::Menu { .. } | Ask::Action { .. } | Ask::Choose { .. } => {}
        }
    }

    fn poll(&mut self) -> Option<Say> {
        loop {
            let (object, epoch, say) = self.rx.try_recv().ok()?;
            if epoch.is_none() || self.objects.get(&object).is_some_and(|w| Some(w.epoch) == epoch) {
                return Some(say);
            }
        }
    }
}

// ---- among the objects

impl Files {
    fn crop(&mut self, id: u32) -> Option<&mut Crop> {
        self.gizmo(id)?.crop.as_mut()
    }

    /// The maker has another picture for its gizmo, or none.
    pub(super) fn picture_came(&mut self, id: u32, picture: Option<Picture>) {
        for p in &mut self.crops.pulls {
            p.take_if(|p| p.object == id);
        }
        let new = picture.map(|mut p| {
            let shown = std::mem::take(&mut p.shown);
            Crop::new(p, shown.into_iter().map(|(png, size)| (self.icons.add_cover(png), size)).collect())
        });
        let Some(g) = self.gizmo(id) else { return };
        let old = std::mem::replace(&mut g.crop, new);
        // From now on it has the picture by itself: pulled apart again, it keeps it.
        let from = g.inputs.iter_mut().find_map(|i| i.from.as_mut()).filter(|f| f.1).map(|f| {
            f.1 = false;
            f.0
        });
        if let Some(old) = old {
            old.images().for_each(|i| self.icons.drop_cover(i));
        }
        self.reshape(id);
        self.crop_changed(id);
        if let Some(from) = from {
            self.make_way(from, id);
        }
    }

    /// The gizmo has grown over what was brought to it: that goes to its left, where the input is.
    fn make_way(&mut self, item: u32, id: u32) {
        let (Some(o), Some(b)) = (self.objects.get(&item), self.objects.get(&id).map(|g| &g.body)) else { return };
        if o.body.holder().is_some() || !o.body.real() {
            return;
        }
        let to = b.place(Vec3::new(-b.half.x - o.body.half.x - GAP, 0.0, 0.0), self.eye);
        self.objects.get_mut(&item).unwrap().body.state = State::Arriving { to };
    }

    fn crop_changed(&mut self, id: u32) {
        let Some(g) = self.gizmo(id) else { return };
        let maker = g.maker;
        if let Some(c) = &g.crop {
            let ask = Ask::Crop { object: id, number: c.number, wish: c.wish() };
            self.makers[maker].ask(ask);
        }
    }

    /// "Crop" in the menu of a picture: the gizmo comes out beside it and has that already.
    pub(super) fn crop_item(&mut self, id: u32) {
        let Some((maker, design)) = self.makers.iter().enumerate().find_map(|(k, m)| Some((k, m.designs().into_iter().find(|d| d.id == CROP)?))) else { return };
        let body = &self.objects[&id].body;
        let (from, half, hand) = (body.pos, body.half.x, body.holder());
        // Towards the middle of the body, as results do; from one that nobody holds, where its menu was.
        let to_eye = (self.eye - from) * Vec3::new(1.0, 0.0, 1.0);
        let right = Vec3::Y.cross(to_eye).normalize_or(Vec3::X);
        let to = from + if hand != Some(1) { right } else { -right } * (half + HALF + GAP).min(REACH * 0.6);
        let new = self.bring(Stuff::Gizmo(Box::new(Gizmo::new(maker, design))), from, None);
        let body = &mut self.objects.get_mut(&new).unwrap().body;
        (body.state, body.rot) = (State::Arriving { to }, object::facing(to, self.eye));
        self.give(id, new, 0, false, false);
        log::info!("[files] object {new} is there: {CROP}, for object {id}");
    }

    /// One of its settings.
    pub(super) fn press_control(&mut self, hand: usize, id: u32, control: Control) {
        let now = self.now;
        let Some(c) = self.crop(id) else { return };
        match c.offers(control) {
            None => return,
            Some(Err(_)) => {
                self.objects.get_mut(&id).unwrap().tell("JXL needs cjxl, which is not installed", true, now, PROBLEM_S);
                return self.feel.push(Feel::Refuse(hand));
            }
            Some(Ok(())) => {}
        }
        match control {
            Control::Run => {}
            Control::Switch => c.on = !c.on,
            Control::Shape(i) => c.shape(i),
            Control::Turn(t) => c.turn(t),
            Control::Format(f) => {
                c.format = f;
                let choice = f.map_or("Original", Format::label).into();
                let maker = self.gizmo(id).unwrap().maker;
                self.makers[maker].ask(Ask::Choose { object: id, option: FORMAT.into(), choice });
            }
        }
        if matches!(control, Control::Switch | Control::Turn(_)) {
            // What a hand held is elsewhere now.
            for p in &mut self.crops.pulls {
                p.take_if(|p| p.object == id);
            }
        }
        self.crop_changed(id);
        self.feel.push(Feel::Click(hand));
    }

    fn crop_face(&self, id: u32) -> Option<CropFace> {
        self.objects.get(&id)?.face(self.now, &|_| Glow::Idle, None)?.crop
    }

    /// What a hand's place or its laser means on the sheet of a gizmo, also beside that: how far
    /// away, and the place in the picture.
    fn pulled_to(&self, pull: &Pull, at: Pose) -> Option<(f32, [f64; 2])> {
        let body = &self.objects.get(&pull.object).filter(|o| o.body.real())?.body;
        let inv = body.shown_rot(self.eye).inverse();
        let (o, d) = (inv * (at.0 - body.pos), inv * at.1 * Vec3::NEG_Z);
        // Almost along the sheet it would be anywhere.
        let t = if pull.touch { 0.0 } else { Some(-o.z / d.z).filter(|t| t.is_finite() && *t > 0.0 && d.z.abs() > 0.05)? };
        Some((t, self.crop_face(pull.object)?.to_picture((o + d * t).truncate())))
    }

    /// Before anything else that a hand could point at: a handle that it pulls.
    pub(super) fn pull_crop(&mut self, hand: usize, at: Pose) -> Option<Pointed> {
        self.crops.aims[hand] = Some(at);
        let pull = self.crops.pulls[hand].as_ref()?;
        let (id, handle, off) = (pull.object, pull.handle, pull.off);
        if self.crop_face(id).is_none() || !self.objects[&id].body.real() {
            self.crops.pulls[hand] = None;
            return None;
        }
        // It stays in the hand, wherever the laser goes.
        (self.on_part[hand], self.over[hand]) = (Some((id, Part::Crop(handle))), Some(id));
        let far = || Pointed { distance: at.0.distance(self.objects[&id].body.pos) };
        let Some((distance, to)) = self.pulled_to(pull, at) else { return Some(far()) };
        let c = self.crop(id)?;
        let new = c.area.pull(handle, [to[0] + off[0], to[1] + off[1]], c.size, c.ratio);
        if new != c.area {
            c.area = new;
            self.crop_changed(id);
        }
        Some(Pointed { distance })
    }

    /// The trigger went down on a handle.
    pub(super) fn take_handle(&mut self, hand: usize, id: u32, handle: Handle) {
        let Some(at) = self.crops.aims[hand] else { return };
        let Some(o) = self.objects.get(&id) else { return };
        let z = (o.body.shown_rot(self.eye).inverse() * (at.0 - o.body.pos)).z;
        let mut pull = Pull { object: id, handle, off: [0.0; 2], touch: z.abs() <= TOUCH };
        let Some((_, on)) = self.pulled_to(&pull, at) else { return };
        let Some(c) = self.crop(id) else { return };
        let start = c.area.at(handle);
        pull.off = [start[0] - on[0], start[1] - on[1]];
        self.crops.pulls[hand] = Some(pull);
        self.feel.push(Feel::Click(hand));
    }

    /// The mark that a grip would take.
    pub(super) fn on_mark(&self, hand: usize) -> Option<(u32, Handle)> {
        let (Some((id, Part::Crop(handle))), Some(at)) = (self.on_part[hand], self.crops.aims[hand]) else { return None };
        let body = &self.objects[&id].body;
        let (away, on) = body.beside(at, Vec3::ZERO, body.half, self.eye)?;
        let reaches = away > 0.0 && body.distance(at.0) <= GRIP_REACH;
        (!reaches && self.crop_face(id)?.handle_at(on, away) == Some((handle, true))).then_some((id, handle))
    }

    /// The button that this hand holds a part of a frame with.
    pub(super) fn pulls_crop(&self, hand: usize) -> Option<HintButton> {
        self.crops.pulls[hand].as_ref()?;
        Some(if self.gripping[hand] { HintButton::Grip } else { HintButton::Trigger })
    }

    /// The grip went down: on one of the marks it takes that, and not the gizmo. A hand that reaches
    /// for the gizmo itself gets the gizmo, whatever its laser is on.
    pub(super) fn grip_handle(&mut self, hand: usize, at: Pose) -> bool {
        self.crops.aims[hand] = Some(at);
        let Some((id, handle)) = self.on_mark(hand) else { return false };
        self.take_handle(hand, id, handle);
        self.crops.pulls[hand].is_some()
    }

    /// The button is up that held a handle.
    pub fn drop_handle(&mut self, hand: usize) {
        if let Some(p) = self.crops.pulls[hand].take() {
            log::info!("[files] the frame of object {} is let go", p.object);
        }
    }

    /// The handles of an object that hands are on.
    pub(super) fn lit_handles(&self, id: u32) -> Vec<Handle> {
        self.on_part.iter().flatten().filter_map(|p| if let (at, Part::Crop(h)) = p { (*at == id).then_some(*h) } else { None }).collect()
    }

    /// A place in the picture of the `n`th object, a crop gizmo, in parts of its size (`underworldctl aim`).
    pub fn aim_crop(&self, n: usize, x: f32, y: f32) -> Option<Vec3> {
        let (id, o) = self.objects.iter().filter(|(_, o)| o.body.real()).nth(n)?;
        let face = self.crop_face(*id)?;
        let Stuff::Gizmo(g) = &o.stuff else { return None };
        let size = g.crop.as_ref()?.size;
        Some(o.body.place(face.to_sheet([f64::from(x) * f64::from(size[0]), f64::from(y) * f64::from(size[1])]).extend(0.0), self.eye))
    }
}

#[cfg(test)]
pub(super) mod tests;
