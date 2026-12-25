//! The crop gizmo: a picture on a pane of glass, in a frame whose edges are pulled into place, by hand
//! or with a laser. What would come of it now is in the large preview of the dashboard.
//! It can also turn it, and write it in another format, with cropping or without. Activated, it puts
//! out the result as a temporary file, like any other gizmo; the original is never changed. [`area`]
//! is the geometry, [`pane`] the glass, [`wish`] what is set and what follows from it, [`cut`] reads
//! and writes the files, on a thread for each gizmo, and [`super::look`] draws it.

mod area;
mod cut;
mod jxl;
pub mod pane;
mod wish;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use crate::input::hints::Button as HintButton;
use glam::{Vec2, Vec3};

pub use area::{Area, Handle, Turn};
pub use cut::{EXTENSIONS, Pixels};
use cut::{Source, Stamp};
use jxl::Tools;
pub use pane::Pane;
pub use wish::{Facts, Format, Wish};

use super::browser::Made;
use super::gizmo::{Ask, Design, Gizmo, InputDesign, Maker, Say, Takes, Value};
use super::look::{CropFace, Glow, Kind};
use super::menu::{Choice, Picks, Setting};
use super::object::{self, EM, GRIP_REACH, REACH, TOUCH};
use super::temp::Temp;
use super::{Feel, Files, Node, Part, Pointed, Pose, State, Stuff};

pub const CROP: &str = "halcyon.crop";
const IMAGE: &str = "image";
const FORMAT: &str = "format";
/// In [`super::super`]'s settings folder: the last format.
const REMEMBERED: &str = "crop-format.json";
const SHAPE: &str = "shape";
/// Between its sheets, em: the frame stands before the picture.
pub const GAP_EM: f32 = 1.0;
/// Half of the widest pane with its buttons, and the gap to what it stands beside, m.
const HALF: f32 = pane::LARGEST.x * 0.5 + 4.3 * EM;
const GAP: f32 = 0.04;
/// The result stays in the large preview so long after the last hand, s.
const PREVIEW_S: f64 = 1.0;
/// It is made anew at most this often, s: each one costs a frame a little.
const LIVE_S: f64 = 1.0 / 30.0;

/// What the frame can be held to, as width to height. The second one is the picture's own.
pub const SHAPES: [(&str, Option<[u32; 2]>); 5] = [("Free", None), ("Original", None), ("1:1", Some([1, 1])), ("4:3", Some([4, 3])), ("16:9", Some([16, 9]))];
const ORIGINAL: usize = 1;

/// What can be done with the gizmo.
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

/// What floats beside the pane; the others are in the list of settings.
pub const CONTROLS: [Control; 6] = [Control::Run, Control::Turn(Turn::LEFT), Control::Turn(Turn::RIGHT), Control::Turn(Turn::FLIP), Control::Turn(Turn::FLOP), Control::Switch];

/// A picture for a crop gizmo.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    /// Which one: each has its own.
    pub number: u64,
    /// Turned in each way of [`Turn::ALL`].
    pub shown: Vec<Pixels>,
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
    /// Shape and format, as the list shows them.
    settings: Vec<Setting>,
    live: Live,
}

/// The result as the large preview shows it. The gizmo's thread makes it, one at a time, and always
/// what is wished for by then.
#[derive(Clone, Debug, PartialEq)]
struct Live {
    /// Image id and size, px.
    shown: Option<(String, (u32, u32))>,
    /// What it was made for, and whether with all that can be seen.
    of: Option<(Wish, bool)>,
    /// What the thread is at.
    asked: Option<(Wish, bool)>,
    since: f64,
}

impl Live {
    /// What the thread is to make now, if anything.
    fn next(&mut self, wish: Wish, fine: bool, now: f64) -> Option<(Wish, bool)> {
        let there = self.of.is_some_and(|o| o.0 == wish && (o.1 || !fine));
        if there || self.asked.is_some() || now - self.since < LIVE_S {
            return None;
        }
        (self.asked, self.since) = (Some((wish, fine)), now);
        self.asked
    }

    /// The image that it takes the place of. Without a new one the old one stays.
    fn came(&mut self, new: Option<(String, (u32, u32))>) -> Option<String> {
        self.of = self.asked.take();
        let new = new?;
        self.shown.replace(new).map(|s| s.0)
    }
}

/// Width to height in small numbers, if there are such.
fn aspect([w, h]: [u32; 2]) -> String {
    let (mut a, mut b) = (w.max(1), h.max(1));
    while b > 0 {
        (a, b) = (b, a % b);
    }
    let (x, y) = (w / a, h / a);
    if x.max(y) <= 21 { format!("{x}:{y}") } else { format!("{:.2}:1", f64::from(w) / f64::from(h.max(1))) }
}

impl Crop {
    fn new(p: Picture, images: Vec<(String, (u32, u32))>) -> Self {
        // One that can't be had now shows as not chosen, and stays remembered.
        let format = p.format.filter(|f| *f != Format::Jxl || p.jxl).or(if p.facts.own.is_none() { Some(Format::Png) } else { None });
        let mut new = Self { number: p.number, images, size: p.size, turn: Turn::NONE, on: true, area: Area::all(p.size), shape: 0, ratio: None, facts: p.facts, jxl: p.jxl, format, settings: Vec::new(), live: Live { shown: None, of: None, asked: None, since: f64::NEG_INFINITY } };
        new.list();
        new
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
        self.images.iter().chain(&self.live.shown).map(|i| &i.0)
    }

    pub fn settings(&self) -> &[Setting] {
        &self.settings
    }

    fn list(&mut self) {
        let choice = |id: &str, label: &str| Choice { id: id.into(), label: label.into() };
        let shapes = SHAPES.iter().map(|s| choice(s.0, s.0)).collect();
        let shape = Picks { chosen: Some(SHAPES[self.shape].0.into()), hints: vec![(SHAPES[ORIGINAL].0.into(), aspect(self.size))], ..Picks::default() };
        // Its own one is only there if it can be written.
        let own = self.facts.own.map(|_| choice("Original", "Original"));
        let formats = own.into_iter().chain(Format::ALL.map(|f| choice(f.label(), f.label()))).collect();
        let mut format = Picks { chosen: Some(self.format.map_or("Original", Format::label).into()), ..Picks::default() };
        format.hints.extend(self.facts.own.map(|f| ("Original".into(), f.label().into())));
        if !self.jxl {
            format.dim.push(Format::Jxl.label().into());
            format.hints.push((Format::Jxl.label().into(), "needs cjxl".into()));
        }
        self.settings = vec![
            Setting { id: SHAPE.into(), label: "Shape".into(), choices: shapes, picks: shape, fixed: (!self.on).then(|| "Off".into()), ..Setting::default() },
            Setting { id: FORMAT.into(), label: "Format".into(), choices: formats, picks: format, ..Setting::default() },
        ];
    }

    pub fn wish(&self) -> Wish {
        Wish { part: self.on.then_some(self.area), turn: self.turn, format: self.format.or(self.facts.own).unwrap_or(Format::Png) }
    }

    /// What its button says.
    pub fn verb(&self) -> &'static str {
        self.wish().verb(self.facts.own)
    }

    /// The same as far as it can be seen: of the formats, only JPEG looks different, on white.
    fn seen(&self) -> Wish {
        let wish = self.wish();
        Wish { format: if self.facts.clear && wish.format == Format::Jpeg { Format::Jpeg } else { Format::Png }, ..wish }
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

    /// Whether it can be chosen now.
    fn offers(&self, control: Control) -> bool {
        match control {
            Control::Shape(_) => self.on,
            Control::Format(None) => self.facts.own.is_some(),
            Control::Format(Some(Format::Jxl)) => self.jxl,
            _ => true,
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
    /// Where the lasers have been since the last frame.
    gaze: [Option<Pose>; 2],
    /// The one that was used last, and when.
    last: Option<(u32, f64)>,
}

// ---- the work

enum Work {
    Open { epoch: u64, path: PathBuf },
    Close,
    Cut { job: u64, number: u64, wish: Wish },
    Live { number: u64, wish: Wish, fine: bool },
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

/// The picture that a thread has.
struct Open {
    number: u64,
    path: PathBuf,
    /// Tells that it is still the same.
    stamp: Stamp,
    /// Its format.
    own: Option<Format>,
    source: Source,
}

/// The thread of one gizmo, until that is gone. A drive that doesn't answer holds up only this one.
struct Thread<T: Fn(Option<u64>, Say)> {
    object: u32,
    temp: Temp,
    config: Option<PathBuf>,
    gone: Arc<AtomicBool>,
    tell: T,
    open: Option<Open>,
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
                Work::Live { number, wish, fine } => {
                    let source = self.open.as_ref().filter(|o| o.number == number).map(|o| &o.source);
                    (self.tell)(None, Say::Live { object: self.object, number, pixels: source.and_then(|s| s.live(&wish, fine)) });
                }
            }
        }
    }

    fn progress(&self, epoch: Option<u64>, text: &str) {
        (self.tell)(epoch, Say::Progress { object: self.object, fraction: None, text: text.into() });
    }

    fn open(&mut self, epoch: Option<u64>, path: PathBuf) {
        if let Some(o) = self.open.as_mut().filter(|o| Stamp::of(&path) == Some(o.stamp)) {
            // The same one, perhaps by another name.
            o.path = path;
            return;
        }
        self.progress(epoch, "Opening the picture");
        let (object, tools) = (self.object, Tools::installed());
        match cut::open(&path, &cut::Desk { temp: &self.temp, tools: &tools, gone: &self.gone }) {
            Ok(p) => {
                self.count += 1;
                self.open = Some(Open { number: self.count, path, stamp: p.stamp, own: p.facts.own, source: p.source });
                let picture = Picture { number: self.count, shown: p.shown, size: p.size, facts: p.facts, jxl: tools.can_write(), format: remembered(self.config.as_ref()) };
                (self.tell)(epoch, Say::Needs { object, input: None, text: String::new(), actions: Vec::new() });
                (self.tell)(epoch, Say::Crop { object, picture: Some(picture) });
            }
            Err(text) => {
                // What was there stays.
                let value = self.open.as_ref().map_or(Value::None, |o| Value::Files(vec![o.path.clone()]));
                (self.tell)(epoch, Say::Set { object, input: IMAGE.into(), value });
                (self.tell)(epoch, Say::Failed { job: None, object, text, inputs: vec![IMAGE.into()] });
            }
        }
        self.progress(epoch, "");
    }

    fn cut(&mut self, job: u64, number: u64, wish: &Wish) {
        let object = self.object;
        let failed = |text: String| Say::Failed { job: Some(job), object, text, inputs: Vec::new() };
        let Some((path, stamp, own)) = self.open.as_ref().filter(|o| o.number == number).map(|o| (o.path.clone(), o.stamp, o.own)) else {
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
        let image = InputDesign { id: IMAGE.into(), label: "Image".into(), takes: Takes::File, kinds: vec![Kind::Image], extensions: Vec::new(), empty: None, moves: false };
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
            Ask::Live { object, number, wish, fine } => {
                if let Some(w) = self.objects.get(&object) {
                    let _ = w.work.send(Work::Live { number, wish, fine });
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
            Ask::Menu { .. } | Ask::Action { .. } | Ask::Choose { .. } | Ask::Spoken { .. } | Ask::Offers { .. } | Ask::Item { .. } | Ask::Task { .. } => {}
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
            Crop::new(p, shown.into_iter().map(|one| (self.icons.add_picture(one.0.clone()), one.size())).collect())
        });
        let Some(g) = self.gizmo(id) else { return };
        let old = std::mem::replace(&mut g.crop, new);
        if let Some(p) = &mut g.pane {
            p.set(g.crop.as_ref().map(|c| c.size));
        }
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
        // It is still growing.
        let half = self.pane(id).map_or(b.half.x, |p| p.goal().x * 0.05 * EM);
        let to = b.place(Vec3::new(-half - o.body.half.x - GAP, 0.0, 0.0), self.eye);
        self.objects.get_mut(&item).unwrap().body.state = State::Arriving { to };
    }

    fn crop_changed(&mut self, id: u32) {
        let Some(g) = self.gizmo(id) else { return };
        let maker = g.maker;
        if let Some(c) = &mut g.crop {
            c.list();
            let ask = Ask::Crop { object: id, number: c.number, wish: c.wish() };
            self.makers[maker].ask(ask);
        }
        self.renew_settings(id);
    }

    fn pane(&self, id: u32) -> Option<&Pane> {
        if let Stuff::Gizmo(g) = &self.objects.get(&id)?.stuff { g.pane.as_ref() } else { None }
    }

    /// Something was chosen in its list. False: it is another gizmo.
    pub(super) fn set_crop(&mut self, id: u32, option: &str, choice: &str) -> bool {
        let Some(c) = self.crop(id) else { return false };
        let control = match option {
            SHAPE => SHAPES.iter().position(|s| s.0 == choice).map(Control::Shape),
            _ => Some(Control::Format(Format::named(choice))),
        };
        if let Some(control) = control.filter(|control| c.offers(*control)) {
            self.control(id, control);
        }
        true
    }

    /// Once per frame, before the lasers' last finds are forgotten: the pane grows, what is beside it
    /// comes and goes, and the one in use shows its result left of the system icons.
    pub(super) fn tend_crops(&mut self, dt: f32) {
        let (now, eye) = (self.now, self.eye);
        let gaze = std::mem::take(&mut self.crops.gaze);
        let mut used = Vec::new();
        for (&id, o) in &mut self.objects {
            let around = o.body.around;
            let held = o.body.holder().is_some();
            let Stuff::Gizmo(g) = &mut o.stuff else { continue };
            let Some(p) = &mut g.pane else { continue };
            p.pulling = self.crops.pulls.iter().flatten().any(|p| p.object == id);
            // Between its parts, while they show.
            let within = p.shown() > 0 && around.is_some_and(|(a, b)| {
                let (middle, half) = ((a + b) * 0.5, (b - a) * 0.5);
                gaze.iter().flatten().any(|at| o.body.beside(*at, middle.extend(o.body.gap), half, eye).is_some())
            });
            let busy = held || p.pulling || self.over.contains(&Some(id)) || self.menu.as_ref().is_some_and(|m| m.0 == id);
            // The tools stay under the laser that works with them.
            if !self.on_part.iter().flatten().any(|(on, part)| *on == id && matches!(part, Part::Button(1..))) {
                p.strip = None;
            }
            let works = g.crop.is_some() && g.busy.is_some();
            if p.step(busy || within || works, now, dt) {
                o.reshape();
            }
            if busy && o.body.real() && matches!(&o.stuff, Stuff::Gizmo(g) if g.crop.is_some()) {
                used.push(id);
            }
        }
        match self.crops.last {
            // The one before, as long as a hand is on that too.
            Some((id, _)) if used.contains(&id) => self.crops.last = Some((id, now)),
            _ => self.crops.last = used.first().map(|id| (*id, now)).or(self.crops.last),
        }
        let shown = self.crops.last.filter(|l| now - l.1 <= PREVIEW_S).map(|l| l.0);
        // Not for a preview that nobody sees.
        if let Some(id) = shown.filter(|_| self.browser.shows_made()) {
            self.ask_live(id);
        }
        let made = shown.and_then(|id| self.crop_result(id));
        self.browser.show_made(made);
    }

    fn ask_live(&mut self, id: u32) {
        let now = self.now;
        let Some(g) = self.gizmo(id) else { return };
        let (maker, fine) = (g.maker, !g.pane.as_ref().is_some_and(|p| p.pulling));
        let Some(c) = &mut g.crop else { return };
        let (number, wish) = (c.number, c.seen());
        if let Some((wish, fine)) = c.live.next(wish, fine, now) {
            self.makers[maker].ask(Ask::Live { object: id, number, wish, fine });
        }
    }

    pub(super) fn live_came(&mut self, id: u32, number: u64, pixels: Option<Pixels>) {
        let icons = self.icons.clone();
        // It may have another picture by now.
        let Some(c) = self.crop(id).filter(|c| c.number == number) else { return };
        let new = pixels.map(|p| (icons.add_picture(p.0.clone()), p.size()));
        if let Some(old) = c.live.came(new) {
            self.browser.retire(old, self.now);
        }
    }

    /// What it would write now. Nothing is written for it.
    fn crop_result(&self, id: u32) -> Option<Made> {
        let Stuff::Gizmo(g) = &self.objects.get(&id).filter(|o| o.body.real())?.stuff else { return None };
        let c = g.crop.as_ref()?;
        let path = g.inputs.iter().find_map(|i| if let Value::Files(f) = &i.value { f.first() } else { None });
        let (wish, size) = (c.wish(), c.result());
        Some(Made {
            name: path.map_or_else(|| wish.format.label().to_owned(), |p| cut::result_name(p, &wish)),
            pixels: format!("{} × {} px", size[0], size[1]),
            format: wish.format.label(),
            image: c.live.shown.clone(),
        })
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
        let new = self.bring(Stuff::Gizmo(Box::new(Gizmo::new(maker, design, Default::default()))), from, None);
        let body = &mut self.objects.get_mut(&new).unwrap().body;
        (body.state, body.rot) = (State::Arriving { to }, object::facing(to, self.eye));
        self.give(id, new, 0, false, false);
        log::info!("[files] object {new} is there: {CROP}, for object {id}");
    }

    /// One of the tools above the pane.
    pub(super) fn press_control(&mut self, hand: usize, id: u32, control: Control) {
        if self.crop(id).is_none() {
            return;
        }
        if let Some(face) = self.crop_face(id) && let Some(p) = self.gizmo(id).and_then(|g| g.pane.as_mut()) {
            p.strip.get_or_insert(face.strip_up());
        }
        self.control(id, control);
        self.feel.push(Feel::Click(hand));
    }

    fn control(&mut self, id: u32, control: Control) {
        let Some(c) = self.crop(id) else { return };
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
        if let Some(g) = self.gizmo(id) && let Some(p) = &mut g.pane {
            p.set(g.crop.as_ref().map(|c| c.size));
        }
        self.crop_changed(id);
    }

    /// A hand or its laser is on the node itself, not only close to it.
    pub(super) fn on_node_itself(&self, id: u32, node: Node, at: Pose) -> bool {
        let body = &self.objects[&id].body;
        let spot = body.beside(at, Vec3::ZERO, Vec2::INFINITY, self.eye);
        let port = body.ports().into_iter().find(|p| p.0 == node);
        spot.zip(port).is_some_and(|((_, on), (_, port))| on.distance(port) <= object::NODE_RADIUS_EM * 1.6 * EM)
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
        let o = o - Vec3::Z * body.gap;
        // Almost along the sheet it would be anywhere.
        let t = if pull.touch { 0.0 } else { Some(-o.z / d.z).filter(|t| t.is_finite() && *t > 0.0 && d.z.abs() > 0.05)? };
        Some((t, self.crop_face(pull.object)?.to_picture((o + d * t).truncate())))
    }

    /// Before anything else that a hand could point at: a handle that it pulls.
    pub(super) fn pull_crop(&mut self, hand: usize, at: Pose) -> Option<Pointed> {
        (self.crops.aims[hand], self.crops.gaze[hand]) = (Some(at), Some(at));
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
        let z = (o.body.shown_rot(self.eye).inverse() * (at.0 - o.body.pos)).z - o.body.gap;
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
        let (away, on) = body.beside(at, Vec3::Z * body.gap, body.half, self.eye)?;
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

    /// A place in the picture of the `n`th object, a crop gizmo, in parts of its size (`halcyonctl aim`).
    pub fn aim_crop(&self, n: usize, x: f32, y: f32) -> Option<Vec3> {
        let (id, o) = self.objects.iter().filter(|(_, o)| o.body.real()).nth(n)?;
        let face = self.crop_face(*id)?;
        let Stuff::Gizmo(g) = &o.stuff else { return None };
        let size = g.crop.as_ref()?.size;
        Some(o.body.place(face.to_sheet([f64::from(x) * f64::from(size[0]), f64::from(y) * f64::from(size[1])]).extend(o.body.gap), self.eye))
    }
}

/// For the pictures of it.
#[cfg(test)]
impl Files {
    pub(super) fn has_crop(&self, id: u32) -> bool {
        self.pane(id).is_some_and(|p| p.size == p.goal()) && self.crop_face(id).is_some_and(|f| f.loaded())
    }

    /// Hand 1 has the upper left corner, and has pulled it to this place, in parts of the picture.
    pub(super) fn pull_corner(&mut self, id: u32, to: [f32; 2]) {
        let c = self.crop(id).unwrap();
        let to = [0, 1].map(|i| f64::from(to[i]) * f64::from(c.size[i]));
        c.area = c.area.pull(Handle::ALL[0], to, c.size, c.ratio);
        self.crops.pulls[1] = Some(Pull { object: id, handle: Handle::ALL[0], off: [0.0; 2], touch: true });
        self.crop_changed(id);
    }
}

#[cfg(test)]
pub(super) mod tests;
