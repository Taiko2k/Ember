//! The face of the crop gizmo once it has a picture: that in a frame, with the part that is kept
//! clear and the rest darkened, handles on its corners and edges, and below it the settings, the
//! input and the button. Also where all of that is, for hands and lasers. Its size is the same for
//! every picture and stays when that is turned.

use underworld_proto::display::{Border, Fill, Image, Primitive, Radii, Rect, Rgba};
use glam::Vec2;

use super::super::crop::{Area, CONTROLS, Control, Crop, Format, Handle, SHAPES, Turn};
use super::super::object::EM;
use super::gizmo::Face;
use super::pills::{self, Pill, PillState};
use super::{AMBER, CYAN, DARK, Look, PALE, PX, WHITE, plate, vertical};

/// The picture fits into this, px.
const PICTURE: Vec2 = Vec2::new(590.0, 442.0);
const PAD: f32 = 14.0;
/// Around the picture, for the handles.
const MARGIN: f32 = 18.0;
const HEAD: f32 = 42.0;
const ROW: f32 = 44.0;
const WIDTH: f32 = PICTURE.x + 2.0 * MARGIN;
const SHAPES_Y: f32 = HEAD + PICTURE.y + 2.0 * MARGIN;
const FORMATS_Y: f32 = SHAPES_Y + pills::HEIGHT + 8.0;
const LAST_Y: f32 = FORMATS_Y + pills::HEIGHT + 4.0;
/// Of the switch, the pills that turn, and what is said beside the formats.
const SWITCH: f32 = 84.0;
const TURNS: f32 = 156.0;
const HINT: f32 = 172.0;
/// Room for the three-dot button.
const DOTS: f32 = 22.0;
/// How close to a corner, and to an edge, a hand has to be, px; with a laser, half as much again for
/// each metre.
const NEAR: [f32; 2] = [26.0, 17.0];
const SEAM: f32 = 0.35;
/// Length and thickness of what is drawn of a handle, px.
const BAR: [f32; 2] = [26.0, 5.0];

#[derive(Clone, Debug, PartialEq)]
pub struct CropFace {
    /// Image id and size, px.
    image: (String, (u32, u32)),
    /// Of the real picture, as it is turned.
    size: [u32; 2],
    area: Area,
    /// Cropping.
    on: bool,
    result: [u32; 2],
    hint: &'static str,
    /// For each of [`CONTROLS`]; none: it isn't there now.
    pills: Vec<Option<Pill>>,
    /// What the hands are on.
    pub lit: Vec<Handle>,
}

fn pill(c: &Crop, control: Control) -> Option<Pill> {
    let offer = c.offers(control)?;
    let (label, icon) = match control {
        Control::Run => (c.wish().verb(c.facts.own), None),
        Control::Switch => ("Crop", None),
        Control::Shape(i) => (SHAPES[i].0, None),
        Control::Turn(Turn::LEFT) => ("Left", Some("file:turn-left")),
        Control::Turn(Turn::RIGHT) => ("Right", Some("file:turn-right")),
        Control::Turn(Turn::FLIP) => ("Flip", Some("file:flip")),
        Control::Turn(_) => ("Upside down", Some("file:flop")),
        Control::Format(None) => ("Original", None),
        Control::Format(Some(f)) => (f.label(), None),
    };
    let below = match control {
        Control::Format(None) => c.facts.own.map(Format::label),
        _ => offer.err(),
    };
    Some(Pill { label: label.into(), icon, below: below.map(Into::into), state: PillState { chosen: c.chosen(control), lit: false, dim: offer.is_err() } })
}

impl CropFace {
    pub fn new(c: &Crop) -> Self {
        let pills = CONTROLS.iter().map(|control| pill(c, *control)).collect();
        Self { image: c.image().clone(), size: c.size, area: c.area, on: c.on, result: c.result(), hint: c.wish().hint(&c.facts), pills, lit: Vec::new() }
    }

    /// Size of the picture on the sheet, px.
    fn picture_size(&self) -> Vec2 {
        let real = Vec2::new(self.size[0] as f32, self.size[1] as f32);
        real * (PICTURE / real).min_element()
    }

    pub(super) fn sheet_px(&self) -> Vec2 {
        Vec2::new(WIDTH, LAST_Y + ROW + PAD * 0.5)
    }

    /// From the upper left corner of the sheet, like all that follow, px.
    fn picture(&self) -> Rect {
        let p = self.picture_size();
        Rect::new((WIDTH - p.x) * 0.5, HEAD + MARGIN + (PICTURE.y - p.y) * 0.5, p.x, p.y)
    }

    fn kept(&self) -> Rect {
        let (p, a) = (self.picture(), self.area);
        let one = Vec2::new(p.w / self.size[0] as f32, p.h / self.size[1] as f32);
        Rect::new(p.x + a.x as f32 * one.x, p.y + a.y as f32 * one.y, a.w as f32 * one.x, a.h as f32 * one.y)
    }

    /// The row of the input.
    pub(super) fn row(&self) -> Rect {
        Rect::new(0.0, LAST_Y, WIDTH * 0.55, ROW)
    }

    /// Of [`CONTROLS`]; one that isn't there has no size.
    pub(super) fn button(&self, i: usize) -> Rect {
        let Some(control) = CONTROLS.get(i).filter(|_| self.pills[i].is_some()) else { return Rect::new(0.0, 0.0, 0.0, 0.0) };
        // Those of its kind that are there, in one row.
        let among = |x: f32, y: f32, wide: f32| {
            let same = |k: &usize| std::mem::discriminant(&CONTROLS[*k]) == std::mem::discriminant(control) && self.pills[*k].is_some();
            let all: Vec<usize> = (0..CONTROLS.len()).filter(same).collect();
            pills::place(Rect::new(x, y, wide, pills::HEIGHT), all.len(), all.iter().position(|k| *k == i).unwrap_or(0))
        };
        match control {
            Control::Run => {
                let x = WIDTH * 0.58;
                Rect::new(x, LAST_Y + 7.0, WIDTH - x - PAD - DOTS, 30.0)
            }
            Control::Switch => Rect::new(PAD, SHAPES_Y, SWITCH, pills::HEIGHT),
            Control::Shape(_) => among(PAD + SWITCH + 14.0, SHAPES_Y, WIDTH - 2.0 * PAD - SWITCH - TURNS - 28.0),
            Control::Turn(_) => among(WIDTH - PAD - TURNS, SHAPES_Y, TURNS),
            Control::Format(_) => among(PAD, FORMATS_Y, WIDTH - 2.0 * PAD - HINT),
        }
    }

    pub(super) fn labels(&self) -> impl Iterator<Item = String> {
        self.pills.iter().map(|p| p.as_ref().map(|p| p.label.clone()).unwrap_or_default())
    }

    /// Where a point of the sheet, given from its centre in m, is in the real picture, px.
    pub fn to_picture(&self, on: Vec2) -> [f64; 2] {
        let (at, p) = (Vec2::new(on.x, -on.y) / EM * PX + self.sheet_px() * 0.5, self.picture());
        [f64::from((at.x - p.x) / p.w) * f64::from(self.size[0]), f64::from((at.y - p.y) / p.h) * f64::from(self.size[1])]
    }

    /// The other way.
    pub fn to_sheet(&self, at: [f64; 2]) -> Vec2 {
        let p = self.picture();
        let at = Vec2::new(p.x + p.w * (at[0] / f64::from(self.size[0])) as f32, p.y + p.h * (at[1] / f64::from(self.size[1])) as f32) - self.sheet_px() * 0.5;
        Vec2::new(at.x, -at.y) / PX * EM
    }

    /// What of the frame is here, `away` m from the hand; and whether that is one of its marks, not
    /// only the line between them.
    pub fn handle_at(&self, on: Vec2, away: f32) -> Option<(Handle, bool)> {
        if !self.on {
            return None;
        }
        let at = Vec2::new(on.x, -on.y) / EM * PX + self.sheet_px() * 0.5;
        let r = self.kept();
        let (middle, half) = (Vec2::new(r.x + r.w * 0.5, r.y + r.h * 0.5), Vec2::new(r.w, r.h) * 0.5);
        let from = at - middle;
        let near = NEAR.map(|n| n * (1.0 + 0.5 * away));
        // Outside all of that; inside not so much that nothing would be left to move it by.
        let close = |off: f32, half: f32, near: f32| off <= near && off >= -near.min(half * 0.6);
        let is_near = |h: &&Handle| {
            let out = |v: f32, half: f32, which: i8| v * f32::from(which) - half;
            let corner = h.x != 0 && h.y != 0;
            let side = |v: f32, half: f32, which: i8| if which == 0 { v.abs() <= half } else { close(out(v, half, which), half, near[usize::from(!corner)]) };
            side(from.x, half.x, h.x) && side(from.y, half.y, h.y)
        };
        let far = |h: &Handle| {
            let to = Vec2::new(f32::from(h.x), f32::from(h.y)) * half;
            // To an edge, not to its middle.
            (from - to) * Vec2::new(f32::from(h.x.abs()), f32::from(h.y.abs()))
        };
        let closest = |all: &[Handle]| all.iter().filter(is_near).min_by(|a, b| far(a).length().total_cmp(&far(b).length())).copied();
        if let Some(h) = closest(&Handle::ALL[..4]) {
            return Some((h, true));
        }
        if let Some(h) = closest(&Handle::ALL[4..]) {
            let along = if h.x == 0 { from.x } else { from.y };
            return Some((h, along.abs() <= near[0]));
        }
        let inside = (from.abs() - half).max_element() <= 0.0;
        (inside && self.area != Area::all(self.size)).then_some((Handle::INSIDE, false))
    }
}

fn solid(rect: Rect, radius: f32, color: Rgba) -> Primitive {
    Primitive::Rect { rect, radii: Radii::all(radius), fill: Fill::Solid(color), border: None, shadow: None }
}

impl Look {
    pub(super) fn crop_face(&mut self, f: &Face, c: &CropFace, origin: Vec2, out: &mut Vec<Primitive>) {
        let size = c.sheet_px();
        let put = |r: Rect| Rect::new(origin.x + r.x, origin.y + r.y, r.w, r.h);
        out.push(plate(put(Rect::new(0.0, 0.0, size.x, size.y)), vertical(&[(0.0, Rgba::new(30, 36, 46, 235)), (1.0, Rgba::new(14, 17, 24, 248))]), 1.0, CYAN.with_alpha(0.45)));
        self.crop_head(f, c, origin, out);

        let (p, k) = (put(c.picture()), put(c.kept()));
        // What is clear in the picture shows as this.
        out.push(solid(p, 0.0, Rgba::new(58, 62, 70, 255)));
        // The renderer fits images into a square.
        let long = p.w.max(p.h);
        out.push(Primitive::PushClip { rect: p, radii: Radii::default() });
        out.push(Primitive::Image(Image { id: c.image.0.clone(), rect: Rect::new(p.x + (p.w - long) * 0.5, p.y + (p.h - long) * 0.5, long, long), tint: None }));
        out.push(Primitive::PopClip);
        if c.on {
            for r in [
                Rect::new(p.x, p.y, p.w, k.y - p.y),
                Rect::new(p.x, k.bottom(), p.w, p.bottom() - k.bottom()),
                // A little over the others: else the picture shines through between them.
                Rect::new(p.x, k.y - SEAM, k.x - p.x, k.h + 2.0 * SEAM),
                Rect::new(k.right(), k.y - SEAM, p.right() - k.right(), k.h + 2.0 * SEAM),
            ] {
                if r.w > 0.01 && r.h > 0.01 {
                    out.push(solid(r, 0.0, DARK.with_alpha(0.72)));
                }
            }
            self.crop_frame(c, k, out);
        }

        for (i, p) in c.pills.iter().enumerate() {
            let Some(p) = p else { continue };
            let state = PillState { lit: f.buttons.get(i).is_some_and(|b| b.1), ..p.state };
            let at = put(c.button(i));
            if CONTROLS[i] == Control::Switch {
                self.switch(&p.label, state, at, out);
            } else {
                // What it is all for stands out.
                let state = PillState { chosen: state.chosen || CONTROLS[i] == Control::Run, ..state };
                self.pill(&Pill { state, ..p.clone() }, at, out);
            }
        }
        let hint = put(Rect::new(WIDTH - PAD - HINT + 6.0, FORMATS_Y + 7.0, HINT - 6.0, 16.0));
        self.text(c.hint, 11.5, 600, PALE, hint.x, hint.y, hint.w, out);
    }

    /// What it is or does, and how large the result gets.
    fn crop_head(&mut self, f: &Face, c: &CropFace, origin: Vec2, out: &mut Vec<Primitive>) {
        let (x, y, wide) = (origin.x + PAD, origin.y, c.sheet_px().x - 2.0 * PAD);
        out.push(Primitive::Image(Image { id: f.icon.clone(), rect: Rect::new(x, y + 9.0, 24.0, 24.0), tint: Some(CYAN) }));
        let size = |w: u32, h: u32| format!("{w} × {h}");
        let new = size(c.result[0], c.result[1]) + " px";
        let of = if c.on { format!("of {}", size(c.size[0], c.size[1])) } else { String::new() };
        let used = [self.width(&new, 17.0, 700), self.width(&of, 11.0, 500)];
        let right = x + wide;
        self.text(&of, 11.0, 500, PALE, right - used[1], y + 16.0, used[1] + 1.0, out);
        self.text(&new, 17.0, 700, WHITE, right - used[1] - 8.0 - used[0], y + 10.0, used[0] + 1.0, out);
        let room = wide - used[0] - used[1] - 32.0 - 24.0;
        self.text(&f.label, 15.0, 700, WHITE, x + 32.0, y + if f.busy.is_some() { 5.0 } else { 11.0 }, room, out);
        if let Some(busy) = &f.busy {
            self.busy_line(busy, x + 32.0, y, room, out);
        }
    }

    /// The edge of what is kept, with its handles.
    fn crop_frame(&mut self, c: &CropFace, k: Rect, out: &mut Vec<Primitive>) {
        if !c.lit.is_empty() {
            for i in [1.0, 2.0] {
                let (x, y) = (k.x + k.w * i / 3.0, k.y + k.h * i / 3.0);
                for (from, to) in [([x, k.y], [x, k.bottom()]), ([k.x, y], [k.right(), y])] {
                    out.push(Primitive::Line { from, to, width: 1.0, color: WHITE.with_alpha(0.35) });
                }
            }
        }
        let inside = c.lit.contains(&Handle::INSIDE);
        out.push(Primitive::Rect { rect: k, radii: Radii::default(), fill: Fill::None, border: Some(Border { width: 1.6, color: if inside { AMBER } else { WHITE.with_alpha(0.9) } }), shadow: None });
        for h in Handle::ALL {
            let lit = c.lit.contains(&h);
            let grow = if lit { 1.35 } else { 1.0 };
            let thick = BAR[1] * grow;
            // Not over each other on a small part.
            let long = |side: f32| (BAR[0] * grow).min((side * 0.4).max(thick));
            // It lies around the edge.
            let place = |from: f32, side: f32, which: i8, size: f32, corner: bool| match which {
                -1 => from - thick * 0.5,
                1 => from + side + thick * 0.5 - size,
                _ if corner => from,
                _ => from + (side - size) * 0.5,
            };
            let mut bar = |w: f32, t: f32| {
                let r = Rect::new(place(k.x, k.w, h.x, w, false), place(k.y, k.h, h.y, t, false), w, t);
                // Dark around it, for bright pictures.
                out.push(solid(Rect::new(r.x - 1.2, r.y - 1.2, r.w + 2.4, r.h + 2.4), thick * 0.5, DARK.with_alpha(0.7)));
                out.push(solid(r, thick * 0.5, if lit { AMBER } else { WHITE }));
            };
            if h.y != 0 {
                bar(long(k.w), thick);
            }
            if h.x != 0 {
                bar(thick, long(k.h));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crop(size: [u32; 2], area: Area) -> Crop {
        let mut c = Crop::made_up(size);
        c.area = area;
        c
    }

    fn face(size: [u32; 2], area: Area) -> CropFace {
        CropFace { lit: vec![Handle::ALL[0]], ..CropFace::new(&crop(size, area)) }
    }

    #[test]
    fn places_on_the_sheet_and_in_the_picture_are_the_same_ones() {
        for size in [[4000, 3000], [300, 900], [16, 16], [9000, 40]] {
            let c = face(size, Area::all(size));
            assert!(c.picture().w <= PICTURE.x + 0.01 && c.picture().h <= PICTURE.y + 0.01);
            for at in [[0.0, 0.0], [f64::from(size[0]), f64::from(size[1])], [7.0, 11.0]] {
                let back = c.to_picture(c.to_sheet(at));
                assert!((back[0] - at[0]).abs() < 0.02 + at[0] * 1e-5 && (back[1] - at[1]).abs() < 0.02 + at[1] * 1e-5, "{at:?}: {back:?}");
            }
        }
    }

    #[test]
    fn handles_are_easy_to_hit_and_the_inside_stays_reachable() {
        let part = Area { x: 1000, y: 500, w: 2000, h: 1500 };
        let c = face([4000, 3000], part);
        let at = |x: f64, y: f64| c.handle_at(c.to_sheet([x, y]), 0.0);
        for h in Handle::ALL {
            let [x, y] = part.at(h);
            assert_eq!(at(x, y), Some((h, true)));
            // More than 1 cm beside it.
            assert_eq!(at(x + 90.0 * f64::from(h.x), y + 90.0 * f64::from(h.y)).map(|f| f.0), Some(h));
        }
        assert_eq!(at(1000.0, 850.0), Some((Handle { x: -1, y: 0 }, false)), "on the line between the marks");
        assert_eq!(at(2000.0, 1200.0), Some((Handle::INSIDE, false)));
        assert_eq!(at(500.0, 2500.0), None);
        // From two metres away they are larger.
        let beside = c.to_sheet([1000.0, 850.0]) - Vec2::new(0.024, 0.0);
        assert_eq!((c.handle_at(beside, 0.0), c.handle_at(beside, 2.0).is_some()), (None, true));
        // All of the picture can't be moved; a tiny part can, and be made larger.
        let all = face([4000, 3000], Area::all([4000, 3000]));
        assert_eq!(all.handle_at(Vec2::ZERO, 0.0), None);
        let tiny = Area { x: 1000, y: 1000, w: 8, h: 8 };
        let c = face([4000, 3000], tiny);
        let middle = c.to_sheet([1004.0, 1004.0]);
        assert_eq!(c.handle_at(middle, 1.0), Some((Handle::INSIDE, false)));
        assert_eq!(c.handle_at(middle + Vec2::new(0.01, -0.01), 0.0), Some((Handle { x: 1, y: 1 }, true)));
    }

    #[test]
    fn controls_are_apart_and_on_the_sheet_and_hidden_ones_have_no_place() {
        for (size, on, own) in [([4000, 3000], true, Some(Format::Png)), ([300, 900], false, None)] {
            let mut c = Crop::made_up(size);
            (c.on, c.facts.own) = (on, own);
            let c = CropFace::new(&c);
            let there: Vec<Rect> = (0..CONTROLS.len()).map(|i| c.button(i)).filter(|r| r.w > 0.0).collect();
            assert_eq!(there.len(), if on { 16 } else { 10 });
            let all: Vec<Rect> = there.into_iter().chain([c.row(), c.picture()]).collect();
            for (i, a) in all.iter().enumerate() {
                assert!(a.x >= 0.0 && a.right() <= c.sheet_px().x && a.bottom() <= c.sheet_px().y && a.w > 25.0);
                assert!(all[..i].iter().all(|b| a.x >= b.right() || b.x >= a.right() || a.y >= b.bottom() - 0.01 || b.y >= a.bottom() - 0.01), "{i}");
            }
        }
    }

    #[test]
    fn turning_keeps_the_sheet_and_cropping_off_has_no_handles() {
        let (a, b) = (face([4000, 3000], Area::all([4000, 3000])), face([3000, 4000], Area::all([3000, 4000])));
        assert_eq!(a.sheet_px(), b.sheet_px());
        assert!(a.handle_at(a.to_sheet([0.0, 0.0]), 0.0).is_some());
        let off = CropFace { on: false, ..a };
        assert_eq!(off.handle_at(off.to_sheet([0.0, 0.0]), 0.0), None);
    }
}
