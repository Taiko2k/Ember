//! Files taken out of desktop windows into VR, as objects to hold, place, throw and drag into
//! other windows from their node.
//!
//! The drags themselves are the desktop's own: [`halcyon_dnd`] has a window that the bridge raises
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
//! A folder opens like a picture expands, into a frame that scrolls. A press on a file in it takes
//! that file out: it is dragged like from a node, and let go in the air it is an object of its own.
//! A grip puts an object for it in the hand.
//!
//! An audio or video file expands into a player ([`player`], [`playing`]).
//!
//! There are also things that are no files yet ([`Stuff`]): a folder and a text that are only in
//! memory until they are put somewhere, and gizmos ([`gizmo`], [`gizmos`]). They come out of the
//! drawer below the launcher. Nothing here waits for a disk, the bus or a program: threads do
//! ([`desk`], [`temp`], [`target`], [`follow`], [`actions`], [`preview`]).
//!
//! The file manager page of the dashboard is one more place that files come out of and go into
//! ([`browser`]).
//!
//! An object only stands for its file. What changes files is its menu ([`menu`], [`actions`]), and
//! that knows the trash, but no way to delete. Objects last until Halcyon quits. What files they are
//! is never logged.

mod actions;
pub mod browser;
mod convert;
mod crop;
mod desk;
mod drag;
mod errands;
#[cfg(any(test, feature = "test-gizmo"))]
mod fake;
mod folder;
mod follow;
pub mod gizmo;
mod gizmos;
mod hands;
pub mod gun;
mod handoff;
mod hints;
mod legend;
pub mod look;
mod make;
mod menu;
pub mod name;
pub mod object;
pub mod player;
mod playing;
mod printer;
mod scaffolds;
pub mod preview;
mod shown;
mod spacing;
mod target;
// Not in use yet. Remove the attribute with the first use.
#[cfg_attr(not(test), expect(dead_code))]
pub mod text;
mod temp;
#[cfg(test)]
mod together;
mod wire;

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use halcyon_dnd::{Action, Dnd, Event};
use halcyon_proto::display::DisplayList;
use halcyon_proto::{ModuleId, Output, PanelDesc, PanelId, PanelUpdate, Placement};
use glam::{Quat, Vec2, Vec3};

use crate::gfx::icons::Icons;
use crate::modules::retained::Retained;
use crate::xr::math::proto_pose;
use actions::{Actions, Job};
use desk::{After, Desk, Did};
use drag::{Load, NodeDrag, Quest};
use gizmo::{Gizmo, Maker};
use gizmos::Meet;
use folder::{Folder, Picture};
use look::{Dots, Face, Glow, Kind, Look, Mark, Page, Side, Stack, View};
use menu::{Chosen, Item, Key, Menu, Outcome, Source};
use name::{TextBox, Typed};
pub use handoff::Surface;
pub use printer::meshes;
pub use object::Node;
use object::{Body, DOTS_RADIUS_EM, EM, GAP_EM, Round, State};
use preview::{About, Entry, Found, Listing, Loader, What};
use temp::Temp;

/// Next after the window controls' id.
pub const MODULE: ModuleId = ModuleId(u32::MAX - 3);
/// Panels of an object: its sheets, up to two beside it (menu, second panel), the stack above a
/// gizmo, and the controls of a player.
const SHEETS: u32 = 3;
const STACK: u32 = SHEETS + 2;
const STRIP: u32 = STACK + 1;
/// The flag of a printer.
const NUMBER: u32 = STRIP + 1;
const PANELS: u32 = NUMBER + 1;
/// In place of the number of an editor: what is said is for a gizmo.
const SPOKEN: u64 = u64::MAX;
/// The reason beside a wire that is refused: no object has the number 0.
const TAG: PanelId = PanelId(0);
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

/// The sheets of an open folder and of a full picture are closer together, em.
const FOLDER_GAP_EM: f32 = 0.75;
const THIN_GAP_EM: f32 = 0.4;

/// The thumbstick held up or down in the menu goes on after this time, and then this often, s.
const REPEAT: [f64; 2] = [0.45, 0.13];
/// A menu fades in, s.
const FADE: f64 = 0.12;
/// How long a context menu stays open without input.
const MENU_IDLE: f64 = 8.0;
/// The box for a new folder's name is so far below the middle of the button, m.
const BELOW_BUTTON: f32 = 0.035;
/// The menu of a file in the file manager closes once the laser is this much further from it than it
/// has been, m, for this long, s. On the way to the menu it only comes closer.
const MENU_AWAY: f32 = 0.05;
const MENU_AWAY_S: f64 = 0.15;
/// The trigger held this long on a folder, or a file of the page, without a drag opens its menu, s.
const FOLDER_HOLD: f64 = 0.5;
/// How long a note beside an object stays: that something is on its way, or that it failed, s.
const NOTE_S: f64 = 2.5;
const PROBLEM_S: f64 = 8.0;
/// For each letter of what went wrong.
const READ_S: f64 = 0.07;
/// Old temporary files are looked for this often, s.
const TIDY_S: f64 = 6.0 * 60.0 * 60.0;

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
    released: Option<(f64, Option<Pose>)>,
    folder: Option<(u32, Action)>,
    /// It is over our own window, since then.
    here: Option<f64>,
    /// A flick back wants it in the hand, since then; and our window has been asked for.
    wanted: Option<f64>,
    catching: bool,
}

impl Pull {
    fn new(hand: usize, tip: Option<Vec3>, from: Vec3) -> Self {
        Self { hand, tip, entered: None, from, object: None, released: None, folder: None, here: None, wanted: None, catching: false }
    }
}

/// A press on a file of an open folder that moves this far is no click any more, m.
const TILE_DRAG: f32 = 0.036;

/// A drag from a node by the hand that holds the object, or held it: no button is down for it.
struct TileDrag {
    hand: usize,
    folder: u32,
    entry: Entry,
    origin: Vec2,
    start: Vec2,
    at: Vec2,
    moved: bool,
    since: f64,
}

struct Solo {
    hand: usize,
    object: u32,
    node: Node,
    /// Not begun yet, since then. An app is told at the start whether it is a copy or a move, so
    /// the other choice takes a new drag, after the end of the one before.
    waits: Option<f64>,
}

/// A line beside an object.
struct Note {
    text: String,
    bad: bool,
    since: f64,
    until: f64,
}

/// What of the menu a hand points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// The three-dot button.
    Dots,
    /// The settings button of a gizmo.
    Settings,
    Item(usize),
    /// In the second panel.
    Answer(usize),
    /// On a gizmo itself.
    Button(usize),
    /// The frame of the crop gizmo.
    Crop(crop::Handle),
    FolderUp,
    Save,
    /// The button of a machine, and the count of its queue.
    Print,
    Queue,
    /// Of a player.
    Player(look::player::Button),
    /// The button of a bar in the stack above a gizmo.
    Bar(u64),
    /// Between those.
    Blank,
}

/// What a press does with an object that is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeldPress {
    /// In its menu.
    Select,
    Write,
    Run,
    /// Opens or closes it: see [`Files::toggle_picture`].
    Toggle,
}

/// What an object is.
enum Stuff {
    /// Of files on the disk.
    Files,
    /// A folder that is only in memory, and what goes into it when it is written.
    Folder(Vec<Entry>),
    /// The same for a text.
    Text(TextBox),
    Gizmo(Box<Gizmo>),
}

struct Object {
    stuff: Stuff,
    /// None for all but [`Stuff::Files`].
    files: Vec<PathBuf>,
    /// The name of something that has none on the disk, if the user gave it one.
    given: Option<String>,
    body: Body,
    about: About,
    /// What it was made from, such as a prompt. It stands above it.
    caption: Option<String>,
    /// Image id and size, px.
    small: Option<(String, (u32, u32))>,
    full: Option<(String, (u32, u32))>,
    expanded: bool,
    /// The files of a folder, once they are read.
    folder: Option<Folder>,
    /// The ones in view when pictures were last asked for.
    asked: Option<Range<usize>>,
    /// The hand that scrolls.
    scroller: usize,
    /// Taken out of this folder, where it was this file.
    source: Option<(u32, PathBuf)>,
    /// A file represented only by its menu while it remains inside a folder.
    menu_proxy: bool,
    /// The hand that threw it or sent it to the trash, for when it goes.
    sent_by: Option<usize>,
    editor: Option<TextBox>,
    text_origin: Option<text::disk::Origin>,
    saved_text: String,
    text_writable: bool,
    saving_text: bool,
    dirty_text: bool,
    loading_text: Option<u64>,
    note: Option<Note>,
    /// Its files are on their way to the trash, or to another name.
    busy: bool,
    /// What its panels show now.
    drawn: Option<View>,
    beside: [Option<Side>; 2],
    stack: Option<Stack>,
    /// The flag as it was last drawn.
    flag: Option<printer::Flag>,
    /// What is written on a machine now.
    deck: Option<look::deck::Deck>,
    /// The machine that has shot it out, and its cards that this is one of, until a hand takes it.
    dealt: Option<(u32, u32)>,
    /// Another one lies over it, so its words are not shown.
    covered: bool,
    /// Its kind as the disk has it.
    asked_kind: Option<Kind>,
    /// Its files go somewhere without the folder.
    only_files: bool,
    /// The files that were moved out of it last: from where, to where.
    moved: Vec<(PathBuf, PathBuf)>,
    /// An app was asked to move its files.
    moving: Option<follow::Move>,
    /// It is open and plays, or can.
    show: Option<Box<player::Show>>,
    /// Its controls as they are drawn now.
    strip: Option<look::player::Strip>,
}

impl Object {
    /// What its nodes do with it, or what one of them does.
    fn places(&self, moved: Option<bool>) -> String {
        let (files, count) = self.counted();
        let what = if self.only_files { format!("{files}, without the folder") } else if count { format!("the folder with {files}") } else { "the folder".into() };
        match moved {
            Some(true) => format!("Moves {what}"),
            Some(false) => format!("Copies {what}"),
            None => format!("Copy and Move take {what}"),
        }
    }

    /// The same for the node of what is in it.
    fn places_contents(&self) -> String {
        "Moves the contents of this folder".into()
    }

    /// "3 files", and whether that is known.
    fn counted(&self) -> (String, bool) {
        let count = match &self.stuff {
            Stuff::Folder(f) => Some(f.len()),
            _ => self.folder.as_ref().map(|f| f.total),
        };
        let files = match count {
            Some(1) => "1 file".into(),
            Some(n) => format!("{n} files"),
            None => "the files".into(),
        };
        (files, count.is_some())
    }

    /// It is a folder that is open and read.
    fn open_folder(&self) -> Option<&Folder> {
        self.folder.as_ref().filter(|_| self.expanded)
    }

    fn page(&self, lit: Option<usize>, held: &[&Path]) -> Option<Page> {
        let mut page = Page::new(&self.about.name, self.open_folder()?, lit, |p| held.contains(&p));
        page.up = self.parent_folder().is_some();
        Some(page)
    }

    fn has_settings(&self) -> bool {
        matches!(&self.stuff, Stuff::Gizmo(g) if !g.settings().is_empty())
    }

    fn parent_folder(&self) -> Option<&Path> {
        let [folder] = self.files.as_slice() else { return None };
        folder.parent().filter(|p| p.has_root())
    }

    fn face(&self, now: f64, glow: &dyn Fn(Node) -> Glow, lit: Option<usize>) -> Option<Face> {
        let Stuff::Gizmo(g) = &self.stuff else { return None };
        // A gun has another one.
        if g.gun.is_some() || g.machine.is_some() {
            return None;
        }
        Some(Face::new(g, now, glow, lit))
    }

    /// The upper end of what is above it, from its middle, m.
    fn top(&self) -> f32 {
        let sheet = self.body.half.y + printer::rise(self);
        self.stack_above(None).filter(|_| printer::deck(self).is_none()).map_or(sheet, |(stack, at)| at.y + stack.half_m().y).max(self.body.around.map_or(0.0, |a| a.1.y))
    }

    /// What a gizmo works on, or what files were made from, and where the middle of that is for [`Body::place`].
    fn stack_above(&self, lit: Option<u64>) -> Option<(Stack, Vec3)> {
        let stack = match (&self.stuff, &self.caption) {
            (Stuff::Gizmo(g), _) => Stack::new(&g.bars, lit)?,
            (_, Some(text)) if !self.menu_proxy && !self.covered && self.body.shot.is_none() => Stack::caption(text, self.expanded),
            _ => return None,
        };
        if printer::deck(self).is_some() {
            return printer::queue(self, &stack).map(|at| (stack, at));
        }
        let at = stack.center(self.body.half + Vec2::Y * printer::rise(self)).extend(0.0);
        Some((stack, at))
    }

    fn text_box(&self) -> Option<&TextBox> {
        match &self.stuff {
            Stuff::Text(t) => Some(t),
            _ if self.expanded => self.editor.as_ref(),
            _ => None,
        }
    }

    fn can_edit(&self) -> bool {
        matches!(self.stuff, Stuff::Text(_)) || self.text_writable
    }

    fn text_dirty(&self) -> bool { self.dirty_text }

    fn opens_as_text(&self) -> bool {
        matches!(&self.files[..], [path] if self.about.kind == Kind::Code
            || path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "txt" | "md" | "log" | "csv")))
    }

    fn show_save(&self) -> bool {
        self.can_edit() && self.text_dirty() && self.text_origin.is_some()
    }

    fn refresh_text_dirty(&mut self) {
        self.dirty_text = self.text_box().is_some_and(|t| {
            self.saved_text.split_at_checked(t.before.len()).is_none_or(|(before, after)| {
                before != t.before || after != t.after
            })
        });
    }

    /// Something would be gone for good with it.
    fn precious(&self) -> Option<&'static str> {
        match &self.stuff {
            Stuff::Folder(files) if !files.is_empty() => Some("It is saved nowhere. The files stay where they are"),
            Stuff::Text(t) if !t.text().trim().is_empty() => Some("Its text is saved nowhere"),
            Stuff::Files if self.text_dirty() => Some("Your text changes have not been saved"),
            Stuff::Gizmo(g) if g.unfinished() => Some("Unfinished work will be stopped"),
            _ => None,
        }
    }

    /// What it says about itself, when the disk doesn't.
    fn describe(&mut self) {
        let name = drag::loose_name(self.given.as_deref(), &self.stuff);
        let count = |n: usize, what: &str| if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") };
        self.about = match &self.stuff {
            Stuff::Files => return,
            Stuff::Folder(files) => About { kind: Kind::Folder, label: "Folder".into(), name, size: if files.is_empty() { "empty".into() } else { count(files.len(), "file") } },
            Stuff::Text(t) => About { kind: Kind::Document, label: "Text".into(), name, size: count(t.text().split_whitespace().count(), "word") },
            Stuff::Gizmo(g) => About { kind: Kind::Code, label: g.design.label.clone(), name: g.design.label.clone(), size: String::new() },
        };
    }

    fn view(&self, lit: bool, node_lit: [Glow; 2], dots: Dots, page: Option<Page>) -> View {
        let full = self.expanded.then_some(self.full.as_ref()).flatten();
        View {
            kind: self.about.kind,
            label: self.about.label.clone(),
            name: self.about.name.clone(),
            size: self.about.size.clone(),
            picture: full.or(self.small.as_ref()).cloned(),
            expanded: self.expanded && (self.small.is_some() || page.is_some() || self.show.is_some()),
            card: self.card(),
            page,
            lit,
            node_lit,
            contents: self.has_contents().then_some(Glow::Idle),
            node: self.body.real() && self.body.shot.is_none(),
            dots: (self.body.real() && self.body.shot.is_none()).then_some(dots),
            settings: None,
            mark: matches!(self.stuff, Stuff::Folder(_) | Stuff::Text(_)).then_some(Mark::Transient),
            joins: false,
            drop_glow: None,
            text: self.text_box().map(|t| (t.preview(), false)),
            save: self.show_save(),
            save_lit: false,
            face: None,
        }
    }

    /// It has a node for what is in it.
    fn has_contents(&self) -> bool {
        self.is_folder() || matches!(&self.stuff, Stuff::Folder(f) if !f.is_empty())
    }

    fn reshape(&mut self) {
        self.describe();
        let mut view = self.view(false, [Glow::Idle; 2], Dots::Idle, self.page(None, &[]));
        view.face = self.face(0.0, &|_| Glow::Idle, None);
        self.body.ports = view.face.as_ref().map(Face::ports);
        self.body.contents = self.has_contents();
        self.body.settings = view.face.as_ref().and_then(Face::settings_up);
        self.body.half = view.half_m();
        self.body.dots = view.face.as_ref().and_then(Face::dots).unwrap_or(Vec2::new(0.0, object::DOTS_UP_EM));
        self.body.around = view.face.as_ref().and_then(Face::around);
        self.body.gap = EM * if view.page.is_some() { FOLDER_GAP_EM } else if view.face.as_ref().is_some_and(|f| f.crop.is_some()) { crop::GAP_EM } else if view.expanded { THIN_GAP_EM } else { GAP_EM };
        if self.gun().is_some() {
            gun::shape_body(&mut self.body);
        }
        if let Stuff::Gizmo(g) = &self.stuff {
            printer::shape_body(&mut self.body, g);
        }
    }

    /// Files that have to stay while it is there.
    fn kept(&self) -> Vec<PathBuf> {
        match &self.stuff {
            Stuff::Files => self.files.clone(),
            Stuff::Folder(files) => files.iter().map(|f| f.path.clone()).collect(),
            Stuff::Gizmo(g) => g.inputs.iter().flat_map(|i| if let gizmo::Value::Files(f) = &i.value { f.clone() } else { Vec::new() }).collect(),
            Stuff::Text(_) => Vec::new(),
        }
    }

    fn tell(&mut self, text: &str, bad: bool, now: f64, lasts: f64) {
        // A long one takes a while to read.
        let lasts = if bad { lasts.max(text.chars().count() as f64 * READ_S) } else { lasts };
        self.note = Some(Note { text: text.into(), bad, since: now, until: now + lasts });
    }

    /// Its menu and the panel that is open from that, or a note. Where their centres are for
    /// [`Body::place`], and when they came.
    fn beside(&self, menu: Option<&Menu>) -> [Option<(Side, Vec3, f64)>; 2] {
        if printer::deck(self).is_some() {
            return printer::beside(self, menu);
        }
        let (half, kind) = (self.body.half, self.about.kind);
        let dots = self.body.dots_at();
        let x = dots.x + DOTS_RADIUS_EM * EM;
        let Some(m) = menu else {
            let note = self.note.as_ref().map(|n| {
                let mut side = Side::note(&n.text, n.bad, kind);
                let at = side.place(x, dots.y, -half.y);
                (side, at.extend(dots.z), n.since)
            });
            return [note, None];
        };
        if let Some(i) = m.alone {
            // Beside its node, or on the other side of the gizmo, which is where there is room.
            let y = self.body.ports().iter().find(|p| p.0 == Node::Input(i)).map_or(0.0, |p| p.1.y);
            let second = Side::second(m, kind, &[], "").map(|mut side| {
                let at = side.place(half.x, y, -half.y);
                (side, at.extend(dots.z), m.second_since)
            });
            return [None, second];
        }
        let mut first = Side::items(m, kind);
        // From the button that it belongs to.
        let from = m.settings.as_ref().and_then(|_| self.body.settings_at()).unwrap_or(dots);
        let at = first.place(x, from.y, -half.y);
        let second = Side::second(m, kind, &self.files, &if self.files.len() > 1 { self.about.label.clone() } else { self.about.name.clone() }).map(|mut side| {
            let bottom = at.y - first.half_m().y;
            let to = side.place(at.x + first.half_m().x, bottom + first.lit_height(), bottom);
            (side, to.extend(dots.z), m.second_since)
        });
        [Some((first, at.extend(dots.z), m.since)), second]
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
    /// It doesn't go there.
    Refuse(usize),
    /// The user got rid of an object, which begins to vanish: its sound. `pulse`: the hand feels
    /// it, as it did it just now.
    Dismiss { hand: Option<usize>, pulse: bool },
}

pub struct Files {
    dnd: Option<Dnd>,
    events: mpsc::Receiver<Event>,
    /// The drag window exists.
    open: bool,
    objects: BTreeMap<u32, Object>,
    next: u32,
    /// Texts and folders that the local agent has made, as it left them, and how many so far.
    by_agent: HashMap<u32, u64>,
    made: u32,
    pull: Option<Pull>,
    node: Option<NodeDrag>,
    tile_drag: Option<TileDrag>,
    /// The hand whose trigger went down last.
    clicked: usize,
    tile_returned: bool,
    browser: browser::Browser,
    /// So many drags there have been.
    drags: u64,
    /// What is about to be, or is, in our own drag, if that matters when it is over.
    armed: Option<Load>,
    sent: Option<Load>,
    quests: Vec<Quest>,
    solo: Option<Solo>,
    handoff: handoff::Handoff,
    /// The hands' aim, as of this frame.
    hands: [Option<Pose>; 2],
    /// The drag that goes on is to end without a drop.
    taken_back: bool,
    /// The thumbstick has been held back since then.
    back: [Option<f64>; 2],
    now: f64,
    /// What a grip, and a press, of each hand would take.
    grip: [Option<u32>; 2],
    on_node: [Option<(u32, Node)>; 2],
    /// A file of an open folder: the folder and the place in it.
    on_tile: [Option<(u32, usize)>; 2],
    tile_aim: [Option<Vec2>; 2],
    /// Something of a menu.
    on_part: [Option<(u32, Part)>; 2],
    /// The object the laser is on; and both as they were in the frame before.
    over: [Option<u32>; 2],
    before: ([Option<(u32, Part)>; 2], [Option<u32>; 2]),
    /// What a dragged wire is over, now and in the frame before; and the ones on their way back.
    caught: [Option<wire::Over>; 2],
    caught_before: [Option<wire::Over>; 2],
    /// How far each laser is from the menu, see [`Self::off_menu`].
    menu_off: [Option<f32>; 2],
    springs: [Option<wire::Spring>; 2],
    /// Where the lasers end.
    ends: [Option<Vec3>; 2],
    keyboard_rays: [Option<(Pose, f32)>; 2],
    /// What a held object is close to.
    meets: [Option<Meet>; 2],
    /// Resting objects make room for each other.
    spacing: spacing::Spacing,
    /// The reason that stands beside a wire's end, with its scale.
    tag: Option<(Side, f32)>,
    /// The open menu and its object.
    menu: Option<(u32, Menu)>,
    /// When the held thumbstick goes on in it.
    repeat: [f64; 2],
    /// The text gizmo that keys and dictation go to.
    writing: Option<u32>,
    /// What players play with, and the bar that a hand drags.
    stage: playing::Stage,
    /// Items that others have added to the menu, besides those of the makers: only tests do.
    added: Vec<Item>,
    offers: errands::Offers,
    /// Jobs that items of the file menu began, and what an agent is to do for gizmos.
    errands: Vec<errands::Errand>,
    tasks: Vec<errands::Task>,
    /// The agent works for this gizmo of a maker.
    with_agent: Option<(usize, u32, crate::agent::Backend)>,
    actions: Actions,
    desk: Desk,
    /// Halcyon's own folder for what can be made again, and in it the temporary files.
    cache: PathBuf,
    temp: Temp,
    tidied: f64,
    crops: crop::Hands,
    /// Who makes gizmos work, and how many things they were asked to do.
    makers: Vec<Box<dyn Maker>>,
    jobs: u64,
    /// As if there were a desktop.
    #[cfg(test)]
    pretend: bool,
    /// Where the thumbstick was flicked to last.
    flicked: [(i8, i8); 2],
    eye: Vec3,
    /// The grip button of this hand is ours until it is released.
    gripping: [bool; 2],
    loader: Loader,
    look: Look,
    icons: Icons,
    feel: Vec<Feel>,
    /// The runtime shows no models, only panels: the gun is a picture.
    pub flat_guns: bool,
}

impl Files {
    /// `desktop`: there is a real desktop to drag from and to.
    pub fn new(icons: Icons, desktop: bool) -> Self {
        let home = || Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache"));
        let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(home).unwrap_or_else(std::env::temp_dir).join("halcyon");
        let mut files = Self::with_cache(icons, desktop, cache);
        files.add_maker(Box::new(crop::Cropper::new(files.temp.clone(), crate::panels::dashboard_settings::folder().ok())));
        files.add_maker(Box::new(convert::Converter::new(files.temp.clone(), convert::config())));
        files.add_maker(Box::new(gun::Maker));
        if let Some(s) = scaffolds::Scaffolds::new(files.icons.clone(), files.cache.join("temporary")) {
            files.add_maker(Box::new(s));
        }
        #[cfg(feature = "test-gizmo")]
        {
            let fake = Box::new(fake::Fake::new(files.temp.clone()).0);
            files.add_maker(fake);
            files.bring_test_files();
        }
        files.add_maker(Box::new(legend::Legends));
        if desktop {
            target::tidy_later(files.cache.join("targets"));
        }
        files
    }

    fn with_cache(icons: Icons, desktop: bool, cache: PathBuf) -> Self {
        let (tx, events) = mpsc::channel();
        let dnd = desktop.then(|| Dnd::connect(move |e| drop(tx.send(e)))).and_then(|d| d.map_err(|e| log::warn!("[files] dragging files into VR is off: {e:#}")).ok());
        Self {
            dnd,
            events,
            open: false,
            objects: BTreeMap::new(),
            next: 1,
            by_agent: HashMap::new(),
            made: 0,
            pull: None,
            node: None,
            tile_drag: None,
            clicked: 1,
            tile_returned: false,
            browser: browser::Browser::new(),
            drags: 0,
            armed: None,
            sent: None,
            quests: Vec::new(),
            solo: None,
            handoff: Default::default(),
            hands: [None; 2],
            taken_back: false,
            back: [None; 2],
            now: 0.0,
            grip: [None; 2],
            on_node: [None; 2],
            on_tile: [None; 2],
            tile_aim: [None; 2],
            on_part: [None; 2],
            over: [None; 2],
            before: Default::default(),
            caught: [None, None],
            caught_before: [None, None],
            menu_off: [None, None],
            springs: [None, None],
            ends: [None; 2],
            keyboard_rays: [None; 2],
            meets: [None, None],
            spacing: Default::default(),
            tag: None,
            menu: None,
            repeat: [0.0; 2],
            writing: None,
            stage: Default::default(),
            added: Vec::new(),
            offers: Default::default(),
            errands: Vec::new(),
            tasks: Vec::new(),
            with_agent: None,
            actions: Actions::new(),
            desk: Desk::new(),
            temp: Temp::spawn(cache.join("temporary")),
            cache,
            tidied: f64::NEG_INFINITY,
            makers: Vec::new(),
            crops: Default::default(),
            jobs: 0,
            #[cfg(test)]
            pretend: false,
            flicked: [(0, 0); 2],
            eye: Vec3::ZERO,
            gripping: [false; 2],
            loader: Loader::spawn(),
            look: Look::new(),
            icons,
            feel: Vec::new(),
            flat_guns: false,
        }
    }

    /// Drags can leave and enter windows.
    pub fn enabled(&self) -> bool {
        #[cfg(test)]
        if self.pretend {
            return true;
        }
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
            self.pull = Some(Pull::new(hand, None, from));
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
        self.pull = Some(Pull::new(hand, Some(at), at));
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
        if self.pull.as_ref().is_some_and(|p| {
            p.object.is_none() && (found == Some(false) || p.entered == Some(false))
        }) {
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

    fn end_pull(&mut self, now: f64) {
        if let Some(o) = self.pull.take().and_then(|p| p.object).and_then(|id| self.objects.get_mut(&id)) {
            if !o.body.real() { o.body.vanish(now); }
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
                let id = self.add(files, from, head, State::Transient { hand, tip }, now, None);
                self.pull.as_mut().unwrap().object = Some(id);
                if self.pull.as_ref().is_some_and(|p| p.released.is_some()) {
                    self.materialize_pull(now, hands[hand]);
                }
            }
            Event::Dropped(files) => {
                let Some(p) = &self.pull else { return };
                if files.is_empty() && p.object.is_none() {
                    return self.end_pull(now);
                }
                let hand = p.hand;
                if p.object.is_none() {
                    let id = self.add(files, p.from, head, State::Resting, now, None);
                    self.pull.as_mut().unwrap().object = Some(id);
                }
                self.materialize_pull(now, hands[hand]);
            }
            Event::Started => self.sent = self.armed.take(),
            Event::Ended { dropped } => {
                if let Some(s) = self.solo.as_mut().filter(|s| s.waits.is_some()) {
                    s.waits = Some(f64::NEG_INFINITY);
                }
                let sent = self.sent.take();
                self.drag_ended(sent, dropped);
                self.answered(dropped);
            }
            Event::Gone => {
                self.dnd = None;
                self.open = false;
                self.end_pull(now);
            }
            Event::Entered { files } => {
                if let Some(p) = &mut self.pull {
                    (p.entered, p.here) = (Some(files), Some(now));
                }
            }
            Event::Left => {
                if let Some(p) = &mut self.pull {
                    p.here = None;
                }
            }
        }
    }

    fn materialize_pull(&mut self, now: f64, fallback: Option<Pose>) {
        let Some(p) = self.pull.take() else { return };
        let Some(id) = p.object else { return };
        let late = p.wanted.is_some() && p.catching;
        if self.late_into_hand(p.hand, id, late) {
            return;
        }
        if let Some(o) = self.objects.get_mut(&id) {
            o.body.settle(p.released.map_or(fallback, |(_, at)| at).or(self.hands[p.hand].filter(|_| late)));
            log::info!("[files] object {id} materialized");
        }
        match p.folder {
            None if self.browser_target(p.hand).is_some_and(|f| self.may_move(id, &f)) => {
                let folder = self.browser_target(p.hand).unwrap();
                self.objects.get_mut(&id).unwrap().body.state = State::Resting;
                self.put_files(id, folder, true, true);
            }
            Some((folder, Action::Move)) => self.move_drop(id, folder, now),
            Some((folder, Action::Copy)) if self.copy_target(id, folder) => {
                self.remember(folder, id);
                self.objects.get_mut(&id).unwrap().body.vanish(now);
            }
            _ => {}
        }
        self.feel.push(Feel::Click(p.hand));
    }

    /// A tracked window drag stops at a folder gizmo in front of the desktop.
    pub fn point_window_drop(&mut self, hand: usize, aim: Pose, limit: f32) -> Option<f32> {
        let pull = self.pull.as_ref().filter(|p| p.hand == hand && p.released.is_none())?;
        let item = pull.object?;
        let near = self.objects.iter().filter_map(|(&id, o)| {
            let (distance, _) = o.body.beside(aim, Vec3::ZERO, o.body.half, self.eye)?;
            if distance >= limit {
                return None;
            }
            let action = match &o.stuff {
                Stuff::Folder(_) if self.copy_target(item, id) => Action::Copy,
                Stuff::Files if self.move_target(item, id).is_some() => Action::Move,
                _ => return None,
            };
            Some(((id, action), distance))
        }).min_by(|a, b| a.1.total_cmp(&b.1));
        let folder = near.map(|(folder, _)| folder);
        let pull = self.pull.as_mut().unwrap();
        pull.folder = folder;
        near.map(|(_, distance)| distance)
    }

    /// `source`: the folder it is taken out of, which stays, and what it is there.
    fn add(&mut self, files: Vec<PathBuf>, pos: Vec3, head: Option<Vec3>, state: State, now: f64, source: Option<(u32, PathBuf)>) -> u32 {
        self.temp.used(&files);
        self.insert(Stuff::Files, files, pos, head, state, now, source)
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(&mut self, stuff: Stuff, files: Vec<PathBuf>, pos: Vec3, head: Option<Vec3>, state: State, now: f64, source: Option<(u32, PathBuf)>) -> u32 {
        let mut stuff = stuff;
        if let Stuff::Gizmo(g) = &mut stuff {
            g.machine = (g.extra.printer && !self.flat_guns).then(Default::default);
        }
        let id = self.next;
        self.next += 1;
        if self.objects.len() >= MAX_OBJECTS
            // Never one with something in it that is nowhere else, or a gizmo.
            // One that plays goes last.
            && let Some(o) = self.objects.iter_mut().filter(|(id, o)| o.body.holder().is_none() && o.body.real() && o.precious().is_none() && !o.busy && !matches!(o.stuff, Stuff::Gizmo(_)) && source.as_ref().is_none_or(|s| s.0 != **id)).map(|(_, o)| o).min_by_key(|o| o.show.as_ref().is_some_and(|s| s.wanted()))
        {
            o.body.vanish(now);
        }
        // A file that was seen in its folder is known; the rest is asked for below.
        let was = source.as_ref().and_then(|(id, path)| self.objects.get(id)?.folder.as_ref()?.files.iter().find(|f| f.entry.path == *path)).map(|f| f.entry.kind);
        let mut about = preview::at_first(&files, None);
        about.kind = was.unwrap_or(about.kind);
        if let [one] = &files[..] {
            self.loader.ask(id, one, What::Small);
        }
        let rot = head.map_or(Quat::IDENTITY, |h| object::facing(pos, h));
        let body = Body::new(pos, rot, Default::default(), state);
        let listed = matches!(stuff, Stuff::Folder(_));
        let mut o = Object {
            stuff,
            files,
            given: None,
            body,
            about,
            caption: None,
            small: None,
            full: None,
            expanded: false,
            folder: None,
            asked: None,
            scroller: 0,
            source,
            menu_proxy: false,
            sent_by: None,
            editor: None,
            text_origin: None,
            saved_text: String::new(),
            text_writable: false,
            saving_text: false,
            dirty_text: false,
            loading_text: None,
            note: None,
            busy: false,
            drawn: None,
            beside: [None, None],
            stack: None,
            flag: None,
            deck: None,
            dealt: None,
            covered: false,
            asked_kind: None,
            only_files: false,
            moved: Vec::new(),
            moving: None,
            show: None,
            strip: None,
        };
        o.reshape();
        self.objects.insert(id, o);
        if listed {
            self.relist(id);
        }
        self.look_up(id);
        id
    }

    /// Another file: what the name tells at once, and then what the disk says.
    fn look_up(&mut self, id: u32) {
        let Some(o) = self.objects.get_mut(&id).filter(|o| matches!(o.stuff, Stuff::Files)) else { return };
        o.about = preview::at_first(&o.files, Some(&o.about));
        let files = o.files.clone();
        o.reshape();
        self.desk.run(After::Facts { object: id, files: files.clone() }, move || Did::Facts(preview::about(&files)));
    }

    fn reshape(&mut self, id: u32) {
        if let Some(o) = self.objects.get_mut(&id) {
            o.reshape();
        }
    }

    /// What a folder shows that is only in memory.
    fn relist(&mut self, id: u32) {
        let Some(o) = self.objects.get_mut(&id) else { return };
        let Stuff::Folder(files) = &o.stuff else { return };
        let mut new = Folder::new(Listing { entries: files.clone(), total: files.len(), readable: true });
        if let Some(old) = o.folder.take() {
            new.stay_at(&old);
            old.pictures().for_each(|p| self.icons.drop_cover(p));
        }
        (o.folder, o.asked) = (Some(new), None);
        o.reshape();
    }

    /// Work that is done since the last frame.
    fn finish_desk(&mut self, now: f64) {
        for (after, did) in self.desk.done() {
            match (after, did) {
                (After::Facts { object, files }, Did::Facts(about)) => {
                    // It may have got another name meanwhile.
                    if let Some(o) = self.objects.get_mut(&object).filter(|o| matches!(o.stuff, Stuff::Files) && o.files == files) {
                        if o.asked_kind.replace(about.kind) != Some(about.kind) {
                            log::info!("[files] object {object} is a {:?}", about.kind);
                        }
                        o.about = about;
                        o.reshape();
                    }
                }
                (After::OpenText { object, path, job }, Did::TextOpened(loaded)) => {
                    if let Some(o) = self.objects.get_mut(&object).filter(|o| o.expanded && o.files.first() == Some(&path) && o.loading_text == Some(job)) {
                        o.loading_text = None;
                        match loaded {
                            Ok((editor, origin)) => {
                                o.saved_text = editor.text();
                                o.editor = Some(TextBox::prose(&o.saved_text, true));
                                o.text_origin = Some(origin);
                                o.text_writable = editor.view_only().is_none();
                                if let Some(why) = editor.view_only() {
                                    o.tell(why.why(), true, now, PROBLEM_S);
                                }
                                o.reshape();
                                if o.text_writable && self.menu.is_none() {
                                    self.writing = Some(object);
                                }
                            }
                            Err(why) => {
                                o.expanded = false;
                                o.tell(&why, true, now, PROBLEM_S);
                            }
                        }
                    }
                }
                (After::Cover { object, path }, Did::Cover(found)) => self.cover_found(object, &path, found),
                (After::SaveText { object }, Did::TextSaved(body, result)) => {
                    if let Some(o) = self.objects.get_mut(&object) {
                        o.saving_text = false;
                        match result {
                            Ok(origin) => {
                                o.text_origin = Some(origin);
                                o.saved_text = body;
                                o.refresh_text_dirty();
                            }
                            Err(why) => o.tell(&why, true, now, PROBLEM_S),
                        }
                    }
                }
                (After::Stage { drag }, Did::Wrote(made)) => self.staged(drag, made.map(|m| m.0)),
                (After::Write { object, .. }, Did::Filled(made, done, missing)) => {
                    self.filled(object, made, done, missing);
                    self.browser.touch();
                }
                (After::Write { object, becomes }, Did::Wrote(made)) => self.written(object, becomes, made),
                (After::Loose { at }, Did::Wrote(Ok((path, _)))) => {
                    let (eye, id) = (self.eye, self.next);
                    self.add(vec![path], at, Some(eye), State::Resting, now, None);
                    log::info!("[files] object {id} is there: a temporary file");
                }
                (After::Loose { .. }, _) => log::warn!("[files] a temporary file could not be written"),
                (After::Put { object, moved, dismiss }, Did::Placed(done, problem)) => {
                    log::info!("[files] {} files of object {object} {}", done.len(), if moved { "moved" } else { "copied" });
                    if let Some(o) = self.objects.get_mut(&object) {
                        o.busy &= !moved;
                        if dismiss && problem.is_none() && !done.is_empty() {
                            o.body.vanish(now);
                        }
                        match problem {
                            Some(why) => o.tell(&why, true, now, PROBLEM_S),
                            None => o.tell(if moved { "Moved" } else { "Copied" }, false, now, NOTE_S),
                        }
                    }
                    self.browser.touch();
                    if moved {
                        done.iter().for_each(|(from, to)| self.now_at(from, to));
                    }
                    self.came_into(&done);
                }
                (After::Contents { object, moved, back }, Did::Placed(done, problem)) => self.contents_placed(object, moved, back, done, problem),
                (After::Result { object, gizmo }, Did::Placed(done, problem)) => {
                    self.came_into(&done);
                    self.result_placed(object, gizmo, problem);
                }
                (After::Gun(work), did) => self.gun_worked(work, did),
                (After::Copies { gizmo }, Did::Placed(done, problem)) => {
                    self.came_into(&done);
                    if let Some(why) = problem {
                        self.tell(gizmo, &why);
                    }
                }
                _ => {}
            }
        }
    }

    /// Open folders show what has come into them.
    fn came_into(&mut self, placed: &[(PathBuf, PathBuf)]) {
        for (id, o) in self.objects.iter().filter(|(_, o)| o.open_folder().is_some() && o.is_folder()) {
            if placed.iter().any(|(_, to)| to.parent() == Some(&o.files[0])) {
                self.loader.ask(*id, &o.files[0], What::List);
            }
        }
    }

    /// Files that apps have moved since the last frame.
    fn follow(&mut self, now: f64) {
        let mut news = Vec::new();
        for (id, o) in &mut self.objects {
            let Some(m) = &mut o.moving else { continue };
            news.extend(m.look().into_iter().map(|n| (*id, n)));
            if m.over() {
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
                    }
                }
                self.look_up(id);
                log::info!("[files] a file of object {id} moved out of sight");
                continue;
            };
            log::info!("[files] a file of object {id} moved, followed");
            self.now_at(&from, &to);
        }
    }

    /// A file or folder has another path. Others may stand for the same one, for something in it,
    /// or show it in their folder.
    fn now_at(&mut self, from: &Path, to: &Path) {
        self.browser.now_at(from, to, self.now);
        let (mut named, mut lists, mut inputs) = (Vec::new(), Vec::new(), Vec::new());
        for (id, o) in &mut self.objects {
            let mut own = false;
            for f in o.files.iter_mut().chain(o.source.as_mut().map(|s| &mut s.1)) {
                if let Some(p) = follow::rebased(f, from, to) {
                    *f = p;
                    own = true;
                }
            }
            if let Some(show) = &mut o.show {
                show.now_at(from, to);
            }
            match &mut o.stuff {
                Stuff::Files => {
                    if own {
                        if let Some(origin) = &mut o.text_origin {
                            origin.rebase(from, to);
                        }
                        named.push(*id);
                    }
                    if o.folder.iter().flat_map(|f| &f.files).any(|f| f.entry.path.starts_with(from)) {
                        self.loader.ask(*id, &o.files[0], What::List);
                    }
                }
                Stuff::Folder(files) => {
                    for e in files {
                        if let Some(p) = follow::rebased(&e.path, from, to) {
                            e.name = p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned();
                            e.path = p;
                            lists.push(*id);
                        }
                    }
                }
                Stuff::Gizmo(g) => {
                    for (i, input) in g.inputs.iter().enumerate() {
                        let gizmo::Value::Files(files) = &input.value else { continue };
                        let new: Vec<PathBuf> = files.iter().map(|f| follow::rebased(f, from, to).unwrap_or_else(|| f.clone())).collect();
                        if new != *files {
                            inputs.push((*id, i, gizmo::Value::Files(new), input.from));
                        }
                    }
                }
                Stuff::Text(_) => {}
            }
        }
        named.into_iter().for_each(|id| self.look_up(id));
        lists.dedup();
        lists.into_iter().for_each(|id| self.relist(id));
        inputs.into_iter().for_each(|(id, i, value, from)| self.set_input(id, i, value, from));
    }

    // ---- hands

    fn bodies(objects: &BTreeMap<u32, Object>) -> impl Iterator<Item = (u32, &Body)> + Clone {
        objects.iter().filter(|(_, o)| !o.menu_proxy).map(|(id, o)| (*id, &o.body))
    }

    /// Once per frame, before the hands are asked about.
    pub fn frame(&mut self, now: f64, dt: f32, hands: [Option<Pose>; 2], head: Option<Vec3>, floor: Option<f32>) {
        self.now = now;
        self.hands = hands;
        while let Ok(e) = self.events.try_recv() {
            self.on_event(e, now, hands, head);
        }
        if self.pull.as_ref().and_then(|p| p.released).is_some_and(|(t, _)| now - t > DROP_WAIT) {
            self.end_pull(now);
        }
        if let Some(p) = self.pull.as_mut().filter(|p| p.released.is_none()) {
            p.folder = None;
        }
        self.step_handoff();
        self.follow(now);
        self.finish_desk(now);
        self.listen();
        self.prepare();
        self.follow_quests();
        self.run_guns();
        if self.enabled() && now - self.tidied > TIDY_S {
            self.tidied = now;
            self.temp.tidy(self.objects.values().flat_map(|o| o.kept()).collect());
        }
        for (id, path, what, found) in self.loader.ready().collect::<Vec<_>>() {
            // The object may be gone by now.
            let Some(o) = self.objects.get_mut(&id) else { continue };
            if o.gun().is_some() {
                self.gun_picture(id, &path, found);
                continue;
            }
            match (what, found) {
                (_, Found::List(l)) if o.files.first() == Some(&path) => {
                    let mut new = Folder::new(l);
                    if let Some(old) = o.folder.take() {
                        new.stay_at(&old);
                        old.pictures().for_each(|p| self.icons.drop_cover(p));
                    }
                    (o.folder, o.asked) = (Some(new), None);
                }
                (What::Entry(i), found) => {
                    // The folder may have been read again meanwhile.
                    if let Some(f) = o.folder.as_mut().and_then(|f| f.files.get_mut(i)).filter(|f| f.picture == Picture::None && f.entry.path == path) {
                        f.picture = match found {
                            Found::Picture { picture, size } => Picture::Ready { id: self.icons.add_picture(picture), size, shown: false },
                            _ => Picture::Failed,
                        };
                    }
                    continue;
                }
                (_, Found::Nothing | Found::List(_)) => continue,
                (what, Found::Picture { picture, size }) if o.files.first() == Some(&path) => {
                    let picture = Some((self.icons.add_picture(picture), size));
                    if what == What::Full { o.full = picture } else { o.small = picture }
                }
                _ => continue,
            }
            o.reshape();
        }
        self.finish_actions(now);
        for (id, o) in self.objects.iter_mut().filter(|(_, o)| o.expanded) {
            let Some(f) = &mut o.folder else { continue };
            if f.step(dt) {
                self.feel.push(Feel::Hover(o.scroller));
            }
            f.reveal();
            if o.asked.as_ref() != Some(&f.visible()) {
                o.asked = Some(f.visible());
                f.forget().iter().for_each(|p| self.icons.drop_cover(p));
                self.loader.want(*id, f.wanted());
            }
        }
        self.eye = head.unwrap_or(self.eye);
        self.run_machines(dt);
        for o in self.objects.values_mut() {
            if o.body.step(now, dt, hands, head, floor) {
                self.feel.push(Feel::Dismiss { hand: o.sent_by, pulse: false });
            }
        }
        let menu_owner = self.menu.as_ref().map(|m| m.0);
        for (&id, o) in &mut self.objects {
            if o.menu_proxy && menu_owner != Some(id) && !o.busy && o.body.real() {
                o.body.vanish(now);
            }
        }
        let (icons, loader, makers) = (&self.icons, &self.loader, &mut self.makers);
        self.objects.retain(|id, o| {
            if o.note.as_ref().is_some_and(|n| now > n.until) {
                o.note = None;
            }
            let gone = o.body.gone(now);
            if gone {
                loader.want(*id, Vec::new());
                let entries = o.folder.iter().flat_map(|f| f.pictures());
                let made = if let Stuff::Gizmo(g) = &o.stuff { Some(g) } else { None };
                let (cropped, board) = (made.and_then(|g| g.crop.as_ref()), made.and_then(|g| g.picture.as_ref()));
                for id in o.small.iter().chain(&o.full).chain(board).map(|p| &p.0).chain(entries).chain(cropped.into_iter().flat_map(|c| c.images())) {
                    icons.drop_cover(id);
                }
            }
            if gone && let Stuff::Gizmo(g) = &o.stuff {
                g.gun.iter().for_each(|g| g.forget(icons));
                makers[g.maker].ask(gizmo::Ask::Gone { object: *id });
            }
            !gone
        });
        if self.solo.as_ref().is_some_and(|s| !self.objects.get(&s.object).is_some_and(|o| o.body.real())) {
            self.solo = None;
        }
        if let Some((id, menu)) = self.menu.as_mut().filter(|m| m.1.settings.is_some())
            && self.over.contains(&Some(*id))
        {
            // One may look at them for a while.
            menu.interacted = now;
        }
        self.leave_menu(now);
        self.hold_folder();
        if self.menu.as_ref().is_some_and(|(id, menu)| {
            !self.objects.get(id).is_some_and(|o| o.body.real()) || menu.alone.is_none() && now - menu.interacted >= MENU_IDLE
        }) {
            self.close_menu();
        }
        self.find_meets();
        if self.writing.is_some_and(|id| !self.objects.get(&id).is_some_and(|o| o.body.real())) {
            self.writing = None;
        }
        self.tend_crops(dt);
        self.space_out(dt, floor);
        self.before = (self.on_part, self.over);
        self.caught_before = std::mem::take(&mut self.caught);
        self.point_at_nothing();
    }

    fn point_at_nothing(&mut self) {
        (self.grip, self.on_node, self.on_tile, self.on_part, self.over) = ([None; 2], [None; 2], [None; 2], [None; 2], [None; 2]);
        self.caught = [None, None];
        self.menu_off = [None, None];
    }

    /// How far the laser is from the menu of a file in the file manager, and that file, m.
    fn off_menu(&self, at: Pose) -> Option<f32> {
        let (id, m) = self.menu.as_ref()?;
        let o = self.objects.get(id).filter(|o| o.menu_proxy)?;
        let panels = o.beside(Some(m)).into_iter().flatten().map(|(side, center, _)| (center, side.half_m()));
        panels.map(|(center, half)| o.body.off(at, center, half, self.eye)).reduce(f32::min)
    }

    /// The menu of a file in the file manager goes when the laser has left it. That of the other
    /// hand, which may rest anywhere, only counts once it has been on the menu.
    fn leave_menu(&mut self, now: f64) {
        let Some((_, m)) = &mut self.menu else { return };
        if self.menu_off[m.hand] != Some(0.0) && self.menu_off[1 - m.hand] == Some(0.0) {
            m.hand = 1 - m.hand;
        }
        let Some(off) = self.menu_off[m.hand] else { return };
        if off == 0.0 {
            m.interacted = now;
        }
        m.nearest = m.nearest.min(off);
        // One looks at the keyboard while typing.
        if off <= m.nearest + MENU_AWAY || m.text.is_some() {
            m.left = None;
        } else if now - *m.left.get_or_insert(now) >= MENU_AWAY_S {
            self.close_menu();
        }
    }

    /// What of a menu, or which three-dot button, the hand touches or its laser meets first, and
    /// how far away.
    fn part(&self, hand: usize, at: Pose, limit: f32) -> Option<((u32, Part), f32)> {
        let free = self.objects.iter().filter(|(_, o)| o.body.real() && o.body.holder() != Some(hand));
        let mut found: Vec<((u32, Part), f32)> = Vec::new();
        for (id, o) in free {
            let round = o.body.on_round(at, limit, self.eye).filter(|_| !o.menu_proxy);
            // Close to it is not enough where a gizmo has another button.
            let machine = printer::part(o, at, limit, self.eye, self.menu.as_ref().is_some_and(|m| m.0 == *id));
            found.extend(machine.map(|(part, d)| ((*id, part), d)));
            let mut round = round.map(|(r, d, exact)| ((*id, if r == Round::Dots { Part::Dots } else { Part::Settings }), d, exact));
            if !o.menu_proxy && let Some((d, on)) = o.body.beside(at, Vec3::ZERO, o.body.half, self.eye).filter(|h| h.0 <= limit) {
                let button = if o.text_box().is_some() && o.can_edit() {
                    Some(0)
                } else {
                    o.face(self.now, &|_| Glow::Idle, None).and_then(|f| f.button_at(on))
                };
                if button.is_some() && matches!(o.stuff, Stuff::Gizmo(_)) {
                    round = round.filter(|r| r.2);
                }
                found.extend(button.map(|b| ((*id, Part::Button(b)), d)));
                if o.page(None, &[]).is_some_and(|p| p.on_up(on)) {
                    found.push(((*id, Part::FolderUp), d));
                }
            }
            // What stands at the depth of the front sheet: the panels beside it, then the frame.
            if let Some(f) = o.face(self.now, &|_| Glow::Idle, None).filter(|_| !o.menu_proxy)
                && let Some((d, on)) = o.body.beside(at, Vec3::Z * o.body.gap, Vec2::INFINITY, self.eye).filter(|h| h.0 <= limit)
            {
                if let Some(button) = f.aside_at(on) {
                    round = round.filter(|r| r.2);
                    found.push(((*id, button.map_or(Part::Blank, Part::Button)), d));
                } else if (on.abs() - o.body.half).max_element() <= 0.0 && let Some((handle, _)) = f.crop.and_then(|c| c.handle_at(on, d)) {
                    found.push(((*id, Part::Crop(handle)), d));
                }
            }
            found.extend(round.map(|r| (r.0, r.1)));
            if !o.menu_proxy && o.show_save()
                && let Some((d, _)) = o.body.beside(at, look::save_center(o.body.half), look::save_half(), self.eye).filter(|h| h.0 < limit)
            {
                found.push(((*id, Part::Save), d));
            }
            found.extend(o.on_strip(at, limit, self.eye).map(|(part, d)| ((*id, part), d)));
            if let Some((stack, center)) = o.stack_above(None)
                && let Some((d, on)) = o.body.beside(at, center, stack.half_m(), self.eye).filter(|h| h.0 <= limit)
                && let Some((bar, button)) = stack.at(on)
            {
                found.push(((*id, if button { Part::Bar(bar) } else { Part::Blank }), d));
            }
            let Some((_, m)) = self.menu.as_ref().filter(|m| m.0 == *id) else { continue };
            // The one of a file in the file manager is seen through the panels without a plate, such
            // as the rail, so none of them is in its way.
            let limit = if o.menu_proxy { f32::INFINITY } else { limit };
            for (k, (side, center, _)) in o.beside(Some(m)).into_iter().enumerate().filter_map(|(k, s)| Some((k, s?))) {
                if let Some((d, on)) = o.body.beside(at, center, side.half_m(), self.eye).filter(|h| h.0 <= limit) {
                    let part = side.part_at(on).map_or(Part::Blank, if k == 0 { Part::Item } else { Part::Answer });
                    found.push(((*id, part), d));
                }
            }
        }
        found.into_iter().min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// Finds what `hand` can take. `limit`: how far its laser goes without the objects. Returns
    /// where the laser meets one, if it does.
    pub fn point(&mut self, hand: usize, at: Pose, limit: f32) -> Option<Pointed> {
        self.menu_off[hand] = self.off_menu(at);
        if let Some(distance) = self.drag_bar(hand, at) {
            return Some(Pointed { distance });
        }
        if let Some(pulled) = self.pull_crop(hand, at) {
            return Some(pulled);
        }
        let part = self.part(hand, at, limit);
        let bodies = Self::bodies(&self.objects);
        // Without a desktop to drag to, a node is only for show.
        let node = if self.enabled() { object::node_target(bodies.clone(), hand, at, limit, self.eye) } else { None };
        // Close to a node there may be a mark of the frame: then only the node itself is meant.
        let node = node.filter(|((id, node), _)| !part.is_some_and(|((of, p), _)| of == *id && matches!(p, Part::Crop(_)) && !self.on_node_itself(*id, *node, at)));
        self.on_node[hand] = node.map(|n| n.0);
        self.grip[hand] = object::grip_target(bodies.clone(), hand, at, limit);
        let met = node.map(|((id, _), d)| (id, d)).or_else(|| object::laser_target(bodies.filter(|b| b.1.holder() != Some(hand)), at, limit));
        // The button is on the edge of its object's front sheet.
        if let Some(((id, part), distance)) = part.filter(|(p, d)| met.is_none_or(|m| *d < m.1 && !(node.is_some() && matches!(p.1, Part::Button(_) | Part::Crop(_))) || p.0 == m.0 && (matches!(p.1, Part::Dots | Part::Settings | Part::Player(_)) || matches!(p.1, Part::Button(_) | Part::FolderUp | Part::Crop(_)) && node.is_none()))) {
            self.on_node[hand] = None;
            self.grip[hand] = (!self.objects[&id].menu_proxy).then_some(id);
            self.on_part[hand] = Some((id, part));
            self.over[hand] = Some(id);
            if self.before.0[hand] != self.on_part[hand] {
                if let Some((_, menu)) = self.menu.as_mut().filter(|m| m.0 == id) {
                    menu.interacted = self.now;
                }
                let moved = match (&mut self.menu, part) {
                    (Some((_, m)), Part::Item(i)) if m.second.is_none() => m.hover_item(i),
                    (Some((_, m)), Part::Answer(i)) => m.hover_answer(i),
                    (_, Part::Dots | Part::Settings | Part::Button(_) | Part::Print | Part::Queue | Part::FolderUp | Part::Save | Part::Player(_) | Part::Crop(_) | Part::Bar(_)) => true,
                    _ => false,
                };
                if moved {
                    self.feel.push(Feel::Hover(hand));
                }
            }
            return Some(Pointed { distance });
        }
        self.over[hand] = met.map(|m| m.0);
        // What a press would take from an open folder: the one that is touched, else the first one
        // the laser meets.
        if self.on_node[hand].is_none() && !self.holding(hand) {
            let id = self.grip[hand].or(met.map(|m| m.0));
            self.on_tile[hand] = id.and_then(|id| {
                let o = &self.objects[&id];
                let at = o.body.spot(at, self.eye)?;
                let tile = o.page(None, &[])?.tile_at(at)?;
                self.tile_aim[hand] = Some(at);
                Some((id, tile))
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
        let (hand, object, node) = (s.hand, s.object, s.node);
        let started = self.drag_node(hand, object, node);
        if !started {
            self.solo = None;
        }
        started
    }

    /// For the bridge's input: see [`halcyon_dnd::Pad`].
    pub fn pad(&self) -> Option<halcyon_dnd::Pad> {
        self.dnd.as_ref().map(Dnd::pad)
    }

    /// What the hand holds or points at, for an agent to look at.
    pub fn subject(&self, hand: usize) -> Option<crate::agent::sight::Subject> {
        use crate::agent::sight::Subject;
        let held = self.objects.iter().find(|(_, o)| o.body.holder() == Some(hand)).map(|(id, _)| *id);
        if held.is_none()
            && let Some((id, tile)) = self.on_tile[hand]
            && let Some(e) = self.objects.get(&id).and_then(|o| o.open_folder()).and_then(|f| f.files.get(tile)).map(|f| &f.entry)
        {
            return Some(Subject::Files(vec![e.path.clone()]));
        }
        let Some(o) = held.or(self.over[hand]).and_then(|id| self.objects.get(&id)) else { return self.on_shown_page(hand) };
        let name = o.given.clone().unwrap_or_else(|| o.about.name.clone());
        let written = |t: &TextBox| format!("{}{}", t.before, t.after);
        Some(match &o.stuff {
            // What the user wrote and has not saved yet counts.
            Stuff::Files => match &o.editor {
                Some(t) if o.dirty_text => Subject::Text(name, written(t)),
                _ => Subject::Files(o.files.clone()),
            },
            Stuff::Folder(all) => Subject::Folder(name, all.iter().map(|e| e.path.clone()).collect()),
            Stuff::Text(t) => Subject::Text(name, written(t)),
            Stuff::Gizmo(_) => Subject::Gizmo(name),
        })
    }

    /// The hand holds, points at or drags from an object.
    pub fn engaged(&self, hand: usize) -> bool {
        self.carries(hand) || self.grip[hand].is_some() || self.on_node[hand].is_some() || self.on_tile[hand].is_some() || self.on_part[hand].is_some() || self.node.as_ref().is_some_and(|n| n.hand == hand)
    }

    /// The grip button went down; true if it took an object.
    pub fn grip_down(&mut self, hand: usize, at: Option<Pose>) -> bool {
        if self.grip_again(hand) {
            return true;
        }
        let (Some(at), Some(id)) = (at, self.grip[hand]) else { return false };
        if self.grip_handle(hand, at) {
            self.gripping[hand] = true;
            return true;
        }
        let Some(o) = self.objects.get_mut(&id) else { return false };
        o.body.grip(hand, at);
        if let Some(gun) = o.gun_mut() {
            gun.latch.taken();
            gun::hold(&mut o.body, hand, at);
        }
        self.gripping[hand] = true;
        self.taken(hand, id);
        self.feel.push(Feel::Click(hand));
        log::info!("[files] object {id} gripped");
        true
    }

    /// Dismiss the held object first, or the one at the end of the laser, if saved.
    pub fn dismiss(&mut self, hand: usize) -> bool {
        let held = self.objects.iter().find_map(|(id, o)| (o.body.holder() == Some(hand)).then_some(*id));
        held.or(self.over[hand]).is_some_and(|id| self.dismiss_with_back(hand, id))
    }

    pub fn dismiss_with_back(&mut self, hand: usize, id: u32) -> bool {
        let Some(o) = self.objects.get(&id) else { return false };
        if matches!(o.stuff, Stuff::Folder(_) | Stuff::Text(_)) || o.text_dirty() {
            return false;
        }
        self.dismiss_object(hand, id)
    }

    fn dismiss_object(&mut self, hand: usize, id: u32) -> bool {
        let Some(o) = self.objects.get(&id).filter(|o| o.body.real()) else { return false };
        if o.busy {
            return true;
        }
        if o.menu_proxy {
            // Only a menu: the file stays where it is, and nothing is put away.
            self.close_menu();
            self.feel.push(Feel::Click(hand));
            return true;
        }
        if o.precious().is_some() {
            self.open_menu(hand, id);
            if let Some((_, menu)) = &mut self.menu
                && let Some(i) = menu.items.iter().position(|item| item.id == menu::PUT_AWAY)
            {
                menu.press_item(i, self.now);
            }
        } else {
            if self.menu.as_ref().is_some_and(|m| m.0 == id) {
                self.close_menu();
            }
            self.carry_out(hand, id, menu::PUT_AWAY);
        }
        true
    }

    /// Release behind either shoulder, using where the user is looking now.
    pub fn release_behind_shoulder(&mut self, hand: usize, head: Option<Pose>) {
        let Some((head, look)) = head else { return };
        let forward = look * Vec3::NEG_Z;
        let Some(id) = self.objects.iter().find_map(|(id, o)| {
            let offset = o.body.pos - head;
            (o.body.holder() == Some(hand) && !o.gun().is_some_and(|g| g.latch.stays()) && offset.length() < 0.95 && offset.y > -0.6
                && offset.dot(forward) < -0.12).then_some(*id)
        }) else { return };
        self.dismiss_object(hand, id);
    }

    /// The grip button is ours: its other events are nobody else's.
    pub fn owns_grip(&self, hand: usize) -> bool {
        self.gripping[hand]
    }

    pub fn grip_up(&mut self, hand: usize) {
        self.gripping[hand] = false;
        self.drop_handle(hand);
        if self.let_sent_go(hand) {
            return;
        }
        if self.drop_on_page(hand) || self.connect_aimed(hand) {
            return;
        }
        let mut let_go = Vec::new();
        for (id, o) in self.objects.iter_mut().filter(|(_, o)| o.body.holder() == Some(hand)) {
            if o.gun_mut().is_some_and(|g| g.latch.released()) {
                continue;
            }
            o.body.release(Some(self.eye));
            o.sent_by = Some(hand);
            if o.precious().is_some() || matches!(o.stuff, Stuff::Gizmo(_)) {
                // It is nowhere else, and doesn't fly away.
                o.body.stay();
            }
            let_go.push(*id);
            log::info!("[files] object {id} {}", if o.body.state == State::Resting { "placed" } else { "thrown" });
        }
        let_go.into_iter().for_each(|id| self.let_go_of(hand, id));
    }

    /// How far ahead of the hand it holds an object; `None` with an empty hand.
    pub fn held_ahead(&self, hand: usize) -> Option<f32> {
        self.objects.values().find(|o| o.body.holder() == Some(hand)).map(|o| o.body.ahead())
    }

    /// The thumbstick of a hand (x right, y forward). A flick back brings a file that is dragged with
    /// the laser into the hand. Holding an object, a flick forward sends a file to the surface that it
    /// is aimed at; else each flick forward or back moves it by a notch. Held back for longer, it starts a drag with this hand alone, and
    /// then chooses the node (right, left) or cancels (forward). Right opens the menu, or the settings
    /// of a gizmo that has some, and that then has the stick. In an open folder that is held or pointed at, and has more files than it
    /// shows, forward and back scroll. True: the stick is ours.
    pub fn stick(&mut self, hand: usize, stick: (f32, f32)) -> bool {
        let axis = |v: f32, was: i8| match v {
            v if v.abs() >= FLICK[0] => v.signum() as i8,
            v if v.abs() < FLICK[1] => 0,
            _ => was,
        };
        let was = self.flicked[hand];
        let now = (axis(stick.0, was.0), axis(stick.1, was.1));
        self.flicked[hand] = now;
        if self.laser_stick(hand, now.1 == -1 && was.1 != -1 && stick.1.abs() >= stick.0.abs()) {
            return true;
        }
        if let Some(s) = self.solo.as_mut().filter(|s| s.hand == hand) {
            let want = match now.0 {
                _ if s.node == Node::Output => s.node,
                1 => Node::Move,
                -1 => Node::Copy,
                _ => s.node,
            };
            if now.1 == 1 && was.1 != 1 {
                self.solo = None;
                self.taken_back = self.node.is_some();
                self.feel.push(Feel::Click(hand));
                log::info!("[files] drag cancelled");
            } else if now.0 != was.0 && want != s.node {
                s.node = want;
                s.waits = s.waits.or(Some(self.now));
                self.taken_back = self.node.is_some();
                self.feel.push(Feel::Click(hand));
            }
            return true;
        }
        let held = self.objects.iter().find(|(_, o)| o.body.holder() == Some(hand)).map(|(id, _)| *id);
        // The stronger direction counts, so that a push never does two things.
        let level = stick.0.abs() > stick.1.abs();
        if let Some(id) = self.menu.as_ref().map(|m| m.0).filter(|id| held == Some(*id) || self.before.0[hand].is_some_and(|p| p.0 == *id)) {
            self.back[hand] = None;
            let key = match (level, now) {
                (true, (1, _)) if was.0 != 1 => Key::Right,
                (true, (-1, _)) if was.0 != -1 => Key::Left,
                (false, (_, y @ (1 | -1))) => {
                    let begins = was.1 != y;
                    if !begins && self.now < self.repeat[hand] {
                        return true;
                    }
                    self.repeat[hand] = self.now + REPEAT[usize::from(!begins)];
                    if y == 1 { Key::Up } else { Key::Down }
                }
                _ => return true,
            };
            self.menu_key(hand, id, key);
            return true;
        }
        if self.gun_in(hand).is_some() {
            self.gun_stick(hand, was.0, if level { now.0 } else { 0 });
            return true;
        }
        if let Some(id) = held.filter(|_| level && now.0 == 1 && was.0 != 1) {
            self.back[hand] = None;
            // The list has a row for the ordinary menu.
            if self.objects[&id].has_settings() {
                self.open_settings(hand, id, false);
            } else {
                self.open_menu(hand, id);
            }
            return true;
        }
        if let Some(id) = held.filter(|id| level && now.0 == -1 && self.objects[id].show.is_some()) {
            // Left is free there: play, or pause.
            self.back[hand] = None;
            if was.0 != -1 {
                self.toggle_play(hand, id);
            }
            return true;
        }
        if let Some(o) = held.or(self.before.1[hand]).and_then(|id| self.objects.get_mut(&id))
            && let Some(f) = o.folder.as_mut().filter(|f| o.expanded && f.scrolls())
        {
            self.back[hand] = None;
            if !level && now.1 != 0 {
                (f.drive, o.scroller) = (-f32::from(now.1), hand);
            }
            return true;
        }
        if held.is_none() || now.1 != -1 {
            // Let go of soon enough: a flick.
            if self.back[hand].take().is_some()
                && let Some(o) = held.and_then(|id| self.objects.get_mut(&id))
                && o.body.push(false, self.handoff.aims[hand].stop)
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
            let node = match &self.objects[&object].stuff {
                Stuff::Gizmo(g) if !g.design.output || g.needs.is_some() => return true,
                Stuff::Gizmo(_) => Node::Output,
                _ => Node::Copy,
            };
            self.solo = Some(Solo { hand, object, node, waits: Some(f64::NEG_INFINITY) });
            return true;
        }
        if held.is_some() && now.1 != was.1 && now.1 == 1 && !level && self.send(hand) {
            return true;
        }
        let Some(o) = held.and_then(|id| self.objects.get_mut(&id)) else { return false };
        if now.1 != was.1 && now.1 == 1 && !level && o.body.push(true, self.handoff.aims[hand].stop) {
            self.feel.push(Feel::Click(hand));
        }
        true
    }

    // ---- the menu

    fn open_menu(&mut self, hand: usize, id: u32) {
        let Some(o) = self.objects.get_mut(&id).filter(|o| !o.busy) else { return };
        o.note = None;
        let name = (o.about.name.clone(), o.about.kind == Kind::Folder);
        self.writing = None;
        let mut menu = Menu::new(self.menu_items(id), name, self.now);
        menu.hand = hand;
        self.menu = Some((id, menu));
        self.ask_offers(id);
        self.feel.push(Feel::Click(hand));
        log::info!("[files] menu of object {id} opened");
    }

    /// The list of what a machine works on, or away with it.
    fn open_queue(&mut self, hand: usize, id: u32) {
        if self.menu.as_ref().is_some_and(|m| m.0 == id) {
            self.close_menu();
        }
        let Some(g) = self.gizmo(id) else { return };
        let empty = g.bars.is_empty();
        if let Some(m) = &mut g.machine {
            m.queue = !m.queue && !empty;
        }
        if empty {
            self.objects.get_mut(&id).unwrap().tell("Nothing is in its queue", false, self.now, NOTE_S);
        }
        self.feel.push(Feel::Click(hand));
    }

    /// What can be done with it now.
    fn menu_items(&self, id: u32) -> Vec<Item> {
        let moving = self.moves(id);
        let mut items = self.stuff_items(id, moving);
        let Some(o) = self.objects.get(&id) else { return items };
        // Before Dismiss and what follows it.
        let at = items.iter().position(|i| i.id == menu::PUT_AWAY).unwrap_or(items.len());
        if !o.moved.is_empty() {
            items.insert(at, menu::undo(o.moved.len()));
        }
        if o.holds_files() && !o.menu_proxy {
            items.insert(at, menu::contents(o.only_files));
        }
        items
    }

    fn stuff_items(&self, id: u32, moving: bool) -> Vec<Item> {
        let Some(o) = self.objects.get(&id) else { return Vec::new() };
        match &o.stuff {
            Stuff::Files => {
                let mut items = self.file_items(id);
                // An app may be about to move it: the trail would end at the other name.
                items.retain(|i| i.id != menu::RENAME || !moving && o.files.first().is_some_and(|f| f.file_name().is_some()));
                if let Some(warning) = o.precious()
                    && let Some(item) = items.iter_mut().find(|item| item.id == menu::PUT_AWAY)
                {
                    item.panel = Some(menu::Panel::Confirm {
                        title: "Dismiss this item?".into(),
                        detail: Some(menu::Detail::Text(warning.into())),
                    });
                }
                items
            }
            Stuff::Folder(_) | Stuff::Text(_) => menu::for_transient(o.precious()),
            Stuff::Gizmo(g) => {
                let mut items = menu::for_gizmo(&g.design.id, g.design.menu.iter().map(|m| [&m.id[..], &m.label, &m.icon]));
                if let Some(warning) = o.precious() {
                    items[0].panel = Some(menu::Panel::Confirm { title: "Dismiss this item?".into(), detail: Some(menu::Detail::Text(warning.into())) });
                }
                items
            }
        }
    }

    /// The list of a gizmo's settings, in place of its menu. `at_more`: back from that.
    fn open_settings(&mut self, hand: usize, id: u32, at_more: bool) {
        let now = self.now;
        let Some(o) = self.objects.get_mut(&id).filter(|o| !o.busy) else { return };
        let Stuff::Gizmo(g) = &o.stuff else { return };
        let settings = g.settings().to_vec();
        if settings.is_empty() {
            return self.close_menu();
        }
        // With one button for both, they are one list.
        let one = printer::deck(o).is_some();
        o.note = None;
        self.writing = None;
        let own = one.then(|| self.menu_items(id));
        self.menu = Some((id, Menu::of_settings(settings, own, at_more, now)));
        self.feel.push(Feel::Click(hand));
        log::info!("[files] settings of object {id} opened");
    }

    /// An app was asked to move a file of this object, something in it, or a folder it is in.
    fn moves(&self, id: u32) -> bool {
        let files = self.objects.get(&id).map_or(&[][..], |o| &o.files);
        self.objects.values().filter(|o| o.moving.is_some()).flat_map(|o| &o.files).any(|m| files.iter().any(|f| f.starts_with(m) || m.starts_with(f)))
    }

    pub(super) fn close_menu(&mut self) {
        if let Some((id, _)) = self.menu.take() {
            log::info!("[files] menu of object {id} closed");
        }
    }

    fn menu_key(&mut self, hand: usize, id: u32, key: Key) {
        let now = self.now;
        if let Some((_, m)) = self.menu.as_mut().filter(|m| m.0 == id) {
            (m.interacted, m.nearest) = (now, f32::INFINITY);
            let outcome = m.key(key, now);
            self.follow_up(hand, id, outcome);
        }
    }

    /// The active field or editor for Halcyon's keyboard.
    pub fn text_box(&self) -> Option<u64> {
        self.input_box().or_else(|| Some(self.objects.get(&self.writing?)?.text_box()?.id))
    }

    /// A focused menu input, such as Rename or a gizmo's text input, takes dictation from anywhere.
    pub fn input_box(&self) -> Option<u64> {
        self.menu.as_ref().and_then(|(_, m)| Some(m.text.as_ref()?.id))
    }

    /// An editable sheet must be directly under the laser to receive dictation.
    pub fn aimed_text(&self, hand: usize) -> Option<(u32, u64)> {
        // Text sheets use the whole front as their cursor-placement button.
        // On a machine the nodes are large, and one speaks to all of it.
        let node = self.on_node[hand].filter(|(id, _)| self.objects.get(id).is_none_or(|o| printer::deck(o).is_none()));
        if node.is_some() || self.on_part[hand].is_some_and(|(_, part)| !matches!(part, Part::Button(0) | Part::Print | Part::Queue)) {
            return None;
        }
        let id = self.over[hand]?;
        if self.listener(hand) == Some(id) {
            return Some((id, SPOKEN));
        }
        let o = self.objects.get(&id).filter(|o| o.body.real() && o.can_edit() && !o.busy)?;
        Some((id, o.text_box()?.id))
    }

    /// Deliver to the same editor even if the laser has moved during transcription.
    pub fn said_to_sheet(&mut self, id: u32, editor: u64, text: &str) -> bool {
        if editor == SPOKEN {
            return match self.tell_gizmo(id, 1, text) {
                Ok(()) => true,
                Err(why) => {
                    self.tell(id, &why);
                    false
                }
            };
        }
        let Some(o) = self.objects.get_mut(&id).filter(|o| o.body.real() && o.can_edit() && !o.busy) else { return false };
        let sheet = match &mut o.stuff {
            Stuff::Text(sheet) => Some(sheet),
            _ if o.expanded => o.editor.as_mut(),
            _ => None,
        };
        let Some(sheet) = sheet.filter(|sheet| sheet.id == editor) else { return false };
        sheet.say(text);
        o.refresh_text_dirty();
        self.reshape(id);
        true
    }

    /// The open text gizmo.
    fn sheet(&mut self) -> Option<(u32, &mut TextBox)> {
        let id = self.writing.filter(|_| self.menu.as_ref().is_none_or(|m| m.1.text.is_none()))?;
        let o = self.objects.get_mut(&id)?;
        if !o.can_edit() { return None; }
        match &mut o.stuff {
            Stuff::Text(t) => Some((id, t)),
            _ => Some((id, o.editor.as_mut()?)),
        }
    }

    fn save_text(&mut self, hand: usize, id: u32) {
        let Some(o) = self.objects.get_mut(&id).filter(|o| o.show_save() && !o.saving_text) else { return };
        let Some(body) = o.text_box().map(TextBox::text) else { return };
        if let Some(origin) = o.text_origin.clone() {
            o.saving_text = true;
            self.desk.run(After::SaveText { object: id }, move || {
                let result = text::disk::save(&origin, &body, false).map_err(|e| e.to_string());
                Did::TextSaved(body, result)
            });
            self.feel.push(Feel::Click(hand));
        }
    }

    /// A key for the open text box.
    pub fn typed(&mut self, key: &Typed) {
        if let Some((id, sheet)) = self.sheet() {
            sheet.key(key);
            self.objects.get_mut(&id).unwrap().refresh_text_dirty();
            if *key == Typed::Escape {
                self.writing = None;
            }
            self.reshape(id);
        } else if let Some((id, m)) = &mut self.menu {
            m.interacted = self.now;
            let (id, outcome) = (*id, m.typed(key));
            self.follow_up(1, id, outcome);
        }
    }

    /// Dictation for a text box; false if that one is no longer open.
    pub fn said(&mut self, text_box: u64, text: &str) -> bool {
        let open = self.text_box() == Some(text_box);
        if let Some((id, sheet)) = self.sheet().filter(|_| open) {
            sheet.say(text);
            self.objects.get_mut(&id).unwrap().refresh_text_dirty();
            self.reshape(id);
        } else if let Some((_, menu)) = self.menu.as_mut().filter(|_| open)
            && let Some(t) = menu.text.as_mut()
        {
            menu.interacted = self.now;
            t.say(text);
        }
        open
    }

    /// The name in the box is confirmed. The box stays until the file has it.
    fn rename(&mut self, id: u32, name: &str) {
        let (Some(o), Some((_, m))) = (self.objects.get_mut(&id), &mut self.menu) else { return };
        let Some(text) = m.text.as_mut().filter(|_| !o.busy) else { return };
        match name::check(name) {
            Err(why) => text.message = Some((why.into(), true)),
            Ok(name) if name == o.about.name => self.close_menu(),
            Ok(name) if !matches!(o.stuff, Stuff::Files) => {
                o.given = Some(name);
                o.reshape();
                self.close_menu();
            }
            Ok(name) => {
                o.busy = true;
                text.message = Some(("Renaming".into(), false));
                self.actions.rename(id, o.files[0].clone(), name);
                log::info!("[files] Rename for object {id}");
            }
        }
    }

    /// Asks for the name of a new folder in this one, beside the button at `at`. Again: takes that away.
    fn ask_folder(&mut self, hand: usize, folder: PathBuf, name: &str, at: Vec3) {
        if self.menu.as_ref().is_some_and(|m| m.1.makes_folder()) {
            return self.close_menu();
        }
        self.open_proxy(hand, folder, Kind::Folder, at, browser::PAGE);
        let Some((id, m)) = &mut self.menu else { return };
        *m = Menu::new_folder(name, self.now);
        m.hand = hand;
        // The button is at the page's right edge: the box hangs below it, to the left.
        let (o, eye) = (self.objects.get_mut(id).unwrap(), self.eye);
        if let [_, Some((side, center, _))] = o.beside(Some(m)) {
            let by = Vec3::new(-center.x - side.half_m().x, -center.y - side.half_m().y - BELOW_BUTTON, 0.0);
            o.body.pos += o.body.shown_rot(eye) * by;
        }
    }

    /// The name of a new folder is confirmed. The box stays until it is there.
    fn create_folder(&mut self, id: u32, name: &str) {
        let (Some(o), Some((_, m))) = (self.objects.get_mut(&id), &mut self.menu) else { return };
        let Some(text) = m.text.as_mut().filter(|_| !o.busy) else { return };
        match name::check(name) {
            Err(why) => text.message = Some((why.into(), true)),
            Ok(name) => {
                o.busy = true;
                text.message = Some(("Creating".into(), false));
                self.actions.new_folder(id, o.files[0].clone(), name);
            }
        }
    }

    /// The trigger went down with the hand at a menu or a three-dot button; true if it was.
    pub fn press(&mut self, hand: usize) -> bool {
        self.clicked = hand;
        let on = self.on_part[hand];
        // Anywhere else it closes the menu of a file in the file manager, and does what it does there.
        // A name is typed on a keyboard that is pressed too.
        if self.menu.as_ref().is_some_and(|(id, m)| m.text.is_none() && on.is_none_or(|p| p.0 != *id) && self.objects.get(id).is_some_and(|o| o.menu_proxy)) {
            self.close_menu();
        }
        let Some((id, part)) = on else { return false };
        let now = self.now;
        if let Some((_, menu)) = self.menu.as_mut().filter(|m| m.0 == id) {
            menu.interacted = now;
        }
        match (part, &mut self.menu) {
            (Part::Print, _) => self.activate(hand, id),
            (Part::Queue, _) => self.open_queue(hand, id),
            (Part::Dots, Some((open, m))) if *open == id && m.alone.is_none() && printer::deck(&self.objects[&id]).is_some() => {
                self.close_menu();
                self.feel.push(Feel::Click(hand));
            }
            // It has one button for both.
            (Part::Dots, _) if printer::deck(&self.objects[&id]).is_some() && self.objects[&id].has_settings() => self.open_settings(hand, id, false),
            (Part::Dots, _) if printer::deck(&self.objects[&id]).is_some() => self.open_menu(hand, id),
            (Part::Dots | Part::Settings, Some((open, m))) if *open == id && m.settings.is_some() == (part == Part::Settings) => {
                self.close_menu();
                self.feel.push(Feel::Click(hand));
            }
            (Part::Dots, _) => self.open_menu(hand, id),
            (Part::Settings, _) => self.open_settings(hand, id, false),
            (Part::Button(i), _) => self.press_button(hand, id, i),
            (Part::Crop(handle), _) => self.take_handle(hand, id, handle),
            (Part::Save, _) => self.save_text(hand, id),
            (Part::Player(b), _) => self.press_player(hand, id, b),
            (Part::Bar(bar), _) => self.press_bar(hand, id, bar),
            (Part::FolderUp, _) => {
                if let Some(parent) = self.objects[&id].parent_folder().map(Path::to_path_buf) {
                    self.browse_folder(id, parent);
                    self.feel.push(Feel::Click(hand));
                }
            }
            (Part::Item(i), Some((_, m))) => {
                let outcome = m.press_item(i, now);
                self.follow_up(hand, id, outcome);
            }
            (Part::Answer(i), Some((_, m))) => {
                m.hover_answer(i);
                let outcome = m.key(Key::Select, now);
                self.follow_up(hand, id, outcome);
            }
            _ => {}
        }
        true
    }

    fn follow_up(&mut self, hand: usize, id: u32, outcome: Outcome) {
        match outcome {
            Outcome::Nothing => return,
            Outcome::Moved => {}
            Outcome::Refused => return self.feel.push(Feel::Refuse(hand)),
            Outcome::Close if self.menu.as_ref().is_some_and(|m| m.1.from_settings) => return self.open_settings(hand, id, true),
            Outcome::Close => self.close_menu(),
            Outcome::Chosen(Chosen { item, source: Source::Halcyon, .. }) if item == menu::MORE => {
                self.open_menu(hand, id);
                if let Some((_, m)) = &mut self.menu {
                    m.from_settings = m.settings.is_none();
                }
                return;
            }
            Outcome::Chosen(Chosen { item, choice: Some(choice), .. }) if self.menu.as_ref().is_some_and(|m| m.1.settings.is_some()) => {
                // The list stays.
                self.menu.as_mut().unwrap().1.back();
                self.set(id, item, choice);
            }
            Outcome::Chosen(Chosen { item, choice: Some(name), source: Source::Halcyon }) if item == menu::RENAME => self.rename(id, &name),
            Outcome::Chosen(Chosen { item, choice: Some(name), .. }) if item == menu::NEW_FOLDER => self.create_folder(id, &name),
            Outcome::Chosen(Chosen { item, choice, source: Source::Halcyon }) if item == menu::INPUT => {
                let input = self.menu.as_ref().and_then(|m| m.1.alone);
                self.close_menu();
                if let Some(i) = input {
                    self.entered(id, i, choice.unwrap_or_default());
                }
            }
            Outcome::Chosen(chosen) => {
                self.close_menu();
                match &chosen.source {
                    Source::Halcyon => {
                        self.carry_out(hand, id, &chosen.item);
                        if chosen.item == menu::PUT_AWAY {
                            // That has a feel of its own.
                            return;
                        }
                    }
                    Source::Added(_) if self.gizmo(id).is_some() => self.gizmo_item(id, &chosen.item),
                    Source::Added(_) => self.begin_errand(hand, id, chosen),
                }
            }
        }
        self.feel.push(Feel::Click(hand));
    }

    /// One of Halcyon's own items.
    fn carry_out(&mut self, hand: usize, id: u32, item: &str) {
        let now = self.now;
        if item == menu::CROP {
            return self.crop_item(id);
        }
        if item == menu::UNDO {
            return self.move_back(id);
        }
        if item == menu::OPEN
            && let Some((from, folder)) = self.objects.get(&id).filter(|o| o.menu_proxy && o.is_folder()).and_then(|o| o.source.clone())
        {
            // Where it was pressed, like a click.
            return if from == browser::PAGE { self.browser.visit_here(folder, now) } else { self.browse_folder(from, folder) };
        }
        let Some(o) = self.objects.get_mut(&id) else { return };
        let (job, text) = match item {
            menu::CONTENTS => {
                o.only_files = !o.only_files;
                let text = o.places(None);
                o.tell(&text, false, now, NOTE_S);
                return self.feel.push(Feel::Click(hand));
            }
            menu::OPEN => (Job::Open, "Opening"),
            menu::SHOW => (Job::Show, "Opening Files"),
            menu::TRASH => (Job::Trash, "Moving to trash"),
            menu::PUT_AWAY => {
                o.body.vanish(now);
                self.feel.push(if o.menu_proxy { Feel::Click(hand) } else { Feel::Dismiss { hand: Some(hand), pulse: true } });
                return log::info!("[files] object {id} put away");
            }
            _ => return,
        };
        o.busy = job == Job::Trash;
        if o.busy {
            o.sent_by = Some(hand);
        }
        o.tell(text, false, now, if o.busy { f64::INFINITY } else { NOTE_S });
        self.temp.used(&o.files);
        self.actions.start(id, job, o.files.clone());
        log::info!("[files] {job:?} for object {id}");
    }

    /// Jobs that are over since the last frame.
    fn finish_actions(&mut self, now: f64) {
        for done in self.actions.done().collect::<Vec<_>>() {
            log::info!("[files] {:?} for object {} {}", done.job, done.object, if done.problem.is_none() { "done" } else { "failed" });
            let hand = self.objects.get(&done.object).and_then(|o| o.sent_by);
            if let Some(o) = self.objects.get_mut(&done.object) {
                match done.job {
                    Job::Trash => (o.busy, o.note) = (false, None),
                    Job::Rename | Job::NewFolder => o.busy = false,
                    Job::Open | Job::Show => {}
                }
                let text = self.menu.as_mut().filter(|m| m.0 == done.object && matches!(done.job, Job::Rename | Job::NewFolder)).and_then(|(_, m)| m.text.as_mut());
                match (&done.problem, text) {
                    (Some(problem), Some(text)) => text.message = Some((problem.clone(), true)),
                    (Some(problem), None) => o.tell(problem, true, now, PROBLEM_S),
                    (None, Some(_)) => self.menu = None,
                    (None, None) => {}
                }
            }
            if let Some((from, to)) = &done.renamed {
                self.now_at(from, to);
            }
            self.browser.touch();
            let gone = |p: &Path| done.trashed.iter().any(|t| p.starts_with(t));
            if done.trashed.is_empty() {
                continue;
            }
            // Others may stand for the same file, or show it in their folder.
            let (mut fewer, mut lists, mut went) = (Vec::new(), Vec::new(), false);
            for (id, o) in &mut self.objects {
                if let Stuff::Folder(files) = &mut o.stuff {
                    files.retain(|f| !gone(&f.path));
                    lists.push(*id);
                }
                if !matches!(o.stuff, Stuff::Files) {
                    continue;
                }
                let before = o.files.len();
                o.files.retain(|f| !gone(f));
                if o.files.is_empty() {
                    went |= o.body.real();
                    o.body.vanish(now);
                } else if o.files.len() < before {
                    fewer.push(*id);
                } else if o.folder.iter().flat_map(|f| &f.files).any(|f| gone(&f.entry.path)) {
                    self.loader.ask(*id, &o.files[0], What::List);
                }
            }
            if went {
                self.feel.push(Feel::Dismiss { hand, pulse: false });
            }
            fewer.into_iter().for_each(|id| self.look_up(id));
            lists.into_iter().for_each(|id| self.relist(id));
        }
    }

    /// A, X or the trigger of a hand that holds an object: selects in its menu, if that is open.
    pub fn press_held(&mut self, hand: usize) {
        match self.held_press(hand) {
            Some((id, HeldPress::Select)) => self.menu_key(hand, id, Key::Select),
            Some((id, HeldPress::Write)) => self.write(hand, id),
            Some((id, HeldPress::Run)) => self.activate(hand, id),
            Some((_, HeldPress::Toggle)) => self.toggle_picture(hand),
            None => {}
        }
    }

    /// Which object that is for, and what it does. The hints say the same.
    fn held_press(&self, hand: usize) -> Option<(u32, HeldPress)> {
        let (id, o) = self.objects.iter().find(|(_, o)| o.body.holder() == Some(hand))?;
        Some((*id, match o.stuff {
            _ if self.menu.as_ref().is_some_and(|m| m.0 == *id) => HeldPress::Select,
            Stuff::Text(_) => HeldPress::Write,
            Stuff::Gizmo(_) => HeldPress::Run,
            _ => HeldPress::Toggle,
        }))
    }

    /// The full picture or the files of a folder, or the object again.
    fn toggle_picture(&mut self, hand: usize) {
        let Some((id, o)) = self.objects.iter_mut().find(|(_, o)| o.body.holder() == Some(hand)) else { return };
        let known = matches!(o.stuff, Stuff::Folder(_));
        let folder = o.is_folder() || known;
        self.temp.used(&o.files);
        if !folder && player::plays(o.about.kind, &o.files) {
            let id = *id;
            return self.toggle_player(hand, id);
        }
        if !folder && o.opens_as_text() && let [path] = o.files.as_slice() {
            if o.expanded && o.text_dirty() {
                o.tell("Save your changes before closing", true, self.now, PROBLEM_S);
                return;
            }
            o.expanded = !o.expanded;
            if !o.expanded {
                if self.writing == Some(*id) { self.writing = None; }
                o.editor = None;
                o.text_origin = None;
                o.loading_text = None;
            } else {
                let (object, path) = (*id, path.clone());
                self.jobs += 1;
                let job = self.jobs;
                o.loading_text = Some(job);
                self.desk.run(After::OpenText { object, path: path.clone(), job }, move || Did::TextOpened(text::disk::load(&path)));
            }
            o.reshape();
            self.feel.push(Feel::Click(hand));
            return;
        }
        if o.small.is_none() && !folder {
            return;
        }
        o.expanded = !o.expanded;
        if known {
            // It is all in memory.
        } else if o.expanded && folder {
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
    pub fn start_drag(&mut self, hand: usize, _now: f64) -> bool {
        if self.press_page(hand) {
            return true;
        }
        if let Some((folder, tile)) = self.on_tile[hand] {
            let o = &self.objects[&folder];
            let Some(entry) = o.open_folder().and_then(|f| f.files.get(tile)).map(|f| f.entry.clone()) else { return false };
            let Some(origin) = o.page(None, &[]).and_then(|p| p.center(tile)) else { return false };
            let start = self.tile_aim[hand].unwrap_or(origin);
            self.tile_drag = Some(TileDrag { hand, folder, entry, origin, start, at: start, moved: false, since: self.now });
            return true;
        }
        self.on_node[hand].is_some_and(|(id, node)| self.drag_node(hand, id, node))
    }

    /// Keep the drag flat until its laser crosses the folder's frame.
    pub fn drag_in_folder(&mut self, hand: usize, aim: Pose, now: f64) {
        let Some(drag) = self.tile_drag.as_mut().filter(|d| d.hand == hand) else {
            if let Some(node) = self.node.as_ref().filter(|n| n.hand == hand && n.out.is_some()) {
                self.tile_returned = self.objects.get(&node.object).filter(|o| o.body.real() && o.expanded)
                    .is_some_and(|o| o.body.beside(aim, Vec3::ZERO, o.body.half, self.eye).is_some());
            }
            return;
        };
        let Some(o) = self.objects.get(&drag.folder).filter(|o| o.body.real() && o.expanded) else {
            self.tile_drag = None;
            return;
        };
        if let Some((_, at)) = o.body.beside(aim, Vec3::ZERO, o.body.half, self.eye) {
            drag.at = at;
            drag.moved |= at.distance(drag.start) > TILE_DRAG;
            return;
        }
        let drag = self.tile_drag.take().unwrap();
        let from = o.body.place(drag.at.extend(0.02), self.eye);
        let path = drag.entry.path;
        let files = vec![path.clone()];
        if self.open {
            self.arm(files.clone(), Action::Copy);
        }
        self.armed = None;
        self.end_pull(0.0);
        let out = self.add(files, from, Some(self.eye), State::Transient { hand, tip: None }, now, Some((drag.folder, path)));
        self.tile_returned = false;
        self.node = Some(NodeDrag { out: Some(out), ..NodeDrag::new(hand, drag.folder, Node::Copy, now).offers() });
        self.feel.push(Feel::Click(hand));
    }

    fn finish_folder_press(&mut self, drag: TileDrag) {
        if drag.moved {
            return;
        }
        let Some(o) = self.objects.get(&drag.folder).filter(|o| o.body.real() && o.expanded) else { return };
        if drag.entry.kind == Kind::Folder {
            self.browse_folder(drag.folder, drag.entry.path);
            self.feel.push(Feel::Click(drag.hand));
        } else {
            let at = o.body.place(drag.origin.extend(0.02), self.eye);
            let path = drag.entry.path;
            self.open_proxy(drag.hand, path, drag.entry.kind, at, drag.folder);
        }
    }

    /// The menu of a file or folder that is no object itself, but in the page or an open folder.
    fn open_proxy(&mut self, hand: usize, path: PathBuf, kind: Kind, at: Vec3, from: u32) {
        let id = self.add(vec![path.clone()], at, Some(self.eye), State::Resting, self.now, Some((from, path)));
        let o = self.objects.get_mut(&id).unwrap();
        o.menu_proxy = true;
        if kind == Kind::Folder {
            // A click opens it, so the disk may not have said yet that it is one.
            (o.about.kind, o.about.label) = (kind, "Folder".into());
            o.reshape();
        }
        self.open_menu(hand, id);
    }

    /// The trigger is held on a folder, or on a file of the page, and doesn't drag it: its menu opens.
    /// Letting go does nothing then.
    fn hold_folder(&mut self) {
        let now = self.now;
        if let Some((hand, entry, at)) = self.held_on_page(now - FOLDER_HOLD) {
            return self.open_proxy(hand, entry.path, entry.kind, at, browser::PAGE);
        }
        let Some(d) = self.tile_drag.take_if(|d| !d.moved && d.entry.kind == Kind::Folder && now - d.since >= FOLDER_HOLD) else { return };
        if let Some(o) = self.objects.get(&d.folder).filter(|o| o.body.real() && o.expanded) {
            let at = o.body.place(d.origin.extend(0.02), self.eye);
            self.open_proxy(d.hand, d.entry.path, Kind::Folder, at, d.folder);
        }
    }

    fn browse_folder(&mut self, id: u32, path: PathBuf) {
        let Some(o) = self.objects.get_mut(&id).filter(|o| !o.busy && o.moving.is_none()) else { return };
        for image in o.small.take().into_iter().chain(o.full.take()).map(|p| p.0)
            .chain(o.folder.take().iter().flat_map(|f| f.pictures().cloned()))
        {
            self.icons.drop_cover(&image);
        }
        o.files = vec![path.clone()];
        o.stuff = Stuff::Files;
        o.source = None;
        o.given = None;
        o.note = None;
        o.asked = None;
        o.about = preview::at_first(&o.files, None);
        o.about.kind = Kind::Folder;
        o.folder = Some(Folder::new(Listing { entries: Vec::new(), total: 0, readable: true }));
        self.loader.want(id, Vec::new());
        self.loader.ask(id, &path, What::List);
        self.look_up(id);
    }

    /// The dashboard was hidden or lost the controllers: nothing stays in a hand.
    pub fn let_go(&mut self, now: f64) {
        for hand in 0..2 {
            self.gripping[hand] = false;
            self.release_bar(hand);
            self.drop_handle(hand);
        }
        (self.solo, self.back, self.menu, self.writing) = (None, [None; 2], None, None);
        self.end_handoff();
        self.meets = [None, None];
        self.tile_drag = None;
        self.browser.drop_press();
        self.point_at_nothing();
        for o in self.objects.values_mut().filter(|o| o.body.holder().is_some()) {
            o.body.state = State::Resting;
        }
        self.released(now, true, None);
        self.guns_down();
    }

    /// Centre of a file in view of the `n`th object, if it is an open folder (`halcyonctl aim`).
    pub fn aim_tile(&self, n: usize, tile: usize) -> Option<Vec3> {
        let o = self.objects.values().filter(|o| o.body.real()).nth(n)?;
        Some(o.body.place(o.page(None, &[])?.center(tile)?.extend(0.0), self.eye))
    }

    /// The three-dot button of the `n`th object (`second`: its settings button), or an item of its open menu, or an answer in the
    /// second panel (`halcyonctl aim`).
    pub fn aim_menu(&self, n: usize, second: bool, part: Option<usize>) -> Option<Vec3> {
        let (id, o) = self.objects.iter().filter(|(_, o)| o.body.real()).nth(n)?;
        let Some(part) = part else { return Some(o.body.place(if second { o.body.settings_at()? } else { o.body.dots_at() }, self.eye)) };
        let (_, m) = self.menu.as_ref().filter(|m| m.0 == *id)?;
        let (side, center, _) = o.beside(Some(m))[usize::from(second)].take()?;
        Some(o.body.place(center + side.center(part)?.extend(0.0), self.eye))
    }

    /// A button on the `n`th object, a gizmo (`halcyonctl aim`).
    pub fn aim_button(&self, n: usize, i: usize) -> Option<Vec3> {
        let o = self.objects.values().filter(|o| o.body.real()).nth(n)?;
        if let Some(at) = o.aim_strip(i) {
            return Some(o.body.place(at, self.eye));
        }
        if let Some(at) = printer::button(o, i) {
            return Some(o.body.place(at, self.eye));
        }
        let f = o.face(self.now, &|_| Glow::Idle, None)?;
        Some(o.body.place(f.button_center(i)?.extend(if f.crop.is_some() { o.body.gap } else { 0.0 }), self.eye))
    }

    /// The button of a bar above the `n`th object, a gizmo (`halcyonctl aim`).
    pub fn aim_bar(&self, n: usize, i: usize) -> Option<Vec3> {
        let o = self.objects.values().filter(|o| o.body.real()).nth(n)?;
        let (stack, center) = o.stack_above(None)?;
        Some(o.body.place(center + stack.button(i)?.extend(0.0), self.eye))
    }

    /// A node of the `n`th object, or its centre (`halcyonctl aim`).
    pub fn aim_point(&self, n: usize, node: Option<Node>) -> Option<Vec3> {
        self.objects.values().filter(|o| o.body.real()).nth(n).map(|o| node.map_or(o.body.pos, |a| o.body.node(a, self.eye)))
    }

    // ---- drawing

    /// Brings the panels in line with the objects. Returns the opacity of each panel that is
    /// not opaque.
    pub fn fade_in_front_of_keyboard(&mut self, rays: &[Option<(Pose, f32)>; 2]) {
        self.keyboard_rays = *rays;
    }

    pub fn sync(&mut self, retained: &mut Retained, eye: Vec3, now: f64) -> HashMap<PanelId, f32> {
        self.play(now);
        let mut out = Output::default();
        let mut opacity = HashMap::new();
        // The node that a drag comes from, or soon will.
        let source = |id: u32, o: &Object, a: Node| {
            if let Some(s) = self.solo.as_ref().filter(|s| s.object == id) {
                return s.node == a;
            }
            let hint = o.body.holder().and_then(|h| self.back[h]).is_some_and(|t| self.now - t >= SOLO_HINT);
            self.node.as_ref().is_some_and(|n| n.object == id && n.node == a && n.out.is_none()) || matches!(a, Node::Copy | Node::Output) && hint && self.dnd.is_some() && self.open
        };
        let glows: Vec<Vec<(Node, Glow)>> = self.objects.iter().map(|(id, o)| o.body.ports().into_iter().map(|(n, _)| (n, if source(*id, o, n) { Glow::Lit } else { self.glow(*id, n) })).collect()).collect();
        let joining: Vec<u32> = self.meets.iter().flatten().filter(|m| m.inputs.len() == 1).flat_map(|m| [m.item, m.to]).collect();
        let mut drops: Vec<_> = self.meets.iter().flatten().filter(|m| m.inputs.is_empty())
            .map(|m| (Some(m.item), m.to, if m.moves { Action::Move } else { Action::Copy })).collect();
        if let Some(p) = &self.pull && let (Some(item), Some((folder, action))) = (p.object, p.folder) {
            drops.push(((action == Action::Copy).then_some(item), folder, action));
        }
        for hand in 0..2 {
            if let (Some((item, Node::Copy)), Some(wire::Over { object: folder, fit: wire::Fit::Yes, .. })) =
                (self.wire_source(hand), &self.caught[hand])
                && self.copy_target(item, *folder)
            {
                drops.push((Some(item), *folder, Action::Copy));
            }
        }
        for s in self.handoff.sent.iter().flatten() {
            // A gizmo's node lights up instead.
            if let Some(handoff::Surface::Object(folder)) = s.to
                && self.input_taking(s.object, folder, None).is_none()
            {
                drops.push((Some(s.object), folder, if self.copy_target(s.object, folder) { Action::Copy } else { Action::Move }));
            }
        }
        // Over the file manager page, and from there straight over a folder: always a move.
        drops.extend((0..2).filter_map(|h| self.page_drop(h)).map(|(id, action, _)| (Some(id), browser::PAGE, action)));
        if let Some((n, Some(over))) = self.node.as_ref().filter(|n| n.object == browser::PAGE).map(|n| (n, &self.caught[n.hand]))
            && let Some(id) = n.out.filter(|id| over.fit == wire::Fit::Yes && self.move_target(*id, over.object).is_some())
        {
            drops.push((Some(id), over.object, Action::Move));
        }
        drops.extend(self.gun_drops().into_iter().map(|(folder, moved)| (None, folder, if moved { Action::Move } else { Action::Copy })));
        let mut guns = self.gun_faces();
        let pulse = ((0.5 + 0.5 * (now * std::f64::consts::TAU * 1.5).sin()) * 7.0).round() as u8 + 1;
        // Files of folders whose objects are in a hand.
        let held: Vec<(u32, PathBuf)> = self.objects.values().filter(|o| matches!(o.body.state, State::Held { .. } | State::Transient { .. })).filter_map(|o| o.source.clone()).collect();
        let handles: Vec<Vec<crop::Handle>> = self.objects.keys().map(|id| self.lit_handles(*id)).collect();
        let emptied = (0..2).filter_map(|h| self.wire_source(h)).find(|(_, n)| *n == Node::Contents).map(|(id, _)| id);
        for (((&id, o), glows), handles) in self.objects.iter_mut().zip(glows).zip(handles) {
            let glow = |node| glows.iter().find(|g| g.0 == node).map_or(Glow::Idle, |g| g.1);
            let mut node_lit = [Node::Copy, Node::Move].map(glow);
            let mut contents = glow(Node::Contents);
            let mut drop_glow = None;
            for &(item, folder, action) in &drops {
                if item == Some(id) && emptied == Some(id) {
                    contents = Glow::Pulse(pulse);
                } else if item == Some(id) {
                    node_lit[if action == Action::Copy { 0 } else { 1 }] = Glow::Pulse(pulse);
                }
                if item == Some(id) || folder == id {
                    drop_glow = Some((action, pulse));
                }
            }
            let menu = self.menu.as_ref().filter(|m| m.0 == id).map(|m| &m.1);
            let round = |part, open: bool| if open { Dots::Open } else if self.on_part.contains(&Some((id, part))) { Dots::Lit } else { Dots::Idle };
            let dots = round(Part::Dots, menu.is_some_and(|m| m.settings.is_none()));
            let tile = self.on_tile.iter().flatten().find(|t| t.0 == id).map(|t| t.1);
            let out_of_it: Vec<&Path> = held.iter().filter(|h| h.0 == id).map(|h| h.1.as_path()).collect();
            let lit = [0, 1].into_iter().any(|h| self.grip[h] == Some(id) && !matches!(self.on_part[h], Some((_, Part::Item(_) | Part::Answer(_))) | Some((_, Part::Crop(crop::Handle { x: 1 | -1, .. } | crop::Handle { y: 1 | -1, .. })))));
            let mut page = o.page(tile, &out_of_it);
            if let Some(p) = &mut page {
                p.drag = self.tile_drag.as_ref().filter(|d| d.folder == id).map(|d| d.at);
            }
            let mut view = o.view(lit, node_lit, dots, page);
            view.contents = view.contents.map(|_| contents);
            if !o.files.is_empty() && o.files.iter().all(|f| self.temp.holds(f)) {
                view.mark = Some(Mark::Temporary);
            }
            view.settings = o.body.settings.filter(|_| view.dots.is_some()).map(|up| (round(Part::Settings, menu.is_some_and(|m| m.settings.is_some())), up));
            view.joins = joining.contains(&id);
            view.drop_glow = drop_glow;
            view.save_lit = self.on_part.contains(&Some((id, Part::Save)));
            if let Some(t) = &mut view.text {
                t.1 = self.writing == Some(id);
            }
            let button = self.on_part.iter().flatten().find_map(|p| if let (at, Part::Button(b)) = p { (*at == id).then_some(*b) } else { None });
            view.face = o.face(now, &glow, button);
            if let Some(c) = view.face.as_mut().and_then(|f| f.crop.as_mut()) {
                c.lit.clone_from(&handles);
            }
            let part = self.on_part.iter().flatten().find(|p| p.0 == id).map(|p| p.1);
            let deck = printer::view(o, &glow, part, menu, now);
            let fresh = (deck.is_none() && o.drawn.as_ref() != Some(&view)).then(|| self.look.sheets(&view));
            let over_keyboard = self.keyboard_rays.iter().flatten().any(|(ray, distance)| {
                o.body.beside(*ray, Vec3::ZERO, o.body.half, eye).is_some_and(|(t, _)| t < *distance)
            });
            let alpha = o.body.presence(now) * if matches!(o.body.state, State::Transient { .. }) { TRANSIENT_OPACITY } else { 1.0 }
                * if over_keyboard { 0.38 } else { 1.0 };
            let rot = o.body.shown_rot(eye);
            let mut lists: [Option<DisplayList>; SHEETS as usize] = fresh.map_or([const { None }; SHEETS as usize], |l| l.map(Some));
            let mut stands = None;
            if let Some(mut face) = guns.remove(&id) {
                face.dots = dots;
                let gun = gun::sheets(o, face, &mut self.look, eye, now);
                (lists, stands) = (gun.0, Some(gun.1));
            }
            if let Some(deck) = deck {
                let deck = printer::sheets(o, deck, &mut self.look, eye, now);
                (lists, stands) = (deck.0, Some(deck.1));
            }
            for k in 0..SHEETS {
                let panel = PanelId(id * PANELS + k);
                if o.menu_proxy {
                    opacity.insert(panel, 0.0);
                } else if alpha < 1.0 {
                    opacity.insert(panel, alpha);
                }
                let placement = Placement::Stage(proto_pose(o.body.pos + rot * Vec3::Z * (k as f32 - 1.0) * o.body.gap * o.body.scale, rot));
                let placement = stands.map_or(placement, |s| Placement::Stage(proto_pose(s[k as usize].0, s[k as usize].1)));
                out.panels.push(match lists[k as usize].take() {
                    Some(display) => PanelUpdate::Set { id: panel, desc: PanelDesc { width_m: look::width_m(&display), placement, display, interactive: false, accepts: Vec::new() } },
                    None => PanelUpdate::Place { id: panel, placement },
                });
            }
            o.drawn = Some(view);
            self.stage.draw(id, o, eye, alpha, &self.on_part, &mut self.look, &mut out, &mut opacity);
            for (k, mut new) in o.beside(menu).into_iter().enumerate() {
                if menu.is_none() && let Some((Side { content: look::Content::Asks { lit, .. }, .. }, ..)) = &mut new {
                    *lit = button;
                }
                let panel = PanelId(id * PANELS + SHEETS + k as u32);
                let Some((side, center, since)) = new else {
                    if o.beside[k].take().is_some() {
                        out.panels.push(PanelUpdate::Remove { id: panel });
                    }
                    continue;
                };
                let alpha = alpha * (((now - since) / FADE) as f32).clamp(0.05, 1.0);
                if alpha < 1.0 {
                    opacity.insert(panel, alpha);
                }
                let placement = Placement::Stage(proto_pose(o.body.pos + rot * center, rot));
                out.panels.push(if o.beside[k].as_ref() == Some(&side) {
                    PanelUpdate::Place { id: panel, placement }
                } else {
                    let display = self.look.side(&side);
                    PanelUpdate::Set { id: panel, desc: PanelDesc { width_m: look::width_m(&display), placement, display, interactive: false, accepts: Vec::new() } }
                });
                o.beside[k] = Some(side);
            }
            if let Some((flag, center, half)) = printer::flag(o) {
                let panel = PanelId(id * PANELS + NUMBER);
                if alpha < 1.0 {
                    opacity.insert(panel, alpha);
                }
                let placement = Placement::Stage(proto_pose(o.body.pos + rot * center, rot));
                out.panels.push(if o.flag == Some(flag) {
                    PanelUpdate::Place { id: panel, placement }
                } else {
                    let display = self.look.flag(flag, half);
                    PanelUpdate::Set { id: panel, desc: PanelDesc { width_m: half.x * 2.0, placement, display, interactive: false, accepts: Vec::new() } }
                });
                o.flag = Some(flag);
            }
            let panel = PanelId(id * PANELS + STACK);
            let bar = self.on_part.iter().flatten().find_map(|p| if let (at, Part::Bar(b)) = p { (*at == id).then_some(*b) } else { None });
            let Some((stack, center)) = o.stack_above(bar) else {
                if o.stack.take().is_some() {
                    out.panels.push(PanelUpdate::Remove { id: panel });
                }
                continue;
            };
            if alpha < 1.0 {
                opacity.insert(panel, alpha);
            }
            let placement = Placement::Stage(proto_pose(o.body.pos + rot * center, rot));
            out.panels.push(if o.stack.as_ref() == Some(&stack) {
                PanelUpdate::Place { id: panel, placement }
            } else {
                let display = self.look.stack(&stack);
                PanelUpdate::Set { id: panel, desc: PanelDesc { width_m: look::width_m(&display), placement, display, interactive: false, accepts: Vec::new() } }
            });
            o.stack = Some(stack);
        }
        let shown: Vec<PanelId> = retained.panels.keys().filter(|k| k.0 == MODULE).map(|k| k.1).collect();
        out.panels.extend(shown.into_iter().filter(|p| *p != TAG && !self.objects.contains_key(&(p.0 / PANELS))).map(|id| PanelUpdate::Remove { id }));
        self.sync_tag(&mut out, eye);
        for problem in retained.apply(MODULE, false, out).1 {
            log::error!("[files] {problem}");
        }
        opacity
    }
}

impl Files {
    fn sync_tag(&mut self, out: &mut Output, eye: Vec3) {
        let refusal = self.refusal().map(|(why, at)| (why.to_owned(), at));
        let Some((why, at)) = refusal else {
            if self.tag.take().is_some() {
                out.panels.push(PanelUpdate::Remove { id: TAG });
            }
            return;
        };
        let rot = object::facing(at, eye);
        // As large as it looks from half a metre away, in steps, as each is drawn anew.
        let scale = ((eye.distance(at) / 0.5).max(1.0) * 4.0).round() / 4.0;
        let side = Side::refused(&why);
        let half = side.half_m() * scale;
        let placement = Placement::Stage(proto_pose(at + rot * Vec3::new(half.x + 0.012 * scale, half.y, 0.02 * scale), rot));
        let new = Some((side, scale));
        out.panels.push(if self.tag == new {
            PanelUpdate::Place { id: TAG, placement }
        } else {
            let display = self.look.side(&new.as_ref().unwrap().0);
            PanelUpdate::Set { id: TAG, desc: PanelDesc { width_m: look::width_m(&display) * scale, placement, display, interactive: false, accepts: Vec::new() } }
        });
        self.tag = new;
    }
}

/// The layers of one object belong together: they are sorted as one, back sheet first.
pub fn family(panel: PanelId) -> u64 {
    // Windows' families are odd.
    u64::from(panel.0 / PANELS) * 2 + 2
}

#[cfg(test)]
mod deck_tests;
#[cfg(test)]
mod pictures;
#[cfg(test)]
mod settings_tests;
#[cfg(test)]
mod scaffolds_tests;

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) const HAND: Pose = (Vec3::new(0.2, 1.2, -0.3), Quat::IDENTITY);
    const HEAD: Option<Vec3> = Some(Vec3::new(0.0, 1.6, 0.0));

    pub(super) struct Rig {
        pub(super) files: Files,
        tx: mpsc::Sender<Event>,
        pub(super) now: f64,
    }

    impl Rig {
        pub(super) fn new() -> Self {
            static RIGS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = RIGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let cache = std::env::temp_dir().join(format!("halcyon-files-test-{}-{n}", std::process::id()));
            let mut files = Files::with_cache(Icons::default(), false, cache);
            files.pretend = true;
            let (tx, rx) = mpsc::channel();
            files.events = rx;
            Self { files, tx, now: 1.0 }
        }

        pub(super) fn run(&mut self, events: &[Event], frames: usize) {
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

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.files.cache);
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
        assert_eq!(r.states(), [State::Resting], "an offered file settles even without a final drop event");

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
        r.files.press_held(1);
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
        assert!((way - object::NOTCH).abs() < 1e-3, "two flicks: {way}");
        // Back only counts once the stick is let go of, as it may be held for a drag.
        r.files.stick(1, (0.0, 0.0));
        r.files.stick(1, (0.0, -1.0));
        r.run(&[], 10);
        assert!((r.files.held_ahead(1).unwrap() - before - way).abs() < 1e-3);
        r.files.stick(1, (0.0, 0.0));
        r.run(&[], 60);
        assert!((r.files.held_ahead(1).unwrap() - before - object::NOTCH * 0.5).abs() < 1e-3);
    }

    #[test]
    fn nodes_and_objects_catch_a_wire() {
        let mut r = Rig::with_object();
        let now = r.now;
        let there = Vec3::new(-0.6, 1.2, -1.0);
        r.files.add(vec!["/nowhere/b.txt".into()], there, HEAD, State::Resting, now, None);
        r.files.take(gizmos::TEXT, 0, there, None).unwrap();
        r.files.objects.get_mut(&3).unwrap().body.pos = there + Vec3::X * 0.4;
        r.run(&[], 1);
        // From the front, so that the laser meets only one of them.
        let aim = |to: Vec3| (Vec3::new(to.x, to.y, 0.5), Quat::IDENTITY);
        let object = |r: &Rig, id: u32| r.files.objects[&id].body.pos;
        let node = |r: &Rig, id: u32, a| r.files.objects[&id].body.node(a, r.files.eye);
        assert_eq!(r.files.catch_wire(0, aim(there), 9.0), None, "no wire is out");
        for action in [Node::Copy, Node::Move] {
            let targets = [(object(&r, 2), "A file can't take files"), (node(&r, 2, Node::Move), "This node only gives files"), (object(&r, 3), "A text can't take files")];
            for (at, why) in targets {
                r.files.node = Some(NodeDrag::new(0, 1, action, r.now - 9.0).offers());
                r.files.objects.get_mut(&1).unwrap().moving = (action == Node::Move).then(|| follow::Move::begin(&file()));
                r.run(&[], 1);
                assert_eq!(r.files.catch_wire(0, aim(at), 0.3), None, "a window is in front of it");
                let d = r.files.catch_wire(0, aim(at), 9.0).unwrap();
                assert!((d - (0.5 - at.z)).abs() < 0.03, "{d}");
                assert_eq!(r.files.refusal().map(|w| w.0), Some(why));
                assert!(r.files.wire(0, Some(at)).unwrap().refused);
                r.files.take_feel();
                // Also if the app thinks that a window has it.
                r.files.released(r.now, action == Node::Copy, None);
                assert_eq!(r.files.take_feel(), [Feel::Refuse(0)]);
                assert!(r.files.node.is_none() && r.files.objects[&1].moving.is_none());
                r.run(&[], 5);
                assert!(r.files.wire(0, None).is_some_and(|w| w.refused && w.to.distance(w.from) < at.distance(w.from)), "it springs back");
                r.run(&[], 30);
                assert!(r.files.wire(0, None).is_none() && r.files.refusal().is_none());
            }
        }
        // Back on its own object it is only cancelled.
        r.files.node = Some(NodeDrag::new(0, 1, Node::Copy, r.now - 9.0).offers());
        let home = aim(object(&r, 1));
        r.run(&[], 1);
        assert!(r.files.catch_wire(0, home, 9.0).is_some() && !r.files.wire(0, Some(home.0)).unwrap().refused);
        r.files.released(r.now, false, None);
        assert_eq!(r.files.take_feel(), []);
    }

    #[test]
    fn one_hand_chooses_the_node_with_the_stick() {
        let mut r = Rig::with_object();
        r.files.grip[1] = Some(1);
        assert!(r.files.grip_down(1, Some(HAND)));
        let solo = |node, waits| Some(Solo { hand: 1, object: 1, node, waits });
        r.files.solo = solo(Node::Copy, None);
        r.files.node = Some(NodeDrag::new(1, 1, Node::Copy, r.now - 9.0).offers());
        // The stick is on its way from the hold over the corner to the right.
        r.files.flicked[1] = (0, -1);
        for s in [(0.3, -0.9), (0.7, -0.7), (0.9, 0.1), (0.0, 0.0)] {
            assert!(r.files.stick(1, s));
        }
        assert!(r.files.solo(1) && !r.files.solo_runs(1), "the copy ends first");
        assert_eq!(r.files.wire(1, Some(Vec3::ZERO)).unwrap().node, Node::Move);
        assert_eq!(r.files.solo_due(r.now), None);
        r.files.released(r.now, false, None);
        r.run(&[Event::Ended { dropped: false }], 1);
        assert_eq!(r.files.solo_due(r.now), Some(1));

        // The object may be put down meanwhile, and a click drops.
        r.files.solo = solo(Node::Move, None);
        r.files.node = Some(NodeDrag::new(1, 1, Node::Move, r.now - 9.0).offers());
        r.files.grip_up(1);
        r.run(&[], 5);
        assert!(r.files.solo_runs(1) && !r.files.holding(1) && r.files.wire(1, Some(Vec3::ZERO)).is_some());
        r.files.released(r.now, true, None);
        assert!(!r.files.solo(1) && r.files.wire(1, Some(Vec3::ZERO)).is_none());

        r.files.solo = solo(Node::Copy, None);
        assert!(r.files.stick(1, (0.0, 1.0)), "forward cancels");
        assert!(!r.files.solo(1));
        r.files.solo = solo(Node::Copy, None);
        r.files.objects.get_mut(&1).unwrap().body.vanish(r.now);
        r.run(&[], 1);
        assert!(!r.files.solo(1), "nothing left to drag");
    }

    /// A new folder with `n` files "000.txt", ..., and an open object for it in hand 1.
    pub(super) fn open_folder(name: &str, n: usize) -> (Rig, PathBuf) {
        let dir = std::env::temp_dir().join(format!("halcyon-{name}-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..n {
            std::fs::write(dir.join(format!("{i:03}.txt")), "").unwrap();
        }
        let mut r = Rig::new();
        r.files.left_windows(1, Vec3::ZERO);
        r.files.released(r.now, false, Some(HAND));
        r.run(&[Event::Dropped(vec![dir.clone()])], 120);
        r.until(|f| f.objects[&1].is_folder());
        r.files.grip[1] = Some(1);
        assert!(r.files.grip_down(1, Some(HAND)));
        r.files.press_held(1);
        r.until(|f| f.objects[&1].folder.is_some());
        (r, dir)
    }

    impl Rig {
        #[track_caller]
        pub(super) fn until(&mut self, ready: impl Fn(&Files) -> bool) {
            for _ in 0..1000 {
                self.run(&[], 1);
                if ready(&self.files) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("it never came");
        }

        /// A flick of the thumbstick.
        fn flick(&mut self, hand: usize, x: f32, y: f32) {
            for s in [(x, y), (0.0, 0.0)] {
                self.files.stick(hand, s);
                self.run(&[], 1);
            }
        }

        /// Hand 0, somewhere to the left, points at something.
        fn point(&mut self, at: Vec3) -> Pose {
            let from = Vec3::new(-0.3, 1.3, 0.2);
            let pose = (from, Quat::from_rotation_arc(Vec3::NEG_Z, (at - from).normalize()));
            assert!(self.files.point(0, pose, 9.0).is_some());
            pose
        }
    }

    #[test]
    fn a_folder_opens_scrolls_and_its_files_come_out() {
        let (mut r, dir) = open_folder("folder", 38);
        let range = |r: &Rig| r.files.objects[&1].folder.as_ref().unwrap().range();
        assert_eq!(range(&r), "1 to 15");
        let ahead = r.files.held_ahead(1);
        r.flick(1, 0.0, -1.0);
        r.run(&[], 60);
        assert_eq!((range(&r).as_str(), r.files.held_ahead(1)), ("6 to 20", ahead), "it scrolls and stays where it is");
        // The other hand scrolls it by pointing at it.
        let middle = r.files.aim_point(0, None).unwrap();
        r.point(middle);
        r.run(&[], 1);
        assert!(r.files.stick(0, (0.0, -1.0)), "nothing behind it scrolls");
        r.run(&[], 60);
        assert_eq!(range(&r), "11 to 25");

        // The trigger takes a file out of what is in view.
        assert!(r.files.aim_tile(0, 1).is_none());
        let at = r.files.aim_tile(0, 11).unwrap();
        let other = r.point(at);
        assert_eq!(r.files.on_tile[0], Some((1, 11)));
        assert!(r.files.start_drag(0, r.now) && r.files.wire(0, Some(Vec3::ZERO)).is_none());
        r.files.drag_in_folder(0, other, r.now);
        assert_eq!(r.files.objects.len(), 1, "still inside the folder");
        let outside = (other.0 + Vec3::X, other.1);
        r.files.drag_in_folder(0, outside, r.now);
        assert_eq!(r.files.objects[&2].files, [dir.join("011.txt")]);
        assert_eq!(r.files.objects[&2].body.state, State::Transient { hand: 0, tip: None });
        r.files.released(r.now, false, Some((Vec3::new(-1.0, 1.0, 0.5), Quat::IDENTITY)));
        r.run(&[], 90);
        assert_eq!(r.files.objects[&2].body.state, State::Resting);
        assert!(r.files.holding(1), "the folder stays in its hand");

        // Over a window it was a copy into that window.
        r.files.point(0, other, 9.0);
        assert!(r.files.start_drag(0, r.now));
        r.files.drag_in_folder(0, outside, r.now);
        r.files.released(r.now, true, Some(HAND));
        r.run(&[], 60);
        assert_eq!(r.files.objects.len(), 2);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 38, "nothing on the disk has changed");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_in_an_open_folder_is_in_the_large_preview() {
        let (mut r, dir) = open_folder("folder-preview", 4);
        r.files.show_large(true);
        let shown = |r: &mut Rig| {
            r.files.frame_page();
            let news = r.files.page_signals();
            news.into_iter().rev().find(|n| n.0 == browser::PREVIEW_SIGNAL).map(|n| serde_json::from_str::<serde_json::Value>(&n.1).unwrap()["name"].as_str().unwrap_or("").to_string())
        };
        for i in [2, 1] {
            let at = r.files.aim_tile(0, i).unwrap();
            let other = r.point(at);
            assert_eq!(shown(&mut r), Some(format!("00{i}.txt")));
            if i == 1 {
                // Taken hold of, and out of the folder, it stays.
                assert!(r.files.start_drag(0, r.now));
                r.files.drag_in_folder(0, (other.0 + Vec3::X, other.1), r.now);
                r.files.frame_page();
                assert!(shown(&mut r).is_none_or(|n| n == "001.txt"));
                r.files.released(r.now, false, Some(HAND));
            }
        }
        r.run(&[], 60);
        assert_eq!(shown(&mut r), Some(String::new()), "off the folder it goes");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn gripping_a_file_in_a_folder_takes_the_folder() {
        let (mut r, dir) = open_folder("grip-out", 4);
        r.files.grip_up(1);
        let at = r.files.aim_tile(0, 2).unwrap();
        let other = r.point(at);
        assert!(r.files.on_tile[0].is_some());
        assert!(r.files.grip_down(0, Some(other)) && r.files.owns_grip(0));
        assert_eq!(r.files.objects.len(), 1);
        assert_eq!(r.files.objects[&1].body.holder(), Some(0));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_menu_has_the_stick_and_the_trigger_while_it_is_open() {
        let mut r = Rig::with_object();
        r.files.grip[1] = Some(1);
        assert!(r.files.grip_down(1, Some(HAND)));
        let ahead = r.files.held_ahead(1);
        let at = |r: &Rig| r.files.menu.as_ref().map(|m| (m.1.place.at, m.1.second.map(|s| s.at)));
        r.flick(1, 1.0, 0.0);
        assert_eq!(at(&r), Some((0, None)));
        r.flick(1, 0.0, -1.0);
        assert_eq!(at(&r), Some((1, None)));
        // Held down it goes on, and starts no drag.
        for _ in 0..90 {
            r.files.stick(1, (0.1, -1.0));
            r.run(&[], 1);
        }
        assert_eq!((at(&r), r.files.held_ahead(1)), (Some((5, None)), ahead));
        assert!(!r.files.solo(1) && r.files.back[1].is_none());
        r.files.press_held(1);
        assert_eq!(at(&r), Some((5, Some(0))), "Trash asks, with Cancel selected");
        r.flick(1, 1.0, 0.0);
        assert_eq!(at(&r), Some((5, Some(1))));
        r.flick(1, -1.0, 0.0);
        r.flick(1, -1.0, 0.0);
        assert_eq!((at(&r), r.files.objects[&1].body.real()), (None, true));

        // Closed, the stick is what it was before.
        r.flick(1, 0.0, 1.0);
        r.run(&[], 60);
        assert!(r.files.held_ahead(1) > ahead);

        // Put away: the object goes. It stands for no file, so nothing could have been touched.
        r.flick(1, 1.0, 0.0);
        for _ in 0..4 {
            r.flick(1, 0.0, -1.0);
        }
        r.files.press_held(1);
        r.run(&[], 60);
        assert!(r.files.objects.is_empty() && r.files.menu.is_none());
    }

    #[test]
    fn a_laser_uses_the_menu() {
        let mut r = Rig::with_object();
        r.run(&[], 1);
        let dots = r.files.aim_menu(0, false, None).unwrap();
        r.point(dots);
        assert_eq!(r.files.on_part[0], Some((1, Part::Dots)));
        assert!(r.files.press(0) && r.files.menu.is_some());
        r.run(&[], 1);
        assert!(!r.files.press(0), "pointing at nothing");
        for (second, i) in [(false, 1), (false, 5)] {
            let at = r.files.aim_menu(0, second, Some(i)).unwrap();
            r.point(at);
            assert_eq!(r.files.menu.as_ref().unwrap().1.place.at, i, "the one under the laser is selected");
        }
        assert!(r.files.press(0));
        r.run(&[], 1);
        // Its panels are there, and gone with it.
        let mut retained = Retained::default();
        r.files.sync(&mut retained, HEAD.unwrap(), r.now);
        assert_eq!(retained.panels.len(), 5);
        let cancel = r.files.aim_menu(0, true, Some(0)).unwrap();
        r.point(cancel);
        assert!(r.files.press(0) && r.files.menu.as_ref().unwrap().1.second.is_none());
        r.run(&[], 1);
        // The thumbstick works for the hand that points at it, too.
        let row = r.files.aim_menu(0, false, Some(5)).unwrap();
        r.point(row);
        r.run(&[], 1);
        r.flick(0, -1.0, 0.0);
        assert!(r.files.menu.is_none());
        r.files.sync(&mut retained, HEAD.unwrap(), r.now);
        assert_eq!(retained.panels.len(), 3);
    }

    #[test]
    fn trash_from_the_menu() {
        let (mut r, dir) = open_folder("menu-trash", 3);
        std::fs::create_dir_all(dir.join(".data")).unwrap();
        r.files.actions = Actions::with_data_home(&dir.join(".data"));
        let file = dir.join("001.txt");
        let (now, away) = (r.now, Vec3::new(1.0, 1.0, -1.0));
        let id = r.files.add(vec![file.clone()], away, HEAD, State::Resting, now, None);
        let twin = r.files.add(vec![file.clone()], -away, HEAD, State::Resting, now, None);
        let confirm = |r: &mut Rig, id| {
            r.files.open_menu(0, id);
            for key in [Key::Down, Key::Down, Key::Down, Key::Down, Key::Select, Key::Right, Key::Select] {
                r.files.menu_key(0, id, key);
            }
        };
        confirm(&mut r, id);
        assert!(r.files.objects[&id].busy);
        r.files.open_menu(0, id);
        assert!(r.files.menu.is_none(), "not twice");
        r.until(|f| !f.objects.contains_key(&id) && !f.objects.contains_key(&twin));
        assert!(!file.exists() && dir.join(".data/Trash/files/001.txt").exists());
        r.until(|f| f.objects[&1].folder.as_ref().unwrap().files.len() == 2);

        // One that can't: it stays, with a note beside it.
        let gone = r.files.add(vec![dir.join("missing")], away, HEAD, State::Resting, r.now, None);
        confirm(&mut r, gone);
        r.until(|f| f.objects[&gone].note.as_ref().is_some_and(|n| n.bad));
        assert!(r.files.objects[&gone].body.real() && !r.files.objects[&gone].busy);
        r.files.sync(&mut Retained::default(), HEAD.unwrap(), r.now);
        assert!(r.files.objects[&gone].beside[0].is_some());
        r.run(&[], 90 * 9);
        assert!(r.files.objects[&gone].note.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rename_from_the_menu() {
        let (mut r, dir) = open_folder("menu-rename", 3);
        let away = Vec3::new(1.0, 1.0, -1.0);
        let now = r.now;
        let add = |r: &mut Rig, name: &str| r.files.add(vec![dir.join(name)], away, HEAD, State::Resting, now, None);
        let (id, twin) = (add(&mut r, "001.txt"), add(&mut r, "001.txt"));
        let rename = |r: &mut Rig, id| {
            r.run(&[], 1);
            r.files.open_menu(0, id);
            for key in [Key::Down, Key::Down, Key::Select] {
                r.files.menu_key(0, id, key);
            }
            r.files.text_box().unwrap()
        };
        let name = |r: &Rig, id: u32| r.files.objects[&id].about.name.clone();
        let message = |r: &Rig| r.files.menu.as_ref().and_then(|(_, m)| m.text.clone()?.message);
        assert_eq!(r.files.text_box(), None);

        // Taken, not allowed, and then a good one.
        let first = rename(&mut r, id);
        assert!(r.files.said(first, "002."));
        r.files.typed(&Typed::Enter);
        r.until(|f| !f.objects[&id].busy);
        assert_eq!(message(&r), Some(("This name is taken".into(), true)));
        r.files.typed(&Typed::Text("/".into()));
        assert_eq!(message(&r), None);
        r.files.typed(&Typed::Enter);
        assert!(message(&r).unwrap().1 && !r.files.objects[&id].busy && dir.join("001.txt").exists());
        assert!(r.files.said(first, "Ridge at\ndusk."));
        r.files.menu_key(0, id, Key::Select);
        r.until(|f| f.menu.is_none());
        assert!(dir.join("Ridge at dusk.txt").exists() && !dir.join("001.txt").exists());
        assert_eq!((name(&r, id), name(&r, twin)), ("Ridge at dusk.txt".into(), "Ridge at dusk.txt".into()));
        r.until(|f| f.objects[&1].folder.as_ref().unwrap().files.iter().any(|f| f.entry.name == "Ridge at dusk.txt"));
        assert!(!r.files.said(first, "late"), "that box is closed");

        // A folder: what is out of it follows. Another box is another one.
        let second = rename(&mut r, 1);
        assert!(second != first && !r.files.said(first, "late"));
        let new = format!("{} two", name(&r, 1));
        assert!(r.files.said(second, &new));
        r.files.typed(&Typed::Enter);
        r.until(|f| f.menu.is_none());
        let (old, dir) = (dir.clone(), dir.with_file_name(&new));
        assert!(!old.exists() && r.files.objects[&id].files == [dir.join("Ridge at dusk.txt")]);
        r.until(|f| f.objects[&1].folder.as_ref().unwrap().files.iter().all(|f| f.entry.path.starts_with(&dir)));

        // Cancelled: by going back, by putting it away, and when the dashboard hides.
        let b = rename(&mut r, id);
        r.files.said(b, "never");
        r.files.typed(&Typed::Escape);
        assert!(r.files.text_box().is_none() && r.files.menu.is_some());
        rename(&mut r, twin);
        r.files.objects.get_mut(&twin).unwrap().body.vanish(r.now);
        r.run(&[], 1);
        assert!(r.files.text_box().is_none());
        let b = rename(&mut r, id);
        r.files.said(b, "never");
        r.files.let_go(r.now);
        assert!(r.files.text_box().is_none() && !r.files.said(b, "x"));
        assert!(dir.join("Ridge at dusk.txt").exists());

        // Not while an app may be moving it, or the folder it is in.
        let offered = |r: &mut Rig| {
            r.files.open_menu(0, id);
            r.files.menu.as_ref().unwrap().1.items.iter().any(|i| i.id == menu::RENAME)
        };
        assert!(offered(&mut r));
        let files = r.files.objects[&1].files.clone();
        r.files.objects.get_mut(&1).unwrap().moving = Some(follow::Move::begin(&files));
        assert!(!offered(&mut r));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_moved_file_is_followed_and_one_out_of_sight_is_gone() {
        let dir = std::env::temp_dir().join(format!("halcyon-move-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("to")).unwrap();
        let (a, b) = (dir.join("a.txt"), dir.join("to/b.txt"));
        std::fs::write(&a, "x").unwrap();
        let mut r = Rig::with_object();
        let now = r.now;
        let asked = |r: &mut Rig, f: &PathBuf| {
            let o = r.files.objects.get_mut(&1).unwrap();
            o.files = vec![f.clone()];
            o.moving = Some(follow::Move::begin(&o.files));
            r.files.sent = Some(Load::Move(1));
        };
        // The same file, and the folder it is in.
        let folder = r.files.add(vec![dir.clone()], Vec3::ZERO, HEAD, State::Resting, now, None);
        let twin = r.files.add(vec![a.clone()], Vec3::ZERO, HEAD, State::Resting, now, None);
        asked(&mut r, &a);
        r.run(&[Event::Ended { dropped: true }], 90);
        std::thread::sleep(std::time::Duration::from_millis(300));
        r.run(&[], 1);
        assert_eq!(r.files.objects[&1].files, [a.clone()], "the app takes its time");
        std::fs::rename(&a, &b).unwrap();
        let pos = r.files.objects[&1].body.pos;
        r.until(|f| f.objects[&1].moving.is_none());
        for id in [1, twin] {
            assert_eq!((&r.files.objects[&id].files[..], &r.files.objects[&id].about.name[..]), (&[b.clone()][..], "b.txt"));
        }
        assert_eq!((r.files.objects[&1].body.pos, r.files.objects[&1].body.state), (pos, State::Resting), "it stays where it is");
        assert!(r.files.objects[&1].moving.is_none() && r.files.objects[&folder].files == [dir.clone()]);

        asked(&mut r, &b);
        r.run(&[Event::Ended { dropped: true }], 30);
        r.until(|f| f.objects[&1].moving.as_ref().unwrap().ready());
        std::fs::remove_dir_all(&dir).unwrap();
        r.until(|f| !f.objects.contains_key(&1));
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

    // ---- without a place on the disk, and gizmos

    use gizmo::{Ask, Goal, Value};

    /// Hand 0 aims from the front, so that the laser meets only one of them.
    pub(super) fn front(to: Vec3) -> Pose {
        (Vec3::new(to.x, to.y, 0.5), Quat::IDENTITY)
    }

    impl Rig {
        pub(super) fn body(&self, id: u32) -> &Body {
            &self.files.objects[&id].body
        }

        pub(super) fn at_node(&self, id: u32, node: Node) -> Vec3 {
            self.body(id).node(node, self.files.eye)
        }

        /// One from the drawer, standing here.
        pub(super) fn taken(&mut self, gizmo: &str, at: Vec3) -> u32 {
            let id = self.files.next;
            self.files.take(gizmo, 0, at, None).unwrap();
            self.run(&[], 2);
            id
        }

        pub(super) fn real(&mut self, files: Vec<PathBuf>, at: Vec3) -> u32 {
            let id = self.files.add(files.clone(), at, HEAD, State::Resting, self.now, None);
            if files[0].is_dir() {
                self.until(|f| f.objects[&id].about.kind == Kind::Folder);
            }
            id
        }

        /// Pulls a wire from a node to a point, and lets go of it there.
        pub(super) fn pull(&mut self, id: u32, node: Node, to: Vec3, on_window: bool) {
            let from = self.at_node(id, node);
            self.files.point(0, front(from), 9.0);
            assert_eq!(self.files.on_node[0], Some((id, node)));
            assert!(self.files.start_drag(0, self.now));
            for _ in 0..60 {
                self.run(&[], 1);
                self.files.catch_wire(0, front(to), 9.0);
                self.files.wire(0, Some(to));
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            self.files.released(self.now, on_window, None);
        }

        fn note(&self, id: u32) -> Option<&str> {
            self.files.objects[&id].note.as_ref().map(|n| n.text.as_str())
        }

        /// The window that a probe is dropped on is this folder.
        fn drop_probe(&mut self, id: u32, node: Node, into: &Path) {
            let from = self.at_node(id, node);
            self.files.point(0, front(from), 9.0);
            assert!(self.files.start_drag(0, self.now) && !self.files.take_grab(), "not before there is a folder to drop");
            self.until(|f| f.node.as_ref().unwrap().button == drag::Button::Due);
            assert!(self.files.take_grab() && !self.files.take_grab());
            let nests = std::fs::read_dir(self.files.cache.join("targets")).unwrap().flatten();
            let probe = nests.flat_map(|n| std::fs::read_dir(n.path()).unwrap().flatten()).next().unwrap().path();
            self.run(&[Event::Started], 1);
            self.files.released(self.now, true, None);
            std::fs::rename(&probe, into.join(probe.file_name().unwrap())).unwrap();
            self.run(&[Event::Ended { dropped: true }], 1);
            self.until(|f| f.quests.is_empty());
        }
    }

    pub(super) fn place(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("halcyon-{name}-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("to")).unwrap();
        for f in ["a.txt", "b.png"] {
            std::fs::write(dir.join(f), f).unwrap();
        }
        dir
    }

    pub(super) fn names(dir: &Path) -> Vec<String> {
        let mut n: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        n.sort();
        n
    }

    const LEFT: Vec3 = Vec3::new(-0.8, 1.2, -1.0);
    const FAR: Vec3 = Vec3::new(0.9, 1.2, -1.0);

    #[test]
    fn a_move_waits_for_the_drive_and_no_frame_does() {
        let mut r = Rig::with_object();
        let from = r.at_node(1, Node::Move);
        r.files.point(0, front(from), 9.0);
        assert!(r.files.start_drag(0, r.now));
        r.files.objects.get_mut(&1).unwrap().moving = Some(follow::Move::stuck(&file()));
        let start = std::time::Instant::now();
        r.run(&[], 30);
        assert!(!r.files.take_grab() && r.files.node.is_some());
        r.files.take_feel();
        r.run(&[], 30);
        assert!(start.elapsed().as_millis() < 300, "the frames go on");
        assert!(r.files.node.is_none() && r.files.objects[&1].moving.is_none() && !r.files.take_grab());
        assert_eq!(r.files.take_feel(), [Feel::Refuse(0)]);
        assert_eq!(r.note(1), Some("This drive doesn't answer. Nothing was moved"));

        // Let go of too soon: nothing is dropped.
        r.files.point(0, front(from), 9.0);
        assert!(r.files.start_drag(0, r.now));
        r.files.objects.get_mut(&1).unwrap().moving = Some(follow::Move::stuck(&file()));
        r.run(&[], 5);
        r.files.released(r.now, true, None);
        assert!(!r.files.take_grab() && r.files.objects[&1].moving.is_none());
        assert!(r.note(1).unwrap().contains("Nothing was dropped"));

        // One that answers.
        r.files.point(0, front(from), 9.0);
        assert!(r.files.start_drag(0, r.now));
        r.until(|f| f.node.as_ref().unwrap().button == drag::Button::Due);
        assert!(r.files.take_grab());
        assert_eq!(r.files.armed, Some(Load::Move(1)));
    }

    #[test]
    fn an_empty_folder_remembers_files_and_is_a_stamp() {
        let (mut r, dir) = (Rig::new(), place("stamp"));
        r.run(&[], 1);
        let folder = r.taken(gizmos::FOLDER, Vec3::new(0.0, 1.2, -1.0));
        let (a, b) = (r.real(vec![dir.join("a.txt")], LEFT), r.real(vec![dir.join("b.png")], LEFT + Vec3::Y * 0.5));
        let missing = r.real(vec![dir.join("gone")], LEFT - Vec3::Y * 0.4);
        let mark = |r: &mut Rig, id: u32| {
            r.files.sync(&mut Retained::default(), HEAD.unwrap(), r.now);
            r.files.objects[&id].drawn.as_ref().unwrap().mark
        };
        assert_eq!((mark(&mut r, folder), mark(&mut r, a)), (Some(Mark::Transient), None));
        // By wire the objects stay.
        let at = r.body(folder).pos;
        r.files.point(0, front(r.at_node(a, Node::Copy)), 9.0);
        assert!(r.files.start_drag(0, r.now));
        assert!(r.files.catch_wire(0, front(at), 9.0).is_some());
        r.files.sync(&mut Retained::default(), HEAD.unwrap(), r.now);
        let preview = r.files.objects[&a].drawn.as_ref().unwrap();
        assert!(matches!(preview.node_lit[0], Glow::Pulse(_)));
        assert!(matches!(r.files.objects[&folder].drawn.as_ref().unwrap().drop_glow, Some((Action::Copy, _))));
        r.files.released(r.now, true, None);
        assert!(r.body(a).real());
        for id in [a, b, missing] {
            r.pull(id, Node::Copy, at, true);
        }
        assert_eq!(r.files.objects[&folder].about.size, "3 files", "each once");
        assert_eq!(names(&dir), ["a.txt", "b.png", "to"], "nothing has happened to them");

        // The copy ring: a real one, and it stays red. The number is there because the name is taken.
        let to = dir.join("to");
        std::fs::create_dir(to.join("New Folder")).unwrap();
        r.drop_probe(folder, Node::Copy, &to);
        r.until(|f| !f.objects[&folder].busy);
        assert_eq!((names(&to), names(&to.join("New Folder 2"))), (vec!["New Folder".into(), "New Folder 2".into()], vec!["a.txt".into(), "b.png".into()]));
        assert!(r.note(folder).unwrap().contains("gone") && matches!(r.files.objects[&folder].stuff, Stuff::Folder(_)));

        // With a name of its own; the move ring makes it that folder.
        r.files.open_menu(0, folder);
        for key in [Key::Select] {
            r.files.menu_key(0, folder, key);
        }
        let text = r.files.text_box().unwrap();
        assert!(r.files.said(text, "Holiday"));
        r.files.typed(&Typed::Enter);
        r.run(&[], 1);
        assert_eq!((r.files.objects[&folder].about.name.as_str(), r.files.menu.is_none()), ("Holiday", true));
        r.drop_probe(folder, Node::Move, &to);
        r.until(|f| !f.objects[&folder].busy);
        assert_eq!((names(&to.join("Holiday")), &r.files.objects[&folder].files), (vec!["a.txt".into(), "b.png".into()], &vec![to.join("Holiday")]));
        assert_eq!((mark(&mut r, folder), names(&dir)), (None, vec!["to".into()]), "the originals have moved");
        assert!(!to.read_dir().unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with('.')), "no probe is left");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_hundred_files_go_without_their_folder_and_back() {
        let (mut r, dir) = (Rig::new(), place("contents"));
        r.run(&[], 1);
        let (from, to) = (dir.join("many"), dir.join("to"));
        std::fs::create_dir_all(from.join("inner")).unwrap();
        (0..99).for_each(|i| std::fs::write(from.join(format!("{i:02}.txt")), "x").unwrap());
        std::fs::write(from.join(".hidden"), "x").unwrap();
        // One name is taken: nothing is overwritten.
        std::fs::write(to.join("05.txt"), "theirs").unwrap();
        let folder = r.real(vec![from.clone()], Vec3::new(0.0, 1.2, -1.0));
        let items = |r: &Rig| r.files.menu_items(folder).into_iter().map(|i| i.label).collect::<Vec<_>>();
        assert!(items(&r).contains(&"Place only the files".into()));
        r.files.carry_out(0, folder, menu::CONTENTS);
        assert!(items(&r).contains(&"Place whole folder".into()));
        let all = names(&from);
        r.drop_probe(folder, Node::Copy, &to);
        r.until(|f| !f.objects[&folder].busy);
        assert_eq!((names(&from).len(), names(&to).len()), (101, 102));
        std::fs::remove_dir_all(&to).unwrap();
        std::fs::create_dir(&to).unwrap();
        std::fs::write(to.join("05.txt"), "theirs").unwrap();
        r.drop_probe(folder, Node::Move, &to);
        r.until(|f| !f.objects[&folder].busy);
        assert_eq!((names(&from).len(), names(&to).len()), (0, 102));
        assert_eq!(std::fs::read_to_string(to.join("05.txt")).unwrap(), "theirs");
        assert!(from.is_dir() && r.body(folder).real(), "the folder stays where it is");
        assert!(items(&r).contains(&"Undo move of 101 files".into()), "{:?}", items(&r));
        r.files.carry_out(0, folder, menu::UNDO);
        r.until(|f| !f.objects[&folder].busy);
        assert_eq!((names(&from), names(&to)), (all, vec!["05.txt".into()]), "each has its own name again");
        assert!(!items(&r).iter().any(|i| i.starts_with("Undo")));
        // Not into itself.
        r.drop_probe(folder, Node::Move, &from.join("inner"));
        r.until(|f| !f.objects[&folder].busy);
        assert_eq!(names(&from).len(), 101);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_contents_node_empties_a_folder_and_the_folder_stays() {
        let (mut r, dir) = (Rig::new(), place("contents-node"));
        r.run(&[], 1);
        let (from, to) = (dir.join("from"), dir.join("to"));
        std::fs::create_dir_all(from.join("inner")).unwrap();
        for f in ["1.txt", "2.txt"] {
            std::fs::write(from.join(f), f).unwrap();
        }
        let folder = r.real(vec![from.clone()], Vec3::new(0.0, 1.2, -1.0));
        let file = r.real(vec![dir.join("a.txt")], LEFT);
        let has = |r: &Rig, id| r.body(id).ports().iter().any(|p| p.0 == Node::Contents);
        assert!(has(&r, folder) && !has(&r, file));
        let (node, b) = (r.at_node(folder, Node::Contents), r.body(folder));
        assert!(node.y > b.pos.y && node.distance(b.pos) > b.half.x, "beside it, near the top");
        // Into a window.
        r.drop_probe(folder, Node::Contents, &to);
        r.until(|f| !f.objects[&folder].busy);
        assert_eq!((names(&from), names(&to)), (vec![], vec!["1.txt".to_string(), "2.txt".into(), "inner".into()]));
        assert!(from.is_dir() && r.body(folder).real() && !r.files.objects[&folder].only_files);
        r.files.carry_out(0, folder, menu::UNDO);
        r.until(|f| !f.objects[&folder].busy);
        assert_eq!((names(&from).len(), names(&to).len()), (3, 0));
        // Onto the object of another folder, but not into a gizmo, a file or a folder in memory.
        let other = r.real(vec![to.clone()], FAR);
        assert_eq!(r.files.fits(folder, Node::Contents, other, None), wire::Fit::Yes);
        assert!(matches!(r.files.fits(folder, Node::Contents, file, None), wire::Fit::No(_)));
        r.files.connect_wire(folder, Node::Contents, other, None);
        r.until(|f| !f.objects[&folder].busy);
        assert_eq!((names(&from).len(), names(&to).len()), (0, 3));
        // Out into the folder that it is in, on the page of the file manager.
        r.files.wire_to_page(other, Node::Contents, dir.clone());
        r.until(|f| !f.objects[&other].busy);
        assert!(names(&dir).contains(&"1.txt".to_string()) && names(&to).is_empty() && to.is_dir());
        // The move node still takes all of it.
        r.files.connect_wire(folder, Node::Move, other, None);
        r.until(|f| !f.objects[&folder].busy);
        assert_eq!(names(&to), ["from"]);
        // A folder in memory has it as soon as there is something in it.
        let loose = r.taken(gizmos::FOLDER, Vec3::new(0.0, 1.2, -1.0));
        assert!(!has(&r, loose));
        r.files.remember(loose, file);
        assert!(has(&r, loose));
        r.files.connect_wire(loose, Node::Contents, other, None);
        r.until(|f| !f.objects[&loose].busy);
        assert_eq!(names(&to), ["a.txt", "from"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_remembered_folder_gives_only_its_files_to_a_folder_object() {
        let (mut r, dir) = (Rig::new(), place("contents-loose"));
        r.run(&[], 1);
        let folder = r.taken(gizmos::FOLDER, Vec3::new(0.0, 1.2, -1.0));
        for f in ["a.txt", "b.png"] {
            let id = r.real(vec![dir.join(f)], LEFT);
            r.files.remember(folder, id);
        }
        let to = r.real(vec![dir.join("to")], FAR);
        r.files.carry_out(0, folder, menu::CONTENTS);
        r.files.connect_wire(folder, Node::Move, to, None);
        r.until(|f| !f.objects[&folder].busy);
        assert_eq!((names(&dir), names(&dir.join("to"))), (vec!["to".into()], vec!["a.txt".into(), "b.png".into()]));
        assert!(matches!(&r.files.objects[&folder].stuff, Stuff::Folder(f) if f.iter().all(|e| e.path.starts_with(dir.join("to")))), "it knows where they are now");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn folder_drops_preview_the_action_and_are_not_felt() {
        let (mut r, dir) = (Rig::new(), place("folder-copy"));
        let folder = r.taken(gizmos::FOLDER, FAR);
        let file = r.real(vec![dir.join("a.txt")], LEFT);
        r.files.meets[0] = r.files.meet(file, folder);
        r.files.sync(&mut Retained::default(), HEAD.unwrap(), r.now);
        let preview = r.files.objects[&file].drawn.as_ref().unwrap();
        assert!(matches!(preview.node_lit, [Glow::Pulse(_), Glow::Idle]));
        assert!(matches!(preview.drop_glow, Some((Action::Copy, _))));
        assert!(matches!(r.files.objects[&folder].drawn.as_ref().unwrap().drop_glow, Some((Action::Copy, _))));
        r.files.let_go_of(0, file);
        assert!(matches!(r.body(file).state, State::Vanishing { .. }));

        r.files.left_windows(1, LEFT);
        r.run(&[Event::Offered(vec![dir.join("b.png")])], 1);
        let dragged = r.files.pull.as_ref().unwrap().object.unwrap();
        let disk_folder = r.real(vec![dir.join("to")], LEFT);
        let move_aim = front(r.body(disk_folder).pos);
        let copy_aim = front(r.body(folder).pos);
        r.files.take_feel();
        assert!(r.files.point_window_drop(1, move_aim, 9.0).is_some());
        assert_eq!(r.files.pull.as_ref().unwrap().folder, Some((disk_folder, Action::Move)));
        assert!(r.files.point_window_drop(1, copy_aim, 9.0).is_some());
        r.run(&[], 1);
        assert_eq!(r.files.point_window_drop(1, copy_aim, 0.1), None);
        r.run(&[], 1);
        assert!(r.files.point_window_drop(1, copy_aim, 9.0).is_some());
        assert_eq!(r.files.take_feel(), [], "the border shows it");
        r.files.sync(&mut Retained::default(), HEAD.unwrap(), r.now);
        assert!(matches!(r.files.objects[&dragged].drawn.as_ref().unwrap().node_lit, [Glow::Pulse(_), Glow::Idle]));
        r.files.released(r.now, false, Some(HAND));
        let Stuff::Folder(entries) = &r.files.objects[&folder].stuff else { panic!("folder must remain transient") };
        assert_eq!(entries.iter().map(|entry| entry.path.clone()).collect::<Vec<_>>(), [dir.join("a.txt"), dir.join("b.png")]);
        assert_eq!(names(&dir), ["a.txt", "b.png", "to"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn files_go_into_real_folders_by_wire() {
        let (mut r, dir) = (Rig::new(), place("into"));
        r.run(&[], 1);
        let (a, to) = (r.real(vec![dir.join("a.txt")], LEFT), r.real(vec![dir.join("to")], Vec3::new(0.0, 1.2, -1.0)));
        assert!(r.files.meet(a, to).is_some_and(|m| m.moves), "a real folder previews a move");
        let at = r.body(to).pos;
        for _ in 0..2 {
            r.pull(a, Node::Copy, at, false);
            r.until(|f| f.objects[&a].note.as_ref().is_some_and(|n| n.text == "Copied"));
            r.files.objects.get_mut(&a).unwrap().note = None;
        }
        assert_eq!(names(&dir.join("to")), ["a 2.txt", "a.txt"]);
        r.pull(a, Node::Move, at, false);
        r.until(|f| f.objects[&a].files == [dir.join("to/a 3.txt")]);
        assert!(!dir.join("a.txt").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_text_is_written_copied_into_the_air_and_asked_about() {
        let (mut r, dir) = (Rig::new(), place("text"));
        r.run(&[], 1);
        let text = r.taken(gizmos::TEXT, Vec3::new(0.0, 1.2, -1.0));
        let open = r.files.text_box().expect("it is open at once");
        r.files.typed(&Typed::Text("Dear".into()));
        assert!(r.files.said(open, "diary."));
        r.files.typed(&Typed::Enter);
        assert!(r.files.said(open, "Today"));
        r.files.typed(&Typed::Escape);
        assert!(r.files.text_box().is_none() && !r.files.said(open, "no"));
        assert_eq!(r.files.objects[&text].about.size, "3 words");
        assert!(!r.files.objects[&text].show_save(), "a draft has no save button");

        // Into the air: a temporary file. The gizmo stays what it is.
        let air = Vec3::new(1.3, 1.4, -1.0);
        r.pull(text, Node::Copy, air, false);
        r.until(|f| f.objects.len() == 2);
        let loose = *r.files.objects.keys().next_back().unwrap();
        let path = r.files.objects[&loose].files[0].clone();
        assert_eq!((std::fs::read_to_string(&path).unwrap().as_str(), path.file_name().unwrap()), ("Dear diary.\nToday", "New Text.txt".as_ref()));
        assert!(r.body(loose).pos.distance(air) < 0.01 && r.files.temp.holds(&path));
        r.files.sync(&mut Retained::default(), HEAD.unwrap(), r.now);
        assert_eq!(r.files.objects[&loose].drawn.as_ref().unwrap().mark, Some(Mark::Temporary));

        // For a window it is a file as well, which goes if nobody took it.
        let from = r.at_node(text, Node::Copy);
        r.files.point(0, front(from), 9.0);
        assert!(r.files.start_drag(0, r.now));
        r.until(|f| f.node.as_ref().unwrap().button == drag::Button::Due);
        let staged = r.files.node.as_ref().unwrap().staged.clone().unwrap();
        assert!(staged.exists() && r.files.take_grab());
        r.files.caught[0] = Some(wire::Over { object: text, node: None, fit: wire::Fit::Home, at: from });
        r.files.released(r.now, false, None);
        r.until(|_| !staged.exists());

        // The temporary one moved to a folder of the user's is real.
        let to = r.real(vec![dir.join("to")], FAR);
        let at = r.body(to).pos;
        r.pull(loose, Node::Move, at, false);
        r.until(|f| f.objects[&loose].files == [dir.join("to/New Text.txt")]);
        r.files.sync(&mut Retained::default(), HEAD.unwrap(), r.now);
        assert_eq!(r.files.objects[&loose].drawn.as_ref().unwrap().mark, None);
        // The text itself, too.
        r.pull(text, Node::Move, at, false);
        r.until(|f| f.objects[&text].files == [dir.join("to/New Text 2.txt")]);
        assert!(!r.files.objects[&text].text_dirty());
        r.files.objects.get_mut(&text).unwrap().body.grip(0, HAND);
        r.files.press_held(0);
        r.until(|f| f.objects[&text].text_origin.is_some());
        r.files.typed(&Typed::Text("More".into()));
        let path = dir.join("to/New Text 2.txt");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Dear diary.\nToday");
        assert!(r.files.objects[&text].show_save());
        let edited = r.files.objects[&text].text_box().unwrap().text();
        r.files.save_text(0, text);
        r.until(|f| !f.objects[&text].show_save());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
        r.files.grip_up(0);

        // Put away: it asks if there is anything in it.
        let other = r.taken(gizmos::TEXT, Vec3::new(0.0, 0.7, -1.0));
        r.files.typed(&Typed::Text("x".into()));
        r.files.open_menu(0, other);
        r.files.menu_key(0, other, Key::Down);
        r.files.menu_key(0, other, Key::Select);
        assert_eq!(r.files.menu.as_ref().unwrap().1.second.map(|p| p.at), Some(0), "Cancel first");
        r.files.menu_key(0, other, Key::Right);
        r.files.menu_key(0, other, Key::Select);
        r.run(&[], 60);
        assert!(!r.files.objects.contains_key(&other));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn mill() -> (Rig, mpsc::Receiver<Ask>, u32) {
        let mut r = Rig::new();
        r.run(&[], 1);
        let (fake, asks) = fake::Fake::new(r.files.temp.clone());
        r.files.add_maker(Box::new(fake));
        assert!(r.files.drawer().contains("Test mill"));
        let id = r.taken(fake::MILL, Vec3::new(0.0, 1.2, -1.0));
        r.until(|f| matches!(&f.objects[&id].stuff, Stuff::Gizmo(g) if g.inputs[2].set()));
        (r, asks, id)
    }

    fn inputs(r: &Rig, id: u32) -> Vec<String> {
        let Stuff::Gizmo(g) = &r.files.objects[&id].stuff else { panic!() };
        g.inputs.iter().map(gizmo::Input::short).collect()
    }

    #[test]
    fn inputs_take_wires_clicks_and_nothing_else() {
        let (mut r, asks, id) = mill();
        let dir = place("inputs");
        let (a, b) = (r.real(vec![dir.join("a.txt")], LEFT), r.real(vec![dir.join("b.png")], LEFT + Vec3::Y * 0.5));
        let node = |i| Node::Input(i);
        // What fits is lit, the rest dim.
        r.files.node = Some(NodeDrag::new(0, b, Node::Copy, r.now).offers());
        assert_eq!([0, 1, 2].map(|i| r.files.glow(id, node(i))), [Glow::Lit, Glow::Dim, Glow::Dim]);
        assert_eq!((r.files.glow(id, Node::Output), r.files.glow(a, Node::Copy)), (Glow::Dim, Glow::Dim));
        for (wire, to, why) in [(Node::Copy, node(1), "Words takes text files"), (Node::Copy, Node::Output, "Results come out here"), (Node::Move, node(0), "Use the copy node")] {
            assert_eq!(r.files.fits(b, wire, id, Some(to)), wire::Fit::No(why.into()));
        }
        r.files.node = None;
        // To the node, and to the gizmo, where only one can be meant.
        let (at, body) = (r.at_node(id, node(0)), r.body(id).pos);
        r.pull(b, Node::Copy, at, true);
        r.pull(a, Node::Copy, body, true);
        assert_eq!(inputs(&r, id), ["b.png", "a.txt", "Size 1"]);
        // The other way round, and off again.
        let from = r.body(a).pos;
        r.pull(id, node(0), from, true);
        assert_eq!(inputs(&r, id)[0], "b.png", "a text is no image, and the old one stays");
        r.pull(id, node(0), Vec3::new(1.5, 1.8, -1.0), false);
        let from = r.body(b).pos;
        assert_eq!(inputs(&r, id)[0], "");
        r.pull(id, node(0), from, true);
        assert_eq!(inputs(&r, id)[0], "b.png");
        // Over a window nothing is offered.
        r.pull(id, node(0), Vec3::new(1.5, 1.8, -1.0), true);
        assert_eq!((inputs(&r, id)[0].as_str(), r.note(id)), ("b.png", Some("Image takes image files")));

        // Clicks: a text box and a list. The text takes the place of the file.
        let click = |r: &mut Rig, i| {
            let at = r.at_node(id, node(i));
            r.files.point(0, front(at), 9.0);
            assert!(r.files.start_drag(0, r.now));
            r.run(&[], 3);
            r.files.catch_wire(0, front(at), 9.0);
            assert!(!r.files.take_grab());
            r.files.released(r.now, true, None);
            r.run(&[], 1);
        };
        click(&mut r, 1);
        let text = r.files.text_box().unwrap();
        assert!(r.files.said(text, "a red fox") && r.files.said(text, "at dusk"));
        r.files.sync(&mut Retained::default(), HEAD.unwrap(), r.now);
        assert!(r.files.objects[&id].beside[1].is_some());
        r.files.typed(&Typed::Enter);
        assert_eq!((inputs(&r, id)[1].as_str(), r.files.menu.is_none()), ("a red fox at dusk", true));
        // Its button takes what is in the open box first.
        click(&mut r, 1);
        r.files.typed(&Typed::Text("a hare".into()));
        r.files.activate(0, id);
        assert_eq!((inputs(&r, id)[1].as_str(), r.files.menu.is_none()), ("a red fox at duska hare", true));
        r.until(|f| f.objects.len() > 3);
        click(&mut r, 2);
        r.files.menu_key(0, id, Key::Down);
        r.files.menu_key(0, id, Key::Select);
        assert_eq!(inputs(&r, id)[2], "Size 2");
        let asked: Vec<Ask> = asks.try_iter().collect();
        assert!(asked.contains(&Ask::Input { object: id, input: "words".into(), value: Value::Text("a red fox at dusk".into()) }));
        let run = asked.iter().position(|a| matches!(a, Ask::Run { .. })).unwrap();
        assert_eq!(asked[run - 1], Ask::Input { object: id, input: "words".into(), value: Value::Text("a red fox at duska hare".into()) });
        assert_eq!(asked.last(), Some(&Ask::Choose { object: id, option: "size".into(), choice: "2".into() }));
        // A file that gets another name is still that one.
        r.files.now_at(&dir.join("b.png"), &dir.join("c.png"));
        assert_eq!(inputs(&r, id)[0], "c.png");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bringing_two_things_together_joins_them() {
        let (mut r, _asks, id) = mill();
        let dir = place("together");
        let b = r.real(vec![dir.join("b.png")], LEFT);
        let hold = |r: &mut Rig, o: u32, at: Vec3| {
            r.files.objects.get_mut(&o).unwrap().body.pos = at;
            r.files.objects.get_mut(&o).unwrap().body.grip(1, HAND);
            r.run(&[], 2);
        };
        let gizmo = r.body(id).pos;
        let beside = gizmo + Vec3::X * (r.body(id).half.x + 0.05);
        r.files.take_feel();
        hold(&mut r, b, beside);
        assert_eq!(r.files.take_feel(), [Feel::Hover(1)]);
        r.files.sync(&mut Retained::default(), HEAD.unwrap(), r.now);
        assert!([b, id].iter().all(|o| r.files.objects[o].drawn.as_ref().unwrap().joins) && inputs(&r, id)[0].is_empty(), "it shows first");
        r.files.grip_up(1);
        assert_eq!(inputs(&r, id)[0], "b.png");
        // Held next to it, it stays connected; pulled away, not.
        let near = r.body(b).pos;
        hold(&mut r, b, near);
        assert_eq!(inputs(&r, id)[0], "b.png");
        hold(&mut r, b, near + Vec3::X * 0.4);
        assert_eq!(inputs(&r, id)[0], "");
        r.files.grip_up(1);

        // A text gizmo gives its text as it is at any time.
        let text = r.taken(gizmos::TEXT, gizmo + Vec3::X * (r.body(id).half.x + 0.05));
        r.files.typed(&Typed::Text("one".into()));
        let at = r.body(text).pos;
        hold(&mut r, text, at);
        r.files.grip_up(1);
        assert_eq!(inputs(&r, id)[1], "one");
        r.files.typed(&Typed::Text(" two".into()));
        r.run(&[], 1);
        assert_eq!(inputs(&r, id)[1], "one two");

        // A folder in memory remembers what is let go over it, and the object goes.
        let folder = r.taken(gizmos::FOLDER, LEFT);
        hold(&mut r, b, LEFT + Vec3::X * 0.05);
        r.files.grip_up(1);
        r.run(&[], 60);
        assert!(!r.files.objects.contains_key(&b) && r.files.objects[&folder].about.size == "1 file");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_gizmo_works_and_its_results_go_where_it_points() {
        let (mut r, _asks, id) = mill();
        let dir = place("results");
        r.files.objects.get_mut(&id).unwrap().body.grip(1, HAND);
        r.run(&[], 1);
        r.files.take_feel();
        r.files.press_held(1);
        r.run(&[], 1);
        assert_eq!(r.files.take_feel(), [Feel::Click(1), Feel::Refuse(1)]);
        let flashes = |r: &Rig| r.files.objects[&id].face(r.now, &|_| Glow::Idle, None).unwrap().rows.iter().map(|x| x.flash).collect::<Vec<_>>();
        assert_eq!((flashes(&r), r.files.objects.len()), (vec![false, true, false], 1));
        r.files.set_input(id, 1, Value::Text("rye".into()), None);
        r.files.press_held(1);
        r.files.press_held(1);
        r.until(|f| f.objects.len() == 3);
        r.run(&[], 90);
        let out: Vec<u32> = r.files.objects.keys().copied().filter(|o| *o != id).collect();
        for o in &out {
            assert!(r.body(*o).pos.x < r.body(id).pos.x && r.body(*o).pos.distance(r.body(id).pos) < 1.0, "to the middle from the right hand");
            assert!(r.files.temp.holds(&r.files.objects[o].files[0]));
        }
        assert!(r.body(out[0]).pos.distance(r.body(out[1]).pos) > 0.1, "beside each other");
        r.files.grip_up(1);
        r.files.objects.get_mut(&id).unwrap().body = Body::new(Vec3::new(0.0, 1.2, -1.0), Quat::IDENTITY, Default::default(), State::Resting);
        r.files.reshape(id);
        r.run(&[], 1);

        // To a point: the last one goes there, and later ones beside it.
        let point = Vec3::new(1.4, 1.9, -1.0);
        r.pull(id, Node::Output, point, false);
        r.run(&[], 90);
        assert!(r.body(out[1]).pos.distance(point) < 0.05 && r.files.faint_wires().is_empty());
        let button = r.files.aim_button(0, 0).unwrap();
        r.files.point(0, front(button), 9.0);
        assert!(r.files.press(0), "its button");
        r.until(|f| f.objects.len() == 4);

        // Into a folder on the disk: with a number, and no object is left.
        let folder = r.real(vec![dir.join("to")], LEFT);
        let at = r.body(folder).pos;
        let last = r.files.objects.keys().copied().filter(|k| *k != folder).last().unwrap();
        r.pull(id, Node::Output, at, false);
        r.until(|_| names(&dir.join("to")) == ["flour.txt"]);
        r.run(&[], 30);
        assert!(r.files.objects.contains_key(&last), "it was copied there");
        let before = r.files.objects.len();
        r.files.activate(1, id);
        r.until(|_| names(&dir.join("to")).len() == 2);
        r.until(|f| f.objects.len() == before);

        // The folder is gone: they stay, and it says so.
        std::fs::remove_dir_all(dir.join("to")).unwrap();
        r.files.activate(1, id);
        r.until(|f| f.objects[&id].note.as_ref().is_some_and(|n| n.text.contains("gone")));
        assert!(r.files.objects.len() == before + 1 && matches!(&r.files.objects[&id].stuff, Stuff::Gizmo(g) if g.goal == Goal::Middle));

        // A place in a window.
        std::fs::create_dir(dir.join("other")).unwrap();
        r.files.objects.retain(|k, _| *k == id);
        let from = r.at_node(id, Node::Output);
        r.files.point(0, front(from), 9.0);
        assert!(r.files.start_drag(0, r.now));
        r.until(|f| f.node.as_ref().unwrap().button == drag::Button::Due);
        r.files.released(r.now, true, None);
        assert!(r.note(id).unwrap().contains("wasn't ready"), "the button never went down");
        r.drop_probe(id, Node::Output, &dir.join("other"));
        r.files.activate(1, id);
        r.until(|_| names(&dir.join("other")) == ["flour.txt"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_gizmo_says_what_it_needs_and_has_a_menu() {
        let (mut r, asks, first) = mill();
        let dir = place("needy");
        r.files.objects.remove(&first);
        let id = r.taken(fake::NEEDY, Vec3::new(0.0, 1.2, -1.0));
        let ports = |r: &Rig| r.body(id).ports().iter().map(|p| p.0).collect::<Vec<_>>();
        r.until(|f| f.objects[&id].body.ports().len() == 1);
        assert_eq!(ports(&r), [Node::Input(0)]);
        r.files.activate(1, id);
        assert_eq!(asks.try_iter().filter(|a| matches!(a, Ask::Run { .. })).count(), 0);
        let at = r.files.aim_button(0, 0).unwrap();
        r.files.point(0, front(at), 9.0);
        assert!(r.files.press(0));
        assert_eq!(asks.try_iter().last(), Some(Ask::Action { object: id, action: "agent".into() }));
        r.run(&[], 1);
        r.drop_probe(id, Node::Input(0), &dir.join("to"));
        r.until(|f| f.objects[&id].body.ports().len() == 5);
        assert_eq!((inputs(&r, id)[0].as_str(), names(&dir.join("to"))), ("to", vec![]), "it is only pointed at");
        assert_eq!(inputs(&r, id)[2], "set up", "what its maker has put there");

        r.files.open_menu(0, id);
        let items: Vec<String> = r.files.menu.as_ref().unwrap().1.items.iter().map(|i| i.label.clone()).collect();
        assert_eq!(items, ["Dismiss", "Open folder", "Another one"]);
        r.files.menu_key(0, id, Key::Down);
        r.files.menu_key(0, id, Key::Down);
        r.files.menu_key(0, id, Key::Select);
        r.until(|f| f.objects.len() == 2);
        assert!(asks.try_iter().any(|a| matches!(a, Ask::Taken { tag: Some(t), .. } if t == "copy")));
        r.files.open_menu(0, id);
        r.files.menu_key(0, id, Key::Select);
        r.run(&[], 60);
        assert_eq!((r.files.objects.len(), asks.try_iter().last()), (1, Some(Ask::Gone { object: id })));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // ---- the sound of a dismissal

    impl Rig {
        /// The dismissals among what the hands have felt since the last time.
        fn dismissals(&mut self) -> Vec<(Option<usize>, bool)> {
            self.files.take_feel().into_iter().filter_map(|f| if let Feel::Dismiss { hand, pulse } = f { Some((hand, pulse)) } else { None }).collect()
        }

        fn vanishing(&self, id: u32) -> bool {
            matches!(self.body(id).state, State::Vanishing { .. })
        }
    }

    #[test]
    fn a_dismissed_object_is_heard_once_instead_of_a_click() {
        let mut r = Rig::with_object();
        r.files.take_feel();
        // Held, with the button.
        r.files.objects.get_mut(&1).unwrap().body.grip(1, HAND);
        assert!(r.files.dismiss(1) && r.vanishing(1));
        assert_eq!(r.files.take_feel(), [Feel::Dismiss { hand: Some(1), pulse: true }]);
        r.files.dismiss_object(1, 1);
        r.run(&[], 60);
        assert_eq!(r.files.take_feel(), [], "it is gone already");

        // Let go of behind the shoulder.
        let id = r.real(file(), HEAD.unwrap() + Vec3::Z * 0.3);
        r.files.objects.get_mut(&id).unwrap().body.grip(0, HAND);
        r.files.release_behind_shoulder(0, Some((HEAD.unwrap(), Quat::IDENTITY)));
        assert_eq!((r.vanishing(id), r.files.take_feel()), (true, vec![Feel::Dismiss { hand: Some(0), pulse: true }]));

        // From the menu.
        let id = r.real(file(), LEFT);
        r.files.open_menu(0, id);
        let away = r.files.menu.as_ref().unwrap().1.items.iter().position(|i| i.id == menu::PUT_AWAY).unwrap();
        for _ in 0..away {
            r.files.menu_key(0, id, Key::Down);
        }
        r.files.take_feel();
        r.files.menu_key(0, id, Key::Select);
        assert_eq!((r.vanishing(id), r.files.take_feel()), (true, vec![Feel::Dismiss { hand: Some(0), pulse: true }]));
    }

    #[test]
    fn what_asks_first_is_heard_once_it_is_confirmed() {
        let mut r = Rig::new();
        r.run(&[], 1);
        let text = r.taken(gizmos::TEXT, Vec3::new(0.0, 1.2, -1.0));
        r.files.typed(&Typed::Text("x".into()));
        r.files.take_feel();
        assert!(r.files.dismiss_object(1, text));
        assert!(r.body(text).real() && r.dismissals().is_empty(), "it only asks");
        r.files.menu_key(1, text, Key::Right);
        r.files.menu_key(1, text, Key::Select);
        assert!(r.vanishing(text));
        assert_eq!(r.dismissals(), [(Some(1), true)]);
    }

    #[test]
    fn a_throw_is_heard_when_it_is_out_of_reach() {
        let mut r = Rig::with_object();
        r.files.take_feel();
        r.files.objects.get_mut(&1).unwrap().body.grip(1, HAND);
        r.files.grip_up(1);
        r.run(&[], 60);
        assert_eq!((r.states(), r.dismissals()), (vec![State::Resting], vec![]), "only placed");

        // The hand sweeps forward at 5 m/s.
        r.files.objects.get_mut(&1).unwrap().body.grip(1, HAND);
        for i in 0..10 {
            r.now += 1.0 / 90.0;
            let at = (HAND.0 + Vec3::NEG_Z * 5.0 * i as f32 / 90.0, HAND.1);
            r.files.frame(r.now, 1.0 / 90.0, [None, Some(at)], HEAD, None);
        }
        r.files.grip_up(1);
        assert!(matches!(r.body(1).state, State::Flying { .. }) && r.dismissals().is_empty(), "still in the air");
        for _ in 0..300 {
            r.run(&[], 1);
            if r.vanishing(1) {
                break;
            }
        }
        assert_eq!(r.dismissals(), [(Some(1), false)], "with the fade, by the hand that threw it");
        r.run(&[], 60);
        assert!(r.files.objects.is_empty() && r.dismissals().is_empty());
    }

    #[test]
    fn trash_is_heard_once_for_all_that_go_and_not_if_it_fails() {
        let (mut r, dir) = (Rig::new(), place("trash-sound"));
        std::fs::create_dir_all(dir.join(".data")).unwrap();
        r.files.actions = Actions::with_data_home(&dir.join(".data"));
        r.run(&[], 1);
        let (a, twin) = (r.real(vec![dir.join("a.txt")], LEFT), r.real(vec![dir.join("a.txt")], FAR));
        r.files.carry_out(0, a, menu::TRASH);
        assert!(r.dismissals().is_empty(), "it is not gone yet");
        r.until(|f| [a, twin].iter().all(|id| !f.objects.contains_key(id)));
        assert_eq!(r.dismissals(), [(Some(0), false)]);

        let missing = r.real(vec![dir.join("missing")], LEFT);
        r.files.carry_out(0, missing, menu::TRASH);
        r.until(|f| f.objects[&missing].note.as_ref().is_some_and(|n| n.bad));
        assert!(r.dismissals().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_leaves_by_itself_makes_no_sound_of_dismissal() {
        // An ordinary drop between two windows.
        let mut r = Rig::new();
        r.files.left_windows(1, Vec3::ZERO);
        r.run(&[Event::Offered(file()), Event::Left], 5);
        r.files.released(r.now, true, Some(HAND));
        r.run(&[], 60);
        assert!(r.files.objects.is_empty() && r.dismissals().is_empty());

        // The oldest of many.
        for _ in 0..MAX_OBJECTS + 1 {
            r.real(file(), LEFT);
        }
        r.run(&[], 60);
        assert_eq!((r.files.objects.len(), r.dismissals()), (MAX_OBJECTS, vec![]));

        // Dropped into a folder that remembers it, and moved into a real one.
        let (mut r, dir) = (Rig::new(), place("quiet"));
        r.run(&[], 1);
        let folder = r.taken(gizmos::FOLDER, FAR);
        let (a, b, to) = (r.real(vec![dir.join("a.txt")], LEFT), r.real(vec![dir.join("b.png")], LEFT), r.real(vec![dir.join("to")], FAR));
        r.files.meets[0] = r.files.meet(a, folder);
        r.files.let_go_of(0, a);
        assert!(r.vanishing(a));
        r.files.move_drop(b, to, r.now);
        r.until(|f| !f.objects.contains_key(&a) && !f.objects.contains_key(&b));
        assert!(dir.join("to/b.png").exists() && r.dismissals().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // ---- making room

    /// Seconds with the hand far away from everything.
    fn wait(r: &mut Rig, seconds: f32) {
        for _ in 0..(seconds * 90.0) as i32 {
            r.now += 1.0 / 90.0;
            r.files.frame(r.now, 1.0 / 90.0, [None; 2], HEAD, None);
        }
    }

    #[test]
    fn resting_objects_make_room_but_not_under_a_laser() {
        let mut r = Rig::new();
        r.run(&[], 1);
        let at = Vec3::new(0.0, 1.3, -0.7);
        let (a, b) = (r.taken(gizmos::FOLDER, at), r.taken(gizmos::FOLDER, at + Vec3::X * 0.04));
        wait(&mut r, 0.9);
        assert_eq!((r.body(a).pos, r.body(b).pos), (at, at + Vec3::X * 0.04), "a moment to look at it");
        // A laser stays on the first one, on its left edge.
        let left = at - Vec3::X * (r.body(a).half.x - 0.01);
        for _ in 0..900 {
            r.files.point(0, front(left), 9.0);
            assert_eq!(r.files.over[0], Some(a));
            wait(&mut r, 0.012);
        }
        assert_eq!(r.body(a).pos, at);
        assert!(r.files.apart(a, b) > 0.03 && r.files.apart(b, a) > 0.03);
        // Then there is room, and no reason to move.
        let was = r.body(b).pos;
        wait(&mut r, 5.0);
        assert_eq!((r.body(a).pos, r.body(b).pos), (at, was));
        // The same with an open menu.
        r.files.objects.get_mut(&b).unwrap().body.pos = at;
        r.files.open_menu(0, a);
        wait(&mut r, 6.0);
        assert!(r.files.menu.is_some() && r.body(a).pos == at && r.body(b).pos != at);
    }

    #[test]
    fn a_held_one_pushes_nobody_and_what_is_joined_stays_joined() {
        let (mut r, _asks, id) = mill();
        let dir = place("room");
        let gizmo = r.body(id).pos;
        let b = r.real(vec![dir.join("b.png")], gizmo + Vec3::X * (r.body(id).half.x + 0.05));
        let hold = |r: &mut Rig| r.files.objects.get_mut(&b).unwrap().body.grip(1, HAND);
        hold(&mut r);
        r.run(&[], 400);
        assert_eq!(r.body(id).pos, gizmo);
        r.files.grip_up(1);
        assert_eq!(inputs(&r, id)[0], "b.png");
        // A third one on top: the two go together.
        let c = r.taken(gizmos::FOLDER, gizmo - Vec3::X * 0.05);
        let shape = r.body(b).pos - r.body(id).pos;
        wait(&mut r, 15.0);
        assert!(r.body(id).pos.distance(gizmo) > 0.01, "it moved");
        assert!((r.body(b).pos - r.body(id).pos).abs_diff_eq(shape, 1e-5));
        assert!(r.files.apart(c, id) > 0.03 && r.files.apart(c, b) > 0.03);
        hold(&mut r);
        r.run(&[], 5);
        assert_eq!(inputs(&r, id)[0], "b.png");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // ---- what the control legend is told (hints.rs)

    use crate::input::hints::{Button, Hints, LONGEST, Way, tests::told};

    impl Rig {
        /// The right hand points there.
        fn laser(&mut self, at: Vec3) {
            assert!(self.files.point(1, front(at), 9.0).is_some());
        }

        /// Of the right hand, without B.
        fn hints(&self) -> Vec<String> {
            let mut hints = Hints::default();
            self.files.hints(1, false, &mut hints);
            hints.press("Behind");
            assert!(hints.list().iter().all(|h| h.text.chars().count() <= LONGEST), "{:?}", hints.list());
            told(&hints).into_iter().filter(|h| !h.starts_with("B ")).collect()
        }

        fn back_hint(&self, hand: usize) -> Vec<String> {
            let mut hints = Hints::default();
            self.files.hints(hand, false, &mut hints);
            hints.add(Button::B, Way::Hold, "Dictate");
            told(&hints).into_iter().filter(|h| h.starts_with("B ")).collect()
        }
    }

    const HELD: [&str; 5] = ["Grip Release Let go", "Stick Right Menu", "Stick Up Further", "Stick Down Closer", "Stick HoldDown Drag copy"];

    /// The right hand holds a picture; its laser is on a node of a gizmo; and it has a menu open.
    pub(super) fn scenes(mut look: impl FnMut(&'static str, &Files)) {
        let mut r = Rig::with_object();
        r.laser(r.files.objects[&1].body.pos);
        look("file", &r.files);
        assert!(r.files.grip_down(1, Some(HAND)));
        r.run(&[], 5);
        r.files.objects.get_mut(&1).unwrap().small = Some(("small".into(), (4, 3)));
        look("held file", &r.files);
        r.files.open_menu(1, 1);
        look("menu", &r.files);
        let (mut r, _asks, id) = mill();
        r.laser(r.at_node(id, Node::Input(0)));
        look("node", &r.files);
    }

    #[test]
    fn a_file_says_what_the_buttons_do_with_it() {
        let mut r = Rig::with_object();
        assert_eq!(r.hints(), ["Trigger Press Behind", "A Press Behind"], "not pointed at");
        r.laser(r.files.objects[&1].body.pos);
        assert_eq!(r.hints(), ["Grip Press Grab"], "and nothing behind it gets the press");
        assert_eq!([r.back_hint(0), r.back_hint(1)], [vec!["B Hold Dictate"], vec!["B Press Dismiss"]]);

        assert!(r.files.grip_down(1, Some(HAND)));
        r.run(&[], 5);
        assert_eq!(r.hints(), HELD, "no small picture yet: a press does nothing");
        r.files.solo = Some(Solo { hand: 1, object: 1, node: Node::Copy, waits: None });
        assert_eq!(r.hints(), ["Trigger Press Drop", "A Press Drop", "Stick Right Move instead", "Stick Up Cancel", "Grip Release Let go"]);
        r.files.solo = None;

        r.files.open_menu(1, 1);
        assert_eq!(r.hints(), ["Trigger Press Choose", "A Press Choose", "Stick UpDown Choose", "Stick Left Back", "Grip Release Let go"]);
    }

    /// The press and the text for it come from two functions: they must agree.
    #[test]
    fn a_press_opens_what_says_so() {
        let (mut r, dir) = open_folder("hinted", 30);
        let id = *r.files.objects.keys().next().unwrap();
        let mut image = Rig::with_object();
        for (r, id, known) in [(&mut r, id, true), (&mut image, 1, false)] {
            if !r.files.holding(1) {
                r.laser(r.files.objects[&id].body.pos);
                assert!(r.files.grip_down(1, Some(HAND)));
            }
            for _ in 0..2 {
                let (says, was) = (r.hints(), r.files.objects[&id].expanded);
                r.files.press_held(1);
                assert_eq!(r.files.objects[&id].expanded != was, known);
                let wanted = if was { "Trigger Press Close" } else { "Trigger Press Open" };
                assert_eq!(says.iter().any(|h| h == wanted), known, "{says:?}");
            }
        }
        assert!(r.files.objects[&id].expanded);
        assert!(r.hints().contains(&"Stick UpDown Scroll".into()) && !r.hints().contains(&"Stick Up Further".into()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A new feature: nothing but its maker knows of it.
    struct Kites;

    impl gizmo::Maker for Kites {
        fn designs(&self) -> Vec<gizmo::Design> {
            let kite = |id: &str| gizmo::Design { id: id.into(), label: "Kite".into(), icon: "file:archive".into(), inputs: Vec::new(), output: false, run: Some("Fly it".into()), menu: Vec::new() };
            vec![kite("test.kite"), kite("test.stunt-kite")]
        }

        fn ask(&mut self, _: Ask) {}

        fn poll(&mut self) -> Option<gizmo::Say> {
            None
        }

        fn hints(&self, _: u32, gizmo: &str, at: gizmo::At, out: &mut Hints) {
            if gizmo == "test.stunt-kite" && at == gizmo::At::Held {
                out.add(Button::Stick, Way::LeftRight, "Loop");
                out.add(Button::A, Way::Press, "Cut the line");
            }
        }
    }

    #[test]
    fn a_new_gizmo_shows_in_the_legend_without_any_change_there() {
        let mut r = Rig::new();
        r.files.add_maker(Box::new(Kites));
        for (id, wanted) in [
            ("test.kite", vec!["Trigger Press Fly it", "A Press Fly it"]),
            ("test.stunt-kite", vec!["Stick LeftRight Loop", "A Press Cut the line", "Trigger Press Fly it"]),
        ] {
            let object = r.taken(id, Vec3::new(0.0, 1.2, -1.0));
            r.laser(r.body(object).pos);
            assert!(r.files.grip_down(1, Some(HAND)));
            let mut legend = crate::legend::Legend::default();
            r.files.hints(1, false, &mut legend.hints[1]);
            legend.rest();
            let shown: Vec<_> = legend.step([None; 2], [0; 2], 0.0)[1].hints.iter().map(|h| format!("{:?} {:?} {}", h.button, h.way, h.text)).filter(|h| !h.starts_with("B ")).collect();
            assert_eq!(shown[..wanted.len()], wanted);
            assert_eq!(shown.iter().any(|h| h == "Stick Right Menu"), id == "test.kite", "its own claim comes first");
            r.files.objects.clear();
        }
        // Locked to a hand, as the design says it.
        let g = Gizmo::new(0, gizmo::Maker::designs(&Kites).remove(0), Default::default());
        assert_eq!(crate::input::hints::tests::of(|h| g.hints(gizmo::At::Locked, h)), ["Grip Press Put down", "Trigger Press Fly it", "A Press Fly it"]);
    }

    #[test]
    fn nodes_and_buttons_of_a_gizmo_say_what_they_do() {
        let (mut r, _asks, id) = mill();
        r.until(|f| matches!(&f.objects[&id].stuff, Stuff::Gizmo(g) if !g.inputs[2].choices.is_empty()));
        for (node, wanted) in [(Node::Input(0), "Trigger Press What fits?"), (Node::Input(1), "Trigger Press Write"), (Node::Input(2), "Trigger Press Choose"), (Node::Output, "Trigger Hold Set target")] {
            r.laser(r.at_node(id, node));
            assert_eq!(r.hints()[0], wanted, "{node:?}");
        }
        let at = r.files.aim_button(0, 0).unwrap();
        r.laser(at);
        assert_eq!(r.hints(), ["Grip Press Grab", "Trigger Press Grind", "A Press Grind"]);
    }
    #[test]
    fn a_video_converter_is_used_with_wires_and_lasers() {
        if ["ffmpeg", "ffprobe"].iter().any(|p| std::process::Command::new(p).arg("-version").output().is_err()) {
            return eprintln!("skipped: no ffmpeg");
        }
        let mut r = Rig::new();
        r.run(&[], 1);
        let dir = place("converter");
        let clip = |name: &str, seconds: u32| {
            let made = std::process::Command::new("ffmpeg").args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", &format!("testsrc2=s=640x360:d={seconds}"), "-preset", "ultrafast"]).arg(dir.join(name)).status();
            assert!(made.unwrap().success());
            dir.join(name)
        };
        let (long, short) = (clip("long.mp4", 90), clip("short.mp4", 1));
        r.files.add_maker(Box::new(convert::Converter::new(r.files.temp.clone(), dir.join("config/settings.json"))));
        let id = r.taken(convert::VIDEO, Vec3::new(0.0, 1.2, -1.0));
        fn of(f: &Files, id: u32) -> &Gizmo {
            let Stuff::Gizmo(g) = &f.objects[&id].stuff else { panic!() };
            g
        }
        fn board(f: &Files, id: u32) -> gizmo::Board {
            of(f, id).board.clone().unwrap_or_default()
        }
        r.until(|f| !board(f, id).settings.is_empty());
        let place = r.body(id).pos;

        // Several in one object, by wire; then one by bringing the two together.
        let both = r.real(vec![long.clone(), short.clone()], LEFT);
        let note = r.real(vec![dir.join("a.txt")], LEFT + Vec3::Y * 0.5);
        assert_eq!(r.files.fits(note, Node::Copy, id, Some(Node::Input(0))), wire::Fit::No("Video takes video files".into()));
        let at = r.at_node(id, Node::Input(0));
        r.pull(both, Node::Copy, at, true);
        r.until(|f| board(f, id).ready);
        assert_eq!((board(&r.files, id).title.as_str(), r.files.objects[&id].body.pos), ("2 videos", place));
        let one = r.real(vec![short.clone()], LEFT);
        let beside = place + Vec3::X * (r.body(id).half.x + 0.05);
        r.files.objects.get_mut(&one).unwrap().body.pos = beside;
        r.files.objects.get_mut(&one).unwrap().body.grip(1, HAND);
        r.run(&[], 2);
        r.files.grip_up(1);
        r.until(|f| board(f, id).ready && board(f, id).title == "short.mp4" && of(f, id).picture.is_some());

        // A setting, and the button.
        let press = |r: &mut Rig, at: Vec3| {
            r.files.point(0, front(at), 9.0);
            assert!(r.files.press(0));
            r.run(&[], 2);
        };
        let number = r.files.objects.keys().position(|k| *k == id).unwrap();
        for (second, part) in [(true, None), (false, Some(3)), (true, Some(2))] {
            let at = r.files.aim_menu(number, second, part).unwrap();
            press(&mut r, at);
        }
        r.until(|f| board(f, id).settings[0].picks.chosen.as_deref() == Some("custom"));
        assert_eq!(board(&r.files, id).words, "Custom  ·  High quality");
        let go = r.files.aim_button(number, 0).unwrap();
        // The long one first, so that there is time to look.
        r.files.set_input(id, 0, Value::Files(vec![long, short]), None);
        press(&mut r, go);
        r.until(|f| of(f, id).bars.len() == 2);
        assert!(r.files.menu.as_ref().is_some_and(|m| m.1.settings.is_some()), "the list is still there");
        // What is set while it works is for the next one.
        for (second, part) in [(false, 1), (true, 1)] {
            let at = r.files.aim_menu(number, second, Some(part)).unwrap();
            press(&mut r, at);
        }
        r.until(|f| board(f, id).settings[1].value() != "MP4");
        assert!(of(&r.files, id).bars.iter().all(|b| b.detail.starts_with("MP4, 1080p")), "{:?}", of(&r.files, id).bars);
        assert_eq!(of(&r.files, id).run().as_deref(), Some("Add to queue"));
        assert_eq!((r.body(id).pos, r.files.aim_button(number, 0)), (place, Some(go)), "it stays where it is");
        r.files.sync(&mut Retained::default(), HEAD.unwrap(), r.now);
        assert!(r.files.objects[&id].stack.is_some());

        // It asks before it goes, and Cancel is preselected.
        assert!(r.files.dismiss_with_back(0, id));
        assert!(r.files.menu.as_ref().is_some_and(|m| m.1.second.is_some_and(|s| s.at == 0)) && r.body(id).real());
        assert!(r.dismissals().is_empty(), "nothing is heard while it asks");
        r.files.close_menu();
        assert!(r.dismissals().is_empty(), "nor if it stays");

        // The first is not wanted; the second comes out by itself, as a temporary file.
        let before = r.files.objects.len();
        let cancel = r.files.aim_bar(number, 0).unwrap();
        press(&mut r, cancel);
        r.until(|f| f.objects.len() == before + 1 && of(f, id).bars.is_empty() && of(f, id).jobs.is_empty());
        let out = r.files.objects.values().last().unwrap();
        assert!(out.files[0].ends_with("short.mp4") && r.files.temp.holds(&out.files[0]));
        r.files.sync(&mut Retained::default(), HEAD.unwrap(), r.now);
        assert!(r.files.objects[&id].stack.is_none());
        // At work again, and confirmed: it is heard once.
        r.files.set_input(id, 0, Value::Files(vec![dir.join("long.mp4")]), None);
        r.until(|f| board(f, id).ready);
        let go = r.files.aim_button(r.files.objects.keys().position(|k| *k == id).unwrap(), 0).unwrap();
        press(&mut r, go);
        r.until(|f| of(f, id).bars.len() == 1);
        r.dismissals();
        assert!(r.files.dismiss_with_back(0, id) && r.dismissals().is_empty());
        r.files.menu_key(0, id, Key::Right);
        r.files.menu_key(0, id, Key::Select);
        assert_eq!((r.vanishing(id), r.dismissals()), (true, vec![(Some(0), true)]));
        r.run(&[], 60);
        assert_eq!(r.dismissals(), []);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
