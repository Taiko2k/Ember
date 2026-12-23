//! What is on the screens of the sort gun: the picture of the file that is ready, with its place,
//! the mode and what a shot would do; its name; and around the model its input and three-dot button.

use underworld_proto::display::{Border, DisplayList, Fill, Image, Primitive, Radii, Rect, Rgba};
use glam::Vec2;

use super::super::object::{Body, DOTS_RADIUS_EM, EM, NODE_DROP_EM, NODE_RADIUS_EM, State};
use super::gizmo::port;
use super::{AMBER, CYAN, DARK, Dots, Glow, Kind, Look, PALE, PX, RED, WHITE, disc, vertical};

/// The corners of the screens, px.
const ROUND: f32 = 7.0;
/// Room around the frame for its glow and the input, px.
const ROOM: Vec2 = Vec2::new(36.0, 54.0);

#[derive(Clone, Debug, PartialEq)]
pub struct GunFace {
    /// Half of the picture, the name and the whole object, m.
    pub sizes: [Vec2; 3],
    pub name: String,
    /// "3 / 41".
    pub place: String,
    /// What a shot would do, or what is wrong.
    pub line: (String, bool),
    /// Or copies. None: it has no folder.
    pub moves: Option<bool>,
    /// Copies of the file were sent already.
    pub sent: bool,
    pub kind: Option<Kind>,
    /// Image id and size, px.
    pub picture: Option<(String, (u32, u32))>,
    /// Its input and button show.
    pub handles: bool,
    pub input: Glow,
    pub joins: bool,
    /// A grip would take it.
    pub lit: bool,
    pub dots: Dots,
    /// A picture of the gun itself, for a runtime without models, and half its size, m.
    pub flat: Option<(String, Vec2)>,
}

fn px(half_m: Vec2) -> Vec2 {
    half_m * 2.0 / EM * PX
}

impl Look {
    /// The picture, the name and the frame, each if it has changed since `old`.
    pub fn gun(&mut self, f: &GunFace, old: Option<&GunFace>) -> [Option<DisplayList>; 3] {
        if old == Some(f) {
            return [None, None, None];
        }
        let picture = |f: &GunFace| (f.sizes, f.place.clone(), f.line.clone(), f.moves, f.sent, f.kind, f.picture.clone());
        let frame = |f: &GunFace| (f.sizes, f.handles, f.input, f.joins, f.lit, f.dots, f.flat.clone(), f.moves);
        let mut out = [
            old.is_none_or(|o| picture(o) != picture(f)).then(|| self.gun_picture(f)),
            old.is_none_or(|o| (&o.name, o.sizes) != (&f.name, f.sizes)).then(|| self.gun_name(f)),
            old.is_none_or(|o| frame(o) != frame(f)).then(|| self.gun_frame(f)),
        ];
        for list in out.iter_mut().flatten() {
            list.font_table_hash = Some(self.fonts.table_info().hash);
        }
        out
    }

    fn gun_picture(&mut self, f: &GunFace) -> DisplayList {
        let size = px(f.sizes[0]);
        let mut list = DisplayList::new([size.x, size.y], 4.0);
        let (sheet, radii, out) = (Rect::new(0.0, 0.0, size.x, size.y), Radii::all(ROUND), &mut list.prims);
        out.push(Primitive::Rect { rect: sheet, radii, fill: Fill::Solid(DARK), border: None, shadow: None });
        out.push(Primitive::PushClip { rect: sheet, radii });
        if let Some((id, (w, h))) = &f.picture {
            // All of it, not cut off: this is what the user decides by.
            let shape = *w as f32 / (*h).max(1) as f32;
            let long = if shape > size.x / size.y { size.x.max(size.x / shape) } else { size.y.max(size.y * shape) };
            out.push(Primitive::Image(Image { id: id.clone(), rect: Rect::new((size.x - long) * 0.5, (size.y - long) * 0.5, long, long), tint: None }));
        } else if let Some(kind) = f.kind {
            let side = size.y * 0.5;
            out.push(Primitive::Image(Image { id: kind.icon().into(), rect: Rect::new((size.x - side) * 0.5, (size.y - side) * 0.47, side, side), tint: Some(kind.color()) }));
        } else {
            let side = size.y * 0.42;
            out.push(Primitive::Image(Image { id: if f.moves.is_some() { "icon:check" } else { "file:folder" }.into(), rect: Rect::new((size.x - side) * 0.5, (size.y - side) * 0.45, side, side), tint: Some(CYAN) }));
        }
        if let Some(moves) = f.moves {
            let (label, color) = if moves { ("MOVE", RED) } else { ("COPY", AMBER) };
            let wide = self.width(label, 8.5, 700) + 10.0;
            out.push(Primitive::Rect { rect: Rect::new(4.0, 4.0, wide, 13.0), radii: Radii::all(6.5), fill: Fill::Solid(DARK.with_alpha(0.86)), border: Some(Border { width: 1.2, color }), shadow: None });
            self.text(label, 8.5, 700, color, 9.0, 5.5, wide, out);
        }
        if !f.place.is_empty() {
            let wide = self.width(&f.place, 9.0, 700) + 10.0;
            let x = size.x - 4.0 - wide;
            out.push(Primitive::Rect { rect: Rect::new(x, 4.0, wide, 13.0), radii: Radii::all(6.5), fill: Fill::Solid(DARK.with_alpha(0.86)), border: None, shadow: None });
            self.text(&f.place, 9.0, 700, WHITE, x + 5.0, 5.0, wide, out);
        }
        if f.sent {
            out.push(disc(12.0, 26.0, 6.5, DARK.with_alpha(0.86), Some(Border { width: 1.0, color: AMBER }), None));
            out.push(Primitive::Image(Image { id: "icon:check".into(), rect: Rect::new(8.0, 22.0, 8.0, 8.0), tint: Some(AMBER) }));
        }
        let (line, bad) = &f.line;
        if !line.is_empty() {
            let lines = self.wrap(line, 8.8, size.x - 12.0, 2);
            let h = lines.len() as f32 * 11.0 + 5.0;
            out.push(Primitive::Rect { rect: Rect::new(0.0, size.y - h, size.x, h), radii: Radii::default(), fill: Fill::Solid(DARK.with_alpha(0.86)), border: None, shadow: None });
            for (i, l) in lines.iter().enumerate() {
                self.centered(l, 8.8, 600, if *bad { RED } else { WHITE }, 6.0, size.y - h + 2.0 + i as f32 * 11.0, size.x - 12.0, out);
            }
        }
        out.push(Primitive::PopClip);
        list
    }

    /// Only light text: its pane is part of the model.
    fn gun_name(&mut self, f: &GunFace) -> DisplayList {
        let size = px(f.sizes[1]);
        let mut list = DisplayList::new([size.x, size.y], 4.0);
        let em = (size.y * 0.58).min(12.0);
        self.centered(&f.name, em, 700, WHITE, 2.0, (size.y - em * 1.25) * 0.5, size.x - 4.0, &mut list.prims);
        list
    }

    fn gun_frame(&mut self, f: &GunFace) -> DisplayList {
        let half = f.sizes[2];
        let inner = px(half);
        // In the hand a picture of the gun from above is all that is on it.
        let flat = f.flat.as_ref().map(|(id, half)| (id, px(*half)));
        let room = flat.as_ref().map_or(inner, |f| f.1.max(inner));
        let size = room + ROOM * 2.0;
        let mut list = DisplayList::new([size.x, size.y], 2.0);
        let (c, out) = (size * 0.5, &mut list.prims);
        if let Some((id, s)) = flat {
            let long = s.max_element();
            out.push(Primitive::Image(Image { id: id.clone(), rect: Rect::new(c.x - long * 0.5, c.y - long * 0.5, long, long), tint: None }));
        }
        if !f.handles {
            return list;
        }
        let bottom = c.y + inner.y * 0.5;
        if f.lit || f.joins {
            // A light below it: around a gun a frame would look like a box.
            let color = if f.joins { CYAN } else { AMBER };
            let fill = vertical(&[(0.0, color.with_alpha(0.0)), (1.0, color.with_alpha(0.8))]);
            out.push(Primitive::Rect { rect: Rect::new(c.x - inner.x * 0.35, bottom - 7.0, inner.x * 0.7, 7.0), radii: Radii::all(3.0), fill, border: None, shadow: None });
        }
        let y = bottom + NODE_DROP_EM * PX;
        out.push(Primitive::Line { from: [c.x, bottom - 3.0], to: [c.x, y - NODE_RADIUS_EM * PX], width: 1.4, color: Rgba::new(223, 230, 240, 170) });
        port(c.x, y, f.input, f.moves.is_some(), false, true, out);
        let at = Body::new(Default::default(), Default::default(), half, State::Resting).dots_at() / EM * PX;
        let (x, y) = (c.x + at.x, c.y - at.y);
        let (fill, edge, ink) = match f.dots {
            Dots::Idle => (DARK.with_alpha(0.86), PALE, WHITE),
            Dots::Lit => (DARK, AMBER, AMBER),
            Dots::Open => (AMBER, AMBER, DARK),
        };
        out.push(disc(x, y, DOTS_RADIUS_EM * PX, fill, Some(Border { width: 1.3, color: edge }), None));
        for dy in [-5.0, 0.0, 5.0] {
            out.push(disc(x, y + dy, 1.5, ink, None, None));
        }
        list
    }
}
