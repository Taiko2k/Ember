//! The face of a gizmo that has more to say than its inputs: a picture with its name and facts, what
//! will come of it, and one large button. What can be set is in a list beside it ([`super::menu`]).
//! And the stack above it: a bar for each thing it works on. The stack is a panel of its own and
//! grows upwards, so that the gizmo stays where it is, and only the bars are drawn again as they fill.
//!
//! Colours blend in linear light here: a thin white is far brighter than in a drawing program, and a
//! shade weaker.

use halcyon_proto::display::{Border, DisplayList, Fill, Image, Primitive, Radii, Rect, Rgba};
use glam::Vec2;

use super::super::gizmo::{Bar, Board, Doing};
use super::super::object::EM;
use super::super::printer::Flag;
use super::super::shown;
use super::{AMBER, CYAN, DARK, Look, PALE, PX, RADIUS, RED, WHITE, disc, plate, vertical};

pub(super) const SIZE: Vec2 = Vec2::new(300.0, 285.0);
/// Height of the picture, and the shapes that cover it; others show whole.
const PICTURE: f32 = 169.0;
const COVERS: [f32; 2] = [1.6, 1.95];
/// The shade below the name starts here.
const SHADE: f32 = 95.0;
/// Left of the name and of what is below the picture.
const NAME_X: f32 = 18.0;
const PAD: f32 = 20.0;
const RUN: Rect = Rect { x: PAD, y: 229.0, w: 260.0, h: 38.0 };
/// The settings button above the lower edge, em.
pub(super) const SETTINGS_UP: f32 = 7.7;
const FACTS: Rgba = Rgba::new(228, 233, 240, 255);

/// So many bars show; the others are only counted.
const BARS: usize = 4;
const BAR: f32 = 38.0;
const BAR_GAP: f32 = 6.0;
const MORE: f32 = 20.0;
/// Why something failed: so many letters are sure to fit in a line, and the most lines.
const WHY_CHARS: usize = 42;
const WHY_LINES: usize = 9;
const WHY_LINE: f32 = 13.0;
/// Between the gizmo and the lowest bar.
const ABOVE: f32 = 18.0;
const CAPTION_LINE: f32 = 15.0;
/// So many letters are sure to fit in a line of a caption.
const CAPTION_CHARS: usize = 42;

/// The height of the `k`th of `n` input nodes: beside the picture.
pub(super) fn port(k: usize, n: usize) -> f32 {
    PICTURE * (k + 1) as f32 / (n + 1) as f32
}

/// Its one button.
pub(super) fn button(i: usize) -> Option<Rect> {
    (i == 0).then_some(RUN)
}

pub(super) fn button_at(at: Vec2) -> Option<usize> {
    (at.x >= RUN.x && at.x < RUN.right() && at.y >= RUN.y && at.y < RUN.bottom()).then_some(0)
}

pub(super) fn rounded(rect: Rect, r: f32, fill: Rgba, border: Option<(f32, Rgba)>) -> Primitive {
    Primitive::Rect { rect, radii: Radii::all(r), fill: Fill::Solid(fill), border: border.map(|(width, color)| Border { width, color }), shadow: None }
}

/// The bars above a gizmo.
#[derive(Clone, Debug, PartialEq)]
pub struct Stack {
    shown: Vec<Bar>,
    more: usize,
    /// The one whose button a press would meet.
    lit: Option<u64>,
    /// In place of bars: what the thing below was made from, and how many lines that gets.
    caption: Option<(String, usize)>,
}

impl Stack {
    pub fn new(bars: &[Bar], lit: Option<u64>) -> Option<Self> {
        (!bars.is_empty()).then(|| Self { shown: bars.iter().take(BARS).cloned().collect(), more: bars.len().saturating_sub(BARS), lit, caption: None })
    }

    /// Words above something. `all`: with room for more of them.
    pub fn caption(text: &str, all: bool) -> Self {
        let lines = text.lines().map(|l| l.chars().count().div_ceil(CAPTION_CHARS).max(1)).sum::<usize>();
        Self { shown: Vec::new(), more: 0, lit: None, caption: Some((text.to_owned(), lines.clamp(1, if all { 8 } else { 2 }))) }
    }

    /// The lines of why something failed.
    fn why(b: &Bar) -> Vec<String> {
        if b.doing == Doing::Failed { shown::by_letters(&b.detail, WHY_CHARS, WHY_LINES) } else { Vec::new() }
    }

    fn height(b: &Bar) -> f32 {
        BAR + Self::why(b).len().saturating_sub(1) as f32 * WHY_LINE
    }

    fn size(&self) -> Vec2 {
        if let Some((_, lines)) = &self.caption {
            return Vec2::new(SIZE.x, *lines as f32 * CAPTION_LINE + 13.0);
        }
        let more = if self.more > 0 { MORE + BAR_GAP } else { 0.0 };
        Vec2::new(SIZE.x, self.shown.iter().map(|b| Self::height(b) + BAR_GAP).sum::<f32>() - BAR_GAP + more)
    }

    pub fn half_m(&self) -> Vec2 {
        self.size() / PX * EM * 0.5
    }

    /// Its centre above that of a gizmo of this size.
    pub fn center(&self, gizmo: Vec2) -> Vec2 {
        Vec2::new(0.0, gizmo.y + ABOVE / PX * EM + self.half_m().y)
    }

    /// How far its centre is above that of the first bar, m.
    pub fn above_first(&self) -> f32 {
        self.half_m().y - self.shown.first().map_or(BAR, Self::height) * 0.5 / PX * EM
    }

    fn bar(&self, i: usize) -> Rect {
        let below: f32 = self.shown[..i].iter().map(|b| Self::height(b) + BAR_GAP).sum();
        let h = Self::height(&self.shown[i]);
        Rect::new(0.0, self.size().y - below - h, SIZE.x, h)
    }

    /// What a point meets, given from the centre in m, y up: a bar, and whether it is its button.
    pub fn at(&self, at: Vec2) -> Option<(u64, bool)> {
        let p = Vec2::new(at.x, -at.y) / EM * PX + self.size() * 0.5;
        let i = (0..self.shown.len()).find(|i| p.y >= self.bar(*i).y && p.y < self.bar(*i).bottom())?;
        Some((self.shown[i].id, p.x >= SIZE.x - BAR - 4.0))
    }

    /// The middle of the button of the `i`th bar, like the point of [`Self::at`].
    pub fn button(&self, i: usize) -> Option<Vec2> {
        let r = (i < self.shown.len()).then(|| self.bar(i))?;
        let p = Vec2::new(r.right() - 21.0, r.y + r.h * 0.5) - self.size() * 0.5;
        Some(Vec2::new(p.x, -p.y) / PX * EM)
    }
}

impl Look {
    /// A line whose letters stand on `y`; its width.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn on_line(&mut self, text: &str, size: f32, weight: u16, color: Rgba, x: f32, y: f32, room: f32, out: &mut Vec<Primitive>) -> f32 {
        // Where that is in a line of the font.
        self.text(text, size, weight, color, x, y - 1.014 * size, room, out)
    }

    /// A little smaller, if the text needs that to fit.
    fn size_for(&mut self, text: &str, size: f32, weight: u16, room: f32) -> f32 {
        let used = self.width(text, size, weight);
        // In steps, as each size is laid out anew.
        if used <= room { size } else { ((size * room / used * 4.0).floor() / 4.0).max(size * 0.82) }
    }

    /// All but the nodes.
    pub(super) fn board(&mut self, b: &Board, picture: Option<&(String, (u32, u32))>, run: &str, lit: bool, origin: Vec2, out: &mut Vec<Primitive>) {
        let moved = |r: Rect| Rect::new(origin.x + r.x, origin.y + r.y, r.w, r.h);
        let (x, y) = (origin.x, origin.y);
        let sheet = moved(Rect::new(0.0, 0.0, SIZE.x, SIZE.y));
        let rim = CYAN.with_alpha(0.2);
        out.push(plate(sheet, vertical(&[(0.0, Rgba::new(30, 36, 46, 255)), (1.0, Rgba::new(14, 17, 24, 255))]), 1.0, rim));

        let frame = moved(Rect::new(0.0, 0.0, SIZE.x, PICTURE));
        let upper = Radii([RADIUS * PX, RADIUS * PX, 0.0, 0.0]);
        out.push(Primitive::PushClip { rect: frame, radii: upper });
        let middle = x + SIZE.x * 0.5;
        if b.empty {
            out.push(rounded(frame, 0.0, DARK.with_alpha(0.55), None));
            out.push(Primitive::Image(Image { id: "file:video-large".into(), rect: Rect::new(middle - 29.0, y + 33.5, 58.0, 58.0), tint: Some(CYAN.with_alpha(0.4)) }));
        } else {
            out.push(rounded(frame, 0.0, DARK.with_alpha(0.7), None));
            if let Some((id, (w, h))) = picture {
                let (w, h) = (*w as f32, (*h).max(1) as f32);
                let covers = (COVERS[0]..=COVERS[1]).contains(&(w / h));
                let scale = if covers { (frame.w / w).max(frame.h / h) } else { (frame.w / w).min(frame.h / h) };
                // The renderer fits it into the middle of a square.
                let long = w.max(h) * scale;
                out.push(Primitive::Image(Image { id: id.clone(), rect: Rect::new(middle - long * 0.5, y + (PICTURE - long) * 0.5, long, long), tint: None }));
            }
            let shade = moved(Rect::new(0.0, SHADE, SIZE.x, PICTURE - SHADE));
            out.push(Primitive::Rect { rect: shade, radii: Radii::default(), fill: vertical(&[(0.0, DARK.with_alpha(0.0)), (0.55, DARK.with_alpha(0.88)), (1.0, DARK.with_alpha(0.99))]), border: None, shadow: None });
            if picture.is_some() {
                out.push(disc(middle, y + 70.5, 17.0, DARK.with_alpha(0.86), None, None));
                out.push(Primitive::Image(Image { id: "file:play".into(), rect: Rect::new(middle - 8.0, y + 61.5, 18.0, 18.0), tint: Some(WHITE) }));
            }
        }
        out.push(Primitive::PopClip);
        out.push(Primitive::Line { from: [x + 1.0, y + PICTURE], to: [x + SIZE.x - 1.0, y + PICTURE], width: 1.0, color: CYAN.with_alpha(0.1) });
        // The picture is over it.
        out.push(plate(sheet, Fill::None, 1.0, rim));

        let room = SIZE.x - 2.0 * NAME_X;
        if b.empty {
            for (text, size, weight, color, line) in [(&b.title, 14.5, 700, WHITE, 116.5), (&b.facts, 11.5, 500, PALE, 134.5)] {
                let used = self.width(text, size, weight).min(room);
                self.on_line(text, size, weight, color, middle - used * 0.5, y + line, room + 1.0, out);
            }
        } else {
            self.on_line(&b.title, 14.5, 700, WHITE, x + NAME_X, y + 141.0, room, out);
            let size = self.size_for(&b.facts, 11.5, 500, room);
            self.on_line(&b.facts, size, 500, FACTS, x + NAME_X, y + 157.5, room, out);
        }

        // Down to the settings button.
        let (left, end) = (x + PAD, x + 272.0);
        if b.problem {
            for (i, l) in self.wrap(&b.outcome, 12.0, end - left - 6.0, 2).iter().enumerate() {
                self.on_line(l, 12.0, 700, RED, left, y + 196.0 + 16.0 * i as f32, end - left, out);
            }
        } else {
            let large = self.width(&b.size, 12.0, 500);
            let room = end - left - if large > 0.0 { large + 10.0 } else { 0.0 };
            let size = self.size_for(&b.outcome, 14.0, 700, room);
            self.on_line(&b.outcome, size, 700, if b.ready { CYAN } else { PALE }, left, y + 196.0, room, out);
            self.on_line(&b.size, 12.0, 500, PALE, end - large, y + 196.0, large + 1.0, out);
            let (words, color) = match &b.notes[..] {
                [] => (b.words.clone(), if b.ready { WHITE } else { PALE }),
                [one] => (one.clone(), AMBER),
                [first, more @ ..] => (format!("{first}  +{}", more.len()), AMBER),
            };
            let size = self.size_for(&words, 12.0, 500, 244.0);
            self.on_line(&words, size, 500, color, left, y + 214.0, 244.0, out);
        }

        let r = moved(RUN);
        let (fill, edge, ink) = match (lit, b.ready) {
            (true, true) => (AMBER, AMBER, DARK),
            (true, false) => (AMBER.with_alpha(0.1), AMBER, WHITE),
            (false, true) => (CYAN, CYAN, DARK),
            (false, false) => (WHITE.with_alpha(0.012), WHITE.with_alpha(0.08), PALE.with_alpha(0.33)),
        };
        out.push(rounded(r, 10.0, fill, Some((1.0, edge))));
        let used = self.width(run, 15.5, 700).min(r.w - 16.0);
        self.on_line(run, 15.5, 700, ink, r.x + (r.w - used) * 0.5, r.y + r.h * 0.5 + 0.364 * 15.5, r.w - 15.0, out);
    }

    /// The flag of a printer, half as large as this, m.
    pub fn flag(&mut self, flag: Flag, half: Vec2) -> DisplayList {
        // The number is as large as in the queue below it would be, twice.
        let size = Vec2::new(66.0, 66.0 * half.y / half.x);
        let mut list = DisplayList::new([size.x, size.y], 3.0);
        let (text, tone) = match flag {
            Flag::Asks => ("?".to_owned(), AMBER),
            Flag::Failed => ("!".to_owned(), RED),
            Flag::Queue(0) => ("0".to_owned(), PALE.with_alpha(0.45)),
            Flag::Queue(n @ 1..100) => (n.to_string(), CYAN),
            Flag::Queue(_) => ("99+".to_owned(), CYAN),
        };
        list.prims.push(rounded(Rect::new(0.0, 0.0, size.x, size.y), 9.0, Rgba::new(10, 13, 19, 255), None));
        self.centered(&text, 30.0, 700, tone, 0.0, size.y * 0.5 - 18.5, size.x, &mut list.prims);
        list.font_table_hash = Some(self.fonts.table_info().hash);
        list
    }

    pub fn stack(&mut self, s: &Stack) -> DisplayList {
        let size = s.size();
        let mut list = DisplayList::new([size.x, size.y], 2.0);
        let out = &mut list.prims;
        if let Some((text, lines)) = &s.caption {
            out.push(rounded(Rect::new(1.0, 1.0, size.x - 2.0, size.y - 2.0), 9.0, Rgba::new(18, 22, 30, 255), Some((1.0, CYAN.with_alpha(0.2)))));
            for (i, line) in self.wrap(text, 11.5, size.x - 24.0, *lines).iter().enumerate() {
                self.text(line, 11.5, 500, WHITE, 12.0, 5.5 + i as f32 * CAPTION_LINE, size.x - 23.0, out);
            }
        }
        for (i, b) in s.shown.iter().enumerate() {
            let r = s.bar(i);
            // A border is drawn on the edge.
            let r = Rect::new(r.x + 1.0, r.y + 1.0, r.w - 2.0, r.h - 2.0);
            let (tone, ink) = match b.doing {
                Doing::Running(_) => (CYAN, 1.0),
                Doing::Failed => (RED, 1.0),
                Doing::Waiting => (PALE, 0.5),
            };
            out.push(rounded(r, 10.0, Rgba::new(18, 22, 30, 255), None));
            if let Doing::Running(Some(percent)) = b.doing {
                out.push(Primitive::PushClip { rect: r, radii: Radii::all(10.0) });
                let done = Rect::new(r.x, r.y, r.w * f32::from(percent.min(100)) / 100.0, r.h);
                out.push(rounded(done, 0.0, CYAN.with_alpha(0.1), None));
                out.push(rounded(Rect::new(done.x, done.bottom() - 3.0, done.w, 3.0), 0.0, CYAN, None));
                out.push(Primitive::PopClip);
            }
            out.push(rounded(r, 10.0, Rgba::TRANSPARENT, Some((1.2, tone.with_alpha(if ink < 1.0 { 0.1 } else { 0.55 })))));
            let end = size.x - 46.0;
            let used = self.width(&b.status, 11.5, 600);
            let (x, y) = (r.x + 12.0, r.y - 1.0);
            self.on_line(&b.status, 11.5, 600, WHITE.with_alpha(ink), end - used, y + 19.0 + 0.364 * 11.5, used + 1.0, out);
            let room = end - used - if used > 0.0 { 10.0 } else { 0.0 } - x;
            self.on_line(&b.label, 12.5, 700, WHITE.with_alpha(ink), x, y + 16.0, room, out);
            if b.doing == Doing::Failed {
                for (k, line) in Stack::why(b).iter().enumerate() {
                    self.on_line(line, 10.5, 500, RED, x, y + 29.5 + k as f32 * WHY_LINE, end - x + 2.0, out);
                }
            } else {
                self.on_line(&b.detail, 10.5, 500, PALE.with_alpha(ink), x, y + 29.5, room, out);
            }
            let (x, y, lit) = (size.x - 21.0, r.y + r.h * 0.5, s.lit == Some(b.id));
            out.push(rounded(Rect::new(x - 12.0, y - 12.0, 24.0, 24.0), 12.0, if lit { AMBER } else { WHITE.with_alpha(0.03) }, Some((1.2, if lit { AMBER } else { WHITE.with_alpha(0.18) }))));
            for side in [-4.3, 4.3] {
                out.push(Primitive::Line { from: [x - 4.3, y - side], to: [x + 4.3, y + side], width: 1.8, color: if lit { DARK } else { WHITE } });
            }
        }
        if s.more > 0 {
            let r = Rect::new(size.x * 0.5 - 42.0, 1.0, 84.0, MORE - 1.0);
            out.push(rounded(r, 9.0, Rgba::new(18, 22, 30, 255), Some((1.0, PALE.with_alpha(0.25)))));
            self.centered(&format!("+{} more", s.more), 11.0, 600, PALE, r.x, r.y + 2.0, r.w, out);
        }
        list.font_table_hash = Some(self.fonts.table_info().hash);
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(list: &DisplayList) -> Vec<(f32, f32, f32)> {
        list.prims.iter().filter_map(|p| if let Primitive::Text(r) = p { Some((r.origin[0], r.origin[0] + r.glyphs.last().map_or(0.0, |g| g.x), r.origin[1])) } else { None }).collect()
    }

    /// The longest that can come up must not reach the buttons on the edge or each other.
    #[test]
    fn everything_on_the_face_has_its_place() {
        let mut look = Look::new();
        let long = Board {
            title: "a name that is far too long to stand on a picture of this width.mov".into(),
            facts: "4096 × 2160  ·  11:02:03  ·  HEVC HDR  ·  126.9 GB".into(),
            outcome: "4096 × 2160 WebM VP9".into(),
            size: "at most 126.9 MB".into(),
            words: "High quality  ·  Medium smoothness".into(),
            notes: vec!["Only the main of 12 sound tracks".into(), "Subtitles are left out".into()],
            ready: true,
            ..Board::default()
        };
        let bad = Board { problem: true, ready: false, outcome: "This video has something in it that takes far more than two lines to say, and then more".into(), ..long.clone() };
        let empty = Board { empty: true, title: "Give it a video".into(), facts: "Drop one here, or draw a line to its node".into(), ..Board::default() };
        for (b, picture) in [(&long, Some((640, 360))), (&long, Some((360, 640))), (&bad, None), (&empty, None)] {
            let mut list = DisplayList::new([SIZE.x, SIZE.y], 2.0);
            look.board(b, picture.map(|p| ("cover:1".to_owned(), p)).as_ref(), "Add to queue", false, Vec2::ZERO, &mut list.prims);
            list.font_table_hash = Some(look.fonts.table_info().hash);
            crate::panels::module_panels::validate(&list, look.fonts.table_info().hash).unwrap();
            let texts = text_of(&list);
            assert!(texts.iter().all(|(from, to, _)| *from >= NAME_X && *to < 283.0), "{texts:?}");
            // In one line, one ends before the next begins.
            assert!(texts.iter().all(|a| texts.iter().all(|c| a.2 != c.2 || a.0 >= c.0 || a.1 < c.0)), "{texts:?}");
        }
        assert_eq!(button_at(Vec2::new(RUN.x + 1.0, RUN.y + 1.0)), Some(0));
        assert!(button(1).is_none() && button_at(Vec2::new(150.0, 100.0)).is_none());
    }

    #[test]
    fn the_stack_grows_upwards_and_counts_what_has_no_room() {
        let bars: Vec<Bar> = (0..7).map(|id| Bar { id, label: format!("clip {id} with quite a long name that goes on and on.mp4"), detail: "MP4".into(), status: "42%  ·  1 min left".into(), doing: if id == 0 { Doing::Running(Some(42)) } else if id == 1 { Doing::Failed } else { Doing::Waiting } }).collect();
        assert!(Stack::new(&[], None).is_none());
        let gizmo = Vec2::new(0.17, 0.16);
        let mut look = Look::new();
        for n in 1..=7 {
            let s = Stack::new(&bars[..n], Some(0)).unwrap();
            let first = s.center(gizmo) + s.button(0).unwrap();
            let one = Stack::new(&bars[..1], None).unwrap();
            assert!((first - one.center(gizmo) - one.button(0).unwrap()).length() < 1e-5, "the first one stays where it is");
            assert_eq!(s.at(s.button(n.min(4) - 1).unwrap()), Some((n.min(4) as u64 - 1, true)));
            assert_eq!((s.more, s.button(4)), (n.saturating_sub(4), None));
            assert_eq!(s.at(Vec2::new(0.0, s.button(0).unwrap().y)), Some((0, false)));
            crate::panels::module_panels::validate(&look.stack(&s), look.fonts.table_info().hash).unwrap();
        }
    }
}
