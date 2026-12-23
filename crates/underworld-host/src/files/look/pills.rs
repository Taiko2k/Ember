//! Settings on a gizmo, large enough for a laser: rows of pills of which one is chosen, pills that
//! do something at once, and an on/off switch. The gizmo keeps what is set and where a row is; this
//! file only says where the parts of it are and draws them.

use underworld_proto::display::{Border, Fill, Image, Primitive, Radii, Rect, Rgba};

use super::{AMBER, CYAN, DARK, Look, PALE, WHITE};

/// Height of a row, and the room between two pills, px.
pub const HEIGHT: f32 = 30.0;
const GAP: f32 = 6.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PillState {
    pub chosen: bool,
    /// A press would meet it.
    pub lit: bool,
    /// It can't be chosen now.
    pub dim: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pill {
    pub label: String,
    /// Image id, in place of the label.
    pub icon: Option<&'static str>,
    /// Small, below the label: such as why it can't be chosen.
    pub below: Option<String>,
    pub state: PillState,
}

/// The `i`th of `count` equally wide pills in a row.
pub fn place(row: Rect, count: usize, i: usize) -> Rect {
    let wide = (row.w + GAP) / count.max(1) as f32;
    Rect::new(row.x + i as f32 * wide, row.y, wide - GAP, row.h)
}

fn colors(state: PillState) -> (Rgba, Rgba, Rgba) {
    match state {
        PillState { dim: true, lit, .. } => (WHITE.with_alpha(0.03), WHITE.with_alpha(if lit { 0.3 } else { 0.12 }), PALE.with_alpha(0.45)),
        PillState { lit: true, .. } => (AMBER.with_alpha(0.26), AMBER, WHITE),
        PillState { chosen: true, .. } => (CYAN.with_alpha(0.24), CYAN.with_alpha(0.9), WHITE),
        _ => (WHITE.with_alpha(0.08), WHITE.with_alpha(0.2), WHITE),
    }
}

impl Look {
    pub(in crate::files::look) fn pill(&mut self, p: &Pill, at: Rect, out: &mut Vec<Primitive>) {
        let (fill, edge, ink) = colors(p.state);
        out.push(Primitive::Rect { rect: at, radii: Radii::all(8.0), fill: Fill::Solid(fill), border: Some(Border { width: if p.state.lit || p.state.chosen { 1.6 } else { 1.0 }, color: edge }), shadow: None });
        if let Some(icon) = p.icon {
            let size = 18.0;
            out.push(Primitive::Image(Image { id: icon.into(), rect: Rect::new(at.x + (at.w - size) * 0.5, at.y + (at.h - size) * 0.5, size, size), tint: Some(ink) }));
            return;
        }
        let (size, up) = if p.below.is_some() { (11.5, 5.5) } else { (12.5, 0.0) };
        self.centered(&p.label, size, 700, ink, at.x + 3.0, at.y + (at.h - size * 1.3) * 0.5 - up, at.w - 6.0, out);
        if let Some(below) = &p.below {
            self.centered(below, 9.4, 600, PALE.with_alpha(0.85), at.x + 3.0, at.y + at.h * 0.5 + 1.0, at.w - 6.0, out);
        }
    }

    /// An on/off switch with its name on the left.
    pub(in crate::files::look) fn switch(&mut self, label: &str, state: PillState, at: Rect, out: &mut Vec<Primitive>) {
        let (on, lit) = (state.chosen, state.lit);
        let (w, h) = (34.0, 18.0);
        let track = Rect::new(at.right() - w, at.y + (at.h - h) * 0.5, w, h);
        self.text(label, 13.0, 700, if lit { AMBER } else { WHITE }, at.x, at.y + (at.h - 17.0) * 0.5, at.w - w - 4.0, out);
        let color = if lit { AMBER } else if on { CYAN } else { PALE };
        out.push(Primitive::Rect { rect: track, radii: Radii::all(h * 0.5), fill: Fill::Solid(if on { color.with_alpha(0.55) } else { DARK.with_alpha(0.8) }), border: Some(Border { width: 1.4, color }), shadow: None });
        let r = h * 0.5 - 3.5;
        let x = if on { track.right() - h * 0.5 } else { track.x + h * 0.5 };
        out.push(super::disc(x, track.y + h * 0.5, r, if on { WHITE } else { PALE }, None, None));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pills_fill_their_row_and_do_not_touch() {
        let row = Rect::new(10.0, 5.0, 300.0, HEIGHT);
        let all: Vec<Rect> = (0..5).map(|i| place(row, 5, i)).collect();
        assert!((all[0].x - row.x).abs() < 0.01 && (all[4].right() - row.right()).abs() < 0.01);
        assert!(all.windows(2).all(|p| (p[1].x - p[0].right() - GAP).abs() < 0.01));
    }
}
