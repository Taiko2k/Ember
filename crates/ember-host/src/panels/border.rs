//! Window borders (FEATURES 2.23) and the resize glow (4.1) for the lasers layer. Callers say
//! each frame which slots show a border (`show`) and where a laser's glow sits (`glow`);
//! `update` fades them in (0.1 s) and out (0.22 s); `draw` builds the lasers-layer draws.
//! A border needs only the slot's panel, so it can be drawn before the window has an image.

use std::collections::HashMap;

use ember_layout::border::{fade_step, outline_half, perimeter_param, srgb_to_linear};
pub use ember_layout::border::BorderStyle;
use glam::{Mat4, Quat, Vec2, Vec3, Vec4};

use super::placement::WinPanel;
use crate::gfx::scene::BorderDraw;
use crate::xr::surface;

/// Quad margin past the outline; must match `BORDER_MARGIN` in shaders/common.glsl.
const MARGIN: f32 = 0.03;
/// Maximum simultaneous glows on one outline (two hands + the dock animation).
const MAX_GLOWS: usize = 3;
/// Dev switch: show the normal border on every dashboard tile.
pub const DEBUG_ENV: &str = "EMBER_DEBUG_BORDERS";

#[derive(Default)]
struct Slot {
    style: Option<BorderStyle>,
    opacity: f32,
    level: f32,
    last_style: Option<BorderStyle>,
    want: Option<(BorderStyle, f32)>,
    /// Border rect override in the panel's plane (centre offset, size in metres), e.g. a resize preview.
    rect: Option<(Vec2, Vec2)>,
    want_rect: Option<(Vec2, Vec2)>,
    glows: [Glow; MAX_GLOWS],
}

#[derive(Clone, Copy, Default)]
struct Glow {
    centre: f32,
    level: f32,
    want: bool,
}

#[derive(Default)]
pub struct Borders {
    slots: HashMap<String, Slot>,
}

impl Borders {
    /// Show a border on the slot with this panel key this frame, at `opacity` (0..1) times the fade.
    pub fn show(&mut self, key: &str, style: BorderStyle, opacity: f32) {
        self.slots.entry(key.to_owned()).or_default().want = Some((style, opacity));
    }

    /// Like `show`, but the border outlines `size` (metres) centred `centre` (metres) from the
    /// panel's centre, in the panel's plane, instead of the panel itself (a resize preview).
    pub fn show_rect(&mut self, key: &str, style: BorderStyle, opacity: f32, centre: Vec2, size: Vec2) {
        let s = self.slots.entry(key.to_owned()).or_default();
        s.want = Some((style, opacity));
        s.want_rect = Some((centre, size));
    }

    /// Put glow `index` (0..3, e.g. the hand) at `local`, the laser's position in the slot's plane
    /// (metres from the slot centre); it lands on the nearest point of the outline.
    pub fn glow(&mut self, key: &str, index: usize, local: Vec2, size: Vec2) {
        let s = self.slots.entry(key.to_owned()).or_default();
        if let Some(g) = s.glows.get_mut(index) {
            g.centre = perimeter_param(outline_half(size), local);
            g.want = true;
        }
    }

    /// Whether a glow is up on this slot (sticky hover, FEATURES 4.1).
    pub fn glow_showing(&self, key: &str, index: usize) -> bool {
        self.slots.get(key).and_then(|s| s.glows.get(index)).is_some_and(|g| g.level > 0.0)
    }

    /// Advance the fades; whatever was not requested since the last call fades out.
    pub fn update(&mut self, dt: f32) {
        self.slots.retain(|_, s| {
            let on = s.want.is_some();
            if let Some((style, opacity)) = s.want.take() {
                s.style = Some(style);
                s.last_style = Some(style);
                s.opacity = opacity.clamp(0.0, 1.0);
                s.rect = s.want_rect.take();
            }
            s.level = fade_step(s.level, on, dt);
            let mut any = s.level > 0.0;
            for g in &mut s.glows {
                g.level = fade_step(g.level, std::mem::take(&mut g.want), dt);
                any |= g.level > 0.0;
            }
            any
        });
    }

    /// Draws for the panels that have a border (in any state of fade).
    pub fn draw(&self, panels: &[WinPanel], out: &mut Vec<BorderDraw>) {
        for p in panels {
            let Some(s) = self.slots.get(&p.key) else { continue };
            let style = s.style.or(s.last_style).unwrap_or(BorderStyle::Normal);
            let [r, g, b] = style.srgb().map(srgb_to_linear);
            let alpha = s.level * s.opacity;
            let glows: Vec<(f32, f32)> = s.glows.iter().filter(|g| g.level > 0.0).map(|g| (g.centre, g.level)).collect();
            if alpha <= 0.0 && glows.is_empty() {
                continue;
            }
            let (pos, rot, size) = rect_frame(p, s.rect);
            let half = outline_half(size);
            let (qw, qh) = (half.x + MARGIN, half.y + MARGIN);
            out.push(BorderDraw {
                model: Mat4::from_scale_rotation_translation(Vec3::new(qw, qh, qw), rot, pos),
                half: half.to_array(),
                half_angle: surface::half_angle(qw, p.curve_radius),
                color: Vec4::new(r, g, b, alpha),
                glows,
            });
        }
    }
}

/// Position, rotation and size (metres) of the border's own frame: the panel's, or the
/// override rect placed on the panel's (possibly curved) surface.
fn rect_frame(p: &WinPanel, rect: Option<(Vec2, Vec2)>) -> (Vec3, Quat, Vec2) {
    match rect {
        None => (p.pos, p.rot, Vec2::new(p.size.0, p.size.1)),
        Some((c, size)) => (p.pos + p.rot * surface::point(c.x, c.y, p.curve_radius), surface::tangent(p.rot, c.x, p.curve_radius), size),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_override_moves_the_frame() {
        let p = WinPanel {
            key: "a".into(),
            window: "w".into(),
            popup_of: None,
            instance: ember_proto::windows::WindowInstance::Tile,
            pos: Vec3::new(0.0, 1.0, -1.0),
            rot: Quat::IDENTITY,
            size: (1.0, 0.5),
            source: [0.0, 0.0, 100.0, 50.0],
            radius_m: 0.0,
            curve_radius: 0.0,
            interactive: true,
        };
        assert_eq!(rect_frame(&p, None).2, Vec2::new(1.0, 0.5));
        let (pos, _, size) = rect_frame(&p, Some((Vec2::new(0.1, -0.05), Vec2::new(1.2, 0.5))));
        assert!((pos - Vec3::new(0.1, 0.95, -1.0)).length() < 1e-6);
        assert_eq!(size, Vec2::new(1.2, 0.5));
    }

    #[test]
    fn fades_and_forgets() {
        let mut b = Borders::default();
        b.show("a", BorderStyle::Normal, 1.0);
        b.update(0.05);
        assert!((b.slots["a"].level - 0.5).abs() < 1e-5);
        b.update(0.05); // not requested: fading out
        assert!(b.slots["a"].level < 0.5);
        b.update(0.3);
        assert!(b.slots.is_empty());
    }

    #[test]
    fn glow_sticks_to_the_outline() {
        let mut b = Borders::default();
        b.glow("a", 0, Vec2::new(0.0, -0.4), Vec2::new(0.6, 0.4));
        assert!(!b.glow_showing("a", 0));
        b.update(0.05);
        assert!(b.glow_showing("a", 0));
        let want = perimeter_param(outline_half(Vec2::new(0.6, 0.4)), Vec2::new(0.0, -0.4));
        assert_eq!(b.slots["a"].glows[0].centre, want);
    }
}
