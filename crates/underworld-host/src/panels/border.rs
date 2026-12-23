//! Fading slot outlines for placeholders and drop targets (FEATURES 2.23).

use std::collections::HashMap;

use underworld_layout::border::{fade_step, outline_half, srgb_to_linear};
pub use underworld_layout::border::BorderStyle;
use glam::{Mat4, Vec2, Vec3, Vec4};

use super::placement::WinPanel;
use crate::gfx::scene::BorderDraw;
use crate::xr::surface;

/// Quad margin past the outline; must match `BORDER_MARGIN` in shaders/common.glsl.
const MARGIN: f32 = 0.03;
/// Outlines stand this far (m) in front of their slot's plane, so the panels hanging off the
/// window's edges (controls, dock), which sit just in front of it, don't cut a piece out of them.
const BORDER_LIFT: f32 = 0.008;
pub const DEBUG_ENV: &str = "UNDERWORLD_DEBUG_BORDERS";

#[derive(Default)]
struct Slot {
    style: Option<BorderStyle>,
    opacity: f32,
    level: f32,
    want: Option<(BorderStyle, f32)>,
}

#[derive(Default)]
pub struct Borders {
    slots: HashMap<String, Slot>,
}

impl Borders {
    pub fn show(&mut self, key: &str, style: BorderStyle, opacity: f32) {
        self.slots.entry(key.to_owned()).or_default().want = Some((style, opacity));
    }

    pub fn update(&mut self, dt: f32) {
        self.slots.retain(|_, slot| {
            let want = slot.want.take();
            if let Some((style, opacity)) = want {
                slot.style = Some(style);
                slot.opacity = opacity.clamp(0.0, 1.0);
            }
            slot.level = fade_step(slot.level, want.is_some(), dt);
            slot.level > 0.0
        });
    }

    pub fn draw(&self, panels: &[WinPanel], out: &mut Vec<BorderDraw>) {
        for p in panels {
            let Some(slot) = self.slots.get(&p.key) else { continue };
            let [r, g, b] = slot.style.unwrap_or(BorderStyle::Normal).srgb().map(srgb_to_linear);
            let half = outline_half(Vec2::new(p.size.0, p.size.1));
            let (qw, qh) = (half.x + MARGIN, half.y + MARGIN);
            out.push(BorderDraw {
                model: Mat4::from_scale_rotation_translation(Vec3::new(qw, qh, qw), p.rot, p.pos + p.normal() * BORDER_LIFT),
                half: half.to_array(),
                half_angle: surface::half_angle(qw, p.curve_radius),
                color: Vec4::new(r, g, b, slot.level * slot.opacity),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fades_and_forgets() {
        let mut b = Borders::default();
        b.show("a", BorderStyle::Normal, 1.0);
        b.update(0.05);
        assert!((b.slots["a"].level - 0.5).abs() < 1e-5);
        b.update(0.05);
        assert!(b.slots["a"].level < 0.5);
        b.update(0.3);
        assert!(b.slots.is_empty());
    }
}
