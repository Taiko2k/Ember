//! The menu of a file object: which items there are, and choosing one with the thumbstick or a
//! laser. Items are data, Halcyon's own like those that others may add later, and choosing one only
//! says which it was; what it does is up to whoever it came from.

use std::path::PathBuf;

use super::look::Kind;
use super::name::{TextBox, Typed};
use super::preview::About;
use crate::input::hints::{Button, Hints, Way};

/// Rows shown at once, without Trash, which always is; and choices in a second panel.
pub const ROWS: usize = 6;
pub const CHOICES: usize = 8;

pub const OPEN: &str = "halcyon.open";
pub const SHOW: &str = "halcyon.show";
pub const RENAME: &str = "halcyon.rename";
pub const CROP: &str = "halcyon.crop";
pub const PUT_AWAY: &str = "halcyon.put-away";
pub const CONTENTS: &str = "halcyon.contents";
pub const UNDO: &str = "halcyon.undo";
pub const TRASH: &str = "halcyon.trash";
/// Not an item: the name of a folder that is made in the one on the page.
pub const NEW_FOLDER: &str = "halcyon.new-folder";
/// Not an item: what is chosen or entered at an input.
pub const INPUT: &str = "halcyon.input";
/// The last row of a list of settings: the ordinary menu.
pub const MORE: &str = "halcyon.more";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Halcyon,
    /// Who added it.
    Added(String),
}

/// The files an item is for. Empty lists take every kind and every extension.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Applies {
    pub kinds: Vec<Kind>,
    /// In lower case.
    pub extensions: Vec<String>,
    /// Not for several files at once.
    pub single: bool,
    /// The kind or the extension is enough.
    pub either: bool,
    /// Whoever added it is asked first.
    pub asks: bool,
}

impl Applies {
    pub fn to(&self, files: &[PathBuf], about: &About) -> bool {
        let extension = |f: &PathBuf| f.extension().is_some_and(|e| self.extensions.contains(&e.to_string_lossy().to_lowercase()));
        let named = files.iter().all(extension);
        let fits = if self.either { self.kinds.contains(&about.kind) || named } else { (self.kinds.is_empty() || self.kinds.contains(&about.kind)) && (self.extensions.is_empty() || named) };
        fits && !(self.single && files.len() > 1)
    }
}

/// Small text below the file's name in a question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Detail {
    /// The whole path of the file as it is now.
    Path,
    Text(String),
}

/// What opens beside the menu before an item is carried out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Panel {
    /// A question above the file's name, with Cancel, which is preselected, and Confirm.
    Confirm { title: String, detail: Option<Detail> },
    /// A text box that holds the file's name, or `start`, which may have several lines, with
    /// Cancel, and `confirm`, which is preselected.
    Text { title: String, confirm: String, start: Option<String> },
    Choices { title: String, choices: Vec<Choice>, picks: Picks },
    /// What a gizmo has been given, or how to give it something. `clears`: it can be taken out.
    /// `edits`: it is a text that can be written anew.
    Shows { title: String, text: String, edits: bool, clears: bool },
}

/// How things stand with some choices, by their ids.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picks {
    pub chosen: Option<String>,
    /// They can't be chosen now.
    pub dim: Vec<String>,
    /// Small text at the right of some.
    pub hints: Vec<(String, String)>,
}

/// Something to set on a gizmo: a row in its list, with what can be chosen beside that.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Setting {
    pub id: String,
    pub label: String,
    pub choices: Vec<Choice>,
    pub picks: Picks,
    /// It can't be set now, and this stands in place of what is chosen.
    pub fixed: Option<String>,
    /// A line below it sets it apart from the others.
    pub apart: bool,
}

impl Setting {
    /// What it is set to.
    pub fn value(&self) -> &str {
        let chosen = || self.choices.iter().find(|c| Some(&c.id) == self.picks.chosen.as_ref());
        self.fixed.as_deref().or_else(|| Some(chosen()?.label.as_str())).unwrap_or_default()
    }

    fn item(&self) -> Item {
        let panel = Panel::Choices { title: self.label.clone(), choices: self.choices.clone(), picks: self.picks.clone() };
        Item { id: self.id.clone(), label: self.label.clone(), icon: String::new(), source: Source::Halcyon, applies: Applies::default(), panel: self.fixed.is_none().then_some(panel) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub label: String,
    /// Image id.
    pub icon: String,
    pub source: Source,
    pub applies: Applies,
    pub panel: Option<Panel>,
}

/// Halcyon's own, described like any other. Trash is the last one.
pub fn own() -> Vec<Item> {
    let item = |id: &str, label: &str, icon: &str, panel| Item { id: id.into(), label: label.into(), icon: icon.into(), source: Source::Halcyon, applies: Applies::default(), panel };
    vec![
        item(OPEN, "Open", "file:open", None),
        item(SHOW, "Show in Files", "file:folder-small", None),
        Item { applies: Applies { single: true, ..Applies::default() }, ..item(RENAME, "Rename", "file:rename", Some(Panel::Text { title: "Rename".into(), confirm: "Rename".into(), start: None })) },
        Item {
            applies: Applies { kinds: vec![Kind::Image], extensions: super::crop::EXTENSIONS.map(String::from).to_vec(), single: true, ..Applies::default() },
            ..item(CROP, "Crop", "file:crop", None)
        },
        item(PUT_AWAY, "Dismiss", "file:away", None),
        item(TRASH, "Trash", "file:trash", Some(Panel::Confirm { title: "Move to trash?".into(), detail: Some(Detail::Path) })),
    ]
}

/// Whether the files of a folder go somewhere without it.
pub fn contents(only_files: bool) -> Item {
    let label = if only_files { "Place whole folder" } else { "Place only the files" };
    Item { id: CONTENTS.into(), label: label.into(), icon: "file:into".into(), source: Source::Halcyon, applies: Applies::default(), panel: None }
}

/// The last files that were moved go back.
pub fn undo(count: usize) -> Item {
    let label = if count == 1 { "Undo move of 1 file".into() } else { format!("Undo move of {count} files") };
    Item { id: UNDO.into(), label, icon: "file:again".into(), source: Source::Halcyon, applies: Applies::default(), panel: None }
}

/// For something that is only in memory. `lost`: what would be gone for good.
pub fn for_transient(lost: Option<&str>) -> Vec<Item> {
    let mut items: Vec<Item> = own().into_iter().filter(|i| i.id == RENAME || i.id == PUT_AWAY).collect();
    if let Some(lost) = lost {
        items[1].panel = Some(Panel::Confirm { title: "Dismiss this item?".into(), detail: Some(Detail::Text(lost.into())) });
    }
    items
}

/// For a gizmo with these items of its own: id, label and image id.
pub fn for_gizmo<'a>(gizmo: &str, items: impl Iterator<Item = [&'a str; 3]>) -> Vec<Item> {
    let away = own().into_iter().filter(|i| i.id == PUT_AWAY);
    let theirs = items.map(|[id, label, icon]| Item { id: id.into(), label: label.into(), icon: icon.into(), source: Source::Added(gizmo.into()), applies: Applies::default(), panel: None });
    away.chain(theirs).collect()
}

/// The items for these files in their order: Halcyon's own, the added ones, and Trash. An added one
/// that has the id or the name of one of Halcyon's, or says it is Halcyon's, is left out.
pub fn items_for(added: &[Item], files: &[PathBuf], about: &About) -> Vec<Item> {
    let mut all = own();
    let name = |i: &Item| i.label.trim().to_lowercase();
    let theirs: Vec<Item> = added.iter().filter(|a| a.source != Source::Halcyon && !a.id.starts_with("halcyon.") && !all.iter().any(|o| name(o) == name(a))).cloned().collect();
    let trash = all.len() - 1;
    all.splice(trash..trash, theirs);
    all.retain(|i| i.applies.to(files, about));
    all
}

/// Which item, whose, and what of its second panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chosen {
    pub item: String,
    pub source: Source,
    /// The id of a choice, or what is in the text box.
    pub choice: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    /// Back, or close.
    Left,
    /// Into a second panel, or to its other button.
    Right,
    Select,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Nothing,
    Moved,
    Close,
    /// That can't be had now.
    Refused,
    Chosen(Chosen),
}

/// A selection in a list that may be longer than what is shown of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub at: usize,
    /// The first one shown.
    pub first: usize,
}

impl Place {
    /// Of `count`, the first `scrolled` ones scroll, and `rows` of them show.
    fn go(&mut self, to: usize, count: usize, scrolled: usize, rows: usize) -> bool {
        let to = to.min(count.saturating_sub(1));
        let moved = to != self.at;
        self.at = to;
        if to < scrolled {
            self.first = self.first.clamp((to + 1).saturating_sub(rows), to);
        }
        moved
    }
}

pub struct Menu {
    pub items: Vec<Item>,
    pub place: Place,
    /// In the second panel of the selected item, while that is open.
    pub second: Option<Place>,
    /// The text box, while that is the second panel.
    pub text: Option<TextBox>,
    /// What it starts with, and whether that is a folder's name.
    name: (String, bool),
    /// Only the second panel is there, for this input of a gizmo.
    pub alone: Option<usize>,
    /// It is the list of a gizmo's settings: these, and then `after`. It stays when something
    /// is chosen.
    pub settings: Option<Vec<Setting>>,
    /// What follows the settings: [`MORE`], or the ordinary menu itself.
    after: Vec<Item>,
    /// It was opened with [`MORE`], and back leads there.
    pub from_settings: bool,
    /// When it, and the second panel, opened, s.
    pub since: f64,
    pub second_since: f64,
    pub interacted: f64,
    /// Whose laser it goes by: of the hand that opened it, or was on it since.
    pub hand: usize,
    /// The closest that this laser has come to it, m, and since when it is clearly further away.
    pub nearest: f32,
    pub left: Option<f64>,
}

impl Menu {
    pub fn new(items: Vec<Item>, name: (String, bool), now: f64) -> Self {
        Self { items, place: Place::default(), second: None, text: None, name, alone: None, settings: None, after: Vec::new(), from_settings: false, since: now, second_since: now, interacted: now, hand: 0, nearest: f32::INFINITY, left: None }
    }

    /// A list or a text box for an input of a gizmo.
    pub fn alone(input: usize, panel: Panel, text: Option<TextBox>, at: usize, now: f64) -> Self {
        let item = Item { id: INPUT.into(), label: String::new(), icon: String::new(), source: Source::Halcyon, applies: Applies::default(), panel: Some(panel) };
        let mut m = Self { text, alone: Some(input), second: Some(Place::default()), ..Self::new(vec![item], Default::default(), now) };
        m.hover_answer(at);
        m
    }

    /// The box for the name of a new folder, with one that can be typed over.
    pub fn new_folder(name: &str, now: f64) -> Self {
        let panel = Panel::Text { title: "New folder".into(), confirm: "Create".into(), start: None };
        let mut m = Self::alone(0, panel, Some(TextBox::new(name, true)), 1, now);
        m.items[0].id = NEW_FOLDER.into();
        m
    }

    /// It is that box.
    pub fn makes_folder(&self) -> bool {
        self.items.first().is_some_and(|i| i.id == NEW_FOLDER)
    }

    /// The settings of a gizmo. `own`: its ordinary menu, if that is to be in the same list.
    /// `at_more`: back from the ordinary menu.
    pub fn of_settings(settings: Vec<Setting>, own: Option<Vec<Item>>, at_more: bool, now: f64) -> Self {
        let mut m = Self::new(Vec::new(), Default::default(), now);
        let more = || Item { id: MORE.into(), label: "More".into(), icon: "file:dots".into(), source: Source::Halcyon, applies: Applies::default(), panel: None };
        m.after = own.unwrap_or_else(|| vec![more()]);
        m.list(settings);
        m.place.at = if at_more { m.items.len() - 1 } else { m.settable(0, true).unwrap_or(0) };
        m
    }

    fn list(&mut self, settings: Vec<Setting>) {
        self.items = settings.iter().map(Setting::item).chain(self.after.iter().cloned()).collect();
        self.settings = Some(settings);
    }

    /// More or fewer items; what is selected stays selected, and open.
    pub fn replace(&mut self, items: Vec<Item>) {
        let at = self.items.get(self.place.at).map(|i| i.id.clone());
        self.items = items;
        match self.items.iter().position(|i| Some(&i.id) == at.as_ref()) {
            Some(at) => {
                let (count, scrolled) = (self.items.len(), self.scrolled());
                self.place.go(at, count, scrolled, ROWS);
            }
            None => {
                self.back();
                self.place = Place::default();
            }
        }
    }

    /// They are different now; what is selected stays selected.
    pub fn renew(&mut self, settings: Vec<Setting>) {
        if self.settings.as_ref().is_none_or(|s| *s == settings) {
            return;
        }
        let at = self.items.get(self.place.at).map(|i| i.id.clone());
        let answer = self.second.and_then(|p| match self.panel()? {
            Panel::Choices { choices, .. } => choices.get(p.at).map(|c| c.id.clone()),
            _ => None,
        });
        self.list(settings);
        let found = self.items.iter().position(|i| Some(&i.id) == at.as_ref());
        self.place.at = found.filter(|i| self.can_set(*i)).or_else(|| self.settable(0, true)).unwrap_or(0);
        if found != Some(self.place.at) || self.answers() == 0 {
            self.back();
        } else if let Some(p) = self.second {
            let same = if let Some(Panel::Choices { choices, .. }) = self.panel() { choices.iter().position(|c| Some(&c.id) == answer.as_ref()) } else { None };
            self.hover_answer(same.unwrap_or(p.at));
        }
    }

    /// A row of the settings that something can be done with.
    fn can_set(&self, i: usize) -> bool {
        self.settings.as_ref().is_none_or(|s| s.get(i).is_none_or(|s| s.fixed.is_none()))
    }

    /// The first such row from `i` on, down or up.
    fn settable(&self, i: usize, down: bool) -> Option<usize> {
        if down { (i..self.items.len()).find(|i| self.can_set(*i)) } else { (0..=i).rev().find(|i| self.can_set(*i)) }
    }

    /// The row next to the selected one.
    fn next(&self, down: bool) -> usize {
        let at = self.place.at;
        let next = if down { Some(at + 1) } else { at.checked_sub(1) };
        next.and_then(|n| self.settable(n, down)).unwrap_or(at)
    }

    /// The one that opens the ordinary menu.
    fn is_more(&self, i: usize) -> bool {
        self.items.get(i).is_some_and(|i| i.id == MORE)
    }

    pub fn panel(&self) -> Option<&Panel> {
        self.items.get(self.place.at)?.panel.as_ref()
    }

    /// How many items scroll: Trash stays where it is, and More.
    pub fn scrolled(&self) -> usize {
        self.items.len() - usize::from(self.items.last().is_some_and(|i| i.id == TRASH || i.id == MORE))
    }

    /// Buttons or choices in the open second panel.
    /// It has the whole thumbstick: see [`super::Files::stick`].
    pub fn hints(&self, out: &mut Hints) {
        out.add(Button::Stick, Way::UpDown, "Choose");
        out.add(Button::Stick, Way::Left, match self.second {
            None if self.settings.is_some() => "Close",
            None if self.from_settings => "Settings",
            _ => "Back",
        });
        // What follows them is as in an ordinary menu.
        if self.settings.as_ref().is_some_and(|s| self.place.at < s.len()) || self.is_more(self.place.at) {
            out.add(Button::Stick, Way::Right, match self.second {
                Some(_) => "Set",
                None if self.is_more(self.place.at) => "Menu",
                None => "Open",
            });
        }
        let asks = matches!(self.panel(), Some(Panel::Confirm { .. } | Panel::Text { .. }));
        if if self.second.is_some() { asks } else { self.answers() > 0 } {
            out.add(Button::Stick, Way::Right, "Next");
        }
        out.block(Button::Stick);
    }

    pub fn answers(&self) -> usize {
        match self.panel() {
            Some(Panel::Confirm { .. } | Panel::Text { .. }) => 2,
            Some(Panel::Choices { choices, .. }) => choices.len(),
            Some(Panel::Shows { clears, .. }) => 1 + usize::from(*clears),
            None => 0,
        }
    }

    pub fn key(&mut self, key: Key, now: f64) -> Outcome {
        let moved = |m| if m { Outcome::Moved } else { Outcome::Nothing };
        let (count, scrolled, answers) = (self.items.len(), self.scrolled(), self.answers());
        let confirm = matches!(self.panel(), Some(Panel::Confirm { .. } | Panel::Text { .. }));
        let setting = self.settings.is_some();
        let (up, down, more) = (self.next(false), self.next(true), self.is_more(self.place.at));
        if let Some(p) = &mut self.second {
            return match key {
                Key::Up => moved(p.go(p.at.saturating_sub(1), answers, answers, CHOICES)),
                Key::Down => moved(p.go(p.at + 1, answers, answers, CHOICES)),
                Key::Right if confirm => moved(p.go(1, answers, answers, CHOICES)),
                Key::Right if !setting => Outcome::Nothing,
                Key::Left => self.leave(),
                Key::Right | Key::Select => {
                    let at = p.at;
                    self.answer(at)
                }
            };
        }
        match key {
            Key::Up => moved(self.place.go(up, count, scrolled, ROWS)),
            Key::Down => moved(self.place.go(down, count, scrolled, ROWS)),
            Key::Left => Outcome::Close,
            Key::Right | Key::Select if answers > 0 => {
                if let Some(Panel::Text { start, .. }) = self.panel() {
                    self.text = Some(start.as_ref().map_or_else(|| TextBox::new(&self.name.0, self.name.1), |s| TextBox::prose(s, false)));
                }
                // Cancel first where something could be lost.
                self.second = Some(Place { at: usize::from(self.text.is_some()), first: 0 });
                self.second_since = now;
                if let Some(Panel::Choices { choices, picks, .. }) = self.panel()
                    && let Some(at) = choices.iter().position(|c| Some(&c.id) == picks.chosen.as_ref())
                {
                    self.hover_answer(at);
                }
                Outcome::Moved
            }
            Key::Select if !self.can_set(self.place.at) => Outcome::Refused,
            Key::Right if !more => Outcome::Nothing,
            Key::Right => self.chosen(None),
            Key::Select => self.chosen(None),
        }
    }

    fn leave(&mut self) -> Outcome {
        self.back();
        if self.alone.is_some() { Outcome::Close } else { Outcome::Moved }
    }

    /// Out of the second panel.
    pub fn back(&mut self) {
        (self.second, self.text) = (None, None);
    }

    /// A key of a keyboard, for the text box.
    pub fn typed(&mut self, key: &Typed) -> Outcome {
        let Some(text) = &mut self.text else { return Outcome::Nothing };
        text.key(key);
        match key {
            Typed::Enter => self.answer(1),
            Typed::Escape => self.answer(0),
            _ => Outcome::Nothing,
        }
    }

    fn answer(&mut self, at: usize) -> Outcome {
        match self.panel() {
            Some(Panel::Text { .. }) if at == 1 => self.chosen(self.text.as_ref().map(TextBox::text)),
            Some(Panel::Confirm { .. }) if at == 1 => self.chosen(None),
            Some(Panel::Shows { .. }) if at == 1 => self.chosen(Some(String::new())),
            Some(Panel::Shows { title, text, edits: true, .. }) => {
                let (panel, text) = (Panel::Text { title: title.clone(), confirm: "Set".into(), start: None }, TextBox::prose(text, false));
                self.text = Some(text);
                self.items[0].panel = Some(panel);
                self.second = Some(Place { at: 1, first: 0 });
                Outcome::Moved
            }
            Some(Panel::Choices { choices, picks, .. }) => {
                let choice = choices.get(at).map(|c| c.id.clone());
                if choice.as_ref().is_some_and(|c| picks.dim.contains(c)) {
                    return Outcome::Refused;
                }
                self.chosen(choice)
            }
            _ => self.leave(),
        }
    }

    fn chosen(&self, choice: Option<String>) -> Outcome {
        self.items.get(self.place.at).map_or(Outcome::Nothing, |i| Outcome::Chosen(Chosen { item: i.id.clone(), source: i.source.clone(), choice }))
    }

    /// A press on an item with a laser. On the one whose second panel is open, it closes that.
    pub fn press_item(&mut self, at: usize, now: f64) -> Outcome {
        if at == self.place.at && self.second.is_some() {
            self.back();
            return Outcome::Moved;
        }
        if !self.can_set(at) {
            return Outcome::Refused;
        }
        self.hover_item(at);
        self.key(Key::Select, now)
    }

    /// The laser came to an item. It closes the second panel of another one.
    pub fn hover_item(&mut self, at: usize) -> bool {
        if at == self.place.at || !self.can_set(at) {
            return false;
        }
        self.back();
        let (count, scrolled) = (self.items.len(), self.scrolled());
        self.place.go(at, count, scrolled, ROWS)
    }

    pub fn hover_answer(&mut self, at: usize) -> bool {
        let answers = self.answers();
        self.second.as_mut().is_some_and(|p| p.go(at, answers, answers, CHOICES))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn about(files: &[PathBuf]) -> About {
        super::super::preview::about(files)
    }

    fn added(id: &str, label: &str, applies: Applies, panel: Option<Panel>) -> Item {
        Item { id: id.into(), label: label.into(), icon: "file:code".into(), source: Source::Added("photo-printer".into()), applies, panel }
    }

    fn ids(items: &[Item]) -> Vec<&str> {
        items.iter().map(|i| i.id.as_str()).collect()
    }

    #[test]
    fn choosing_with_the_stick() {
        let files = [PathBuf::from("/nowhere/a.png")];
        let mut m = Menu::new(items_for(&[], &files, &about(&files)), ("a.png".into(), false), 0.0);
        assert_eq!(ids(&m.items), [OPEN, SHOW, RENAME, CROP, PUT_AWAY, TRASH]);
        assert_eq!(m.key(Key::Up, 0.0), Outcome::Nothing);
        assert_eq!(m.key(Key::Right, 0.0), Outcome::Nothing, "it has no second panel");
        assert_eq!(m.key(Key::Down, 0.0), Outcome::Moved);
        assert_eq!(m.key(Key::Select, 0.0), Outcome::Chosen(Chosen { item: SHOW.into(), source: Source::Halcyon, choice: None }));
        for _ in 0..6 {
            m.key(Key::Down, 0.0);
        }
        assert_eq!(m.place.at, 5, "it ends at the last one");

        // Trash asks first, and Cancel is what a second press meets.
        assert_eq!(m.key(Key::Select, 0.0), Outcome::Moved);
        assert_eq!(m.second, Some(Place::default()));
        assert_eq!(m.key(Key::Select, 0.0), Outcome::Moved);
        assert_eq!(m.second, None);
        m.key(Key::Right, 0.0);
        m.key(Key::Right, 0.0);
        assert_eq!(m.key(Key::Left, 0.0), Outcome::Moved, "back, also from Confirm");
        assert_eq!((m.second, m.place.at), (None, 5));
        m.key(Key::Select, 0.0);
        m.key(Key::Down, 0.0);
        assert_eq!(m.key(Key::Select, 0.0), Outcome::Chosen(Chosen { item: TRASH.into(), source: Source::Halcyon, choice: None }));
        m.key(Key::Left, 0.0);
        assert_eq!(m.key(Key::Left, 0.0), Outcome::Close);
    }

    #[test]
    fn an_added_item_comes_before_trash_and_reports_its_choice() {
        let choices = ["JPEG", "WebP"].map(|c| Choice { id: c.to_lowercase(), label: c.into() }).to_vec();
        let convert = added("printer.convert", "Convert", Applies { extensions: vec!["png".into()], ..Default::default() }, Some(Panel::Choices { title: "Convert to".into(), choices, picks: Picks::default() }));
        let extra = [
            convert,
            // None of these may pass for one of Halcyon's.
            added("halcyon.trash", "Other", Applies::default(), None),
            added("printer.trash", " trash ", Applies::default(), None),
            Item { source: Source::Halcyon, ..added("printer.own", "Mine", Applies::default(), None) },
        ];
        let of = |f: &str| {
            let files = [PathBuf::from(f)];
            items_for(&extra, &files, &about(&files))
        };
        assert_eq!(ids(&of("/nowhere/a.txt")), [OPEN, SHOW, RENAME, PUT_AWAY, TRASH]);
        let mut m = Menu::new(of("/nowhere/a.PNG"), ("a.PNG".into(), false), 0.0);
        assert_eq!(ids(&m.items), [OPEN, SHOW, RENAME, CROP, PUT_AWAY, "printer.convert", TRASH]);
        assert!(m.hover_item(5) && !m.hover_item(5));
        assert_eq!(m.key(Key::Right, 0.0), Outcome::Moved);
        assert_eq!(m.key(Key::Down, 0.0), Outcome::Moved);
        let whose = Source::Added("photo-printer".into());
        assert_eq!(m.key(Key::Select, 0.0), Outcome::Chosen(Chosen { item: "printer.convert".into(), source: whose, choice: Some("webp".into()) }));
    }

    #[test]
    fn a_press_on_trash_never_confirms_it() {
        let files = [PathBuf::from("/nowhere/a.png")];
        let mut m = Menu::new(items_for(&[], &files, &about(&files)), ("a.png".into(), false), 0.0);
        assert_eq!(m.press_item(5, 0.0), Outcome::Moved);
        assert!(m.hover_answer(1), "the laser went over Confirm");
        assert_eq!((m.press_item(5, 0.0), m.second), (Outcome::Moved, None));
        assert!(matches!(m.press_item(0, 0.0), Outcome::Chosen(c) if c.item == OPEN));
    }

    #[test]
    fn a_text_box_is_part_of_the_item() {
        let files = [PathBuf::from("/nowhere/a.png")];
        let mut m = Menu::new(items_for(&[], &files, &about(&files)), ("a.png".into(), false), 0.0);
        assert_eq!(m.typed(&Typed::Enter), Outcome::Nothing, "it is not open");
        assert_eq!(m.press_item(2, 0.0), Outcome::Moved);
        assert_eq!((m.second.unwrap().at, m.text.as_ref().unwrap().text().as_str()), (1, "a.png"));
        m.typed(&Typed::Text("b".into()));
        let chosen = Outcome::Chosen(Chosen { item: RENAME.into(), source: Source::Halcyon, choice: Some("b.png".into()) });
        assert_eq!((m.typed(&Typed::Enter), m.key(Key::Select, 0.0)), (chosen.clone(), chosen));
        assert_eq!(m.key(Key::Up, 0.0), Outcome::Moved);
        assert_eq!((m.key(Key::Select, 0.0), m.text.is_some()), (Outcome::Moved, false), "Cancel");
        m.key(Key::Select, 0.0);
        assert_eq!(m.text.as_ref().unwrap().text(), "a.png", "it starts anew");
        assert_eq!((m.typed(&Typed::Escape), m.text.is_some(), m.second), (Outcome::Moved, false, None));
        let two = [PathBuf::from("/nowhere/a.png"), PathBuf::from("/nowhere/b.txt")];
        assert!(!ids(&items_for(&[], &two, &about(&two))).contains(&RENAME));
    }

    #[test]
    fn what_items_apply_to() {
        let one = [PathBuf::from("/nowhere/a.png")];
        let two = [PathBuf::from("/nowhere/a.png"), PathBuf::from("/nowhere/b.txt")];
        let pictures = Applies { kinds: vec![Kind::Image], single: true, ..Default::default() };
        assert!(pictures.to(&one, &about(&one)) && !pictures.to(&two, &about(&two)));
        let png = Applies { extensions: vec!["png".into()], ..Default::default() };
        assert!(png.to(&one, &about(&one)) && !png.to(&two, &about(&two)), "each of them");
    }

    #[test]
    fn a_long_menu_scrolls_and_trash_stays() {
        let files = [PathBuf::from("/nowhere/a.png")];
        let more: Vec<Item> = (0..9).map(|i| added(&format!("x.{i}"), &format!("Item {i}"), Applies::default(), None)).collect();
        let mut m = Menu::new(items_for(&more, &files, &about(&files)), ("a.png".into(), false), 0.0);
        assert_eq!((m.items.len(), m.scrolled()), (15, 14));
        for _ in 0..7 {
            m.key(Key::Down, 0.0);
        }
        assert_eq!((m.place.at, m.place.first), (7, 2));
        for _ in 0..20 {
            m.key(Key::Down, 0.0);
        }
        assert_eq!((m.place.at, m.place.first), (14, 8), "Trash is always in view");
        for _ in 0..14 {
            m.key(Key::Up, 0.0);
        }
        assert_eq!(m.place, Place::default());
    }
}
