//! Window border (FEATURES 2.23) and the resize glow that runs along it (4.1): the outline
//! 18 mm outside a window, a position along its perimeter, and the fade.
//!
//! Window-plane coordinates: metres from the window centre, +x right, +y up. On the curved
//! dashboard x is the arc length, so the outline follows the curve like the window does.

use crate::spec::*;
use glam::Vec2;

/// What a border marks. Colours are sRGB bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderStyle {
    /// A window's slot (amber, same as the resize glow).
    Normal,
    /// A drop preview that inserts a new slot (cool white-blue).
    Insertion,
    /// A drop preview that replaces the window in a slot (yellow).
    Replacement,
    /// The empty slot a release would fill (green).
    Target,
}

pub const BORDER_COLOR_NORMAL: [u8; 3] = GLOW_COLOR;
pub const BORDER_COLOR_INSERTION: [u8; 3] = [0xA8, 0xD8, 0xFF];
pub const BORDER_COLOR_TARGET: [u8; 3] = [0x5C, 0xE0, 0x7A];
pub const BORDER_COLOR_REPLACEMENT: [u8; 3] = [0xFF, 0xD2, 0x3F];

impl BorderStyle {
    pub fn srgb(self) -> [u8; 3] {
        match self {
            BorderStyle::Normal => BORDER_COLOR_NORMAL,
            BorderStyle::Insertion => BORDER_COLOR_INSERTION,
            BorderStyle::Replacement => BORDER_COLOR_REPLACEMENT,
            BorderStyle::Target => BORDER_COLOR_TARGET,
        }
    }
}

/// Half size of the outline for a slot of `size` metres (same as the resize glow's).
pub fn outline_half(size: Vec2) -> Vec2 {
    crate::interact::glow_outline(size).0
}

/// Length of the outline's perimeter.
pub fn perimeter(half: Vec2) -> f32 {
    4.0 * (half.x + half.y)
}

/// Position along the outline (metres, 0..perimeter) nearest to `p`. Starts at the bottom-left
/// corner and runs bottom, right, top, left (counter-clockwise).
pub fn perimeter_param(half: Vec2, p: Vec2) -> f32 {
    let c = p.clamp(-half, half);
    let (dx, dy) = (half.x - c.x.abs(), half.y - c.y.abs());
    if dx < dy {
        if c.x > 0.0 { 2.0 * half.x + (c.y + half.y) } else { 4.0 * half.x + 2.0 * half.y + (half.y - c.y) }
    } else if c.y > 0.0 {
        2.0 * half.x + 2.0 * half.y + (half.x - c.x)
    } else {
        c.x + half.x
    }
}

/// Shortest distance between two positions on a closed outline of length `len`.
pub fn perimeter_distance(len: f32, a: f32, b: f32) -> f32 {
    let d = (a - b).abs() % len;
    d.min(len - d)
}

/// Opacity moving towards on (1) or off (0): in 0.1 s, out 0.22 s.
pub fn fade_step(level: f32, on: bool, dt: f32) -> f32 {
    if on {
        (level + dt / GLOW_FADE_IN_SECS).min(1.0)
    } else {
        (level - dt / GLOW_FADE_OUT_SECS).max(0.0)
    }
}

pub fn srgb_to_linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outline_is_18mm_out_with_square_corners() {
        let h = outline_half(Vec2::new(0.6, 0.4));
        assert!((h.x - 0.318).abs() < 1e-6 && (h.y - 0.218).abs() < 1e-6);
        assert_eq!(GLOW_CORNER_RADIUS, 0.0);
    }

    #[test]
    fn perimeter_param_walks_the_outline() {
        let h = Vec2::new(0.3, 0.2);
        let l = perimeter(h);
        assert!((l - 2.0).abs() < 1e-6);
        assert!(perimeter_param(h, Vec2::new(-0.3, -0.2)).abs() < 1e-6);
        assert!((perimeter_param(h, Vec2::new(0.0, -0.5)) - 0.3).abs() < 1e-6); // bottom middle, outside
        assert!((perimeter_param(h, Vec2::new(0.9, 0.0)) - (0.6 + 0.2)).abs() < 1e-6); // right middle
        assert!((perimeter_param(h, Vec2::new(0.0, 0.3)) - (0.6 + 0.4 + 0.3)).abs() < 1e-6); // top middle
        assert!((perimeter_param(h, Vec2::new(-0.35, 0.0)) - (1.2 + 0.4 + 0.2)).abs() < 1e-6); // left middle
        // inside points snap to the nearest edge
        assert!((perimeter_param(h, Vec2::new(0.29, 0.0)) - 0.8).abs() < 1e-6);
        assert!((perimeter_distance(l, 0.05, l - 0.05) - 0.1).abs() < 1e-5);
    }

    #[test]
    fn fade_times() {
        let mut v = 0.0;
        for _ in 0..5 {
            v = fade_step(v, true, 0.02);
        }
        assert!((v - 1.0).abs() < 1e-5);
        let mut v = 1.0;
        for _ in 0..12 {
            v = fade_step(v, false, 0.02);
        }
        assert_eq!(v, 0.0);
        assert!(fade_step(1.0, false, 0.1) > 0.4);
    }

    #[test]
    fn styles_are_distinct() {
        assert_ne!(BorderStyle::Insertion.srgb(), BorderStyle::Replacement.srgb());
        assert_ne!(BorderStyle::Normal.srgb(), BorderStyle::Insertion.srgb());
        assert_eq!(BorderStyle::Normal.srgb(), GLOW_COLOR);
    }
}
