//! The control legend: which controllers are in use, where their buttons are and what they are
//! called there, and when what is said about them shows. What the buttons do comes from whatever
//! handles them (input/hints.rs); this knows none of those by name, and needs no change for a new one.
//! [`crate::files`] shows the result on its legend objects.

use std::sync::Arc;
use std::time::Duration;

use crate::input::hints::{Button, Hint, Hints};

/// Hints show once they have lasted this long, so that sweeping a laser over things is calm.
pub const SETTLE: Duration = Duration::from_millis(100);

const RIGHT: usize = 1;

// ---- controllers

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Model {
    Index,
    Touch,
    /// The Vive wand.
    Wand,
    #[default]
    Generic,
}

/// A controller, and which of its buttons Halcyon has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pad {
    pub model: Model,
    pub bound: Bound,
}

/// Where the buttons are that differ.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Bound {
    /// Only trigger, grip and stick.
    #[default]
    Few,
    /// `KHR_simple`: only select and menu.
    Simple,
    /// All of them; `menu`: the runtime gives us the menu button of this hand.
    OpenXr { menu: bool },
    SteamVr,
}

/// A button as it is on the controller, with its name there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    Trigger,
    Grip,
    Stick,
    /// The lower of the two on the face.
    Low,
    High,
    Menu,
}

impl Pad {
    /// By the interaction profile of the hand; none if there is no controller.
    pub fn of_profile(profile: &str, menu: bool) -> Option<Self> {
        let (model, bound) = match profile.strip_prefix("/interaction_profiles/")? {
            "valve/index_controller" => (Model::Index, Bound::OpenXr { menu }),
            "oculus/touch_controller" => (Model::Touch, Bound::OpenXr { menu }),
            "khr/simple_controller" => (Model::Generic, Bound::Simple),
            _ => (Model::Generic, Bound::Few),
        };
        Some(Self { model, bound })
    }

    /// By SteamVR's `ControllerType`, with the bindings that Halcyon brings.
    #[cfg_attr(not(feature = "openvr"), allow(dead_code))]
    pub fn of_steamvr(controller: &str) -> Self {
        let model = match controller {
            "knuckles" => Model::Index,
            "oculus_touch" => Model::Touch,
            "vive_controller" => Model::Wand,
            _ => Model::Generic,
        };
        Self { model, bound: Bound::SteamVr }
    }

    /// For tests without a headset (`halcyonctl pads`).
    pub fn named(name: &str) -> Option<Self> {
        let xr = |model| Self { model, bound: Bound::OpenXr { menu: true } };
        Some(match name {
            "index" => xr(Model::Index),
            "touch" => xr(Model::Touch),
            "generic" => Self::default(),
            "simple" => Self { model: Model::Generic, bound: Bound::Simple },
            _ => Self::of_steamvr(name.strip_prefix("steamvr:")?),
        })
    }

    /// The buttons it has, from top to bottom in the legend.
    pub fn parts(self) -> &'static [Part] {
        use Part::*;
        match (self.model, self.bound) {
            (Model::Index | Model::Touch, _) => &[Trigger, Stick, High, Low, Menu, Grip],
            (Model::Wand, _) => &[Trigger, Menu, Stick, Grip],
            (_, Bound::Simple) => &[Trigger, Menu],
            (_, Bound::Few) => &[Trigger, Stick, Grip],
            _ => &[Trigger, Stick, Menu, Grip],
        }
    }

    /// Which one it is on this controller, if it is on it at all.
    pub fn part(self, hand: usize, button: Button) -> Option<Part> {
        let two = matches!(self.model, Model::Index | Model::Touch);
        let part = match button {
            Button::Trigger => Part::Trigger,
            Button::Grip => Part::Grip,
            Button::Stick => Part::Stick,
            Button::A => two.then_some(Part::Low)?,
            Button::B if two => Part::High,
            // With one button for each hand, the right one is B.
            Button::B => (self.bound == Bound::SteamVr && hand == RIGHT).then_some(Part::Menu)?,
            Button::Menu => match (self.bound, self.model) {
                (Bound::Few, _) => return None,
                (Bound::Simple, _) => Part::Menu,
                (Bound::OpenXr { menu }, _) => menu.then_some(Part::Menu)?,
                // A click of the stick.
                (Bound::SteamVr, Model::Index | Model::Touch) => (hand == RIGHT).then_some(Part::Stick)?,
                (Bound::SteamVr, _) => (hand != RIGHT).then_some(Part::Menu)?,
            },
        };
        self.parts().contains(&part).then_some(part)
    }

    pub fn name(self, hand: usize, part: Part) -> &'static str {
        match (part, self.model) {
            (Part::Trigger, _) => "Trigger",
            (Part::Grip, _) => "Grip",
            (Part::Stick, Model::Wand) => "Pad",
            (Part::Stick, _) => "Stick",
            (Part::Low, Model::Touch) if hand != RIGHT => "X",
            (Part::Low, _) => "A",
            (Part::High, Model::Touch) if hand != RIGHT => "Y",
            (Part::High, _) => "B",
            (Part::Menu, Model::Index) => "System",
            (Part::Menu, Model::Touch) if hand == RIGHT => "System",
            (Part::Menu, _) => "Menu",
        }
    }

    /// Lines kept for it, so that nothing moves as hints come and go. What only one hand has counts
    /// for both, so that they mirror each other.
    pub fn lines(self, part: Part) -> usize {
        let on = |button| [0, RIGHT].iter().any(|h| self.part(*h, button) == Some(part));
        let menu = usize::from(on(Button::Menu)) * 2;
        let back = usize::from(on(Button::B)) * 3;
        let own = match part {
            Part::Trigger => 2,
            Part::Stick => 5,
            Part::Low | Part::Grip => 1,
            Part::High | Part::Menu => 0,
        };
        // More would leave no room for the others.
        (own + menu + back).clamp(1, if part == Part::Stick { 6 } else { 3 })
    }
}

// ---- what is shown

/// One hand of the legend as it is drawn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Side {
    pub pad: Pad,
    pub hints: Vec<Hint>,
    /// Buttons that are down, a bit for each ([`Side::is_down`]).
    pub down: u8,
}

impl Side {
    pub fn is_down(&self, button: Button) -> bool {
        self.down & (1 << button as u8) != 0
    }
}

pub type Sheet = [Side; 2];

/// Brings the hints of the frames into something that can be read.
#[derive(Default)]
pub struct Legend {
    /// Cleared and filled again in each frame.
    pub hints: [Hints; 2],
    shown: Arc<Sheet>,
    /// Others that have not lasted yet, and since when.
    next: [Option<(Vec<Hint>, f64)>; 2],
    /// Nothing was shown yet.
    resting: bool,
    pads: [Option<Pad>; 2],
}

impl Legend {
    /// Once per frame while a legend is out, with `hints` filled in. `pads`: none where no
    /// controller is on; the last one stays, and until there was one, it is taken to be like the
    /// other. `down`: as in [`Side`].
    pub fn step(&mut self, pads: [Option<Pad>; 2], down: [u8; 2], now: f64) -> Arc<Sheet> {
        for (was, new) in self.pads.iter_mut().zip(pads) {
            *was = new.or(*was);
        }
        let either = self.pads[0].or(self.pads[1]).unwrap_or_default();
        for h in [0, 1] {
            let pad = self.pads[h].unwrap_or(either);
            let new = self.hints[h].list();
            let shows = if self.resting || self.shown[h].hints == new {
                self.next[h] = None;
                self.resting
            } else {
                match &self.next[h] {
                    Some((next, since)) if *next == new => now - since >= SETTLE.as_secs_f64(),
                    _ => {
                        self.next[h] = Some((new.to_vec(), now));
                        false
                    }
                }
            };
            if shows || self.shown[h].pad != pad || self.shown[h].down != down[h] {
                let side = &mut Arc::make_mut(&mut self.shown)[h];
                (side.pad, side.down) = (pad, down[h]);
                if shows {
                    side.hints = new.to_vec();
                    self.next[h] = None;
                }
            }
        }
        self.resting = false;
        self.shown.clone()
    }

    /// No legend is out: the next one starts with what holds then.
    pub fn rest(&mut self) {
        self.resting = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_have_the_names_of_the_controller() {
        let touch = Pad::of_profile("/interaction_profiles/oculus/touch_controller", true).unwrap();
        assert_eq!([touch.name(0, Part::Low), touch.name(0, Part::High), touch.name(1, Part::Low), touch.name(1, Part::High)], ["X", "Y", "A", "B"]);
        let index = Pad::of_profile("/interaction_profiles/valve/index_controller", false).unwrap();
        assert_eq!([index.name(0, Part::Low), index.name(0, Part::High)], ["A", "B"]);
        assert_eq!(index.part(0, Button::Menu), None, "the runtime keeps it");
        assert_eq!(Pad::of_profile("none", true), None);
        // The generic profile has neither A, B nor a menu button.
        let generic = Pad::of_profile("/interaction_profiles/khr/generic_controller", true).unwrap();
        assert!([Button::A, Button::B, Button::Menu].iter().all(|b| generic.part(1, *b).is_none()));
    }

    /// The bindings that are installed for SteamVR say which button does what.
    #[test]
    fn steamvr_controllers_agree_with_their_bindings() {
        let files = [
            include_str!("../openvr/bindings_knuckles.json"),
            include_str!("../openvr/bindings_oculus_touch.json"),
            include_str!("../openvr/bindings_vive_controller.json"),
            include_str!("../openvr/bindings_holographic_controller.json"),
            include_str!("../openvr/bindings_generic.json"),
        ];
        for file in files {
            let v: serde_json::Value = serde_json::from_str(file).unwrap();
            let kind = v["controller_type"].as_str().unwrap();
            let pad = Pad::of_steamvr(kind);
            let mut bound = Vec::new();
            for source in v["bindings"]["/actions/halcyon"]["sources"].as_array().unwrap() {
                let mut path = source["path"].as_str().unwrap().strip_prefix("/user/hand/").unwrap().split('/');
                let hand = usize::from(path.next() == Some("right"));
                let part = match path.nth(1).unwrap() {
                    "trigger" => Part::Trigger,
                    "grip" => Part::Grip,
                    "joystick" | "thumbstick" | "trackpad" => Part::Stick,
                    "a" | "x" => Part::Low,
                    "b" | "y" => Part::High,
                    "menu" | "application_menu" => Part::Menu,
                    other => panic!("{other}"),
                };
                for input in source["inputs"].as_object().unwrap().values() {
                    let button = match input["output"].as_str().unwrap().rsplit('/').next().unwrap() {
                        "trigger" => Button::Trigger,
                        "grip" => Button::Grip,
                        "stick" => Button::Stick,
                        "select" | "abutton" => Button::A,
                        "back" => Button::B,
                        "toggle" => Button::Menu,
                        other => panic!("{other}"),
                    };
                    bound.push((hand, button, part));
                }
            }
            for hand in [0, 1] {
                for button in [Button::Trigger, Button::Grip, Button::Stick, Button::A, Button::B, Button::Menu] {
                    let is = bound.iter().find(|b| (b.0, b.1) == (hand, button)).map(|b| b.2);
                    assert_eq!(pad.part(hand, button), is, "{kind} {hand} {button:?}");
                }
            }
        }
    }

    fn fill(l: &mut Legend, text: &'static str) {
        l.hints.iter_mut().for_each(Hints::clear);
        l.hints[1].press(text);
    }

    #[test]
    fn hints_show_after_they_have_lasted_and_each_hand_on_its_own() {
        let mut l = Legend::default();
        l.rest();
        let index = Pad::named("index");
        let mut at = |text, now| {
            fill(&mut l, text);
            let s = l.step([None, index], [0; 2], now);
            (s[1].hints[0].text.to_string(), s)
        };
        let (text, first) = at("Idle", 0.0);
        assert_eq!((text.as_str(), first[0].pad), ("Idle", index.unwrap()), "at once, and the missing one is like the other");
        for (now, text) in [(0.01, "Click"), (0.09, "Click"), (0.10, "Idle"), (0.11, "Click"), (0.20, "Click")] {
            let (shown, sheet) = at(text, now);
            assert!(shown == "Idle" && Arc::ptr_eq(&sheet, &first), "{now}: nothing is drawn again");
        }
        let (shown, sheet) = at("Click", 0.22);
        assert!(shown == "Click" && sheet[0] == first[0]);
    }

    #[test]
    fn a_pressed_button_shows_at_once() {
        let mut l = Legend::default();
        fill(&mut l, "Click");
        let sheet = l.step([None; 2], [0, 1 << Button::Grip as u8], 0.0);
        assert!(sheet[1].is_down(Button::Grip) && !sheet[1].is_down(Button::Trigger) && sheet[0].down == 0);
    }
}
