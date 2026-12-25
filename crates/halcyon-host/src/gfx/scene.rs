//! The lasers layer: the second projection layer, composited over the window quads
//! (premultiplied alpha). Window rectangles go into its depth buffer first (no colour), so beams
//! and rings behind a window are hidden; then beams and pointer rings, depth tested.
//!
//! One shader pair, no vertex buffers (geometry from gl_VertexIndex), one UBO with per-eye
//! matrices, push constants select the mode. Multiview (viewMask 0b11) with dynamic rendering.

use anyhow::Result;
use ash::vk;
use glam::{Mat4, Vec4};

use super::device::VkContext;
use super::image::{HostBuffer, barriers, transition};
use super::shaders::{ShaderSet, module};

const MODE_LASER: u32 = 2;
const MODE_RING: u32 = 3;
const MODE_OCCLUDER: u32 = 4;
const MODE_BORDER: u32 = 5;
const MODE_BUTTON: u32 = 6;
const MODE_BACKDROP: u32 = 7;

/// Must match `Frame` in shaders/common.glsl (std140).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FrameUniforms {
    pub view_proj: [Mat4; 2],
    pub cam_pos: [Vec4; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct PushConstants {
    model: Mat4,
    color: Vec4,
    mode: u32,
    _pad: [u32; 3],
    extra: Vec4,
}

impl PushConstants {
    pub fn of(model: Mat4, color: Vec4) -> Self {
        Self { model, color, mode: 0, _pad: [0; 3], extra: Vec4::ZERO }
    }
}

/// What the lasers layer draws this frame (all in stage space).
#[derive(Default)]
pub struct LaserScene {
    /// (panel model, (half width, half height, corner radius, cylinder half-angle)).
    pub occluders: Vec<(Mat4, Vec4)>,
    /// (model whose z axis spans the beam, -z = far end; linear colour, alpha = strength left there).
    pub beams: Vec<(Mat4, Vec4)>,
    /// (unit quad scaled to the outer radius, linear colour with alpha = outer radius in mm).
    pub rings: Vec<(Mat4, Vec4)>,
    /// Window borders (FEATURES 2.23), drawn before the beams.
    pub borders: Vec<BorderDraw>,
    /// Window buttons (FEATURES 4.6), drawn after the borders.
    pub buttons: Vec<ButtonDraw>,
}

/// One round window button. The quad is flat, tangent to the window's surface at the button.
pub struct ButtonDraw {
    /// Quad pose, scaled to its half size (x, y, z all `half`).
    pub model: Mat4,
    /// Half size of the quad (m).
    pub half: f32,
    /// 0 close, 1 minimize.
    pub glyph: u32,
    /// Pointed at, 0..1.
    pub hover: f32,
    /// Fade, 0..1.
    pub alpha: f32,
    /// Amber of the pointed-at state, linear RGB.
    pub amber: [f32; 3],
}

/// One slot outline. Colours are linear.
pub struct BorderDraw {
    /// Window centre pose with the quad's scale: x/z = quad half width, y = quad half height.
    pub model: Mat4,
    /// Outline half size (m).
    pub half: [f32; 2],
    /// Cylinder half-angle of the quad (0 = flat).
    pub half_angle: f32,
    /// Linear RGB + opacity.
    pub color: Vec4,
}

/// One sheet of a file object: an image of the host's own, not a swapchain's.
pub struct ObjectDraw {
    pub image: vk::Image,
    pub view: vk::ImageView,
    /// Its pose, scaled to the half size.
    pub model: Mat4,
    /// The used part of the image.
    pub uv: [f32; 2],
    /// Beyond what is in the image itself.
    pub opacity: f32,
    pub panel: halcyon_proto::PanelId,
}

/// Sheets drawn at most in a frame.
const MAX_SHEETS: usize = 128;

struct Pipelines {
    blend: vk::Pipeline,
    occluder: vk::Pipeline,
    object: vk::Pipeline,
}

pub struct LaserLayer {
    device: ash::Device,
    color_format: vk::Format,
    depth_format: vk::Format,
    layout: vk::PipelineLayout,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    ubo: HostBuffer,
    /// For the sheets of file objects: `layout` with an image as set 1.
    object_layout: vk::PipelineLayout,
    image_layout: vk::DescriptorSetLayout,
    image_pool: vk::DescriptorPool,
    sampler: vk::Sampler,
    pipes: Pipelines,
}

impl LaserLayer {
    pub fn new(vkc: &VkContext, shaders: &ShaderSet, color_format: vk::Format, depth_format: vk::Format) -> Result<Self> {
        let d = &vkc.device;
        unsafe {
            let bindings = [vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)];
            let set_layout = d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)?;
            let pool = d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&[vk::DescriptorPoolSize { ty: vk::DescriptorType::UNIFORM_BUFFER, descriptor_count: 1 }]),
                None,
            )?;
            let set = d.allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&[set_layout]))?[0];
            // One UBO: the host keeps one frame in flight.
            let size = size_of::<FrameUniforms>() as u64;
            let ubo = HostBuffer::new(vkc, size, vk::BufferUsageFlags::UNIFORM_BUFFER)?;
            let bi = [vk::DescriptorBufferInfo { buffer: ubo.buffer, offset: 0, range: size }];
            d.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default().dst_set(set).dst_binding(0).descriptor_type(vk::DescriptorType::UNIFORM_BUFFER).buffer_info(&bi)],
                &[],
            );
            let ranges = [vk::PushConstantRange {
                stage_flags: vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                offset: 0,
                size: size_of::<PushConstants>() as u32,
            }];
            let layout = d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&[set_layout]).push_constant_ranges(&ranges), None)?;
            let bindings = [vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
            let image_layout = d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)?;
            let image_pool = d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(MAX_SHEETS as u32)
                    .pool_sizes(&[vk::DescriptorPoolSize { ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER, descriptor_count: MAX_SHEETS as u32 }]),
                None,
            )?;
            let sampler = d.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )?;
            let object_layout =
                d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&[set_layout, image_layout]).push_constant_ranges(&ranges), None)?;
            let pipes = Self::build(d, [layout, object_layout], shaders, color_format, depth_format)?;
            Ok(Self { device: d.clone(), color_format, depth_format, layout, set_layout, pool, set, ubo, object_layout, image_layout, image_pool, sampler, pipes })
        }
    }

    fn build(d: &ash::Device, [layout, object_layout]: [vk::PipelineLayout; 2], shaders: &ShaderSet, color: vk::Format, depth: vk::Format) -> Result<Pipelines> {
        let vert = module(d, shaders.get("scene.vert"))?;
        let frag = module(d, shaders.get("scene.frag"))?;
        let object_vert = module(d, shaders.get("object.vert"))?;
        let object_frag = module(d, shaders.get("object.frag"))?;
        let stages = |vert, frag| {
            [
                vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::VERTEX).module(vert).name(c"main"),
                vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(frag).name(c"main"),
            ]
        };
        let vi = vk::PipelineVertexInputStateCreateInfo::default();
        let ia = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let vp = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let rs = vk::PipelineRasterizationStateCreateInfo::default().polygon_mode(vk::PolygonMode::FILL).cull_mode(vk::CullModeFlags::NONE).line_width(1.0);
        let ms = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let ds = vk::PipelineDepthStencilStateCreateInfo::default().depth_compare_op(vk::CompareOp::LESS);
        let dyn_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR, vk::DynamicState::DEPTH_TEST_ENABLE, vk::DynamicState::DEPTH_WRITE_ENABLE];
        let dy = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dyn_states);
        let colors = [color];
        let premul = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::ONE)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let none = [vk::PipelineColorBlendAttachmentState::default().color_write_mask(vk::ColorComponentFlags::empty())];
        let mk = |stages: [vk::PipelineShaderStageCreateInfo; 2], layout, att: &[vk::PipelineColorBlendAttachmentState]| -> Result<vk::Pipeline> {
            let cb = vk::PipelineColorBlendStateCreateInfo::default().attachments(att);
            let mut rendering = vk::PipelineRenderingCreateInfo::default().view_mask(0b11).color_attachment_formats(&colors).depth_attachment_format(depth);
            let ci = vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&vi)
                .input_assembly_state(&ia)
                .viewport_state(&vp)
                .rasterization_state(&rs)
                .multisample_state(&ms)
                .depth_stencil_state(&ds)
                .color_blend_state(&cb)
                .dynamic_state(&dy)
                .layout(layout)
                .push_next(&mut rendering);
            Ok(unsafe { d.create_graphics_pipelines(vk::PipelineCache::null(), &[ci], None).map_err(|(_, e)| e)?[0] })
        };
        let r = (|| Ok(Pipelines {
            blend: mk(stages(vert, frag), layout, &premul)?,
            occluder: mk(stages(vert, frag), layout, &none)?,
            object: mk(stages(object_vert, object_frag), object_layout, &premul)?,
        }))();
        unsafe {
            for m in [vert, frag, object_vert, object_frag] {
                d.destroy_shader_module(m, None);
            }
        }
        r
    }

    /// New shaders: build new pipelines; the old ones stay if that fails. The caller makes sure
    /// no frame using the old pipelines is in flight.
    pub fn rebuild(&mut self, shaders: &ShaderSet) -> Result<()> {
        let p = Self::build(&self.device, [self.layout, self.object_layout], shaders, self.color_format, self.depth_format)?;
        let old = std::mem::replace(&mut self.pipes, p);
        unsafe {
            self.device.destroy_pipeline(old.blend, None);
            self.device.destroy_pipeline(old.occluder, None);
            self.device.destroy_pipeline(old.object, None);
        }
        Ok(())
    }

    /// For other pipelines of this pass: the layout with the cameras as set 0, and that set.
    pub(super) fn frame_layout(&self) -> (vk::PipelineLayout, vk::DescriptorSet) {
        (self.layout, self.set)
    }

    pub fn update_uniforms(&self, u: &FrameUniforms) {
        unsafe { std::ptr::write_unaligned(self.ubo.ptr as *mut FrameUniforms, *u) };
    }

    fn push(&self, cmd: vk::CommandBuffer, model: Mat4, color: Vec4, mode: u32) {
        self.push_ex(cmd, model, color, mode, Vec4::ZERO);
    }

    fn push_ex(&self, cmd: vk::CommandBuffer, model: Mat4, color: Vec4, mode: u32, extra: Vec4) {
        let pc = PushConstants { model, color, mode, _pad: [0; 3], extra };
        let bytes = unsafe { std::slice::from_raw_parts(&pc as *const _ as *const u8, size_of::<PushConstants>()) };
        unsafe { self.device.cmd_push_constants(cmd, self.layout, vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT, 0, bytes) };
    }

    /// Inside vkCmdBeginRendering (viewMask 0b11, depth cleared to 1).
    pub fn record_occluders(&self, cmd: vk::CommandBuffer, extent: vk::Extent2D, scene: &LaserScene) {
        let d = &self.device;
        unsafe {
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipes.occluder);
            d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[self.set], &[]);
            d.cmd_set_viewport(cmd, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: extent.width as f32, height: extent.height as f32, min_depth: 0.0, max_depth: 1.0 }]);
            d.cmd_set_scissor(cmd, 0, &[vk::Rect2D { offset: vk::Offset2D::default(), extent }]);
            d.cmd_set_depth_test_enable(cmd, true);
            d.cmd_set_depth_write_enable(cmd, true);
            for (m, p) in &scene.occluders {
                self.push(cmd, *m, *p, MODE_OCCLUDER);
                d.cmd_draw(cmd, crate::xr::surface::vertex_count(p.w), 1, 0, 0);
            }
        }
    }

    /// Dims the sky behind the dashboard, so text without a panel reads against bright parts of
    /// it. Inside the environment's own pass, after the environment.
    pub fn record_backdrop(&self, cmd: vk::CommandBuffer, extent: vk::Extent2D, model: Mat4, opacity: f32) {
        let d = &self.device;
        unsafe {
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipes.blend);
            d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[self.set], &[]);
            d.cmd_set_viewport(cmd, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: extent.width as f32, height: extent.height as f32, min_depth: 0.0, max_depth: 1.0 }]);
            d.cmd_set_scissor(cmd, 0, &[vk::Rect2D { offset: vk::Offset2D::default(), extent }]);
            d.cmd_set_depth_test_enable(cmd, false);
            d.cmd_set_depth_write_enable(cmd, false);
            self.push(cmd, model, Vec4::new(0.0, 0.0, 0.0, opacity), MODE_BACKDROP);
            d.cmd_draw(cmd, 6, 1, 0, 0);
        }
    }

    /// Before the pass that [`Self::record_objects`] is part of: makes the images readable.
    pub fn prepare_objects(&self, cmd: vk::CommandBuffer, sheets: &[ObjectDraw]) {
        self.move_objects(cmd, sheets, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
    }

    /// After that pass: ready to be drawn into again.
    pub fn finish_objects(&self, cmd: vk::CommandBuffer, sheets: &[ObjectDraw]) {
        self.move_objects(cmd, sheets, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
    }

    fn move_objects(&self, cmd: vk::CommandBuffer, sheets: &[ObjectDraw], from: vk::ImageLayout, to: vk::ImageLayout) {
        if !sheets.is_empty() {
            let moves: Vec<_> = sheets.iter().map(|s| transition(s.image, 1, from, to)).collect();
            unsafe { barriers(&self.device, cmd, &moves) };
        }
    }

    /// The sheets of the file objects, back to front, behind the windows that are in front of
    /// them. Once per submission: the host keeps one in flight. `models`: a sheet that is the screen
    /// of one writes depth, and the glass of the model comes right after it.
    pub fn record_objects(&self, cmd: vk::CommandBuffer, extent: vk::Extent2D, sheets: &[ObjectDraw], (meshes, models): (&super::mesh::MeshLayer, &[super::mesh::Instance])) -> Result<()> {
        if sheets.is_empty() {
            return Ok(());
        }
        let d = &self.device;
        unsafe {
            d.reset_descriptor_pool(self.image_pool, vk::DescriptorPoolResetFlags::empty())?;
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipes.object);
            d.cmd_set_viewport(cmd, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: extent.width as f32, height: extent.height as f32, min_depth: 0.0, max_depth: 1.0 }]);
            d.cmd_set_scissor(cmd, 0, &[vk::Rect2D { offset: vk::Offset2D::default(), extent }]);
            d.cmd_set_depth_test_enable(cmd, true);
            d.cmd_set_depth_write_enable(cmd, false);
            // The nearest ones, should there ever be too many.
            for s in &sheets[sheets.len().saturating_sub(MAX_SHEETS)..] {
                let set = d.allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(self.image_pool).set_layouts(&[self.image_layout]))?[0];
                let info = [vk::DescriptorImageInfo { sampler: self.sampler, image_view: s.view, image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL }];
                d.update_descriptor_sets(
                    &[vk::WriteDescriptorSet::default().dst_set(set).dst_binding(0).descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).image_info(&info)],
                    &[],
                );
                d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, self.object_layout, 0, &[self.set, set], &[]);
                let screen = models.iter().any(|m| m.picture == s.panel);
                let pc = PushConstants::of(s.model, Vec4::new(s.uv[0], s.uv[1], s.opacity, if screen { 1.0 } else { 0.0 }));
                let bytes = std::slice::from_raw_parts(&pc as *const _ as *const u8, size_of::<PushConstants>());
                d.cmd_push_constants(cmd, self.object_layout, vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT, 0, bytes);
                d.cmd_set_depth_write_enable(cmd, screen);
                d.cmd_draw(cmd, 6, 1, 0, 0);
                if screen {
                    models.iter().filter(|m| m.picture == s.panel).for_each(|m| meshes.record_glass(cmd, extent, m));
                    d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipes.object);
                    d.cmd_set_depth_test_enable(cmd, true);
                }
            }
        }
        Ok(())
    }

    /// Window borders and buttons, after windows and the orb have populated depth.
    pub fn record_frames(&self, cmd: vk::CommandBuffer, scene: &LaserScene) {
        self.bind_blend(cmd);
        let d = &self.device;
        unsafe {
            for b in &scene.borders {
                let extra = Vec4::new(b.half[0], b.half[1], b.half_angle, 0.0);
                self.push_ex(cmd, b.model, b.color, MODE_BORDER, extra);
                d.cmd_draw(cmd, crate::xr::surface::vertex_count(b.half_angle), 1, 0, 0);
            }
            for b in &scene.buttons {
                let amber = Vec4::new(b.amber[0], b.amber[1], b.amber[2], b.alpha);
                self.push_ex(cmd, b.model, amber, MODE_BUTTON, Vec4::new(b.glyph as f32, b.hover, 0.0, b.half));
                d.cmd_draw(cmd, 6, 1, 0, 0);
            }
        }
    }

    fn bind_blend(&self, cmd: vk::CommandBuffer) {
        let d = &self.device;
        unsafe {
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipes.blend);
            d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[self.set], &[]);
            d.cmd_set_depth_test_enable(cmd, true);
            d.cmd_set_depth_write_enable(cmd, false);
        }
    }

    /// Draw the pointers after windows and the orb have populated depth.
    pub fn record_pointers(&self, cmd: vk::CommandBuffer, scene: &LaserScene) {
        self.bind_blend(cmd);
        let d = &self.device;
        unsafe {
            for (m, c) in &scene.beams {
                self.push(cmd, *m, *c, MODE_LASER);
                d.cmd_draw(cmd, 6, 1, 0, 0);
            }
            for (m, c) in &scene.rings {
                self.push(cmd, *m, *c, MODE_RING);
                d.cmd_draw(cmd, 6, 1, 0, 0);
            }
        }
    }
}

impl Drop for LaserLayer {
    fn drop(&mut self) {
        let d = &self.device;
        unsafe {
            d.destroy_pipeline(self.pipes.blend, None);
            d.destroy_pipeline(self.pipes.occluder, None);
            d.destroy_pipeline(self.pipes.object, None);
            d.destroy_pipeline_layout(self.object_layout, None);
            d.destroy_descriptor_pool(self.image_pool, None);
            d.destroy_descriptor_set_layout(self.image_layout, None);
            d.destroy_sampler(self.sampler, None);
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_descriptor_pool(self.pool, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
            self.ubo.destroy(d);
        }
    }
}
