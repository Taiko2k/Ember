//! What each button does right now, said by whatever would get the press.
//!
//! Everything that handles input has a small function beside that handling which claims buttons
//! here, with a few words for each. The frame loop asks them in the order in which it offers them
//! the input, and the first claim wins: so the control legend ([`crate::legend`]) shows what a press
//! would really do, and it knows no feature by name. What swallows a button without using it
//! claims it with [`Hints::block`]. Only collected while a legend is out.

use std::borrow::Cow;
use std::collections::HashMap;

use halcyon_proto::{ModuleId, PanelId};
pub use halcyon_proto::hints::{Button, Hint, Way};

/// The longest text, characters.
pub const LONGEST: usize = 14;

/// Of one hand.
#[derive(Default)]
pub struct Hints {
    list: Vec<Hint>,
    /// A bit for each button and way.
    taken: u64,
}

/// Ways that exclude each other share bits.
fn bits(button: Button, way: Way) -> u64 {
    let ways: u64 = match way {
        Way::Press => 1,
        Way::Hold => 2,
        Way::DoubleHold => 4,
        Way::Release => 8,
        Way::Up => 16,
        Way::Down => 32,
        Way::HoldDown => 64,
        Way::Left => 128,
        Way::Right => 256,
        Way::UpDown => 16 | 32,
        Way::LeftRight => 128 | 256,
        Way::Double => 512,
    };
    ways << (button as u32 * 9)
}

impl Hints {
    pub fn clear(&mut self) {
        self.list.clear();
        self.taken = 0;
    }

    pub fn list(&self) -> &[Hint] {
        &self.list
    }

    /// Claims a way to use a button, unless something before did. An empty text: it does nothing.
    pub fn add(&mut self, button: Button, way: Way, text: impl Into<Cow<'static, str>>) {
        let bits = bits(button, way);
        if self.taken & bits == 0 {
            let text = short(text.into());
            if !text.is_empty() {
                self.list.push(Hint { button, way, text });
            }
        }
        self.taken |= bits;
    }

    /// The trigger, and A, which clicks like it.
    pub fn press(&mut self, text: impl Into<Cow<'static, str>>) {
        let text = text.into();
        self.add(Button::Trigger, Way::Press, text.clone());
        self.add(Button::A, Way::Press, text);
    }

    /// The button is held down for something that ends when it is let go.
    pub fn release(&mut self, button: Button, text: impl Into<Cow<'static, str>>) {
        self.add(button, Way::Release, text);
        self.block(button);
        if button == Button::Trigger {
            self.block(Button::A);
        }
    }

    /// Nothing that comes later gets this button.
    pub fn block(&mut self, button: Button) {
        self.taken |= 0x1ff << (button as u32 * 9);
    }

    pub fn block_all(&mut self) {
        self.taken = u64::MAX;
    }
}

/// Texts of gizmos and modules may be long.
fn short(text: Cow<'static, str>) -> Cow<'static, str> {
    if text.chars().count() <= LONGEST {
        return text;
    }
    let mut out = String::new();
    for word in text.split_whitespace() {
        if out.chars().count() + word.chars().count() >= LONGEST {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.is_empty() {
        out = text.chars().take(LONGEST - 1).chain(['…']).collect();
    }
    out.into()
}

/// Kept of a module: it could go on forever.
const MOST: (usize, usize) = (64, 16);

/// What modules say about their panels.
#[derive(Default)]
pub struct PanelHints(HashMap<(ModuleId, PanelId), Vec<Hint>>);

impl PanelHints {
    /// The host call [`halcyon_proto::hints::SET_CALL`].
    pub fn set(&mut self, module: ModuleId, args_json: &str) -> Result<String, String> {
        let mut set: halcyon_proto::hints::SetHints = serde_json::from_str(args_json).map_err(|e| e.to_string())?;
        let key = (module, PanelId(set.panel));
        if !self.0.contains_key(&key) && self.0.keys().filter(|k| k.0 == module).count() >= MOST.0 {
            return Err("hints for too many panels".into());
        }
        set.hints.truncate(MOST.1);
        self.0.insert(key, set.hints);
        Ok(String::new())
    }

    /// The laser is on a panel of a module.
    pub fn hints(&self, hand: usize, key: (ModuleId, PanelId), out: &mut Hints) {
        match self.0.get(&key) {
            Some(own) => own.iter().for_each(|h| out.add(h.button, h.way, h.text.clone())),
            None => {
                out.press("Click");
                out.add(Button::Stick, Way::UpDown, "Scroll");
            }
        }
        if hand == 0 {
            // Y is a right click there, and does nothing else (gestures.rs).
            out.block(Button::B);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// "Button Way text"
    pub fn told(hints: &Hints) -> Vec<String> {
        hints.list().iter().map(|h| format!("{:?} {:?} {}", h.button, h.way, h.text)).collect()
    }

    pub fn of(f: impl FnOnce(&mut Hints)) -> Vec<String> {
        let mut hints = Hints::default();
        f(&mut hints);
        told(&hints)
    }

    #[test]
    fn the_first_claim_wins_and_only_for_that_way() {
        let got = of(|h| {
            h.add(Button::Trigger, Way::Press, "First");
            h.press("Second");
            h.add(Button::Trigger, Way::Hold, "Drag");
            h.add(Button::Stick, Way::Up, "Further");
            h.add(Button::Stick, Way::UpDown, "Scroll");
            h.add(Button::Stick, Way::Left, "Back");
        });
        assert_eq!(got, ["Trigger Press First", "A Press Second", "Trigger Hold Drag", "Stick Up Further", "Stick Left Back"]);
    }

    #[test]
    fn a_swallowed_button_shows_nothing() {
        let got = of(|h| {
            h.add(Button::A, Way::Press, "");
            h.block(Button::Stick);
            h.release(Button::Grip, "Let go");
            h.press("Click");
            h.add(Button::Stick, Way::UpDown, "Scroll");
            h.add(Button::Grip, Way::Press, "Move");
        });
        assert_eq!(got, ["Grip Release Let go", "Trigger Press Click"]);
        // While the trigger is held, A does not click either.
        assert_eq!(of(|h| { h.release(Button::Trigger, "Drop"); h.press("Click") }), ["Trigger Release Drop"]);
        assert!(of(|h| { h.block_all(); h.press("Click"); h.add(Button::Menu, Way::Hold, "x") }).is_empty());
        let mut again = Hints::default();
        again.block_all();
        again.clear();
        again.press("Click");
        assert_eq!(again.list().len(), 2);
    }

    #[test]
    fn long_texts_are_cut_at_a_word() {
        assert_eq!(short("Generate a new picture".into()), "Generate a new");
        assert_eq!(short("Donaudampfschifffahrt".into()).chars().count(), LONGEST);
    }

    #[test]
    fn modules_may_say_what_their_panels_do() {
        let mut panels = PanelHints::default();
        let (module, a, b) = (ModuleId(3), PanelId(1), PanelId(2));
        assert_eq!(of(|h| panels.hints(1, (module, a), h)), ["Trigger Press Click", "A Press Click", "Stick UpDown Scroll"], "by default");
        panels.set(module, r#"{"panel":1,"hints":[{"button":"trigger","way":"press","text":"Paint"},{"button":"stick","way":"left_right","text":"Brush size"}]}"#).unwrap();
        assert_eq!(of(|h| panels.hints(1, (module, a), h)), ["Trigger Press Paint", "Stick LeftRight Brush size"]);
        assert_eq!(of(|h| panels.hints(1, (module, b), h)).len(), 3, "only that panel");
        assert!(panels.set(module, r#"{"panel":1,"hints":[{"button":"nose","way":"press","text":""}]}"#).is_err());
        for i in 0..200 {
            let _ = panels.set(module, &format!(r#"{{"panel":{i},"hints":[]}}"#));
        }
        assert_eq!(panels.0.len(), MOST.0);
        // The left Y is a right click on a panel, so nothing else has it.
        let left = of(|h| { panels.hints(0, (module, b), h); h.add(Button::B, Way::DoubleHold, "Move space") });
        assert!(!left.iter().any(|l| l.starts_with("B ")));
    }

    fn window(hand: usize, scrolls: bool) -> impl FnOnce(&mut Hints) {
        move |h| {
            crate::input::pointer::hints(hand, scrolls, h);
            crate::input::gestures::space_hints(hand, false, h);
        }
    }

    #[test]
    fn windows_the_orb_and_the_dashboard() {
        assert_eq!(of(window(1, true)), ["Trigger Press Click", "A Press Click", "Trigger Hold Drag", "Stick UpDown Scroll", "B Press Right-click"]);
        assert_eq!(of(window(0, false)), ["Trigger Press Click", "A Press Click", "Trigger Hold Drag", "B Press Right-click"], "there is no play-space move on a window");
        assert_eq!(of(|h| crate::input::gestures::space_hints(0, false, h)), ["B DoubleHold Move space"]);
        assert_eq!(of(|h| crate::input::gestures::space_hints(0, true, h)), ["B Release Stop moving"]);
        assert_eq!(of(|h| crate::orb::hints(1, false, true, h)), ["Trigger Press Move", "Grip Press Move"]);
        assert_eq!(of(|h| crate::orb::hints(1, true, true, h)), ["A Press Stop agent", "Trigger Press Move", "Grip Press Move"]);
        assert_eq!(of(crate::input::swing::hints), ["Trigger Release Place", "Stick UpDown Distance"]);
        assert_eq!(of(|h| crate::screenshot::Hold::hints(true, h)), ["Menu Press Hide", "Menu Hold Screenshot"]);
    }

    #[test]
    fn while_speaking_a_cancels_and_b_ends_it() {
        use crate::input::voice::{Job, Mode, Target, VoiceCtl as Voice};
        let mut voice = Voice::fake("words");
        assert_eq!(of(|h| voice.hints(1, true, h)), ["B Hold Dictate", "B DoubleHold Ask agent"]);
        assert_eq!(of(|h| voice.hints(1, false, h)), ["B Hold Dictate"]);
        assert!(of(|h| voice.hints(0, true, h)).is_empty());
        voice.begin(Job::new(Mode::Agent, Target::Nothing, None, 0, String::new()));
        // It is asked before and after the rest.
        let all = |hand| of(|h| { voice.hints(hand, true, h); window(hand, false)(h); voice.hints(hand, true, h) });
        assert_eq!(all(1), ["A Press Cancel", "B Release Send", "Trigger Press Click", "Trigger Hold Drag"]);
        assert_eq!(all(0), ["A Press Cancel", "Trigger Press Click", "Trigger Hold Drag", "B Press Right-click"]);
    }
}
