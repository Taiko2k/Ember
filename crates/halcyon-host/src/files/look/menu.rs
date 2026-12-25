//! The panels beside a file object: its menu, what opens from an item (a question or choices), and
//! notes such as "This drive has no trash".

use std::path::PathBuf;

use halcyon_proto::display::{Border, DisplayList, Fill, Image, Primitive, Radii, Rect, Rgba};
use glam::Vec2;

use super::super::menu::{CHOICES, Detail, MORE, Menu, Panel, Picks, ROWS, Setting, TRASH};
use super::super::name::TextBox;
use super::super::object::EM;
use super::super::shown;
use super::{AMBER, CYAN, DARK, Kind, Look, PALE, PX, RADIUS, WHITE, vertical};

/// Left of each panel: the line to where it comes from, px.
const STEM: f32 = 13.0;
const PAD: f32 = 7.0;
const ROW: f32 = 28.0;
/// Around the line above Trash.
const APART: f32 = 9.0;
const TITLE: f32 = 44.0;
const BUTTON: f32 = 30.0;
/// Two lines of small text below the title.
const DETAIL: f32 = 29.0;
const DETAIL_SIZE: f32 = 10.5;
/// The text box from here, and the buttons below it and its message.
const FIELD: (f32, f32) = (31.0, 86.0);
/// Text on a lit row.
const WARM: Rgba = Rgba::new(255, 224, 184, 255);
/// What can't be set or chosen now.
const FAINT: f32 = 0.24;
const TRASH_RED: Rgba = Rgba::new(255, 122, 107, 255);

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub label: String,
    pub icon: Option<String>,
    pub danger: bool,
    /// Something opens from it.
    pub more: bool,
}

/// Rows of a list that may be longer.
#[derive(Clone, Debug, PartialEq)]
pub struct Rows {
    pub shown: Vec<Row>,
    /// The place of the first one.
    pub first: usize,
    /// There are more below.
    pub below: bool,
    /// The selected one's place.
    pub lit: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    /// Trash is apart from the others; its place.
    Items { rows: Rows, trash: Option<(Row, usize)> },
    Confirm { title: String, line: String, detail: Option<String>, lit: usize },
    Choices { title: String, rows: Rows, picks: Picks, ids: Vec<String> },
    /// The settings of a gizmo, all of them, and what follows them.
    List { settings: Vec<Setting>, more: Vec<Row>, lit: usize },
    Text { title: String, confirm: String, text: TextBox, lit: usize },
    Note { text: String, bad: bool },
    /// Some lines, and buttons below each other.
    Asks { title: String, text: String, buttons: Vec<String>, lit: Option<usize> },
    /// Beside the end of a wire: why it doesn't go there.
    Refused(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Side {
    pub kind: Kind,
    pub content: Content,
    /// Where the line comes in, px above the lower edge.
    pub stem: f32,
    /// Its line is drawn by someone else, or it has none.
    pub bare: bool,
}

/// So many letters are sure to fit in a line of what is asked.
const ASKS_CHARS: usize = 34;

const NOTE_LINE: f32 = 15.5;
/// The most lines of the first sentence of a note, and of the rest.
const NOTE_LINES: [usize; 2] = [6, 10];

/// A note is as large as it has to be: its width, and the lines of its first sentence and of the
/// others.
fn noted(text: &str) -> (f32, Vec<String>, Vec<String>) {
    let (first, then) = text.split_once(". ").unwrap_or((text, ""));
    let (wide, letters) = if text.chars().count() > 110 { (310.0, [44, 48]) } else { (232.0, [32, ASKS_CHARS]) };
    (wide, shown::by_letters(first, letters[0], NOTE_LINES[0]), shown::by_letters(then, letters[1], NOTE_LINES[1]))
}

fn rows(all: Vec<Row>, first: usize, lit: usize, most: usize) -> Rows {
    let below = all.len() > first + most;
    Rows { shown: all.into_iter().skip(first).take(most).collect(), first, below, lit }
}

impl Side {
    /// The menu itself.
    pub fn items(m: &Menu, kind: Kind) -> Self {
        let row = |i: &super::super::menu::Item| Row { label: i.label.clone(), icon: Some(i.icon.clone()), danger: i.id == TRASH, more: i.panel.is_some() };
        let scrolled = m.scrolled();
        if let Some(settings) = &m.settings {
            let more = m.items[settings.len()..].iter().map(|i| Row { more: i.panel.is_some() || i.id == MORE, ..row(i) }).collect();
            // Gizmos have this colour themselves.
            return Self { kind, content: Content::List { settings: settings.clone(), more, lit: m.place.at }, stem: 0.0, bare: false };
        }
        let trash = m.items.get(scrolled).map(|i| (row(i), scrolled));
        Self { kind, content: Content::Items { rows: rows(m.items[..scrolled].iter().map(row).collect(), m.place.first, m.place.at, ROWS), trash }, stem: 0.0, bare: false }
    }

    /// What is open beside it. `line`: the file's name.
    pub fn second(m: &Menu, kind: Kind, files: &[PathBuf], line: &str) -> Option<Self> {
        let place = m.second?;
        let content = match m.panel()? {
            Panel::Confirm { title, detail } => {
                let detail = detail.as_ref().map(|d| match d {
                    Detail::Path => shown::path(files),
                    Detail::Text(t) => shown::plain(t),
                });
                Content::Confirm { title: title.clone(), line: shown::plain(line), detail, lit: place.at }
            }
            Panel::Text { title, confirm, .. } => Content::Text { title: title.clone(), confirm: confirm.clone(), text: m.text.clone()?, lit: place.at },
            Panel::Choices { title, choices, picks } => {
                let all = choices.iter().map(|c| Row { label: c.label.clone(), icon: None, danger: false, more: false }).collect();
                let ids = choices.iter().map(|c| c.id.clone()).collect();
                Content::Choices { title: title.clone(), rows: rows(all, place.first, place.at, CHOICES), picks: picks.clone(), ids }
            }
            Panel::Shows { title, text, edits, clears } => {
                let names = if *edits { ["Edit", "Clear"] } else { ["Close", "Take it out"] };
                let buttons = names.into_iter().take(1 + usize::from(*clears)).map(String::from).collect();
                Content::Asks { title: title.clone(), text: shown::plain(text), buttons, lit: Some(place.at) }
            }
        };
        Some(Self { kind, content, stem: 0.0, bare: false })
    }

    pub fn note(text: &str, bad: bool, kind: Kind) -> Self {
        Self { kind, content: Content::Note { text: text.into(), bad }, stem: 0.0, bare: false }
    }

    pub fn asks(title: &str, text: &str, buttons: Vec<String>, lit: Option<usize>, kind: Kind) -> Self {
        Self { kind, content: Content::Asks { title: title.into(), text: text.into(), buttons, lit }, stem: 0.0, bare: false }
    }

    pub fn refused(why: &str) -> Self {
        Self { kind: Kind::Folder, content: Content::Refused(why.into()), stem: 0.0, bare: false }
    }

    /// Of the whole panel, px.
    fn size(&self) -> Vec2 {
        let (w, h) = match &self.content {
            Content::Items { rows, trash } => (158.0, 2.0 * PAD + rows.shown.len() as f32 * ROW + if trash.is_some() { APART + ROW } else { 0.0 }),
            Content::Confirm { detail, .. } => (if detail.is_some() { 232.0 } else { 190.0 }, self.buttons_at() + BUTTON + 10.0),
            Content::Text { .. } => (250.0, FIELD.1 + BUTTON + 10.0),
            Content::List { settings, more, .. } => (186.0, 2.0 * PAD + self.list_row(settings.len() + more.len() - 1).1 + ROW),
            Content::Choices { rows, picks, .. } => (if picks.hints.is_empty() { 150.0 } else { 176.0 }, 30.0 + rows.shown.len() as f32 * ROW + PAD),
            // About as wide as its text.
            Content::Refused(why) => (44.0 + 7.2 * why.chars().count() as f32, 30.0),
            Content::Asks { buttons, .. } => (232.0, self.buttons_at() + buttons.len() as f32 * (BUTTON + 6.0) + 6.0),
            Content::Note { text, .. } => {
                let (w, first, then) = noted(text);
                (w, 18.5 + NOTE_LINE * (first.len() + then.len()) as f32)
            }
        };
        Vec2::new(w + STEM, h)
    }

    /// Of a list, how far a row is below the first, and whether a line is above it.
    fn list_row(&self, i: usize) -> (bool, f32) {
        let Content::List { settings, .. } = &self.content else { return (false, 0.0) };
        let above = |i: usize| i > 0 && (i == settings.len() || settings.get(i - 1).is_some_and(|s| s.apart));
        (above(i), i as f32 * ROW + (0..=i).filter(|i| above(*i)).count() as f32 * APART)
    }

    /// The lines that a text gets, and where they start.
    fn asked(&self) -> (usize, f32) {
        let Content::Asks { title, text, .. } = &self.content else { return (0, 0.0) };
        ((text.chars().count().div_ceil(ASKS_CHARS)).min(4), if title.is_empty() { 10.0 } else { 30.0 })
    }

    fn buttons_at(&self) -> f32 {
        match &self.content {
            Content::Asks { .. } => {
                let (lines, top) = self.asked();
                top + lines as f32 * 15.0 + 8.0
            }
            Content::Text { .. } => FIELD.1,
            Content::Confirm { detail: Some(_), .. } => TITLE + DETAIL + 6.0,
            _ => TITLE + 8.0,
        }
    }

    pub fn half_m(&self) -> Vec2 {
        self.size() / PX * EM * 0.5
    }

    /// Puts it beside `x` (m, from the object's centre), with its line at the height `y`, and not
    /// below `bottom` unless that is where the line is. Its centre.
    pub fn place(&mut self, x: f32, y: f32, bottom: f32) -> Vec2 {
        let px = EM / PX;
        let size = self.size();
        let above = (y - bottom) / px;
        let lift = (above - size.y + 14.0).max(0.0);
        self.stem = above - lift;
        Vec2::new(x + size.x * 0.5 * px, bottom + (lift + size.y * 0.5) * px)
    }

    /// The height of the selected row above the lower edge, m: where a second panel's line starts.
    pub fn lit_height(&self) -> f32 {
        let lit = match &self.content {
            Content::Items { rows, trash } => trash.as_ref().map(|t| t.1).filter(|t| *t == rows.lit).or(Some(rows.lit)),
            Content::List { lit, .. } => Some(*lit),
            _ => None,
        };
        lit.and_then(|l| self.part(l)).map_or(0.0, |r| (self.size().y - r.y - r.h * 0.5) / PX * EM)
    }

    /// Where an item, button or choice is, px from the upper left corner of the panel.
    fn part(&self, i: usize) -> Option<Rect> {
        let w = self.size().x - STEM;
        let row = |top: f32, n: usize| Rect::new(STEM + PAD, top + n as f32 * ROW, w - 2.0 * PAD, ROW);
        match &self.content {
            Content::Items { rows, trash } => {
                if trash.as_ref().is_some_and(|t| t.1 == i) {
                    return Some(Rect { y: PAD + rows.shown.len() as f32 * ROW + APART, ..row(0.0, 0) });
                }
                (rows.first..rows.first + rows.shown.len()).contains(&i).then(|| row(PAD, i - rows.first))
            }
            Content::List { settings, more, .. } => (i < settings.len() + more.len()).then(|| row(PAD + self.list_row(i).1, 0)),
            Content::Choices { rows, .. } => (rows.first..rows.first + rows.shown.len()).contains(&i).then(|| row(30.0, i - rows.first)),
            Content::Confirm { .. } | Content::Text { .. } => {
                let top = self.buttons_at();
                let b = (w - 2.0 * 10.0 - 8.0) * 0.5;
                (i < 2).then(|| Rect::new(STEM + 10.0 + i as f32 * (b + 8.0), top, b, BUTTON))
            }
            Content::Asks { buttons, .. } => (i < buttons.len()).then(|| Rect::new(STEM + 10.0, self.buttons_at() + i as f32 * (BUTTON + 6.0), w - 20.0, BUTTON)),
            Content::Note { .. } | Content::Refused(_) => None,
        }
    }

    fn parts(&self) -> impl Iterator<Item = (usize, Rect)> + '_ {
        let (first, count) = match &self.content {
            Content::Items { rows, .. } | Content::Choices { rows, .. } => (rows.first, rows.shown.len()),
            Content::List { settings, more, .. } => (0, settings.len() + more.len()),
            Content::Confirm { .. } | Content::Text { .. } => (0, 2),
            Content::Asks { buttons, .. } => (0, buttons.len()),
            Content::Note { .. } | Content::Refused(_) => (0, 0),
        };
        let trash = if let Content::Items { trash: Some(t), .. } = &self.content { Some(t.1) } else { None };
        (first..first + count).chain(trash).filter_map(|i| Some((i, self.part(i)?)))
    }

    /// What is at a point, given from the centre in m, y up.
    pub fn part_at(&self, at: Vec2) -> Option<usize> {
        let p = Vec2::new(at.x, -at.y) / EM * PX + self.size() * 0.5;
        self.parts().find(|(_, r)| p.x >= r.x && p.x < r.right() && p.y >= r.y && p.y < r.bottom()).map(|(i, _)| i)
    }

    /// The middle of a part, like the point of [`Self::part_at`].
    pub fn center(&self, i: usize) -> Option<Vec2> {
        let r = self.part(i)?;
        let p = Vec2::new(r.x + r.w * 0.5, r.y + r.h * 0.5) - self.size() * 0.5;
        Some(Vec2::new(p.x, -p.y) / PX * EM)
    }
}

fn rounded(rect: Rect, r: f32, fill: Fill, border: Option<Border>) -> Primitive {
    Primitive::Rect { rect, radii: Radii::all(r), fill, border, shadow: None }
}

impl Look {
    pub fn side(&mut self, s: &Side) -> DisplayList {
        let size = s.size();
        let mut list = DisplayList::new([size.x, size.y], 2.0);
        let out = &mut list.prims;
        let red = matches!(s.content, Content::Confirm { .. } | Content::Note { bad: true, .. });
        let of_gizmo = matches!(s.content, Content::List { .. });
        let (tone, line) = if red { (TRASH_RED, TRASH_RED) } else { (if of_gizmo { CYAN } else { s.kind.color() }, AMBER) };
        let y = size.y - s.stem;
        if !s.bare && !matches!(s.content, Content::Refused(_)) {
            out.push(Primitive::Line { from: [0.0, y], to: [STEM + 2.0, y], width: 1.8, color: line });
        }
        // A sheet in the colour of the file's kind looks out behind the glass.
        let glass = Rect::new(STEM + 2.0, 2.0, size.x - STEM - 3.0, size.y - 3.0);
        let behind = Rect::new(glass.x - 1.6, glass.y - 1.4, glass.w, glass.h);
        out.push(rounded(behind, RADIUS * PX, Fill::Solid(tone.with_alpha(0.75)), None));
        let dark = vertical(&[(0.0, Rgba::new(42, 47, 60, 250)), (1.0, Rgba::new(23, 26, 36, 252))]);
        out.push(rounded(glass, RADIUS * PX, dark, Some(Border { width: 1.0, color: Rgba::new(230, 238, 250, 120) })));

        match &s.content {
            Content::Items { rows, trash } => {
                self.rows(s, rows, size, out);
                if let Some((row, i)) = trash {
                    let r = s.part(*i).unwrap();
                    let y = r.y - APART * 0.5;
                    out.push(Primitive::Line { from: [r.x + 2.0, y], to: [r.right() - 2.0, y], width: 1.0, color: WHITE.with_alpha(0.22) });
                    self.row(row, r, rows.lit == *i, out);
                }
            }
            Content::List { settings, more, lit } => {
                for (i, set) in settings.iter().enumerate() {
                    self.setting(set, s.part(i).unwrap(), *lit == i, out);
                }
                for (k, row) in more.iter().enumerate() {
                    let i = settings.len() + k;
                    self.row(row, s.part(i).unwrap(), *lit == i, out);
                }
                for i in (0..=settings.len()).filter(|i| s.list_row(*i).0) {
                    let r = s.part(i).unwrap();
                    let y = r.y - APART * 0.5;
                    out.push(Primitive::Line { from: [r.x + 4.0, y], to: [r.right() - 4.0, y], width: 1.0, color: WHITE.with_alpha(0.08) });
                }
            }
            Content::Choices { title, rows, picks, ids } => {
                self.text(title, 12.0, 700, WHITE, STEM + PAD + 7.0, 8.0, size.x - STEM - 2.0 * PAD - 8.0, out);
                for (k, row) in rows.shown.iter().enumerate() {
                    let i = rows.first + k;
                    self.choice(row, &ids[i], picks, s.part(i).unwrap(), rows.lit == i, out);
                }
                self.heads(s, rows, size, out);
            }
            Content::Confirm { title, line, detail, lit } => {
                let (x, room) = (STEM + 13.0, size.x - STEM - 24.0);
                let lines = detail.as_ref().map_or(Vec::new(), |d| shown::lines(d, |t| self.width(t, DETAIL_SIZE, 500) <= room));
                // In the middle of the place for two.
                let y = if lines.len() == 1 { 6.0 } else { 0.0 };
                self.text(title, 13.5, 700, WHITE, x, 9.0 + y, room, out);
                self.text(line, 11.5, 600, WHITE, x, 27.0 + y, room, out);
                for (i, l) in lines.iter().enumerate() {
                    self.text(l, DETAIL_SIZE, 500, PALE, x, TITLE + 1.0 + y + 13.5 * i as f32, room + 1.0, out);
                }
                self.buttons(s, "Confirm", TRASH_RED, *lit, out);
            }
            Content::Text { title, confirm, text, lit } => {
                let (x, room) = (STEM + 13.0, size.x - STEM - 24.0);
                self.text(title, 13.5, 700, WHITE, x, 9.0, room, out);
                self.field(text, Rect::new(STEM + 10.0, FIELD.0, size.x - STEM - 20.0, 30.0), out);
                let (message, color) = match &text.message {
                    Some((m, bad)) => (m.as_str(), if *bad { TRASH_RED } else { PALE }),
                    None => ("Hold B and say it, or type", PALE),
                };
                self.text(message, 11.5, if color == PALE { 500 } else { 700 }, color, x, FIELD.0 + 34.0, room, out);
                self.buttons(s, confirm, AMBER, *lit, out);
            }
            Content::Asks { title, text, buttons, lit } => {
                let (x, room) = (STEM + 13.0, size.x - STEM - 24.0);
                self.text(title, 13.5, 700, WHITE, x, 9.0, room, out);
                let (lines, top) = s.asked();
                for (i, l) in self.wrap(text, 11.5, room, lines).iter().enumerate() {
                    self.text(l, 11.5, 500, PALE, x, top + 15.0 * i as f32, room + 1.0, out);
                }
                for (i, label) in buttons.iter().enumerate() {
                    let r = s.part(i).unwrap();
                    let (fill, edge) = if *lit == Some(i) { (AMBER.with_alpha(0.24), AMBER) } else { (WHITE.with_alpha(0.07), WHITE.with_alpha(0.35)) };
                    out.push(rounded(r, 8.0, Fill::Solid(fill), Some(Border { width: if *lit == Some(i) { 1.6 } else { 1.0 }, color: edge })));
                    self.centered(label, 12.0, 700, WHITE, r.x, r.y + 7.0, r.w, out);
                }
            }
            Content::Refused(why) => {
                let x = STEM + 9.0;
                out.push(Primitive::Image(Image { id: "file:no".into(), rect: Rect::new(x, 6.5, 17.0, 17.0), tint: Some(PALE) }));
                self.text(why, 12.5, 600, WHITE, x + 23.0, 6.5, size.x - x - 28.0, out);
            }
            Content::Note { text, .. } => {
                let (x, room) = (STEM + 12.0, size.x - STEM - 20.0);
                let (_, first, then) = noted(text);
                let lines = first.iter().map(|l| (l, 12.0, 700, WHITE)).chain(then.iter().map(|l| (l, 11.5, 500, PALE)));
                for (i, (line, size, weight, color)) in lines.enumerate() {
                    self.text(line, size, weight, color, x, 9.0 + NOTE_LINE * i as f32, room, out);
                }
            }
        }
        list.font_table_hash = Some(self.fonts.table_info().hash);
        list
    }

    /// Cancel, and the one that does it in its colour.
    fn buttons(&mut self, s: &Side, confirm: &str, tone: Rgba, lit: usize, out: &mut Vec<Primitive>) {
        for (i, label) in ["Cancel", confirm].into_iter().enumerate() {
            let r = s.part(i).unwrap();
            let on = lit == i;
            // Full colour only when it is this one that a press would meet.
            let (fill, edge, text) = match (on, i) {
                (true, 0) => (AMBER.with_alpha(0.24), AMBER, WHITE),
                (true, _) => (tone, tone, DARK),
                (false, 0) => (WHITE.with_alpha(0.07), WHITE.with_alpha(0.35), WHITE),
                (false, _) => (tone.with_alpha(0.1), tone.with_alpha(0.6), tone),
            };
            out.push(rounded(r, 8.0, Fill::Solid(fill), Some(Border { width: if on { 1.6 } else { 1.0 }, color: edge })));
            self.centered(label, 12.0, 700, text, r.x, r.y + 7.0, r.w, out);
        }
    }

    /// The text with its cursor, moved so far that the cursor is in view.
    fn field(&mut self, t: &TextBox, r: Rect, out: &mut Vec<Primitive>) {
        const SIZE: f32 = 13.0;
        out.push(rounded(r, 7.0, Fill::Solid(DARK.with_alpha(0.75)), Some(Border { width: 1.4, color: AMBER })));
        let inner = Rect::new(r.x + 8.0, r.y + 2.0, r.w - 16.0, r.h - 4.0);
        // A space at the end has no width of its own.
        let width = |look: &mut Self, s: &str| look.width(&format!("{s}|"), SIZE, 500) - look.width("|", SIZE, 500);
        let before = width(self, &t.before);
        let after = width(self, &t.after).min(40.0);
        let x = inner.x - (before + after - inner.w).max(0.0);
        out.push(Primitive::PushClip { rect: inner, radii: Radii::default() });
        if t.selected {
            out.push(rounded(Rect::new(x - 1.0, inner.y + 3.0, before + 2.0, inner.h - 6.0), 2.0, Fill::Solid(AMBER.with_alpha(0.35)), None));
        }
        self.text(&t.before, SIZE, 500, WHITE, x, r.y + 6.0, 1e4, out);
        self.text(&t.after, SIZE, 500, WHITE, x + before, r.y + 6.0, 1e4, out);
        out.push(Primitive::Line { from: [x + before, inner.y + 4.0], to: [x + before, inner.bottom() - 4.0], width: 1.6, color: AMBER });
        out.push(Primitive::PopClip);
    }

    fn rows(&mut self, s: &Side, rows: &Rows, size: Vec2, out: &mut Vec<Primitive>) {
        for (k, row) in rows.shown.iter().enumerate() {
            let i = rows.first + k;
            self.row(row, s.part(i).unwrap(), rows.lit == i, out);
        }
        self.heads(s, rows, size, out);
    }

    /// Arrow heads where there is more.
    fn heads(&mut self, s: &Side, rows: &Rows, size: Vec2, out: &mut Vec<Primitive>) {
        let x = STEM + (size.x - STEM) * 0.5;
        let mut head = |y: f32, up: f32| {
            for side in [-5.0, 5.0] {
                out.push(Primitive::Line { from: [x, y - up], to: [x + side, y + up], width: 1.6, color: AMBER });
            }
        };
        if let Some(top) = s.part(rows.first).filter(|_| rows.first > 0) {
            head(top.y - 1.0, 1.6);
        }
        if let Some(last) = s.part(rows.first + rows.shown.len().saturating_sub(1)).filter(|_| rows.below) {
            head(last.bottom() + 1.0, -1.6);
        }
    }

    /// Its name, what it is set to, and that something opens from it.
    fn setting(&mut self, set: &Setting, r: Rect, lit: bool, out: &mut Vec<Primitive>) {
        let r = Rect::new(r.x + 1.0, r.y + 1.0, r.w - 1.0, r.h - 2.0);
        if lit {
            out.push(rounded(r, 7.0, Fill::Solid(AMBER.with_alpha(0.24)), Some(Border { width: 1.4, color: AMBER })));
        }
        let ink = |c: Rgba| if set.fixed.is_some() { c.with_alpha(FAINT) } else if lit { WARM } else { c };
        let (x, end) = (r.x + 9.0, r.right() - 24.0);
        let used = self.text(&set.label, 12.5, 500, ink(PALE), x, r.y + 5.0, 90.0, out);
        let room = end - x - used - 10.0;
        let value = self.width(set.value(), 12.5, 700).min(room);
        self.text(set.value(), 12.5, 700, ink(WHITE), end - value, r.y + 5.0, room + 0.5, out);
        if set.fixed.is_none() {
            out.push(Primitive::Image(Image { id: "file:more".into(), rect: Rect::new(r.right() - 19.5, r.y + (r.h - 13.0) * 0.5, 13.0, 13.0), tint: Some(ink(PALE)) }));
        }
    }

    /// With a tick if it is the one, and a hint at the right.
    fn choice(&mut self, row: &Row, id: &String, picks: &Picks, r: Rect, lit: bool, out: &mut Vec<Primitive>) {
        let (chosen, dim) = (picks.chosen.as_ref() == Some(id), picks.dim.contains(id));
        let r = Rect::new(r.x + 1.0, r.y + 1.0, r.w - 1.0, r.h - 2.0);
        let ink = |c: Rgba, a: f32| if lit { WARM } else { c }.with_alpha(if dim { FAINT } else { a });
        if lit {
            let faint = if dim { 0.4 } else { 1.0 };
            out.push(rounded(r, 7.0, Fill::Solid(AMBER.with_alpha(0.24 * faint)), Some(Border { width: 1.4, color: AMBER.with_alpha(faint) })));
        }
        if chosen {
            out.push(Primitive::Image(Image { id: "file:check".into(), rect: Rect::new(r.x + 6.5, r.y + (r.h - 13.0) * 0.5, 13.0, 13.0), tint: Some(CYAN.with_alpha(if dim { FAINT } else { 1.0 })) }));
        }
        // All of them make room for the tick, if one can have it.
        let (x, end) = (r.x + if picks.chosen.is_some() { 26.0 } else { 7.0 }, r.right() - 8.0);
        let used = self.text(&row.label, 12.5, if chosen { 700 } else { 600 }, ink(WHITE, 1.0), x, r.y + 5.0, end - x, out);
        if let Some((_, hint)) = picks.hints.iter().find(|h| h.0 == *id) {
            let room = end - x - used - 8.0;
            let wide = self.width(hint, 10.5, 500).min(room);
            self.text(hint, 10.5, 500, ink(PALE, 0.8), end - wide, r.y + 6.2, room + 0.5, out);
        }
    }

    fn row(&mut self, row: &Row, r: Rect, lit: bool, out: &mut Vec<Primitive>) {
        let r = Rect::new(r.x, r.y + 1.0, r.w, r.h - 2.0);
        let color = match (row.danger, lit) {
            (true, true) => DARK,
            (true, false) => TRASH_RED,
            (false, true) => WARM,
            (false, false) => WHITE,
        };
        if lit {
            let (fill, edge) = if row.danger { (TRASH_RED, TRASH_RED) } else { (AMBER.with_alpha(0.24), AMBER) };
            out.push(rounded(r, 7.0, Fill::Solid(fill), Some(Border { width: 1.4, color: edge })));
        }
        let mut x = r.x + 8.0;
        if let Some(icon) = &row.icon {
            out.push(Primitive::Image(Image { id: icon.clone(), rect: Rect::new(x, r.y + (r.h - 15.0) * 0.5, 15.0, 15.0), tint: Some(color) }));
            x += 22.0;
        }
        let end = if row.more { r.right() - 20.0 } else { r.right() - 6.0 };
        self.text(&row.label, 12.5, 600, color, x, r.y + 5.0, end - x, out);
        if row.more {
            out.push(Primitive::Image(Image { id: "file:more".into(), rect: Rect::new(r.right() - 18.0, r.y + (r.h - 13.0) * 0.5, 13.0, 13.0), tint: Some(color) }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::menu::{Applies, Choice, Item, Source, items_for};
    use super::super::super::preview::about;
    use super::*;
    use halcyon_ui::Fonts;

    fn menu(extra: usize) -> Menu {
        let choices = (0..9).map(|i| Choice { id: i.to_string(), label: format!("Choice {i}") }).collect();
        let panel = Some(Panel::Choices { title: "Convert to".into(), choices, picks: Picks::default() });
        let added: Vec<Item> = (0..extra)
            .map(|i| Item { id: format!("x.{i}"), label: format!("An item with a long name {i}"), icon: "file:code".into(), source: Source::Added("x".into()), applies: Applies::default(), panel: panel.clone() })
            .collect();
        let files = ["/nowhere/a.png".into()];
        Menu::new(items_for(&added, &files, &about(&files)), ("a.png".into(), false), 0.0)
    }

    fn check(mut s: Side) -> Side {
        s.place(0.1, 0.0, -0.07);
        let list = Look::new().side(&s);
        crate::panels::module_panels::validate(&list, Fonts::embedded().table_info().hash).unwrap();
        for p in &list.prims {
            if let Primitive::Text(run) = p {
                let end = run.origin[0] + run.glyphs.last().map_or(0.0, |g| g.x);
                assert!(end < list.size[0] - 4.0 && run.origin[1] < list.size[1], "{s:?}");
            }
        }
        for (i, _) in s.parts() {
            assert_eq!(s.part_at(s.center(i).unwrap()), Some(i));
        }
        assert_eq!(s.part_at(s.half_m() * Vec2::new(-0.99, 0.0)), None, "the line");
        s
    }

    #[test]
    fn every_panel_is_valid_and_finds_its_parts() {
        let mut m = menu(0);
        assert_eq!(check(Side::items(&m, Kind::Image)).parts().count(), 6);
        let at = [PathBuf::from("/nowhere/a.png")];
        assert!(Side::second(&m, Kind::Image, &at, "a").is_none());
        m.place.at = 5;
        m.second = Some(Default::default());
        check(Side::second(&m, Kind::Image, &at, "a name that is far too long for this panel.png").unwrap());
        // The path follows the file.
        let moved = [PathBuf::from(format!("/mnt/{}Holiday/a\u{202e}gnp.exe", "archive/".repeat(30)))];
        let s = Side::second(&m, Kind::Image, &moved, "a\u{202e}gnp.exe").unwrap();
        let Content::Confirm { line, detail: Some(d), .. } = &s.content else { panic!() };
        assert!(d.starts_with("/mnt/archive/") && d.ends_with("Holiday/a\\u{202e}gnp.exe") && line == "a\\u{202e}gnp.exe", "{d}");
        check(s);
        if let Some(Panel::Confirm { detail, .. }) = &mut m.items[5].panel {
            *detail = Some(Detail::Text("Of an added item".into()));
        }
        check(Side::second(&m, Kind::Image, &at, "a.png").unwrap());
        m.place.at = 2;
        m.second = None;
        m.key(super::super::super::menu::Key::Select, 0.0);
        check(Side::second(&m, Kind::Image, &at, "").unwrap());
        // The end of a long name is in view.
        m.text.as_mut().unwrap().say(&"long ".repeat(30));
        let s = Side::second(&m, Kind::Image, &at, "").unwrap();
        let list = Look::new().side(&s);
        let cursor = list.prims.iter().rev().find_map(|p| if let Primitive::Line { from, .. } = p { Some(from[0]) } else { None }).unwrap();
        assert!(cursor > STEM + 100.0 && cursor < s.size().x - 10.0, "{cursor}");
        for text in ["This drive has no trash. The file is untouched", "2 of 13 files are not in the trash. They are untouched", "Opening"] {
            check(Side::note(text, true, Kind::Code));
        }

        let mut m = menu(9);
        m.hover_item(9);
        let s = check(Side::items(&m, Kind::Image));
        assert_eq!(s.parts().map(|p| p.0).collect::<Vec<_>>(), [4, 5, 6, 7, 8, 9, 14]);
        assert!(s.lit_height() > ROW / PX * EM);
        m.second = Some(Default::default());
        assert_eq!(check(Side::second(&m, Kind::Image, &at, "a").unwrap()).parts().count(), CHOICES);
    }

    fn settings() -> Vec<Setting> {
        let choices: Vec<Choice> = (0..8).map(|i| Choice { id: i.to_string(), label: format!("Choice {i}") }).collect();
        let picks = Picks { chosen: Some("3".into()), dim: vec!["7".into()], hints: vec![("0".into(), "2560 × 1440".into())] };
        let one = |id: &str, label: &str| Setting { id: id.into(), label: label.into(), choices: choices.clone(), picks: picks.clone(), ..Setting::default() };
        vec![Setting { apart: true, ..one("a", "Preset") }, one("b", "Format"), Setting { fixed: Some("Automatic".into()), ..one("c", "Size") }, one("d", "A long name for a setting")]
    }

    #[test]
    fn a_list_of_settings_has_all_its_rows_and_choices_in_view() {
        let mut m = Menu::of_settings(settings(), None, false, 0.0);
        let s = check(Side::items(&m, Kind::Code));
        assert_eq!((s.parts().count(), s.size().y), (5, 14.0 + 5.0 * 28.0 + 2.0 * 9.0));
        let rows: Vec<Rect> = s.parts().map(|p| p.1).collect();
        assert!(rows.windows(2).all(|r| r[0].bottom() <= r[1].y), "none covers another");
        assert_eq!((rows[1].y - rows[0].bottom(), rows[2].y - rows[1].bottom(), rows[4].y - rows[3].bottom()), (9.0, 0.0, 9.0));
        // The first panel stands on the lower edge of its gizmo, and the line meets the row.
        assert!((s.lit_height() * PX / EM - (s.size().y - 21.0)).abs() < 1e-3);
        m.key(super::super::super::menu::Key::Select, 0.0);
        let second = check(Side::second(&m, Kind::Code, &[], "").unwrap());
        assert_eq!((second.parts().count(), second.size()), (8, Vec2::new(176.0 + STEM, 30.0 + 8.0 * 28.0 + 7.0)));
        let list = Look::new().side(&second);
        let ticks = list.prims.iter().filter(|p| matches!(p, Primitive::Image(i) if i.id == "file:check")).count();
        assert_eq!(ticks, 1);
    }

    #[test]
    fn the_line_meets_the_panel() {
        let px = EM / PX;
        let mut note = Side::note("Opening", false, Kind::Code);
        let at = note.place(0.0, 35.0 * px, 0.0);
        assert!(note.stem > 4.0 && note.stem < note.size().y - 4.0 && at.y > 0.0);
        let mut m = Side::items(&menu(0), Kind::Code);
        let at = m.place(0.0, 35.0 * px, 0.0);
        assert!((m.stem - 35.0).abs() < 0.01 && (at.y - m.half_m().y).abs() < 1e-5, "it stands on the object's lower edge");
    }
}
