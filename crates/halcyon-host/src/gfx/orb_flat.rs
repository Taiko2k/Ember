//! Orbs without a projection layer (SteamVR shows only overlays): each is drawn into a small
//! picture as the point between the eyes sees it, on a panel that faces that point. Both eyes get
//! the same picture; at arm's length and this size the difference is about a pixel.

use anyhow::Result;
use ash::vk;
use glam::{Mat3, Quat, Vec3};
use halcyon_orb::{RADIUS_M, View};
use openxr as xr;

use crate::agent::Backend;
use crate::gfx::device::VkContext;
use crate::gfx::image::{barriers, image_barrier};
use crate::orb::Orbs;
use crate::xr::layers::Layer;
use crate::xr::math::{to_posef, view_proj};
use crate::xr::swapchain::{Chain, Factory};

const PX: u32 = 384;
/// The picture's width over the sphere's: seen from close by, its outline is wider than itself.
const MARGIN: f32 = 1.25;
/// Not drawn with the eyes in it.
const NEAREST: f32 = RADIUS_M * 2.5;

struct Face {
    backend: Backend,
    color: Chain,
    depth: Chain,
    /// Where it is in this frame.
    shown: Option<(Vec3, Quat)>,
}

/// A face stays when its agent is switched off, as SteamVR may still hold its image.
#[derive(Default)]
pub struct Faces(Vec<Face>);

/// Turned so that +z points at the eye, upright where that is possible.
fn facing(center: Vec3, eye: Vec3) -> Quat {
    let z = (eye - center).normalize_or(Vec3::Z);
    let x = Vec3::Y.cross(z).try_normalize().unwrap_or(Vec3::X);
    Quat::from_mat3(&Mat3::from_cols(x, z.cross(x), z))
}

fn size() -> f32 {
    2.0 * RADIUS_M * MARGIN
}

/// Exactly the panel fills the picture.
fn view(center: Vec3, rot: Quat, eye: Vec3) -> View {
    let half = (size() * 0.5 / eye.distance(center)).atan();
    let fov = xr::Fovf { angle_left: -half, angle_right: half, angle_up: half, angle_down: -half };
    View { view_proj: view_proj(&xr::View { pose: to_posef(eye, rot), fov }), eye }
}

impl Faces {
    /// Records all orbs of this frame. Outside of a rendering pass; release with [`Self::release`].
    pub fn record(&mut self, factory: &Factory, vkc: &VkContext, cmd: vk::CommandBuffer, formats: (vk::Format, vk::Format), orbs: &Orbs, eye: Vec3) -> Result<()> {
        let extent = vk::Extent2D { width: PX, height: PX };
        for o in orbs.iter().filter(|o| o.center.distance(eye) > NEAREST) {
            let at = match self.0.iter().position(|f| f.backend == o.backend) {
                Some(i) => i,
                None => {
                    let color = Chain::new(factory, vkc, formats.0, extent, 1, true)?;
                    let depth = Chain::new(factory, vkc, formats.1, extent, 1, false)?;
                    self.0.push(Face { backend: o.backend, color, depth, shown: None });
                    self.0.len() - 1
                }
            };
            let face = &mut self.0[at];
            let rot = facing(o.center, eye);
            face.color.acquire()?;
            face.depth.acquire()?;
            face.shown = Some((o.center, rot));
            let d = &vkc.device;
            let begin = [
                image_barrier(face.color.image(), vk::ImageAspectFlags::COLOR, vk::ImageLayout::UNDEFINED, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT, vk::AccessFlags2::COLOR_ATTACHMENT_WRITE),
                image_barrier(face.depth.image(), vk::ImageAspectFlags::DEPTH, vk::ImageLayout::UNDEFINED, vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL, vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS, vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE),
            ];
            let color = [vk::RenderingAttachmentInfo::default()
                .image_view(face.color.view())
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: [0.0; 4] } })];
            let depth = vk::RenderingAttachmentInfo::default()
                .image_view(face.depth.view())
                .image_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::DONT_CARE)
                .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 } });
            let info = vk::RenderingInfo::default()
                .render_area(vk::Rect2D { offset: vk::Offset2D::default(), extent })
                .layer_count(1)
                .view_mask(0b1)
                .color_attachments(&color)
                .depth_attachment(&depth);
            // SAFETY: the pass has the formats and the single view that these orbs were built for.
            unsafe {
                barriers(d, cmd, &begin);
                d.cmd_begin_rendering(cmd, &info);
                o.orb.record_draw(cmd, extent, &[view(o.center, rot, eye)]);
                d.cmd_end_rendering(cmd);
            }
        }
        Ok(())
    }

    /// The panels of this frame.
    pub fn layers<'a>(&'a self, out: &mut Vec<Layer<'a>>) {
        for f in &self.0 {
            if let Some((pos, rot)) = f.shown {
                out.push(Layer::Panel { chain: &f.color, used: (PX, PX), pos, rot, size: (size(), size()), radius: 0.0, family: 0, popup: false });
            }
        }
    }

    /// Before the first use in a frame.
    pub fn clear(&mut self) {
        self.0.iter_mut().for_each(|f| f.shown = None);
    }

    /// After the frame's commands are done.
    pub fn release(&mut self) -> Result<()> {
        for f in &mut self.0 {
            f.color.release()?;
            f.depth.release()?;
        }
        Ok(())
    }

    /// Nothing may be in flight.
    pub fn destroy(self, d: &ash::Device) {
        for f in self.0 {
            f.color.destroy(d);
            f.depth.destroy(d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_shows_the_panel_edge_to_edge() {
        let (center, eye) = (Vec3::new(0.8, 1.9, -0.7), Vec3::new(0.0, 1.6, 0.0));
        let rot = facing(center, eye);
        assert!((rot * Vec3::Z).dot((eye - center).normalize()) > 0.9999);
        let v = view(center, rot, eye);
        let ndc = |p: Vec3| v.view_proj.project_point3(p);
        assert!(ndc(center).truncate().length() < 1e-4);
        // Its top right corner, with y down as in Vulkan.
        let corner = ndc(center + rot * (Vec3::new(1.0, 1.0, 0.0) * size() * 0.5));
        assert!((corner.x - 1.0).abs() < 1e-3 && (corner.y + 1.0).abs() < 1e-3, "{corner}");
    }

    #[test]
    fn an_orb_overhead_still_has_a_direction() {
        assert!(facing(Vec3::Y, Vec3::ZERO).is_normalized());
    }
}
