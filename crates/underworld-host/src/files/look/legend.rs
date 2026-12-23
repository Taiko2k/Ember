//! The control legend: both controllers as line drawings, with what their buttons do beside them.
//! Every button has its place and its lines whether it does something or not, so nothing moves.

use std::sync::Arc;

use underworld_proto::display::{Border, Image, Primitive, Rect, Rgba};
use glam::Vec2;

pub mod pads;

use super::{AMBER, CYAN, DARK, Look, PALE, WHITE, disc, plate, vertical};
use crate::input::hints::{Button, Hint, Way};
use crate::legend::{Part, Sheet, Side};

/// From the middle, for the right hand: the texts, the marks, the names and the controller. So the
/// buttons on its inner side are next to their names, and the strap of the Index is out of the way.
const TEXTS: f32 = 8.0;
const ROOM: f32 = 94.0;
const MARKS: f32 = TEXTS + ROOM + 17.0;
const NAMES: f32 = MARKS + 17.0;
const NAME_ROOM: f32 = 46.0;
/// The lines slant between the names and the controller.
const FROM: f32 = NAMES + NAME_ROOM + 30.0;
/// For how many more there are, behind the text of the only line.
const COUNT: f32 = 24.0;
const EDGE: f32 = 14.0;
const TOP: f32 = 12.0;
const FOOT: f32 = 32.0;
/// As many lines as any controller keeps, and what is between its buttons.
const LINES: usize = 14;
const BODY: f32 = LINES as f32 * LINE + 6.0 * 8.0;
/// Rather low, as the buttons are in the upper half of the controllers.
const DOWN: f32 = (BODY - pads::SIZE.y) * 0.8;
pub const SIZE: Vec2 = Vec2::new(2.0 * (FROM + pads::SIZE.x + EDGE), TOP + BODY + FOOT);

const BUTTONS: [Button; 6] = [Button::Trigger, Button::Grip, Button::Stick, Button::A, Button::B, Button::Menu];

const LINE: f32 = 17.0;
const TEXT: f32 = 13.5;
const NAME: f32 = 12.0;
const KEY: f32 = 11.5;

/// Where everything of one hand goes, px. Drawn as it is, and what the tests look at.
struct Plan {
    /// From the button to the name, for those that do something.
    leads: Vec<(Part, Vec<Vec2>)>,
    controls: Vec<(Part, Rect)>,
    names: Vec<(Part, Rect)>,
    /// None: how many more there are.
    marks: Vec<Option<(Way, Vec2)>>,
    texts: Vec<(String, Rect)>,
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
        let y = origin.y + SIZE.y - FOOT * 0.5;
        let signs = [(Way::Press, "press"), (Way::Hold, "hold"), (Way::DoubleHold, "double-tap, hold"), (Way::Release, "let go")];
        let wide: Vec<f32> = signs.iter().map(|s| 15.0 + self.width(s.1, KEY, 500)).collect();
        let mut x = origin.x + (SIZE.x - wide.iter().sum::<f32>() - 28.0 * 3.0) * 0.5;
        for ((way, text), wide) in signs.into_iter().zip(wide) {
            mark(way, Vec2::new(x, y), AMBER.with_alpha(0.8), out);
            self.text(text, KEY, 500, PALE.with_alpha(0.8), x + 15.0, y - KEY * 0.6, 140.0, out);
            x += wide + 28.0;
        }
    }

    fn plan(&mut self, side: &Side, hand: usize, origin: Vec2) -> Plan {
        let (pad, left) = (side.pad, hand == 0);
        // From the middle outwards, for either hand.
        let at = |x: f32, y: f32| origin + Vec2::new(SIZE.x * 0.5 + if left { -x } else { x }, TOP + y);
        let on = |x: f32, y: f32| at(FROM + x, DOWN + y);
        let parts = pad.parts();
        let mut plan = Plan { leads: Vec::new(), controls: Vec::new(), names: Vec::new(), marks: Vec::new(), texts: Vec::new() };
        let kept: Vec<usize> = parts.iter().map(|p| pad.lines(hand, *p)).collect();
        // What is more than the usual takes the free lines.
        let mut free = LINES.saturating_sub(kept.iter().sum());
        let rows: Vec<(Vec<&Hint>, usize)> = parts
            .iter()
            .zip(&kept)
            .map(|(part, kept)| {
                let hints: Vec<&Hint> = side.hints.iter().filter(|n| pad.part(hand, n.button) == Some(*part)).collect();
                let more = hints.len().saturating_sub(*kept).min(free);
                free -= more;
                (hints, kept + more)
            })
            .collect();
        let gap = (BODY - rows.iter().map(|r| r.1).sum::<usize>() as f32 * LINE) / parts.len() as f32;
        let mut y = gap * 0.5;
        for (&part, (hints, lines)) in parts.iter().zip(rows) {
            let control = pads::control(pad.model, part);
            let (spot, first) = (on(control.at.x, control.at.y), y + LINE * 0.5);
            plan.controls.push((part, Rect::new(spot.x - control.half.x, spot.y - control.half.y, control.half.x * 2.0, control.half.y * 2.0)));
            let wide = self.width(pad.name(hand, part), NAME, 700);
            // Next to the line, so on the outer end of their column.
            let inner = at(NAMES + NAME_ROOM - if left { 0.0 } else { wide }, first - NAME * 0.6);
            plan.names.push((part, Rect::new(inner.x, inner.y, wide, NAME * 1.2)));
            if !hints.is_empty() {
                let mut lead: Vec<Vec2> = control.way.iter().map(|p| on(p.0, p.1)).collect();
                if control.half.x == control.half.y && part != Part::Trigger {
                    // From the rim of a round one.
                    lead.insert(0, spot + (lead[0] - spot).normalize() * (control.half.x + 1.0));
                }
                lead.push(at(NAMES + NAME_ROOM + 5.0, first));
                plan.leads.push((part, lead));
            }
            // The last line says how many there is no room for; a single one does so behind its text.
            let shown = if hints.len() > lines { (lines - 1).max(1) } else { hints.len() };
            let more = hints.len() - shown;
            let single = more > 0 && lines == 1;
            let room = if single { ROOM - COUNT } else { ROOM };
            let more_line = (more > 0 && !single).then(|| (None, format!("+{more} more")));
            let all = hints[..shown].iter().map(|h| (Some(h.way), h.text.to_string()));
            for (i, (way, text)) in all.chain(more_line).enumerate() {
                let row = first + i as f32 * LINE;
                let wide = self.width(&text, TEXT, 600).min(room);
                let from = at(TEXTS + ROOM - if left { 0.0 } else { wide }, row - TEXT * 0.6);
                plan.marks.push(way.map(|w| (w, at(MARKS, row))));
                plan.texts.push((text, Rect::new(from.x, from.y, wide, TEXT * 1.2)));
            }
            if single {
                let (text, r) = (format!("+{more}"), plan.texts[plan.texts.len() - 1].1);
                let wide = self.width(&text, TEXT, 600);
                plan.marks.push(None);
                plan.texts.push((text, Rect::new(if left { r.right() + 5.0 } else { r.x - 5.0 - wide }, r.y, wide, r.h)));
            }
            y += lines as f32 * LINE + gap;
        }
        plan
    }

    fn legend_side(&mut self, side: &Side, hand: usize, origin: Vec2, out: &mut Vec<Primitive>) {
        let (pad, left) = (side.pad, hand == 0);
        let plan = self.plan(side, hand, origin);
        let from = SIZE.x * 0.5 + if left { -FROM - pads::SIZE.x } else { FROM } - (pads::SQUARE - pads::SIZE.x) * 0.5;
        let square = Rect::new(origin.x + from, origin.y + TOP + DOWN, pads::SQUARE, pads::SQUARE);
        let mut image = |id, tint| out.push(Primitive::Image(Image { id, rect: square, tint }));
        image(pads::id(pad.model, left, ""), None);
        let color = |part| {
            let down = BUTTONS.iter().any(|b| side.is_down(*b) && pad.part(hand, *b) == Some(part));
            let on = plan.leads.iter().any(|l| l.0 == part);
            (if down { AMBER } else if on { CYAN } else { PALE.with_alpha(0.45) }, on, down)
        };
        for (part, name) in [(Part::Trigger, "-trigger"), (Part::Grip, "-grip")] {
            image(pads::id(pad.model, left, name), Some(color(part).0));
        }
        let mut letter = pads::letter(pad.model);
        if left {
            letter.x = pads::SIZE.x - letter.x;
        }
        let x = square.x + (pads::SQUARE - pads::SIZE.x) * 0.5 + letter.x;
        self.centered(if left { "L" } else { "R" }, 12.0, 700, PALE.with_alpha(0.7), x - 10.0, square.y + letter.y - 7.2, 20.0, out);
        for (part, lead) in &plan.leads {
            for pair in lead.windows(2) {
                out.push(line(pair[0], pair[1], 1.2, color(*part).0.with_alpha(0.65)));
            }
        }
        for &(part, r) in &plan.controls {
            let (color, on, down) = color(part);
            if matches!(part, Part::Trigger | Part::Grip) {
                continue;
            }
            let (x, y) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
            out.push(disc(x, y, r.w * 0.5, if down { AMBER } else { DARK }, Some(Border { width: 1.6, color }), None));
            if matches!(part, Part::Low | Part::High) {
                self.centered(pad.name(hand, part), 9.0, 700, if down { DARK } else if on { WHITE } else { color }, x - 8.0, y - 5.4, 16.0, out);
            }
        }
        for &(part, r) in &plan.names {
            let (color, on, _) = color(part);
            self.text(pad.name(hand, part), NAME, 700, if on { WHITE } else { color }, r.x, r.y, NAME_ROOM + 4.0, out);
        }
        for (mark_, (text, r)) in plan.marks.iter().zip(&plan.texts) {
            if let Some((way, at)) = mark_ {
                mark(*way, *at, AMBER, out);
            }
            self.text(text, TEXT, 600, if mark_.is_some() { WHITE } else { PALE.with_alpha(0.7) }, r.x, r.y, r.w + 1.0, out);
        }
    }
}

#[cfg(test)]
mod tests;
