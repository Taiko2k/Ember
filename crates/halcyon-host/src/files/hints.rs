//! What the buttons do with file objects and gizmos (input/hints.rs). Each part follows the function
//! in `files` that handles the same input, and is named there.

use super::crop::{CONTROLS, Control, Handle};
use super::gizmo::{At, Doing, Input, Takes};
use super::gun::Latch;
use super::look::player::Button as OnPlayer;
use super::wire::{Fit, Over};
use super::{printer, Action, Files, Glow, HeldPress, Kind, Node, Object, Part, Stuff, Surface};
use crate::input::hints::{Button, Hints, Way};

impl Node {
    /// What a drag from it does.
    fn hint(self) -> &'static str {
        match self {
            Node::Copy => "Drag copy",
            Node::Move => "Drag to move",
            Node::Contents => "Move contents",
            Node::Output => "Set target",
            Node::Input(_) => "Connect",
            // No hand drags from it.
            Node::Shot => "",
        }
    }
}

impl Handle {
    fn hint(self) -> &'static str {
        match self {
            Self::INSIDE => "Move frame",
            Self { x: 0, .. } | Self { y: 0, .. } => "Drag edge",
            _ => "Drag corner",
        }
    }
}

/// What a file does that is let go over a folder.
fn into_folder(action: Action) -> &'static str {
    if action == Action::Move { "Move here" } else { "Copy here" }
}

impl Input {
    fn hints(&self, out: &mut Hints) {
        out.press(match self.design.takes {
            Takes::Text => "Write",
            Takes::Choice if !self.choices.is_empty() => "Choose",
            _ => "What fits?",
        });
        out.add(Button::Trigger, Way::Hold, "Connect");
    }
}

impl Files {
    /// `speaking`: something is recorded, and objects don't get the trigger.
    pub fn hints(&self, hand: usize, speaking: bool, out: &mut Hints) {
        let held = self.objects.iter().find(|(_, o)| o.body.holder() == Some(hand));
        if !speaking {
            self.back_hints(hand, held.map(|h| *h.0), out);
        }
        if let Some(s) = self.solo.as_ref().filter(|s| s.hand == hand) {
            // The thumbstick's drag: see `stick`; any press drops it.
            out.press(self.lets_go(hand).unwrap_or("Drop"));
            match s.node {
                Node::Copy => out.add(Button::Stick, Way::Right, "Move instead"),
                Node::Move => out.add(Button::Stick, Way::Left, "Copy instead"),
                _ => {}
            }
            out.add(Button::Stick, Way::Up, "Cancel");
            out.block(Button::Stick);
            out.release(Button::Grip, "Let go");
        } else if let Some(s) = &self.handoff.sent[hand] {
            // See `handoff`.
            let drop = self.lets_go(hand).unwrap_or(if s.to == Some(Surface::Window) { "Drop" } else { "Let go" });
            out.release(self.holds_with(hand), drop);
            out.block(Button::Trigger);
            out.block(Button::A);
            out.block(Button::Grip);
            self.pull_hint(hand, out);
        } else if let Some((id, o)) = held {
            self.held_hints(hand, *id, o, out);
        } else {
            if let Some(drop) = self.drag_ends(hand) {
                out.release(Button::Trigger, drop);
            }
            self.pull_hint(hand, out);
            if let Some(button) = self.pulls_crop(hand) {
                return out.release(button, "Let go");
            }
            if self.bar_of(hand).is_some() {
                return out.release(Button::Trigger, "Seek");
            }
            if self.grip[hand].is_some() {
                out.add(Button::Grip, Way::Press, self.on_mark(hand).map_or("Grab", |(_, handle)| handle.hint()));
            }
            self.pointed_hints(hand, speaking, out);
        }
    }

    /// What holds an object in this hand.
    fn holds_with(&self, hand: usize) -> Button {
        if self.by_trigger(hand) { Button::Trigger } else { Button::Grip }
    }

    /// See [`Files::laser_stick`].
    fn pull_hint(&self, hand: usize, out: &mut Hints) {
        if self.can_pull_in(hand) {
            out.add(Button::Stick, Way::Down, "To hand");
            out.block(Button::Stick);
        }
    }

    /// See [`Files::press_held`], [`Files::stick`] and [`Files::let_go_of`].
    fn held_hints(&self, hand: usize, id: u32, o: &Object, out: &mut Hints) {
        self.menu_hints(id, out);
        if self.gun_in(hand) == Some(id) {
            return self.gun_hints(id, out);
        }
        let page = self.page_drop(hand).map(|d| into_folder(d.1));
        let join = self.meets[hand].as_ref().filter(|m| m.joins() && (m.item == id || m.to == id)).map(|m| match (m.moves, m.inputs.is_empty()) {
            (true, _) => "Move in",
            (_, true) => "Add to folder",
            _ => "Connect",
        });
        let release = join.or(page).or(self.aimed_input(hand).map(|_| "Connect")).unwrap_or("Let go");
        if self.by_trigger(hand) {
            // So only A presses.
            out.add(Button::Trigger, Way::Release, release);
            out.block(Button::Trigger);
            out.block(Button::Grip);
        }
        if let Stuff::Gizmo(g) = &o.stuff {
            self.makers[g.maker].hints(id, &g.design.id, At::Held, out);
        }
        match self.held_press(hand) {
            Some((_, HeldPress::Write)) => out.press("Edit"),
            Some((_, HeldPress::Run)) => {
                if let Stuff::Gizmo(g) = &o.stuff {
                    match &g.crop {
                        Some(c) if g.needs.is_none() => out.press(c.verb()),
                        _ => g.hints(At::Held, out),
                    }
                }
            }
            Some((_, HeldPress::Toggle)) => out.press(o.toggle_hint()),
            _ => {}
        }
        out.block(Button::Trigger);
        out.block(Button::A);
        out.release(Button::Grip, release);
        out.add(Button::Stick, Way::Right, if o.has_settings() { "Settings" } else { "Menu" });
        if let Some(show) = &o.show {
            out.add(Button::Stick, Way::Left, if show.wanted() { "Pause" } else { "Play" });
        }
        scroll_hints(o, out);
        out.add(Button::Stick, Way::Up, if self.handoff.aims[hand].takes.is_some() { "Send there" } else { "Further" });
        out.add(Button::Stick, Way::Down, "Closer");
        let from = match &o.stuff {
            Stuff::Gizmo(g) if !g.design.output || g.needs.is_some() => None,
            Stuff::Gizmo(_) => Some(Node::Output),
            _ => Some(Node::Copy),
        };
        if let Some(node) = from.filter(|_| self.enabled()) {
            out.add(Button::Stick, Way::HoldDown, node.hint());
        }
        out.block(Button::Stick);
    }

    /// See [`Files::shoot`], [`Files::gun_stick`] and [`super::gun::Latch`].
    fn gun_hints(&self, id: u32, out: &mut Hints) {
        let Some(says) = self.gun_says(id) else { return };
        out.press(match says.shot {
            Some(true) => "Move file",
            Some(false) => "Copy file",
            None => "",
        });
        out.block(Button::Trigger);
        out.block(Button::A);
        if says.skips {
            out.add(Button::Stick, Way::LeftRight, "Skip file");
        }
        out.block(Button::Stick);
        match says.latch {
            Latch::Locked => out.add(Button::Grip, Way::Press, "Put down"),
            Latch::Leaving => out.release(Button::Grip, "Put down"),
            // The release of the grip that took it does nothing.
            Latch::Taking | Latch::Open => {}
        }
        out.block(Button::Grip);
    }

    /// Where a file or a wire would go if the hand let go of it now: see [`Files::released`].
    fn lets_go(&self, hand: usize) -> Option<&'static str> {
        if let Some((.., found)) = self.page_input(hand) {
            return Some(if found.is_ok() { "Connect" } else { "Cancel" });
        }
        if let Some((_, action, _)) = self.page_drop(hand) {
            return Some(into_folder(action));
        }
        if let Some(p) = self.pull.as_ref().filter(|p| p.hand == hand)
            && let Some((_, action)) = p.folder
        {
            return Some(if action == Action::Move { "Move here" } else { "Add to folder" });
        }
        if let Some(Surface::Object(to)) = self.handoff.sent[hand].as_ref().and_then(|s| s.to) {
            let to = self.objects.get(&to)?;
            return Some(if matches!(to.stuff, Stuff::Gizmo(_)) { "Connect" } else if to.is_folder() { "Move here" } else { "Add to folder" });
        }
        let Some(Over { fit: Fit::Yes, object, .. }) = &self.caught[hand] else { return None };
        let to = self.objects.get(object)?;
        match (&to.stuff, &self.node) {
            (Stuff::Gizmo(_), _) => Some("Connect"),
            (Stuff::Folder(_), _) => Some("Add to folder"),
            (_, Some(n)) if to.is_folder() => Some(into_folder(if n.out.is_some() || matches!(n.node, Node::Move | Node::Contents) { Action::Move } else { Action::Copy })),
            _ => Some("Connect"),
        }
    }

    /// The trigger is held for a drag of files: what letting go does.
    fn drag_ends(&self, hand: usize) -> Option<&'static str> {
        if matches!(self.caught[hand], Some(Over { fit: Fit::No(_) | Fit::Home, .. })) {
            return Some("Cancel");
        }
        if let Some(folder) = self.pressed_on_page(hand) {
            // Not dragged yet.
            return Some(if folder { "Open" } else { "Let go" });
        }
        if let Some(there) = self.lets_go(hand) {
            return Some(there);
        }
        let pulls = self.pull.as_ref().is_some_and(|p| p.hand == hand && p.object.is_some());
        (pulls || self.wire_source(hand).is_some() || self.tile_drag.as_ref().is_some_and(|t| t.hand == hand) || self.node.as_ref().is_some_and(|n| n.hand == hand && n.out.is_some())).then_some("Drop")
    }

    /// See [`Files::press`], [`Files::start_drag`] and [`Files::stick`].
    fn pointed_hints(&self, hand: usize, speaking: bool, out: &mut Hints) {
        let Some(id) = self.over[hand].or(self.on_node[hand].map(|n| n.0)).or(self.on_tile[hand].map(|t| t.0)) else {
            if let Some(folder) = self.item_on_page(hand).filter(|_| !speaking) {
                if folder {
                    out.press("Open");
                }
                out.add(Button::Trigger, Way::Hold, "Menu, or drag");
            }
            return;
        };
        let Some(o) = self.objects.get(&id) else { return };
        let part = self.on_part[hand].map(|p| p.1);
        if part.is_some() {
            self.menu_hints(id, out);
        }
        if !speaking {
            match (part, self.on_node[hand], self.on_tile[hand]) {
                (Some(part), ..) => self.part_hints(id, o, part, out),
                (_, Some((_, node)), _) => match o.input(node) {
                    Some(input) => input.hints(out),
                    None => out.add(Button::Trigger, Way::Hold, node.hint()),
                },
                (_, _, Some((_, tile))) => {
                    if let Some(f) = o.open_folder().and_then(|f| f.files.get(tile)) {
                        out.press(if f.entry.kind == Kind::Folder { "Open" } else { "Menu" });
                        out.add(Button::Trigger, Way::Hold, if f.entry.kind == Kind::Folder { "Menu, or drag" } else { "Take out" });
                    }
                }
                _ => {}
            }
            if let Stuff::Gizmo(g) = &o.stuff
                && matches!(part, None | Some(Part::Button(_) | Part::Blank))
                && self.on_node[hand].is_none()
            {
                self.makers[g.maker].hints(id, &g.design.id, At::Pointed, out);
                g.hints(At::Pointed, out);
            }
        }
        // Nothing behind it gets a press.
        out.block(Button::Trigger);
        out.block(Button::A);
        if self.over[hand].is_some() {
            scroll_hints(o, out);
        }
        out.block(Button::Stick);
    }

    fn part_hints(&self, id: u32, o: &Object, part: Part, out: &mut Hints) {
        match part {
            Part::Dots => out.press(if self.menu.as_ref().is_some_and(|m| m.0 == id && m.1.alone.is_none() && (m.1.settings.is_none() || printer::deck(o).is_some())) { "Close menu" } else { "Menu" }),
            Part::Print => {
                if let Stuff::Gizmo(g) = &o.stuff {
                    out.press(g.run().unwrap_or_default());
                }
            }
            Part::Queue => out.press("Queue"),
            Part::Settings => out.press(if self.menu.as_ref().is_some_and(|m| m.0 == id && m.1.settings.is_some()) { "Close settings" } else { "Settings" }),
            Part::Item(_) | Part::Answer(_) => out.press("Choose"),
            Part::Button(i) => match &o.stuff {
                Stuff::Gizmo(g) if i > 0 && g.needs.is_none() && let Some(c) = &g.crop => {
                    out.press(match CONTROLS[i] {
                        Control::Switch => if c.on { "Crop off" } else { "Crop on" },
                        _ => "Turn picture",
                    });
                }
                Stuff::Gizmo(_) => {
                    let label = o.face(self.now, &|_| Glow::Idle, None).and_then(|f| f.buttons.into_iter().nth(i));
                    let asked = || match &o.stuff {
                        Stuff::Gizmo(g) => Some((g.needs.as_ref()?.actions.get(i)?.label.clone(), false)),
                        _ => None,
                    };
                    if let Some((label, _)) = label.or_else(asked) {
                        out.press(label);
                    }
                }
                _ => out.press("Edit"),
            },
            Part::FolderUp => out.press("Folder up"),
            Part::Save => out.press("Save"),
            Part::Crop(handle) => out.add(Button::Trigger, Way::Hold, handle.hint()),
            Part::Player(OnPlayer::Play) => out.press(if o.show.as_ref().is_some_and(|s| s.wanted()) { "Pause" } else { "Play" }),
            Part::Player(OnPlayer::Bar) => out.press("Seek"),
            Part::Bar(bar) => {
                if let Stuff::Gizmo(g) = &o.stuff && let Some(b) = g.bars.iter().find(|b| b.id == bar) {
                    out.press(if b.doing == Doing::Failed { "Remove" } else { "Cancel" });
                }
            }
            Part::Blank => {}
        }
    }

    /// If its menu is open, that has the thumbstick, and the press of a hand that holds it.
    fn menu_hints(&self, id: u32, out: &mut Hints) {
        let Some((_, menu)) = self.menu.as_ref().filter(|m| m.0 == id) else { return };
        if self.objects[&id].body.holder().is_some() {
            out.press("Choose");
        }
        menu.hints(out);
    }

    /// See [`Files::dismiss`], and the frame loop: B waits for a tap where a hold would dictate.
    fn back_hints(&self, hand: usize, held: Option<u32>, out: &mut Hints) {
        let object = held.or(self.over[hand]).and_then(|id| self.objects.get(&id)).filter(|o| o.body.real());
        let Some(o) = object.filter(|o| !matches!(o.stuff, Stuff::Folder(_) | Stuff::Text(_)) && !o.text_dirty()) else { return };
        if o.busy {
            // It is swallowed.
            return out.block(Button::B);
        }
        let text = if o.menu_proxy { "Close menu" } else { "Dismiss" };
        let dictates = hand == 1 && held.is_none();
        if dictates && self.aimed_text(hand).is_some() {
            out.add(Button::B, Way::Press, text);
        } else if !dictates || self.input_box().is_none() {
            out.add(Button::B, Way::Press, text);
            out.block(Button::B);
        }
    }
}

/// An open folder with more files than it shows.
fn scroll_hints(o: &Object, out: &mut Hints) {
    if o.open_folder().is_some_and(|f| f.scrolls()) {
        out.add(Button::Stick, Way::UpDown, "Scroll");
        out.block(Button::Stick);
    }
}

impl Object {
    /// See [`Files::toggle_picture`]. Empty: nothing opens.
    fn toggle_hint(&self) -> &'static str {
        match self.stuff {
            _ if self.expanded && self.text_dirty() => "",
            _ if self.expanded => "Close",
            Stuff::Files if super::player::plays(self.about.kind, &self.files) => "Play",
            Stuff::Folder(_) => "Open",
            _ if self.is_folder() || self.opens_as_text() => "Open",
            _ if self.small.is_some() => "Enlarge",
            _ => "",
        }
    }
}
