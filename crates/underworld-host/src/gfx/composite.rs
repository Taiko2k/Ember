//! Debug composite for `CaptureEyes` (PLAN 6.6 "Eye capture"): re-composites, per eye, exactly
//! the layers this frame submits (projection layers and quads, back to front) the way the
//! runtime would — quads with premultiplied alpha, sampled once with a bilinear tap — into an
//! RGBA8 sRGB image, and reads it back for PNGs. It shows what *we* composite; the game under an
//! overlay and the runtime's own distortion/lens correction are not part of it.
//!
//! Only recorded on capture frames: all quad surfaces are redrawn that frame so their images are
//! acquired (and so may be read) while the composite runs.

use anyhow::Result;
use ash::vk;
use glam::{Mat4, Vec4};

use super::device::VkContext;
use super::image::{GpuImage, HostBuffer, barriers, range, record_readback, transition};
use super::shaders::{ShaderSet, module};

pub const FORMAT: vk::Format = vk::Format::R8G8B8A8_SRGB;
const MAX_LAYERS: u32 = 128;

#[repr(C)]
#[derive(Clone, Copy)]
struct Push {
    mvp: Mat4,
    uv: Vec4,
}

/// One layer as submitted this frame.
pub enum CompositeLayer {
    /// A 2-layer array image (one array layer per eye), currently COLOR_ATTACHMENT_OPTIMAL.
    /// `opaque`: submitted without alpha blending (alpha is ignored).
    Projection { image: vk::Image, view: vk::ImageView, opaque: bool },
    /// A 2D quad image (COLOR_ATTACHMENT_OPTIMAL). `model` maps the unit quad (-1..1) to stage
    /// space; `uv` is the used part of the image (sub-image / capacity).
    Quad { image: vk::Image, view: vk::ImageView, model: Mat4, uv: [f32; 2], half_angle: f32 },
}

pub struct EyeCompositor {
    device: ash::Device,
    set_layout: vk::DescriptorSetLayout,
    set_layout_array: vk::DescriptorSetLayout,
    layout_quad: vk::PipelineLayout,
    layout_layer: vk::PipelineLayout,
    pipe_quad: vk::Pipeline,
    pipe_layer: vk::Pipeline,
    pool: vk::DescriptorPool,
    sampler: vk::Sampler,
    pub target: GpuImage,
    eye_views: [vk::ImageView; 2],
    pub readback: HostBuffer,
}

impl EyeCompositor {
    pub fn new(vkc: &VkContext, shaders: &ShaderSet, extent: vk::Extent2D) -> Result<Self> {
        let d = &vkc.device;
        unsafe {
            let binding = |_| {
                [vk::DescriptorSetLayoutBinding::default()
                    .binding(0)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT)]
            };
            let set_layout = d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&binding(0)), None)?;
            let set_layout_array = d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&binding(1)), None)?;
            let ranges = [vk::PushConstantRange {
                stage_flags: vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                offset: 0,
                size: size_of::<Push>() as u32,
            }];
            let layout_quad = d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&[set_layout]).push_constant_ranges(&ranges), None)?;
            let layout_layer =
                d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&[set_layout_array]).push_constant_ranges(&ranges), None)?;
            let pool = d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(MAX_LAYERS)
                    .pool_sizes(&[vk::DescriptorPoolSize { ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER, descriptor_count: MAX_LAYERS }]),
                None,
            )?;
            let sampler = d.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .max_lod(0.0),
                None,
            )?;
            let (pipe_quad, pipe_layer) = Self::build(d, layout_quad, layout_layer, shaders)?;
            let target = GpuImage::with_layers(vkc, FORMAT, extent, 2, vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC)?;
            let mk_view = |l: u32| {
                d.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(target.image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(FORMAT)
                        .subresource_range(vk::ImageSubresourceRange { base_array_layer: l, ..range(vk::ImageAspectFlags::COLOR, 1) }),
                    None,
                )
            };
            let eye_views = [mk_view(0)?, mk_view(1)?];
            let readback = HostBuffer::new(vkc, extent.width as u64 * extent.height as u64 * 8, vk::BufferUsageFlags::TRANSFER_DST)?;
            Ok(Self { device: d.clone(), set_layout, set_layout_array, layout_quad, layout_layer, pipe_quad, pipe_layer, pool, sampler, target, eye_views, readback })
        }
    }

    fn build(d: &ash::Device, layout_quad: vk::PipelineLayout, layout_layer: vk::PipelineLayout, shaders: &ShaderSet) -> Result<(vk::Pipeline, vk::Pipeline)> {
        let qv = module(d, shaders.get("composite_quad.vert"))?;
        let qf = module(d, shaders.get("composite_quad.frag"))?;
        let fv = module(d, shaders.get("fullscreen.vert"))?;
        let lf = module(d, shaders.get("composite_layer.frag"))?;
        let mk = |v: vk::ShaderModule, f: vk::ShaderModule, layout: vk::PipelineLayout| -> Result<vk::Pipeline> {
            let stages = [
                vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::VERTEX).module(v).name(c"main"),
                vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(f).name(c"main"),
            ];
            let vi = vk::PipelineVertexInputStateCreateInfo::default();
            let ia = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
            let vp = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
            let rs = vk::PipelineRasterizationStateCreateInfo::default().polygon_mode(vk::PolygonMode::FILL).cull_mode(vk::CullModeFlags::NONE).line_width(1.0);
            let ms = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
            let ba = [vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::ONE)
                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .color_blend_op(vk::BlendOp::ADD)
                .src_alpha_blend_factor(vk::BlendFactor::ONE)
                .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .alpha_blend_op(vk::BlendOp::ADD)
                .color_write_mask(vk::ColorComponentFlags::RGBA)];
            let cb = vk::PipelineColorBlendStateCreateInfo::default().attachments(&ba);
            let dynst = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
            let dy = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynst);
            let fmts = [FORMAT];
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
        let r = (|| Ok((mk(qv, qf, layout_quad)?, mk(fv, lf, layout_layer)?)))();
        unsafe {
            for m in [qv, qf, fv, lf] {
                d.destroy_shader_module(m, None);
            }
        }
        r
    }

    pub fn rebuild(&mut self, shaders: &ShaderSet) -> Result<()> {
        let (q, l) = Self::build(&self.device, self.layout_quad, self.layout_layer, shaders)?;
        unsafe {
            self.device.destroy_pipeline(std::mem::replace(&mut self.pipe_quad, q), None);
            self.device.destroy_pipeline(std::mem::replace(&mut self.pipe_layer, l), None);
        }
        Ok(())
    }

    /// Records the composite of both eyes and the readback into `self.readback` (left eye, then
    /// right eye, each `w * h * 4` sRGB RGBA bytes). `view_proj[eye]`: stage -> clip.
    pub fn record(&mut self, cmd: vk::CommandBuffer, view_proj: [Mat4; 2], layers: &[CompositeLayer]) -> Result<()> {
        let d = &self.device;
        let ext = self.target.extent;
        unsafe {
            d.reset_descriptor_pool(self.pool, vk::DescriptorPoolResetFlags::empty())?;
            // Sources -> shader read.
            let to_read: Vec<_> = layers
                .iter()
                .map(|l| match l {
                    CompositeLayer::Projection { image, .. } => transition(*image, 2, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL),
                    CompositeLayer::Quad { image, .. } => transition(*image, 1, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL),
                })
                .chain(std::iter::once(transition(self.target.image, 2, vk::ImageLayout::UNDEFINED, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)))
                .collect();
            barriers(d, cmd, &to_read);
            // One descriptor set per layer.
            let mut sets = Vec::new();
            for l in layers.iter().take(MAX_LAYERS as usize) {
                let (view, sl) = match l {
                    CompositeLayer::Projection { view, .. } => (*view, self.set_layout_array),
                    CompositeLayer::Quad { view, .. } => (*view, self.set_layout),
                };
                let set = d.allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(self.pool).set_layouts(&[sl]))?[0];
                let info = [vk::DescriptorImageInfo { sampler: self.sampler, image_view: view, image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL }];
                d.update_descriptor_sets(
                    &[vk::WriteDescriptorSet::default().dst_set(set).dst_binding(0).descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).image_info(&info)],
                    &[],
                );
                sets.push(set);
            }
            for eye in 0..2 {
                let area = vk::Rect2D { offset: vk::Offset2D::default(), extent: ext };
                let att = [vk::RenderingAttachmentInfo::default()
                    .image_view(self.eye_views[eye])
                    .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                    .load_op(vk::AttachmentLoadOp::CLEAR)
                    .store_op(vk::AttachmentStoreOp::STORE)
                    .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: [0.0, 0.0, 0.0, 1.0] } })];
                d.cmd_begin_rendering(cmd, &vk::RenderingInfo::default().render_area(area).layer_count(1).color_attachments(&att));
                d.cmd_set_viewport(cmd, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: ext.width as f32, height: ext.height as f32, min_depth: 0.0, max_depth: 1.0 }]);
                d.cmd_set_scissor(cmd, 0, &[area]);
                for (l, set) in layers.iter().zip(&sets) {
                    let (pipe, layout, push, verts) = match l {
                        CompositeLayer::Projection { opaque, .. } => (
                            self.pipe_layer,
                            self.layout_layer,
                            Push { mvp: Mat4::IDENTITY, uv: Vec4::new(0.0, 0.0, eye as f32, if *opaque { 1.0 } else { 0.0 }) },
                            3,
                        ),
                        CompositeLayer::Quad { model, uv, half_angle, .. } => (
                            self.pipe_quad,
                            self.layout_quad,
                            Push { mvp: view_proj[eye] * *model, uv: Vec4::new(uv[0], uv[1], *half_angle, 0.0) },
                            crate::xr::surface::vertex_count(*half_angle),
                        ),
                    };
                    let bytes = std::slice::from_raw_parts(&push as *const _ as *const u8, size_of::<Push>());
                    d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipe);
                    d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, layout, 0, &[*set], &[]);
                    d.cmd_push_constants(cmd, layout, vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT, 0, bytes);
                    d.cmd_draw(cmd, verts, 1, 0, 0);
                }
                d.cmd_end_rendering(cmd);
            }
            // Sources back to COLOR_ATTACHMENT_OPTIMAL (what xrReleaseSwapchainImage expects).
            let back: Vec<_> = layers
                .iter()
                .map(|l| match l {
                    CompositeLayer::Projection { image, .. } => transition(*image, 2, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL),
                    CompositeLayer::Quad { image, .. } => transition(*image, 1, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL),
                })
                .collect();
            barriers(d, cmd, &back);
            record_readback(d, cmd, self.target.image, 2, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, ext, self.readback.buffer);
        }
        Ok(())
    }
}

impl Drop for EyeCompositor {
    fn drop(&mut self) {
        let d = &self.device;
        unsafe {
            for v in self.eye_views {
                d.destroy_image_view(v, None);
            }
            self.target.destroy(d);
            self.readback.destroy(d);
            d.destroy_pipeline(self.pipe_quad, None);
            d.destroy_pipeline(self.pipe_layer, None);
            d.destroy_pipeline_layout(self.layout_quad, None);
            d.destroy_pipeline_layout(self.layout_layer, None);
            d.destroy_descriptor_pool(self.pool, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
            d.destroy_descriptor_set_layout(self.set_layout_array, None);
            d.destroy_sampler(self.sampler, None);
        }
    }
}
