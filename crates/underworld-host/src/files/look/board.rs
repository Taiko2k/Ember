//! The face of a gizmo that has more to set than its inputs (a picture and facts about what is
//! connected, pills for the settings, one large button), and the stack above it: a bar for each
//! thing it works on. The stack is a panel of its own and grows upwards, so that the gizmo stays
//! where it is, and only the bars are drawn again as they fill.

use underworld_proto::display::{Border, DisplayList, Fill, Image, Primitive, Radii, Rect, Rgba};
use glam::Vec2;

use super::super::gizmo::{Bar, Board, Doing};
use super::super::object::EM;
use super::{AMBER, CYAN, DARK, Look, PALE, PX, RED, WHITE, plate, vertical};

const WIDTH: f32 = 420.0;
const PAD: f32 = 14.0;
const PICTURE: Vec2 = Vec2::new(192.0, 108.0);
const PILL: f32 = 33.0;
const GAP: f32 = 5.0;
/// Above the pills of a setting with a label, and below each line of them.
const LABEL: f32 = 16.0;
const LINE: f32 = 9.0;
const RUN: f32 = 42.0;
/// Room for the three-dot button.
const DOTS: f32 = 22.0;

/// So many bars show; the others are only counted.
const BARS: usize = 4;
const BAR: f32 = 38.0;
const BAR_GAP: f32 = 6.0;
const MORE: f32 = 20.0;
/// Between the gizmo and the lowest bar.
const ABOVE: f32 = 18.0;

/// Where its parts are, px from the upper left corner.
struct Places {
    pills: Vec<Rect>,
    /// Of each setting.
    labels: Vec<Vec2>,
    run: Rect,
    size: Vec2,
}

fn places(b: &Board) -> Places {
    let (mut pills, mut labels) = (Vec::new(), Vec::new());
    let mut y = PAD + PICTURE.y + 12.0;
    let mut i = 0;
    while i < b.settings.len() {
        let n = 1 + b.settings[i + 1..].iter().take_while(|s| s.beside).count();
        let line = &b.settings[i..i + n];
        let columns = line.iter().map(|s| s.columns.max(1)).sum::<usize>();
        let w = (WIDTH - 2.0 * PAD - (columns - 1) as f32 * GAP) / columns as f32;
        let top = y + if line.iter().any(|s| !s.label.is_empty()) { LABEL } else { 0.0 };
        let (mut before, mut rows) = (0, 1);
        for s in line {
            let own = s.columns.max(1);
            labels.push(Vec2::new(PAD + before as f32 * (w + GAP), y));
            for k in 0..s.choices.len() {
                let (row, column) = (k / own, before + k % own);
                rows = rows.max(row + 1);
                pills.push(Rect::new(PAD + column as f32 * (w + GAP), top + row as f32 * (PILL + GAP), w, PILL));
            }
            before += own;
        }
        y = top + rows as f32 * (PILL + GAP) - GAP + LINE;
        i += n;
    }
    let run = Rect::new(PAD, y + 3.0, WIDTH - 2.0 * PAD - DOTS, RUN);
    Places { pills, labels, run, size: Vec2::new(WIDTH, run.bottom() + PAD) }
}

pub(super) fn size(b: &Board) -> Vec2 {
    places(b).size
}

/// The height of the `k`th of `n` input nodes: beside the picture.
pub(super) fn port(k: usize, n: usize) -> f32 {
    PAD + PICTURE.y * (k + 1) as f32 / (n + 1) as f32
}

/// Its button, then the pills.
pub(super) fn button(b: &Board, i: usize) -> Option<Rect> {
    let p = places(b);
    if i == 0 { Some(p.run) } else { p.pills.get(i - 1).copied() }
}

pub(super) fn button_at(b: &Board, at: Vec2) -> Option<usize> {
    let p = places(b);
    std::iter::once(p.run).chain(p.pills).position(|r| at.x >= r.x && at.x < r.right() && at.y >= r.y && at.y < r.bottom())
}

fn rounded(rect: Rect, r: f32, fill: Rgba, border: Option<(f32, Rgba)>) -> Primitive {
    Primitive::Rect { rect, radii: Radii::all(r), fill: Fill::Solid(fill), border: border.map(|(width, color)| Border { width, color }), shadow: None }
}

/// The bars above a gizmo.
#[derive(Clone, Debug, PartialEq)]
pub struct Stack {
    shown: Vec<Bar>,
    more: usize,
    /// The one whose button a press would meet.
    lit: Option<u64>,
}

impl Stack {
    pub fn new(bars: &[Bar], lit: Option<u64>) -> Option<Self> {
        (!bars.is_empty()).then(|| Self { shown: bars.iter().take(BARS).cloned().collect(), more: bars.len().saturating_sub(BARS), lit })
    }

    fn size(&self) -> Vec2 {
        let more = if self.more > 0 { MORE + BAR_GAP } else { 0.0 };
        Vec2::new(WIDTH, self.shown.len() as f32 * (BAR + BAR_GAP) - BAR_GAP + more)
    }

    pub fn half_m(&self) -> Vec2 {
        self.size() / PX * EM * 0.5
    }

    /// Its centre above that of a gizmo of this size.
    pub fn center(&self, gizmo: Vec2) -> Vec2 {
        Vec2::new(0.0, gizmo.y + ABOVE / PX * EM + self.half_m().y)
    }

    fn bar(&self, i: usize) -> Rect {
        Rect::new(0.0, self.size().y - BAR - i as f32 * (BAR + BAR_GAP), WIDTH, BAR)
    }

    /// What a point meets, given from the centre in m, y up: a bar, and whether it is its button.
    pub fn at(&self, at: Vec2) -> Option<(u64, bool)> {
        let p = Vec2::new(at.x, -at.y) / EM * PX + self.size() * 0.5;
        let i = (0..self.shown.len()).find(|i| p.y >= self.bar(*i).y && p.y < self.bar(*i).bottom())?;
        Some((self.shown[i].id, p.x >= WIDTH - BAR - 4.0))
    }

    /// The middle of the button of the `i`th bar, like the point of [`Self::at`].
    pub fn button(&self, i: usize) -> Option<Vec2> {
        let r = (i < self.shown.len()).then(|| self.bar(i))?;
        let p = Vec2::new(r.right() - BAR * 0.5, r.y + BAR * 0.5) - self.size() * 0.5;
        Some(Vec2::new(p.x, -p.y) / PX * EM)
    }
}

impl Look {
    /// All but the nodes.
    pub(super) fn board(&mut self, b: &Board, picture: Option<&(String, (u32, u32))>, run: &str, lit: Option<usize>, origin: Vec2, out: &mut Vec<Primitive>) {
        let p = places(b);
        let moved = |r: Rect| Rect::new(origin.x + r.x, origin.y + r.y, r.w, r.h);
        out.push(plate(moved(Rect::new(0.0, 0.0, p.size.x, p.size.y)), vertical(&[(0.0, Rgba::new(30, 36, 46, 255)), (1.0, Rgba::new(14, 17, 24, 255))]), 1.0, CYAN.with_alpha(0.45)));

        let frame = moved(Rect::new(PAD, PAD, PICTURE.x, PICTURE.y));
        out.push(rounded(frame, 10.0, DARK.with_alpha(0.7), None));
        if let Some((id, (w, h))) = picture {
            // All of it, as its shape matters here. The renderer fits it into the middle.
            let scale = (frame.w / *w as f32).min(frame.h / (*h).max(1) as f32);
            let long = (*w).max(*h) as f32 * scale;
            out.push(Primitive::PushClip { rect: frame, radii: Radii::all(10.0) });
            out.push(Primitive::Image(Image { id: id.clone(), rect: Rect::new(frame.x + (frame.w - long) * 0.5, frame.y + (frame.h - long) * 0.5, long, long), tint: None }));
            out.push(Primitive::PopClip);
        } else {
            out.push(Primitive::Image(Image { id: "file:video".into(), rect: Rect::new(frame.x + frame.w * 0.5 - 24.0, frame.y + frame.h * 0.5 - 24.0, 48.0, 48.0), tint: Some(CYAN.with_alpha(0.6)) }));
        }
        out.push(rounded(frame, 10.0, Rgba::TRANSPARENT, Some((1.0, CYAN.with_alpha(0.3)))));

        let (x, room) = (frame.right() + 14.0, WIDTH - PAD - PAD - PICTURE.x - 14.0);
        self.text(&b.title, 14.5, 700, WHITE, x, frame.y - 1.0, room, out);
        let mut y = frame.y + 20.0;
        for f in &b.facts {
            self.text(f, 11.5, 500, PALE, x, y, room, out);
            y += 15.5;
        }
        y += 5.0;
        let lines: Vec<_> = b.outcome.lines().flat_map(|l| self.wrap(l, 12.0, room, 2)).collect();
        for l in lines {
            self.text(&l, 12.0, 700, if b.problem { RED } else { CYAN }, x, y, room + 2.0, out);
            y += 15.0;
        }
        let left = ((frame.bottom() - y) / 12.5) as usize;
        for l in self.wrap(&b.note, 10.0, room, left.max(1)) {
            self.text(&l, 10.0, 500, AMBER, x, y + 1.0, room + 2.0, out);
            y += 12.5;
        }

        for (s, at) in b.settings.iter().zip(&p.labels).filter(|s| !s.0.label.is_empty()) {
            self.text(&s.label, 10.5, 600, CYAN.with_alpha(0.9), origin.x + at.x + 1.0, origin.y + at.y - 1.0, 200.0, out);
        }
        for (i, ((s, c), r)) in b.pills().zip(&p.pills).enumerate() {
            let (r, chosen, dim) = (moved(*r), s.chosen.as_ref() == Some(&c.id), s.dim.contains(&c.id));
            let (fill, edge, ink) = match () {
                () if lit == Some(i + 1) => (AMBER.with_alpha(0.26), (1.6, AMBER), WHITE),
                () if chosen => (CYAN.with_alpha(0.26), (1.6, CYAN), WHITE),
                () if dim => (WHITE.with_alpha(0.03), (1.0, WHITE.with_alpha(0.13)), PALE.with_alpha(0.45)),
                () => (WHITE.with_alpha(0.08), (1.0, WHITE.with_alpha(0.3)), WHITE),
            };
            out.push(rounded(r, 8.0, fill, Some(edge)));
            self.centered(&c.label, 11.5, if chosen { 700 } else { 600 }, ink, r.x + 1.0, r.y + 9.0, r.w - 2.0, out);
        }
        let r = moved(p.run);
        let (fill, edge, ink) = match (lit == Some(0), b.ready) {
            (true, true) => (AMBER, AMBER, DARK),
            (true, false) => (AMBER.with_alpha(0.2), AMBER, WHITE),
            (false, true) => (CYAN, CYAN, DARK),
            (false, false) => (WHITE.with_alpha(0.05), WHITE.with_alpha(0.25), PALE.with_alpha(0.7)),
        };
        out.push(rounded(r, 10.0, fill, Some((1.4, edge))));
        self.centered(run, 16.0, 700, ink, r.x, r.y + 10.5, r.w, out);
    }

    pub fn stack(&mut self, s: &Stack) -> DisplayList {
        let size = s.size();
        let mut list = DisplayList::new([size.x, size.y], 2.0);
        let out = &mut list.prims;
        for (i, b) in s.shown.iter().enumerate() {
            let r = s.bar(i);
            // A border is drawn on the edge.
            let r = Rect::new(r.x + 1.0, r.y + 1.0, r.w - 2.0, r.h - 2.0);
            let (tone, ink) = match b.doing {
                Doing::Running(_) => (CYAN, 1.0),
                Doing::Failed => (RED, 1.0),
                Doing::Waiting => (PALE, 0.65),
            };
            out.push(rounded(r, 10.0, Rgba::new(18, 22, 30, 255), None));
            if let Doing::Running(Some(percent)) = b.doing {
                out.push(Primitive::PushClip { rect: r, radii: Radii::all(10.0) });
                let done = Rect::new(r.x, r.y, r.w * f32::from(percent.min(100)) / 100.0, r.h);
                out.push(rounded(done, 0.0, CYAN.with_alpha(0.28), None));
                out.push(rounded(Rect::new(done.x, done.bottom() - 3.0, done.w, 3.0), 0.0, CYAN, None));
                out.push(Primitive::PopClip);
            }
            out.push(rounded(r, 10.0, Rgba::TRANSPARENT, Some((1.2, tone.with_alpha(if ink < 1.0 { 0.25 } else { 0.75 })))));
            let end = r.right() - BAR - 4.0;
            let used = self.width(&b.status, 12.0, 600);
            self.text(&b.status, 12.0, 600, WHITE.with_alpha(ink), end - used, r.y + 10.0, used + 1.0, out);
            let room = end - used - 12.0 - r.x - 12.0;
            self.text(&b.label, 12.5, 700, WHITE.with_alpha(ink), r.x + 12.0, r.y + 3.0, room, out);
            self.text(&b.detail, 10.5, 500, if b.doing == Doing::Failed { RED } else { PALE.with_alpha(ink) }, r.x + 12.0, r.y + 19.0, room, out);
            let (x, y, lit) = (r.right() - BAR * 0.5 + 1.0, r.y + r.h * 0.5, s.lit == Some(b.id));
            out.push(rounded(Rect::new(x - 12.5, y - 12.5, 25.0, 25.0), 12.5, if lit { AMBER } else { WHITE.with_alpha(0.1) }, Some((1.2, if lit { AMBER } else { WHITE.with_alpha(0.4) }))));
            for side in [-4.5, 4.5] {
                out.push(Primitive::Line { from: [x - 4.5, y - side], to: [x + 4.5, y + side], width: 1.9, color: if lit { DARK } else { WHITE } });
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
    use super::super::super::gizmo::Setting;
    use super::super::super::menu::Choice;
    use super::*;

    fn setting(id: &str, n: usize, columns: usize, beside: bool) -> Setting {
        let choices = (0..n).map(|i| Choice { id: i.to_string(), label: format!("{id} {i}") }).collect();
        Setting { id: id.into(), label: id.into(), choices, chosen: Some("1".into()), dim: vec!["2".into()], columns, beside }
    }

    fn board() -> Board {
        Board {
            title: "a name that is far too long to stand beside a picture.mov".into(),
            facts: vec!["1920 × 1080".into(), "x".into()],
            outcome: "It becomes something that takes more than one line to say, and more".into(),
            note: "Something is lost".into(),
            settings: vec![setting("a", 8, 4, false), setting("b", 4, 4, false), setting("c", 3, 3, true)],
            ..Board::default()
        }
    }

    #[test]
    fn every_pill_can_be_hit_and_none_covers_another() {
        let b = board();
        let p = places(&b);
        assert_eq!((p.pills.len(), b.pills().count()), (15, 15));
        for i in 0..16 {
            let r = button(&b, i).unwrap();
            assert_eq!(button_at(&b, Vec2::new(r.x + r.w * 0.5, r.y + r.h * 0.5)), Some(i));
            assert!(r.x >= PAD - 0.1 && r.right() <= WIDTH - PAD + 0.1 && r.bottom() < p.size.y);
            assert!((0..i).all(|k| { let o = button(&b, k).unwrap(); r.x >= o.right() || o.x >= r.right() || r.y >= o.bottom() || o.y >= r.bottom() }));
        }
        assert_eq!(p.pills[8].y, p.pills[12].y, "in the same line");
        assert!(button(&b, 16).is_none() && button_at(&b, Vec2::ZERO).is_none());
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
