//! An audio or video file that is open: its sheet, and the strip with the controls along the lower
//! edge. The strip is a panel of its own, so that the time and the bar can move without drawing
//! the rest again. The moving picture isn't drawn here: it lies on the sheet as a layer of its own
//! ([`crate::panels::film`]).

use glam::{Vec2, Vec3};
use underworld_proto::display::{Border, DisplayList, Fill, Image, Primitive, Radii, Rect, Rgba};

use super::super::object::EM;
use super::{AMBER, DARK, EXPANDED, Kind, Look, PALE, PX, RED, View, WHITE, disc, plate, vertical};

/// Of the strip, em.
const HEIGHT: f32 = 3.8;
/// Around the picture, em: its corners stay inside the round ones of the sheet.
const EDGE: f32 = 0.6;
/// No narrower, so that the bar has room, em.
const LEAST: f32 = 30.0;
/// An audio file, em.
const CARD: Vec2 = Vec2::new(42.0, 16.0);
/// Where the bar begins, px in the strip.
const BAR: f32 = 48.0;

/// What of the strip a press would be on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Play,
    Bar,
}

/// The sheet of an open file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Card {
    Sound,
    /// With the size of its picture.
    Film(u32, u32),
}

impl Card {
    pub fn sheet(self) -> Vec2 {
        match self {
            Card::Sound => CARD,
            Card::Film(..) => {
                let p = self.picture();
                Vec2::new(p.x.max(LEAST), p.y + HEIGHT) + Vec2::new(2.0 * EDGE, EDGE)
            }
        }
    }

    /// Size of the picture, em.
    fn picture(self) -> Vec2 {
        let Card::Film(w, h) = self else { return Vec2::ZERO };
        let shape = w as f32 / h.max(1) as f32;
        if shape >= 1.0 { Vec2::new(EXPANDED, EXPANDED / shape) } else { Vec2::new(EXPANDED * shape, EXPANDED) }.max(Vec2::splat(0.5))
    }

    /// The picture's centre from that of the sheet, and its size, m.
    pub fn film(self) -> (Vec3, Vec2) {
        (Vec3::new(0.0, (HEIGHT - EDGE) * 0.5 * EM, 0.0), self.picture() * EM)
    }

    /// The strip's centre from that of the sheet and its half size, m.
    pub fn strip(self) -> (Vec2, Vec2) {
        let (sheet, half) = (self.sheet(), Vec2::new(self.sheet().x, HEIGHT) * 0.5 * EM);
        (Vec2::new(0.0, -sheet.y * 0.5 * EM + half.y), half)
    }
}

/// The controls. The panel is only drawn again when this changes.
#[derive(Clone, Debug, PartialEq)]
pub struct Strip {
    /// Of the sheet, em.
    pub width: f32,
    pub plays: bool,
    pub over: bool,
    /// Seconds.
    pub at: f64,
    pub length: Option<f64>,
    /// The bar is in a hand.
    pub held: bool,
    pub lit: Option<Button>,
    /// What is wrong, and whether it can't be played at all.
    pub message: Option<(String, bool)>,
}

/// From where to where the bar goes, px. To the right of it is room for the times and for the
/// three-dot button.
fn bar(width: f32) -> (f32, f32) {
    (BAR, width * PX - if width < 40.0 { 120.0 } else { 158.0 })
}

/// What a point of the strip is, m from its centre.
pub fn button_at(width: f32, at: Vec2) -> Option<Button> {
    let x = at.x / EM * PX + width * PX * 0.5;
    let (from, to) = bar(width);
    // The ends of the bar are easy to hit.
    if x < from - 9.0 { Some(Button::Play) } else if x <= to + 9.0 { Some(Button::Bar) } else { None }
}

/// The part of the bar left of a point.
pub fn part_at(width: f32, at: Vec2) -> f32 {
    let (from, to) = bar(width);
    ((at.x / EM * PX + width * PX * 0.5 - from) / (to - from)).clamp(0.0, 1.0)
}

/// The place of a button in the strip, m from its centre; of the bar this part.
pub fn place(width: f32, button: Button, part: f32) -> Vec2 {
    let (from, to) = bar(width);
    let x = match button {
        Button::Play => 24.0,
        Button::Bar => from + (to - from) * part,
    };
    Vec2::new((x - width * PX * 0.5) / PX * EM, 0.0)
}

/// 0:07, 1:02:03.
pub fn time(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

impl Look {
    /// The sheet behind it, without the strip.
    pub(super) fn card(&mut self, v: &View, card: Card, sheet: Rect, tone: Rgba, out: &mut Vec<Primitive>) {
        out.push(plate(sheet, vertical(&[(0.0, Rgba::new(22, 26, 35, 246)), (1.0, Rgba::new(10, 12, 18, 250))]), 0.8, tone.with_alpha(0.5)));
        match card {
            Card::Film(..) => {
                let size = card.picture() * PX;
                let r = Rect::new(sheet.x + (sheet.w - size.x) * 0.5, sheet.y + EDGE * PX, size.x, size.y);
                out.push(Primitive::Rect { rect: r, radii: Radii::default(), fill: Fill::Solid(Rgba::new(0, 0, 0, 255)), border: None, shadow: None });
                // Until the first frame is there.
                if let Some((id, (w, h))) = &v.picture {
                    let shape = *w as f32 / (*h).max(1) as f32;
                    self.fitted(id, shape, r, 0.0, out);
                } else {
                    let (cx, cy) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
                    out.push(Primitive::Image(Image { id: Kind::Video.icon().into(), rect: Rect::new(cx - 34.0, cy - 34.0, 68.0, 68.0), tint: Some(tone.with_alpha(0.7)) }));
                }
            }
            Card::Sound => {
                let side = (CARD.y - HEIGHT) * PX - 20.0;
                let r = Rect::new(sheet.x + 14.0, sheet.y + 14.0, side, side);
                out.push(Primitive::Rect { rect: r, radii: Radii::all(8.0), fill: Fill::Solid(tone.with_alpha(0.16)), border: None, shadow: None });
                if let Some((id, (w, h))) = &v.picture {
                    self.fitted(id, *w as f32 / (*h).max(1) as f32, r, 8.0, out);
                } else {
                    let (cx, cy) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
                    out.push(Primitive::Image(Image { id: v.kind.icon().into(), rect: Rect::new(cx - 30.0, cy - 30.0, 60.0, 60.0), tint: Some(tone) }));
                }
                let x = r.right() + 16.0;
                let room = sheet.right() - x - 16.0;
                self.text(&v.name, 19.0, 600, WHITE, x, r.y + 18.0, room, out);
                let more = if v.size.is_empty() { v.label.clone() } else { format!("{} · {}", v.label, v.size) };
                self.text(&more, 13.0, 400, PALE, x, r.y + 48.0, room, out);
            }
        }
    }

    /// A picture that covers this rectangle; what sticks out is cut off.
    fn fitted(&mut self, id: &str, shape: f32, r: Rect, radius: f32, out: &mut Vec<Primitive>) {
        let long = if shape > r.w / r.h { r.h * shape } else { r.w / shape }.max(r.w.max(r.h));
        let (cx, cy) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
        out.push(Primitive::PushClip { rect: r, radii: Radii::all(radius) });
        out.push(Primitive::Image(Image { id: id.into(), rect: Rect::new(cx - long * 0.5, cy - long * 0.5, long, long), tint: None }));
        out.push(Primitive::PopClip);
    }

    pub fn strip(&mut self, s: &Strip) -> DisplayList {
        let (w, h) = (s.width * PX, HEIGHT * PX);
        let mut list = DisplayList::new([w, h], 2.0);
        let out = &mut list.prims;
        let cy = h * 0.5;
        let lit = |b| s.lit == Some(b);
        let ink = if lit(Button::Play) { DARK } else { WHITE };
        let edge = Border { width: 1.3, color: if lit(Button::Play) { AMBER } else { Rgba::new(230, 238, 250, 150) } };
        out.push(disc(24.0, cy, 14.0, if lit(Button::Play) { AMBER } else { DARK.with_alpha(0.7) }, Some(edge), None));
        let icon = if s.plays { "icon:pause" } else { "icon:play" };
        out.push(Primitive::Image(Image { id: icon.into(), rect: Rect::new(16.0, cy - 8.0, 16.0, 16.0), tint: Some(ink) }));
        let (from, to) = bar(s.width);
        if let Some((text, true)) = &s.message {
            self.text(text, 14.0, 500, RED, from, cy - 9.5, w - from - 12.0, out);
        } else {
            let part = s.length.filter(|l| *l > 0.0).map(|l| (s.at / l).clamp(0.0, 1.0) as f32);
            let thick = if lit(Button::Bar) || s.held { 7.0 } else { 5.0 };
            let line = |x: f32, color| Primitive::Rect { rect: Rect::new(from, cy - thick * 0.5, x - from, thick), radii: Radii::all(thick * 0.5), fill: Fill::Solid(color), border: None, shadow: None };
            out.push(line(to, WHITE.with_alpha(0.22)));
            if let Some(p) = part {
                let x = from + (to - from) * p;
                if x - from > thick {
                    out.push(line(x, AMBER));
                }
                out.push(disc(x, cy, if lit(Button::Bar) || s.held { 8.5 } else { 6.0 }, WHITE, None, None));
            }
            let times = match s.length {
                Some(l) => format!("{} / {}", time(s.at), time(l)),
                None => time(s.at),
            };
            self.text(&times, 12.5, 500, if s.over { AMBER } else { WHITE }, to + 14.0, cy - 8.5, w - to - 34.0, out);
            // Beside the thing it is about: it plays, but something is missing.
            if let Some((text, _)) = &s.message {
                self.text(text, 9.5, 500, PALE, from, cy + 5.0, to - from, out);
            }
        }
        list.font_table_hash = Some(self.fonts.table_info().hash);
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_short() {
        assert_eq!([time(7.9), time(62.0), time(3723.0)], ["0:07", "1:02", "1:02:03"]);
    }

    #[test]
    fn the_picture_has_its_shape_and_the_strip_is_below_it() {
        for (w, h) in [(1280, 720), (720, 1280), (1000, 1000), (1280, 40), (16, 1280)] {
            let c = Card::Film(w, h);
            let ((at, size), (strip, half), sheet) = (c.film(), c.strip(), c.sheet() * EM);
            if w.min(h) > 40 {
                assert!((size.x / size.y - w as f32 / h as f32).abs() < 0.01);
            }
            assert!(at.y - size.y * 0.5 >= strip.y + half.y - 1e-5, "{w}x{h}: the strip hides nothing");
            assert!(at.y + size.y * 0.5 < sheet.y * 0.5 && strip.y - half.y > -sheet.y * 0.5 - 1e-5 && size.x < sheet.x);
        }
    }

    #[test]
    fn a_press_finds_what_is_drawn_there() {
        for width in [30.0, 42.0, 60.2] {
            assert_eq!(button_at(width, place(width, Button::Play, 0.0)), Some(Button::Play));
            for part in [0.0, 0.3, 1.0] {
                let at = place(width, Button::Bar, part);
                assert_eq!(button_at(width, at), Some(Button::Bar));
                assert!((part_at(width, at) - part).abs() < 1e-4);
            }
            assert_eq!(button_at(width, Vec2::new((width * 0.5 - 1.0) * EM, 0.0)), None, "the times");
        }
    }
}
