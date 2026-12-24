//! The crop gizmo: a pane of glass with the picture and nothing else on it. The part that is kept
//! stands before the rest, which is darkened, in a frame that is pulled at its marks. All that can be
//! pressed floats beside the pane, at the depth of its front sheet, and moves and turns with it. Also
//! where all of that is, for hands and lasers.
//!
//! The panels are always as large as the largest pane needs, so that none has to be made anew while
//! the pane grows.

use halcyon_proto::display::{Border, DisplayList, Fill, Image, Primitive, Radii, Rect, Rgba, Shadow, Stop};
use glam::Vec2;

use super::super::crop::pane::{self, RIM, STEPS};
use super::super::crop::{Area, CONTROLS, Control, Crop, Handle, Turn};
use super::super::gizmo::{Gizmo, Value};
use super::super::object::{DOTS_RADIUS_EM, EM};
use super::board::rounded;
use super::gizmo::Face;
use super::{AMBER, CYAN, DARK, Dots, Look, MARGIN, PALE, PX, RADIUS, RED, View, WHITE, disc};

/// Between the pane and what floats above and below it, px.
const GAP: f32 = 20.0;
const LABEL: f32 = 42.0;
/// The main button.
const RUN: [f32; 2] = [176.0, 42.0];
/// On either side of the output node, px.
const NODE_ROOM: f32 = 26.0;
/// The tools: of each cell, of the crop switch, and around them.
const CELL: f32 = 38.0;
const SWITCH: f32 = 78.0;
const STRIP: f32 = 46.0;
const STRIP_PAD: f32 = 5.0;
const RULE: f32 = 13.0;
const STRIP_WIDTH: f32 = 2.0 * STRIP_PAD + 4.0 * CELL + RULE + SWITCH;
/// The buttons right of the pane: beyond its edge, and above its lower one, em.
pub(super) const DOTS: Vec2 = Vec2::new(3.0, 2.2);
pub(super) const SETTINGS_UP: f32 = 6.4;
/// Half of the front panel, px: with all that can float beside the pane.
const FRONT: Vec2 = Vec2::new(306.0, 270.0);
/// While a handle is pulled, the other parts are as strong as this.
const AWAY: f32 = 0.25;
/// How close to a corner, and to an edge, a hand has to be, px; with a laser, half as much again for
/// each metre.
const NEAR: [f32; 2] = [26.0, 17.0];
/// Length and thickness of what is drawn of a handle, px.
const BAR: [f32; 2] = [26.0, 5.0];

const BRIGHT: Rgba = Rgba::new(232, 246, 252, 255);

/// The strength that light needs here to look like `a` in a drawing program: colours blend in linear
/// light. And that of a shade.
fn light(a: f32) -> f32 {
    a.powf(1.8)
}

fn shade(a: f32) -> f32 {
    1.0 - (1.0 - a).powf(2.2)
}

#[derive(Clone, Debug, PartialEq)]
struct Picture {
    /// Image id.
    image: String,
    /// Of the real picture, as it is turned.
    size: [u32; 2],
    area: Area,
    /// Cropping.
    on: bool,
    result: [u32; 2],
    /// What the user should know, or how large all of it is, or the file's name; and whether it is a
    /// warning.
    note: (String, bool),
}

#[derive(Clone, Debug, PartialEq)]
pub struct CropFace {
    /// Px.
    pane: Vec2,
    picture: Option<Picture>,
    /// Of [`STEPS`].
    shown: u8,
    pulling: bool,
    strip: Option<f32>,
    /// What the hands are on.
    pub lit: Vec<Handle>,
}

/// About as wide as a text gets, and not less, px: places are needed where there are no fonts.
fn room_for(text: &str, size: f32) -> f32 {
    let em = |c: char| match c {
        ' ' | '.' | ',' | 'i' | 'l' | 'j' | '\'' => 0.32,
        'm' | 'w' | 'M' | 'W' => 0.95,
        '0'..='9' | '×' => 0.67,
        c if c.is_ascii_lowercase() => 0.62,
        c if c.is_ascii() => 0.72,
        _ => 1.0,
    };
    text.chars().map(em).sum::<f32>() * size
}

fn times([w, h]: [u32; 2]) -> String {
    format!("{w} × {h}")
}

impl CropFace {
    pub fn new(g: &Gizmo) -> Option<Self> {
        let p = g.pane.as_ref()?;
        let name = g.inputs.first().and_then(|i| if let Value::Files(f) = &i.value { f.first()?.file_name() } else { None }).unwrap_or_default().to_string_lossy();
        let picture = |c: &Crop| {
            let hint = c.wish().hint(&c.facts);
            let note = match hint {
                "" if c.result() != c.size => (format!("of {}", times(c.size)), false),
                "" => (name.to_string(), false),
                hint => (hint.to_owned(), c.wish().loses(&c.facts)),
            };
            Picture { image: c.image().0.clone(), size: c.size, area: c.area, on: c.on, result: c.result(), note }
        };
        Some(Self { pane: p.size, picture: g.crop.as_ref().map(picture), shown: p.shown(), pulling: p.pulling, strip: p.strip, lit: Vec::new() })
    }

    /// What its buttons say, for each of [`CONTROLS`].
    pub(super) fn labels(g: &Gizmo) -> Vec<String> {
        let Some(c) = &g.crop else { return Vec::new() };
        let label = |control: &Control| match control {
            Control::Run => c.verb(),
            Control::Switch => "Crop",
            Control::Turn(Turn::LEFT) => "Left",
            Control::Turn(Turn::RIGHT) => "Right",
            Control::Turn(Turn::FLIP) => "Flip",
            Control::Turn(_) => "Upside down",
            Control::Shape(_) | Control::Format(_) => "",
        };
        CONTROLS.iter().map(|c| label(c).into()).collect()
    }

    pub(super) fn sheet_px(&self) -> Vec2 {
        self.pane
    }

    pub fn loaded(&self) -> bool {
        self.picture.is_some()
    }

    /// From the upper left corner of the pane, like all that follow, px.
    fn picture_at(&self) -> Rect {
        let size = self.picture.as_ref().map_or(self.pane - 2.0 * RIM, |p| pane::picture_on(self.pane, p.size));
        let at = (self.pane - size) * 0.5;
        Rect::new(at.x, at.y, size.x, size.y)
    }

    fn kept(&self) -> Option<Rect> {
        let (p, c) = (self.picture_at(), self.picture.as_ref()?);
        let a = c.area;
        let one = Vec2::new(p.w / c.size[0] as f32, p.h / c.size[1] as f32);
        Some(Rect::new(p.x + a.x as f32 * one.x, p.y + a.y as f32 * one.y, a.w as f32 * one.x, a.h as f32 * one.y))
    }

    /// The size, and the note.
    fn words(&self) -> Option<(String, &(String, bool))> {
        self.picture.as_ref().map(|c| (times(c.result) + " px", &c.note))
    }

    /// Size and notes. Beside a narrow pane they start left of it: right of them is the node.
    fn label(&self) -> Option<Rect> {
        let (size, note) = self.words()?;
        let wide = (room_for(&size, 15.0).max(room_for(&note.0, 11.5).min(200.0)) + 24.0).min(self.pane.x * 0.5 + FRONT.x - NODE_ROOM);
        Some(Rect::new((self.pane.x * 0.5 - NODE_ROOM - wide).min(0.0), self.pane.y + GAP, wide, LABEL))
    }

    fn strip(&self) -> Rect {
        let y = self.strip.map_or(-GAP, |up| self.pane.y * 0.5 - up) - STRIP;
        Rect::new((self.pane.x - STRIP_WIDTH) * 0.5, y, STRIP_WIDTH, STRIP)
    }

    /// The lower edge of the tools above the middle of the pane, px.
    pub fn strip_up(&self) -> f32 {
        self.pane.y * 0.5 - self.strip().bottom()
    }

    /// Of [`CONTROLS`], if there is a picture.
    fn button(&self, i: usize) -> Option<Rect> {
        self.picture.as_ref()?;
        let s = self.strip();
        Some(match CONTROLS.get(i)? {
            // Beside a narrow pane it ends right of that.
            Control::Run => Rect::new((self.pane.x - RUN[0]).max(self.pane.x * 0.5 + NODE_ROOM), self.pane.y + GAP, RUN[0], RUN[1]),
            Control::Switch => Rect::new(s.right() - STRIP_PAD - SWITCH, s.y, SWITCH + STRIP_PAD, s.h),
            _ => Rect::new(s.x + STRIP_PAD + (i - 1) as f32 * CELL, s.y, CELL, s.h),
        })
    }

    /// Everything beside the pane, and which button it is, if it is one. `all`: also what doesn't
    /// show now.
    pub(super) fn asides(&self, all: bool) -> Vec<(Rect, Option<usize>)> {
        let mut out: Vec<_> = self.label().map(|r| (r, None)).into_iter().collect();
        if self.picture.is_some() && (all || self.shown > 0 && !self.pulling) {
            out.extend((0..CONTROLS.len()).filter_map(|i| Some((self.button(i)?, Some(i)))));
            // Under its buttons.
            out.push((self.strip(), None));
        }
        out
    }

    /// Where a point of the pane, given from its centre in m, is in the real picture, px.
    pub fn to_picture(&self, on: Vec2) -> [f64; 2] {
        let (at, p) = (Vec2::new(on.x, -on.y) / EM * PX + self.pane * 0.5, self.picture_at());
        let size = self.picture.as_ref().map_or([1; 2], |c| c.size);
        [f64::from((at.x - p.x) / p.w) * f64::from(size[0]), f64::from((at.y - p.y) / p.h) * f64::from(size[1])]
    }

    /// The other way.
    pub fn to_sheet(&self, at: [f64; 2]) -> Vec2 {
        let p = self.picture_at();
        let size = self.picture.as_ref().map_or([1; 2], |c| c.size);
        let at = Vec2::new(p.x + p.w * (at[0] / f64::from(size[0])) as f32, p.y + p.h * (at[1] / f64::from(size[1])) as f32) - self.pane * 0.5;
        Vec2::new(at.x, -at.y) / PX * EM
    }

    /// What of the frame is here, `away` m from the hand; and whether that is one of its marks, not
    /// only the line between them.
    pub fn handle_at(&self, on: Vec2, away: f32) -> Option<(Handle, bool)> {
        let c = self.picture.as_ref().filter(|c| c.on)?;
        let at = Vec2::new(on.x, -on.y) / EM * PX + self.pane * 0.5;
        let r = self.kept()?;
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
        (inside && c.area != Area::all(c.size)).then_some((Handle::INSIDE, false))
    }
}

fn gradient(from: [f32; 2], to: [f32; 2], stops: &[(f32, Rgba)]) -> Fill {
    Fill::Linear { from, to, stops: stops.iter().map(|&(at, color)| Stop { at, color }).collect() }
}

fn filled(rect: Rect, r: f32, fill: Fill, shadow: Option<Shadow>) -> Primitive {
    Primitive::Rect { rect, radii: Radii::all(r), fill, border: None, shadow }
}

fn edge(rect: Rect, r: f32, width: f32, color: Rgba) -> Primitive {
    Primitive::Rect { rect, radii: Radii::all(r), fill: Fill::None, border: Some(Border { width, color }), shadow: None }
}

fn grown(r: Rect, by: f32) -> Rect {
    Rect::new(r.x - by, r.y - by, r.w + 2.0 * by, r.h + 2.0 * by)
}

fn icon(id: &str, x: f32, y: f32, size: f32, tint: Rgba) -> Primitive {
    Primitive::Image(Image { id: id.into(), rect: Rect::new(x - size * 0.5, y - size * 0.5, size, size), tint: Some(tint) })
}

/// The renderer fits images into the middle of a square.
fn fitted(id: &str, p: Rect) -> Primitive {
    let long = p.w.max(p.h);
    Primitive::Image(Image { id: id.into(), rect: Rect::new(p.x + (p.w - long) * 0.5, p.y + (p.h - long) * 0.5, long, long), tint: None })
}

/// Makes everything weaker that was drawn since `from`.
fn fade(out: &mut [Primitive], by: f32) {
    let weak = |c: &mut Rgba| *c = c.with_alpha(by);
    for p in out {
        match p {
            Primitive::Rect { fill, border, shadow, .. } => {
                match fill {
                    Fill::None => {}
                    Fill::Solid(c) => weak(c),
                    Fill::Linear { stops, .. } | Fill::Radial { stops, .. } => stops.iter_mut().for_each(|s| weak(&mut s.color)),
                }
                border.iter_mut().for_each(|b| weak(&mut b.color));
                shadow.iter_mut().for_each(|s| weak(&mut s.color));
            }
            Primitive::Text(run) => weak(&mut run.color),
            Primitive::Image(i) => i.tint.iter_mut().for_each(weak),
            Primitive::Line { color, .. } => weak(color),
            _ => {}
        }
    }
}

impl Look {
    /// Back, middle and front sheet.
    pub(super) fn crop_sheets(&mut self, v: &View, f: &Face, c: &CropFace) -> [DisplayList; 3] {
        let largest = pane::largest_px();
        let halves = [largest * 0.5 + 40.0, largest * 0.5 + MARGIN * PX, FRONT];
        let [mut back, mut middle, mut front] = halves.map(|h| DisplayList::new([2.0 * h.x, 2.0 * h.y], 2.0));
        let [a, b, d] = halves.map(|h| h - c.pane * 0.5);
        let sheet = |o: Vec2| Rect::new(o.x, o.y, c.pane.x, c.pane.y);
        let radius = RADIUS * PX;

        let under = Shadow { offset: [0.0, 14.0], blur: 18.0, spread: -4.0, color: DARK.with_alpha(0.5) };
        back.prims.push(filled(sheet(a), radius, Fill::Solid(CYAN.with_alpha(light(0.13))), Some(under)));
        back.prims.push(edge(sheet(a), radius, 1.1, CYAN.with_alpha(light(0.55))));

        self.crop_pane(v, c, sheet(b), &mut middle.prims);
        self.ports(f, b, &mut middle.prims);

        if let Some(k) = c.kept().filter(|_| c.picture.as_ref().is_some_and(|p| p.on)) {
            self.crop_frame(c, d, Rect::new(d.x + k.x, d.y + k.y, k.w, k.h), &mut front.prims);
        }
        self.crop_asides(v, f, c, d, &mut front.prims);
        let hash = Some(self.fonts.table_info().hash);
        [&mut back, &mut middle, &mut front].into_iter().for_each(|l| l.font_table_hash = hash);
        [back, middle, front]
    }

    /// The glass, and the picture on it.
    fn crop_pane(&mut self, v: &View, c: &CropFace, r: Rect, out: &mut Vec<Primitive>) {
        let radius = RADIUS * PX;
        let glass = [(0.0, Rgba::new(207, 234, 245, 255).with_alpha(light(0.30))), (0.38, Rgba::new(159, 198, 216, 255).with_alpha(light(0.17))), (1.0, Rgba::new(22, 34, 46, 255).with_alpha(shade(0.42)))];
        out.push(filled(r, radius, gradient([0.0, 0.0], [0.55, 1.0], &glass), None));
        let sheen = [(0.0, light(0.34)), (0.22, light(0.10)), (0.23, 0.0)].map(|(at, a)| (at, WHITE.with_alpha(a)));
        out.push(filled(r, radius, gradient([0.0, 0.0], [1.0, 0.6], &sheen), None));

        let p = c.picture_at();
        let p = Rect::new(r.x + p.x, r.y + p.y, p.w, p.h);
        if let Some(pic) = &c.picture {
            out.push(rounded(grown(p, 1.2), 5.0, DARK.with_alpha(shade(0.55)), None));
            out.push(Primitive::PushClip { rect: p, radii: Radii::all(4.0) });
            // What is clear in the picture shows as this.
            out.push(rounded(p, 0.0, Rgba::new(58, 62, 70, 255), None));
            out.push(fitted(&pic.image, p));
            // All of it: what is kept stands before it.
            if pic.on {
                out.push(rounded(p, 0.0, DARK.with_alpha(shade(0.6)), None));
            }
            out.push(Primitive::PopClip);
            out.push(edge(grown(p, 1.6), 5.5, 0.9, WHITE.with_alpha(light(0.34))));
        } else {
            out.push(rounded(p, 5.0, DARK.with_alpha(shade(0.62)), None));
            out.push(edge(p, 5.0, 1.2, CYAN.with_alpha(light(0.45))));
            let (x, y) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
            out.push(icon("file:crop-large", x, y - 36.0, 58.0, CYAN.with_alpha(light(0.85))));
            let busy = v.face.as_ref().and_then(|f| f.busy.as_ref()).map(|b| b.1.as_str());
            for (text, size, weight, color, line) in [(busy.unwrap_or("Give it a picture"), 15.5, 700, WHITE, 26.0), (if busy.is_some() { "" } else { "Drop one here, or draw a line to its node" }, 11.5, 500, PALE, 46.0)] {
                let used = self.width(text, size, weight).min(p.w);
                self.on_line(text, size, weight, color, x - used * 0.5, y + line, p.w, out);
            }
        }
        rim(v, r, out);
    }

    /// The part that is kept, before the pane, with its marks.
    fn crop_frame(&mut self, c: &CropFace, o: Vec2, k: Rect, out: &mut Vec<Primitive>) {
        let Some(pic) = &c.picture else { return };
        let p = c.picture_at();
        out.push(filled(k, 0.0, Fill::Solid(Rgba::new(58, 62, 70, 255)), Some(Shadow { offset: [0.0, 5.0], blur: 14.0, spread: 0.0, color: Rgba::new(0, 0, 0, 230) })));
        out.push(Primitive::PushClip { rect: k, radii: Radii::default() });
        out.push(fitted(&pic.image, Rect::new(o.x + p.x, o.y + p.y, p.w, p.h)));
        out.push(Primitive::PopClip);
        if c.pulling {
            for i in [1.0, 2.0] {
                let (x, y) = (k.x + k.w * i / 3.0, k.y + k.h * i / 3.0);
                for (from, to) in [([x, k.y], [x, k.bottom()]), ([k.x, y], [k.right(), y])] {
                    out.push(Primitive::Line { from, to, width: 1.0, color: WHITE.with_alpha(light(0.45)) });
                }
            }
        }
        let inside = c.lit.contains(&Handle::INSIDE);
        out.push(edge(grown(k, 0.8), 0.0, 1.0, DARK.with_alpha(shade(0.45))));
        out.push(edge(k, 0.0, 1.4, if inside { AMBER } else { WHITE.with_alpha(0.9) }));
        for h in Handle::ALL {
            let (lit, corner) = (c.lit.contains(&h), h.x != 0 && h.y != 0);
            let side = if h.x == 0 { k.w } else { k.h };
            // Those in the middle of an edge only when a hand is near, and with room between the corners.
            let ink = if corner || lit { 1.0 } else if side < 4.0 * BAR[0] { 0.0 } else { f32::from(c.shown) / f32::from(STEPS) };
            if ink == 0.0 {
                continue;
            }
            let from = out.len();
            let grow = if lit { 1.35 } else { 1.0 };
            let thick = BAR[1] * grow;
            // Not over each other on a small part.
            let long = |side: f32| (BAR[0] * grow).min((side * 0.4).max(thick));
            // It lies around the edge.
            let place = |from: f32, side: f32, which: i8, size: f32| match which {
                -1 => from - thick * 0.5,
                1 => from + side + thick * 0.5 - size,
                _ => from + (side - size) * 0.5,
            };
            let mut bars = Vec::new();
            if h.y != 0 {
                bars.push((long(k.w), thick));
            }
            if h.x != 0 {
                bars.push((thick, long(k.h)));
            }
            let bars: Vec<Rect> = bars.into_iter().map(|(w, t)| Rect::new(place(k.x, k.w, h.x, w), place(k.y, k.h, h.y, t), w, t)).collect();
            // Dark around it, for bright pictures.
            out.extend(bars.iter().map(|r| rounded(grown(*r, 1.2), thick * 0.5 + 1.2, DARK.with_alpha(0.85), None)));
            out.extend(bars.iter().map(|r| rounded(*r, thick * 0.5, if lit { AMBER } else { WHITE }, None)));
            fade(&mut out[from..], ink);
        }
    }

    /// All that floats beside the pane.
    fn crop_asides(&mut self, v: &View, f: &Face, c: &CropFace, o: Vec2, out: &mut Vec<Primitive>) {
        let put = |r: Rect| Rect::new(o.x + r.x, o.y + r.y, r.w, r.h);
        if let (Some(r), Some((size, note))) = (c.label().map(put), c.words()) {
            out.push(rounded(r, 11.0, DARK.with_alpha(shade(0.68)), None));
            let (x, room) = (r.x + 12.0, r.w - 18.0);
            self.on_line(&size, 15.0, 700, WHITE, x, r.y + 18.0, room, out);
            self.on_line(&note.0, 11.5, 500, if note.1 { AMBER } else { PALE }, x, r.y + 33.5, room, out);
        }
        let from = out.len();
        // The three dots are always there.
        if let Some(dots) = v.dots {
            let (x, y) = (o.x + c.pane.x + DOTS.x * PX, o.y + c.pane.y - DOTS.y * PX);
            let ink = round(x, y, dots, out);
            out.extend([-5.0, 0.0, 5.0].map(|dy| disc(x, y + dy, 1.5, ink, None, None)));
        }
        if c.pulling {
            fade(&mut out[from..], AWAY);
        }
        if c.picture.is_none() || c.shown == 0 {
            return;
        }
        let from = out.len();
        if let Some((state, up)) = v.settings {
            let (x, y) = (o.x + c.pane.x + DOTS.x * PX, o.y + c.pane.y - up * PX);
            let ink = round(x, y, state, out);
            out.push(icon("file:sliders", x, y, 16.0, ink));
        }
        self.crop_strip(f, c, o, out);
        if let Some(r) = c.button(0).map(put) {
            self.crop_run(f, r, out);
        }
        fade(&mut out[from..], f32::from(c.shown) / f32::from(STEPS) * if c.pulling { AWAY } else { 1.0 });
    }

    fn crop_strip(&mut self, f: &Face, c: &CropFace, o: Vec2, out: &mut Vec<Primitive>) {
        let put = |r: Rect| Rect::new(o.x + r.x, o.y + r.y, r.w, r.h);
        let s = put(c.strip());
        let smoke = [(0.0, Rgba::new(46, 54, 69, 255).with_alpha(shade(0.8))), (1.0, Rgba::new(18, 22, 31, 255).with_alpha(shade(0.86)))];
        out.push(filled(s, 13.0, gradient([0.0, 0.0], [0.0, 1.0], &smoke), Some(Shadow { offset: [0.0, 5.0], blur: 10.0, spread: -2.0, color: DARK.with_alpha(0.5) })));
        out.push(edge(s, 13.0, 1.0, Rgba::new(230, 238, 250, 255).with_alpha(light(0.38))));
        for (i, control) in CONTROLS.iter().enumerate() {
            let (Some(r), lit) = (c.button(i).map(put), f.lit == Some(i)) else { continue };
            if *control == Control::Run {
                continue;
            }
            let cell = Rect::new(r.x + 1.0, r.y + 5.0, r.w - 2.0 - if *control == Control::Switch { STRIP_PAD } else { 0.0 }, r.h - 10.0);
            if lit {
                out.push(rounded(cell, 9.0, AMBER.with_alpha(light(0.24)), Some((1.4, AMBER))));
            }
            let y = s.y + s.h * 0.5;
            let id = match control {
                Control::Turn(Turn::LEFT) => "file:turn-left",
                Control::Turn(Turn::RIGHT) => "file:turn-right",
                Control::Turn(Turn::FLIP) => "file:flip",
                Control::Turn(_) => "file:flop",
                _ => "file:crop-tool",
            };
            if *control != Control::Switch {
                out.push(icon(id, r.x + CELL * 0.5, y, 20.0, if lit { AMBER } else { WHITE }));
                continue;
            }
            let on = c.picture.as_ref().is_some_and(|p| p.on);
            let color = if lit { AMBER } else if on { CYAN } else { PALE };
            out.push(Primitive::Line { from: [r.x - RULE * 0.5, s.y + 11.0], to: [r.x - RULE * 0.5, s.bottom() - 11.0], width: 1.0, color: WHITE.with_alpha(light(0.24)) });
            out.push(icon(id, r.x + 17.0, y, 19.0, color));
            let track = Rect::new(r.x + 36.0, y - 9.0, 34.0, 18.0);
            out.push(rounded(track, 9.0, if on { color.with_alpha(light(0.55)) } else { DARK.with_alpha(0.9) }, Some((1.4, color))));
            out.push(disc(track.x + if on { 25.0 } else { 9.0 }, y, 5.5, if on { WHITE } else { PALE }, None, None));
        }
    }

    /// The main button; while it works, how far that is.
    fn crop_run(&mut self, f: &Face, r: Rect, out: &mut Vec<Primitive>) {
        let lit = f.lit == Some(0);
        let under = Some(Shadow { offset: [0.0, 6.0], blur: 10.0, spread: -2.0, color: DARK.with_alpha(0.55) });
        if let Some((percent, text)) = &f.busy {
            out.push(filled(r, 11.0, Fill::Solid(Rgba::new(18, 22, 30, 255)), under));
            if let Some(p) = percent {
                out.push(Primitive::PushClip { rect: r, radii: Radii::all(11.0) });
                let done = Rect::new(r.x, r.y, r.w * f32::from((*p).min(100)) / 100.0, r.h);
                out.push(rounded(done, 0.0, CYAN.with_alpha(0.1), None));
                out.push(rounded(Rect::new(done.x, done.bottom() - 3.0, done.w, 3.0), 0.0, CYAN, None));
                out.push(Primitive::PopClip);
            }
            out.push(edge(r, 11.0, 1.2, CYAN.with_alpha(0.55)));
            let text = percent.map_or(text.clone(), |p| format!("{text}  ·  {p}%"));
            let used = self.width(&text, 12.5, 700).min(r.w - 16.0);
            self.on_line(&text, 12.5, 700, WHITE, r.x + (r.w - used) * 0.5, r.y + r.h * 0.5 + 0.364 * 12.5, r.w - 15.0, out);
            return;
        }
        out.push(filled(r, 11.0, Fill::Solid(if lit { AMBER } else { CYAN }), under));
        out.push(edge(Rect::new(r.x + 0.8, r.y + 0.8, r.w - 1.6, r.h - 1.6), 9.4, 1.0, WHITE.with_alpha(light(0.45))));
        let label = f.buttons.first().map_or("", |b| &b.0);
        let used = self.width(label, 15.5, 700);
        self.on_line(label, 15.5, 700, DARK, r.x + (r.w - used) * 0.5, r.y + r.h * 0.5 + 0.364 * 15.5, r.w, out);
    }
}

/// One of the buttons right of the pane; the colour of what is on it.
fn round(x: f32, y: f32, state: Dots, out: &mut Vec<Primitive>) -> Rgba {
    let (fill, edge, ink) = state.colors();
    out.push(disc(x, y, DOTS_RADIUS_EM * PX, fill, Some(Border { width: 1.3, color: edge }), None));
    ink
}

/// The edge of the glass, with light in two opposite corners.
fn rim(v: &View, r: Rect, out: &mut Vec<Primitive>) {
    let radius = RADIUS * PX;
    if let Some((action, pulse)) = v.drop_glow {
        let color = if action == super::Action::Copy { AMBER } else { RED };
        out.push(edge(grown(r, 1.0), radius + 1.0, 2.4, color.with_alpha(0.35 + 0.65 * f32::from(pulse) / 8.0)));
    }
    // It holds the edge on white.
    out.push(edge(grown(r, 0.9), radius + 0.9, 1.0, DARK.with_alpha(shade(0.38))));
    let marked = if v.joins { Some(CYAN) } else { v.lit.then_some(AMBER) };
    if let Some(color) = marked {
        return out.push(edge(r, radius, 1.8, color));
    }
    out.push(edge(r, radius, 1.3, BRIGHT.with_alpha(light(0.62))));
    for (corner, strong) in [(Rect::new(r.x - 2.0, r.y - 2.0, 14.0, 14.0), 1.0), (Rect::new(r.right() - 12.0, r.bottom() - 12.0, 14.0, 14.0), light(0.8))] {
        out.push(Primitive::PushClip { rect: corner, radii: Radii::default() });
        out.push(edge(r, radius, 1.8, WHITE.with_alpha(strong)));
        out.push(Primitive::PopClip);
    }
    let mut ray = |at: Rect, from: [f32; 2], to: [f32; 2], strong: f32| {
        let stops = [(0.0, strong), (0.5, strong * 0.3), (1.0, 0.0)].map(|(at, a)| (at, WHITE.with_alpha(a)));
        out.push(filled(at, 0.9, gradient(from, to, &stops), None));
    };
    ray(Rect::new(r.x + 12.0, r.y - 0.2, r.w * 0.45, 1.8), [0.0, 0.0], [1.0, 0.0], 1.0);
    ray(Rect::new(r.x - 0.2, r.y + 12.0, 1.8, r.h * 0.42), [0.0, 0.0], [0.0, 1.0], 1.0);
    let strong = light(0.8);
    ray(Rect::new(r.right() - 12.0 - r.w * 0.28, r.bottom() - 1.6, r.w * 0.28, 1.8), [1.0, 0.0], [0.0, 0.0], strong);
    ray(Rect::new(r.right() - 1.6, r.bottom() - 12.0 - r.h * 0.28, 1.8, r.h * 0.28), [0.0, 1.0], [0.0, 0.0], strong);
}

#[cfg(test)]
mod tests {
    use super::super::super::crop::pane::Pane;
    use super::*;

    fn face(size: [u32; 2], area: Area) -> CropFace {
        let c = Crop::made_up(size);
        let picture = Picture { image: c.image().0.clone(), size, area, on: true, result: [area.w, area.h], note: ("a rather long name of a photo.jpeg".into(), false) };
        CropFace { pane: pane::around(size), picture: Some(picture), shown: STEPS, pulling: false, strip: None, lit: vec![Handle::ALL[0]] }
    }

    const SHAPES: [[u32; 2]; 6] = [[4000, 3000], [3000, 4000], [300, 9000], [9000, 40], [16, 16], [12000, 9000]];

    #[test]
    fn places_on_the_sheet_and_in_the_picture_are_the_same_ones() {
        for size in SHAPES {
            let c = face(size, Area::all(size));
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
            // 1 cm beside it.
            assert_eq!(at(x + 110.0 * f64::from(h.x), y + 110.0 * f64::from(h.y)).map(|f| f.0), Some(h));
        }
        assert_eq!(at(1000.0, 900.0), Some((Handle { x: -1, y: 0 }, false)), "on the line between the marks");
        assert_eq!(at(2000.0, 1200.0), Some((Handle::INSIDE, false)));
        assert_eq!(at(400.0, 2600.0), None);
        // From two metres away they are larger.
        let beside = c.to_sheet([1000.0, 900.0]) - Vec2::new(0.024, 0.0);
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
    fn every_handle_is_on_the_pane_whatever_the_picture() {
        for size in SHAPES {
            let c = face(size, Area::all(size));
            for h in Handle::ALL {
                let on = c.to_sheet(Area::all(size).at(h));
                assert!((on.abs() * PX / EM).cmple(c.pane * 0.5 - RIM + 0.01).all(), "{size:?} {h:?}");
                // Along the edge of a very thin one a corner may be meant.
                let hit = c.handle_at(on, 0.0).unwrap();
                assert!(hit.1 && (hit.0 == h || h.x == 0 || h.y == 0), "{size:?} {h:?}: {hit:?}");
                // From the glass beside it, too.
                let beside = on + Vec2::new(f32::from(h.x), f32::from(-h.y)) * 12.0 / PX * EM;
                assert!(c.handle_at(beside, 0.0).is_some_and(|b| b.0 == h || h.x == 0 || h.y == 0), "{size:?} {h:?}");
            }
        }
    }

    #[test]
    fn what_floats_beside_any_pane_is_apart_and_on_the_front_panel() {
        for size in SHAPES {
            let mut c = face(size, Area { x: 0, y: 0, w: size[0] - 1, h: size[1] - 1 });
            for strip in [None, Some(208.0)] {
                c.strip = strip;
                let all = c.asides(true);
                assert_eq!(all.len(), CONTROLS.len() + 2);
                let (cx, cy) = (c.pane.x * 0.5, c.pane.y * 0.5);
                let round = |up: f32| Rect::new(c.pane.x + 17.0, c.pane.y - up * PX - 13.0, 26.0, 26.0);
                let node = Rect::new(cx - 11.0, c.pane.y + 11.0, 22.0, 42.0);
                // The strip itself is under its buttons.
                let mut apart: Vec<Rect> = all.iter().filter(|a| a.1.is_some() || a.0 != c.strip()).map(|a| a.0).collect();
                apart.extend([round(DOTS.y), round(SETTINGS_UP), node]);
                if strip.is_none() {
                    apart.push(Rect::new(0.0, 0.0, c.pane.x, c.pane.y));
                }
                for (i, a) in apart.iter().enumerate() {
                    assert!((a.x - cx).abs().max((a.right() - cx).abs()) <= FRONT.x && (a.y - cy).abs().max((a.bottom() - cy).abs()) <= FRONT.y, "{size:?} {a:?}");
                    assert!(apart[..i].iter().all(|b| a.x >= b.right() - 0.01 || b.x >= a.right() - 0.01 || a.y >= b.bottom() - 0.01 || b.y >= a.bottom() - 0.01), "{size:?} {i} {apart:?}");
                }
                assert!(all.iter().filter(|a| a.1.is_some()).all(|a| a.0.w >= 33.0 && a.0.h >= 30.0), "large enough for a laser");
            }
        }
    }

    #[test]
    fn only_the_size_shows_at_rest_and_while_a_handle_is_pulled() {
        let mut c = face([4000, 3000], Area::all([4000, 3000]));
        for (shown, pulling, count) in [(STEPS, false, CONTROLS.len() + 2), (0, false, 1), (STEPS, true, 1)] {
            (c.shown, c.pulling) = (shown, pulling);
            assert_eq!(c.asides(false).len(), count);
        }
        c.picture = None;
        assert!(c.asides(true).is_empty() && c.handle_at(Vec2::ZERO, 0.0).is_none());
        assert_eq!(Pane::default().size, pane::EMPTY);
    }

    #[test]
    fn texts_fit_the_room_that_is_left_for_them() {
        let mut look = Look::new();
        for (text, size, weight) in [("832 × 600 px", 15.0, 700), ("of 12000 × 10888", 11.5, 500), ("Clear parts become white", 11.5, 500), ("IMG_20261224.jpeg", 11.5, 500)] {
            let (room, used) = (room_for(text, size), look.width(text, size, weight));
            assert!(used <= room && room < used * 1.45, "{text}: {used} of {room}");
        }
    }

    #[test]
    fn cropping_off_has_no_handles() {
        let mut c = face([4000, 3000], Area::all([4000, 3000]));
        assert!(c.handle_at(c.to_sheet([0.0, 0.0]), 0.0).is_some());
        c.picture.as_mut().unwrap().on = false;
        assert_eq!(c.handle_at(c.to_sheet([0.0, 0.0]), 0.0), None);
    }
}
