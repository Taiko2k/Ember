//! What is written on the photo printer's machine, as three sheets that lie on it: one in the
//! window, one on the controls and one on the cartridges. All sizes are those of the model.

use glam::{Vec2, Vec3};
use halcyon_models::photo_printer as at;
use halcyon_proto::display::{Border, DisplayList, Image, Primitive, Radii, Rect, Rgba};

use super::super::object::EM;
use super::super::printer::Flag;
use super::board::rounded;
use super::{AMBER, CYAN, DARK, Dots, Look, PALE, PX, RED, WHITE, disc, vertical};

#[derive(Clone, Debug, PartialEq)]
pub enum Window {
    Empty,
    /// It isn't set up, or has a question.
    Asks,
    /// `picture`: how it looks so far, if whoever makes it says so: image id and size, px.
    Develops { percent: Option<u8>, text: String, picture: Option<(String, (u32, u32))> },
}

/// A bay with an input.
#[derive(Clone, Debug, PartialEq)]
pub struct Bay {
    pub label: String,
    pub icon: &'static str,
    /// From the left.
    pub place: usize,
    /// How far its cartridge is up, of 24.
    pub up: u8,
    pub full: bool,
    /// The machine needs it.
    pub wanted: bool,
    pub dim: bool,
    pub lit: bool,
    pub flash: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Deck {
    pub window: Window,
    pub count: Flag,
    pub queue: Dots,
    pub print: Dots,
    pub dots: Dots,
    /// It isn't set up.
    pub off: bool,
    pub bays: Vec<Bay>,
}

/// The middle and half the size of the sheets on the controls and the cartridges, m.
const FRONT: (Vec2, Vec2) = (Vec2::new(-0.063, -0.029), Vec2::new(0.0245, 0.0705));
const TOP: (Vec2, Vec2) = (Vec2::new(-0.0025, 0.0945), Vec2::new(0.093, 0.0425));
/// The mark in the window is nearer to its glass.
const MARK_Z: f32 = 0.026;

impl Deck {
    /// Where its sheets are, for [`super::super::object::Body::place`].
    pub fn places(&self) -> [Vec3; 3] {
        let window = Vec3::from(at::WINDOW.0);
        [if self.window == Window::Asks { window.with_z(MARK_Z) } else { window }, FRONT.0.extend(at::FRONT + 0.0004), TOP.0.extend(at::CARTRIDGE_FRONT)]
    }
}

/// Px of the drawing for a metre.
const M: f32 = PX / EM;

/// From the machine to a sheet, px from its upper left corner.
fn on((middle, half): (Vec2, Vec2), p: [f32; 2]) -> Vec2 {
    Vec2::new(p[0] - middle.x + half.x, middle.y + half.y - p[1]) * M
}

fn image(id: &str, x: f32, y: f32, size: f32, tint: Rgba) -> Primitive {
    Primitive::Image(Image { id: id.into(), rect: Rect::new(x - size * 0.5, y - size * 0.5, size, size), tint: Some(tint) })
}

impl Look {
    /// The sheets that have changed, and all of them if there were none.
    pub fn deck(&mut self, d: &Deck, was: Option<&Deck>) -> [Option<DisplayList>; 3] {
        let same = |f: fn(&Deck) -> Deck| was.is_some_and(|w| f(w) == f(d));
        // What each does not show is left out of the comparison.
        let front = |d: &Deck| Deck { window: Window::Empty, bays: Vec::new(), ..d.clone() };
        let window = was.is_some_and(|w| w.window == d.window);
        let top = was.is_some_and(|w| w.bays == d.bays);
        [(!window).then(|| self.window(&d.window)), (!same(front)).then(|| self.controls(d)), (!top).then(|| self.bays(&d.bays))]
    }

    fn finished(&self, half: Vec2, sharp: f32, prims: Vec<Primitive>) -> DisplayList {
        let size = half * 2.0 * M;
        let mut list = DisplayList::new([size.x, size.y], sharp);
        list.prims = prims;
        list.font_table_hash = Some(self.fonts.table_info().hash);
        list
    }

    fn window(&mut self, w: &Window) -> DisplayList {
        let half = Vec2::from(at::WINDOW.1);
        let size = half * 2.0 * M;
        let mut out = Vec::new();
        let all = Rect::new(0.5, 0.5, size.x - 1.0, size.y - 1.0);
        match w {
            Window::Empty => out.push(rounded(Rect::new(0.0, 0.0, 1.0, 1.0), 0.0, Rgba::TRANSPARENT, None)),
            // Not as text, which has a largest size that it could reach near to the eyes.
            Window::Asks => out.push(image("file:question", size.x * 0.5, size.y * 0.5, 78.0, AMBER)),
            Window::Develops { percent, text, picture } => {
                let done = percent.map_or(0.0, |p| f32::from(p.min(100)) / 100.0);
                out.push(Primitive::PushClip { rect: all, radii: Radii::all(8.0) });
                out.push(rounded(all, 0.0, Rgba::new(13, 19, 26, 255), None));
                if let Some((id, (w, h))) = picture {
                    // The renderer fits it into the middle of a square; this one covers the sheet.
                    let (w, h) = ((*w).max(1) as f32, (*h).max(1) as f32);
                    let long = all.w * w.max(h) / w.min(h);
                    out.push(Primitive::Image(Image { id: id.clone(), rect: Rect::new((size.x - long) * 0.5, (size.y - long) * 0.5, long, long), tint: None }));
                } else {
                    // An empty sheet that gets lighter from below: nothing that could be taken for
                    // the picture.
                    let y = all.bottom() - all.h * done;
                    out.push(Primitive::Rect { rect: Rect::new(all.x, y, all.w, all.bottom() - y), radii: Radii::default(), fill: vertical(&[(0.0, Rgba::new(58, 92, 108, 255)), (1.0, Rgba::new(28, 42, 54, 255))]), border: None, shadow: None });
                    for k in 1..12 {
                        let y = all.y + all.h * k as f32 / 12.0;
                        out.push(Primitive::Line { from: [all.x, y], to: [all.right(), y], width: 0.8, color: CYAN.with_alpha(0.05) });
                    }
                    if percent.is_some() {
                        out.push(rounded(Rect::new(all.x, y - 1.2, all.w, 2.4), 1.2, Rgba::new(214, 246, 255, 255), None));
                    }
                    // What it is at: loading and printing look the same otherwise.
                    let lines = self.wrap(text, 11.0, all.w - 12.0, 3);
                    let mut y = all.y + 14.0;
                    for line in &lines {
                        self.centered(line, 11.0, 600, WHITE, all.x + 6.0, y, all.w - 12.0, &mut out);
                        y += 14.5;
                    }
                    if let Some(p) = percent {
                        self.centered(&format!("{p}%"), 20.0, 700, WHITE, all.x, y + 3.0, all.w, &mut out);
                    }
                }
                out.push(Primitive::PopClip);
                out.push(rounded(all, 8.0, Rgba::TRANSPARENT, Some((1.2, CYAN.with_alpha(0.5)))));
            }
        }
        self.finished(half, 2.0, out)
    }

    fn controls(&mut self, d: &Deck) -> DisplayList {
        let mut out = Vec::new();
        // The count.
        let (at, half) = (on(FRONT, at::COUNT.0), Vec2::from(at::COUNT.1) * M);
        if d.queue != Dots::Idle {
            let plate = Rect::new(at.x - half.x + 2.0, at.y - half.y + 2.0, half.x * 2.0 - 4.0, half.y * 2.0 - 4.0);
            out.push(rounded(plate, 5.0, if d.queue == Dots::Open { CYAN.with_alpha(0.22) } else { AMBER.with_alpha(0.16) }, Some((1.4, if d.queue == Dots::Open { CYAN } else { AMBER }))));
        }
        let (text, tone) = match d.count {
            Flag::Asks => ("?".to_owned(), AMBER),
            Flag::Failed => ("!".to_owned(), RED),
            Flag::Queue(n @ 0..100) => (n.to_string(), if n == 0 { PALE } else { WHITE }),
            Flag::Queue(_) => ("99+".to_owned(), WHITE),
        };
        self.centered(&text, 20.0, 700, tone, at.x - half.x, at.y - 12.5, half.x * 2.0, &mut out);
        // Print.
        let at = on(FRONT, at::PRINT.0);
        if d.print == Dots::Lit && !d.off {
            out.push(disc(at.x, at.y, at::PRINT.1 * M - 1.5, AMBER.with_alpha(0.2), Some(Border { width: 2.0, color: AMBER }), None));
        }
        let ink = if d.off { PALE.with_alpha(0.3) } else { WHITE };
        out.push(image("file:printer", at.x, at.y - 6.0, 19.0, ink));
        self.centered("PRINT", 9.0, 700, ink, at.x - 24.0, at.y + 5.5, 48.0, &mut out);
        // The menu.
        let at = on(FRONT, at::MENU.0);
        let r = at::MENU.1 * M - 4.6;
        match d.dots {
            Dots::Idle => {}
            Dots::Lit => out.push(disc(at.x, at.y, r, AMBER.with_alpha(0.2), Some(Border { width: 1.6, color: AMBER }), None)),
            Dots::Open => out.push(disc(at.x, at.y, r, AMBER, None, None)),
        }
        out.push(image("file:dots", at.x, at.y, 17.0, match d.dots { Dots::Idle => WHITE, Dots::Lit => AMBER, Dots::Open => DARK }));
        self.finished(FRONT.1, 3.0, out)
    }

    fn bays(&mut self, bays: &[Bay]) -> DisplayList {
        let mut out = Vec::new();
        for b in bays {
            let (middle, half) = if b.full { at::CARTRIDGE } else { at::PLATE };
            let x = at::BAYS[0] + at::BAYS[1] * b.place as f32;
            let y = at::BAYS[2] + at::LIFT * f32::from(b.up) / 24.0;
            let at = on(TOP, [x + middle[0], y + middle[1]]);
            let half = Vec2::from(half) * M;
            let ink = match b {
                _ if b.flash => RED,
                Bay { wanted: true, .. } | Bay { lit: true, .. } => AMBER,
                Bay { dim: true, .. } => PALE.with_alpha(0.3),
                Bay { full: true, .. } => WHITE,
                _ => PALE.with_alpha(0.75),
            };
            // The seams of a cartridge are at its right.
            let (icon, size, up, letters, down) = if b.full { (21.0, 10.0, 8.0, -3.0, 6.0) } else { (13.5, 9.0, 5.0, 0.0, 1.0) };
            out.push(image(b.icon, at.x + letters, at.y - up, icon, ink));
            let room = half.x * 2.0 - 6.0;
            let used = self.width(&b.label, size, 700);
            let size = if used <= room { size } else { (size * room / used * 4.0).floor() / 4.0 };
            self.centered(&b.label, size, 700, ink, at.x - half.x, at.y + down, half.x * 2.0, &mut out);
        }
        if out.is_empty() {
            out.push(rounded(Rect::new(0.0, 0.0, 1.0, 1.0), 0.0, Rgba::TRANSPARENT, None));
        }
        self.finished(TOP.1, 3.0, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bay(place: usize, label: &str, full: bool, up: u8) -> Bay {
        Bay { label: label.into(), icon: "file:prompt", place, up, full, wanted: false, dim: false, lit: false, flash: false }
    }

    #[test]
    fn everything_is_on_its_part_and_only_what_changes_is_drawn() {
        let mut look = Look::new();
        let mut d = Deck { window: Window::Develops { percent: Some(40), text: "Waiting for graphics memory".into(), picture: None }, count: Flag::Queue(120), queue: Dots::Open, print: Dots::Lit, dots: Dots::Lit, off: false, bays: vec![bay(0, "Prompt", true, 24), bay(1, "Model", true, 0), bay(2, "Picture", false, 0), bay(3, "Incomprehensible", false, 24)] };
        let all = look.deck(&d, None);
        for list in all.iter().flatten() {
            crate::panels::module_panels::validate(list, look.fonts.table_info().hash).unwrap();
            for p in &list.prims {
                let (x, right, y, bottom) = match p {
                    Primitive::Text(t) => (t.origin[0], t.origin[0] + t.glyphs.last().map_or(0.0, |g| g.x), t.origin[1] - 8.0, t.origin[1]),
                    Primitive::Image(i) => (i.rect.x, i.rect.right(), i.rect.y, i.rect.bottom()),
                    _ => continue,
                };
                assert!(x >= 0.0 && y >= 0.0 && right <= list.size[0] && bottom <= list.size[1], "{p:?} on {:?}", list.size);
            }
        }
        assert!(all.iter().all(Option::is_some));
        let was = d.clone();
        assert!(look.deck(&d, Some(&was)).iter().all(Option::is_none));
        d.window = Window::Develops { percent: Some(41), text: "Waiting for graphics memory".into(), picture: None };
        assert_eq!(look.deck(&d, Some(&was)).map(|l| l.is_some()), [true, false, false]);
        d = Deck { count: Flag::Failed, ..was.clone() };
        assert_eq!(look.deck(&d, Some(&was)).map(|l| l.is_some()), [false, true, false]);
        d = Deck { bays: vec![bay(0, "Prompt", true, 23)], ..was.clone() };
        assert_eq!(look.deck(&d, Some(&was)).map(|l| l.is_some()), [false, false, true]);
    }
}
