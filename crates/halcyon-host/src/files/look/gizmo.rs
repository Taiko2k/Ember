//! The face of a gizmo: its name, a row for each input with the node on the left edge, and its
//! buttons. While something it needs is missing: a question mark, the one node for that, and the
//! buttons that help. Also the sheet of the text gizmo.

use std::sync::Arc;

use halcyon_proto::display::{Border, Fill, Image, Primitive, Radii, Rect, Rgba, Shadow};
use glam::Vec2;

use super::super::gizmo::{Board, Gizmo, Goal, Takes};
use super::super::name::TextBox;
use super::super::object::{EM, NODE_DROP_EM, NODE_RADIUS_EM, Node};
use super::crop::CropFace;
use super::{board, AMBER, CYAN, DARK, Glow, Look, PALE, PX, RED, WHITE, disc, plate, vertical};

const WIDTH: f32 = 250.0;
const PAD: f32 = 14.0;
const HEAD: f32 = 42.0;
const ROW: f32 = 36.0;
const BUTTON: f32 = 28.0;
/// Two lines of what is needed.
const TEXT: f32 = 36.0;
/// Room for the three-dot button.
const DOTS: f32 = 22.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Its place among all inputs.
    pub input: usize,
    pub label: String,
    pub value: String,
    pub set: bool,
    pub glow: Glow,
    /// Lit red for a moment: it is missing.
    pub flash: bool,
    /// A click opens a list.
    pub chooses: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    pub label: String,
    pub icon: String,
    pub rows: Vec<Row>,
    /// Its node, and whether it leads somewhere.
    pub output: Option<(Glow, bool)>,
    pub buttons: Vec<(String, bool)>,
    /// Something is missing, and what.
    pub question: Option<String>,
    pub busy: Option<(Option<u8>, String)>,
    /// The crop gizmo.
    pub crop: Option<CropFace>,
    /// It is the control legend, and shows only this.
    pub legend: Option<Arc<crate::legend::Sheet>>,
    /// In place of its name and rows, with its picture.
    pub board: Option<(Board, Option<(String, (u32, u32))>)>,
    /// There is something to set, for one without a board.
    pub options: bool,
    pub lit: Option<usize>,
}

impl Face {
    /// `lit`: the button that a press would meet.
    pub fn new(g: &Gizmo, now: f64, glow: &dyn Fn(Node) -> Glow, lit: Option<usize>) -> Self {
        let row = |i: usize| {
            let input = &g.inputs[i];
            Row { input: i, label: input.design.label.clone(), value: input.short(), set: input.set(), glow: glow(Node::Input(i)), flash: now < input.flash, chooses: input.design.takes == Takes::Choice }
        };
        let crop = CropFace::new(g);
        let buttons: Vec<String> = match &g.needs {
            Some(n) => n.actions.iter().map(|a| a.label.clone()).collect(),
            None if crop.is_some() => CropFace::labels(g),
            None => g.run().into_iter().collect(),
        };
        Self {
            label: g.design.label.clone(),
            icon: g.design.icon.clone(),
            rows: g.shown().into_iter().map(row).collect(),
            output: (g.design.output && (g.needs.is_none() || crop.is_some())).then(|| (glow(Node::Output), g.goal != Goal::Middle)),
            buttons: buttons.into_iter().enumerate().map(|(i, b)| (b, lit == Some(i))).collect(),
            question: g.needs.as_ref().map(|n| n.text.clone()),
            busy: g.busy.clone(),
            crop,
            legend: (g.design.id == super::super::legend::LEGEND).then(|| g.legend.clone()),
            board: g.board.clone().filter(|_| g.needs.is_none()).map(|b| (b, g.picture.clone())),
            options: g.board.is_none() && g.crop.is_none() && !g.settings().is_empty(),
            lit,
        }
    }

    fn text(&self) -> f32 {
        if self.question.as_ref().is_some_and(|q| !q.is_empty()) { TEXT } else { 0.0 }
    }

    fn size(&self) -> Vec2 {
        if let Some(c) = &self.crop {
            return c.sheet_px();
        }
        if self.legend.is_some() {
            return super::legend::SIZE;
        }
        if self.board.is_some() {
            return board::SIZE;
        }
        Vec2::new(WIDTH, HEAD + self.text() + self.rows.len() as f32 * ROW + self.buttons.len() as f32 * (BUTTON + 6.0) + PAD + 4.0)
    }

    pub fn sheet(&self) -> Vec2 {
        self.size() / PX
    }

    fn row(&self, i: usize) -> Rect {
        Rect::new(0.0, HEAD + self.text() + i as f32 * ROW, WIDTH, ROW)
    }

    /// The height of an input's node, px.
    fn port(&self, k: usize) -> f32 {
        if self.board.is_some() { board::port(k, self.rows.len()) } else if self.crop.is_some() { self.size().y * 0.5 } else { self.row(k).y + ROW * 0.5 }
    }

    fn button(&self, i: usize) -> Rect {
        let y = self.row(self.rows.len()).y + 6.0 + i as f32 * (BUTTON + 6.0);
        Rect::new(PAD, y, WIDTH - PAD - DOTS, BUTTON)
    }

    /// Px from the upper left corner to m from the centre.
    fn at(&self, x: f32, y: f32) -> Vec2 {
        let p = Vec2::new(x, y) - self.size() * 0.5;
        Vec2::new(p.x, -p.y) / PX * EM
    }

    /// Its nodes, from the centre, m.
    pub fn ports(&self) -> Vec<(Node, Vec2)> {
        let rows = self.rows.iter().enumerate().map(|(k, r)| (Node::Input(r.input), self.at(0.0, self.port(k))));
        let out = self.output.map(|_| (Node::Output, self.at(self.size().x * 0.5, self.size().y + NODE_DROP_EM * PX)));
        rows.chain(out).collect()
    }

    /// The three dots: beyond the right edge and above the lower one, em.
    pub fn dots(&self) -> Option<Vec2> {
        self.crop.as_ref().map(|_| super::crop::DOTS)
    }

    /// Where its settings button is, like in [`super::super::object::Body::settings`].
    pub fn settings_up(&self) -> Option<f32> {
        if let Some(c) = &self.crop {
            return c.loaded().then_some(super::crop::SETTINGS_UP);
        }
        (self.options || self.board.as_ref().is_some_and(|(b, _)| !b.settings.is_empty())).then_some(board::SETTINGS_UP)
    }

    /// The panels that float beside it: they are at the depth of its front sheet, on which they are
    /// drawn, and move and turn with it, so that they need no panels of their own. Each with the
    /// button that it is. The first one that has a point is meant. `all`: also what is hidden now.
    fn asides(&self, all: bool) -> Vec<(Rect, Option<usize>)> {
        self.crop.as_ref().map_or_else(Vec::new, |c| c.asides(all))
    }

    /// The lower left and the upper right corner of all of them, from its centre, m.
    pub fn around(&self) -> Option<(Vec2, Vec2)> {
        let corners = self.asides(true).into_iter().map(|(r, _)| (self.at(r.x, r.bottom()), self.at(r.right(), r.y)));
        corners.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
    }

    /// Which of them a point is on, and its button.
    pub fn aside_at(&self, at: Vec2) -> Option<Option<usize>> {
        let p = Vec2::new(at.x, -at.y) / EM * PX + self.size() * 0.5;
        self.asides(false).into_iter().find(|(r, _)| p.x >= r.x && p.x < r.right() && p.y >= r.y && p.y < r.bottom()).map(|a| a.1)
    }

    pub fn button_at(&self, at: Vec2) -> Option<usize> {
        if self.crop.is_some() {
            return None;
        }
        let p = Vec2::new(at.x, -at.y) / EM * PX + self.size() * 0.5;
        if self.board.is_some() {
            return board::button_at(p);
        }
        (0..self.buttons.len()).find(|&i| {
            let r = self.button(i);
            p.x >= r.x && p.x < r.right() && p.y >= r.y && p.y < r.bottom()
        })
    }

    pub fn button_center(&self, i: usize) -> Option<Vec2> {
        if self.board.is_some() {
            return board::button(i).map(|r| self.at(r.x + r.w * 0.5, r.y + r.h * 0.5));
        }
        if self.crop.is_some() {
            return self.asides(true).into_iter().find(|a| a.1 == Some(i)).map(|(r, _)| self.at(r.x + r.w * 0.5, r.y + r.h * 0.5));
        }
        let r = self.button(i);
        (i < self.buttons.len()).then(|| self.at(r.x + r.w * 0.5, r.y + r.h * 0.5))
    }
}

impl Look {
    pub(super) fn face(&mut self, f: &Face, origin: Vec2, out: &mut Vec<Primitive>) {
        if let Some(sheet) = &f.legend {
            return self.legend(sheet, origin, out);
        }
        let size = f.size();
        if let Some((b, picture)) = &f.board {
            self.board(b, picture.as_ref(), f.buttons.first().map_or("", |b| &b.0), f.lit == Some(0), origin, out);
            return self.ports(f, origin, out);
        }
        let sheet = Rect::new(origin.x, origin.y, size.x, size.y);
        out.push(plate(sheet, vertical(&[(0.0, Rgba::new(30, 36, 46, 245)), (1.0, Rgba::new(14, 17, 24, 250))]), 1.0, CYAN.with_alpha(0.45)));
        let (x, y) = (origin.x + PAD, origin.y);
        if f.question.is_some() {
            out.push(disc(x + 11.0, y + 21.0, 12.0, DARK, Some(Border { width: 1.8, color: CYAN }), None));
            self.centered("?", 16.0, 700, CYAN, x, y + 10.0, 22.0, out);
        } else {
            out.push(Primitive::Image(Image { id: f.icon.clone(), rect: Rect::new(x, y + 9.0, 24.0, 24.0), tint: Some(CYAN) }));
        }
        let room = WIDTH - 2.0 * PAD - 32.0;
        let busy = f.busy.as_ref();
        self.text(&f.label, 15.0, 700, WHITE, x + 32.0, y + if busy.is_some() { 5.0 } else { 11.0 }, room, out);
        if let Some(busy) = busy {
            self.busy_line(busy, x + 32.0, y, room, out);
        }
        if let Some(q) = f.question.as_ref().filter(|q| !q.is_empty()) {
            for (i, line) in self.wrap(q, 11.0, WIDTH - 2.0 * PAD, 2).iter().enumerate() {
                self.text(line, 11.0, 500, PALE, x, y + HEAD + i as f32 * 14.0, WIDTH - 2.0 * PAD + 1.0, out);
            }
        }
        for (i, (label, lit)) in f.buttons.iter().enumerate() {
            let b = f.button(i);
            let b = Rect::new(origin.x + b.x, origin.y + b.y, b.w, b.h);
            let (fill, edge) = if *lit { (AMBER.with_alpha(0.26), AMBER) } else { (WHITE.with_alpha(0.08), WHITE.with_alpha(0.38)) };
            out.push(Primitive::Rect { rect: b, radii: Radii::all(8.0), fill: Fill::Solid(fill), border: Some(Border { width: if *lit { 1.6 } else { 1.0 }, color: edge }), shadow: None });
            self.centered(label, 13.0, 700, WHITE, b.x, b.y + 5.5, b.w, out);
        }
        self.inputs(f, origin, out);
    }

    /// What it is doing, below its name.
    pub(super) fn busy_line(&mut self, (percent, text): &(Option<u8>, String), x: f32, y: f32, room: f32, out: &mut Vec<Primitive>) {
        self.text(text, 10.5, 500, PALE, x, y + 23.0, room, out);
        let bar = Rect::new(x, y + 38.0, room, 3.0);
        out.push(Primitive::Rect { rect: bar, radii: Radii::all(1.5), fill: Fill::Solid(WHITE.with_alpha(0.14)), border: None, shadow: None });
        // Not known: a short piece in the middle.
        let (from, long) = percent.map_or((0.4, 0.2), |p| (0.0, f32::from(p.min(100)) / 100.0));
        out.push(Primitive::Rect { rect: Rect::new(bar.x + bar.w * from, bar.y, (bar.w * long).max(3.0), 3.0), radii: Radii::all(1.5), fill: Fill::Solid(CYAN), border: None, shadow: None });
    }

    /// The inputs, and the nodes.
    fn inputs(&mut self, f: &Face, origin: Vec2, out: &mut Vec<Primitive>) {
        for (k, r) in f.rows.iter().enumerate() {
            let at = f.row(k);
            let (ry, room) = (origin.y + at.y + (at.h - ROW) * 0.5, at.w - PAD - 24.0);
            let dim = if r.glow == Glow::Dim { 0.4 } else { 1.0 };
            let tx = origin.x + 24.0;
            if r.set {
                self.text(&r.label, 10.5, 600, CYAN.with_alpha(dim), tx, ry + 3.0, room, out);
                self.text(&r.value, 13.0, 600, WHITE.with_alpha(dim), tx, ry + 15.0, room, out);
            } else {
                self.text(&r.label, 13.5, 600, if r.flash { RED } else { PALE.with_alpha(dim) }, tx, ry + 9.0, room, out);
            }
            if r.chooses {
                out.push(Primitive::Image(Image { id: "file:more".into(), rect: Rect::new(origin.x + at.w - PAD - 14.0, ry + 11.0, 14.0, 14.0), tint: Some(PALE.with_alpha(dim)) }));
            }
            port(origin.x, ry + ROW * 0.5, r.glow, r.set, r.flash, true, out);
        }
        self.output(f, f.size(), origin, out);
    }

    /// Only the nodes.
    pub(super) fn ports(&mut self, f: &Face, origin: Vec2, out: &mut Vec<Primitive>) {
        for (k, r) in f.rows.iter().enumerate() {
            port(origin.x, origin.y + f.port(k), r.glow, r.set, r.flash, true, out);
        }
        self.output(f, f.size(), origin, out);
    }

    fn output(&mut self, f: &Face, size: Vec2, origin: Vec2, out: &mut Vec<Primitive>) {
        if let Some((glow, set)) = f.output {
            let (cx, bottom) = (origin.x + size.x * 0.5, origin.y + size.y);
            let cy = bottom + NODE_DROP_EM * PX;
            out.push(Primitive::Line { from: [cx, bottom], to: [cx, cy - NODE_RADIUS_EM * PX], width: 1.4, color: Rgba::new(223, 230, 240, 170) });
            port(cx, cy, glow, set, false, false, out);
        }
    }

    /// The lines of a text in `room`, and the line that ends with byte `at` or has it in it.
    fn wrap_at(&mut self, text: &str, size: f32, room: f32, at: usize) -> (Vec<String>, usize) {
        let gap = self.width("a a", size, 500) - self.width("aa", size, 500);
        let (mut out, mut line, mut used, mut place, mut read) = (Vec::new(), String::new(), 0.0, 0, 0);
        for (p, part) in text.split('\n').enumerate() {
            if p > 0 {
                out.push(std::mem::take(&mut line));
                (used, read) = (0.0, read + 1);
            }
            for word in part.split_inclusive(' ') {
                // By words, which come again and are kept, so that a long text costs little.
                let wide = self.width(word.trim_end(), size, 500);
                if !line.is_empty() && used + wide > room {
                    out.push(std::mem::take(&mut line));
                    used = 0.0;
                }
                line.push_str(word);
                used += wide + gap;
                if read < at {
                    place = out.len();
                }
                read += word.len();
            }
            if read < at || part.is_empty() && read <= at {
                place = out.len();
            }
        }
        out.push(line);
        (out, place)
    }

    /// At most `lines` lines; what is too long ends in dots.
    pub(super) fn wrap(&mut self, text: &str, size: f32, room: f32, lines: usize) -> Vec<String> {
        let mut out = self.wrap_at(text, size, room, 0).0;
        if out.len() > lines {
            out.truncate(lines);
            // There may be room for none.
            if let Some(last) = out.last_mut() {
                last.push('…');
            }
        }
        out
    }

    /// What is written on a text gizmo: the part around the cursor.
    pub(super) fn sheet_of_text(&mut self, text: &TextBox, open: bool, sheet: Rect, out: &mut Vec<Primitive>) {
        const SIZE: f32 = 12.0;
        const LINE: f32 = 15.5;
        /// So much before and after the cursor is looked at, characters.
        const NEAR: usize = 900;
        let room = sheet.w - 24.0;
        if text.before.is_empty() && text.after.is_empty() && !open {
            return self.centered("Type or say something", SIZE, 500, PALE, sheet.x + 12.0, sheet.y + sheet.h * 0.4, room, out);
        }
        let from = text.before.char_indices().rev().nth(NEAR).map_or(0, |c| c.0);
        let to = text.after.char_indices().nth(NEAR).map_or(text.after.len(), |c| c.0);
        let before = &text.before[from..];
        let all = format!("{before}{}{}", if open { "|" } else { "" }, &text.after[..to]);
        let (lines, at) = self.wrap_at(&all, SIZE, room, before.len() + 1);
        // The mark is above, the caption below.
        let top = 29.0;
        let fit = ((sheet.h - top - 36.0) / LINE) as usize;
        let first = if open { (at + 1).saturating_sub(fit) } else { 0 };
        for (i, line) in lines.iter().skip(first).take(fit).enumerate() {
            self.text(line, SIZE, 500, WHITE, sheet.x + 12.0, sheet.y + top + i as f32 * LINE, room + 4.0, out);
        }
    }
}

/// A cyan ring; filled while something is connected. Its arrow points in or out.
pub(super) fn port(x: f32, y: f32, glow: Glow, set: bool, flash: bool, input: bool, out: &mut Vec<Primitive>) {
    let color = if flash { RED } else { CYAN };
    let color = if glow == Glow::Dim { color.with_alpha(0.3) } else { color };
    let (lit, r) = (glow == Glow::Lit || flash, NODE_RADIUS_EM * PX);
    let shadow = Shadow { offset: [0.0, 0.0], blur: if lit { 9.0 } else { 4.0 }, spread: 1.0, color: color.with_alpha(match glow { _ if lit => 0.85, Glow::Dim => 0.0, _ => 0.4 }) };
    out.push(disc(x, y, if lit { r * 1.3 } else { r }, if set || lit { color } else { DARK }, Some(Border { width: 2.2, color }), Some(shadow)));
    let icon = Rect::new(if input { x - r - 20.0 } else { x - 8.0 }, if input { y - 8.0 } else { y + r + 7.0 }, 16.0, 16.0);
    out.push(disc(icon.x + 8.0, icon.y + 8.0, 11.0, DARK.with_alpha(0.7), None, None));
    out.push(Primitive::Image(Image { id: if input { "file:into" } else { "file:out" }.into(), rect: icon, tint: Some(if glow == Glow::Dim { color } else if lit { color } else { PALE }) }));
}
