//! An audio or video file that is open: its sheet, and the strip with the controls along the lower
//! edge. The strip is a panel of its own, so that the time and the bar can move without drawing
//! the rest again. The moving picture isn't drawn here: it lies on the sheet as a layer of its own
//! ([`crate::panels::film`]).

use glam::{Vec2, Vec3};
use underworld_proto::display::{Border, DisplayList, Fill, GlyphRun, Image, Primitive, Radii, Rect, Rgba, Shadow, Stop};

use super::super::object::EM;
use super::{AMBER, DARK, EXPANDED, Kind, Look, PALE, PX, View, WHITE, plate, vertical};

/// Of the strip below a film, em.
const HEIGHT: f32 = 5.2;
/// Around the picture, em: its corners stay inside the round ones of the sheet.
const EDGE: f32 = 0.6;
/// No narrower, so that the bar has room, em.
const LEAST: f32 = 30.0;
/// An audio file, em.
const CARD: Vec2 = Vec2::new(44.0, 16.0);
/// All round what is on it, and between the cover and the rest, px.
const SPACE: f32 = 24.0;
const COVER: f32 = CARD.y * PX - 2.0 * SPACE;
/// The strip of an audio file, px: right of the cover, down to the corner of the sheet. Left of
/// and above the controls is room for their light.
const SOUND: Vec2 = Vec2::new(CARD.x * PX - 2.0 * SPACE - COVER + 12.0, 78.0);
/// The tube that the light is in, and the bead at its head, px.
const TUBE: f32 = 10.0;
const BEAD: f32 = 6.5;
/// The bar can be hit this far above and below, and past its ends, px.
const REACH: Vec2 = Vec2::new(9.0, 20.0);
/// Lighter than the red of the move node, to be read.
const WRONG: Rgba = Rgba::new(255, 158, 148, 255);
const RIM: Rgba = Rgba::new(230, 238, 250, 255);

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
        let (sheet, size) = (self.sheet() * PX, self.strip_px());
        (Vec2::new(sheet.x - size.x, size.y - sheet.y) * 0.5 / PX * EM, size * 0.5 / PX * EM)
    }

    fn strip_px(self) -> Vec2 {
        match self {
            Card::Sound => SOUND,
            Card::Film(..) => Vec2::new(self.sheet().x, HEIGHT) * PX,
        }
    }

    fn places(self) -> Places {
        match self {
            // The button stands on the lower edge of the cover.
            Card::Sound => Places { play: Vec2::new(32.0, SOUND.y - SPACE - 20.0), radius: 20.0, from: 68.0, to: SOUND.x - SPACE },
            // To the right the three-dot button is close.
            Card::Film(..) => Places { play: Vec2::new(30.0, 22.0), radius: 15.0, from: 61.0, to: self.strip_px().x - 30.0 },
        }
    }

    /// Px in the strip of a point m from its centre.
    fn px(self, at: Vec2) -> Vec2 {
        Vec2::new(at.x, -at.y) / EM * PX + self.strip_px() * 0.5
    }

    /// What a point of the strip is, m from its centre.
    pub fn button_at(self, at: Vec2) -> Option<Button> {
        let (at, p) = (self.px(at), self.places());
        // The ends of the bar are easy to hit.
        if at.x < p.from - REACH.x {
            Some(Button::Play)
        } else if at.x <= p.to + REACH.x && (at.y - p.play.y).abs() <= REACH.y {
            Some(Button::Bar)
        } else {
            None
        }
    }

    /// The part of the bar left of a point.
    pub fn part_at(self, at: Vec2) -> f32 {
        let p = self.places();
        ((self.px(at).x - p.head(0.0)) / (p.head(1.0) - p.head(0.0))).clamp(0.0, 1.0)
    }

    /// The place of a button in the strip, m from its centre; of the bar this part.
    pub fn place(self, button: Button, part: f32) -> Vec2 {
        let p = self.places();
        let x = match button {
            Button::Play => p.play.x,
            Button::Bar => p.head(part),
        };
        let off = Vec2::new(x, p.play.y) - self.strip_px() * 0.5;
        Vec2::new(off.x, -off.y) / PX * EM
    }
}

/// Where things are in the strip, px. The bar is level with the middle of the play button.
struct Places {
    play: Vec2,
    radius: f32,
    from: f32,
    to: f32,
}

impl Places {
    /// The bead stays inside the round ends of the tube.
    fn head(&self, part: f32) -> f32 {
        let (from, to) = (self.from + TUBE * 0.5, self.to - TUBE * 0.5);
        from + (to - from) * part
    }
}

/// How much the controls glow, in steps: each step is one more drawing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Light {
    play: u8,
    bar: u8,
    /// The button was pressed just now.
    press: u8,
}

impl Light {
    const STEPS: f32 = 5.0;
}

/// Follows the hands softly.
#[derive(Clone, Copy, Debug, Default)]
pub struct Touch {
    /// A press would be on this.
    pub lit: Option<Button>,
    play: f32,
    bar: f32,
    press: f32,
    last: Option<f64>,
}

impl Touch {
    /// To light up, and for a press to fade, s.
    const RISE: f32 = 0.1;
    const FADE: f32 = 0.3;

    pub fn pressed(&mut self) {
        self.press = 1.0;
    }

    pub fn step(&mut self, now: f64, held: bool) {
        let dt = self.last.replace(now).map_or(0.0, |t| (now - t).max(0.0) as f32);
        let to = |v: f32, goal: f32| v + (goal - v).clamp(-dt / Self::RISE, dt / Self::RISE);
        self.play = to(self.play, if self.lit == Some(Button::Play) { 1.0 } else { 0.0 });
        self.bar = to(self.bar, if held { 1.0 } else if self.lit == Some(Button::Bar) { 0.6 } else { 0.0 });
        self.press = (self.press - dt / Self::FADE).max(0.0);
    }

    pub fn light(&self) -> Light {
        let step = |v: f32| (v * Light::STEPS).round() as u8;
        Light { play: step(self.play), bar: step(self.bar), press: step(self.press) }
    }
}

/// The controls. The panel is only drawn again when this changes.
#[derive(Clone, Debug, PartialEq)]
pub struct Strip {
    pub card: Card,
    pub plays: bool,
    pub over: bool,
    /// Seconds.
    pub at: f64,
    pub length: Option<f64>,
    /// The bar is in a hand.
    pub held: bool,
    pub light: Light,
    /// What is wrong, and whether it can't be played at all.
    pub message: Option<(String, bool)>,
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
                let r = Rect::new(sheet.x + SPACE, sheet.y + SPACE, COVER, COVER);
                if let Some((id, (w, h))) = &v.picture {
                    self.fitted(id, *w as f32 / (*h).max(1) as f32, r, 8.0, out);
                    out.push(pane(r, 8.0, Fill::None, RIM.with_alpha(0.28)));
                } else {
                    // Glass with the light of its kind in it.
                    let fill = Fill::Radial { center: [0.5, 1.0], radius: [0.95, 0.95], stops: stops(&[(0.0, tone.with_alpha(0.2)), (1.0, tone.with_alpha(0.035))]) };
                    out.push(pane(r, 8.0, fill, tone.with_alpha(0.45)));
                    let (cx, cy) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
                    out.push(Primitive::Image(Image { id: v.kind.icon().into(), rect: Rect::new(cx - 28.0, cy - 28.0, 56.0, 56.0), tint: Some(tone) }));
                }
                let x = r.right() + SPACE;
                let room = sheet.right() - x - SPACE;
                // The capitals begin level with the cover.
                let mut y = r.y - 5.0;
                let lines = self.two_lines(&v.name, 19.0, 600, room);
                let (size, step) = if lines.len() > 1 { (17.0, 21.0) } else { (19.0, 28.0) };
                for line in &lines {
                    self.text(line, size, 600, WHITE, x, y, room, out);
                    y += step;
                }
                if lines.len() > 1 {
                    y += 3.0;
                }
                let more = if v.size.is_empty() { v.label.clone() } else { format!("{} · {}", v.label, v.size) };
                self.text(&more, 13.0, 400, PALE, x, y, room, out);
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
        let (size, p) = (s.card.strip_px(), s.card.places());
        let mut list = DisplayList::new(size.into(), 2.0);
        let out = &mut list.prims;
        let failed = matches!(s.message, Some((_, true)));
        play_button(s, &p, failed, out);
        let (cy, room) = (p.play.y, p.to - p.from);
        if let Some((text, true)) = &s.message {
            // In place of the bar. What to do about it is on the button.
            let lines = self.two_lines(text, 13.0, 500, room);
            let top = cy - 8.5 * lines.len() as f32;
            for (i, line) in lines.iter().enumerate() {
                self.text(line, 13.0, 500, WRONG, p.from, top + 17.0 * i as f32, room, out);
            }
        } else {
            let part = s.length.filter(|l| *l > 0.0).map(|l| (s.at / l).clamp(0.0, 1.0) as f32);
            tube(s, &p, part, out);
            let y = cy + 7.8;
            let at = self.digits(&time(s.at), if s.over { AMBER } else { WHITE }, p.from, y, out);
            let end = s.length.map_or(0.0, |l| {
                let text = time(l);
                let used = self.lay_out(&text, TIMES, 500, 1e4, true).1;
                self.digits(&text, PALE, p.to - used, y, out)
            });
            // It plays, but something is missing.
            if let Some((text, _)) = &s.message {
                self.centered(text, 11.0, 500, WRONG, p.from + at + 8.0, y + 0.5, room - at - end - 16.0, out);
            }
        }
        list.font_table_hash = Some(self.fonts.table_info().hash);
        list
    }

    /// A time, which stays where it is when it counts; its width.
    fn digits(&mut self, text: &str, color: Rgba, x: f32, y: f32, out: &mut Vec<Primitive>) -> f32 {
        let (runs, width) = self.lay_out(text, TIMES, 500, 1e4, true);
        out.extend(runs.iter().map(|run| Primitive::Text(GlyphRun { origin: [run.origin[0] + x, run.origin[1] + y], color, ..run.clone() })));
        *width
    }

    /// Broken between words, the lines alike if both fit; else the first is full, and the second is
    /// still too long.
    fn two_lines(&mut self, text: &str, size: f32, weight: u16, room: f32) -> Vec<String> {
        if self.width(text, size, weight) <= room {
            return vec![text.into()];
        }
        let mut best = None;
        for i in text.match_indices([' ', '_', '-']).map(|(i, _)| i + 1) {
            let (first, second) = (self.width(text[..i].trim_end(), size, weight), self.width(&text[i..], size, weight));
            if first > room {
                break;
            }
            best = Some(i);
            if second <= room.min(first) {
                break;
            }
        }
        match best {
            Some(i) => vec![text[..i].trim_end().into(), text[i..].into()],
            None => vec![text.into()],
        }
    }
}

const TIMES: f32 = 12.5;

fn stops(of: &[(f32, Rgba)]) -> Vec<Stop> {
    of.iter().map(|&(at, color)| Stop { at, color }).collect()
}

/// With a thin rim.
fn pane(rect: Rect, radius: f32, fill: Fill, rim: Rgba) -> Primitive {
    Primitive::Rect { rect, radii: Radii::all(radius), fill, border: Some(Border { width: 1.0, color: rim }), shadow: None }
}

fn around(c: Vec2, r: f32) -> Rect {
    Rect::new(c.x - r, c.y - r, 2.0 * r, 2.0 * r)
}

fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    Rgba(std::array::from_fn(|i| (f32::from(a.0[i]) + (f32::from(b.0[i]) - f32::from(a.0[i])) * t).round() as u8))
}

/// A disc of glass with a light below it, which comes up under a hand and flares when pressed.
fn play_button(s: &Strip, p: &Places, failed: bool, out: &mut Vec<Primitive>) {
    let (lit, press) = (f32::from(s.light.play) / Light::STEPS, f32::from(s.light.press) / Light::STEPS);
    let (c, r) = (p.play, p.radius);
    let light = if failed { WRONG } else { AMBER };
    let halo = Shadow { offset: [0.0, 0.0], blur: 9.0, spread: 0.0, color: light.with_alpha((0.4 * lit + 0.4 * press).min(0.7)) };
    let edge = Border { width: 1.2, color: mix(if failed { WRONG.with_alpha(0.7) } else { RIM.with_alpha(0.5) }, light, lit.max(press)) };
    let round = |fill, border, shadow| Primitive::Rect { rect: around(c, r), radii: Radii::all(r), fill, border, shadow };
    out.push(round(Fill::Solid(DARK.with_alpha(0.6)), None, (lit + press > 0.0).then_some(halo)));
    let glow = [(0.0, light.with_alpha(0.2 + 0.4 * lit + 0.3 * press)), (1.0, mix(RIM.with_alpha(0.035), light.with_alpha(0.75), 0.12 * lit + 0.88 * press))];
    out.push(round(Fill::Radial { center: [0.5, 1.05], radius: [1.0, 1.0], stops: stops(&glow) }, Some(edge), None));
    // Both start it anew.
    let icon = if failed || s.over { "file:again" } else if s.plays { "file:pause" } else { "file:play" };
    out.push(Primitive::Image(Image { id: icon.into(), rect: around(c, r * 0.5), tint: Some(mix(WHITE, DARK, press)) }));
}

/// A tube of glass; the part that was played is light in it, brightest at its head, where a bead
/// of glass is.
fn tube(s: &Strip, p: &Places, part: Option<f32>, out: &mut Vec<Primitive>) {
    let lit = f32::from(s.light.bar) / Light::STEPS;
    let (cy, half) = (p.play.y, TUBE * 0.5);
    let groove = Rect::new(p.from, cy - half, p.to - p.from, TUBE);
    out.push(pane(groove, half, vertical(&[(0.0, Rgba::new(4, 6, 10, 235)), (1.0, Rgba::new(48, 56, 72, 150))]), RIM.with_alpha(0.3 + 0.25 * lit)));
    // Standing still it is dimmer.
    let power = if s.plays || s.held { 1.0 } else if s.over { 0.8 } else { 0.55 };
    if let Some(part) = part {
        let x = p.head(part);
        let inside = Rect::new(groove.x + 1.5, groove.y + 1.5, groove.w - 3.0, groove.h - 3.0);
        out.push(Primitive::PushClip { rect: inside, radii: Radii::all(inside.h * 0.5) });
        // It shines on a little past the head.
        let spill = 26.0 + 10.0 * lit;
        let near = Fill::Radial { center: [0.5, 0.5], radius: [0.5, 1.6], stops: stops(&[(0.0, AMBER.with_alpha(0.55 * power)), (1.0, AMBER.with_alpha(0.0))]) };
        out.push(Primitive::Rect { rect: Rect::new(x - spill, inside.y, 2.0 * spill, inside.h), radii: Radii::default(), fill: near, border: None, shadow: None });
        if x > inside.x {
            let glow = [(0.0, AMBER.with_alpha(0.3 * power)), (0.6, AMBER.with_alpha(0.62 * power)), (1.0, Rgba::new(255, 214, 160, 255).with_alpha(power))];
            let fill = Fill::Linear { from: [0.0, 0.0], to: [1.0, 0.0], stops: stops(&glow) };
            out.push(Primitive::Rect { rect: Rect::new(inside.x, inside.y, x - inside.x, inside.h), radii: Radii::default(), fill, border: None, shadow: None });
        }
        out.push(Primitive::PopClip);
    }
    // The room is reflected along its upper side.
    let y = groove.y + 2.6;
    out.push(Primitive::Line { from: [groove.x + half, y], to: [groove.right() - half, y], width: 0.8, color: WHITE.with_alpha(0.14) });
    if let Some(part) = part {
        let c = Vec2::new(p.head(part), cy);
        let r = BEAD + 2.5 * lit;
        let halo = Shadow { offset: [0.0, 0.0], blur: 7.0 + 5.0 * lit, spread: 1.0, color: AMBER.with_alpha((0.45 + 0.4 * lit) * power) };
        let glass = [(0.0, WHITE), (0.3, Rgba::new(255, 226, 186, 255)), (0.72, mix(Rgba::new(226, 148, 74, 255), AMBER, lit)), (1.0, mix(Rgba::new(150, 86, 36, 255), AMBER, lit))];
        let fill = Fill::Radial { center: [0.38, 0.3], radius: [0.8, 0.8], stops: stops(&glass) };
        out.push(Primitive::Rect { rect: around(c, r), radii: Radii::all(r), fill, border: Some(Border { width: 1.0, color: Rgba::new(255, 240, 220, 215) }), shadow: Some(halo) });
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
        for card in [Card::Sound, Card::Film(1280, 720), Card::Film(300, 1280)] {
            assert_eq!(card.button_at(card.place(Button::Play, 0.0)), Some(Button::Play));
            for part in [0.0, 0.3, 1.0] {
                let at = card.place(Button::Bar, part);
                assert_eq!(card.button_at(at), Some(Button::Bar));
                assert!((card.part_at(at) - part).abs() < 1e-4);
            }
            let half = card.strip().1;
            assert_eq!(card.button_at(Vec2::new(half.x - EM, 0.0)), None, "beside it, where the three-dot button is");
            assert_eq!(card.button_at(Vec2::new(0.0, 0.5 * EM - half.y)), None, "below the times");
        }
    }

    #[test]
    fn the_controls_of_a_sound_are_in_line_with_its_cover() {
        let (at, half) = Card::Sound.strip();
        let (sheet, p) = (Card::Sound.sheet() * PX, Card::Sound.places());
        // From px in the strip to px in the sheet.
        let corner = Vec2::new(at.x - half.x, -at.y - half.y) / EM * PX + sheet * 0.5;
        let (play, to) = (corner + p.play, corner.x + p.to);
        assert!((play.x - p.radius - (2.0 * SPACE + COVER)).abs() < 1e-2, "with the title");
        assert!((play.y + p.radius - (SPACE + COVER)).abs() < 1e-2, "stands on the lower edge");
        assert!((to - (sheet.x - SPACE)).abs() < 1e-2);
    }

    fn strip(card: Card) -> Strip {
        Strip { card, plays: true, over: false, at: 71.0, length: Some(4000.0), held: false, light: Light::default(), message: None }
    }

    #[test]
    fn every_state_is_a_valid_panel_and_the_times_stay_put() {
        let mut look = Look::new();
        let hash = underworld_ui::Fonts::embedded().table_info().hash;
        let long = "A MIDI file holds notes, not sound. Underworld can't play it".to_string();
        let mut ends = Vec::new();
        for card in [Card::Sound, Card::Film(1280, 720), Card::Film(300, 1280)] {
            for message in [None, Some((long.clone(), false)), Some((long.clone(), true))] {
                for (at, length) in [(0.0, None), (0.0, Some(0.0)), (71.0, Some(4000.0)), (4000.0, Some(4000.0))] {
                    let list = look.strip(&Strip { at, length, message: message.clone(), ..strip(card) });
                    crate::panels::module_panels::validate(&list, hash).unwrap();
                    for p in &list.prims {
                        if let Primitive::Text(run) = p {
                            let end = run.origin[0] + run.glyphs.last().map_or(0.0, |g| g.x);
                            assert!(end < card.strip_px().x - SPACE && run.origin[1] < list.size[1], "{message:?}");
                        }
                    }
                }
            }
            for at in [11.0, 48.0] {
                let list = look.strip(&Strip { at, ..strip(card) });
                ends.push(list.prims.iter().filter_map(|p| if let Primitive::Text(t) = p { Some((t.origin, t.glyphs.last()?.x)) } else { None }).collect::<Vec<_>>());
            }
        }
        assert!(ends.chunks(2).all(|c| c[0] == c[1]), "{ends:?}");
    }

    #[test]
    fn the_glow_comes_and_goes_in_a_few_steps_and_then_rests() {
        let mut t = Touch { lit: Some(Button::Bar), ..Default::default() };
        let mut drawn = 0;
        let mut run = |t: &mut Touch, from: f64, held| {
            for i in 0..90 {
                let was = t.light();
                t.step(from + f64::from(i) / 90.0, held);
                drawn += usize::from(t.light() != was);
            }
            t.light()
        };
        assert_eq!(run(&mut t, 0.0, false), Light { bar: 3, ..Default::default() });
        assert_eq!(run(&mut t, 1.0, true), Light { bar: 5, ..Default::default() });
        (t.lit, _) = (None, t.pressed());
        assert_eq!(run(&mut t, 2.0, false), Light::default());
        assert!(drawn <= 16, "{drawn}");
    }
}
