//! The halcyon-ui renderer in the host (halcyon-ui README, "Native host integration"): one
//! renderer on the host's device and queue, the shared embedded font table, the icon resolver,
//! and the glass lighting maps (a small blurred copy of the baked sky at home, a neutral map
//! over a game).

use anyhow::{Result, anyhow};
use ash::vk;
use glam::{Mat3, Quat, Vec3};
use halcyon_ui::Fonts;
use halcyon_ui::render::{EnvId, GlassView, GpuCtx, RenderStats, Renderer};

use super::device::VkContext;
use super::icons::Icons;

/// The glass lighting map's size (FEATURES 9.8: 256 x 128).
const ENV_W: u32 = 256;
const ENV_H: u32 = 128;

pub struct UiGfx {
    pub renderer: Renderer,
    home_envs: [Option<EnvId>; 2],
    fresh: [bool; 2],
    afterglow: bool,
}

impl UiGfx {
    /// # Safety
    /// The device and queue must outlive the renderer; the queue is used from the frame thread
    /// only (the renderer submits synchronously).
    pub unsafe fn new(vkc: &VkContext, icons: Icons) -> Result<Self> {
        let ctx = GpuCtx { instance: vkc.instance.clone(), phys: vkc.physical_device, device: vkc.device.clone(), queue: vkc.queue, queue_family: vkc.queue_family };
        let renderer = unsafe { Renderer::new(ctx, Fonts::embedded().blobs().to_vec(), Box::new(icons)) }.map_err(|e| anyhow!("halcyon-ui renderer: {e}"))?;
        Ok(Self { renderer, home_envs: [None; 2], fresh: [false; 2], afterglow: false })
    }

    /// Makes the glass map of the selected sky, once that is there; it is kept when the sky goes. True
    /// if it is new. Call between frames.
    pub fn follow_sky(&mut self, vkc: &VkContext, env: &halcyon_env::Env) -> bool {
        let dusk = self.afterglow as usize;
        if self.fresh[dusk] || !env.has_sky() {
            return false;
        }
        // If it fails, it is not tried again every frame.
        self.fresh[dusk] = true;
        self.prepare_map(vkc, env, self.afterglow).map_err(|e| log::error!("[ui] glass lighting map: {e:#}")).is_ok()
    }

    /// The skies have changed: their maps are made anew.
    pub fn forget_skies(&mut self) {
        self.fresh = [false; 2];
    }

    pub fn select_sky(&mut self, env: &mut halcyon_env::Env, afterglow: bool) {
        self.afterglow = env.set_afterglow(afterglow);
    }

    /// Builds the home lighting map from the baked sky: halved on the GPU with linear blits
    /// (an exact 2x2 box each step) down to about 256 x 128, read back, then blurred (wrapping in
    /// longitude) so the glass sees soft light, not stars. Call between frames (uses the queue).
    fn prepare_map(&mut self, vkc: &VkContext, env: &halcyon_env::Env, dusk: bool) -> Result<()> {
        let t = std::time::Instant::now();
        let (sky, _, _, ext) = env.sky_image().ok_or_else(|| anyhow!("the sky is freed"))?;
        let (w, h, rgb) = unsafe { downsample_sky(vkc, sky, ext) }?;
        let mut px: Vec<[f32; 4]> = rgb.chunks_exact(4).map(|c| [c[0], c[1], c[2], 1.0]).collect();
        blur(&mut px, w as usize, h as usize, 6);
        // Uploads the new map, then frees the previous one (no leak per environment reload).
        let slot = &mut self.home_envs[dusk as usize];
        let new = self.renderer.replace_environment(*slot, w, h, &px).map_err(|e| anyhow!("glass lighting map: {e}"))?;
        *slot = Some(new);
        log::info!("[ui] glass lighting map {w}x{h} from the {}x{} sky in {:.0} ms", ext.width, ext.height, t.elapsed().as_secs_f32() * 1e3);
        Ok(())
    }

    /// Renders `dl` into a host image (an acquired XR swapchain image). Synchronous.
    #[allow(clippy::too_many_arguments)]
    pub fn render(&mut self, dl: &halcyon_proto::display::DisplayList, image: vk::Image, view: vk::ImageView, extent: (u32, u32), glass: GlassView, over_game: bool) -> Result<RenderStats> {
        let mut target = unsafe { Renderer::wrap_target(image, view, extent.0, extent.1, vk::ImageLayout::UNDEFINED, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL) };
        let env = match (over_game, self.home_envs[self.afterglow as usize]) {
            (false, Some(e)) => e,
            _ => self.renderer.neutral_environment(),
        };
        self.renderer.render(dl, &mut target, env, glass).map_err(|e| anyhow!("{e}"))
    }
}

/// The renderer's view for the glass material: the panel's rotation (row-major, panel to world)
/// and the head centre in panel space.
pub fn glass_view(panel_pos: Vec3, panel_rot: Quat, size_m: (f32, f32), head: Vec3) -> GlassView {
    let m = Mat3::from_quat(panel_rot);
    let rows = [0, 1, 2].map(|r| [m.x_axis[r], m.y_axis[r], m.z_axis[r]]);
    let mut eye = (panel_rot.inverse() * (head - panel_pos)).to_array();
    if eye[2] <= 1e-3 {
        eye[2] = 1e-3; // behind or in the plane: the renderer needs a viewer in front
    }
    GlassView { panel_to_world: rows, eye, panel_metres: [size_m.0, size_m.1] }
}

/// Sky (SHADER_READ_ONLY, 1 mip) -> chain of RGBA16F images, each half the previous -> host.
unsafe fn downsample_sky(vkc: &VkContext, sky: vk::Image, ext: vk::Extent2D) -> Result<(u32, u32, Vec<f32>)> {
    use crate::gfx::image::{GpuImage, HostBuffer, range};
    let d = &vkc.device;
    let fmt = vk::Format::R16G16B16A16_SFLOAT;
    let mut chain: Vec<GpuImage> = Vec::new();
    let (mut w, mut h) = (ext.width, ext.height);
    while w / 2 >= ENV_W && h / 2 >= ENV_H {
        w /= 2;
        h /= 2;
        chain.push(GpuImage::new(vkc, fmt, vk::Extent2D { width: w, height: h }, vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC)?);
    }
    if chain.is_empty() {
        return Err(anyhow!("sky too small ({}x{})", ext.width, ext.height));
    }
    let buf = HostBuffer::new(vkc, w as u64 * h as u64 * 8, vk::BufferUsageFlags::TRANSFER_DST)?;
    let r = range(vk::ImageAspectFlags::COLOR, 1);
    let bar = |img: vk::Image, old: vk::ImageLayout, new: vk::ImageLayout| {
        vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
            .old_layout(old)
            .new_layout(new)
            .image(img)
            .subresource_range(r)
    };
    let pool = unsafe { d.create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(vkc.queue_family), None)? };
    let res = (|| -> Result<()> {
        unsafe {
            let cmd = d.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(1))?[0];
            d.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
            let ro = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
            let src = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
            let dst = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
            let mut b = vec![bar(sky, ro, src)];
            b.extend(chain.iter().map(|c| bar(c.image, vk::ImageLayout::UNDEFINED, dst)));
            d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&b));
            let sub = vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, base_array_layer: 0, layer_count: 1 };
            let corner = |e: vk::Extent2D| [vk::Offset3D::default(), vk::Offset3D { x: e.width as i32, y: e.height as i32, z: 1 }];
            let mut prev = (sky, ext);
            for c in &chain {
                let region = vk::ImageBlit { src_subresource: sub, src_offsets: corner(prev.1), dst_subresource: sub, dst_offsets: corner(c.extent) };
                d.cmd_blit_image(cmd, prev.0, src, c.image, dst, &[region], vk::Filter::LINEAR);
                d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&[bar(c.image, dst, src)]));
                prev = (c.image, c.extent);
            }
            d.cmd_copy_image_to_buffer(
                cmd,
                prev.0,
                src,
                buf.buffer,
                &[vk::BufferImageCopy { image_subresource: sub, image_extent: vk::Extent3D { width: w, height: h, depth: 1 }, ..Default::default() }],
            );
            d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&[bar(sky, src, ro)]));
            d.end_command_buffer(cmd)?;
            let fence = d.create_fence(&vk::FenceCreateInfo::default(), None)?;
            let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
            let r = d.queue_submit2(vkc.queue, &[vk::SubmitInfo2::default().command_buffer_infos(&cmds)], fence).and_then(|_| d.wait_for_fences(&[fence], true, u64::MAX));
            d.destroy_fence(fence, None);
            r?;
        }
        Ok(())
    })();
    unsafe {
        d.destroy_command_pool(pool, None);
        for c in &chain {
            c.destroy(d);
        }
    }
    let out = res.map(|_| {
        let halfs = unsafe { std::slice::from_raw_parts(buf.ptr as *const u16, (w * h * 4) as usize) };
        halfs.iter().map(|&v| half_to_f32(v)).collect::<Vec<f32>>()
    });
    unsafe { buf.destroy(d) };
    Ok((w, h, out?))
}

fn half_to_f32(h: u16) -> f32 {
    let s = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = ((h >> 10) & 0x1f) as i32;
    let m = (h & 0x3ff) as f32;
    match e {
        0 => s * m * 2f32.powi(-24),
        31 => if m == 0.0 { s * f32::INFINITY } else { f32::NAN },
        _ => s * (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    }
}

/// Separable box blur, `passes` times (about Gaussian), wrapping horizontally.
fn blur(px: &mut [[f32; 4]], w: usize, h: usize, passes: usize) {
    let r = (w / 64).max(1) as isize;
    let mut tmp = px.to_vec();
    for _ in 0..passes {
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0.0f32; 3];
                for d in -r..=r {
                    let xx = (x as isize + d).rem_euclid(w as isize) as usize;
                    let p = px[y * w + xx];
                    for c in 0..3 {
                        acc[c] += p[c];
                    }
                }
                let n = (2 * r + 1) as f32;
                tmp[y * w + x] = [acc[0] / n, acc[1] / n, acc[2] / n, 1.0];
            }
        }
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0.0f32; 3];
                let mut n = 0.0;
                for d in -r..=r {
                    let yy = y as isize + d;
                    if yy < 0 || yy >= h as isize {
                        continue;
                    }
                    let p = tmp[yy as usize * w + x];
                    for c in 0..3 {
                        acc[c] += p[c];
                    }
                    n += 1.0;
                }
                px[y * w + x] = [acc[0] / n, acc[1] / n, acc[2] / n, 1.0];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_view_basics() {
        let v = glass_view(Vec3::new(0.0, 1.0, -1.0), Quat::IDENTITY, (0.6, 0.18), Vec3::new(0.0, 1.6, 0.0));
        assert_eq!(v.panel_to_world, [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
        assert!((v.eye[1] - 0.6).abs() < 1e-6 && (v.eye[2] - 1.0).abs() < 1e-6);
        // Rotated 90 deg about y: panel +x maps to world -z.
        let v = glass_view(Vec3::ZERO, Quat::from_rotation_y(std::f32::consts::FRAC_PI_2), (1.0, 1.0), Vec3::new(1.0, 0.0, 0.0));
        assert!((v.panel_to_world[2][0] + 1.0).abs() < 1e-6, "{:?}", v.panel_to_world);
        assert!(v.eye[2] > 0.99);
    }

    #[test]
    fn halves() {
        assert_eq!(half_to_f32(0x3c00), 1.0);
        assert_eq!(half_to_f32(0xc000), -2.0);
        assert!((half_to_f32(0x3555) - 0.333).abs() < 1e-3);
        assert_eq!(half_to_f32(0), 0.0);
    }

    #[test]
    fn blur_keeps_flat_fields() {
        let mut px = vec![[0.5, 0.25, 0.125, 1.0]; 64 * 32];
        blur(&mut px, 64, 32, 3);
        assert!(px.iter().all(|p| (p[0] - 0.5).abs() < 1e-5));
    }
}
