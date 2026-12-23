//! Files taken out of desktop windows into VR, as objects to hold, place, throw and drag into
//! other windows from their node.
//!
//! The drags themselves are the desktop's own: [`ember_dnd`] has a window that the bridge raises
//! under the pointer whenever a held laser leaves the windows (`DragSurface`, sent by the frame
//! loop as [`crate::bridge::InputCmd::Catch`]). This module decides what the objects do:
//! * a drag that comes out brings a transient object, which follows the hand; let go in the air
//!   it becomes real, over a window it was an ordinary drop between two windows and vanishes;
//!   Before it has left the window it hangs at the laser's end, as the desktop's own drag icon is
//!   not in the window's picture. The frame loop finds out that a held button drags files by
//!   raising the drag window for a moment ([`Files::peek`]);
//! * a press on a node of a real object starts a drag of its file into the window it is released
//!   over: from the left node a copy, from the right, red one a move. The object stays. The app
//!   does the moving; the object then stands for the file at its new place ([`follow`]).
//!
//! One hand is enough: the thumbstick of the hand that holds an object, held back for a moment,
//! starts the drag from its copy node; right and left choose between the nodes, a click of the
//! trigger drops, and forward cancels ([`Solo`]).
//!
//! A folder opens like a picture expands, and a press on a file in it takes that file out: it is
//! dragged like from a node, and let go in the air it is an object of its own.
//!
//! An object only stands for its file: we never change or delete one. Objects
//! last until Ember quits. What files they are is never logged.

mod follow;
pub mod look;
pub mod object;
mod preview;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::mpsc;

use ember_dnd::{Action, Dnd, Event};
use ember_proto::display::DisplayList;
use ember_proto::{ModuleId, Output, PanelDesc, PanelId, PanelUpdate, Placement};
use glam::{Quat, Vec3};

use crate::gfx::icons::Icons;
use crate::modules::retained::Retained;
use crate::xr::math::proto_pose;
use look::{Kind, Look, PAGE, Page, View};
use object::{Body, EM, GAP_EM, State};
use preview::{About, Entry, Found, Loader, What};

/// Next after the window controls' id.
pub const MODULE: ModuleId = ModuleId(u32::MAX - 3);
const SHEETS: u32 = 3;
/// Each object is three layers for the runtime; with more objects the oldest one leaves.
const MAX_OBJECTS: usize = 12;
/// While the desktop drag goes on.
const TRANSIENT_OPACITY: f32 = 0.45;
/// Longest wait for the app to hand over the files after the release, s.
const DROP_WAIT: f64 = 4.0;
/// How long a peek waits for a drag to show up, and for its files, s.
const PEEK: f64 = 0.12;
const PEEK_READ: f64 = 0.4;
/// A flick of the thumbstick starts at the first deflection; the next one needs it back at the second.
const FLICK: [f32; 2] = [0.65, 0.35];

/// The thumbstick is held back this long to start a drag with one hand, s; the node lights up
/// before that. Let go sooner, it was a flick.
const SOLO_HOLD: f64 = 0.4;
const SOLO_HINT: f64 = 0.15;
/// Longest wait for the end of the drag that the other node's takes over from, s.
const SOLO_SWITCH: f64 = 0.5;

type Pose = (Vec3, Quat);

/// A desktop drag that may bring files.
struct Pull {
    hand: usize,
    /// Still in the window it started in, with the laser here.
    tip: Option<Vec3>,
    /// The drag has come over the drag window, with files or something else.
    entered: Option<bool>,
    /// Where the laser left the window.
    from: Vec3,
    object: Option<u32>,
    /// Let go in the air at this time; the files are about to arrive.
    released: Option<f64>,
}

/// A drag from a node.
struct NodeDrag {
    hand: usize,
    object: u32,
    action: Action,
    /// The file that is taken out of an open folder with it.
    out: Option<u32>,
}

/// A drag from a node by the hand that holds the object, or held it: no button is down for it.
struct Solo {
    hand: usize,
    object: u32,
    action: Action,
    /// Not begun yet, since then. An app is told at the start whether it is a copy or a move, so
    /// the other choice takes a new drag, after the end of the one before.
    waits: Option<f64>,
}

struct Object {
    files: Vec<PathBuf>,
    body: Body,
    about: About,
    /// Image id and size, px.
    small: Option<(String, (u32, u32))>,
    full: Option<(String, (u32, u32))>,
    expanded: bool,
    /// The files of a folder, once they are read, with their pictures.
    entries: Option<Vec<(Entry, Option<String>)>>,
    /// The first one shown.
    first: usize,
    /// What its panels show now.
    drawn: Option<View>,
    /// An app was asked to move its files.
    moving: Option<follow::Move>,
}

impl Object {
    fn page(&self, lit: Option<usize>) -> Option<Page> {
        let all = self.entries.as_ref().filter(|_| self.expanded)?;
        Some(Page { tiles: all.iter().skip(self.first).take(PAGE).map(|(e, p)| (e.name.clone(), e.kind, p.clone())).collect(), lit })
    }

    /// The page's files whose pictures have not been asked for.
    fn ask_page(&self, id: u32, loader: &Loader) {
        for (i, (e, picture)) in self.entries.iter().flatten().enumerate().skip(self.first).take(PAGE) {
            if picture.is_none() && matches!(e.kind, Kind::Image | Kind::Video | Kind::Document) {
                loader.ask(id, &e.path, What::Entry(i));
            }
        }
    }

    fn count(&self) -> String {
        match self.entries.as_ref().map_or(0, Vec::len) {
            1 => "1 item".into(),
            n if n > PAGE => format!("{}–{} of {n}", self.first + 1, (self.first + PAGE).min(n)),
            n => format!("{n} items"),
        }
    }

    fn view(&self, lit: bool, node_lit: [bool; 2], tile: Option<usize>) -> View {
        let page = self.page(tile);
        let full = self.expanded.then_some(self.full.as_ref()).flatten();
        View {
            kind: self.about.kind,
            label: self.about.label.clone(),
            name: self.about.name.clone(),
            size: if page.is_some() { self.count() } else { self.about.size.clone() },
            picture: full.or(self.small.as_ref()).cloned(),
            expanded: self.expanded && (self.small.is_some() || page.is_some()),
            page,
            lit,
            node_lit,
            node: self.body.real(),
        }
    }

    fn reshape(&mut self) {
        self.body.half = self.view(false, [false; 2], None).half_m();
    }
}

/// What a hand's laser meets among the objects.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pointed {
    pub distance: f32,
}

/// A pulse for a hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feel {
    Hover(usize),
    Click(usize),
}

pub struct Files {
    dnd: Option<Dnd>,
    events: mpsc::Receiver<Event>,
    /// The drag window exists.
    open: bool,
    objects: BTreeMap<u32, Object>,
    next: u32,
    pull: Option<Pull>,
    node: Option<NodeDrag>,
    /// The object whose move is about to be, or is, in our own drag.
    armed: Option<u32>,
    sent: Option<u32>,
    solo: Option<Solo>,
    /// The thumbstick has been held back since then.
    back: [Option<f64>; 2],
    now: f64,
    /// What a grip, and a press, of each hand would take.
    grip: [Option<u32>; 2],
    on_node: [Option<(u32, Action)>; 2],
    /// A file of an open folder: the folder and the place on its page.
    on_tile: [Option<(u32, usize)>; 2],
    /// Where the thumbstick was flicked to last.
    flicked: [(i8, i8); 2],
    eye: Vec3,
    /// The grip button of this hand is ours until it is released.
    gripping: [bool; 2],
    loader: Loader,
    look: Look,
    icons: Icons,
    feel: Vec<Feel>,
}

impl Files {
    /// `desktop`: there is a real desktop to drag from and to.
    pub fn new(icons: Icons, desktop: bool) -> Self {
        let (tx, events) = mpsc::channel();
        let dnd = desktop.then(|| Dnd::connect(move |e| drop(tx.send(e)))).and_then(|d| d.map_err(|e| log::warn!("[files] dragging files into VR is off: {e:#}")).ok());
        Self {
            dnd,
            events,
            open: false,
            objects: BTreeMap::new(),
            next: 1,
            pull: None,
            node: None,
            armed: None,
            sent: None,
            solo: None,
            back: [None; 2],
            now: 0.0,
            grip: [None; 2],
            on_node: [None; 2],
            on_tile: [None; 2],
            flicked: [(0, 0); 2],
            eye: Vec3::ZERO,
            gripping: [false; 2],
            loader: Loader::spawn(),
            look: Look::new(),
            icons,
            feel: Vec::new(),
        }
    }

    /// Drags can leave and enter windows.
    pub fn enabled(&self) -> bool {
        self.dnd.is_some() && self.open
    }

    /// The drag window is only there while the dashboard's monitor is.
    pub fn open(&mut self, on: bool) {
        if on != self.open
            && let Some(d) = &self.dnd
        {
            d.show(on);
            self.open = on;
        }
    }

    pub fn take_feel(&mut self) -> Vec<Feel> {
        std::mem::take(&mut self.feel)
    }

    // ---- desktop drags

    /// The laser of a hand that holds the button left the windows here.
    pub fn left_windows(&mut self, hand: usize, from: Vec3) {
        if self.node.is_none() && self.pull.as_ref().is_none_or(|p| p.hand != hand || p.released.is_some()) {
            self.end_pull(0.0);
            self.pull = Some(Pull { hand, tip: None, entered: None, from, object: None, released: None });
        }
        self.carry(hand, None);
    }

    /// The drag window comes up under a held button in a window, to see what it drags.
    /// False: a drag that is known already.
    pub fn peek(&mut self, hand: usize, at: Vec3) -> bool {
        if self.node.is_some() || self.pull.as_ref().is_some_and(|p| p.released.is_none()) {
            return false;
        }
        self.end_pull(0.0);
        self.pull = Some(Pull { hand, tip: Some(at), entered: None, from: at, object: None, released: None });
        true
    }

    /// What the peek has found by now, `waited` seconds after it began: `None` = wait on, else
    /// whether that was a drag.
    pub fn peeked(&mut self, waited: f64) -> Option<bool> {
        let found = match &self.pull {
            Some(p) if p.object.is_some() || p.entered == Some(false) => Some(true),
            Some(p) if waited < if p.entered.is_some() { PEEK_READ } else { PEEK } => None,
            Some(p) => Some(p.entered.is_some()),
            None => Some(false),
        };
        if found.is_some() && self.pull.as_ref().is_some_and(|p| p.object.is_none()) {
            self.pull = None;
        }
        found
    }

    /// The laser of a held button is at this point of the window (`None`: off it).
    pub fn carry(&mut self, hand: usize, at: Option<Vec3>) {
        let Some(p) = self.pull.as_mut().filter(|p| p.hand == hand && p.tip.is_some()) else { return };
        p.tip = at;
        if let Some(Body { state: State::Transient { tip, .. }, .. }) = p.object.and_then(|id| self.objects.get_mut(&id)).map(|o| &mut o.body) {
            *tip = at;
        }
    }

    /// The button is up, over a window or in the air.
    pub fn released(&mut self, now: f64, on_window: bool, hand: Option<Pose>) {
        if let Some(n) = self.node.take() {
            if self.solo.as_ref().is_some_and(|s| s.waits.is_none()) {
                self.solo = None;
            }
            // Should nobody tell how it ended, the files are watched all the same.
            if let Some(m) = self.objects.get_mut(&n.object).filter(|_| n.action == Action::Move).and_then(|o| o.moving.as_mut()) {
                m.ended(true, now);
            }
            if let Some(o) = n.out.and_then(|id| self.objects.get_mut(&id)) {
                if on_window { o.body.vanish(now) } else { o.body.settle(hand) }
            }
            if let Some(d) = &self.dnd {
                d.disarm();
            }
        } else if on_window {
            self.end_pull(now);
        } else if let Some(p) = &mut self.pull {
            p.released = Some(now);
        }
    }

    fn end_pull(&mut self, now: f64) {
        if let Some(o) = self.pull.take().and_then(|p| p.object).and_then(|id| self.objects.get_mut(&id)) {
            o.body.vanish(now);
        }
    }

    fn on_event(&mut self, e: Event, now: f64, hands: [Option<Pose>; 2], head: Option<Vec3>) {
        match e {
            Event::Offered(files) => {
                let Some(p) = &self.pull else { return };
                // Out, over a window and out again: still the same drag.
                if files.is_empty() || p.object.is_some() {
                    return;
                }
                let (hand, from, tip) = (p.hand, p.tip.unwrap_or(p.from), p.tip);
                let id = self.add(files, from, head, State::Transient { hand, tip }, now);
                self.pull.as_mut().unwrap().object = Some(id);
                self.feel.push(Feel::Hover(hand));
            }
            Event::Dropped(files) => {
                let Some(p) = self.pull.take() else { return };
                let id = match p.object {
                    _ if files.is_empty() => {
                        self.pull = Some(p);
                        return self.end_pull(now);
                    }
                    Some(id) => id,
                    // Let go before the app had said what it carries.
                    None => self.add(files, p.from, head, State::Resting, now),
                };
                if let Some(o) = self.objects.get_mut(&id) {
                    o.body.settle(hands[p.hand]);
                    log::info!("[files] object {id} is there: {:?}", o.about.kind);
                }
                self.feel.push(Feel::Click(p.hand));
            }
            Event::Started => self.sent = self.armed.take(),
            Event::Ended { dropped } => {
                if let Some(s) = self.solo.as_mut().filter(|s| s.waits.is_some()) {
                    s.waits = Some(f64::NEG_INFINITY);
                }
                let sent = self.sent.take();
                if let Some(m) = sent.and_then(|id| self.objects.get_mut(&id)).and_then(|o| o.moving.as_mut()) {
                    m.ended(dropped, now);
                }
                log::info!("[files] drag from an object ended: {}", match (dropped, sent) {
                    (false, _) => "not dropped",
                    (true, None) => "copied",
                    (true, Some(_)) => "to be moved",
                });
            }
            Event::Gone => {
                self.dnd = None;
                self.open = false;
                self.end_pull(now);
            }
            Event::Entered { files } => {
                if let Some(p) = &mut self.pull {
                    p.entered = Some(files);
                }
            }
            Event::Left => {}
        }
    }

    fn add(&mut self, files: Vec<PathBuf>, pos: Vec3, head: Option<Vec3>, state: State, now: f64) -> u32 {
        let id = self.next;
        self.next += 1;
        if self.objects.len() >= MAX_OBJECTS
            && let Some(o) = self.objects.values_mut().find(|o| o.body.holder().is_none() && o.body.real())
        {
            o.body.vanish(now);
        }
        let about = preview::about(&files);
        if let [one] = &files[..] {
            self.loader.ask(id, one, What::Small);
        }
        let rot = head.map_or(Quat::IDENTITY, |h| object::facing(pos, h));
        let mut o = Object { body: Body::new(pos, rot, Default::default(), state), about, files, small: None, full: None, expanded: false, entries: None, first: 0, drawn: None, moving: None };
        o.reshape();
        self.objects.insert(id, o);
        id
    }

    /// Files that apps have moved since the last frame.
    fn follow(&mut self, now: f64) {
        let mut news = Vec::new();
        for (id, o) in &mut self.objects {
            let Some(m) = &mut o.moving else { continue };
            news.extend(m.look(now).into_iter().map(|n| (*id, n)));
            if m.over(now) {
                o.moving = None;
            }
        }
        for (id, (from, to)) in news {
            let Some(to) = to else {
                // Copied to another drive and deleted here: nobody says where it is.
                if let Some(o) = self.objects.get_mut(&id) {
                    o.files.retain(|f| *f != from);
                    if o.files.is_empty() {
                        o.body.vanish(now);
                    } else {
                        o.about = preview::about(&o.files);
                    }
                }
                log::info!("[files] a file of object {id} moved out of sight");
                continue;
            };
            log::info!("[files] a file of object {id} moved, followed");
            // Others may stand for the same file, or one in the same folder.
            for (id, o) in &mut self.objects {
                let mut own = false;
                for f in &mut o.files {
                    if let Some(p) = follow::rebased(f, &from, &to) {
                        *f = p;
                        own = true;
                    }
                }
                if own {
                    o.about = preview::about(&o.files);
                }
                if o.entries.iter().flatten().any(|(e, _)| e.path.starts_with(&from)) {
                    self.loader.ask(*id, &o.files[0], What::List);
                }
            }
        }
    }

    // ---- hands

    fn bodies(objects: &BTreeMap<u32, Object>) -> impl Iterator<Item = (u32, &Body)> + Clone {
        objects.iter().map(|(id, o)| (*id, &o.body))
    }

    /// Once per frame, before the hands are asked about.
    pub fn frame(&mut self, now: f64, dt: f32, hands: [Option<Pose>; 2], head: Option<Vec3>, floor: Option<f32>) {
        self.now = now;
        while let Ok(e) = self.events.try_recv() {
            self.on_event(e, now, hands, head);
        }
        if self.pull.as_ref().and_then(|p| p.released).is_some_and(|t| now - t > DROP_WAIT) {
            self.end_pull(now);
        }
        self.follow(now);
        for (id, what, found) in self.loader.ready() {
            // The object may be gone by now.
            let Some(o) = self.objects.get_mut(&id) else { continue };
            match (what, found) {
                (_, Found::List(l)) => {
                    o.entries = Some(l.into_iter().map(|e| (e, None)).collect());
                    // It may have got shorter.
                    o.first = o.first.min(o.entries.as_ref().map_or(0, |e| e.len().saturating_sub(1) / PAGE * PAGE));
                    o.ask_page(id, &self.loader);
                }
                (What::Entry(i), Found::Picture { png, .. }) => {
                    if let Some(e) = o.entries.as_mut().and_then(|l| l.get_mut(i)).filter(|e| e.1.is_none()) {
                        e.1 = Some(self.icons.add_cover(png));
                    }
                }
                (what, Found::Picture { png, size }) => {
                    let picture = Some((self.icons.add_cover(png), size));
                    if what == What::Full { o.full = picture } else { o.small = picture }
                }
            }
            o.reshape();
        }
        self.eye = head.unwrap_or(self.eye);
        for o in self.objects.values_mut() {
            o.body.step(now, dt, hands, head, floor);
        }
        let icons = &self.icons;
        self.objects.retain(|_, o| {
            let gone = o.body.gone(now);
            if gone {
                let entries = o.entries.iter().flatten().filter_map(|e| e.1.as_ref());
                for id in o.small.iter().chain(&o.full).map(|p| &p.0).chain(entries) {
                    icons.drop_cover(id);
                }
            }
            !gone
        });
        if self.solo.as_ref().is_some_and(|s| !self.objects.get(&s.object).is_some_and(|o| o.body.real())) {
            self.solo = None;
        }
        (self.grip, self.on_node, self.on_tile) = ([None; 2], [None; 2], [None; 2]);
    }

    /// Finds what `hand` can take. `limit`: how far its laser goes without the objects. Returns
    /// where the laser meets one, if it does.
    pub fn point(&mut self, hand: usize, at: Pose, limit: f32) -> Option<Pointed> {
        let bodies = Self::bodies(&self.objects);
        // Without a desktop to drag to, a node is only for show.
        let node = if self.enabled() { object::node_target(bodies.clone(), hand, at, limit, self.eye) } else { None };
        self.on_node[hand] = node.map(|n| n.0);
        self.grip[hand] = object::grip_target(bodies.clone(), hand, at, limit);
        let met = node.map(|((id, _), d)| (id, d)).or_else(|| object::laser_target(bodies.filter(|b| b.1.holder() != Some(hand)), at, limit));
        // What a press would take from an open folder: the one that is touched, else the first one
        // the laser meets.
        if self.on_node[hand].is_none() && !self.holding(hand) {
            let id = self.grip[hand].or(met.map(|m| m.0));
            self.on_tile[hand] = id.and_then(|id| {
                let o = &self.objects[&id];
                Some((id, o.page(None)?.tile_at(o.body.spot(at, self.eye)?)?))
            });
        }
        met.map(|(_, distance)| Pointed { distance })
    }

    pub fn holding(&self, hand: usize) -> bool {
        self.objects.values().any(|o| o.body.holder() == Some(hand))
    }

    /// The hand has a drag that no button is held for.
    pub fn solo(&self, hand: usize) -> bool {
        self.solo.as_ref().is_some_and(|s| s.hand == hand)
    }

    /// And that drag is to go on. If not, it has to end without a drop.
    pub fn solo_runs(&self, hand: usize) -> bool {
        self.solo.as_ref().is_some_and(|s| s.hand == hand && s.waits.is_none())
    }

    /// The hand whose drag is to begin now.
    pub fn solo_due(&self, now: f64) -> Option<usize> {
        self.solo.as_ref().filter(|s| s.waits.is_some_and(|t| now - t > SOLO_SWITCH)).map(|s| s.hand)
    }

    /// Like [`Self::start_drag`].
    pub fn start_solo(&mut self) -> bool {
        let Some(s) = &mut self.solo else { return false };
        s.waits = None;
        let (hand, object, action) = (s.hand, s.object, s.action);
        let started = self.drag_node(hand, object, action);
        if !started {
            self.solo = None;
        }
        started
    }

    /// The hand holds, points at or drags from an object.
    pub fn engaged(&self, hand: usize) -> bool {
        self.solo(hand) || self.holding(hand) || self.grip[hand].is_some() || self.on_node[hand].is_some() || self.on_tile[hand].is_some() || self.node.as_ref().is_some_and(|n| n.hand == hand)
    }

    /// The grip button went down; true if it took an object.
    pub fn grip_down(&mut self, hand: usize, at: Option<Pose>) -> bool {
        let (Some(at), Some(id)) = (at, self.grip[hand]) else { return false };
        let Some(o) = self.objects.get_mut(&id) else { return false };
        o.body.grip(hand, at);
        self.gripping[hand] = true;
        self.feel.push(Feel::Click(hand));
        log::info!("[files] object {id} gripped");
        true
    }

    /// The grip button is ours: its other events are nobody else's.
    pub fn owns_grip(&self, hand: usize) -> bool {
        self.gripping[hand]
    }

    pub fn grip_up(&mut self, hand: usize) {
        self.gripping[hand] = false;
        for (id, o) in self.objects.iter_mut().filter(|(_, o)| o.body.holder() == Some(hand)) {
            o.body.release(Some(self.eye));
            log::info!("[files] object {id} {}", if o.body.state == State::Resting { "placed" } else { "thrown" });
        }
    }

    /// How far ahead of the hand it holds an object; `None` with an empty hand.
    pub fn held_ahead(&self, hand: usize) -> Option<f32> {
        self.objects.values().find(|o| o.body.holder() == Some(hand)).map(|o| o.body.ahead())
    }

    /// The thumbstick of a hand (x right, y forward). Holding an object, each flick forward or
    /// back moves it by a notch; left and right turn the pages of an open folder it holds or
    /// points at. Held back for longer, it starts a drag with this hand alone, and then chooses
    /// the node (right, left) or cancels (forward). True: the stick is ours.
    pub fn stick(&mut self, hand: usize, stick: (f32, f32)) -> bool {
        let axis = |v: f32, was: i8| match v {
            v if v.abs() >= FLICK[0] => v.signum() as i8,
            v if v.abs() < FLICK[1] => 0,
            _ => was,
        };
        let was = self.flicked[hand];
        let now = (axis(stick.0, was.0), axis(stick.1, was.1));
        self.flicked[hand] = now;
        if let Some(s) = self.solo.as_mut().filter(|s| s.hand == hand) {
            let want = match now.0 {
                1 => Action::Move,
                -1 => Action::Copy,
                _ => s.action,
            };
            if now.1 == 1 && was.1 != 1 {
                self.solo = None;
                self.feel.push(Feel::Click(hand));
                log::info!("[files] drag cancelled");
            } else if now.0 != was.0 && want != s.action {
                s.action = want;
                s.waits = s.waits.or(Some(self.now));
                self.feel.push(Feel::Click(hand));
            }
            return true;
        }
        let held = self.objects.iter().find(|(_, o)| o.body.holder() == Some(hand)).map(|(id, _)| *id);
        if held.is_none() || now.1 != -1 {
            // Let go of soon enough: a flick.
            if self.back[hand].take().is_some()
                && let Some(o) = held.and_then(|id| self.objects.get_mut(&id))
                && o.body.push(false)
            {
                self.feel.push(Feel::Click(hand));
            }
        } else if was.1 != -1 && stick.1.abs() >= stick.0.abs() {
            self.back[hand] = Some(self.now);
        } else if self.back[hand].is_some_and(|t| self.now - t >= SOLO_HOLD)
            && self.enabled()
            && self.solo.is_none()
            && let Some(object) = held
        {
            self.back[hand] = None;
            self.solo = Some(Solo { hand, object, action: Action::Copy, waits: Some(f64::NEG_INFINITY) });
            return true;
        }
        let Some(id) = held.or(self.on_tile[hand].map(|t| t.0)) else { return false };
        let Some(o) = self.objects.get_mut(&id) else { return false };
        // The stronger direction counts, so that a flick never does two things.
        if held.is_some() && now.1 != was.1 && now.1 == 1 && stick.1.abs() >= stick.0.abs() && o.body.push(true) {
            self.feel.push(Feel::Click(hand));
        }
        if now.0 != was.0 && now.0 != 0 && stick.0.abs() > stick.1.abs() && o.expanded {
            let last = o.entries.as_ref().map_or(0, |e| e.len().saturating_sub(1) / PAGE * PAGE);
            let first = if now.0 > 0 { (o.first + PAGE).min(last) } else { o.first.saturating_sub(PAGE) };
            if first != o.first {
                o.first = first;
                o.reshape();
                o.ask_page(id, &self.loader);
                self.feel.push(Feel::Click(hand));
            }
        }
        held.is_some()
    }

    /// A or X on the hand that holds an object: the full picture or the files of a folder, or
    /// the object again.
    pub fn toggle_picture(&mut self, hand: usize) {
        let Some((id, o)) = self.objects.iter_mut().find(|(_, o)| o.body.holder() == Some(hand)) else { return };
        let folder = o.about.kind == Kind::Folder && o.files.len() == 1;
        if o.small.is_none() && !folder {
            return;
        }
        o.expanded = !o.expanded;
        if o.expanded && folder {
            // Read again each time: the folder may have changed. The old list stays until then.
            self.loader.ask(*id, &o.files[0], What::List);
        } else if o.expanded && o.full.is_none() {
            // The small one is enlarged until the full one is there.
            self.loader.ask(*id, &o.files[0], What::Full);
        }
        o.reshape();
        log::info!("[files] object {id} {}", if o.expanded { "expanded" } else { "compact" });
        self.feel.push(Feel::Click(hand));
    }

    /// The trigger went down on a node, or on a file in an open folder: the next press on the
    /// drag window drags its files.
    pub fn start_drag(&mut self, hand: usize, now: f64) -> bool {
        if let Some((id, tile)) = self.on_tile[hand] {
            return self.take_out(hand, id, tile, now);
        }
        self.on_node[hand].is_some_and(|(id, action)| self.drag_node(hand, id, action))
    }

    fn drag_node(&mut self, hand: usize, id: u32, action: Action) -> bool {
        let Some(o) = self.objects.get_mut(&id) else { return false };
        let Some(d) = self.dnd.as_ref().filter(|_| self.open) else { return false };
        self.armed = None;
        if action == Action::Move {
            o.moving = Some(follow::Move::begin(&o.files));
            self.armed = Some(id);
        }
        d.arm(o.files.clone(), action);
        self.end_pull(0.0);
        self.node = Some(NodeDrag { hand, object: id, action, out: None });
        self.feel.push(Feel::Click(hand));
        log::info!("[files] dragging from object {id}{}", if action == Action::Move { ", to move" } else { "" });
        true
    }

    fn take_out(&mut self, hand: usize, id: u32, tile: usize, now: f64) -> bool {
        let Some(o) = self.objects.get(&id) else { return false };
        let Some((entry, _)) = o.entries.as_ref().and_then(|e| e.get(o.first + tile)) else { return false };
        let files = vec![entry.path.clone()];
        let from = o.body.pos + o.page(None).map_or(Vec3::ZERO, |p| o.body.shown_rot(self.eye) * p.center(tile).extend(0.02));
        if let Some(d) = self.dnd.as_ref().filter(|_| self.open) {
            d.arm(files.clone(), Action::Copy);
        }
        self.armed = None;
        self.end_pull(0.0);
        let out = self.add(files, from, Some(self.eye), State::Transient { hand, tip: None }, now);
        self.node = Some(NodeDrag { hand, object: id, action: Action::Copy, out: Some(out) });
        self.feel.push(Feel::Click(hand));
        log::info!("[files] object {out} taken out of folder {id}");
        true
    }

    /// Where the wire of a hand's node drag starts, and what the drag is for.
    pub fn wire(&self, hand: usize) -> Option<(Vec3, Action)> {
        // Also while one drag takes over from the other.
        let solo = self.solo.as_ref().filter(|s| s.hand == hand).map(|s| (s.object, s.action));
        let (id, action) = solo.or_else(|| self.node.as_ref().filter(|n| n.hand == hand && n.out.is_none()).map(|n| (n.object, n.action)))?;
        Some((self.objects.get(&id)?.body.node(action, self.eye), action))
    }

    /// The dashboard was hidden or lost the controllers: nothing stays in a hand.
    pub fn let_go(&mut self, now: f64) {
        for hand in 0..2 {
            self.gripping[hand] = false;
        }
        (self.solo, self.back) = (None, [None; 2]);
        for o in self.objects.values_mut().filter(|o| o.body.holder().is_some()) {
            o.body.state = State::Resting;
        }
        self.released(now, true, None);
    }

    /// Centre of a file on the page of the `n`th object, if it is an open folder (`emberctl aim`).
    pub fn aim_tile(&self, n: usize, tile: usize) -> Option<Vec3> {
        let o = self.objects.values().filter(|o| o.body.real()).nth(n)?;
        let page = o.page(None).filter(|p| tile < p.tiles.len())?;
        Some(o.body.pos + o.body.shown_rot(self.eye) * page.center(tile).extend(0.0))
    }

    /// A node of the `n`th object, or its centre (`emberctl aim`).
    pub fn aim_point(&self, n: usize, node: Option<Action>) -> Option<Vec3> {
        self.objects.values().filter(|o| o.body.real()).nth(n).map(|o| node.map_or(o.body.pos, |a| o.body.node(a, self.eye)))
    }

    // ---- drawing

    /// Brings the panels in line with the objects. Returns the opacity of each panel that is
    /// not opaque.
    pub fn sync(&mut self, retained: &mut Retained, eye: Vec3, now: f64) -> HashMap<PanelId, f32> {
        let mut out = Output::default();
        let mut opacity = HashMap::new();
        // The node that a drag comes from, or soon will.
        let source = |id: u32, o: &Object, a: Action| {
            if let Some(s) = self.solo.as_ref().filter(|s| s.object == id) {
                return s.action == a;
            }
            let hint = o.body.holder().and_then(|h| self.back[h]).is_some_and(|t| self.now - t >= SOLO_HINT);
            self.node.as_ref().is_some_and(|n| n.object == id && n.action == a && n.out.is_none()) || a == Action::Copy && hint && self.dnd.is_some() && self.open
        };
        let sources: Vec<[bool; 2]> = self.objects.iter().map(|(id, o)| [Action::Copy, Action::Move].map(|a| source(*id, o, a))).collect();
        for ((&id, o), from) in self.objects.iter_mut().zip(sources) {
            let node_lit = [(Action::Copy, from[0]), (Action::Move, from[1])].map(|(a, from)| from || self.on_node.contains(&Some((id, a))));
            let view = o.view(self.grip.contains(&Some(id)), node_lit, self.on_tile.iter().flatten().find(|t| t.0 == id).map(|t| t.1));
            let fresh = (o.drawn.as_ref() != Some(&view)).then(|| self.look.sheets(&view));
            let alpha = o.body.presence(now) * if matches!(o.body.state, State::Transient { .. }) { TRANSIENT_OPACITY } else { 1.0 };
            let rot = o.body.shown_rot(eye);
            // The full picture is a thin plate.
            let gap = if view.expanded { 0.4 } else { GAP_EM } * EM;
            let mut lists: [Option<DisplayList>; SHEETS as usize] = fresh.map_or([const { None }; 3], |l| l.map(Some));
            for k in 0..SHEETS {
                let panel = PanelId(id * SHEETS + k);
                if alpha < 1.0 {
                    opacity.insert(panel, alpha);
                }
                let placement = Placement::Stage(proto_pose(o.body.pos + rot * Vec3::Z * (k as f32 - 1.0) * gap, rot));
                out.panels.push(match lists[k as usize].take() {
                    Some(display) => PanelUpdate::Set { id: panel, desc: PanelDesc { width_m: look::width_m(&display), placement, display, interactive: false, accepts: Vec::new() } },
                    None => PanelUpdate::Place { id: panel, placement },
                });
            }
            o.drawn = Some(view);
        }
        let shown: Vec<PanelId> = retained.panels.keys().filter(|k| k.0 == MODULE).map(|k| k.1).collect();
        out.panels.extend(shown.into_iter().filter(|p| !self.objects.contains_key(&(p.0 / SHEETS))).map(|id| PanelUpdate::Remove { id }));
        for problem in retained.apply(MODULE, false, out).1 {
            log::error!("[files] {problem}");
        }
        opacity
    }
}

/// The layers of one object belong together: they are sorted as one, back sheet first.
pub fn family(panel: PanelId) -> u64 {
    // Windows' families are odd.
    u64::from(panel.0 / SHEETS) * 2 + 2
}

#[cfg(test)]
mod tests {
    use super::*;

    const HAND: Pose = (Vec3::new(0.2, 1.2, -0.3), Quat::IDENTITY);
    const HEAD: Option<Vec3> = Some(Vec3::new(0.0, 1.6, 0.0));

    struct Rig {
        files: Files,
        tx: mpsc::Sender<Event>,
        now: f64,
    }

    impl Rig {
        fn new() -> Self {
            let mut files = Files::new(Icons::default(), false);
            let (tx, rx) = mpsc::channel();
            files.events = rx;
            Self { files, tx, now: 1.0 }
        }

        fn run(&mut self, events: &[Event], frames: usize) {
            events.iter().for_each(|e| self.tx.send(e.clone()).unwrap());
            for _ in 0..frames {
                self.now += 1.0 / 90.0;
                self.files.frame(self.now, 1.0 / 90.0, [None, Some(HAND)], HEAD, None);
            }
        }

        fn states(&self) -> Vec<State> {
            self.files.objects.values().map(|o| o.body.state).collect()
        }

        /// One real object at the hand.
        fn with_object() -> Self {
            let mut r = Self::new();
            r.files.left_windows(1, Vec3::new(0.0, 1.5, -1.5));
            r.run(&[Event::Offered(file())], 60);
            r.files.released(r.now, false, Some(HAND));
            r.run(&[Event::Dropped(file())], 90);
            assert_eq!(r.states(), [State::Resting]);
            r
        }
    }

    fn file() -> Vec<PathBuf> {
        vec!["/nowhere/a.png".into()]
    }

    #[test]
    fn let_go_in_the_air_it_becomes_real_at_the_hand() {
        let mut r = Rig::new();
        r.files.left_windows(1, Vec3::new(0.0, 1.5, -1.5));
        r.run(&[Event::Entered { files: true }, Event::Offered(file())], 60);
        assert_eq!(r.states(), [State::Transient { hand: 1, tip: None }]);
        r.files.released(r.now, false, Some(HAND));
        r.run(&[Event::Dropped(file())], 90);
        assert_eq!(r.states(), [State::Resting]);
        assert!(r.files.objects[&1].body.pos.distance(HAND.0) < 0.25);
    }

    #[test]
    fn a_drop_in_another_window_leaves_nothing() {
        let mut r = Rig::new();
        r.files.left_windows(1, Vec3::ZERO);
        r.run(&[Event::Offered(file()), Event::Left], 5);
        // Out again between two windows: no second object.
        r.files.left_windows(1, Vec3::ZERO);
        r.run(&[Event::Offered(file()), Event::Left], 5);
        assert_eq!(r.states().len(), 1);
        r.files.released(r.now, true, Some(HAND));
        r.run(&[], 60);
        assert_eq!(r.states(), []);
    }

    #[test]
    fn a_quick_release_a_slow_app_and_a_drag_without_files() {
        let mut r = Rig::new();
        r.files.left_windows(1, Vec3::ZERO);
        r.files.released(r.now, false, Some(HAND));
        r.run(&[Event::Dropped(file())], 120);
        assert_eq!(r.states(), [State::Resting], "dropped before the list was read");

        let mut r = Rig::new();
        r.files.left_windows(1, Vec3::ZERO);
        r.run(&[Event::Offered(file())], 1);
        r.files.released(r.now, false, Some(HAND));
        r.run(&[], 90 * 5);
        assert_eq!(r.states(), [], "the app never handed it over");

        let mut r = Rig::new();
        r.files.left_windows(1, Vec3::ZERO);
        r.files.released(r.now, false, Some(HAND));
        r.run(&[Event::Entered { files: false }, Event::Dropped(vec![])], 1);
        assert_eq!(r.states(), []);
        r.run(&[Event::Dropped(file())], 1);
        assert_eq!(r.states(), [], "nobody was dragging");
    }

    #[test]
    fn grip_place_and_the_buttons_that_belong_to_it() {
        let mut r = Rig::with_object();
        assert!(!r.files.grip_down(1, Some(HAND)), "nothing pointed at yet");
        let on_it = (r.files.objects[&1].body.pos, Quat::IDENTITY);
        r.files.point(1, on_it, 5.0);
        assert!(r.files.engaged(1) && r.files.grip_down(1, Some(on_it)));
        assert!(r.files.holding(1) && r.files.owns_grip(1) && !r.files.holding(0));
        r.files.toggle_picture(1);
        assert!(!r.files.objects[&1].expanded, "it has no picture");
        r.files.grip_up(1);
        assert_eq!(r.states(), [State::Resting]);
        assert!(!r.files.owns_grip(1));
    }

    #[test]
    fn a_drag_shows_at_the_laser_until_it_leaves_the_window() {
        let mut r = Rig::new();
        let at = Vec3::new(0.0, 1.2, -1.3);
        assert!(r.files.peek(1, at));
        assert_eq!(r.files.peeked(0.05), None);
        r.run(&[Event::Entered { files: true }], 1);
        assert_eq!(r.files.peeked(0.2), None, "the files are on their way");
        r.run(&[Event::Offered(file()), Event::Left], 1);
        assert_eq!(r.files.peeked(0.3), Some(true));
        assert!(!r.files.peek(1, at), "once is enough");
        let to = at + Vec3::X * 0.3;
        r.files.carry(1, Some(to));
        r.run(&[], 60);
        let near = |r: &Rig, p: Vec3| r.files.objects[&1].body.pos.distance(p) < 0.25;
        assert!(near(&r, to));
        r.files.left_windows(1, to);
        r.run(&[], 90);
        assert!(near(&r, HAND.0) && r.states() == [State::Transient { hand: 1, tip: None }]);
        r.files.carry(1, Some(to));
        r.files.released(r.now, true, Some(HAND));
        r.run(&[], 60);
        assert!(r.states().is_empty());

        // A text selection, or a drag of something else.
        assert!(r.files.peek(1, at));
        assert_eq!(r.files.peeked(0.2), Some(false));
        assert!(r.files.peek(1, at));
        r.run(&[Event::Entered { files: false }], 1);
        assert_eq!(r.files.peeked(0.01), Some(true));
        assert!(r.files.pull.is_none());
    }

    #[test]
    fn flicks_of_the_stick_move_it_one_notch_each() {
        let mut r = Rig::with_object();
        assert!(!r.files.stick(1, (0.0, 1.0)), "an empty hand: the stick scrolls");
        r.files.stick(1, (0.0, 0.0));
        r.files.point(1, HAND, 5.0);
        r.files.grip[1] = Some(1);
        assert!(r.files.grip_down(1, Some(HAND)));
        let before = r.files.held_ahead(1).unwrap();
        for y in [0.4, 0.9, 1.0, 0.5, 0.9, 0.1, 0.8] {
            assert!(r.files.stick(1, (0.1, y)));
        }
        r.run(&[], 60);
        let way = r.files.held_ahead(1).unwrap() - before;
        assert!((way - 2.0 * object::NOTCH).abs() < 1e-3, "two flicks: {way}");
        // Back only counts once the stick is let go of, as it may be held for a drag.
        r.files.stick(1, (0.0, 0.0));
        r.files.stick(1, (0.0, -1.0));
        r.run(&[], 10);
        assert!((r.files.held_ahead(1).unwrap() - before - way).abs() < 1e-3);
        r.files.stick(1, (0.0, 0.0));
        r.run(&[], 60);
        assert!((r.files.held_ahead(1).unwrap() - before - object::NOTCH).abs() < 1e-3);
    }

    #[test]
    fn one_hand_chooses_the_node_with_the_stick() {
        let mut r = Rig::with_object();
        r.files.grip[1] = Some(1);
        assert!(r.files.grip_down(1, Some(HAND)));
        let solo = |action, waits| Some(Solo { hand: 1, object: 1, action, waits });
        r.files.solo = solo(Action::Copy, None);
        r.files.node = Some(NodeDrag { hand: 1, object: 1, action: Action::Copy, out: None });
        // The stick is on its way from the hold over the corner to the right.
        r.files.flicked[1] = (0, -1);
        for s in [(0.3, -0.9), (0.7, -0.7), (0.9, 0.1), (0.0, 0.0)] {
            assert!(r.files.stick(1, s));
        }
        assert!(r.files.solo(1) && !r.files.solo_runs(1), "the copy ends first");
        assert_eq!(r.files.wire(1).unwrap().1, Action::Move);
        assert_eq!(r.files.solo_due(r.now), None);
        r.files.released(r.now, false, None);
        r.run(&[Event::Ended { dropped: false }], 1);
        assert_eq!(r.files.solo_due(r.now), Some(1));

        // The object may be put down meanwhile, and a click drops.
        r.files.solo = solo(Action::Move, None);
        r.files.node = Some(NodeDrag { hand: 1, object: 1, action: Action::Move, out: None });
        r.files.grip_up(1);
        r.run(&[], 5);
        assert!(r.files.solo_runs(1) && !r.files.holding(1) && r.files.wire(1).is_some());
        r.files.released(r.now, true, None);
        assert!(!r.files.solo(1) && r.files.wire(1).is_none());

        r.files.solo = solo(Action::Copy, None);
        assert!(r.files.stick(1, (0.0, 1.0)), "forward cancels");
        assert!(!r.files.solo(1));
        r.files.solo = solo(Action::Copy, None);
        r.files.objects.get_mut(&1).unwrap().body.vanish(r.now);
        r.run(&[], 1);
        assert!(!r.files.solo(1), "nothing left to drag");
    }

    #[test]
    fn a_folder_opens_and_its_files_come_out() {
        let dir = std::env::temp_dir().join(format!("ember-folder-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..PAGE + 2 {
            std::fs::write(dir.join(format!("{i:03}.txt")), "").unwrap();
        }
        let mut r = Rig::new();
        r.files.left_windows(1, Vec3::ZERO);
        r.files.released(r.now, false, Some(HAND));
        r.run(&[Event::Dropped(vec![dir.clone()])], 120);
        r.files.grip[1] = Some(1);
        assert!(r.files.grip_down(1, Some(HAND)));
        r.files.toggle_picture(1);
        for _ in 0..200 {
            r.run(&[], 1);
            if r.files.objects[&1].entries.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        std::fs::remove_dir_all(&dir).unwrap();
        r.files.stick(1, (1.0, 0.0));
        assert_eq!((r.files.objects[&1].first, r.files.objects[&1].count()), (PAGE, format!("{}–{} of {}", PAGE + 1, PAGE + 2, PAGE + 2)));

        // The other hand takes the second file of the page out.
        let tile = r.files.aim_tile(0, 1).unwrap();
        let from = Vec3::new(-0.3, 1.3, 0.2);
        let other = (from, Quat::from_rotation_arc(Vec3::NEG_Z, (tile - from).normalize()));
        assert!(r.files.point(0, other, 9.0).is_some());
        assert_eq!(r.files.on_tile[0], Some((1, 1)));
        assert!(r.files.start_drag(0, r.now) && r.files.wire(0).is_none());
        assert_eq!(r.files.objects[&2].files, [dir.join(format!("{:03}.txt", PAGE + 1))]);
        assert_eq!(r.files.objects[&2].body.state, State::Transient { hand: 0, tip: None });
        r.files.released(r.now, false, Some((Vec3::new(-1.0, 1.0, 0.5), Quat::IDENTITY)));
        r.run(&[], 90);
        assert_eq!(r.files.objects[&2].body.state, State::Resting);
        assert!(r.files.holding(1), "the folder stays in its hand");

        // Over a window it was a copy into that window.
        r.files.point(0, other, 9.0);
        assert!(r.files.start_drag(0, r.now));
        r.files.released(r.now, true, Some(HAND));
        r.run(&[], 60);
        assert_eq!(r.files.objects.len(), 2);
    }

    #[test]
    fn a_moved_file_is_followed_and_one_out_of_sight_is_gone() {
        let dir = std::env::temp_dir().join(format!("ember-move-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("to")).unwrap();
        let (a, b) = (dir.join("a.txt"), dir.join("to/b.txt"));
        std::fs::write(&a, "x").unwrap();
        let mut r = Rig::with_object();
        let now = r.now;
        let asked = |r: &mut Rig, f: &PathBuf| {
            let o = r.files.objects.get_mut(&1).unwrap();
            o.files = vec![f.clone()];
            o.moving = Some(follow::Move::begin(&o.files));
            r.files.sent = Some(1);
        };
        // The same file, and the folder it is in.
        let folder = r.files.add(vec![dir.clone()], Vec3::ZERO, HEAD, State::Resting, now);
        let twin = r.files.add(vec![a.clone()], Vec3::ZERO, HEAD, State::Resting, now);
        asked(&mut r, &a);
        r.run(&[Event::Ended { dropped: true }], 90 * 30);
        assert_eq!(r.files.objects[&1].files, [a.clone()], "the app takes its time");
        std::fs::rename(&a, &b).unwrap();
        let pos = r.files.objects[&1].body.pos;
        r.run(&[], 30);
        for id in [1, twin] {
            assert_eq!((&r.files.objects[&id].files[..], &r.files.objects[&id].about.name[..]), (&[b.clone()][..], "b.txt"));
        }
        assert_eq!((r.files.objects[&1].body.pos, r.files.objects[&1].body.state), (pos, State::Resting), "it stays where it is");
        assert!(r.files.objects[&1].moving.is_none() && r.files.objects[&folder].files == [dir.clone()]);

        asked(&mut r, &b);
        r.run(&[Event::Ended { dropped: true }], 30);
        std::fs::remove_dir_all(&dir).unwrap();
        r.run(&[], 90);
        assert!(!r.files.objects.contains_key(&1));
    }

    #[test]
    fn panels_follow_the_objects_and_are_drawn_again_only_when_they_change() {
        let mut r = Rig::with_object();
        let mut retained = Retained::default();
        let eye = HEAD.unwrap();
        assert!(r.files.sync(&mut retained, eye, r.now).is_empty(), "opaque");
        let revisions = |t: &Retained| t.panels.values().map(|p| p.revision).collect::<Vec<_>>();
        let before = revisions(&retained);
        assert_eq!(before.len(), 3);
        r.files.objects.get_mut(&1).unwrap().body.pos.x += 0.1;
        r.files.sync(&mut retained, eye, r.now);
        assert_eq!(revisions(&retained), before, "only moved");
        r.files.objects.get_mut(&1).unwrap().body.vanish(r.now);
        r.run(&[], 5);
        assert_eq!(r.files.sync(&mut retained, eye, r.now).len(), 3);
        r.run(&[], 60);
        r.files.sync(&mut retained, eye, r.now);
        assert!(retained.panels.is_empty());
    }

    #[test]
    fn many_objects_push_out_the_oldest() {
        let mut r = Rig::new();
        for _ in 0..MAX_OBJECTS + 3 {
            r.files.left_windows(1, Vec3::ZERO);
            r.files.released(r.now, false, Some(HAND));
            r.run(&[Event::Dropped(file())], 60);
        }
        assert_eq!(r.files.objects.len(), MAX_OBJECTS);
        assert_eq!(*r.files.objects.keys().next().unwrap(), 4);
    }
}
