//! The text behind an open text file and behind the text gizmo: what is written, where the cursor
//! is, what is selected, and what can be undone. How it looks is the view's business.
//!
//! The text is kept as lines, as they are in the file: a key press touches one of them (or a few),
//! never the whole text. A [`Pos`] is a line and a byte in it, always between two characters as
//! the reader sees them (grapheme clusters: "é" and "👩‍👧" are one each, however they are made up).
//!
//! For the view:
//! * [`Editor::line`] and [`Editor::stamp`]: a line's text, and a number that changes whenever the
//!   line does, so that its wrapping can be kept until then;
//! * [`Editor::selected_in`]: the part of a line to paint as selected;
//! * [`Editor::press`] puts the cursor to a place on the sheet, or drags the selection there. With
//!   wrapped lines, up and down are the view's, too: it finds the place and calls this.
//!
//! [`disk`] loads and saves it.

pub mod disk;

use std::collections::VecDeque;
use std::ops::Range;

use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// The longest text that can be edited, bytes. Every key stays far below a frame at this size, and
/// saving one means copying it once in the frame loop (about a millisecond).
pub const LIMIT: usize = 2 << 20;
/// What the undo steps may take together, bytes; the oldest are forgotten first.
const UNDO_BYTES: usize = 16 << 20;
/// A run of typing or erasing is split into steps of this length at most, bytes.
const RUN: usize = 512;
/// In lines longer than this, up and down go by bytes instead of characters.
const LONG_LINE: usize = 4096;

/// A place in the text. Only the editor makes valid ones; see [`Editor::place`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub line: usize,
    /// Bytes from the start of the line.
    pub at: usize,
}

/// Why a text can only be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewOnly {
    /// Only the beginning is there.
    TooLarge,
    Binary,
    NotUtf8,
    ReadOnly,
}

impl ViewOnly {
    /// For the sheet.
    pub fn why(self) -> &'static str {
        match self {
            ViewOnly::TooLarge => "Too large to edit here (over 2 MB); this is the beginning",
            ViewOnly::Binary => "Not a text file, so it can't be edited",
            ViewOnly::NotUtf8 => "Not UTF-8 text, so it can't be edited",
            ViewOnly::ReadOnly => "You aren't allowed to change this file",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Go {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up,
    Down,
    /// By this many lines: what fits on the sheet.
    PageUp(usize),
    PageDown(usize),
    /// Of the line.
    Home,
    End,
    /// Of the text.
    Top,
    Bottom,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Text(String),
    Enter,
    Tab,
    Backspace,
    Delete,
    BackspaceWord,
    DeleteWord,
    /// True: with Shift, the selection grows.
    Go(Go, bool),
    SelectAll,
    Undo,
    Redo,
}

struct Line {
    text: String,
    /// It ends in CR LF. Means nothing for the last one, which has no end.
    crlf: bool,
    stamp: u64,
}

/// A piece of text: lines and whether each ends in CR LF. The last one has no end.
type Piece = Vec<(String, bool)>;

fn size(p: &Piece) -> usize {
    p.iter().map(|(t, crlf)| t.len() + 1 + *crlf as usize).sum::<usize>().saturating_sub(1)
}

/// Where a piece that starts at `from` ends.
fn end_of(from: Pos, p: &Piece) -> Pos {
    let last = p.last().map_or(0, |l| l.0.len());
    if p.len() < 2 { Pos { line: from.line, at: from.at + last } } else { Pos { line: from.line + p.len() - 1, at: last } }
}

/// `b` after `a`.
fn join(a: &mut Piece, b: Piece) {
    let mut b = b.into_iter();
    if let (Some(end), Some((text, crlf))) = (a.last_mut(), b.next()) {
        end.0.push_str(&text);
        end.1 = crlf;
    }
    a.extend(b);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Typing,
    Erasing,
    /// Never joined with the next.
    Single,
}

struct Step {
    kind: Kind,
    at: Pos,
    removed: Piece,
    inserted: Piece,
    /// Cursor and anchor, to go back to.
    before: (Pos, Pos),
    /// The text's state before and after.
    states: (u64, u64),
}

impl Step {
    fn size(&self) -> usize {
        size(&self.removed) + size(&self.inserted) + size_of::<Self>()
    }
}

/// Where up and down aim at, in characters if the line isn't long, and in bytes.
type Aim = (Option<usize>, usize);

pub struct Editor {
    /// At least one.
    lines: Vec<Line>,
    cursor: Pos,
    /// The other end of the selection; at the cursor, if nothing is selected.
    anchor: Pos,
    aim: Option<Aim>,
    view_only: Option<ViewOnly>,
    /// A new line ends in CR LF, like the others.
    crlf: bool,
    /// Of the whole text, with the ends of lines.
    bytes: usize,
    undo: VecDeque<Step>,
    undo_bytes: usize,
    redo: Vec<Step>,
    /// The next key starts a new undo step.
    apart: bool,
    /// Which text this is: undo brings back the earlier number.
    state: u64,
    saved: Option<u64>,
    /// Stamps and states given out.
    count: u64,
}

/// What to write to disk, and which state of the text it is.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub text: String,
    state: u64,
}

impl Default for Editor {
    fn default() -> Self {
        Self::new("", None)
    }
}

impl Editor {
    /// With the cursor at the start. The text counts as saved.
    pub fn new(text: &str, view_only: Option<ViewOnly>) -> Self {
        let mut count = 0;
        let mut lines: Vec<Line> = text
            .split('\n')
            .map(|l| {
                count += 1;
                let cut = l.strip_suffix('\r');
                Line { text: cut.unwrap_or(l).into(), crlf: cut.is_some(), stamp: count }
            })
            .collect();
        // A CR at the very end is not the end of a line.
        if let Some(last) = lines.last_mut()
            && std::mem::take(&mut last.crlf)
        {
            last.text.push('\r');
        }
        let crlf = lines.iter().filter(|l| l.crlf).count() * 2 > lines.len() - 1;
        let (cursor, anchor) = Default::default();
        Self {
            lines,
            cursor,
            anchor,
            aim: None,
            view_only,
            crlf,
            bytes: text.len(),
            undo: VecDeque::new(),
            undo_bytes: 0,
            redo: Vec::new(),
            apart: true,
            state: 0,
            saved: Some(0),
            count,
        }
    }

    // What the view needs.

    pub fn lines(&self) -> usize {
        self.lines.len()
    }

    /// Without its end; empty beyond the last.
    pub fn line(&self, line: usize) -> &str {
        self.lines.get(line).map_or("", |l| &l.text)
    }

    /// Changes whenever the line's text does. No two different lines have the same one.
    pub fn stamp(&self, line: usize) -> u64 {
        self.lines.get(line).map_or(0, |l| l.stamp)
    }

    pub fn cursor(&self) -> Pos {
        self.cursor
    }

    /// From the earlier to the later end.
    pub fn selection(&self) -> Option<(Pos, Pos)> {
        (self.cursor != self.anchor).then(|| (self.cursor.min(self.anchor), self.cursor.max(self.anchor)))
    }

    /// The selected bytes of a line, and whether its end is selected as well.
    pub fn selected_in(&self, line: usize) -> Option<(Range<usize>, bool)> {
        let (from, to) = self.selection()?;
        if !(from.line..=to.line).contains(&line) {
            return None;
        }
        let start = if line == from.line { from.at } else { 0 };
        let beyond = line < to.line;
        Some((start..if beyond { self.line(line).len() } else { to.at }, beyond))
    }

    pub fn view_only(&self) -> Option<ViewOnly> {
        self.view_only
    }

    pub fn is_empty(&self) -> bool {
        self.bytes == 0
    }

    /// There is something that isn't saved. Undoing back to what was saved clears it.
    pub fn unsaved(&self) -> bool {
        self.saved != Some(self.state)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// The nearest valid place at or before this one.
    pub fn place(&self, line: usize, at: usize) -> Pos {
        if line >= self.lines.len() {
            return self.bottom();
        }
        Pos { line, at: floor(self.line(line), at) }
    }

    fn bottom(&self) -> Pos {
        let line = self.lines.len() - 1;
        Pos { line, at: self.line(line).len() }
    }

    /// All of it, with the ends of lines as they were.
    pub fn text(&self) -> String {
        let mut out = String::with_capacity(self.bytes);
        let last = self.lines.len() - 1;
        for (i, l) in self.lines.iter().enumerate() {
            out.push_str(&l.text);
            if i < last {
                out.push_str(if l.crlf { "\r\n" } else { "\n" });
            }
        }
        out
    }

    /// What is selected, for the clipboard, with plain line ends.
    pub fn selected(&self) -> String {
        let Some((from, to)) = self.selection() else { return String::new() };
        let mut out = String::new();
        for line in from.line..=to.line {
            if let Some((part, beyond)) = self.selected_in(line) {
                out.push_str(&self.line(line)[part]);
                if beyond {
                    out.push('\n');
                }
            }
        }
        out
    }

    // Saving.

    /// The text to save. What is typed from here on is a step of its own.
    pub fn copy(&mut self) -> Snapshot {
        self.apart = true;
        Snapshot { text: self.text(), state: self.state }
    }

    /// This is on disk now. The text may have changed since the copy was taken.
    pub fn saved(&mut self, copy: &Snapshot) {
        self.saved = Some(copy.state);
    }

    // Moving.

    /// The cursor goes to a place, as given by [`Self::place`]; with `extend` the selection grows
    /// or shrinks to there.
    pub fn press(&mut self, to: Pos, extend: bool) {
        self.cursor = self.place(to.line, to.at);
        if !extend {
            self.anchor = self.cursor;
        }
        self.aim = None;
        self.apart = true;
    }

    /// The word, or the run of spaces or signs, at a place.
    pub fn select_word(&mut self, at: Pos) {
        let at = self.place(at.line, at.at);
        let text = self.line(at.line);
        let kind = text[at.at..].chars().next().or(text[..at.at].chars().next_back()).map(class);
        let same = |c: &char| Some(class(*c)) == kind;
        let from = at.at - text[..at.at].chars().rev().take_while(same).map(char::len_utf8).sum::<usize>();
        let to = at.at + text[at.at..].chars().take_while(same).map(char::len_utf8).sum::<usize>();
        let (from, to) = (floor(text, from), ceil(text, to));
        self.press(Pos { line: at.line, at: from }, false);
        self.press(Pos { line: at.line, at: to }, true);
    }

    fn go(&mut self, go: Go, extend: bool) {
        let from = match (self.selection(), go) {
            // The selection closes to that side.
            (Some((start, _)), Go::Left) if !extend => return self.press(start, false),
            (Some((_, end)), Go::Right) if !extend => return self.press(end, false),
            _ => self.cursor,
        };
        let by_lines = |n: isize| from.line.saturating_add_signed(n);
        let to = match go {
            Go::Left => self.left(from),
            Go::Right => self.right(from),
            Go::WordLeft => self.word_left(from),
            Go::WordRight => self.word_right(from),
            Go::Home => Pos { at: 0, ..from },
            Go::End => Pos { at: self.line(from.line).len(), ..from },
            Go::Top => Pos::default(),
            Go::Bottom => self.bottom(),
            Go::Up => return self.go_to_line(by_lines(-1), from.line == 0, extend),
            Go::Down => return self.go_to_line(by_lines(1), false, extend),
            Go::PageUp(n) => return self.go_to_line(from.line.saturating_sub(n.max(1)), from.line == 0, extend),
            Go::PageDown(n) => return self.go_to_line(from.line.saturating_add(n.max(1)), false, extend),
        };
        self.press(to, extend);
    }

    /// Up and down keep to the column they started in. Beyond the first or last line, they go to
    /// the start or end of the text.
    fn go_to_line(&mut self, line: usize, top: bool, extend: bool) {
        let last = self.lines.len() - 1;
        if top || (line > last && self.cursor.line == last) {
            return self.press(if top { Pos::default() } else { self.bottom() }, extend);
        }
        let line = line.min(last);
        let aim = self.aim.unwrap_or_else(|| {
            let text = self.line(self.cursor.line);
            let at = self.cursor.at;
            ((text.len() <= LONG_LINE).then(|| text[..at].graphemes(true).count()), at)
        });
        let text = self.line(line);
        let at = match aim {
            (Some(n), _) if text.len() <= LONG_LINE => text.grapheme_indices(true).nth(n).map_or(text.len(), |(i, _)| i),
            (_, bytes) => bytes,
        };
        self.press(Pos { line, at }, extend);
        self.aim = Some(aim);
    }

    fn left(&self, p: Pos) -> Pos {
        if p.at > 0 {
            Pos { at: before(self.line(p.line), p.at), ..p }
        } else if p.line > 0 {
            Pos { line: p.line - 1, at: self.line(p.line - 1).len() }
        } else {
            p
        }
    }

    fn right(&self, p: Pos) -> Pos {
        let text = self.line(p.line);
        if p.at < text.len() {
            Pos { at: after(text, p.at), ..p }
        } else if p.line + 1 < self.lines.len() {
            Pos { line: p.line + 1, at: 0 }
        } else {
            p
        }
    }

    /// To the start of this word or the one before.
    fn word_left(&self, p: Pos) -> Pos {
        if p.at == 0 {
            return self.left(p);
        }
        let text = self.line(p.line);
        let word = text[..p.at].trim_end();
        let kind = word.chars().next_back().map(class);
        let start = word.len() - word.chars().rev().take_while(|c| Some(class(*c)) == kind).map(char::len_utf8).sum::<usize>();
        Pos { at: floor(text, start), ..p }
    }

    /// To the end of this word or the next.
    fn word_right(&self, p: Pos) -> Pos {
        let text = self.line(p.line);
        if p.at == text.len() {
            return self.right(p);
        }
        let word = text[p.at..].trim_start();
        let kind = word.chars().next().map(class);
        let length: usize = word.chars().take_while(|c| Some(class(*c)) == kind).map(char::len_utf8).sum();
        Pos { at: ceil(text, text.len() - word.len() + length), ..p }
    }

    // Changing.

    /// False if nothing came of it: at the end of the text, or because it can only be read.
    pub fn key(&mut self, key: &Key) -> bool {
        match key {
            Key::Text(t) => self.insert(t, Kind::Typing),
            Key::Tab => self.insert("\t", Kind::Typing),
            Key::Enter => self.insert("\n", Kind::Single),
            Key::Backspace => self.erase(Self::left),
            Key::Delete => self.erase(Self::right),
            Key::BackspaceWord => self.erase(Self::word_left),
            Key::DeleteWord => self.erase(Self::word_right),
            Key::SelectAll => {
                self.press(Pos::default(), false);
                self.press(self.bottom(), true);
                true
            }
            Key::Go(go, extend) => {
                let old = (self.cursor, self.anchor);
                self.go(*go, *extend);
                old != (self.cursor, self.anchor)
            }
            Key::Undo => self.step_back(),
            Key::Redo => self.step_forward(),
        }
    }

    /// Text from elsewhere, in one step.
    pub fn paste(&mut self, text: &str) -> bool {
        self.insert(text, Kind::Single)
    }

    /// Dictation: goes in at the cursor or takes the place of the selection, in one step, with
    /// spaces to the words around it where they are needed.
    pub fn say(&mut self, said: &str) -> bool {
        let said = said.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
        let (Some(first), Some(last)) = (said.chars().next(), said.chars().next_back()) else { return false };
        let (from, to) = self.selection().unwrap_or((self.cursor, self.cursor));
        let left = &self.line(from.line)[..from.at];
        let mut ahead = left.chars().rev();
        let space_before = ahead.next().is_some_and(|c| {
            let opens = match c {
                '"' | '\'' => ahead.next().is_none_or(|c| c.is_whitespace() || opening(c)),
                c => opening(c),
            };
            !c.is_whitespace() && !opens && !closing(first) && !(unspaced(c) || unspaced(first))
        });
        let space_after = self.line(to.line)[to.at..].chars().next().is_some_and(|c| {
            (c.is_alphanumeric() || opening(c)) && !opening(last) && !(unspaced(c) || unspaced(last))
        });
        let spaced = format!("{}{said}{}", if space_before { " " } else { "" }, if space_after { " " } else { "" });
        self.insert(&spaced, Kind::Single)
    }

    fn insert(&mut self, text: &str, kind: Kind) -> bool {
        // However its lines end, they end like the others here.
        let plain = text.replace("\r\n", "\n").replace('\r', "\n");
        let clean = |l: &str| l.chars().filter(|c| *c == '\t' || !c.is_control()).collect::<String>();
        let mut piece: Piece = plain.split('\n').map(|l| (clean(l), self.crlf)).collect();
        if let Some(last) = piece.last_mut() {
            last.1 = false;
        }
        if size(&piece) == 0 {
            return false;
        }
        let (from, to) = self.selection().unwrap_or((self.cursor, self.cursor));
        self.replace(from, to, piece, kind)
    }

    fn erase(&mut self, to: fn(&Self, Pos) -> Pos) -> bool {
        match self.selection() {
            Some((from, to)) => self.replace(from, to, vec![Default::default()], Kind::Single),
            None => {
                let (a, b) = (self.cursor, to(self, self.cursor));
                a != b && self.replace(a.min(b), a.max(b), vec![Default::default()], Kind::Erasing)
            }
        }
    }

    fn replace(&mut self, from: Pos, to: Pos, piece: Piece, kind: Kind) -> bool {
        if self.view_only.is_some() || (size(&piece) > 0 && self.bytes + size(&piece) > LIMIT) {
            return false;
        }
        let before = (self.cursor, self.anchor);
        let end = end_of(from, &piece);
        let removed = self.splice(from, to, piece.clone());
        self.count += 1;
        let states = (self.state, self.count);
        self.state = self.count;
        self.redo.clear();
        self.record(Step { kind, at: from, removed, inserted: piece, before, states });
        self.set_cursor(end);
        self.apart = false;
        true
    }

    /// After a change, text may have joined with what follows into one character.
    fn set_cursor(&mut self, p: Pos) {
        self.cursor = Pos { at: ceil(self.line(p.line), p.at), ..p };
        self.anchor = self.cursor;
        self.aim = None;
    }

    /// Joins a run of typing or erasing: a word with the spaces after it is one step.
    fn record(&mut self, step: Step) {
        let last = self.undo.back_mut().filter(|l| !self.apart && l.kind == step.kind && l.states.1 == step.states.0);
        let grown = match (last, step.kind) {
            (Some(l), Kind::Typing) if size(&step.removed) == 0 && size(&l.inserted) < RUN && end_of(l.at, &l.inserted) == step.at => {
                let ended = l.inserted.last().is_some_and(|p| p.0.ends_with(char::is_whitespace));
                let begins = step.inserted.first().is_some_and(|p| !p.0.starts_with(char::is_whitespace));
                if ended && begins {
                    None
                } else {
                    let more = size(&step.inserted);
                    join(&mut l.inserted, step.inserted.clone());
                    Some((l, more))
                }
            }
            (Some(l), Kind::Erasing) if size(&l.removed) < RUN && l.at == step.at => {
                let more = size(&step.removed);
                join(&mut l.removed, step.removed.clone());
                Some((l, more))
            }
            (Some(l), Kind::Erasing) if size(&l.removed) < RUN && end_of(step.at, &step.removed) == l.at => {
                let more = size(&step.removed);
                let mut all = step.removed.clone();
                join(&mut all, std::mem::take(&mut l.removed));
                (l.removed, l.at) = (all, step.at);
                Some((l, more))
            }
            _ => None,
        };
        if let Some((l, more)) = grown {
            l.states.1 = step.states.1;
            self.undo_bytes += more;
        } else {
            self.undo_bytes += step.size();
            self.undo.push_back(step);
        }
        while self.undo_bytes > UNDO_BYTES && self.undo.len() > 1 {
            self.undo_bytes -= self.undo.pop_front().map_or(0, |s| s.size());
        }
    }

    fn step_back(&mut self) -> bool {
        let Some(s) = self.undo.pop_back() else { return false };
        self.undo_bytes -= s.size().min(self.undo_bytes);
        self.splice(s.at, end_of(s.at, &s.inserted), s.removed.clone());
        (self.cursor, self.anchor) = s.before;
        (self.state, self.aim, self.apart) = (s.states.0, None, true);
        self.redo.push(s);
        true
    }

    fn step_forward(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        self.splice(s.at, end_of(s.at, &s.removed), s.inserted.clone());
        self.set_cursor(end_of(s.at, &s.inserted));
        (self.state, self.apart) = (s.states.1, true);
        self.undo_bytes += s.size();
        self.undo.push_back(s);
        true
    }

    /// Puts a piece in the place of what is between two places, and returns that.
    fn splice(&mut self, from: Pos, to: Pos, mut piece: Piece) -> Piece {
        self.bytes += size(&piece);
        let mut stamp = || {
            self.count += 1;
            self.count
        };
        let removed = if from.line == to.line && piece.len() == 1 {
            let l = &mut self.lines[from.line];
            l.stamp = stamp();
            let old = l.text[from.at..to.at].to_string();
            l.text.replace_range(from.at..to.at, &piece[0].0);
            vec![(old, false)]
        } else {
            let last = &mut self.lines[to.line];
            let (tail, crlf) = (last.text.split_off(to.at), last.crlf);
            if let Some(end) = piece.last_mut() {
                end.0.push_str(&tail);
                end.1 = crlf;
            }
            let head = self.lines[from.line].text[..from.at].to_string();
            piece[0].0.insert_str(0, &head);
            let new: Vec<Line> = piece.into_iter().map(|(text, crlf)| Line { text, crlf, stamp: stamp() }).collect();
            let mut old: Piece = self.lines.splice(from.line..=to.line, new).map(|l| (l.text, l.crlf)).collect();
            old[0].0.drain(..from.at);
            if let Some(end) = old.last_mut() {
                end.1 = false;
            }
            old
        };
        self.bytes -= size(&removed);
        removed
    }
}

// Characters as the reader sees them. These look only at the neighbourhood of the place.

fn is_place(text: &str, at: usize) -> bool {
    text.is_char_boundary(at) && GraphemeCursor::new(at, text.len(), true).is_boundary(text, 0).unwrap_or(true)
}

fn before(text: &str, at: usize) -> usize {
    GraphemeCursor::new(at, text.len(), true).prev_boundary(text, 0).ok().flatten().unwrap_or(0)
}

fn after(text: &str, at: usize) -> usize {
    GraphemeCursor::new(at, text.len(), true).next_boundary(text, 0).ok().flatten().unwrap_or(text.len())
}

fn floor(text: &str, at: usize) -> usize {
    let at = text.floor_char_boundary(at);
    if is_place(text, at) { at } else { before(text, at) }
}

fn ceil(text: &str, at: usize) -> usize {
    let at = text.ceil_char_boundary(at);
    if is_place(text, at) { at } else { after(text, at) }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Sign,
}

fn class(c: char) -> Class {
    match c {
        c if c.is_whitespace() => Class::Space,
        // With the marks that combine with a letter.
        c if c.is_alphanumeric() || c == '_' || ('\u{300}'..='\u{36f}').contains(&c) => Class::Word,
        _ => Class::Sign,
    }
}

/// No space after it.
fn opening(c: char) -> bool {
    matches!(c, '(' | '[' | '{' | '<' | '“' | '‘' | '„' | '‚' | '«' | '¿' | '¡' | '/' | '\\' | '-' | '–' | '—' | '_' | '@' | '#' | '$' | '€' | '£' | '=')
}

/// No space before it.
fn closing(c: char) -> bool {
    matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '>' | '”' | '’' | '»' | '…' | '%' | '/')
}

/// Of a script that puts no spaces between words: Chinese, Japanese, Thai, Lao, Khmer, Burmese.
fn unspaced(c: char) -> bool {
    matches!(c as u32, 0x0e00..=0x0eff | 0x1000..=0x109f | 0x1780..=0x17ff | 0x3000..=0x30ff | 0x3400..=0x9fff | 0xf900..=0xfaff | 0xff00..=0xff60 | 0x20000..=0x3ffff)
}

#[cfg(test)]
mod tests;
