//! The control legend: both controllers as line drawings, with what their buttons do beside them.
//! Every button has its place and its lines whether it does something or not, so nothing moves.

use std::sync::Arc;

use underworld_proto::display::{Border, Image, Primitive, Rect, Rgba};
use glam::Vec2;

use super::{AMBER, CYAN, DARK, Look, PALE, WHITE, disc, plate, vertical};
use crate::input::hints::{Button, Hint, Way};
use crate::legend::{Model, Part, Sheet, Side};

/// A controller, px, and the side of the square its drawing is in.
const PAD: Vec2 = Vec2::new(96.0, 220.0);
/// From the middle, for the right hand: the controller, the names, the marks and the texts.
const FROM: f32 = 4.0;
const NAMES: f32 = FROM + PAD.x + 16.0;
const MARKS: f32 = NAMES + 42.0;
const TEXTS: f32 = MARKS + 22.0;
const ROOM: f32 = 92.0;
const EDGE: f32 = 12.0;
const TOP: f32 = 10.0;
const FOOT: f32 = 24.0;
/// Height of the rows, with the controllers in the middle of it.
const BODY: f32 = 244.0;
const DOWN: f32 = (BODY - PAD.y) * 0.5;
pub const SIZE: Vec2 = Vec2::new(2.0 * (TEXTS + ROOM + EDGE), TOP + BODY + FOOT);

const BUTTONS: [Button; 6] = [Button::Trigger, Button::Grip, Button::Stick, Button::A, Button::B, Button::Menu];

const LINE: f32 = 15.0;
const TEXT: f32 = 12.5;
const NAME: f32 = 10.5;

/// Where a button is on the controller of the right hand, px, and its radius. The left one is the
/// mirror image.
fn place(model: Model, part: Part) -> (Vec2, f32) {
    let (x, y, r) = match (model, part) {
        (Model::Wand, Part::Menu) => (48.0, 78.0, 4.5),
        (Model::Wand, Part::Stick) => (48.0, 106.0, 14.0),
        (Model::Wand, Part::Trigger) => (67.0, 138.0, 4.0),
        (Model::Wand, Part::Grip) => (36.0, 170.0, 4.0),
        (Model::Generic, Part::Menu) => (48.0, 44.0, 4.5),
        (Model::Generic, Part::Stick) => (48.0, 70.0, 12.0),
        (_, Part::Trigger) => (50.0, 17.0, 4.0),
        (Model::Index, Part::Grip) => (48.0, 150.0, 4.0),
        (_, Part::Grip) => (28.0, 142.0, 4.0),
        (Model::Index, Part::High) => (35.0, 41.0, 7.0),
        (Model::Index, Part::Low) => (33.0, 59.0, 7.0),
        (Model::Index, Part::Stick) => (62.0, 80.0, 9.5),
        (Model::Index, Part::Menu) => (48.0, 103.0, 4.5),
        (_, Part::High) => (36.0, 43.0, 7.0),
        (_, Part::Low) => (28.0, 60.0, 7.0),
        (_, Part::Stick) => (61.0, 77.0, 11.0),
        (_, Part::Menu) => (40.0, 91.0, 4.5),
    };
    (Vec2::new(x, y), r)
}

/// The outline of a controller, by the end of its image id: `index-left`.
pub fn pad_svg(id: &str) -> Option<String> {
    let (model, hand) = id.split_once('-')?;
    let path = match model {
        "index" => "M22 37Q22 26 34 26H62Q74 26 74 37V97Q74 110 62 112H34Q22 110 22 97ZM35 26C35 9 57 4 62 26M43.500 66a5.500 5.500 0 00-11 0V88a5.500 5.500 0 0011 0ZM28 111C32 140 32 170 34 198Q35 210 48 210Q61 210 62 198C64 170 64 140 68 111M38 128h20q3 0 3 3l-2 50q0 3-3 3H40q-3 0-3-3l-2-50q0-3 3-3ZM74 42C100 62 98 158 62 198",
        "touch" => "M11 62a37 36 0 0174 0a37 36 0 01-74 0ZM33 29C33 6 62 2 68 32M25 90C29 130 30 160 31 196Q32 208 48 208Q64 208 65 196C66 160 68 130 72 90M27 124q7 0 7 7v22q0 7-7 7",
        "wand" => "M18 36a30 26 0 0160 0a30 26 0 01-60 0ZM34 38a14 10 0 0128 0a14 10 0 01-28 0ZM33 59C32 90 30 110 32 130L35 200Q36 210 48 210Q60 210 61 200L64 130C66 110 64 90 63 59M64 126Q76 132 63 152M33 160h5v20h-4",
        "generic" => "M18 58a30 30 0 0160 0V78a30 30 0 01-60 0ZM34 32C34 8 60 6 64 33M27 100C30 135 30 160 31 196Q32 208 48 208Q64 208 65 196C66 160 66 135 69 100M28 124q7 0 7 7v22q0 7-6 7",
        _ => return None,
    };
    let turn = if hand == "left" { "translate(220 0) scale(-1 1) " } else { "" };
    let x = (PAD.y - PAD.x) * 0.5;
    Some(format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 220 220'><path transform='{turn}translate({x} 0)' d='{path}' fill='none' stroke='#fff' stroke-width='1.6' stroke-linecap='round' stroke-linejoin='round'/></svg>"
    ))
}

fn drawing(model: Model, left: bool) -> String {
    let model = match model {
        Model::Index => "index",
        Model::Touch => "touch",
        Model::Wand => "wand",
        Model::Generic => "generic",
    };
    format!("file:pad-{model}-{}", if left { "left" } else { "right" })
}

fn line(from: Vec2, to: Vec2, width: f32, color: Rgba) -> Primitive {
    Primitive::Line { from: from.to_array(), to: to.to_array(), width, color }
}

/// The sign for a way to use a button, around its centre.
fn mark(way: Way, at: Vec2, color: Rgba, out: &mut Vec<Primitive>) {
    let mut arrow = |d: Vec2, from: f32| {
        let tip = at + d * 5.5;
        out.push(line(at - d * from, tip, 1.5, color));
        for side in [d.perp(), -d.perp()] {
            out.push(line(tip, tip - d * 3.0 + side * 3.0, 1.5, color));
        }
    };
    match way {
        Way::Up => arrow(Vec2::NEG_Y, 4.5),
        Way::Down => arrow(Vec2::Y, 4.5),
        Way::Left => arrow(Vec2::NEG_X, 5.0),
        Way::Right => arrow(Vec2::X, 5.0),
        Way::UpDown => [Vec2::NEG_Y, Vec2::Y].into_iter().for_each(|d| arrow(d, 0.0)),
        Way::LeftRight => [Vec2::NEG_X, Vec2::X].into_iter().for_each(|d| arrow(d, 0.0)),
        Way::HoldDown => {
            let at = at - Vec2::X * 5.0;
            let tip = at + Vec2::Y * 5.5;
            out.push(line(at - Vec2::Y * 4.5, tip, 1.5, color));
            for side in [-3.0, 3.0] {
                out.push(line(tip, tip + Vec2::new(side, -3.0), 1.5, color));
            }
            out.push(line(at + Vec2::X * 6.5, at + Vec2::X * 13.0, 4.0, color));
        }
        Way::Press => out.push(disc(at.x, at.y, 3.2, color, None, None)),
        Way::Hold => out.push(line(at - Vec2::X * 5.0, at + Vec2::X * 5.0, 4.0, color)),
        Way::DoubleHold => {
            out.push(disc(at.x - 7.0, at.y, 3.0, color, None, None));
            out.push(line(at, at + Vec2::X * 7.5, 4.0, color));
        }
        Way::Release => out.push(disc(at.x, at.y, 3.6, DARK, Some(Border { width: 1.5, color }), None)),
    }
}

impl Look {
    pub(super) fn legend(&mut self, sheet: &Arc<Sheet>, origin: Vec2, out: &mut Vec<Primitive>) {
        let all = Rect::new(origin.x, origin.y, SIZE.x, SIZE.y);
        out.push(plate(all, vertical(&[(0.0, Rgba::new(30, 36, 46, 245)), (1.0, Rgba::new(14, 17, 24, 250))]), 1.0, CYAN.with_alpha(0.45)));
        for (hand, side) in sheet.iter().enumerate() {
            self.legend_side(side, hand, origin, out);
        }
        // The key to the signs; the arrows need none.
        let y = origin.y + SIZE.y - FOOT + 4.0;
        let signs = [(Way::Press, "press"), (Way::Hold, "hold"), (Way::DoubleHold, "double-tap, hold"), (Way::Release, "let go")];
        let wide: Vec<f32> = signs.iter().map(|s| 14.0 + self.width(s.1, 10.0, 500)).collect();
        let mut x = origin.x + (SIZE.x - wide.iter().sum::<f32>() - 22.0 * 3.0) * 0.5;
        for ((way, text), wide) in signs.into_iter().zip(wide) {
            mark(way, Vec2::new(x, y + 7.0), AMBER.with_alpha(0.8), out);
            self.text(text, 10.0, 500, PALE.with_alpha(0.8), x + 12.0, y, 120.0, out);
            x += wide + 22.0;
        }
    }

    fn legend_side(&mut self, side: &Side, hand: usize, origin: Vec2, out: &mut Vec<Primitive>) {
        let (pad, left) = (side.pad, hand == 0);
        // From the middle outwards, for either hand.
        let at = |x: f32, y: f32| origin + Vec2::new(SIZE.x * 0.5 + if left { -x } else { x }, TOP + y);
        let middle = at(FROM + PAD.x * 0.5, BODY * 0.5);
        let square = Rect::new(middle.x - PAD.y * 0.5, middle.y - PAD.y * 0.5, PAD.y, PAD.y);
        out.push(Primitive::Image(Image { id: drawing(pad.model, left), rect: square, tint: Some(PALE.with_alpha(0.75)) }));
        let letter = at(FROM + PAD.x * 0.5, DOWN + 189.0);
        self.centered(if left { "L" } else { "R" }, 11.0, 700, PALE.with_alpha(0.6), letter.x - 10.0, letter.y, 20.0, out);

        let parts = pad.parts();
        // Hints of a part, and lines for it. What is more than the usual takes the free room.
        let mut free = (BODY / LINE) as usize - parts.iter().map(|p| pad.lines(hand, *p)).sum::<usize>().min((BODY / LINE) as usize);
        let rows: Vec<(Vec<&Hint>, usize)> = parts
            .iter()
            .map(|part| {
                let mut hints: Vec<&Hint> = side.hints.iter().filter(|n| pad.part(hand, n.button) == Some(*part)).collect();
                let kept = pad.lines(hand, *part);
                let more = hints.len().saturating_sub(kept).min(free);
                free -= more;
                hints.truncate(kept + more);
                (hints, kept + more)
            })
            .collect();
        let gap = (BODY - rows.iter().map(|r| r.1).sum::<usize>() as f32 * LINE) / parts.len() as f32;
        let mut y = gap * 0.5;
        for (&part, (hints, lines)) in parts.iter().zip(rows) {
            let (on, down) = (!hints.is_empty(), BUTTONS.iter().any(|b| side.is_down(*b) && pad.part(hand, *b) == Some(part)));
            let color = if down { AMBER } else if on { CYAN } else { PALE.with_alpha(0.28) };
            let (spot, r) = place(pad.model, part);
            let spot = spot + Vec2::Y * DOWN;
            let button = at(FROM + spot.x, spot.y);
            let first = y + LINE * 0.5;
            if on {
                // Level over the controller, so that it passes by the other buttons.
                let bend = at(FROM + PAD.x, spot.y);
                let faint = color.with_alpha(0.45);
                let begin = at(FROM + spot.x + r, spot.y);
                out.push(line(begin, bend, 1.0, faint));
                out.push(line(bend, at(NAMES - 4.0, first), 1.0, faint));
            }
            out.push(disc(button.x, button.y, r, if down { AMBER } else { DARK }, Some(Border { width: 1.6, color }), None));
            let name = pad.name(hand, part);
            if matches!(part, Part::Low | Part::High) {
                self.centered(name, 9.0, 700, if down { DARK } else if on { WHITE } else { color }, button.x - 8.0, button.y - 5.9, 16.0, out);
            }
            let ink = if on { WHITE } else { color };
            self.outwards(name, NAME, 700, ink, at(NAMES, first - 6.5), left, out);
            for (i, n) in hints.iter().enumerate() {
                let row = first + i as f32 * LINE;
                mark(n.way, at(MARKS + 8.0, row), AMBER, out);
                self.outwards(&n.text, TEXT, 600, WHITE, at(TEXTS, row - 8.0), left, out);
            }
            y += lines as f32 * LINE + gap;
        }
    }

    /// A text that begins at `at`, or ends there on the left side.
    #[allow(clippy::too_many_arguments)]
    fn outwards(&mut self, text: &str, size: f32, weight: u16, color: Rgba, at: Vec2, left: bool, out: &mut Vec<Primitive>) {
        let used = if left { self.width(text, size, weight).min(ROOM) } else { 0.0 };
        self.text(text, size, weight, color, at.x - used, at.y, ROOM + 1.0, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::hints::LONGEST;
    use crate::legend::Pad;
    use underworld_proto::display::DisplayList;
    use underworld_ui::Fonts;

    #[test]
    fn every_controller_has_a_drawing_with_its_buttons_apart() {
        for name in ["index", "touch", "generic", "steamvr:vive_controller"] {
            let pad = Pad::named(name).unwrap();
            for left in [true, false] {
                assert!(super::super::icon_svg(&drawing(pad.model, left)).is_some(), "{name}");
            }
            let spots: Vec<_> = pad.parts().iter().map(|p| place(pad.model, *p)).collect();
            for (i, a) in spots.iter().enumerate() {
                assert!(a.0.x - a.1 > 0.0 && a.0.x + a.1 < PAD.x && a.0.y + a.1 < PAD.y);
                for b in &spots[..i] {
                    assert!(a.0.distance(b.0) > a.1 + b.1, "{name}: {a:?} {b:?}");
                    assert!(a.0.y > b.0.y, "{name}: from top to bottom, or the lines cross");
                }
            }
        }
    }

    #[test]
    fn full_lines_fit_and_no_button_moves_when_they_go() {
        let (mut look, hash) = (Look::new(), Fonts::embedded().table_info().hash);
        assert!(look.width("Copy instead", TEXT, 600) < ROOM && look.width("Move instead", TEXT, 600) < ROOM && look.width("Drag to move", TEXT, 600) < ROOM);
        for name in ["index", "touch", "generic", "simple", "steamvr:knuckles", "steamvr:oculus_touch", "steamvr:vive_controller"] {
            let pad = Pad::named(name).unwrap();
            let note = |button, way| Hint { button, way, text: "m".repeat(LONGEST).into() };
            let mut notes = vec![note(Button::Trigger, Way::Press), note(Button::Grip, Way::Release), note(Button::A, Way::Press)];
            notes.extend([Way::Up, Way::Down, Way::HoldDown, Way::Right].map(|w| note(Button::Stick, w)));
            notes.extend([Way::Press, Way::Hold, Way::DoubleHold].map(|w| note(Button::B, w)));
            notes.extend([Way::Press, Way::Hold].map(|w| note(Button::Menu, w)));
            let mut names = Vec::new();
            for notes in [notes, Vec::new()] {
                let side = Side { pad, hints: notes, down: 1 << Button::Trigger as u8 };
                let mut list = DisplayList::new(SIZE.to_array(), 2.0);
                look.legend(&Arc::new([side.clone(), side]), Vec2::ZERO, &mut list.prims);
                list.font_table_hash = Some(hash);
                crate::panels::module_panels::validate(&list, hash).unwrap();
                let runs: Vec<_> = list.prims.iter().filter_map(|p| if let Primitive::Text(r) = p { Some(r) } else { None }).collect();
                for r in &runs {
                    let end = r.origin[0] + r.glyphs.last().map_or(0.0, |g| g.x);
                    assert!(r.origin[0] >= 0.0 && end < SIZE.x && r.origin[1] < SIZE.y, "{name}: {end}");
                }
                names.push(runs.iter().filter(|r| r.size == NAME && r.weight == 700).map(|r| r.origin).collect::<Vec<_>>());
            }
            assert_eq!(names[0], names[1], "{name}");
        }
    }
}
