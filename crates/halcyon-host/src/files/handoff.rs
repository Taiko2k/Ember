//! A file changes between a hand and a laser without being let go of. A flick forward sends a held
//! file to the surface the hand aims at, and from there on it is dragged with the laser; a flick
//! back brings a file from any drag with the laser into the hand. The button that took it, grip or
//! trigger, holds it all the way.

use std::path::PathBuf;

use glam::Vec3;

use super::browser::PAGE;
use super::drag::{Button, NodeDrag};
use super::gizmos::CLOSE;
use super::{Action, Feel, Files, Node, Object, PEEK_READ, PROBLEM_S, Pose, State, Stuff, object};

/// A sent file is back in the hand once its laser has been off every surface this long, s: the gap
/// between two windows is crossed in less.
const GAP_S: f64 = 0.15;
/// Longest wait until an app's drag is over our own window, where letting go of it is harmless, s.
const CATCH_S: f64 = 1.5;
/// Longest wait for an app to say whether it took a file, s.
const ANSWER_S: f64 = 3.0;

/// What takes files at the end of a laser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    /// The file manager.
    Page,
    /// The object of a folder, or a gizmo.
    Object(u32),
    /// Of an app: only it knows whether it takes them.
    Window,
}

/// The desktop drag that a window needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Desktop {
    No,
    Due,
    Runs,
}

/// A file that a hand has sent to a surface, and still drags there.
pub(super) struct Sent {
    pub object: u32,
    pub to: Option<Surface>,
    desktop: Desktop,
    /// The laser has been off all surfaces since then.
    off: Option<f64>,
}

/// Dropped into a window that hasn't said yet whether it took it.
pub(super) struct Given {
    object: u32,
    hand: usize,
    since: f64,
}

/// What a hand that holds something aims at.
#[derive(Clone, Copy, Default)]
pub(super) struct Aim {
    /// It takes what is held; and where the laser meets it.
    pub takes: Option<(Surface, Vec3)>,
    /// The input of a gizmo that it is connected to if the hand lets go now.
    pub input: Option<(u32, usize)>,
    /// The first surface or folder on the laser, whether that takes it or not, m.
    pub stop: Option<f32>,
}

#[derive(Default)]
pub(super) struct Handoff {
    /// By hand.
    pub sent: [Option<Sent>; 2],
    pub aims: [Aim; 2],
    /// The trigger, not the grip, holds what the hand has.
    trigger: [bool; 2],
    /// What was close to an object when it was taken: it lay beside that on purpose.
    beside: [Vec<u32>; 2],
    given: Option<Given>,
    /// The app is to end the left button's drag of this hand without a drop.
    recalled: Option<usize>,
    /// The grip has let go of a desktop drag: the app is to end it with a drop.
    fallen: Option<usize>,
}

impl Files {
    /// A folder, or a gizmo, that takes this file.
    fn object_takes(&self, item: u32, to: u32) -> bool {
        self.move_target(item, to).is_some() || self.copy_target(item, to) || self.input_taking(item, to, None).is_some()
    }

    /// It can be dragged with a laser.
    fn can_go(&self, id: u32) -> bool {
        self.objects.get(&id).is_some_and(|o| matches!(o.stuff, Stuff::Files) && !o.files.is_empty() && !o.busy && !o.saving_text && !o.text_dirty() && o.moving.is_none())
    }

    pub(super) fn held_by(&self, hand: usize) -> Option<u32> {
        self.objects.iter().find(|(_, o)| o.body.holder() == Some(hand)).map(|(id, _)| *id)
    }

    /// The hand holds a file, or drags one or a wire: nothing its laser passes is hovered.
    pub fn carries(&self, hand: usize) -> bool {
        self.sent(hand) || self.solo(hand) || self.holding(hand)
            || self.tile_drag.as_ref().is_some_and(|d| d.hand == hand)
            || self.node.as_ref().is_some_and(|n| n.hand == hand && n.node != Node::Shot)
            || self.pull.as_ref().is_some_and(|p| p.hand == hand && p.object.is_some())
    }

    /// The hand has sent a file to a surface and drags it there.
    pub fn sent(&self, hand: usize) -> bool {
        self.handoff.sent[hand].is_some()
    }

    /// That is a desktop drag by now, which the left button's release ends.
    pub fn sent_to_desktop(&self, hand: usize) -> bool {
        self.handoff.sent[hand].as_ref().is_some_and(|s| s.desktop == Desktop::Runs)
    }

    /// What the hand has is held with the trigger.
    pub fn by_trigger(&self, hand: usize) -> bool {
        self.handoff.trigger[hand]
    }

    // ---- where the laser is

    /// For a hand that holds an object. `front`: what its laser meets first behind the objects, how
    /// far away, and what of a surface that is. Returns where the laser that shows the aim ends;
    /// there is none if nothing there takes what is held.
    pub fn aim_held(&mut self, hand: usize, at: Pose, front: Option<(f32, Option<Surface>)>) -> Option<f32> {
        let was = std::mem::take(&mut self.handoff.aims[hand]).input;
        let item = self.held_by(hand)?;
        let others = Self::bodies(&self.objects).filter(|b| b.1.holder() != Some(hand));
        let limit = front.map_or(f32::INFINITY, |f| f.0);
        // A node may stand out from its object.
        let node = object::node_on_laser(others.clone(), at, limit, self.eye);
        let met = object::laser_target(others, at, limit);
        let node = node.filter(|((id, _), d)| met.is_none_or(|m| m.0 == *id || *d < m.1));
        let met = node.map(|((id, _), d)| (id, d)).or(met);
        let input = met.filter(|_| self.connects(item)).and_then(|m| Some((m.0, self.input_taking(item, m.0, node.map(|n| n.0.1))?)));
        let folder = met.filter(|m| self.objects[&m.0].holds_files());
        let stop = folder.map(|m| m.1).or(front.map(|f| f.0));
        let takes = match met {
            // Not on the wrong input.
            Some((id, d)) => (self.object_takes(item, id) && (input.is_some() || !matches!(node, Some(((_, Node::Input(_)), _))))).then_some((Surface::Object(id), d)),
            None => front.and_then(|(d, on)| Some((on?, d))),
        };
        let takes = takes.filter(|(to, _)| self.can_go(item) && (*to != Surface::Window || self.enabled()));
        if input.is_some() && input != was {
            self.feel.push(Feel::Hover(hand));
        }
        self.handoff.aims[hand] = Aim { takes: takes.map(|(to, d)| (to, at.0 + at.1 * Vec3::NEG_Z * d)), input, stop };
        takes.or(met.filter(|_| input.is_some()).map(|m| (Surface::Object(m.0), m.1))).map(|t| t.1)
    }

    /// A held file is aimed at the object of a folder or at a gizmo, in front of everything else.
    pub fn aims_at_object(&self, hand: usize) -> bool {
        let aim = &self.handoff.aims[hand];
        aim.input.is_some() || matches!(aim.takes, Some((Surface::Object(_), _)))
    }

    /// A file or a text, which a gizmo can be given from afar.
    fn connects(&self, id: u32) -> bool {
        self.objects.get(&id).is_some_and(|o| matches!(o.stuff, Stuff::Files | Stuff::Text(_)) && !o.busy && !o.saving_text && o.moving.is_none())
    }

    /// What the hand would connect if it let go now: a gizmo close to what it holds comes first.
    pub(super) fn aimed_input(&self, hand: usize) -> Option<(u32, usize)> {
        self.handoff.aims[hand].input.filter(|_| self.meets[hand].as_ref().is_none_or(|m| !m.joins()))
    }

    /// The hand lets go of an object while its laser is on an input that takes it: that gets it, and
    /// the object stays where it is.
    pub(super) fn connect_aimed(&mut self, hand: usize) -> bool {
        let (Some((gizmo, i)), Some(id)) = (self.aimed_input(hand), self.held_by(hand)) else { return false };
        // It may have been taken away meanwhile.
        if self.input_taking(id, gizmo, Some(Node::Input(i))).is_none() {
            return false;
        }
        let eye = self.eye;
        let o = self.objects.get_mut(&id).unwrap();
        o.body.release(Some(eye));
        o.body.stay();
        o.sent_by = Some(hand);
        self.handoff.aims[hand] = Aim::default();
        self.give(id, gizmo, i, false, false);
        self.feel.push(Feel::Click(hand));
        true
    }

    /// For a hand that has sent a file: it follows the laser, which goes `len` far and is `on` this.
    /// Returns where an object stops the laser.
    pub fn follow_sent(&mut self, hand: usize, at: Pose, len: f32, on: Option<Surface>) -> Option<f32> {
        let item = self.handoff.sent[hand].as_ref()?.object;
        let met = object::laser_target(Self::bodies(&self.objects), at, len);
        let to = match met {
            Some((id, _)) => self.object_takes(item, id).then_some(Surface::Object(id)),
            None => on.filter(|on| *on != Surface::Window || self.enabled() && (self.sent_to_desktop(hand) || !self.desktop_busy(hand))),
        };
        let now = self.now;
        let s = self.handoff.sent[hand].as_mut().unwrap();
        s.to = to;
        s.off = if met.is_none() && on.is_none() { s.off.or(Some(now)) } else { None };
        if s.desktop != Desktop::Runs {
            s.desktop = if to == Some(Surface::Window) { Desktop::Due } else { Desktop::No };
        }
        let d = met.map_or(len, |m| m.1);
        if s.off.is_none()
            && let Some(State::Transient { tip, .. }) = self.objects.get_mut(&item).map(|o| &mut o.body.state)
        {
            *tip = Some(at.0 + at.1 * Vec3::NEG_Z * d);
        }
        met.map(|m| m.1)
    }

    // ---- from the hand to a surface

    /// Another desktop drag goes on.
    fn desktop_busy(&self, hand: usize) -> bool {
        self.node.is_some() || self.solo.is_some() || self.pull.as_ref().is_some_and(|p| p.released.is_none())
            || self.handoff.sent[1 - hand].as_ref().is_some_and(|s| s.desktop != Desktop::No)
    }

    /// The held file goes to the surface it is aimed at. False: there is none.
    pub(super) fn send(&mut self, hand: usize) -> bool {
        let Some((to, at)) = self.handoff.aims[hand].takes else { return false };
        let Some(id) = self.held_by(hand).filter(|id| self.can_go(*id)) else { return false };
        if to == Surface::Window && self.desktop_busy(hand) {
            self.feel.push(Feel::Refuse(hand));
            return true;
        }
        self.objects.get_mut(&id).unwrap().body.state = State::Transient { hand, tip: Some(at) };
        let desktop = if to == Surface::Window { Desktop::Due } else { Desktop::No };
        self.handoff.sent[hand] = Some(Sent { object: id, to: Some(to), desktop, off: None });
        self.handoff.aims[hand] = Aim::default();
        (self.meets[hand], self.back[hand]) = (None, None);
        self.feel.push(Feel::Click(hand));
        log::info!("[files] object {id} goes from the hand to a surface");
        true
    }

    /// The hand whose file has come to a window, and needs a desktop drag there.
    pub fn sent_due(&self) -> Option<usize> {
        (0..2).find(|h| self.handoff.sent[*h].as_ref().is_some_and(|s| s.desktop == Desktop::Due))
    }

    /// Like [`Self::start_drag`].
    pub fn start_sent(&mut self, hand: usize) -> bool {
        let Some(id) = self.handoff.sent[hand].as_ref().map(|s| s.object).filter(|_| !self.desktop_busy(hand)) else { return false };
        let Some(files) = self.objects.get(&id).map(|o| o.files.clone()) else { return false };
        self.handoff.sent[hand].as_mut().unwrap().desktop = Desktop::Runs;
        self.drags += 1;
        self.armed = None;
        self.end_pull(0.0);
        self.temp.used(&files);
        self.arm(files, Action::Copy);
        self.node = Some(NodeDrag { out: Some(id), number: self.drags, ..NodeDrag::new(hand, id, Node::Copy, self.now).offers() });
        true
    }

    // ---- from a surface into the hand

    /// The thumbstick of a hand that drags a file with its laser is ours; `back`: a flick back has
    /// just begun.
    pub(super) fn laser_stick(&mut self, hand: usize, back: bool) -> bool {
        let Some(from) = self.laser_drag(hand) else { return false };
        if back {
            self.pull_in(hand, from);
        }
        true
    }

    fn laser_drag(&self, hand: usize) -> Option<LaserDrag> {
        if self.sent(hand) {
            return Some(LaserDrag::Sent);
        }
        if self.tile_drag.as_ref().is_some_and(|d| d.hand == hand) {
            return Some(LaserDrag::Tile);
        }
        if self.pressed_on_page(hand).is_some() {
            return Some(LaserDrag::Page);
        }
        if let Some(id) = self.node.as_ref().filter(|n| n.hand == hand).and_then(|n| n.out) {
            return Some(LaserDrag::Out(id));
        }
        // Without files it may be a selection of text, and its window scrolls.
        self.pull.as_ref().filter(|p| p.hand == hand && p.released.is_none() && (p.object.is_some() || p.entered == Some(true))).map(|_| LaserDrag::App)
    }

    /// A drag of files can be brought into the hand with a flick back.
    pub(super) fn can_pull_in(&self, hand: usize) -> bool {
        self.laser_drag(hand).is_some()
    }

    fn pull_in(&mut self, hand: usize, from: LaserDrag) {
        let id = match from {
            LaserDrag::Sent => return self.sent_back(hand),
            LaserDrag::App => {
                let now = self.now;
                if let Some(p) = &mut self.pull {
                    p.wanted = p.wanted.or(Some(now));
                }
                return;
            }
            LaserDrag::Out(id) => {
                self.forget_node(hand);
                id
            }
            LaserDrag::Tile => {
                let drag = self.tile_drag.take().unwrap();
                let Some(o) = self.objects.get(&drag.folder) else { return };
                let at = o.body.place(drag.at.extend(0.02), self.eye);
                self.take_out(drag.folder, drag.entry.path, at)
            }
            LaserDrag::Page => {
                let Some((path, at)) = self.take_press() else { return };
                self.take_out(PAGE, path, at)
            }
        };
        (self.handoff.trigger[hand], self.handoff.recalled) = (true, Some(hand));
        self.take_in_hand(hand, id);
    }

    fn take_out(&mut self, from: u32, path: PathBuf, at: Vec3) -> u32 {
        self.add(vec![path.clone()], at, Some(self.eye), State::Resting, self.now, Some((from, path)))
    }

    /// The drag from an object is no more, and no window gets anything.
    fn forget_node(&mut self, hand: usize) {
        if self.node.as_ref().is_some_and(|n| n.hand == hand) {
            self.node = None;
            self.armed = None;
            if let Some(d) = &self.dnd {
                d.disarm();
            }
        }
    }

    fn sent_back(&mut self, hand: usize) {
        let Some(s) = self.handoff.sent[hand].take() else { return };
        if s.desktop == Desktop::Runs {
            self.forget_node(hand);
            self.handoff.recalled = Some(hand);
        }
        self.take_in_hand(hand, s.object);
    }

    fn take_in_hand(&mut self, hand: usize, id: u32) {
        let (pose, eye) = (self.hands[hand], self.eye);
        let Some(o) = self.objects.get_mut(&id) else { return };
        match pose {
            Some(at) => {
                let rot = at.1.inverse() * object::facing(at.0 + at.1 * object::AT_HAND, eye);
                o.body.hold(hand, at, object::AT_HAND, rot.normalize());
            }
            None => o.body.state = State::Resting,
        }
        self.handoff.aims[hand] = Aim::default();
        self.back[hand] = None;
        self.taken(hand, id);
        self.feel.push(Feel::Click(hand));
        log::info!("[files] object {id} comes into the hand");
    }

    /// The hand has just taken this object: see [`Self::lay_beside`].
    pub(super) fn taken(&mut self, hand: usize, id: u32) {
        self.handoff.aims[hand] = Aim::default();
        self.handoff.beside[hand] = self.objects.keys().copied().filter(|other| *other != id && self.apart(id, *other) <= CLOSE).collect();
    }

    /// It was close by when the held object was taken, and has been ever since. Resting objects are
    /// closer to each other than what is brought together.
    pub(super) fn lay_beside(&self, hand: usize, id: u32) -> bool {
        self.handoff.beside[hand].contains(&id)
    }

    // ---- the drag of an app

    /// The app's drag is to come over our own window, and stay there: letting go of it in its
    /// window would drop the files there.
    pub fn wants_catch(&self, hand: usize) -> bool {
        self.pull.as_ref().is_some_and(|p| p.hand == hand && p.released.is_none() && p.wanted.is_some() && p.entered == Some(true))
    }

    /// The frame loop sees to that. `new`: our window has only now been asked for.
    pub fn catching(&mut self, new: bool) {
        if let Some(p) = &mut self.pull {
            p.catching = true;
            if new {
                p.here = None;
            }
        }
    }

    fn catch_pull(&mut self) {
        let now = self.now;
        let Some(p) = &mut self.pull else { return };
        let (Some(since), None) = (p.wanted, p.released) else { return };
        let hand = p.hand;
        // An app may tell the files only once they are dropped.
        let here = p.catching && p.here.is_some_and(|t| p.object.is_some() || now - t > PEEK_READ);
        if here {
            (self.handoff.trigger[hand], self.handoff.recalled) = (true, Some(hand));
            match p.object {
                Some(id) => {
                    self.pull = None;
                    self.take_in_hand(hand, id);
                }
                None => p.released = Some((now, None)),
            }
        } else if now - since > CATCH_S {
            (p.wanted, p.catching) = (None, false);
            if p.entered == Some(true) {
                self.feel.push(Feel::Refuse(hand));
            }
        }
    }

    /// The files of an app's drag have come after that was ended for the hand. False: the trigger
    /// doesn't hold them any more, or it wasn't for the hand.
    pub(super) fn late_into_hand(&mut self, hand: usize, id: u32, wanted: bool) -> bool {
        let holds = wanted && self.handoff.trigger[hand] && self.held_by(hand).is_none() && !self.sent(hand);
        if holds {
            self.take_in_hand(hand, id);
        }
        holds
    }

    // ---- once per frame, and letting go

    pub(super) fn step_handoff(&mut self) {
        let now = self.now;
        for hand in 0..2 {
            let Some(s) = &self.handoff.sent[hand] else { continue };
            if !self.objects.get(&s.object).is_some_and(|o| matches!(o.body.state, State::Transient { .. })) {
                if s.desktop == Desktop::Runs {
                    self.forget_node(hand);
                    self.handoff.recalled = Some(hand);
                }
                self.handoff.sent[hand] = None;
            } else if s.off.is_some_and(|t| now - t > GAP_S) {
                self.sent_back(hand);
            }
        }
        self.catch_pull();
        if self.handoff.given.as_ref().is_some_and(|g| now - g.since > ANSWER_S) {
            self.answered(false);
        }
        for hand in 0..2 {
            let mut beside = std::mem::take(&mut self.handoff.beside[hand]);
            if let Some(id) = self.held_by(hand) {
                beside.retain(|other| self.apart(id, *other) <= CLOSE);
                self.handoff.beside[hand] = beside;
            }
        }
    }

    /// The hand whose left button the app has to let go of, with nothing dropped.
    pub fn take_recall(&mut self) -> Option<usize> {
        self.handoff.recalled.take()
    }

    /// The hand whose desktop drag ends with a drop, as the grip that held it is up.
    pub fn take_fall(&mut self) -> Option<usize> {
        self.handoff.fallen.take()
    }

    /// The trigger that holds an object is up: like the grip.
    pub fn trigger_up(&mut self, hand: usize) {
        self.handoff.trigger[hand] = false;
        self.grip_up(hand);
    }

    /// The grip is up. False: the hand had not sent anything.
    pub(super) fn let_sent_go(&mut self, hand: usize) -> bool {
        if self.sent_to_desktop(hand) {
            self.handoff.fallen = Some(hand);
        } else if self.sent(hand) {
            self.drop_sent(hand, false);
        } else {
            return false;
        }
        true
    }

    /// The left button is up: true if that was the drag of a sent file.
    pub(super) fn drop_on_desktop(&mut self, on_window: bool) -> bool {
        let Some(hand) = (0..2).find(|h| self.sent_to_desktop(*h)) else { return false };
        self.drop_sent(hand, on_window);
        true
    }

    fn drop_sent(&mut self, hand: usize, on_window: bool) {
        let Some(s) = self.handoff.sent[hand].take() else { return };
        self.handoff.trigger[hand] = false;
        let ready = self.node.as_ref().is_some_and(|n| n.hand == hand && n.button == Button::Down);
        self.forget_node(hand);
        let (id, now) = (s.object, self.now);
        let pose = self.hands[hand];
        let Some(o) = self.objects.get_mut(&id) else { return };
        o.sent_by = Some(hand);
        let keep = o.precious().is_some();
        match s.to.filter(|_| s.off.is_none()) {
            Some(Surface::Object(to)) if self.move_target(id, to).is_some() => {
                self.objects.get_mut(&id).unwrap().body.state = State::Resting;
                self.move_drop(id, to, now);
            }
            Some(Surface::Object(to)) if self.copy_target(id, to) => {
                self.remember(to, id);
                let body = &mut self.objects.get_mut(&id).unwrap().body;
                if keep { body.settle(pose) } else { body.vanish(now) }
            }
            Some(Surface::Object(to)) if self.input_taking(id, to, None).is_some() => {
                let i = self.input_taking(id, to, None).unwrap();
                self.objects.get_mut(&id).unwrap().body.settle(pose);
                self.give(id, to, i, false, true);
            }
            Some(Surface::Page) if self.browser_target(hand).is_some_and(|f| self.may_move(id, &f)) => {
                let folder = self.browser_target(hand).unwrap();
                self.objects.get_mut(&id).unwrap().body.state = State::Resting;
                self.put_files(id, folder, true, true);
            }
            // Back in the folder it is in: only the object goes.
            Some(Surface::Page) if !keep && self.browser_target(hand).is_some_and(|f| self.objects[&id].files.iter().all(|p| p.parent() == Some(&f))) => {
                self.objects.get_mut(&id).unwrap().body.vanish(now);
            }
            Some(Surface::Window) if on_window && ready => self.handoff.given = Some(Given { object: id, hand, since: now }),
            to => {
                let o = self.objects.get_mut(&id).unwrap();
                o.body.settle(pose);
                if to == Some(Surface::Window) {
                    o.tell("It wasn't ready yet. Nothing was dropped", true, now, PROBLEM_S);
                    self.feel.push(Feel::Refuse(hand));
                    return;
                }
            }
        }
        self.feel.push(Feel::Click(hand));
    }

    /// A window has said whether it took the file. If not, or if it is nowhere else, that comes back.
    pub(super) fn answered(&mut self, taken: bool) {
        let Some(g) = self.handoff.given.take() else { return };
        let (now, pose) = (self.now, self.hands[g.hand]);
        let Some(o) = self.objects.get_mut(&g.object).filter(|o| matches!(o.body.state, State::Transient { .. })) else { return };
        if taken && o.precious().is_none() {
            o.body.vanish(now);
        } else {
            o.body.settle(pose);
        }
    }

    /// Nothing stays in a hand, or on its way.
    pub(super) fn end_handoff(&mut self) {
        self.answered(false);
        for hand in 0..2 {
            if let Some(s) = self.handoff.sent[hand].take() {
                self.forget_node(hand);
                if let Some(o) = self.objects.get_mut(&s.object) {
                    o.body.settle(self.hands[hand]);
                }
            }
        }
        self.handoff = Handoff::default();
    }
}

/// Where a drag with the laser comes from.
#[derive(Clone, Copy)]
enum LaserDrag {
    Sent,
    /// Pressed in an open folder, or on the page, and not out of it yet.
    Tile,
    Page,
    /// The object that came out of one of them.
    Out(u32),
    /// A window.
    App,
}

impl Object {
    /// A folder, on the disk or in memory.
    pub(super) fn holds_files(&self) -> bool {
        self.is_folder() || matches!(self.stuff, Stuff::Folder(_))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use halcyon_dnd::Event;

    use super::super::gizmos;
    use super::super::object::NOTCH;
    use super::super::tests::{HAND, Rig, names, place};
    use super::*;
    use crate::input::hints::{Hints, tests::told};

    const R: usize = 1;
    const UP: (f32, f32) = (0.0, 1.0);
    const DOWN: (f32, f32) = (0.0, -1.0);
    const WALL: f32 = 1.2;

    /// The right hand, with its laser straight ahead, and what the frame loop does with it.
    struct Hand {
        r: Rig,
        dir: PathBuf,
        on: Option<Surface>,
        /// How far away that is.
        wall: f32,
        /// On the page.
        item: Option<String>,
        /// Where the laser that shows the aim ends.
        grey: Option<f32>,
    }

    impl Hand {
        /// The page is open on a folder with a.txt, b.png and the folder "to".
        fn new(name: &str) -> Self {
            let mut r = Rig::new();
            let dir = place(name);
            r.files.browser.go_home(dir.clone());
            let mut h = Self { r, dir, on: None, wall: WALL, item: None, grey: None };
            h.until(|f| f.browser.lists("to"));
            h
        }

        fn frame(&mut self) {
            self.events(&[]);
        }

        fn events(&mut self, events: &[Event]) {
            self.r.run(events, 1);
            let f = &mut self.r.files;
            f.show_page(true);
            let front = self.on.map(|on| (self.wall, Some(on)));
            let mut page = self.on == Some(Surface::Page);
            self.grey = None;
            if f.holding(R) {
                self.grey = f.aim_held(R, HAND, front);
                page &= !f.aims_at_object(R);
            } else if f.sent(R) {
                page &= f.follow_sent(R, HAND, front.map_or(5.0, |f| f.0), self.on).is_none();
            }
            if page {
                let item = self.item.clone().unwrap_or("shown".into());
                f.on_page(R, Some(&item), (100.0, 100.0), HAND.0 + Vec3::NEG_Z * self.wall);
            }
            f.frame_page();
        }

        fn frames(&mut self, n: usize) {
            (0..n).for_each(|_| self.frame());
        }

        fn until(&mut self, done: impl Fn(&Files) -> bool) {
            for _ in 0..3000 {
                self.frame();
                if done(&self.r.files) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            panic!("it never came to that");
        }

        fn aim(&mut self, on: Option<Surface>, item: Option<&str>) {
            self.item = item.map(|i| self.r.files.browser.item(i));
            self.on = on;
            self.frames(2);
        }

        /// A flick, with the frames before and after it.
        fn flick(&mut self, to: (f32, f32)) {
            assert!(self.r.files.stick(R, to));
            self.frame();
            self.r.files.stick(R, (0.0, 0.0));
            self.frame();
        }

        /// An object in the hand, taken with the grip.
        fn grip(&mut self, id: u32) {
            self.r.files.grip[R] = Some(id);
            assert!(self.r.files.grip_down(R, Some(HAND)));
            self.frame();
        }

        fn hold(&mut self, file: &str) -> u32 {
            let id = self.r.real(vec![self.dir.join(file)], HAND.0 + Vec3::NEG_Z * 0.15);
            self.grip(id);
            id
        }

        fn held(&self, id: u32) -> bool {
            self.r.body(id).holder() == Some(R)
        }

        fn at_tip(&self, id: u32) -> bool {
            matches!(self.r.body(id).state, State::Transient { hand: R, tip: Some(_) })
        }

        fn hints(&self) -> Vec<String> {
            let mut out = Hints::default();
            self.r.files.hints(R, false, &mut out);
            told(&out)
        }

        fn folder(&mut self, ahead: f32) -> u32 {
            self.r.real(vec![self.dir.join("to")], HAND.0 + Vec3::NEG_Z * ahead)
        }
    }

    impl Drop for Hand {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn the_grey_laser_shows_only_on_what_takes_the_file() {
        let mut h = Hand::new("grey");
        let id = h.hold("a.txt");
        assert_eq!(h.grey, None, "nothing there");
        for on in [Surface::Page, Surface::Window] {
            h.aim(Some(on), None);
            assert_eq!(h.grey, Some(WALL));
            assert!(h.hints().contains(&"Stick Up Send there".into()));
        }
        h.r.files.pretend = false;
        h.frame();
        assert_eq!(h.grey, None, "no drags into windows without a desktop");
        h.r.files.pretend = true;
        let folder = h.folder(0.8);
        h.frame();
        assert!(h.r.files.aims_at_object(R) && (h.grey.unwrap() - 0.8).abs() < 0.01, "it is in front of the window");
        h.r.files.objects.get_mut(&folder).unwrap().busy = true;
        h.frame();
        assert_eq!(h.grey, None);
        h.r.files.grip_up(R);
        assert!(!h.held(id));
        // A text is no file.
        let text = h.r.taken(gizmos::TEXT, HAND.0);
        h.r.files.objects.get_mut(&folder).unwrap().body.pos = Vec3::X * 9.0;
        h.grip(text);
        h.aim(Some(Surface::Page), None);
        assert_eq!(h.grey, None);
    }

    #[test]
    fn a_flick_sends_it_to_the_page_and_the_grip_drops_it_there() {
        let mut h = Hand::new("send-page");
        let id = h.hold("a.txt");
        h.aim(Some(Surface::Page), Some("to"));
        h.flick(UP);
        assert!(h.r.files.sent(R) && h.at_tip(id) && h.r.files.owns_grip(R));
        assert!(h.r.files.browser.glows().is_some_and(|(on, moves)| on.starts_with('i') && moves), "the folder under the laser");
        let hints = h.hints();
        assert!(hints.contains(&"Grip Release Move here".into()) && hints.contains(&"Stick Down To hand".into()), "{hints:?}");
        // To the hand and back, as often as one likes.
        for _ in 0..3 {
            h.flick(DOWN);
            assert!(h.held(id) && !h.r.files.sent(R) && h.r.files.take_recall().is_none(), "no button was down");
            h.flick(UP);
            assert!(h.at_tip(id));
        }
        h.r.files.grip_up(R);
        let moved = h.dir.join("to/a.txt");
        h.until(|_| moved.exists());
        assert!(!h.dir.join("a.txt").exists() && !h.r.files.sent(R) && !h.r.files.owns_grip(R));
    }

    #[test]
    fn only_a_sent_file_or_one_brought_to_the_page_goes_there() {
        let mut h = Hand::new("push-first");
        let id = h.hold("a.txt");
        let quiet = |h: &Hand| {
            assert!(h.r.files.page_drop(R).is_none() && h.r.files.browser.glows().is_none());
            assert!(h.hints().contains(&"Grip Release Let go".into()), "{:?}", h.hints());
        };
        // Aimed at it, the grey laser is all that shows; and so it is after a flick there and back.
        h.aim(Some(Surface::Page), Some("to"));
        assert_eq!(h.grey, Some(WALL));
        quiet(&h);
        h.flick(UP);
        assert!(h.r.files.browser.glows().is_some());
        h.flick(DOWN);
        h.frames(30);
        quiet(&h);
        h.r.files.grip_up(R);
        h.frames(90);
        assert!(h.dir.join("a.txt").exists() && h.r.files.objects.contains_key(&id), "nothing has moved");
        // Out on the laser it isn't at the hand, however close to the page that is.
        let far = h.r.real(vec![h.dir.join("b.png")], HAND.0 + Vec3::NEG_Z * (WALL - 0.05));
        h.grip(far);
        h.frames(2);
        quiet(&h);
        h.r.files.grip_up(R);
        h.frames(90);
        assert!(h.dir.join("b.png").exists());
        // With the hand at the page.
        h.r.files.objects.get_mut(&id).unwrap().body.pos = HAND.0 + Vec3::NEG_Z * 0.15;
        h.r.files.objects.get_mut(&far).unwrap().body.pos = Vec3::Y * 9.0;
        h.grip(id);
        h.wall = 0.2;
        h.frames(2);
        assert!(h.r.files.browser.glows().is_some());
        h.r.files.grip_up(R);
        let moved = h.dir.join("to/a.txt");
        h.until(|_| moved.exists());
    }

    #[test]
    fn dropped_into_its_own_folder_only_the_object_goes() {
        let mut h = Hand::new("send-home");
        let id = h.hold("a.txt");
        h.aim(Some(Surface::Page), None);
        h.flick(UP);
        h.r.files.grip_up(R);
        h.frames(60);
        assert!(!h.r.files.objects.contains_key(&id));
        assert_eq!(names(&h.dir), ["a.txt", "b.png", "to"]);
    }

    #[test]
    fn a_flick_sends_it_into_a_floating_folder() {
        let mut h = Hand::new("send-folder");
        let folder = h.folder(1.0);
        h.until(|f| f.objects[&folder].is_folder());
        let id = h.hold("b.png");
        h.flick(UP);
        assert_eq!(h.r.files.handoff.sent[R].as_ref().and_then(|s| s.to), Some(Surface::Object(folder)));
        h.r.files.sync(&mut crate::modules::retained::Retained::default(), Vec3::Y * 1.6, h.r.now);
        let border = |id| h.r.files.objects[&id].drawn.as_ref().unwrap().drop_glow;
        assert!(matches!((border(id), border(folder)), (Some((Action::Move, _)), Some((Action::Move, _)))));
        h.r.files.grip_up(R);
        let moved = h.dir.join("to/b.png");
        h.until(|_| moved.exists());
    }

    #[test]
    fn off_the_surface_it_is_in_the_hand_again_but_not_in_a_gap() {
        let mut h = Hand::new("send-off");
        let id = h.hold("a.txt");
        h.aim(Some(Surface::Page), None);
        h.flick(UP);
        h.on = None;
        h.frames(5);
        assert!(h.r.files.sent(R));
        h.aim(Some(Surface::Page), None);
        h.on = None;
        h.frames(30);
        assert!(h.held(id) && h.r.files.owns_grip(R));
        // Let go of in a gap, it is not lost.
        h.aim(Some(Surface::Page), None);
        h.flick(UP);
        h.on = None;
        h.frames(3);
        h.r.files.grip_up(R);
        h.frames(90);
        assert_eq!(h.r.body(id).state, State::Resting);
        assert!(h.r.body(id).pos.distance(HAND.0) < 0.25);
    }

    /// What the frame loop does for a desktop drag.
    fn desktop(h: &mut Hand) {
        assert_eq!(h.r.files.sent_due(), Some(R));
        assert!(h.r.files.start_sent(R) && h.r.files.sent_due().is_none());
        h.frame();
        assert!(h.r.files.take_grab());
    }

    #[test]
    fn over_a_window_it_is_a_desktop_drag_that_the_grip_ends() {
        for taken in [true, false] {
            let mut h = Hand::new(if taken { "window-yes" } else { "window-no" });
            let id = h.hold("a.txt");
            h.aim(Some(Surface::Window), None);
            h.flick(UP);
            desktop(&mut h);
            h.events(&[Event::Started]);
            h.r.files.grip_up(R);
            assert_eq!((h.r.files.take_fall(), h.r.files.take_fall()), (Some(R), None), "the left button comes up once");
            h.r.files.released(h.r.now, true, Some(HAND));
            assert!(h.at_tip(id) && h.r.files.node.is_none(), "the app has not said anything yet");
            h.events(&[Event::Ended { dropped: taken }]);
            h.frames(90);
            assert_eq!(h.r.files.objects.contains_key(&id), !taken);
            assert!(h.dir.join("a.txt").exists());
        }
    }

    #[test]
    fn let_go_before_the_window_has_it_nothing_is_dropped() {
        let mut h = Hand::new("window-early");
        let id = h.hold("a.txt");
        h.aim(Some(Surface::Window), None);
        h.flick(UP);
        h.r.files.grip_up(R);
        assert_eq!((h.r.files.take_fall(), h.r.files.sent_due()), (None, None));
        h.frames(90);
        assert_eq!(h.r.body(id).state, State::Resting);
        // An app that never answers doesn't keep it either.
        h.grip(id);
        h.frame();
        h.flick(UP);
        desktop(&mut h);
        h.r.files.grip_up(R);
        h.r.files.released(h.r.now, true, Some(HAND));
        h.frames(90 * 4);
        assert_eq!(h.r.body(id).state, State::Resting);
    }

    #[test]
    fn back_from_a_window_the_left_button_is_let_go_of_without_a_drop() {
        let mut h = Hand::new("window-back");
        let id = h.hold("a.txt");
        h.aim(Some(Surface::Window), None);
        for _ in 0..2 {
            h.flick(UP);
            desktop(&mut h);
            h.flick(DOWN);
            assert_eq!((h.r.files.take_recall(), h.r.files.take_recall()), (Some(R), None));
            assert!(h.held(id) && h.r.files.node.is_none() && h.r.files.owns_grip(R));
            h.events(&[Event::Started, Event::Ended { dropped: false }]);
            assert!(h.held(id));
        }
        // The other hand has a drag of its own.
        h.r.files.node = Some(NodeDrag::new(0, id, Node::Copy, h.r.now));
        h.r.files.take_feel();
        assert!(h.r.files.stick(R, UP) && h.held(id));
        assert_eq!(h.r.files.take_feel(), [Feel::Refuse(R)]);
    }

    #[test]
    fn a_flick_back_takes_a_file_from_the_page_and_the_trigger_holds_it() {
        // Pressed only, and dragged out already.
        for frames in [0, 30] {
            let mut h = Hand::new(&format!("page-hand-{frames}"));
            h.aim(Some(Surface::Page), Some("b.png"));
            assert!(h.r.files.start_drag(R, h.r.now));
            if frames > 0 {
                h.on = None;
                h.frames(frames);
            }
            assert!(h.hints().contains(&"Stick Down To hand".into()));
            h.flick(DOWN);
            assert_eq!(h.r.files.take_recall(), Some(R));
            let id = h.r.files.held_by(R).unwrap();
            assert!(h.r.files.by_trigger(R) && !h.r.files.owns_grip(R) && h.r.files.node.is_none());
            assert!(h.hints().contains(&"Trigger Release Let go".into()), "{:?}", h.hints());
            h.frames(60);
            assert!(h.r.body(id).pos.distance(HAND.0) < 0.2);
            h.aim(Some(Surface::Page), Some("to"));
            h.flick(UP);
            assert!(h.at_tip(id) && h.r.files.by_trigger(R));
            h.r.files.trigger_up(R);
            let moved = h.dir.join("to/b.png");
            h.until(|_| moved.exists());
            assert!(!h.r.files.by_trigger(R));
        }
    }

    #[test]
    fn a_flick_back_takes_a_file_out_of_an_open_folder() {
        let mut h = Hand::new("tile-hand");
        let folder = h.r.real(vec![h.dir.clone()], Vec3::new(-0.6, 1.2, -1.0));
        let entry = super::super::Entry { path: h.dir.join("a.txt"), name: "a.txt".into(), kind: super::super::Kind::Document };
        let at = glam::Vec2::ZERO;
        h.r.files.tile_drag = Some(super::super::TileDrag { hand: R, folder, entry, origin: at, start: at, at, moved: false, since: h.r.now });
        h.flick(DOWN);
        assert_eq!(h.r.files.take_recall(), Some(R));
        let id = h.r.files.held_by(R).unwrap();
        assert_eq!(h.r.files.objects[&id].files, [h.dir.join("a.txt")]);
        h.r.files.trigger_up(R);
        h.frames(60);
        assert_eq!(h.r.body(id).state, State::Resting);
    }

    #[test]
    fn a_flick_back_takes_the_drag_of_an_app_once_it_is_over_our_window() {
        let files = |dir: &Path| vec![dir.join("a.txt")];
        // The files known in its window, or only after the drop, or after the trigger is up.
        for (known, holds) in [(true, true), (false, true), (false, false)] {
            let mut h = Hand::new(&format!("app-hand-{known}-{holds}"));
            let there = files(&h.dir);
            assert!(h.r.files.peek(R, Vec3::NEG_Z));
            h.events(&[Event::Entered { files: true }]);
            if known {
                h.events(&[Event::Offered(there.clone())]);
            }
            h.events(&[Event::Left]);
            assert!(!h.r.files.wants_catch(R));
            h.flick(DOWN);
            assert!(h.r.files.wants_catch(R) && h.r.files.take_recall().is_none(), "it is still over its window");
            h.r.files.catching(true);
            h.frames(2);
            assert!(h.r.files.take_recall().is_none());
            h.events(&[Event::Entered { files: true }]);
            h.r.files.catching(false);
            h.frames(60);
            assert_eq!(h.r.files.take_recall(), Some(R));
            assert_eq!(h.r.files.held_by(R).is_some(), known);
            if !holds {
                h.r.files.trigger_up(R);
            }
            h.events(&[Event::Dropped(there.clone())]);
            h.frames(60);
            assert_eq!(h.r.files.objects.len(), 1, "one object, once");
            let id = *h.r.files.objects.keys().next().unwrap();
            assert_eq!((h.held(id), h.r.files.by_trigger(R)), (holds, holds));
            assert!(h.r.files.pull.is_none());
        }
    }

    #[test]
    fn an_app_drag_that_never_reaches_our_window_goes_on() {
        let mut h = Hand::new("app-stuck");
        assert!(h.r.files.peek(R, Vec3::NEG_Z));
        h.events(&[Event::Entered { files: true }]);
        h.events(&[Event::Offered(vec![h.dir.join("a.txt")]), Event::Left]);
        h.flick(DOWN);
        h.r.files.take_feel();
        h.frames(90 * 2);
        assert!(!h.r.files.wants_catch(R) && h.r.files.take_recall().is_none() && h.r.files.pull.is_some());
        assert_eq!(h.r.files.take_feel(), [Feel::Refuse(R)]);
        // A selection of text is no file: its window has the stick.
        h.r.files.pull = None;
        assert!(h.r.files.peek(R, Vec3::NEG_Z) && !h.r.files.stick(R, DOWN));
    }

    #[test]
    fn nothing_under_a_carried_file_is_hovered() {
        let mut h = Hand::new("quiet");
        h.aim(Some(Surface::Page), Some("b.png"));
        assert!(!h.r.files.carries(R) && h.r.files.browser.previewed().is_some());
        h.on = None;
        h.frames(120);
        assert!(h.r.files.browser.previewed().is_none());
        h.hold("a.txt");
        h.r.files.take_feel();
        for sent in [false, true] {
            if sent {
                h.flick(UP);
                h.r.files.take_feel();
            }
            for item in ["b.png", "to", "a.txt", "to"] {
                h.aim(Some(Surface::Page), Some(item));
                h.frames(20);
                assert!(h.r.files.carries(R) && h.r.files.browser.previewed().is_none(), "{item}");
            }
            assert_eq!(h.r.files.take_feel(), []);
            assert_eq!(h.r.files.browser.glows().is_some(), sent, "where it goes shows once it has been sent");
        }
    }

    #[test]
    fn it_combines_with_the_nearest_folder_within_the_zone() {
        let mut h = Hand::new("zone");
        let id = h.hold("a.txt");
        h.frames(30);
        let (at, half) = (h.r.body(id).pos, h.r.body(id).half);
        let folder = h.folder(9.0);
        let other = h.r.taken(gizmos::FOLDER, Vec3::Y * 9.0);
        h.until(|f| f.objects[&folder].is_folder());
        let put = |h: &mut Hand, which: u32, gap: f32| {
            let b = &h.r.body(which);
            let to = at + Vec3::X * (half.min_element() + b.half.x + gap);
            let body = &mut h.r.files.objects.get_mut(&which).unwrap().body;
            (body.pos, body.rot) = (to, glam::Quat::IDENTITY);
            h.r.files.take_feel();
            h.r.files.find_meets();
            h.r.files.meets[R].as_ref().map(|m| m.to)
        };
        assert_eq!(put(&mut h, folder, CLOSE + 0.02), None);
        assert_eq!(put(&mut h, folder, CLOSE - 0.02), Some(folder));
        assert_eq!(h.r.files.take_feel(), [], "only the border shows it");
        assert_eq!(put(&mut h, other, CLOSE - 0.05), Some(other));
        // What lay beside a folder and is picked up there doesn't go into it at once.
        h.r.files.objects.get_mut(&other).unwrap().body.pos = Vec3::Y * 9.0;
        h.r.files.taken(R, id);
        assert_eq!(put(&mut h, folder, 0.05), None);
        assert_eq!(put(&mut h, folder, 0.02), Some(folder));
        put(&mut h, folder, 0.3);
        h.r.files.step_handoff();
        assert_eq!(put(&mut h, folder, 0.05), Some(folder));
    }

    #[test]
    fn a_notch_stops_in_front_of_the_dashboard_or_a_folder() {
        let mut h = Hand::new("notch");
        let text = h.r.taken(gizmos::TEXT, HAND.0 + Vec3::NEG_Z * 0.15);
        h.grip(text);
        let start = h.r.files.held_ahead(R).unwrap();
        h.on = Some(Surface::Page);
        h.frame();
        h.flick(UP);
        h.frames(60);
        let first = h.r.files.held_ahead(R).unwrap();
        assert!((first - start - NOTCH * 0.5).abs() < 1e-3, "that is well before it");
        h.flick(UP);
        h.frames(60);
        let ahead = h.r.files.held_ahead(R).unwrap();
        assert!(ahead < WALL && ahead > WALL - 0.1, "{ahead}");
        h.flick(UP);
        h.frames(60);
        assert!((h.r.files.held_ahead(R).unwrap() - ahead).abs() < 1e-3, "it never goes through");
        h.flick(DOWN);
        h.frames(60);
        assert!((h.r.files.held_ahead(R).unwrap() - first).abs() < 1e-3, "where it came from");
        // A folder in front of the page.
        let folder = h.folder(0.9);
        h.until(|f| f.objects[&folder].is_folder());
        h.flick(UP);
        h.frames(60);
        let ahead = h.r.files.held_ahead(R).unwrap();
        assert!(ahead < 0.9 && ahead > 0.8, "{ahead}");
    }

    #[test]
    fn hidden_nothing_stays_on_its_way() {
        let mut h = Hand::new("hidden");
        let id = h.hold("a.txt");
        h.aim(Some(Surface::Window), None);
        h.flick(UP);
        desktop(&mut h);
        h.r.files.let_go(h.r.now);
        h.on = None;
        h.frames(90);
        assert_eq!(h.r.body(id).state, State::Resting);
        assert!(!h.r.files.carries(R) && h.r.files.node.is_none() && h.r.files.take_fall().is_none());
    }
}
