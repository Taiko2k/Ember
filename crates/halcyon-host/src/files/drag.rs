//! A drag from a node, from the press to what comes of letting go. What windows are offered has to
//! be there first: handles to files that are to be moved, a file with the text, or the empty folder
//! that finds out where a drop goes. Threads see to that, and only then the button goes down.

use std::path::PathBuf;

use halcyon_dnd::Action;
use glam::Vec3;

use super::desk::{After, Did};
use super::gizmo::{Goal, Takes, Value};
use super::object::Node;
use super::target::{Step, Target};
use super::wire::{Fit, Over};
use super::{Feel, Files, NOTE_S, PROBLEM_S, Pose, State, Stuff, follow, make, name};

/// Longest wait for a drive before a drag, s; the frames go on meanwhile.
const READY: f64 = 0.5;
/// The same for a file or folder that is made in Halcyon's own place.
const MADE: f64 = 2.0;
/// A wire of a gizmo offers windows nothing before it has left its node; let go sooner than this
/// it was a click, s.
const LEAVES: f64 = 0.1;
const CLICK: f64 = 0.35;
/// Nobody said how the drag ended: it is taken for a drop, s.
const SILENCE: f64 = 3.0;

/// What windows are offered.
pub(super) enum Carry {
    /// Nothing yet: the wire is still at its node.
    Home,
    /// Nothing at all.
    Nothing,
    /// The files; the handles to them are on their way.
    Handles,
    /// A file with the text, which is being written.
    Text,
    /// A folder of our own, once it is `made`.
    Folder { target: Target, made: bool },
    /// It is on offer.
    Files,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Button {
    Up,
    /// To be pressed now.
    Due,
    Down,
}

pub(super) struct NodeDrag {
    pub hand: usize,
    pub object: u32,
    pub node: Node,
    /// The file that is taken out of an open folder with it.
    pub out: Option<u32>,
    pub carry: Carry,
    pub button: Button,
    pub since: f64,
    pub number: u64,
    /// The file with the text.
    pub staged: Option<PathBuf>,
}

impl NodeDrag {
    pub fn new(hand: usize, object: u32, node: Node, now: f64) -> Self {
        Self { hand, object, node, out: None, carry: Carry::Home, button: Button::Up, since: now, number: 0, staged: None }
    }

    /// Files that are there already.
    pub fn offers(self) -> Self {
        Self { carry: Carry::Files, button: Button::Due, ..self }
    }
}

/// What a desktop drag that has started carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Load {
    /// Files of this object, to be moved.
    Move(u32),
    /// The folder that finds out where it goes.
    Probe,
}

/// Waits for the folder that a wire was let go over.
pub(super) struct Quest {
    pub object: u32,
    pub node: Node,
    target: Target,
    since: f64,
    ended: bool,
}

impl Files {
    pub(super) fn drag_node(&mut self, hand: usize, id: u32, node: Node) -> bool {
        // Not while it is on its way to the trash or gets another name.
        if !self.enabled() || !self.objects.get(&id).is_some_and(|o| !o.busy) {
            return false;
        }
        self.drags += 1;
        let mut n = NodeDrag { number: self.drags, ..NodeDrag::new(hand, id, node, self.now) };
        self.armed = None;
        self.end_pull(0.0);
        let o = self.objects.get_mut(&id).unwrap();
        let files = o.files.clone();
        if o.holds_files() && matches!(node, Node::Copy | Node::Move | Node::Contents) {
            let text = if node == Node::Contents { o.places_contents() } else { o.places(Some(node == Node::Move)) };
            o.tell(&text, false, self.now, NOTE_S);
        }
        let o = &mut *o;
        match (&o.stuff, node) {
            // No app is told of them: Halcyon finds the folder, and puts them there itself.
            (Stuff::Files, node) if o.only_files || node == Node::Contents => n.carry = self.probe(),
            (Stuff::Files, Node::Copy) => {
                n = n.offers();
                self.arm(files.clone(), Action::Copy);
            }
            (Stuff::Files, _) => {
                o.moving = Some(follow::Move::begin(&files));
                n.carry = Carry::Handles;
            }
            (Stuff::Text(text), Node::Copy) => {
                n.carry = Carry::Text;
                let (content, name, temp) = (make::Content::Text(text.text()), o.about.name.clone(), self.temp.clone());
                self.desk.run(After::Stage { drag: n.number }, move || Did::Wrote(write_temporary(&temp, &name, &content)));
            }
            (Stuff::Text(_) | Stuff::Folder(_), _) => n.carry = self.probe(),
            (Stuff::Gizmo(_), Node::Shot) => n.carry = self.probe(),
            (Stuff::Gizmo(_), _) => {}
        }
        self.temp.used(&files);
        self.node = Some(n);
        // No other name for what an app is about to move.
        if self.text_box().is_some() && self.menu.as_ref().is_some_and(|m| self.moves(m.0)) {
            self.close_menu();
        }
        self.feel.push(Feel::Click(hand));
        log::info!("[files] dragging from object {id}{}", match node {
            Node::Move => ", to move",
            Node::Contents => ", to move what is in it",
            _ => "",
        });
        true
    }

    fn probe(&self) -> Carry {
        Carry::Folder { target: Target::new(self.cache.join("targets")), made: false }
    }

    pub(super) fn arm(&self, files: Vec<PathBuf>, action: Action) {
        if let Some(d) = &self.dnd {
            d.arm(files, action);
        }
    }

    /// The button is to go down on the drag window now ([`crate::bridge::InputCmd::Grab`]); until
    /// then none is down for the drag that [`Files::start_drag`] or [`Files::start_solo`] began.
    pub fn take_grab(&mut self) -> bool {
        match &mut self.node {
            Some(n) if n.button == Button::Due => {
                n.button = Button::Down;
                true
            }
            _ => false,
        }
    }

    /// Once per frame: what the drag waits for may be there.
    pub(super) fn prepare(&mut self) {
        let now = self.now;
        let Some(n) = &mut self.node else { return };
        let waited = now - n.since;
        let left = !matches!(self.caught_before[n.hand], Some(Over { fit: Fit::Home, .. }));
        let mut offer = None;
        let mut problem = None;
        match &mut n.carry {
            Carry::Handles => {
                let ready = self.objects.get_mut(&n.object).and_then(|o| Some((o.files.clone(), o.moving.as_ref()?.ready())));
                match ready {
                    Some((files, true)) => offer = Some((files, Action::Move, Some(Load::Move(n.object)))),
                    _ if waited > READY => problem = Some("This drive doesn't answer. Nothing was moved"),
                    _ => {}
                }
            }
            Carry::Folder { target, made: made @ false } => match target.step() {
                Step::Made(p) => {
                    *made = true;
                    n.button = Button::Due;
                    self.armed = Some(Load::Probe);
                    if let Some(d) = &self.dnd {
                        d.arm(vec![p], Action::Move);
                    }
                }
                Step::Found(r) => problem = Some(r.err().unwrap_or("That didn't work")),
                Step::Wait if waited > MADE => problem = Some("This drive doesn't answer"),
                Step::Wait => {}
            },
            Carry::Text if waited > MADE && n.staged.is_none() => problem = Some("This drive doesn't answer"),
            Carry::Home if left && waited > LEAVES => {
                let asks = match (n.node, self.objects.get(&n.object).map(|o| &o.stuff)) {
                    (Node::Output, _) => true,
                    (Node::Input(i), Some(Stuff::Gizmo(g))) => g.inputs[i].design.takes == Takes::Folder,
                    _ => false,
                };
                // It has only now left.
                n.since = now;
                let target = asks.then(|| Target::new(self.cache.join("targets")));
                n.carry = target.map_or(Carry::Nothing, |target| Carry::Folder { target, made: false });
            }
            _ => {}
        }
        if let Some((files, action, load)) = offer {
            (n.carry, n.button) = (Carry::Files, Button::Due);
            self.armed = load;
            self.arm(files, action);
        }
        if let Some(why) = problem {
            let n = self.node.take().unwrap();
            self.solo = self.solo.take().filter(|s| s.hand != n.hand);
            if n.node == Node::Shot {
                self.shot_found(n.object, Err(why));
            } else {
                self.tell(n.object, why);
                self.feel.push(Feel::Refuse(n.hand));
            }
            log::info!("[files] the drag from object {} could not begin", n.object);
            self.undo(n);
        }
    }

    /// The file with the text of a drag is written.
    pub(super) fn staged(&mut self, drag: u64, made: Result<PathBuf, String>) {
        let Some(n) = self.node.as_mut().filter(|n| n.number == drag && matches!(n.carry, Carry::Text)) else {
            // Let go of meanwhile.
            return made.into_iter().for_each(|p| self.temp.discard(p));
        };
        match made {
            Ok(p) => {
                (n.carry, n.button, n.staged) = (Carry::Files, Button::Due, Some(p.clone()));
                self.arm(vec![p], Action::Copy);
            }
            Err(why) => {
                let n = self.node.take().unwrap();
                self.solo = self.solo.take().filter(|s| s.hand != n.hand);
                self.tell(n.object, &why);
                self.feel.push(Feel::Refuse(n.hand));
            }
        }
    }

    pub(super) fn tell(&mut self, object: u32, problem: &str) {
        let now = self.now;
        if let Some(o) = self.objects.get_mut(&object) {
            o.tell(problem, true, now, PROBLEM_S);
        }
    }

    /// No window gets what was on offer.
    fn undo(&mut self, n: NodeDrag) {
        if let Some(o) = self.objects.get_mut(&n.object).filter(|_| n.node == Node::Move) {
            o.moving = None;
        }
        if let Some(p) = n.staged {
            self.temp.discard(p);
        }
    }

    /// The button is up, over a window or in the air.
    pub fn released(&mut self, now: f64, on_window: bool, hand: Option<Pose>) {
        if let Some(drag) = self.tile_drag.take() {
            self.finish_folder_press(drag);
            return;
        }
        if self.click_page() || self.drop_on_desktop(on_window) {
            return;
        }
        let taken_back = std::mem::take(&mut self.taken_back);
        let Some(mut n) = self.node.take() else {
            if on_window {
                self.end_pull(now);
            } else if let Some(p) = &mut self.pull {
                p.released = Some((now, hand));
                if p.object.is_some() {
                    self.materialize_pull(now, hand);
                }
            }
            return;
        };
        if self.solo.as_ref().is_some_and(|s| s.waits.is_none()) {
            self.solo = None;
        }
        if let Some(d) = &self.dnd {
            d.disarm();
        }
        let over = self.caught[n.hand].take();
        if taken_back {
            return self.undo(n);
        }
        if let Some(id) = n.out {
            // It stays by the hand, and is connected.
            if let Some(Over { fit: Fit::Yes, object: gizmo, node, .. }) = &over
                && let Some(i) = self.input_taking(id, *gizmo, *node)
            {
                self.objects.get_mut(&id).unwrap().body.settle(hand);
                self.give(id, *gizmo, i, false, true);
                self.feel.push(Feel::Click(n.hand));
                return;
            }
            if self.drop_out(n.hand, n.object, id, over.as_ref()) {
                return;
            }
            let copied = if let Some(Over { fit: Fit::Yes, object: folder, .. }) = over
                && self.copy_target(id, folder)
            {
                self.remember(folder, id);
                true
            } else {
                false
            };
            if let Some(o) = self.objects.get_mut(&id) {
                if std::mem::take(&mut self.tile_returned) || copied || on_window && over.is_none() {
                    o.body.vanish(now);
                } else {
                    o.body.settle(hand);
                }
            }
            return;
        }
        let click = now - n.since < CLICK && matches!(n.carry, Carry::Home);
        match over {
            Some(Over { fit: Fit::Yes, object, node, .. }) => {
                let (hand, from, wire) = (n.hand, n.object, n.node);
                self.undo(n);
                let tile = self.on_tile[hand].filter(|t| t.0 == object).and_then(|(_, t)| self.objects.get(&object)?.open_folder()?.files.get(t));
                match (wire, tile.map(|t| t.entry.path.clone())) {
                    (Node::Input(i), Some(path)) => self.link(from, i, path),
                    _ => self.connect_wire(from, wire, object, node),
                }
            }
            Some(over) => {
                self.springs[n.hand] = Some(super::wire::Spring::new(n.object, n.node, over.at, now));
                if let Fit::No(_) = over.fit {
                    self.feel.push(Feel::Refuse(n.hand));
                    log::info!("[files] object {} doesn't take the wire", over.object);
                } else if click {
                    self.click_node(n.hand, n.object, n.node);
                } else if n.node == Node::Output {
                    self.set_goal(n.object, Goal::Middle);
                }
                self.undo(n);
            }
            None if click => self.click_node(n.hand, n.object, n.node),
            None if self.wire_input(n.hand, &n).is_some() => {
                let (_, i, _, found) = self.wire_input(n.hand, &n).unwrap();
                let (hand, id, node) = (n.hand, n.object, n.node);
                self.undo(n);
                match found {
                    Ok(path) => {
                        self.link(id, i, path);
                        self.feel.push(Feel::Click(hand));
                    }
                    Err(why) => {
                        self.springs[hand] = self.ends[hand].map(|end| super::wire::Spring::new(id, node, end, now));
                        self.tell(id, &why);
                        self.feel.push(Feel::Refuse(hand));
                    }
                }
            }
            // A gun may point at the page by now, but its shot was made at a window.
            None if n.node != Node::Shot && self.browser_target(n.hand).is_some() => {
                let (id, node, folder) = (n.object, n.node, self.browser_target(n.hand).unwrap());
                self.undo(n);
                self.wire_to_page(id, node, folder);
            }
            None if on_window => match std::mem::replace(&mut n.carry, Carry::Nothing) {
                // Should nobody tell how it ended, the files are watched all the same.
                Carry::Files => {
                    if let Some(m) = self.objects.get_mut(&n.object).filter(|_| n.node == Node::Move).and_then(|o| o.moving.as_mut()) {
                        m.ended(true);
                    }
                }
                Carry::Folder { target, made: true } if n.button == Button::Down => {
                    self.quests.push(Quest { object: n.object, node: n.node, target, since: now, ended: false });
                    if let Some(o) = self.objects.get_mut(&n.object).filter(|_| n.node != Node::Shot) {
                        o.tell("Looking for the folder", false, now, f64::INFINITY);
                    }
                }
                Carry::Nothing => {
                    let wants = self.objects.get(&n.object).and_then(|o| o.input(n.node)).map(|i| i.design.wants());
                    self.tell(n.object, &wants.unwrap_or_default());
                    self.feel.push(Feel::Refuse(n.hand));
                }
                _ => {
                    // A gun says so itself.
                    if n.node != Node::Shot {
                        self.tell(n.object, "It wasn't ready yet. Nothing was dropped");
                        self.feel.push(Feel::Refuse(n.hand));
                    }
                    self.undo(n);
                }
            },
            None => {
                let end = self.ends[n.hand].or(hand.map(|h| h.0));
                let (id, node) = (n.object, n.node);
                self.undo(n);
                self.into_the_air(id, node, end);
            }
        }
    }

    /// A wire was let go where nothing is.
    fn into_the_air(&mut self, id: u32, node: Node, end: Option<Vec3>) {
        let (Some(o), Some(end)) = (self.objects.get(&id), end) else { return };
        match (&o.stuff, node) {
            (Stuff::Gizmo(_), Node::Output) => self.set_goal(id, Goal::Point(end)),
            (Stuff::Gizmo(g), Node::Input(i)) if g.inputs[i].set() => self.set_input(id, i, Value::None, None),
            (Stuff::Text(text), Node::Copy) => {
                let (content, name, temp) = (make::Content::Text(text.text()), o.about.name.clone(), self.temp.clone());
                self.desk.run(After::Loose { at: end }, move || Did::Wrote(write_temporary(&temp, &name, &content)));
            }
            _ => {}
        }
    }

    /// The desktop drag is over.
    pub(super) fn drag_ended(&mut self, load: Option<Load>, dropped: bool) {
        match load {
            Some(Load::Move(id)) => {
                if let Some(m) = self.objects.get_mut(&id).and_then(|o| o.moving.as_mut()) {
                    m.ended(dropped);
                }
            }
            Some(Load::Probe) => {
                if let Some(q) = self.quests.iter_mut().find(|q| !q.ended) {
                    q.ended = true;
                    q.target.ended(dropped);
                }
            }
            None => {}
        }
        log::info!("[files] drag from an object ended: {}", match (dropped, load) {
            (false, _) => "not dropped",
            (true, None) => "copied",
            (true, Some(Load::Move(_))) => "to be moved",
            (true, Some(Load::Probe)) => "looking for the folder",
        });
    }

    /// Folders that were looked for, and found or not.
    pub(super) fn follow_quests(&mut self) {
        let now = self.now;
        let mut found = Vec::new();
        self.quests.retain_mut(|q| {
            if !q.ended && now - q.since > SILENCE {
                q.ended = true;
                q.target.ended(true);
            }
            match q.target.step() {
                Step::Found(answer) => {
                    found.push((q.object, q.node, answer));
                    false
                }
                _ => true,
            }
        });
        for (id, node, answer) in found {
            log::info!("[files] the folder for object {id} is {}", if answer.is_ok() { "found" } else { "not known" });
            if node == Node::Shot {
                self.shot_found(id, answer);
                continue;
            }
            let Some(o) = self.objects.get_mut(&id) else { continue };
            o.note = None;
            match (answer, node) {
                (Err(why), _) => self.tell(id, why),
                (Ok(folder), Node::Output) => {
                    o.tell("Results go into that folder", false, now, NOTE_S);
                    self.set_goal(id, Goal::Folder(folder));
                }
                (Ok(folder), Node::Input(i)) => self.set_input(id, i, Value::Files(vec![folder]), None),
                (Ok(folder), Node::Contents) => self.empty_into(id, folder),
                (Ok(folder), _) => self.write_into(id, folder, node == Node::Move),
            }
        }
    }

    /// Writes what a transient object holds into a folder; with `becomes` it is that from then on.
    pub(super) fn write_into(&mut self, id: u32, folder: PathBuf, becomes: bool) {
        let now = self.now;
        if self.place_contents(id, &folder, becomes) {
            return;
        }
        let Some(o) = self.objects.get_mut(&id).filter(|o| !o.busy) else { return };
        let content = match &o.stuff {
            Stuff::Folder(files) => make::Content::Folder(files.iter().map(|f| f.path.clone()).collect()),
            Stuff::Text(text) => make::Content::Text(text.text()),
            _ => return,
        };
        // Nothing is to change about it until then.
        o.busy = true;
        o.tell("Writing", false, now, f64::INFINITY);
        let name = o.about.name.clone();
        if self.writing == Some(id) {
            self.writing = None;
        }
        if let (true, make::Content::Folder(files)) = (becomes, &content) {
            // The Move node moves the originals into it.
            let files = files.clone();
            return self.desk.run(After::Write { object: id, becomes }, move || match make::write(&folder, &name, &make::Content::Folder(Vec::new())) {
                Ok((made, _)) => {
                    let (done, _) = make::place(&made, &files, true);
                    let missing = files.iter().filter(|f| !done.iter().any(|d| d.0 == **f)).map(|f| make::shown(f)).collect();
                    Did::Filled(made, done, missing)
                }
                Err(e) => Did::Wrote(Err(e)),
            });
        }
        self.desk.run(After::Write { object: id, becomes }, move || Did::Wrote(make::write(&folder, &name, &content)));
    }

    /// A folder that was only in memory is on the disk, and these files were moved into it.
    pub(super) fn filled(&mut self, id: u32, made: PathBuf, done: Vec<(PathBuf, PathBuf)>, missing: Vec<String>) {
        done.iter().for_each(|(from, to)| self.now_at(from, to));
        self.written(id, true, Ok((made, missing)));
        if let Some(o) = self.objects.get_mut(&id) {
            o.moved = done;
        }
    }

    /// The files of a folder go into that one without it. False: it is to go as a whole.
    pub(super) fn place_contents(&mut self, id: u32, folder: &std::path::Path, moved: bool) -> bool {
        if !self.objects.get(&id).is_some_and(|o| o.only_files && o.holds_files()) {
            return false;
        }
        self.send_contents(id, folder, moved);
        true
    }

    /// The Contents node: all that is in a folder moves into that one, and the folder stays.
    pub(super) fn empty_into(&mut self, id: u32, folder: PathBuf) {
        self.send_contents(id, &folder, true);
    }

    fn send_contents(&mut self, id: u32, folder: &std::path::Path, moved: bool) {
        let now = self.now;
        let Some(o) = self.objects.get_mut(&id).filter(|o| o.holds_files() && !o.busy && o.moving.is_none()) else { return };
        let (folder, from, some) = (folder.to_path_buf(), o.files.first().cloned(), match &o.stuff {
            Stuff::Folder(f) => f.iter().map(|e| e.path.clone()).collect(),
            _ => Vec::new(),
        });
        o.busy = true;
        o.tell(if moved { "Moving" } else { "Copying" }, false, now, f64::INFINITY);
        self.desk.run(After::Contents { object: id, moved, back: false }, move || {
            // What is in it now, not when it was last looked at.
            let files = match &from {
                Some(from) if folder.starts_with(from) => Err("It can't go into itself".into()),
                Some(from) => make::all_in(from),
                None => Ok(some),
            };
            match files {
                Ok(files) => {
                    let (done, problem) = make::place(&folder, &files, moved);
                    Did::Placed(done, problem)
                }
                Err(e) => Did::Placed(Vec::new(), Some(e)),
            }
        });
    }

    /// What was moved last goes back.
    pub(super) fn move_back(&mut self, id: u32) {
        let now = self.now;
        let Some(o) = self.objects.get_mut(&id).filter(|o| !o.busy) else { return };
        let moved = o.moved.clone();
        o.busy = true;
        o.tell("Moving back", false, now, f64::INFINITY);
        self.desk.run(After::Contents { object: id, moved: true, back: true }, move || {
            let (done, problem) = make::back(&moved);
            Did::Placed(done, problem)
        });
    }

    pub(super) fn contents_placed(&mut self, id: u32, moved: bool, back: bool, done: Vec<(PathBuf, PathBuf)>, problem: Option<String>) {
        let now = self.now;
        log::info!("[files] {} files of folder {id} {}", done.len(), if back { "moved back" } else if moved { "moved" } else { "copied" });
        if moved {
            done.iter().for_each(|(from, to)| self.now_at(from, to));
        }
        self.browser.touch();
        self.came_into(&done);
        let Some(o) = self.objects.get_mut(&id) else { return };
        o.busy = false;
        let count = if done.len() == 1 { "1 file".into() } else { format!("{} files", done.len()) };
        let did = if back { "moved back" } else if moved { "moved. Undo is in the menu" } else { "copied" };
        match problem {
            // How many did arrive counts, too.
            Some(why) => o.tell(&format!("{why}. {count} {}", if moved { "moved" } else { "copied" }), true, now, PROBLEM_S),
            None => o.tell(&format!("{count} {did}"), false, now, NOTE_S),
        }
        if back {
            // Those that could not go back can be tried again.
            o.moved.retain(|(_, to)| !done.iter().any(|(from, _)| from == to));
        } else if moved && !done.is_empty() {
            o.moved = done;
        }
        if o.is_folder() {
            self.loader.ask(id, &o.files[0], super::What::List);
        }
    }

    /// It has a place on the disk now.
    pub(super) fn written(&mut self, id: u32, becomes: bool, made: Result<(PathBuf, Vec<String>), String>) {
        let now = self.now;
        let Some(o) = self.objects.get_mut(&id) else { return };
        (o.busy, o.note) = (false, None);
        let (path, missing) = match made {
            Ok(m) => m,
            Err(why) => return self.tell(id, &why),
        };
        log::info!("[files] object {id} is written{}", if becomes { ", and is that now" } else { "" });
        match &missing[..] {
            [] => o.tell("Written", false, now, NOTE_S),
            [one] => o.tell(&format!("One file is missing. {one}"), true, now, PROBLEM_S),
            [one, more @ ..] => o.tell(&format!("{} files are missing. {one} and {} more", missing.len(), more.len()), true, now, PROBLEM_S),
        }
        if becomes {
            if self.menu.as_ref().is_some_and(|m| m.0 == id) {
                self.menu = None;
            }
            let o = self.objects.get_mut(&id).unwrap();
            (o.stuff, o.files, o.given) = (Stuff::Files, vec![path], None);
            o.dirty_text = false;
            if o.expanded {
                // It is read when it is opened again.
                (o.expanded, o.asked) = (false, None);
            }
            for p in o.folder.take().iter().flat_map(|f| f.pictures()) {
                self.icons.drop_cover(p);
            }
            self.look_up(id);
        }
    }
}

/// In an entry of its own among the temporary files. Not for a frame loop.
fn write_temporary(temp: &super::temp::Temp, name: &str, content: &make::Content) -> Result<(PathBuf, Vec<String>), String> {
    let folder = temp.folder().map_err(|_| "Halcyon can't write temporary files")?;
    make::write(&folder, name, content)
}

/// A name for something that has none.
pub(super) fn loose_name(given: Option<&str>, stuff: &Stuff) -> String {
    given.and_then(|n| name::check(n).ok()).unwrap_or_else(|| if matches!(stuff, Stuff::Folder(_)) { "New Folder" } else { "New Text.txt" }.into())
}

/// Out of the hand that let go of it.
pub(super) fn resting(state: &State) -> bool {
    matches!(state, State::Resting)
}
