use super::{
    math::panel_to_overlay,
    overlays::{BASE_PANELS, Item, Key, Texture},
    transfer::Transfers,
};
use crate::{gfx::device::VkContext, runtime::Pointer};
use anyhow::Result;
use ash::vk;
use glam::{Mat3, Quat, Vec3};

fn laser_quad(origin: Vec3, dir: Vec3, len: f32, eye: Vec3) -> (Vec3, Quat) {
    let mid = origin + dir * (0.5 * len);
    let y = dir.normalize();
    let x = y
        .cross(eye - mid)
        .try_normalize()
        .unwrap_or_else(|| y.any_orthonormal_vector());
    (mid, Quat::from_mat3(&Mat3::from_cols(x, y, x.cross(y))))
}

pub struct Lasers {
    beam: Texture,
    ring: Texture,
}
impl Lasers {
    pub fn new(vk: &VkContext, transfer: &mut Transfers) -> Result<Self> {
        let make = |ring: bool| {
            let mut pixels = Vec::new();
            for y in 0..64 {
                for x in 0..64 {
                    let u = (x as f32 - 31.5) / 32.;
                    let v = (y as f32 - 31.5) / 32.;
                    // The same soft beam and dot as scene.frag, premultiplied; the far end is on top.
                    let (light, alpha) = if ring {
                        let d = u.hypot(v);
                        let light = ((0.42 - d) * 12. + 0.5).clamp(0., 1.);
                        let fall = ((d - 0.3) / 0.7).clamp(0., 1.);
                        (light, light + (1. - light) * 0.55 * (1. - fall * fall * (3. - 2. * fall)))
                    } else {
                        let a = (-4.5 * u * u).exp() * (0.2 + 0.65 * (v * 0.5 + 0.5));
                        (a, a)
                    };
                    let [light, alpha] = [light, alpha].map(|c| (c.clamp(0., 1.) * 255.) as u8);
                    pixels.extend_from_slice(&[light, light, light, alpha]);
                }
            }
            pixels
        };
        let extent = vk::Extent2D {
            width: 64,
            height: 64,
        };
        Ok(Self {
            beam: transfer.upload(vk, extent, &make(false))?,
            ring: transfer.upload(vk, extent, &make(true))?,
        })
    }
    pub fn append(&self, items: &mut Vec<Item>, pointers: &[Pointer; 2], eye: Vec3) {
        for (h, p) in pointers.iter().enumerate() {
            let mut add = |key, texture: Texture, (pos, rot), size, color, order| {
                let e = texture.extent;
                items.push(Item {
                    key,
                    texture,
                    generation: 1,
                    exported: None,
                    params: panel_to_overlay(pos, rot, size, 0., (e.width, e.height), e),
                    color,
                    order: BASE_PANELS + order,
                });
            };
            // Only one hand can drag a wire, so this is one overlay more at most.
            for (key, (o, d, len, col)) in p.beam.map(|b| (Key::Beam(h), b)).into_iter().chain(p.wire.map(|w| (Key::Beam(2), w))) {
                add(
                    key,
                    self.beam,
                    laser_quad(o, d, len, eye),
                    (0.006, len),
                    col,
                    1000u32,
                );
            }
            if let Some((pos, rot, col)) = p.ring {
                let diameter = col.w * 0.002;
                add(
                    Key::Ring(h),
                    self.ring,
                    (pos, rot),
                    (diameter, diameter),
                    col.truncate(),
                    1001u32,
                );
            }
        }
    }
}

#[test]
fn beam_faces_viewer() {
    let ray = Vec3::NEG_Z;
    let (p, r) = laser_quad(Vec3::X, ray, 2., Vec3::ZERO);
    assert_eq!(p, Vec3::X + ray);
    assert!((r * Vec3::Y).abs_diff_eq(ray, 1e-6));
    assert!((r * Vec3::Z).abs_diff_eq(-Vec3::X, 1e-6));
    assert!(laser_quad(Vec3::ZERO, ray, 1., ray).1.is_finite());
}
