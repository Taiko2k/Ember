//! The control legend: a simple dial for each hand, with what its buttons do beside it, in black on
//! a soft white. Every button has its place and its lines whether it does something or not, so
//! nothing moves.

use std::sync::Arc;

use halcyon_proto::display::{Border, Image, Primitive, Rect, Rgba};
use glam::Vec2;

pub mod pads;

use super::{Look, disc, plate, vertical};
use crate::input::hints::{Button, Hint, Way};
use crate::legend::{Part, Sheet, Side};
use pads::Band;

pub const SIZE: Vec2 = Vec2::new(692.0, 300.0);

/// From the middle, for the right hand: the dial, where the lines end, the marks and the texts.
const DIAL: f32 = 82.0;
const TO: f32 = 197.0;
const MARKS: f32 = 213.0;
const TEXTS: f32 = 228.0;
const ROOM: f32 = 109.0;
/// For how many more there are, behind the text of the only line.
const COUNT: f32 = 26.0;
/// The slanted part of a line ends here, and goes so far down for each px to the side: all of them
/// have the same angle.
const BEND: f32 = 190.0;
const SLOPE: f32 = 1.732;

const TOP: f32 = 11.0;
const BODY: f32 = 278.0;
/// Without a grip the texts end higher: level with the last button, and clear of the three dots.
const NO_GRIP: f32 = 70.6;
/// The upper face button is level with its text.
const MIDDLE: f32 = 147.4;
/// The names of trigger and grip are so far from the middle of the dial.
const NAMES: f32 = 100.0;
/// The key to the signs, above the lower edge.
const KEYS: f32 = 15.0;

const BUTTONS: [Button; 6] = [Button::Trigger, Button::Grip, Button::Stick, Button::A, Button::B, Button::Menu];

/// These come first, in this order; the others stay in theirs.
const WAYS: [Way; 7] = [Way::Up, Way::Down, Way::HoldDown, Way::Left, Way::Right, Way::UpDown, Way::LeftRight];

const LINE: f32 = 18.0;
const TEXT: f32 = 15.0;
const NAME: f32 = 13.0;
const KEY: f32 = 13.0;

const PAPER: [Rgba; 2] = [Rgba::new(233, 235, 237, 255), Rgba::new(221, 224, 227, 255)];
const EDGE: Rgba = Rgba::new(180, 186, 193, 255);
const DISC: Rgba = Rgba::new(243, 244, 245, 255);
const RIM: Rgba = Rgba::new(154, 161, 169, 255);
const FACE: Rgba = Rgba::new(227, 230, 232, 255);
const INK: Rgba = Rgba::new(21, 23, 27, 255);
const GREY: Rgba = Rgba::new(74, 81, 90, 255);
const IDLE: Rgba = Rgba::new(134, 141, 150, 255);
/// Outlines of what does nothing now, and of what does something.
const THIN: f32 = 1.8;
const STRONG: f32 = 2.4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shows {
    Idle,
    Active,
    Down,
}

impl Shows {
    fn color(self) -> Rgba {
        if self == Self::Idle { IDLE } else { INK }
    }
}

fn shows(side: &Side, hand: usize, part: Part) -> Shows {
    let on = |b: Button| side.pad.part(hand, b) == Some(part);
    if BUTTONS.iter().any(|b| side.is_down(*b) && on(*b)) {
        Shows::Down
    } else if side.hints.iter().any(|h| on(h.button)) {
        Shows::Active
    } else {
        Shows::Idle
    }
}

/// Where everything of one hand goes, px. Drawn as it is, and what the tests look at.
struct Plan {
    dial: Vec2,
    /// From the button to its texts, for those that do something.
    leads: Vec<(Part, Vec<Vec2>)>,
    controls: Vec<(Part, Rect)>,
    /// Of the trigger and the grip; the others have theirs on them.
    names: Vec<(Part, Rect)>,
    /// Where the first line of each part is, whether there is one or not.
    rows: Vec<(Part, f32)>,
    /// None: how many more there are.
    marks: Vec<Option<(Way, Vec2)>>,
    texts: Vec<(String, Rect)>,
}

fn line(from: Vec2, to: Vec2, width: f32, color: Rgba) -> Primitive {
    Primitive::Line { from: from.to_array(), to: to.to_array(), width, color }
}

/// The sign for a way to use a button, around its centre and at most 22 px wide.
fn mark(way: Way, at: Vec2, color: Rgba, out: &mut Vec<Primitive>) {
    const PEN: f32 = 2.2;
    const BAR: f32 = 5.2;
    let dot = |x: f32, r: f32| disc(at.x + x, at.y, r, color, None, None);
    // Its round ends are part of its length.
    let bar = |from: f32, long: f32| line(at + Vec2::X * (from + BAR * 0.5), at + Vec2::X * (from + long - BAR * 0.5), BAR, color);
    let mut arrow = |at: Vec2, d: Vec2, back: f32| {
        let tip = at + d * 6.5;
        out.push(line(at - d * back, tip, PEN, color));
        for side in [d.perp(), -d.perp()] {
            out.push(line(tip, tip - d * 4.0 + side * 4.0, PEN, color));
        }
    };
    match way {
        Way::Up => arrow(at, Vec2::NEG_Y, 6.0),
        Way::Down => arrow(at, Vec2::Y, 6.0),
        Way::Left => arrow(at, Vec2::NEG_X, 6.0),
        Way::Right => arrow(at, Vec2::X, 6.0),
        Way::UpDown => [Vec2::NEG_Y, Vec2::Y].into_iter().for_each(|d| arrow(at, d, 0.0)),
        Way::LeftRight => [Vec2::NEG_X, Vec2::X].into_iter().for_each(|d| arrow(at, d, 0.0)),
        Way::HoldDown => {
            arrow(at - Vec2::X * 5.5, Vec2::Y, 6.0);
            out.push(bar(1.0, 9.0));
        }
        Way::Press => out.push(dot(0.0, 4.2)),
        Way::Hold => out.push(bar(-8.0, 16.0)),
        Way::DoubleHold => out.extend([dot(-6.4, 3.6), bar(-0.5, 10.5)]),
        Way::Double => out.extend([dot(-4.6, 3.6), dot(4.6, 3.6)]),
        Way::Release => out.push(disc(at.x, at.y, 5.4, Rgba::TRANSPARENT, Some(Border { width: PEN, color }), None)),
    }
}

impl Look {
    pub(super) fn legend(&mut self, sheet: &Arc<Sheet>, origin: Vec2, out: &mut Vec<Primitive>) {
        let all = Rect::new(origin.x, origin.y, SIZE.x, SIZE.y);
        out.push(plate(all, vertical(&[(0.0, PAPER[0]), (1.0, PAPER[1])]), 1.5, EDGE));
        for (hand, side) in sheet.iter().enumerate() {
            self.legend_side(side, hand, origin, out);
        }
        // The key to the signs; the arrows need none. How wide a sign is, and where its text begins.
        let y = origin.y + SIZE.y - KEYS;
        let signs = [(Way::Press, "press", 8.4, 14.0), (Way::Hold, "hold", 16.0, 22.0), (Way::DoubleHold, "tap, hold", 20.0, 26.0), (Way::Release, "let go", 10.8, 16.0)];
        let wide: Vec<f32> = signs.iter().map(|s| s.3 + self.width(s.1, KEY, 500)).collect();
        let mut x = origin.x + (SIZE.x - wide.iter().sum::<f32>() - 14.0 * 3.0) * 0.5;
        for ((way, text, sign, from), wide) in signs.into_iter().zip(wide) {
            mark(way, Vec2::new(x + sign * 0.5, y), GREY, out);
            self.text(text, KEY, 500, GREY, x + from, y - KEY * 0.6, 140.0, out);
            x += wide + 14.0;
        }
    }

    fn plan(&mut self, side: &Side, hand: usize, origin: Vec2) -> Plan {
        let (pad, left) = (side.pad, hand == 0);
        // From the middle outwards, for either hand.
        let at = |x: f32, y: f32| origin + Vec2::new(SIZE.x * 0.5 + if left { -x } else { x }, y);
        let parts = pad.parts();
        let mut plan = Plan { dial: at(DIAL, MIDDLE), leads: Vec::new(), controls: Vec::new(), names: Vec::new(), rows: Vec::new(), marks: Vec::new(), texts: Vec::new() };
        let used: usize = parts.iter().map(|p| pad.lines(*p)).sum();
        let body = if parts.contains(&Part::Grip) { BODY } else { BODY - NO_GRIP };
        let gap = (body - used as f32 * LINE) / (parts.len() - 1) as f32;
        let mut top = TOP;
        for &part in parts {
            let lines = pad.lines(part);
            let row = top + LINE * 0.5;
            top += lines as f32 * LINE + gap;
            plan.rows.push((part, origin.y + row));

            // The button, and where its line leaves it.
            let (half, spot, from) = match pads::round(pad, part) {
                Some((spot, r)) => (Vec2::splat(r), spot, spot + Vec2::X * (r + 3.0)),
                None => {
                    let way = Vec2::new(1.0, if part == Part::Grip { 1.0 } else { -1.0 });
                    let ((half, up), end) = (pads::arc(), pads::arc_end());
                    let wide = self.width(pad.name(hand, part), NAME, 600);
                    let name = at(DIAL, MIDDLE + way.y * NAMES);
                    plan.names.push((part, Rect::new(name.x - wide * 0.5, name.y - NAME * 0.6, wide, NAME * 1.2)));
                    (half, Vec2::new(0.0, way.y * up), end * way)
                }
            };
            let center = at(DIAL + spot.x, MIDDLE + spot.y);
            plan.controls.push((part, Rect::new(center.x - half.x, center.y - half.y, half.x * 2.0, half.y * 2.0)));

            let mut hints: Vec<&Hint> = side.hints.iter().filter(|n| pad.part(hand, n.button) == Some(part)).collect();
            if hints.is_empty() {
                continue;
            }
            let y = MIDDLE + from.y;
            let mut lead = vec![at(DIAL + from.x, y)];
            if (row - y).abs() > 1.0 {
                lead.extend([at(BEND - (row - y).abs() / SLOPE, y), at(BEND, row)]);
            }
            lead.push(at(TO, row));
            plan.leads.push((part, lead));

            // The last line says how many there is no room for; a single one does so behind its text.
            let shown = if hints.len() > lines { (lines - 1).max(1) } else { hints.len() };
            let more = hints.len() - shown;
            let single = more > 0 && lines == 1;
            let room = if single { ROOM - COUNT } else { ROOM };
            let more_line = (more > 0 && !single).then(|| (None, format!("+{more} more")));
            // The directions of the stick always come in the same order.
            hints[..shown].sort_by_key(|h| WAYS.iter().position(|w| *w == h.way).unwrap_or(WAYS.len()));
            let all = hints[..shown].iter().map(|h| (Some(h.way), h.text.to_string()));
            for (i, (way, text)) in all.chain(more_line).enumerate() {
                let row = row + i as f32 * LINE;
                let wide = self.lay_out(&text, TEXT, 600, room, false).1;
                let from = at(TEXTS + if left { wide } else { 0.0 }, row - TEXT * 0.6);
                plan.marks.push(way.map(|w| (w, at(MARKS, row))));
                plan.texts.push((text, Rect::new(from.x, from.y, if single { room } else { ROOM }.min(wide), TEXT * 1.1)));
            }
            if single {
                let (text, r) = (format!("+{more}"), plan.texts[plan.texts.len() - 1].1);
                let wide = self.width(&text, TEXT, 600);
                plan.marks.push(None);
                plan.texts.push((text, Rect::new(if left { r.x - 6.0 - wide } else { r.right() + 6.0 }, r.y, wide, r.h)));
            }
        }
        plan
    }

    fn legend_side(&mut self, side: &Side, hand: usize, origin: Vec2, out: &mut Vec<Primitive>) {
        let pad = side.pad;
        let plan = self.plan(side, hand, origin);
        out.push(disc(plan.dial.x, plan.dial.y, pads::DIAL, DISC, Some(Border { width: 1.8, color: RIM }), None));
        for (part, lead) in &plan.leads {
            let width = if shows(side, hand, *part) == Shows::Down { 3.6 } else { 1.8 };
            out.extend(lead.windows(2).map(|p| line(p[0], p[1], width, INK)));
        }
        for &(part, r) in &plan.controls {
            let shows = shows(side, hand, part);
            let (x, y) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
            let Some((_, round)) = pads::round(pad, part) else {
                let rect = Rect::new(x - pads::HALF, y - pads::HALF, 2.0 * pads::HALF, 2.0 * pads::HALF);
                let mut band = |band, tint| out.push(Primitive::Image(Image { id: pads::id(part, band), rect, tint: Some(tint) }));
                band(Band::All, shows.color());
                match shows {
                    Shows::Idle => band(Band::Idle, FACE),
                    Shows::Active => band(Band::Active, FACE),
                    Shows::Down => {}
                }
                continue;
            };
            let (fill, sign) = if shows == Shows::Down { (INK, DISC) } else { (FACE, shows.color()) };
            let width = if shows == Shows::Idle { THIN } else { STRONG };
            out.push(disc(x, y, round, fill, Some(Border { width, color: shows.color() }), None));
            match part {
                Part::Stick => out.push(disc(x, y, round * 0.56, Rgba::TRANSPARENT, Some(Border { width, color: sign }), None)),
                Part::Menu => out.extend([-1.0, 0.0, 1.0].map(|d| {
                    let (half, y) = (round * 0.42, y + d * round * 0.36);
                    line(Vec2::new(x - half, y), Vec2::new(x + half, y), 1.6, sign)
                })),
                _ => {
                    let size = round * 1.2;
                    self.centered(pad.name(hand, part), size, 700, sign, x - round, y - size * 0.6, round * 2.0, out);
                }
            }
        }
        for &(part, r) in &plan.names {
            self.text(pad.name(hand, part), NAME, 600, shows(side, hand, part).color(), r.x, r.y, r.w + 1.0, out);
        }
        for (mark_, (text, r)) in plan.marks.iter().zip(&plan.texts) {
            if let Some((way, at)) = mark_ {
                mark(*way, *at, INK, out);
            }
            self.text(text, TEXT, 600, if mark_.is_some() { INK } else { GREY }, r.x, r.y, r.w + 0.01, out);
        }
    }
}

#[cfg(test)]
mod tests;
