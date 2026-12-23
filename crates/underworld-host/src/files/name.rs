//! The text box for a file's new name: what is typed or said into it, and which names are allowed.
//! Also the keys of Underworld's keyboard while it is open: they are the box's, not the desktop's.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

/// The longest name file systems take, bytes.
const LONGEST: usize = 255;

/// The name to give, or why not.
pub fn check(name: &str) -> Result<String, &'static str> {
    let name = name.trim();
    match name {
        "" => Err("Type or say a name"),
        "." | ".." => Err("This name isn't allowed"),
        n if n.contains('/') => Err("A name can't contain /"),
        n if n.chars().any(char::is_control) => Err("This name isn't allowed"),
        n if n.len() > LONGEST => Err("This name is too long"),
        n => Ok(n.into()),
    }
}

/// Where the extension begins, dot included: at the end, if there is none.
pub fn extension(name: &str, folder: bool) -> usize {
    let end = name.len();
    let Some(dot) = name.rfind('.').filter(|d| *d > 0 && *d + 1 < end && !folder) else { return end };
    // "backup.tar.gz"
    name[..dot].strip_suffix(".tar").filter(|s| !s.is_empty()).map_or(dot, str::len)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Typed {
    Text(String),
    Backspace,
    Delete,
    Left,
    Right,
    Enter,
    Escape,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextBox {
    /// No other box ever has the same.
    pub id: u64,
    /// Before and after the cursor.
    pub before: String,
    pub after: String,
    /// All that is before the cursor goes with the next key.
    pub selected: bool,
    /// Why the name was refused, or that it is being given (false).
    pub message: Option<(String, bool)>,
    /// Of the name as it was; dictation keeps it.
    extension: String,
    /// Any text, not a name: dictation goes in at the cursor. True: of several lines.
    pub prose: Option<bool>,
}

impl TextBox {
    /// With the name selected up to its extension.
    pub fn new(name: &str, folder: bool) -> Self {
        static BOXES: AtomicU64 = AtomicU64::new(1);
        let (stem, extension) = name.split_at(extension(name, folder));
        let id = BOXES.fetch_add(1, Ordering::Relaxed);
        Self { id, before: stem.into(), after: extension.into(), selected: !stem.is_empty(), message: None, extension: extension.into(), prose: None }
    }

    /// For any text, with the cursor at its end.
    pub fn prose(text: &str, lines: bool) -> Self {
        Self { before: text.into(), after: String::new(), selected: false, extension: String::new(), prose: Some(lines), ..Self::new("", false) }
    }

    pub fn text(&self) -> String {
        format!("{}{}", self.before, self.after)
    }

    pub(super) fn preview(&self) -> Self {
        const NEAR: usize = 900;
        let from = self.before.char_indices().rev().nth(NEAR).map_or(0, |c| c.0);
        let to = self.after.char_indices().nth(NEAR).map_or(self.after.len(), |c| c.0);
        Self {
            before: self.before[from..].into(),
            after: self.after[..to].into(),
            message: None,
            extension: String::new(),
            ..*self
        }
    }

    pub fn key(&mut self, key: &Typed) {
        self.message = None;
        let selected = std::mem::take(&mut self.selected);
        match key {
            Typed::Text(t) => {
                if selected {
                    self.before.clear();
                }
                self.before.extend(t.chars().filter(|c| !c.is_control()));
            }
            Typed::Backspace if selected => self.before.clear(),
            Typed::Backspace => {
                self.before.pop();
            }
            Typed::Delete if selected => self.before.clear(),
            Typed::Delete => {
                self.after = self.after.chars().skip(1).collect();
            }
            Typed::Left => {
                if let Some(c) = self.before.pop() {
                    self.after.insert(0, c);
                }
            }
            Typed::Right => {
                if let Some(c) = self.after.chars().next() {
                    self.before.push(c);
                    self.after.remove(0);
                }
            }
            Typed::Enter if self.prose == Some(true) => self.before.push('\n'),
            Typed::Enter | Typed::Escape => {}
        }
    }

    /// Dictation takes the place of the name, but not of its extension.
    pub fn say(&mut self, said: &str) {
        if self.prose.is_some() {
            let said = said.trim();
            let gap = !said.is_empty() && self.before.chars().last().is_some_and(|c| !c.is_whitespace());
            self.before.extend(gap.then_some(' '));
            self.before.extend(said.chars().filter(|c| !c.is_control()));
            self.message = None;
            return;
        }
        let words: Vec<&str> = said.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect();
        let said = words.join(" ");
        let mut name = said.trim_end_matches(['.', '。', ' ']);
        // It may have been said with it.
        let cut = name.len().saturating_sub(self.extension.len());
        if !self.extension.is_empty() && name.is_char_boundary(cut) && name[cut..].eq_ignore_ascii_case(&self.extension) {
            name = &name[..cut];
        }
        if name.is_empty() {
            return;
        }
        (self.before, self.after, self.selected, self.message) = (name.into(), self.extension.clone(), false, None);
    }
}

/// What to do with a key of Underworld's keyboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    Desktop,
    /// Neither the box nor the desktop wants it.
    Nobody,
    Box(Typed),
}

const SHIFT: [u32; 2] = [42, 54];
const CTRL_ALT: [u32; 3] = [29, 97, 56];
const ALTGR: u32 = 100;
const CAPS: u32 = 58;

/// Follows the keys (evdev codes) of Underworld's keyboard, so that each release goes to where the press
/// went, also when the box opens or closes in between.
#[derive(Default)]
pub struct Keys {
    down: BTreeSet<u32>,
    /// Of those, the ones the desktop knows nothing of.
    ours: BTreeSet<u32>,
    caps: bool,
    /// Code -> plain, with Shift, with AltGr.
    legends: BTreeMap<u32, [String; 3]>,
}

impl Keys {
    /// The desktop's keymap, as it is sent to the keyboard.
    pub fn set_keymap(&mut self, json: &str) {
        #[derive(serde::Deserialize)]
        struct Map {
            keys: BTreeMap<u32, [String; 3]>,
        }
        match serde_json::from_str::<Map>(json) {
            Ok(m) => self.legends = m.keys,
            Err(e) => log::warn!("[files] keymap: {e}"),
        }
    }

    pub fn key(&mut self, code: u32, pressed: bool, open: bool) -> Route {
        if code == CAPS {
            // A state of the desktop, and it types nothing.
            self.caps ^= pressed;
            return Route::Desktop;
        }
        if !pressed {
            self.down.remove(&code);
            return if self.ours.remove(&code) { Route::Nobody } else { Route::Desktop };
        }
        self.down.insert(code);
        if !open {
            return Route::Desktop;
        }
        self.ours.insert(code);
        self.typed(code).map_or(Route::Nobody, Route::Box)
    }

    fn typed(&self, code: u32) -> Option<Typed> {
        let held = |codes: &[u32]| codes.iter().any(|c| self.down.contains(c));
        if held(&CTRL_ALT) {
            return None;
        }
        Some(match code {
            1 => Typed::Escape,
            14 => Typed::Backspace,
            28 | 96 => Typed::Enter,
            57 => Typed::Text(" ".into()),
            105 => Typed::Left,
            106 => Typed::Right,
            111 => Typed::Delete,
            _ => {
                let [plain, shifted, altgr] = self.legends.get(&code)?;
                let letter = plain.chars().any(char::is_alphabetic);
                let text = if held(&[ALTGR]) { altgr } else if held(&SHIFT) != (self.caps && letter) { shifted } else { plain };
                Typed::Text(Some(text).filter(|t| !t.is_empty())?.clone())
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_are_allowed() {
        assert_eq!(check(" Holiday 2026.png ").unwrap(), "Holiday 2026.png");
        assert_eq!(check("..a").unwrap(), "..a");
        for bad in ["", "  ", ".", "..", "a/b", "/", "a\nb", "a\0b"] {
            assert!(check(bad).is_err(), "{bad:?}");
        }
        assert!(check(&"ü".repeat(127)).is_ok() && check(&"ü".repeat(128)).is_err(), "bytes count");
    }

    #[test]
    fn dictation_replaces_the_name_and_keeps_the_extension() {
        let said = |name: &str, folder, text: &str| {
            let mut b = TextBox::new(name, folder);
            b.say(text);
            b.text()
        };
        assert_eq!(said("a.png", false, " Ridge at dusk.\n"), "Ridge at dusk.png");
        assert_eq!(said("a.png", false, "two\nlines"), "two lines.png");
        assert_eq!(said("a.png", false, "Ridge.PNG"), "Ridge.png", "not twice");
        assert_eq!(said("b.tar.gz", false, "Backup"), "Backup.tar.gz");
        assert_eq!(said("README", false, "Notes."), "Notes");
        assert_eq!(said(".hidden", false, "shown"), "shown");
        assert_eq!(said("v1.2", true, "Version two."), "Version two", "a folder has no extension");
        assert_eq!(said("a.png", false, " ... "), "a.png", "nothing was said");
        assert_eq!(said("a.png", false, "é"), "é.png");
    }

    #[test]
    fn typing_replaces_what_is_selected() {
        let mut b = TextBox::new("old.txt", false);
        assert!(b.selected);
        for t in ["n", "e", "ü"] {
            b.key(&Typed::Text(t.into()));
        }
        assert_eq!((b.text().as_str(), b.after.as_str()), ("neü.txt", ".txt"));
        b.key(&Typed::Backspace);
        b.key(&Typed::Left);
        b.key(&Typed::Delete);
        assert_eq!(b.text(), "n.txt");
        b.key(&Typed::Right);
        b.key(&Typed::Text("_".into()));
        assert_eq!(b.text(), "n._txt");

        let mut b = TextBox::new("old.txt", false);
        b.key(&Typed::Right);
        assert_eq!((b.before.as_str(), b.selected), ("old.", false));
        let mut b = TextBox::new("old.txt", false);
        b.key(&Typed::Backspace);
        assert_eq!(b.text(), ".txt");
    }

    #[test]
    fn each_key_is_released_where_it_was_pressed() {
        let mut k = Keys::default();
        k.set_keymap(r#"{"source":"us","name":"US","iso":false,"keys":{"30":["a","A",""],"2":["1","!","¹"]}}"#);
        let text = |t: &str| Route::Box(Typed::Text(t.into()));
        assert_eq!((k.key(30, true, false), k.key(30, false, true)), (Route::Desktop, Route::Desktop), "it opened meanwhile");
        // Shift went to the desktop, but counts.
        assert_eq!(k.key(42, true, false), Route::Desktop);
        assert_eq!((k.key(30, true, true), k.key(30, false, true)), (text("A"), Route::Nobody));
        assert_eq!(k.key(42, false, true), Route::Desktop, "it must not stay down there");
        assert_eq!((k.key(100, true, true), k.key(2, true, true)), (Route::Nobody, text("¹")));
        assert_eq!((k.key(2, false, false), k.key(100, false, false)), (Route::Nobody, Route::Nobody), "it closed meanwhile");
        assert_eq!(k.key(58, true, true), Route::Desktop);
        assert_eq!((k.key(30, true, true), k.key(2, true, true)), (text("A"), text("1")), "Caps Lock is for letters");
        assert_eq!(k.key(28, true, true), Route::Box(Typed::Enter));
        assert_eq!(k.key(28, false, false), Route::Nobody, "Enter closed it, and no window hears of that");
        assert_eq!((k.key(29, true, true), k.key(30, true, true)), (Route::Nobody, Route::Nobody), "no shortcuts");
    }
}
