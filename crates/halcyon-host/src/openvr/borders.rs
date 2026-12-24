//! Window slot outlines (FEATURES 2.23) as world overlays. SteamVR gets no projection layer, so
//! each outline is four corners and four edges that share the look of MODE_BORDER in scene.frag.
//! Their textures never depend on the slot's size, so a slot can move and resize without a redraw.
use super::{
    math::{panel_to_overlay, pose},
    overlays::{BASE_PANELS, Item, Key, LIMIT, Texture},
    transfer::Transfers,
};
use crate::{
    gfx::{device::VkContext, scene::BorderDraw},
    xr::surface,
};
use anyhow::Result;
use ash::vk;
use glam::{Vec2, Vec3};

/// Half width (m) of a piece across the outline; the glow ends at 10 mm.
const REACH: f32 = 0.012;
/// Texels of a piece, without the gutter that keeps neighbouring levels out of the filter.
const CELL: u32 = 32;
const GUTTER: u32 = 2;
const STRIDE: u32 = CELL + 2 * GUTTER;
/// Opacity steps, stacked top to bottom in each texture. Baked in, because premultiplied colour
/// has to fade along with alpha.
const LEVELS: u32 = 20;
/// Sides of the outline each piece touches: x, y in -1..=1, y up.
const PIECES: [(i8, i8); 8] = [
    (-1, -1),
    (0, -1),
    (1, -1),
    (-1, 0),
    (1, 0),
    (-1, 1),
    (0, 1),
    (1, 1),
];

/// Same falloff as MODE_BORDER in scene.frag; `d` = metres from the outline.
fn glow(d: f32) -> f32 {
    let smooth = |a: f32, b: f32| {
        let t = ((d - a) / (b - a)).clamp(0., 1.);
        t * t * (3. - 2. * t)
    };
    (0.8 * (1. - smooth(0.0012, 0.0045)) + 0.35 * (1. - smooth(0., 0.010))).min(1.)
}

/// Distance from the outline at `p` (metres from the piece's centre, y up).
fn distance((sx, sy): (i8, i8), p: Vec2) -> f32 {
    // Metres outside each side; an edge piece is far from the sides it doesn't touch.
    let out = |s: i8, v: f32| if s == 0 { -1. } else { s as f32 * v };
    let q = Vec2::new(out(sx, p.x), out(sy, p.y));
    (q.max(Vec2::ZERO).length() + q.max_element().min(0.)).abs()
}

fn pixels(piece: (i8, i8)) -> Vec<u8> {
    let mut out = Vec::with_capacity((STRIDE * STRIDE * LEVELS * 4) as usize);
    let metres =
        |i: u32| (i as f32 + 0.5 - GUTTER as f32 - CELL as f32 * 0.5) * 2. * REACH / CELL as f32;
    for level in 1..=LEVELS {
        for y in 0..STRIDE {
            for x in 0..STRIDE {
                let p = Vec2::new(metres(x), -metres(y));
                let a = glow(distance(piece, p)) * level as f32 / LEVELS as f32;
                // SteamVR decodes 8-bit colour as sRGB, but not alpha.
                let c = if a <= 0.0031308 {
                    a * 12.92
                } else {
                    1.055 * a.powf(1. / 2.4) - 0.055
                };
                let [c, a] = [c, a].map(|v| (v * 255.).round() as u8);
                out.extend_from_slice(&[c, c, c, a]);
            }
        }
    }
    out
}

/// Texture bounds (u min, v min, u max, v max) of one opacity step, 1..=LEVELS.
fn bounds(level: u32) -> [f32; 4] {
    let (w, h) = (STRIDE as f32, (STRIDE * LEVELS) as f32);
    let top = ((level - 1) * STRIDE + GUTTER) as f32;
    [
        GUTTER as f32 / w,
        top / h,
        (GUTTER + CELL) as f32 / w,
        (top + CELL as f32) / h,
    ]
}

/// Centre and size (m, x along the arc) of a piece of an outline.
fn place((sx, sy): (i8, i8), half: Vec2) -> (Vec2, (f32, f32)) {
    let span = |s: i8, h: f32| {
        if s == 0 {
            2. * (h - REACH).max(0.001)
        } else {
            2. * REACH
        }
    };
    (
        half * Vec2::new(sx as f32, sy as f32),
        (span(sx, half.x), span(sy, half.y)),
    )
}

pub struct Borders([Texture; PIECES.len()]);

impl Borders {
    pub fn new(vk: &VkContext, transfer: &mut Transfers) -> Result<Self> {
        let extent = vk::Extent2D {
            width: STRIDE,
            height: STRIDE * LEVELS,
        };
        let mut textures = Vec::with_capacity(PIECES.len());
        for piece in PIECES {
            textures.push(transfer.upload(vk, extent, &pixels(piece))?);
        }
        Ok(Self(std::array::from_fn(|i| textures[i])))
    }

    /// Adds the outlines to `items` (panels, back to front). Overlays have no depth test, so an
    /// outline goes below the first panel nearer to `eye`: a carried window covers it.
    pub fn insert(&self, items: &mut Vec<Item>, borders: &[BorderDraw], eye: Vec3) {
        for (slot, b) in borders.iter().enumerate() {
            let level = (b.color.w * LEVELS as f32).round().min(LEVELS as f32) as u32;
            if level == 0 {
                continue;
            }
            if items.len() + PIECES.len() > LIMIT {
                break;
            }
            let (scale, rot, pos) = b.model.to_scale_rotation_translation();
            let radius = if b.half_angle > 0. {
                scale.x / b.half_angle
            } else {
                0.
            };
            let far = pos.distance(eye);
            let at = items
                .iter()
                .position(|i| {
                    matches!(i.key, Key::Panel(..)) && pose(i.params.pose).0.distance(eye) < far
                })
                .unwrap_or(items.len());
            let pieces = PIECES
                .iter()
                .zip(self.0)
                .enumerate()
                .map(|(n, (&piece, texture))| {
                    let (p, size) = place(piece, Vec2::from_array(b.half));
                    let mut params = panel_to_overlay(
                        pos + rot * surface::point(p.x, p.y, radius),
                        surface::tangent(rot, p.x, radius),
                        size,
                        radius,
                        (CELL, CELL),
                        texture.extent,
                    );
                    params.bounds = bounds(level);
                    Item {
                        key: Key::Border(slot, n),
                        params,
                        color: b.color.truncate(),
                        order: 0,
                        texture,
                        generation: 1,
                        exported: None,
                    }
                });
            items.splice(at..at, pieces);
        }
        for (i, item) in items.iter_mut().enumerate() {
            item.order = BASE_PANELS + i as u32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash::vk::Handle;
    use glam::{Mat4, Quat, Vec4};

    fn texture() -> Texture {
        Texture {
            image: vk::Image::from_raw(9),
            extent: vk::Extent2D {
                width: STRIDE,
                height: STRIDE * LEVELS,
            },
            format: vk::Format::R8G8B8A8_UNORM,
        }
    }
    fn panel(id: u64, z: f32) -> Item<'static> {
        Item {
            key: Key::Panel(id, 0),
            params: panel_to_overlay(
                Vec3::Z * z,
                Quat::IDENTITY,
                (1., 1.),
                0.,
                (1, 1),
                vk::Extent2D {
                    width: 1,
                    height: 1,
                },
            ),
            color: Vec3::ONE,
            order: 0,
            texture: texture(),
            generation: 1,
            exported: None,
        }
    }
    fn border(z: f32, radius: f32, opacity: f32) -> BorderDraw {
        let half = Vec2::new(0.5, 0.3);
        let q = half + Vec2::splat(0.03);
        BorderDraw {
            model: Mat4::from_scale_rotation_translation(
                Vec3::new(q.x, q.y, q.x),
                Quat::IDENTITY,
                Vec3::Z * z,
            ),
            half: half.to_array(),
            half_angle: surface::half_angle(q.x, radius),
            color: Vec4::new(0.2, 0.4, 1., opacity),
        }
    }

    #[test]
    fn carried_window_covers_the_outline() {
        let set = Borders([texture(); PIECES.len()]);
        // The slot's own window is just behind the outline, the carried one in front.
        let mut items = vec![panel(1, -1.51), panel(2, -1.2)];
        set.insert(&mut items, &[border(-1.5, 0., 0.35)], Vec3::ZERO);
        assert_eq!(items.len(), 10);
        assert_eq!(items[0].key, Key::Panel(1, 0));
        assert_eq!(items[9].key, Key::Panel(2, 0));
        assert!(items.windows(2).all(|w| w[0].order + 1 == w[1].order));
        assert_eq!(items[1].params.bounds, bounds(7)); // 0.35 of 20 steps
        assert_eq!(items[1].color, Vec3::new(0.2, 0.4, 1.));
    }

    #[test]
    fn faded_out_and_over_budget() {
        let set = Borders([texture(); PIECES.len()]);
        let mut items = vec![];
        set.insert(&mut items, &[border(-1., 0., 0.)], Vec3::ZERO);
        assert!(items.is_empty());
        items.extend((0..LIMIT as u64 - 7).map(|i| panel(i, -2.)));
        set.insert(&mut items, &[border(-1., 0., 1.)], Vec3::ZERO);
        assert_eq!(items.len(), LIMIT - 7);
    }

    #[test]
    fn pieces_meet_and_follow_the_curve() {
        let half = Vec2::new(0.5, 0.3);
        let span = |i: usize| {
            let (c, s) = place(PIECES[i], half);
            (c.x - s.0 * 0.5, c.x + s.0 * 0.5)
        };
        assert!((span(0).1 - span(1).0).abs() < 1e-6);
        assert!((span(1).1 - span(2).0).abs() < 1e-6);
        let set = Borders([texture(); PIECES.len()]);
        let mut items = vec![];
        set.insert(&mut items, &[border(-2., 2., 1.)], Vec3::ZERO);
        // Curved around the eye: both side edges are 2 m away and face it.
        for i in [3, 4] {
            let (p, r) = pose(items[i].params.pose);
            assert!((p.length() - 2.).abs() < 1e-4, "{p}");
            assert!((r * Vec3::Z).abs_diff_eq(-p / 2., 1e-4));
        }
    }

    #[test]
    fn texture_matches_the_shader() {
        let at = |piece: usize, x: u32, y: u32, level: u32| {
            let row = (level - 1) * STRIDE + GUTTER + y;
            let i = ((row * STRIDE + GUTTER + x) * 4) as usize;
            pixels(PIECES[piece])[i + 3]
        };
        let mid = CELL / 2;
        assert_eq!(at(1, 0, mid, LEVELS), 255); // on the bottom edge
        assert_eq!(at(1, 0, 0, LEVELS), 0); // past the glow
        assert!(at(1, 0, mid, LEVELS / 2).abs_diff(128) <= 1);
        // Top-right corner: the lines run left and down (row 0 is the top).
        assert_eq!(at(7, 0, mid, LEVELS), 255);
        assert_eq!(at(7, mid, CELL - 1, LEVELS), 255);
        assert_eq!(at(7, CELL - 1, mid, LEVELS), 0);
        assert_eq!(at(7, mid, 0, LEVELS), 0);
        assert_eq!(glow(0.010), 0.);
    }
}
