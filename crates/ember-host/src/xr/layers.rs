//! The layers of one frame, back to front, described once and used twice: to build the
//! xrEndFrame layer list and to re-composite the eyes for `CaptureEyes`.

use std::ffi::c_void;
use std::ptr;

use anyhow::Result;
use glam::{Mat4, Quat, Vec3};
use openxr as xr;
use openxr::sys;

use super::instance;
use super::math::{FAR, NEAR, to_posef};
use super::surface;
use super::swapchain::Chain;
use crate::gfx::composite::CompositeLayer;

pub enum Layer<'a> {
    /// A stereo projection layer (array layer = eye). `depth`: submitted with
    /// XR_KHR_composition_layer_depth. `blend`: premultiplied alpha blending.
    Projection { color: &'a Chain, depth: Option<&'a Chain>, blend: bool },
    /// `family` groups a window's panels (0 = alone); a `popup` is always drawn after the
    /// non-popup panels of its family.
    /// `used` px of the image, centred at `pos`. Width is arc length when curved.
    Panel { chain: &'a Chain, used: (u32, u32), pos: Vec3, rot: Quat, size: (f32, f32), radius: f32, family: u64, popup: bool },
}

/// Calls xrEndFrame with the layers (or none).
pub fn submit(session: &xr::Session<xr::Vulkan>, space: &xr::Space, time: xr::Time, views: &[xr::View], layers: &[Layer]) -> Result<()> {
    let sub = |sc: &Chain, layer: u32, used: (u32, u32)| sys::SwapchainSubImage {
        swapchain: sc.raw(),
        image_rect: xr::Rect2Di { offset: xr::Offset2Di { x: 0, y: 0 }, extent: xr::Extent2Di { width: used.0 as i32, height: used.1 as i32 } },
        image_array_index: layer,
    };
    // Everything the raw structs point to must stay put until xrEndFrame: reserve up front.
    let n = layers.len();
    let mut depth_infos: Vec<[sys::CompositionLayerDepthInfoKHR; 2]> = Vec::with_capacity(n);
    let mut proj_views: Vec<[sys::CompositionLayerProjectionView; 2]> = Vec::with_capacity(n);
    let mut projections: Vec<sys::CompositionLayerProjection> = Vec::with_capacity(n);
    let mut quads: Vec<sys::CompositionLayerQuad> = Vec::with_capacity(n);
    let mut cylinders: Vec<sys::CompositionLayerCylinderKHR> = Vec::with_capacity(n);
    let mut ptrs: Vec<*const sys::CompositionLayerBaseHeader> = Vec::with_capacity(n);
    for l in layers {
        match l {
            Layer::Projection { color, depth, blend } => {
                let ext = (color.extent.width, color.extent.height);
                let di = depth.map(|d| {
                    std::array::from_fn(|i| sys::CompositionLayerDepthInfoKHR {
                        ty: sys::CompositionLayerDepthInfoKHR::TYPE,
                        next: ptr::null(),
                        sub_image: sub(d, i as u32, ext),
                        min_depth: 0.0,
                        max_depth: 1.0,
                        near_z: NEAR,
                        far_z: FAR,
                    })
                });
                let next: [*const c_void; 2] = match di {
                    Some(d) => {
                        depth_infos.push(d);
                        let last = depth_infos.last().unwrap();
                        [&last[0] as *const _ as *const c_void, &last[1] as *const _ as *const c_void]
                    }
                    None => [ptr::null(); 2],
                };
                proj_views.push(std::array::from_fn(|i| sys::CompositionLayerProjectionView {
                    ty: sys::CompositionLayerProjectionView::TYPE,
                    next: next[i],
                    pose: views[i].pose,
                    fov: views[i].fov,
                    sub_image: sub(color, i as u32, ext),
                }));
                projections.push(sys::CompositionLayerProjection {
                    ty: sys::CompositionLayerProjection::TYPE,
                    next: ptr::null(),
                    // Premultiplied alpha: BLEND_TEXTURE_SOURCE_ALPHA without UNPREMULTIPLIED_ALPHA.
                    layer_flags: if *blend { xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA } else { xr::CompositionLayerFlags::EMPTY },
                    space: space.as_raw(),
                    view_count: 2,
                    views: proj_views.last().unwrap().as_ptr(),
                });
                ptrs.push(projections.last().unwrap() as *const _ as *const _);
            }
            Layer::Panel { chain, used, pos, rot, size, radius, .. } if *radius > 0.0 => {
                cylinders.push(sys::CompositionLayerCylinderKHR {
                    ty: sys::CompositionLayerCylinderKHR::TYPE,
                    next: ptr::null(),
                    layer_flags: xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA,
                    space: space.as_raw(),
                    eye_visibility: xr::EyeVisibility::BOTH,
                    sub_image: sub(chain, 0, *used),
                    pose: to_posef(*pos + *rot * (Vec3::Z * *radius), *rot),
                    radius: *radius,
                    central_angle: size.0 / radius,
                    aspect_ratio: size.0 / size.1,
                });
                ptrs.push(cylinders.last().unwrap() as *const _ as *const _);
            }
            Layer::Panel { chain, used, pos, rot, size, .. } => {
                quads.push(sys::CompositionLayerQuad {
                    ty: sys::CompositionLayerQuad::TYPE,
                    next: ptr::null(),
                    layer_flags: xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA,
                    space: space.as_raw(),
                    eye_visibility: xr::EyeVisibility::BOTH,
                    sub_image: sub(chain, 0, *used),
                    pose: to_posef(*pos, *rot),
                    size: xr::Extent2Df { width: size.0, height: size.1 },
                });
                ptrs.push(quads.last().unwrap() as *const _ as *const _);
            }
        }
    }
    instance::end_frame(session, time, &ptrs)
}

/// The same layers for the debug composite. Every chain must be acquired this frame.
pub fn for_composite(layers: &[Layer]) -> Vec<CompositeLayer> {
    layers
        .iter()
        .filter_map(|l| match l {
            Layer::Projection { color, blend, .. } => {
                let i = color.acquired?;
                Some(CompositeLayer::Projection { image: color.images[i], view: color.views[i], opaque: !*blend })
            }
            Layer::Panel { chain, used, pos, rot, size, radius, .. } => {
                let i = chain.acquired?;
                let half_width = size.0 * 0.5;
                let model = Mat4::from_scale_rotation_translation(Vec3::new(half_width, size.1 * 0.5, half_width), *rot, *pos);
                let uv = [used.0 as f32 / chain.extent.width as f32, used.1 as f32 / chain.extent.height as f32];
                Some(CompositeLayer::Quad { image: chain.images[i], view: chain.views[i], model, uv, half_angle: surface::half_angle(half_width, *radius) })
            }
        })
        .collect()
}

pub fn quad_count(layers: &[Layer]) -> usize {
    layers.iter().filter(|l| matches!(l, Layer::Panel { .. })).count()
}

/// Mid-point of the two eyes, stage space.
pub fn eye_midpoint(views: &[xr::View]) -> Vec3 {
    let p = |v: &xr::View| Vec3::new(v.pose.position.x, v.pose.position.y, v.pose.position.z);
    views.iter().map(p).sum::<Vec3>() / views.len().max(1) as f32
}

/// Orders the panel layers back to front by distance from `head`, so that of two overlapping
/// surfaces (a floating window and the dock, keyboard, settings, another tile) the nearer one is
/// drawn last, i.e. in front. Why this and not a depth buffer: every window and module panel is
/// its own OpenXR quad/cylinder layer, and the runtime composites layers strictly in submission
/// order with no depth test between them (the projection layers' depth only helps within one
/// projection), so the only lever is the order. Projection layers keep their place (environment
/// first, lasers last); only the run of panels between them is sorted.
pub fn sort_back_to_front(layers: &mut [Layer], head: Vec3) {
    let Some(first) = layers.iter().position(|l| matches!(l, Layer::Panel { .. })) else { return };
    let end = layers.iter().rposition(|l| matches!(l, Layer::Panel { .. })).unwrap_or(first) + 1;
    let run = &mut layers[first..end];
    let items: Vec<(Vec3, u64, bool)> = run
        .iter()
        .map(|l| match l {
            Layer::Panel { pos, family, popup, .. } => (*pos, *family, *popup),
            _ => (head, 0, false),
        })
        .collect();
    let order = back_to_front(&items, head);
    // Apply the permutation in place (new[i] = old[order[i]]) by following its cycles.
    let mut done = vec![false; order.len()];
    for s in 0..order.len() {
        let mut i = s;
        while !done[i] {
            done[i] = true;
            let j = order[i];
            if j != s {
                run.swap(i, j);
            }
            i = j;
        }
    }
}

/// Draw order (indices, far first) of panels given as (centre, family, popup). A family (0 = no
/// family: a window's panels share one) sorts as one unit by its nearest non-popup member, and
/// a popup is always after the non-popups of its family, so it stays above its parent. Stable:
/// equal distances keep the caller's order.
fn back_to_front(items: &[(Vec3, u64, bool)], head: Vec3) -> Vec<usize> {
    let key: Vec<f32> = items
        .iter()
        .map(|&(pos, family, _)| {
            if family == 0 {
                return pos.distance(head);
            }
            let members = || items.iter().filter(|m| m.1 == family);
            let near = |all: bool| members().filter(|m| all || !m.2).map(|m| m.0.distance(head)).fold(f32::INFINITY, f32::min);
            let n = near(false);
            if n.is_finite() { n } else { near(true) }
        })
        .collect();
    let mut idx: Vec<usize> = (0..items.len()).collect();
    idx.sort_by(|&a, &b| {
        key[b].total_cmp(&key[a]).then_with(|| if items[a].1 != 0 && items[a].1 == items[b].1 { items[a].2.cmp(&items[b].2) } else { std::cmp::Ordering::Equal })
    });
    idx
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: Vec3 = Vec3::ZERO;
    fn at(z: f32, family: u64, popup: bool) -> (Vec3, u64, bool) {
        (Vec3::new(0.0, 0.0, -z), family, popup)
    }

    #[test]
    fn nearer_surfaces_are_drawn_last() {
        // dock at 1.0, floating window at 0.6 (nearer), tile at 1.5.
        let items = [at(1.0, 0, false), at(0.6, 1, false), at(1.5, 2, false)];
        assert_eq!(back_to_front(&items, H), vec![2, 0, 1]);
        // Pulled behind the dock: the window is drawn first.
        let items = [at(1.0, 0, false), at(1.2, 1, false)];
        assert_eq!(back_to_front(&items, H), vec![1, 0]);
    }

    #[test]
    fn ties_keep_order_and_popups_stay_above_their_parent() {
        assert_eq!(back_to_front(&[at(1.0, 0, false), at(1.0, 0, false)], H), vec![0, 1]);
        // The popup's centre is farther than its parent's, and another window sits between.
        let items = [at(1.0, 1, false), at(1.05, 1, true), at(1.02, 2, false)];
        let o = back_to_front(&items, H);
        let pos = |i| o.iter().position(|&x| x == i).unwrap();
        assert!(pos(1) > pos(0), "{o:?}");
        assert!(pos(2) < pos(0), "window 2 is behind family 1 as a whole: {o:?}");
        // Even listed before its parent, the popup comes after it.
        let items = [at(1.0, 1, true), at(1.0, 1, false)];
        assert_eq!(back_to_front(&items, H), vec![1, 0]);
    }
}
