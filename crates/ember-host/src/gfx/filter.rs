//! High-quality downsampling of the dashboard stream into footprint-sized window swapchains.
//!
//! Why: Monado samples every quad layer with ONE bilinear tap from mip 0 (its swapchain views
//! cover level 0 only and its sampler has maxLod 0, so app mips are ignored; checked in the
//! Monado source, `comp_swapchain.c` / `vk_helpers.c` / `layer.comp`). A 5120 px stream shown at
//! ~2000 headset px therefore aliases ("sparkles") whenever the head moves. We resample once
//! per new stream frame (or footprint change) into a swapchain of about the size the window
//! covers on the display, so the runtime's bilinear tap is close to 1:1.
//!
//! Two fragment passes per window (separable):
//!  1. horizontal: stream copy (sRGB bytes, UNORM view) -> decode -> kernel -> RGBA16F
//!     intermediate (out_w x source rows), linear light;
//!  2. vertical: intermediate -> kernel -> coverage alpha of the rounded content rect inside a
//!     transparent border -> premultiplied -> *_SRGB target (hardware encode).
//!
//! Kernel choice (spikes/xr-dashboard `--filter-test`): Mitchell-Netravali (B = C = 1/3).

use anyhow::{Context, Result};
use ash::vk;

use super::device::VkContext;
use super::image::{GpuImage, range};
use super::shaders::{ShaderSet, module};

pub const TMP_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kernel {
    Bilinear = 0,
    Box = 1,
    Tent = 2,
    Mitchell = 3,
    Lanczos2 = 4,
    Lanczos3 = 5,
}

impl Kernel {
    pub const ALL: [Kernel; 6] = [Kernel::Bilinear, Kernel::Box, Kernel::Tent, Kernel::Mitchell, Kernel::Lanczos2, Kernel::Lanczos3];
    pub fn name(self) -> &'static str {
        match self {
            Kernel::Bilinear => "bilinear",
            Kernel::Box => "box",
            Kernel::Tent => "tent",
            Kernel::Mitchell => "mitchell",
            Kernel::Lanczos2 => "lanczos2",
            Kernel::Lanczos3 => "lanczos3",
        }
    }
    pub fn parse(s: &str) -> Result<Self> {
        Kernel::ALL.into_iter().find(|k| k.name() == s).with_context(|| {
            format!("unknown kernel {s} (one of {:?})", Kernel::ALL.map(|k| k.name()))
        })
    }
}

/// One window to resample.
#[derive(Clone, Copy, Debug)]
pub struct Job {
    /// The image to read from; it must be in SHADER_READ_ONLY_OPTIMAL when `record` runs.
    pub source: vk::ImageView,
    pub source_extent: vk::Extent2D,
    /// Source rectangle in stream px (x, y, w, h); may be fractional.
    pub rect: [f32; 4],
    /// Content size in output px (without the border).
    pub out: (u32, u32),
    /// Transparent border on every side, output px.
    pub border: u32,
    /// Corner radius in output px (0 = square).
    pub radius: f32,
    pub kernel: Kernel,
    /// Sub-pixel shift of the sampling grid in source px (offline shimmer test only).
    pub phase: (f32, f32),
    /// Opacity of the whole window (premultiplied), 1 = opaque.
    pub alpha: f32,
    pub target: vk::Image,
    pub target_view: vk::ImageView,
    /// Full extent of the target image (content + border fit in its top-left corner).
    pub target_extent: vk::Extent2D,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Push {
    rect: [f32; 4],
    outp: [f32; 4],
    misc: [f32; 4],
    lim: [i32; 4],
}

pub struct Downsampler {
    device: ash::Device,
    out_format: vk::Format,
    h_pipe: vk::Pipeline,
    v_pipe: vk::Pipeline,
    layout: vk::PipelineLayout,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    /// [0]: the intermediate, then one per job: its source.
    sets: Vec<vk::DescriptorSet>,
    sampler: vk::Sampler,
    tmp: Option<GpuImage>,
}

unsafe fn alloc_sets(d: &ash::Device, layout: vk::DescriptorSetLayout, n: usize) -> Result<(vk::DescriptorPool, Vec<vk::DescriptorSet>)> {
    unsafe {
        let pool = d.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(n as u32)
                .pool_sizes(&[vk::DescriptorPoolSize { ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER, descriptor_count: n as u32 }]),
            None,
        )?;
        let layouts = vec![layout; n];
        match d.allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&layouts)) {
            Ok(sets) => Ok((pool, sets)),
            Err(e) => {
                d.destroy_descriptor_pool(pool, None);
                Err(e.into())
            }
        }
    }
}

impl Downsampler {
    /// `out_format`: the *_SRGB format of the window swapchains (or offline targets).
    pub fn new(vkc: &VkContext, shaders: &ShaderSet, out_format: vk::Format) -> Result<Self> {
        let d = &vkc.device;
        unsafe {
            let bindings = [vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
            let set_layout = d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)?;
            let (pool, sets) = alloc_sets(d, set_layout, 9)?;
            // texelFetch ignores the sampler, but a combined image sampler needs one.
            let sampler = d.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::NEAREST)
                    .min_filter(vk::Filter::NEAREST)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )?;
            let ranges = [vk::PushConstantRange { stage_flags: vk::ShaderStageFlags::FRAGMENT, offset: 0, size: size_of::<Push>() as u32 }];
            let layout = d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().set_layouts(&[set_layout]).push_constant_ranges(&ranges),
                None,
            )?;
            let (h_pipe, v_pipe) = Self::build(d, layout, shaders, out_format)?;
            Ok(Self {
                device: d.clone(),
                out_format,
                h_pipe,
                v_pipe,
                layout,
                set_layout,
                pool,
                sets,
                sampler,
                tmp: None,
            })
        }
    }

    fn build(d: &ash::Device, layout: vk::PipelineLayout, shaders: &ShaderSet, out_format: vk::Format) -> Result<(vk::Pipeline, vk::Pipeline)> {
        let vert = module(d, shaders.get("fullscreen.vert"))?;
        let hfrag = module(d, shaders.get("filter_h.frag"))?;
        let vfrag = module(d, shaders.get("filter_v.frag"))?;
        let mk = |frag: vk::ShaderModule, fmt: vk::Format| -> Result<vk::Pipeline> {
            let stages = [
                vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::VERTEX).module(vert).name(c"main"),
                vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(frag).name(c"main"),
            ];
            let vi = vk::PipelineVertexInputStateCreateInfo::default();
            let ia = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
            let vp = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
            let rs = vk::PipelineRasterizationStateCreateInfo::default().polygon_mode(vk::PolygonMode::FILL).cull_mode(vk::CullModeFlags::NONE).line_width(1.0);
            let ms = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
            let ba = [vk::PipelineColorBlendAttachmentState::default().color_write_mask(vk::ColorComponentFlags::RGBA)];
            let cb = vk::PipelineColorBlendStateCreateInfo::default().attachments(&ba);
            let dynst = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
            let dy = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynst);
            let fmts = [fmt];
            let mut rendering = vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&fmts);
            let ci = vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&vi)
                .input_assembly_state(&ia)
                .viewport_state(&vp)
                .rasterization_state(&rs)
                .multisample_state(&ms)
                .color_blend_state(&cb)
                .dynamic_state(&dy)
                .layout(layout)
                .push_next(&mut rendering);
            Ok(unsafe { d.create_graphics_pipelines(vk::PipelineCache::null(), &[ci], None).map_err(|(_, e)| e)?[0] })
        };
        let r = (|| Ok((mk(hfrag, TMP_FORMAT)?, mk(vfrag, out_format)?)))();
        unsafe {
            d.destroy_shader_module(vert, None);
            d.destroy_shader_module(hfrag, None);
            d.destroy_shader_module(vfrag, None);
        }
        r
    }

    /// New shaders; the old pipelines stay if building fails. Nothing may be in flight.
    pub fn rebuild(&mut self, shaders: &ShaderSet) -> Result<()> {
        let (h, v) = Self::build(&self.device, self.layout, shaders, self.out_format)?;
        unsafe {
            self.device.destroy_pipeline(std::mem::replace(&mut self.h_pipe, h), None);
            self.device.destroy_pipeline(std::mem::replace(&mut self.v_pipe, v), None);
        }
        Ok(())
    }

    fn write_set(&self, set: vk::DescriptorSet, view: vk::ImageView) {
        let info = [vk::DescriptorImageInfo { sampler: self.sampler, image_view: view, image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL }];
        unsafe {
            self.device.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .image_info(&info)],
                &[],
            )
        };
    }

    fn rows_for(rect: [f32; 4], src_h: u32) -> (i32, u32) {
        let base = (rect[1].floor() as i32).clamp(0, src_h as i32 - 1);
        let end = ((rect[1] + rect[3]).ceil() as i32).clamp(base + 1, src_h as i32);
        (base, (end - base) as u32)
    }

    /// Points at the jobs' sources and makes sure the intermediate image can hold every job.
    /// Call before recording the same jobs, while nothing recorded earlier is in flight.
    pub fn prepare(&mut self, vkc: &VkContext, jobs: &[Job]) -> Result<()> {
        if self.sets.len() < jobs.len() + 1 {
            let (pool, sets) = unsafe { alloc_sets(&self.device, self.set_layout, (jobs.len() + 1).next_power_of_two())? };
            unsafe { self.device.destroy_descriptor_pool(std::mem::replace(&mut self.pool, pool), None) };
            self.sets = sets;
            if let Some(t) = &self.tmp {
                self.write_set(self.sets[0], t.view);
            }
        }
        for (j, set) in jobs.iter().zip(&self.sets[1..]) {
            self.write_set(*set, j.source);
        }
        let need_w = jobs.iter().map(|j| j.out.0).max().unwrap_or(1).max(1);
        let need_h = jobs.iter().map(|j| Self::rows_for(j.rect, j.source_extent.height).1).max().unwrap_or(1).max(1);
        let fits = self.tmp.as_ref().is_some_and(|t| t.extent.width >= need_w && t.extent.height >= need_h);
        if !fits {
            let (w, h) = match &self.tmp {
                Some(t) => (t.extent.width.max(need_w), t.extent.height.max(need_h)),
                None => (need_w, need_h),
            };
            if let Some(t) = self.tmp.take() {
                unsafe { t.destroy(&self.device) };
            }
            let ext = vk::Extent2D { width: w.next_multiple_of(64), height: h.next_multiple_of(64) };
            let t = GpuImage::new(vkc, TMP_FORMAT, ext, vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED)?;
            log::info!("[filter] intermediate {}x{} RGBA16F ({:.0} MB)", ext.width, ext.height, ext.width as f64 * ext.height as f64 * 8.0 / 1e6);
            self.write_set(self.sets[0], t.view);
            self.tmp = Some(t);
        }
        Ok(())
    }

    /// Records both passes for every job. Targets end in COLOR_ATTACHMENT_OPTIMAL (what
    /// XR_KHR_vulkan_enable requires at xrReleaseSwapchainImage).
    pub unsafe fn record(&self, cmd: vk::CommandBuffer, jobs: &[Job]) {
        let d = &self.device;
        let tmp = self.tmp.as_ref().expect("prepare() first");
        let range = range(vk::ImageAspectFlags::COLOR, 1);
        for (j, source) in jobs.iter().zip(&self.sets[1..]) {
            let (base, rows) = Self::rows_for(j.rect, j.source_extent.height);
            let push = Push {
                rect: j.rect,
                outp: [j.out.0 as f32, j.out.1 as f32, j.border as f32, j.radius],
                misc: [base as f32, j.phase.0, j.phase.1, j.alpha],
                lim: [j.kernel as i32, j.source_extent.width as i32, j.source_extent.height as i32, rows as i32],
            };
            let bytes = unsafe { std::slice::from_raw_parts(&push as *const _ as *const u8, size_of::<Push>()) };
            unsafe {
                // ---- pass 1: horizontal into the intermediate
                let b1 = [vk::ImageMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::FRAGMENT_SHADER)
                    .src_access_mask(vk::AccessFlags2::NONE)
                    .dst_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
                    .dst_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
                    .old_layout(vk::ImageLayout::UNDEFINED)
                    .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                    .image(tmp.image)
                    .subresource_range(range)];
                d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&b1));
                let area = vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width: j.out.0, height: rows } };
                let att = [vk::RenderingAttachmentInfo::default()
                    .image_view(tmp.view)
                    .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                    .load_op(vk::AttachmentLoadOp::DONT_CARE)
                    .store_op(vk::AttachmentStoreOp::STORE)];
                d.cmd_begin_rendering(cmd, &vk::RenderingInfo::default().render_area(area).layer_count(1).color_attachments(&att));
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.h_pipe);
                d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[*source], &[]);
                d.cmd_set_viewport(cmd, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: j.out.0 as f32, height: rows as f32, min_depth: 0.0, max_depth: 1.0 }]);
                d.cmd_set_scissor(cmd, 0, &[area]);
                d.cmd_push_constants(cmd, self.layout, vk::ShaderStageFlags::FRAGMENT, 0, bytes);
                d.cmd_draw(cmd, 3, 1, 0, 0);
                d.cmd_end_rendering(cmd);

                // ---- pass 2: vertical + coverage into the target
                let b2 = [
                    vk::ImageMemoryBarrier2::default()
                        .src_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
                        .src_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
                        .dst_stage_mask(vk::PipelineStageFlags2::FRAGMENT_SHADER)
                        .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ)
                        .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                        .image(tmp.image)
                        .subresource_range(range),
                    vk::ImageMemoryBarrier2::default()
                        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                        .src_access_mask(vk::AccessFlags2::NONE)
                        .dst_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
                        .dst_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
                        .old_layout(vk::ImageLayout::UNDEFINED)
                        .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                        .image(j.target)
                        .subresource_range(range),
                ];
                d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&b2));
                let full = vk::Rect2D { offset: vk::Offset2D::default(), extent: j.target_extent };
                let used = vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent: vk::Extent2D {
                        width: (j.out.0 + 2 * j.border).min(j.target_extent.width),
                        height: (j.out.1 + 2 * j.border).min(j.target_extent.height),
                    },
                };
                // Clear everything to transparent (the runtime's clamp-to-edge sampler then
                // fades into nothing at the quad edge), draw only the used part.
                let att = [vk::RenderingAttachmentInfo::default()
                    .image_view(j.target_view)
                    .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                    .load_op(vk::AttachmentLoadOp::CLEAR)
                    .store_op(vk::AttachmentStoreOp::STORE)
                    .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: [0.0; 4] } })];
                d.cmd_begin_rendering(cmd, &vk::RenderingInfo::default().render_area(full).layer_count(1).color_attachments(&att));
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.v_pipe);
                d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[self.sets[0]], &[]);
                d.cmd_set_viewport(cmd, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: j.target_extent.width as f32, height: j.target_extent.height as f32, min_depth: 0.0, max_depth: 1.0 }]);
                d.cmd_set_scissor(cmd, 0, &[used]);
                d.cmd_push_constants(cmd, self.layout, vk::ShaderStageFlags::FRAGMENT, 0, bytes);
                d.cmd_draw(cmd, 3, 1, 0, 0);
                d.cmd_end_rendering(cmd);
                let b3 = [vk::ImageMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
                    .src_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                    .dst_access_mask(vk::AccessFlags2::MEMORY_READ)
                    .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                    .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                    .image(j.target)
                    .subresource_range(range)];
                d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&b3));
            }
        }
    }

    fn destroy_all(&mut self) {
        let d = &self.device;
        unsafe {
            if let Some(t) = self.tmp.take() {
                t.destroy(d);
            }
            d.destroy_pipeline(self.h_pipe, None);
            d.destroy_pipeline(self.v_pipe, None);
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_descriptor_pool(self.pool, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
            d.destroy_sampler(self.sampler, None);
        }
    }
}

/// Barrier for the stream copy after `Importer::record_copy` (COLOR_ATTACHMENT_OPTIMAL, maybe
/// with placeholder clears on top) so the filter can sample it.
pub unsafe fn copy_to_sampled(d: &ash::Device, cmd: vk::CommandBuffer, image: vk::Image) {
    let b = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::FRAGMENT_SHADER)
        .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ)
        .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        .image(image)
        .subresource_range(range(vk::ImageAspectFlags::COLOR, 1))];
    unsafe { d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&b)) };
}

// ---------------------------------------------------------------- footprint sizing

/// Headset pixels per unit of tangent at the view centre: recommended width / (tan r - tan l).
/// A plane facing the eye maps linearly in tangent space, so a window `w` metres wide at
/// perpendicular distance `d` covers `px_per_tan * w / d` display pixels.
pub fn px_per_tan(recommended_width: u32, fov: openxr::Fovf) -> f32 {
    recommended_width as f32 / (fov.angle_right.tan() - fov.angle_left.tan())
}

/// Picks the global stream->swapchain scale (<= 1) from the head distance, with hysteresis.
pub struct Footprint {
    pub oversample: f32,
    pub hysteresis: f32,
    pub scale: Option<f32>,
}

impl Footprint {
    /// `stream_px_per_m`: stream px per metre on the panel; `dist`: head to panel plane.
    /// Returns true when the scale changed (all windows need new sizes).
    pub fn update(&mut self, px_per_tan: f32, dist: f32, stream_px_per_m: f32) -> bool {
        let d = dist.abs().max(0.15);
        let want = (px_per_tan / d * self.oversample / stream_px_per_m).clamp(0.05, 1.0);
        match self.scale {
            Some(s) if (want / s - 1.0).abs() <= self.hysteresis => false,
            old => {
                log::info!(
                    "[filter] footprint scale {} -> {want:.3} (head {d:.2} m from the panel, {:.1} headset px/deg at the centre, oversample {:.2}; stream minified {:.2}x)",
                    old.map(|s| format!("{s:.3}")).unwrap_or_else(|| "-".into()),
                    px_per_tan * std::f32::consts::PI / 180.0,
                    self.oversample,
                    1.0 / want
                );
                self.scale = Some(want);
                true
            }
        }
    }
}

impl Drop for Downsampler {
    fn drop(&mut self) {
        self.destroy_all();
    }
}
