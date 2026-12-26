//! What gizmos do among the objects: they come out of the drawer, get what they need by wire, by a
//! click or by being brought together with something, work, and send out their results.

use std::path::{Path, PathBuf};

use glam::Vec3;

use super::desk::{After, Did};
use super::drag::resting;
use super::gizmo::{Ask, Design, FLASH_S, Gizmo, Goal, Maker, Needs, STOP, Say, Setting, Takes, Value};
use super::menu::{Menu, Panel, Picks};
use super::name::TextBox;
use super::object::{Node, REACH};
use super::crop;
use super::preview::Entry;
use super::wire::inputs_for;
use super::{Feel, Files, NOTE_S, Object, PROBLEM_S, Pose, State, Stuff, make};

/// Two things this close belong together, m: the zone in which a held object combines with another
/// one. The nearest one counts. (Below [`super::spacing::NEAR_HELD`], so that it waits there.)
pub(super) const CLOSE: f32 = 0.10;
/// Once joined, this far apart they don't.
pub(super) const APART: f32 = CLOSE + 0.06;
/// The same as [`CLOSE`] for what already lay beside it when it was taken.
const TOUCHING: f32 = 0.03;
const _: () = assert!(TOUCHING < CLOSE && CLOSE < APART && APART < super::spacing::NEAR_HELD);
/// Results stop this far beside the gizmo's edge, and this far from each other, m.
const BESIDE: f32 = 0.16;
const LINE: f32 = 0.18;

/// Halcyon's own.
pub const FOLDER: &str = "halcyon.folder";
pub const TEXT: &str = "halcyon.text";

/// A held object and one it is close to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Meet {
    pub item: u32,
    pub to: u32,
    /// The inputs that would take it: only one of them joins by itself. None: a folder remembers it.
    pub inputs: Vec<usize>,
    pub moves: bool,
}

impl Meet {
    pub fn joins(&self) -> bool {
        self.inputs.len() < 2
    }
}

impl Files {
    /// Halcyon's own ones that work, and those of scaffolds.
    pub fn add_maker(&mut self, maker: Box<dyn Maker>) {
        self.makers.push(maker);
    }

    /// What the drawer offers, for the module that draws it.
    pub fn drawer(&self) -> String {
        let own = [(FOLDER, "Empty folder", "file:folder"), (TEXT, "Text", "file:document")].map(|(id, label, icon)| serde_json::json!({ "id": id, "label": label, "icon": icon }));
        let theirs = self.makers.iter().flat_map(|m| m.designs()).map(|d| serde_json::json!({ "id": d.id, "label": d.label, "icon": d.icon }));
        serde_json::json!({ "gizmos": own.into_iter().chain(theirs).collect::<Vec<_>>() }).to_string()
    }

    fn design(&self, id: &str) -> Option<(usize, Design)> {
        self.makers.iter().enumerate().find_map(|(k, m)| Some((k, m.designs().into_iter().find(|d| d.id == id)?)))
    }

    /// One out of the drawer: it comes from there to the hand. It stays in the drawer, too.
    pub fn take(&mut self, id: &str, hand: usize, from: Vec3, pose: Option<Pose>) -> Result<(), String> {
        let stuff = match id {
            FOLDER => Stuff::Folder(Vec::new()),
            TEXT => Stuff::Text(TextBox::prose("", true)),
            _ => {
                let (maker, design) = self.design(id).ok_or("no such gizmo")?;
                let extra = self.makers[maker].extra(&design.id);
                let mut gizmo = Gizmo::new(maker, design, extra);
                gizmo.gun = (id == super::gun::ID).then(|| Box::new(super::gun::Gun::new()));
                Stuff::Gizmo(Box::new(gizmo))
            }
        };
        let object = self.bring(stuff, from, None);
        self.objects.get_mut(&object).unwrap().body.settle(pose);
        if id == TEXT {
            self.writing = Some(object);
        }
        self.feel.push(Feel::Click(hand));
        log::info!("[files] object {object} is there: {id}");
        Ok(())
    }

    pub(super) fn bring(&mut self, stuff: Stuff, at: Vec3, tag: Option<String>) -> u32 {
        let (eye, now) = (self.eye, self.now);
        let taken = if let Stuff::Gizmo(g) = &stuff { Some((g.maker, g.design.id.clone())) } else { None };
        let id = self.insert(stuff, Vec::new(), at, Some(eye), State::Resting, now, None);
        if let Some((maker, gizmo)) = taken {
            self.makers[maker].ask(Ask::Taken { object: id, gizmo, tag });
        }
        id
    }

    pub(super) fn gizmo(&mut self, id: u32) -> Option<&mut Gizmo> {
        match &mut self.objects.get_mut(&id)?.stuff {
            Stuff::Gizmo(g) => Some(g),
            _ => None,
        }
    }

    fn ask(&mut self, id: u32, ask: Ask) {
        if let Some(maker) = self.gizmo(id).map(|g| g.maker) {
            self.makers[maker].ask(ask);
        }
    }

    // ---- inputs

    /// `from`: the object it comes from, and whether that was by bringing them together.
    pub(super) fn set_input(&mut self, id: u32, i: usize, value: Value, from: Option<(u32, bool)>) {
        let Some(input) = self.gizmo(id).and_then(|g| g.inputs.get_mut(i)) else { return };
        // One value at a time.
        (input.value, input.chosen, input.from, input.flash) = (value.clone(), None, from, 0.0);
        let input = input.design.id.clone();
        self.ask(id, Ask::Input { object: id, input, value });
        self.reshape(id);
    }

    /// `moved`: to be moved, for an input that does that.
    pub(super) fn give(&mut self, from: u32, gizmo: u32, i: usize, joined: bool, moved: bool) {
        let Some(o) = self.objects.get(&from) else { return };
        let value = match &o.stuff {
            Stuff::Text(t) => Value::Text(t.text()),
            _ => Value::Files(o.files.clone()),
        };
        self.temp.used(&o.files.clone());
        if let Some(input) = self.gizmo(gizmo).and_then(|g| g.inputs.get_mut(i)) {
            input.moves = input.design.moves && moved;
        }
        self.set_input(gizmo, i, value, Some((from, joined)));
        log::info!("[files] object {from} is connected to input {i} of object {gizmo}");
    }

    /// An input gets a file or folder that no object stands for. It is only read.
    pub(super) fn link(&mut self, gizmo: u32, i: usize, path: PathBuf) {
        self.temp.used(std::slice::from_ref(&path));
        if let Some(input) = self.gizmo(gizmo).and_then(|g| g.inputs.get_mut(i)) {
            input.moves = false;
        }
        self.set_input(gizmo, i, Value::Files(vec![path]), None);
        log::info!("[files] input {i} of object {gizmo} is connected to a file or folder on show");
    }

    /// A wire was let go over something that takes it.
    pub(super) fn connect_wire(&mut self, from: u32, wire: Node, to: u32, node: Option<Node>) {
        match wire {
            Node::Output => self.set_goal(from, Goal::Object(to)),
            Node::Input(i) => self.give(to, from, i, false, node == Some(Node::Move)),
            Node::Shot => {}
            Node::Contents => {
                if let Some(folder) = self.objects.get(&to).filter(|b| b.is_folder()).map(|b| b.files[0].clone()) {
                    self.empty_into(from, folder);
                }
            }
            Node::Copy | Node::Move => {
                let (Some(a), Some(b)) = (self.objects.get(&from), self.objects.get(&to)) else { return };
                match &b.stuff {
                    Stuff::Gizmo(_) => {
                        let i = if let Some(Node::Input(i)) = node { Some(i) } else { inputs_for(b, a).first().copied() };
                        if let Some(i) = i {
                            self.give(from, to, i, false, wire == Node::Move);
                        }
                    }
                    Stuff::Folder(_) => self.remember(to, from),
                    _ if !matches!(a.stuff, Stuff::Files) => {
                        let folder = b.files[0].clone();
                        self.write_into(from, folder, wire == Node::Move);
                    }
                    _ => {
                        let folder = b.files[0].clone();
                        self.put_files(from, folder, wire == Node::Move, false);
                    }
                }
            }
        }
    }

    pub(super) fn put_files(&mut self, item: u32, folder: PathBuf, moved: bool, dismiss: bool) {
        if self.place_contents(item, &folder, moved) {
            return;
        }
        let Some(o) = self.objects.get_mut(&item).filter(|o| !o.busy && !o.saving_text && o.moving.is_none()) else { return };
        let files = o.files.clone();
        let ours = files.iter().all(|f| self.temp.holds(f));
        o.busy = moved;
        o.tell(if moved { "Moving" } else { "Copying" }, false, self.now, f64::INFINITY);
        self.desk.run(After::Put { object: item, moved, dismiss }, move || {
            let (done, problem) = if moved && ours { make::give(&folder, &files) } else { make::put(&folder, &files, moved) };
            Did::Placed(done, problem)
        });
    }

    pub(super) fn move_target(&self, item: u32, target: u32) -> Option<&Path> {
        let b = self.objects.get(&target)?;
        let [folder] = b.files.as_slice() else { return None };
        (!b.busy && b.body.real() && b.about.kind == super::Kind::Folder && self.may_move(item, folder)).then_some(folder.as_path())
    }

    /// Its files can go into that folder, and are not in it yet.
    pub(super) fn may_move(&self, item: u32, folder: &Path) -> bool {
        self.objects.get(&item).is_some_and(|a| {
            matches!(a.stuff, Stuff::Files) && !a.files.is_empty() && !a.busy && !a.saving_text && !a.text_dirty() && a.moving.is_none()
                && !a.files.iter().any(|f| folder.starts_with(f) || !a.only_files && f.parent() == Some(folder))
        })
    }

    pub(super) fn move_drop(&mut self, item: u32, target: u32, _now: f64) {
        if let Some(folder) = self.move_target(item, target).map(Path::to_path_buf) {
            self.put_files(item, folder, true, true);
        }
    }

    pub(super) fn copy_target(&self, item: u32, target: u32) -> bool {
        let (Some(source), Some(folder)) = (self.objects.get(&item), self.objects.get(&target)) else { return false };
        let Stuff::Folder(files) = &folder.stuff else { return false };
        matches!(source.stuff, Stuff::Files) && !source.busy && !folder.busy && folder.body.real()
            && source.files.iter().any(|path| !files.iter().any(|entry| entry.path == *path))
    }

    /// A folder that is only in memory has these files in it from now on. They stay where they are.
    pub(super) fn remember(&mut self, folder: u32, item: u32) {
        let Some(new) = self.objects.get(&item) else { return };
        let one = new.files.len() == 1;
        let entry = |p: &PathBuf| {
            let name = p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned();
            let kind = if one { new.about.kind } else { super::preview::at_first(std::slice::from_ref(p), None).kind };
            Entry { path: p.clone(), name, kind }
        };
        let new: Vec<Entry> = new.files.iter().map(entry).collect();
        let Some(Stuff::Folder(files)) = self.objects.get_mut(&folder).map(|o| &mut o.stuff) else { return };
        for e in new {
            if !files.iter().any(|f| f.path == e.path) {
                files.push(e);
            }
        }
        let count = files.len();
        self.relist(folder);
        log::info!("[files] folder {folder} remembers {count} files");
    }

    /// A click on a node: a list, or a text box.
    pub(super) fn click_node(&mut self, hand: usize, id: u32, node: Node) {
        let (Node::Input(i), now) = (node, self.now) else { return };
        let Some(input) = self.gizmo(id).and_then(|g| g.inputs.get(i)) else { return };
        let title = input.design.label.clone();
        let machine = self.objects.get(&id).is_some_and(|o| super::printer::deck(o).is_some());
        if machine && self.menu.as_ref().is_some_and(|(of, m)| *of == id && m.alone == Some(i)) {
            self.close_menu();
            return self.feel.push(Feel::Click(hand));
        }
        let Some(input) = self.gizmo(id).and_then(|g| g.inputs.get(i)) else { return };
        let menu = match input.design.takes {
            Takes::Text if machine && input.set() => {
                let written = if let Value::Text(t) = &input.value { Some(t.clone()) } else { None };
                let edits = written.is_some();
                let text = written.unwrap_or_else(|| input.short());
                Some(Menu::alone(i, Panel::Shows { title, text, edits, clears: true }, None, 0, now))
            }
            Takes::Text => {
                let text = if let Value::Text(t) = &input.value { t.clone() } else { String::new() };
                let mut text = TextBox::prose(&text, false);
                if machine {
                    text.message = Some(("Say it with B, type, or drop a text file".into(), false));
                }
                Some(Menu::alone(i, Panel::Text { title, confirm: "Set".into(), start: None }, Some(text), 1, now))
            }
            Takes::Choice if !input.choices.is_empty() => {
                let at = input.choices.iter().position(|c| Some(&c.id) == input.chosen.as_ref()).unwrap_or(0);
                let picks = Picks { chosen: input.chosen.clone(), ..Picks::default() };
                Some(Menu::alone(i, Panel::Choices { title, choices: input.choices.clone(), picks }, None, at, now))
            }
            // Its cartridge comes up like the others.
            Takes::File | Takes::Files | Takes::Folder if machine => {
                let folder = input.design.takes == Takes::Folder;
                let what = if folder { "its folder".to_owned() } else { format!("a {} file", input.design.extensions.first().map_or("picture", |e| e.as_str())) };
                let how = format!("Drop {what} on it, or draw a line from its ring.");
                let text = match &input.short()[..] {
                    "" if folder => format!("It is ready. For another one: {}", how.replacen('D', "d", 1)),
                    "" => input.design.empty.clone().unwrap_or_else(|| format!("Nothing is in it. {how}")),
                    name => name.to_owned(),
                };
                Some(Menu::alone(i, Panel::Shows { title, text, edits: false, clears: !folder && input.set() }, None, 0, now))
            }
            _ => None,
        };
        match menu {
            Some(m) => {
                self.writing = None;
                self.objects.get_mut(&id).unwrap().note = None;
                self.menu = Some((id, m));
            }
            None => {
                let text = input.design.wants();
                self.objects.get_mut(&id).unwrap().tell(&text, false, now, NOTE_S);
            }
        }
        self.feel.push(Feel::Click(hand));
    }

    /// Something was chosen or entered at an input.
    pub(super) fn entered(&mut self, id: u32, i: usize, what: String) {
        let Some(input) = self.gizmo(id).and_then(|g| g.inputs.get_mut(i)) else { return };
        if input.design.takes == Takes::Choice {
            (input.chosen, input.value, input.from) = (Some(what.clone()), Value::None, None);
            let option = input.design.id.clone();
            self.ask(id, Ask::Choose { object: id, option, choice: what });
            self.reshape(id);
        } else {
            let value = if what.trim().is_empty() { Value::None } else { Value::Text(what) };
            self.set_input(id, i, value, None);
        }
    }

    // ---- bringing two things together

    pub(super) fn meet(&self, a: u32, b: u32) -> Option<Meet> {
        let (x, y) = (self.objects.get(&a)?, self.objects.get(&b)?);
        let one = |item: (u32, &Object), to: (u32, &Object)| match (&item.1.stuff, &to.1.stuff) {
            _ if item.1.busy || to.1.busy => None,
            (Stuff::Files, Stuff::Files) if self.move_target(item.0, to.0).is_some() => {
                Some(Meet { item: item.0, to: to.0, inputs: Vec::new(), moves: true })
            }
            // Nothing on the disk changes: it only remembers them.
            (Stuff::Files, Stuff::Folder(_)) if self.copy_target(item.0, to.0) => {
                Some(Meet { item: item.0, to: to.0, inputs: Vec::new(), moves: false })
            }
            (Stuff::Files | Stuff::Text(_), Stuff::Gizmo(g)) if !g.inputs.iter().any(|i| i.from.is_some_and(|f| f.0 == item.0)) => {
                let inputs = inputs_for(to.1, item.1);
                (!inputs.is_empty()).then_some(Meet { item: item.0, to: to.0, inputs, moves: false })
            }
            _ => None,
        };
        match (one((a, x), (b, y)), one((b, y), (a, x))) {
            (Some(m), None) | (None, Some(m)) => Some(m),
            _ => None,
        }
    }

    pub(super) fn apart(&self, a: u32, b: u32) -> f32 {
        let (Some(a), Some(b)) = (self.objects.get(&a), self.objects.get(&b)) else { return f32::INFINITY };
        b.body.distance(a.body.pos) - a.body.half.min_element()
    }

    /// Once per frame: which held objects are close to something that takes them, or that they give
    /// something to.
    pub(super) fn find_meets(&mut self) {
        for hand in 0..2 {
            let held = self.objects.iter().find(|(_, o)| o.body.holder() == Some(hand)).map(|(id, _)| *id);
            let others = self.objects.iter().filter(|(id, o)| Some(**id) != held && o.body.real()).map(|(id, _)| *id);
            let near = held.filter(|_| self.wired().is_none()).and_then(|h| {
                let near = others.map(|id| (id, self.apart(h, id))).filter(|n| n.1 <= if self.lay_beside(hand, n.0) { TOUCHING } else { CLOSE }).filter_map(|(id, d)| {
                    let m = self.meet(h, id)?;
                    // Past a gun that has its folder others are only carried by, or shot at.
                    (!m.moves || m.item == h).then_some((m, d)).filter(|(m, _)| m.to != h || !self.gun_loaded(h))
                });
                near.min_by(|a, b| a.1.total_cmp(&b.1)).map(|n| n.0)
            });
            // Into a folder it only shows.
            if near.as_ref().is_some_and(|m| !m.inputs.is_empty()) && near != self.meets[hand] {
                self.feel.push(Feel::Hover(hand));
            }
            self.meets[hand] = near;
        }
        // Pulled apart again, or gone; and a text that has changed.
        let mut news = Vec::new();
        for (id, o) in &self.objects {
            let Stuff::Gizmo(g) = &o.stuff else { continue };
            for (i, input) in g.inputs.iter().enumerate() {
                let Some((from, joined)) = input.from else { continue };
                let source = self.objects.get(&from).filter(|s| s.body.real());
                let held = o.body.holder().is_some() || source.is_some_and(|s| s.body.holder().is_some());
                if joined && !input.design.moves && held && source.is_some() && self.apart(from, *id) > APART {
                    news.push((*id, i, Value::None, None));
                } else if let Some(Stuff::Text(t)) = source.map(|s| &s.stuff) {
                    if !matches!(&input.value, Value::Text(old) if *old == t.text()) {
                        news.push((*id, i, Value::Text(t.text()), input.from));
                    }
                } else if source.is_none() {
                    news.push((*id, i, input.value.clone(), None));
                }
            }
        }
        for (id, i, value, from) in news {
            if value == Value::None {
                log::info!("[files] input {i} of object {id} is disconnected");
            }
            self.set_input(id, i, value, from);
        }
    }

    /// A hand let go of this object, not in a throw.
    pub(super) fn let_go_of(&mut self, hand: usize, id: u32) {
        let Some(m) = self.meets[hand].take().filter(|m| m.joins() && (m.item == id || m.to == id)) else { return };
        if m.moves {
            self.move_drop(m.item, m.to, self.now);
            self.feel.push(Feel::Click(hand));
            return;
        }
        if !self.objects.get(&id).is_some_and(|o| resting(&o.body.state)) {
            return;
        }
        match m.inputs.first() {
            Some(i) => self.give(m.item, m.to, *i, true, true),
            None if self.copy_target(m.item, m.to) => {
                self.remember(m.to, m.item);
                if let Some(source) = self.objects.get_mut(&m.item).filter(|o| o.precious().is_none()) {
                    source.body.vanish(self.now);
                }
            }
            None => return,
        }
        self.feel.push(Feel::Click(hand));
    }

    // ---- working

    /// The trigger while holding it, or its button.
    pub(super) fn activate(&mut self, hand: usize, id: u32) {
        if self.gun_in(hand) == Some(id) {
            return self.shoot(hand, id);
        }
        // With what is in its open text box.
        let open = self.menu.as_ref().filter(|m| m.0 == id).and_then(|(_, m)| Some((m.alone?, m.text.as_ref()?.text())));
        if let Some((i, text)) = open {
            self.close_menu();
            self.entered(id, i, text);
        }
        self.jobs += 1;
        let (job, until) = (self.jobs, self.now + FLASH_S);
        let Some(g) = self.gizmo(id) else { return };
        if let Some(n) = &g.needs {
            if let Some(i) = n.input {
                g.inputs[i].flash = until;
            }
            return self.feel.push(Feel::Refuse(hand));
        }
        if g.design.run.is_none() {
            return;
        }
        g.jobs.push((job, hand));
        self.ask(id, Ask::Run { job, object: id });
        self.feel.push(Feel::Click(hand));
        log::info!("[files] object {id} is activated");
    }

    /// One of its buttons.
    pub(super) fn press_button(&mut self, hand: usize, id: u32, i: usize) {
        if self.objects.get(&id).is_some_and(|o| o.text_box().is_some()) {
            return self.write(hand, id);
        }
        let Some(g) = self.gizmo(id) else { return };
        match g.needs.as_ref().map(|n| n.actions.get(i).map(|a| a.id.clone())) {
            None if i > 0 => self.press_control(hand, id, crop::CONTROLS[i]),
            // Its place shows how far it is.
            None if g.crop.is_some() && g.busy.is_some() => self.feel.push(Feel::Refuse(hand)),
            None => self.activate(hand, id),
            Some(Some(action)) => {
                self.ask(id, Ask::Action { object: id, action });
                self.feel.push(Feel::Click(hand));
            }
            Some(None) => {}
        }
    }

    /// Something was chosen in the list of its settings.
    pub(super) fn set(&mut self, id: u32, option: String, choice: String) {
        // The same again is no change: a preset would become the user's own by it.
        let same = |s: &Setting| s.id == option && s.picks.chosen.as_ref() == Some(&choice);
        if self.gizmo(id).is_none_or(|g| g.settings().iter().any(same)) {
            return;
        }
        if !self.set_crop(id, &option, &choice) {
            self.ask(id, Ask::Choose { object: id, option, choice });
        }
    }

    /// The button of a bar in its stack.
    pub(super) fn press_bar(&mut self, hand: usize, id: u32, bar: u64) {
        self.ask(id, Ask::Action { object: id, action: format!("{STOP}{bar}") });
        self.feel.push(Feel::Click(hand));
    }

    /// An item of its menu.
    pub(super) fn gizmo_item(&mut self, id: u32, item: &str) {
        self.jobs += 1;
        let job = self.jobs;
        let hand = self.objects.get(&id).and_then(|o| o.body.holder()).unwrap_or(1);
        if let Some(g) = self.gizmo(id) {
            g.jobs.push((job, hand));
            self.ask(id, Ask::Menu { job, object: id, item: item.into() });
        }
    }

    pub(super) fn listen(&mut self) {
        for k in 0..self.makers.len() {
            while let Some(say) = self.makers[k].poll() {
                self.heard(k, say);
            }
        }
    }

    /// The gizmo that a job is of, or the files, if it is this maker's; the job is over.
    fn finish(&mut self, maker: usize, job: u64) -> Option<(u32, usize)> {
        if let Some(at) = self.errands.iter().position(|e| e.job == job && e.maker == maker) {
            let e = self.errands.remove(at);
            // What it was for may be gone.
            return self.objects.contains_key(&e.object).then_some((e.object, e.hand));
        }
        self.objects.iter_mut().find_map(|(id, o)| {
            let Stuff::Gizmo(g) = &mut o.stuff else { return None };
            let at = g.jobs.iter().position(|j| j.0 == job).filter(|_| g.maker == maker)?;
            Some((*id, g.jobs.remove(at).1))
        })
    }

    fn heard(&mut self, maker: usize, say: Say) {
        let now = self.now;
        let about = match &say {
            Say::Options { object, .. } | Say::Needs { object, .. } | Say::Set { object, .. } | Say::Progress { object, .. } | Say::Failed { object, .. }
            | Say::Crop { object, .. } | Say::Live { object, .. } | Say::Board { object, .. } | Say::Picture { object, .. } | Say::Preview { object, .. } | Say::Queue { object, .. } => Some(*object),
            Say::Question { object, .. } | Say::Settings { object, .. } | Say::Task { object, .. } | Say::Adopt { object, .. } => Some(*object),
            Say::Result { .. } | Say::Made { .. } | Say::Open { .. } | Say::Page { .. } | Say::Make { .. } | Say::Offers { .. } => None,
        };
        if let Say::Failed { job: Some(job), text, .. } = &say
            && let Some(errand) = self.errands.iter().position(|e| e.job == *job && e.maker == maker)
        {
            return self.errand_failed(errand, text);
        }
        // It may be gone, and nobody speaks for the gizmo of another one.
        if about.is_some_and(|id| self.gizmo(id).is_none_or(|g| g.maker != maker)) {
            return;
        }
        match say {
            Say::Options { object, input, choices, chosen } => {
                let g = self.gizmo(object).unwrap();
                let Some(i) = g.input(&input) else { return };
                let known = |c: &String| choices.iter().any(|x| x.id == *c);
                g.inputs[i].chosen = chosen.filter(known);
                if g.inputs[i].chosen.is_some() {
                    (g.inputs[i].value, g.inputs[i].from) = (Value::None, None);
                }
                g.inputs[i].choices = choices;
            }
            Say::Needs { object, input, text, actions } => {
                let g = self.gizmo(object).unwrap();
                g.needs = input.and_then(|i| g.input(&i)).map(|input| Needs { input: Some(input), text, actions });
            }
            Say::Question { object, text, actions } => self.gizmo(object).unwrap().needs = Some(Needs { input: None, text, actions }),
            Say::Settings { object, settings } => self.gizmo(object).unwrap().options = settings,
            Say::Offers { number, yes, text } => return self.offered(number, yes, text),
            Say::Task { object, task } => self.tasks.push(super::errands::Task { maker, object, task }),
            Say::Adopt { job, object } => {
                if let Some(at) = self.errands.iter().position(|e| e.job == job && e.maker == maker) {
                    let hand = self.errands.remove(at).hand;
                    self.gizmo(object).unwrap().jobs.push((job, hand));
                }
            }
            Say::Set { object, input, value } => {
                let g = self.gizmo(object).unwrap();
                if let Some(i) = g.input(&input) {
                    (g.inputs[i].value, g.inputs[i].chosen, g.inputs[i].from) = (value, None, None);
                }
            }
            Say::Progress { object, fraction, text } => {
                let percent = fraction.map(|f| (f.clamp(0.0, 1.0) * 100.0) as u8);
                self.gizmo(object).unwrap().busy = (!text.is_empty() || percent.is_some()).then_some((percent, text));
            }
            Say::Failed { job, object, text, inputs } => {
                let hand = job.and_then(|j| self.finish(maker, j)).map(|f| f.1);
                let g = self.gizmo(object).unwrap();
                if g.jobs.is_empty() {
                    g.busy = None;
                }
                for i in g.inputs.iter_mut().filter(|i| inputs.contains(&i.design.id)) {
                    i.flash = now + FLASH_S;
                }
                self.feel.extend(hand.map(Feel::Refuse));
                if !text.is_empty() {
                    self.objects.get_mut(&object).unwrap().tell(&text, true, now, PROBLEM_S);
                }
                log::info!("[files] object {object} could not do it");
            }
            Say::Result { job, files, text } => {
                let Some((id, hand)) = self.finish(maker, job) else { return };
                if let Some(g) = self.gizmo(id).filter(|g| g.jobs.is_empty()) {
                    g.busy = None;
                }
                if !text.is_empty() {
                    self.objects.get_mut(&id).unwrap().tell(&text, false, now, NOTE_S);
                }
                if !files.is_empty() {
                    self.come_out(id, hand, files, "");
                }
            }
            Say::Made { job, files, caption } => {
                let of = self.objects.iter().find_map(|(id, o)| match &o.stuff {
                    Stuff::Gizmo(g) if g.maker == maker => g.jobs.iter().find(|j| j.0 == job).map(|j| (*id, j.1)),
                    _ => None,
                });
                if let Some((id, hand)) = of.or_else(|| self.errands.iter().find(|e| e.job == job && e.maker == maker).map(|e| (e.object, e.hand))) {
                    self.come_out(id, hand, files, &caption);
                }
            }
            Say::Board { object, board } => self.gizmo(object).unwrap().board = Some(*board),
            Say::Queue { object, bars } => {
                let busy = self.menu.as_ref().is_some_and(|m| m.0 == object);
                let g = self.gizmo(object).unwrap();
                // Why something went wrong is in the list: that opens by itself.
                let failed = |b: &super::gizmo::Bar| b.doing == super::gizmo::Doing::Failed;
                let new = bars.iter().any(|b| failed(b) && !g.bars.iter().any(|o| o.id == b.id && failed(o)));
                g.bars = bars;
                if let Some(m) = &mut g.machine {
                    m.queue |= new && !busy && g.needs.is_none();
                }
            }
            Say::Picture { object, png, size } => {
                let new = (!png.is_empty()).then(|| (self.icons.add_cover(png), size));
                if let Some((old, _)) = std::mem::replace(&mut self.gizmo(object).unwrap().picture, new) {
                    self.icons.drop_cover(&old);
                }
            }
            Say::Preview { object, picture } => {
                let new = picture.map(|p| (self.icons.add_picture(p.0.clone()), p.0.size().into()));
                if let Some((old, _)) = std::mem::replace(&mut self.gizmo(object).unwrap().picture, new) {
                    self.icons.drop_cover(&old);
                }
            }
            Say::Crop { object, picture } => self.picture_came(object, picture),
            // Nothing of the gizmo itself changes.
            Say::Live { object, number, pixels } => return self.live_came(object, number, pixels),
            Say::Open { job, folder } => {
                let Some((id, _)) = self.finish(maker, job) else { return };
                self.show_folder(id, folder);
            }
            Say::Page { job, url } => {
                let Some((id, _)) = self.finish(maker, job) else { return };
                let now = self.now;
                if let Some(o) = self.objects.get_mut(&id) {
                    o.tell("Opening in your browser", false, now, NOTE_S);
                }
                self.actions.page(id, url);
            }
            Say::Make { job, gizmo, tag } => {
                let Some((id, hand)) = self.finish(maker, job) else { return };
                let Some((k, design)) = self.design(&gizmo).filter(|d| d.0 == maker) else { return };
                let (from, to) = (self.objects[&id].body.pos, self.beside(id, hand, 0));
                let extra = self.makers[k].extra(&design.id);
                let new = self.bring(Stuff::Gizmo(Box::new(Gizmo::new(k, design, extra))), from, Some(tag));
                self.objects.get_mut(&new).unwrap().body.state = State::Arriving { to };
            }
        }
        if let Some(id) = about {
            self.reshape(id);
            self.renew_settings(id);
        }
    }

    /// An open list shows them as they are now.
    pub(super) fn renew_settings(&mut self, id: u32) {
        let Some(settings) = self.gizmo(id).map(|g| g.settings().to_vec()) else { return };
        match self.menu.as_mut().filter(|m| m.0 == id && m.1.settings.is_some()) {
            Some(_) if settings.is_empty() => self.close_menu(),
            Some((_, m)) => m.renew(settings),
            None => {}
        }
    }

    // ---- results

    /// A place beside a gizmo, towards the middle of the body: right of one that the left hand
    /// started, left of the other's. The `n`th one there.
    fn beside(&self, id: u32, hand: usize, n: usize) -> Vec3 {
        let b = &self.objects[&id].body;
        let to_eye = (self.eye - b.pos) * Vec3::new(1.0, 0.0, 1.0);
        let right = Vec3::Y.cross(to_eye).normalize_or(Vec3::X);
        let way = if hand == 0 { right } else { -right };
        // Not so far that it would be out of reach.
        b.pos + way * (b.half.x + BESIDE + (n % 4) as f32 * LINE).min(REACH * 0.6) + Vec3::Y * (n / 4 % 3) as f32 * LINE
    }

    pub(super) fn come_out(&mut self, id: u32, hand: usize, files: Vec<PathBuf>, caption: &str) {
        let (now, eye) = (self.now, self.eye);
        let Some(from) = self.objects.get(&id).map(|o| o.body.pos) else { return };
        let mut new = Vec::new();
        for f in files {
            // Those that come out of files lie beside them, one over the other.
            let n = self.gizmo(id).map_or(0, |g| (g.results, g.results += 1).0);
            let object = self.add(vec![f], from, Some(eye), State::Resting, now, None);
            // It may be needed for itself, should the way to its goal be closed.
            let to = self.beside(id, hand, n);
            let o = self.objects.get_mut(&object).unwrap();
            o.body.state = State::Arriving { to };
            o.caption = (!caption.trim().is_empty()).then(|| caption.trim().to_owned());
            self.shoot_out(id, object);
            new.push(object);
        }
        log::info!("[files] {} results came out of object {id}", new.len());
        if let Some(g) = self.gizmo(id) {
            g.last = new.clone();
            self.deliver(id, &new, true);
        }
    }

    pub(super) fn set_goal(&mut self, id: u32, goal: Goal) {
        let Some(g) = self.gizmo(id) else { return };
        if goal != g.goal {
            g.results = 0;
        }
        log::info!("[files] results of object {id} go to {}", match &goal {
            Goal::Middle => "the middle",
            Goal::Point(_) => "a place in the air",
            Goal::Object(_) => "a folder object",
            Goal::Folder(_) => "a folder",
        });
        g.goal = goal;
        // The same drag takes the last results there.
        let last = std::mem::take(&mut g.last);
        let last: Vec<u32> = last.into_iter().filter(|r| self.objects.get(r).is_some_and(|o| o.body.real() && o.body.holder().is_none() && !o.busy)).collect();
        self.deliver(id, &last, false);
        self.gizmo(id).unwrap().last = last;
        self.reshape(id);
    }

    /// Sends results to where the gizmo points. `new`: they have only now come out, and go there
    /// themselves; else a folder gets copies.
    fn deliver(&mut self, id: u32, results: &[u32], new: bool) {
        let now = self.now;
        let goal = self.gizmo(id).unwrap().goal.clone();
        let mut folder = None;
        match goal {
            Goal::Middle => {}
            Goal::Point(p) => {
                let right = Vec3::Y.cross((self.eye - p) * Vec3::new(1.0, 0.0, 1.0)).normalize_or(Vec3::X);
                let first = self.gizmo(id).unwrap().results.saturating_sub(results.len());
                for (k, r) in results.iter().enumerate() {
                    self.objects.get_mut(r).unwrap().body.state = State::Arriving { to: p + right * (first + k) as f32 * LINE };
                }
            }
            Goal::Object(to) => match self.objects.get(&to).filter(|o| o.body.real()) {
                Some(o) if o.is_folder() => folder = Some((o.files[0].clone(), Some(o.body.pos))),
                Some(o) if matches!(o.stuff, Stuff::Folder(_)) => {
                    let at = o.body.pos;
                    for r in results {
                        self.remember(to, *r);
                        if new {
                            let b = &mut self.objects.get_mut(r).unwrap().body;
                            b.state = State::Arriving { to: at };
                            b.leave(b.shot.as_ref().map_or(now, |s| s.start + super::object::Shot::OVER) + 0.35);
                        }
                    }
                }
                _ if !results.is_empty() => self.lost(id),
                _ => {}
            },
            Goal::Folder(path) => folder = Some((path, None)),
        }
        let Some((folder, at)) = folder else { return };
        for r in results {
            let o = self.objects.get_mut(r).unwrap();
            if let Some(at) = at.filter(|_| new) {
                o.body.state = State::Arriving { to: at };
            }
            let (files, folder) = (o.files.clone(), folder.clone());
            o.busy = new;
            let after = if new { After::Result { object: *r, gizmo: id } } else { After::Copies { gizmo: id } };
            self.desk.run(after, move || {
                let (done, problem) = if new { make::give(&folder, &files) } else { make::put(&folder, &files, false) };
                Did::Placed(done, problem)
            });
        }
    }

    /// Its target is no longer there.
    fn lost(&mut self, id: u32) {
        if let Some(g) = self.gizmo(id) {
            g.goal = Goal::Middle;
            self.tell(id, "Its folder is gone. Results stay here");
        }
    }

    /// A result is in the folder, or could not go there: then it stays as it is.
    pub(super) fn result_placed(&mut self, object: u32, gizmo: u32, problem: Option<String>) {
        let now = self.now;
        let to = self.objects.contains_key(&gizmo).then(|| self.beside(gizmo, 1, 0));
        let Some(o) = self.objects.get_mut(&object) else { return };
        o.busy = false;
        match problem {
            None => o.body.leave(now + 0.35),
            Some(why) => {
                if let Some(to) = to.filter(|_| o.body.holder().is_none()) {
                    o.body.state = State::Arriving { to };
                }
                if why == make::GONE { self.lost(gizmo) } else { self.tell(gizmo, &why) }
            }
        }
    }

    // ---- the text gizmo

    /// Its sheet takes keys and dictation, or no longer does.
    pub(super) fn write(&mut self, hand: usize, id: u32) {
        let busy = self.objects.get(&id).is_none_or(|o| o.busy);
        self.writing = if self.writing == Some(id) || busy { None } else { Some(id) };
        if self.writing.is_some() {
            self.menu = None;
        }
        self.feel.push(Feel::Click(hand));
    }
}
