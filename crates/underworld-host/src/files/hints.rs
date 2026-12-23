//! What the buttons do with file objects and gizmos (input/hints.rs). Each part follows the function
//! in `files` that handles the same input, and is named there.

use super::gizmo::{At, Input, Takes};
use super::wire::{Fit, Over};
use super::{Files, HeldPress, Kind, Node, Object, Part, Stuff};
use crate::input::hints::{Button, Hints, Way};

impl Node {
    /// What a drag from it does.
    fn hint(self) -> &'static str {
        match self {
            Node::Copy => "Drag copy",
            Node::Move => "Drag to move",
            Node::Output => "Set target",
            Node::Input(_) => "Connect",
        }
    }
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
            out.press("Drop");
            match s.node {
                Node::Copy => out.add(Button::Stick, Way::Right, "Move instead"),
                Node::Move => out.add(Button::Stick, Way::Left, "Copy instead"),
                _ => {}
            }
            out.add(Button::Stick, Way::Up, "Cancel");
            out.block(Button::Stick);
            out.release(Button::Grip, "Let go");
        } else if let Some((id, o)) = held {
            self.held_hints(hand, *id, o, out);
        } else {
            if let Some(drop) = self.drag_ends(hand) {
                out.release(Button::Trigger, drop);
            }
            if self.grip[hand].is_some() {
                out.add(Button::Grip, Way::Press, "Grab");
            }
            self.pointed_hints(hand, speaking, out);
        }
    }

    /// See [`Files::press_held`], [`Files::stick`] and [`Files::let_go_of`].
    fn held_hints(&self, hand: usize, id: u32, o: &Object, out: &mut Hints) {
        self.menu_hints(id, out);
        if let Stuff::Gizmo(g) = &o.stuff {
            self.makers[g.maker].hints(id, &g.design.id, At::Held, out);
        }
        match self.held_press(hand) {
            Some((_, HeldPress::Write)) => out.press("Edit"),
            Some((_, HeldPress::Run)) => {
                if let Stuff::Gizmo(g) = &o.stuff {
                    g.hints(At::Held, out);
                }
            }
            Some((_, HeldPress::Toggle)) => out.press(o.toggle_hint()),
            _ => {}
        }
        out.block(Button::Trigger);
        out.block(Button::A);
        let join = self.meets[hand].as_ref().filter(|m| m.joins() && (m.item == id || m.to == id)).map(|m| match (m.moves, m.inputs.is_empty()) {
            (true, _) => "Move in",
            (_, true) => "Add to folder",
            _ => "Connect",
        });
        out.release(Button::Grip, join.unwrap_or("Let go"));
        out.add(Button::Stick, Way::Right, "Menu");
        scroll_hints(o, out);
        out.add(Button::Stick, Way::Up, "Further");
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

    /// The trigger is held for a drag of files: what letting go does.
    fn drag_ends(&self, hand: usize) -> Option<&'static str> {
        if matches!(self.caught[hand], Some(Over { fit: Fit::No(_) | Fit::Home, .. })) {
            return Some("Cancel");
        }
        let pulls = self.pull.as_ref().is_some_and(|p| p.hand == hand && p.object.is_some());
        (pulls || self.wire_source(hand).is_some() || self.tile_drag.as_ref().is_some_and(|t| t.hand == hand)).then_some("Drop")
    }

    /// See [`Files::press`], [`Files::start_drag`] and [`Files::stick`].
    fn pointed_hints(&self, hand: usize, speaking: bool, out: &mut Hints) {
        let Some(id) = self.over[hand].or(self.on_node[hand].map(|n| n.0)).or(self.on_tile[hand].map(|t| t.0)) else { return };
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
                        out.add(Button::Trigger, Way::Hold, "Take out");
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
            Part::Dots => out.press(if self.menu.as_ref().is_some_and(|m| m.0 == id) { "Close menu" } else { "Menu" }),
            Part::Item(_) | Part::Answer(_) => out.press("Choose"),
            Part::Button(i) => match &o.stuff {
                Stuff::Gizmo(g) => {
                    let label = g.needs.as_ref().map_or_else(|| g.design.run.as_ref(), |n| Some(&n.actions.get(i)?.label));
                    if let Some(label) = label {
                        out.press(label.clone());
                    }
                }
                _ => out.press("Edit"),
            },
            Part::FolderUp => out.press("Folder up"),
            Part::Save => out.press("Save"),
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
        if object.is_none_or(|o| matches!(o.stuff, Stuff::Folder(_) | Stuff::Text(_)) || o.text_dirty()) {
            return;
        }
        let dictates = hand == 1 && held.is_none();
        if dictates && self.aimed_text(hand).is_some() {
            out.add(Button::B, Way::Press, "Dismiss");
        } else if !dictates || self.input_box().is_none() {
            out.add(Button::B, Way::Press, "Dismiss");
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
            Stuff::Folder(_) => "Open",
            _ if self.is_folder() || self.opens_as_text() => "Open",
            _ if self.small.is_some() => "Enlarge",
            _ => "",
        }
    }
}
