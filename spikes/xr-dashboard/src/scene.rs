//! The 3D scene: gradient sky, floor grid, controller lasers (copied from spikes/xr-overlay,
//! cube dropped, laser beams added).
//!
//! One graphics pipeline, no vertex buffers (geometry comes from gl_VertexIndex), a
//! single UBO with per-eye matrices, and a push constant selecting what to draw.
//! Rendered once for both eyes via multiview (viewMask = 0b11) with Vulkan 1.3 dynamic
//! rendering into a 2-layer array image. Depth test/write are dynamic state (core 1.3).

use anyhow::Result;
use ash::vk;
use glam::{Mat4, Vec3, Vec4};


static VERT_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/scene.vert.spv"));
static FRAG_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/scene.frag.spv"));

const MODE_SKY: u32 = 0;
const MODE_FLOOR: u32 = 1;
const MODE_LASER: u32 = 2;
const MODE_RING: u32 = 3;
const MODE_WINDOW: u32 = 4;

/// Must match `Frame` in shaders/common.glsl (std140; all members are 16-byte aligned).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FrameUniforms {
    pub view_proj: [Mat4; 2],
    pub inv_view_proj: [Mat4; 2],
    pub cam_pos: [Vec4; 2],
    pub light_dir: Vec4,
    pub params: Vec4,
}

/// Must match `Push` in shaders/common.glsl.
#[repr(C)]
#[derive(Clone, Copy)]
struct PushConstants {
    model: Mat4,
    color: Vec4,
    mode: u32,
    _pad: [u32; 3],
}

pub struct Scene {
    pub pipeline: vk::Pipeline,
    /// Second projection layer (lasers + rings over the window quads): premultiplied alpha
    /// blending, no depth attachment.
    pub overlay_pipeline: vk::Pipeline,
    /// Depth-only window rectangles in the lasers layer (colour writes off).
    pub occluder_pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    ubo: vk::Buffer,
    ubo_mem: vk::DeviceMemory,
    ubo_ptr: *mut u8,
}

impl Scene {
    pub fn new(
        vk: &crate::vulkan::VkContext,
        color_format: vk::Format,
        depth_format: vk::Format,
    ) -> Result<Self> {
        let d = &vk.device;
        unsafe {
            // --- descriptors: one UBO ---------------------------------------------------
            let bindings = [vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)];
            let set_layout = d.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )?;
            let pool_sizes = [vk::DescriptorPoolSize {
                ty: vk::DescriptorType::UNIFORM_BUFFER,
                descriptor_count: 1,
            }];
            let pool = d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&pool_sizes),
                None,
            )?;
            let set = d.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(&[set_layout]),
            )?[0];

            // Single UBO is fine because the spike keeps one frame in flight.
            let ubo_size = size_of::<FrameUniforms>() as u64;
            let (ubo, ubo_mem, ubo_ptr) =
                vk.host_buffer(ubo_size, vk::BufferUsageFlags::UNIFORM_BUFFER)?;
            let buf_info = [vk::DescriptorBufferInfo {
                buffer: ubo,
                offset: 0,
                range: ubo_size,
            }];
            d.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                    .buffer_info(&buf_info)],
                &[],
            );

            // --- pipeline ---------------------------------------------------------------
            let push_ranges = [vk::PushConstantRange {
                stage_flags: vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                offset: 0,
                size: size_of::<PushConstants>() as u32,
            }];
            let layout = d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&[set_layout])
                    .push_constant_ranges(&push_ranges),
                None,
            )?;

            let vert = shader_module(d, VERT_SPV)?;
            let frag = shader_module(d, FRAG_SPV)?;
            let stages = [
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .module(vert)
                    .name(c"main"),
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .module(frag)
                    .name(c"main"),
            ];
            let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
            let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
                .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
            let viewport = vk::PipelineViewportStateCreateInfo::default()
                .viewport_count(1)
                .scissor_count(1);
            let raster = vk::PipelineRasterizationStateCreateInfo::default()
                .polygon_mode(vk::PolygonMode::FILL)
                .cull_mode(vk::CullModeFlags::NONE)
                .line_width(1.0);
            let msaa = vk::PipelineMultisampleStateCreateInfo::default()
                .rasterization_samples(vk::SampleCountFlags::TYPE_1);
            let depth = vk::PipelineDepthStencilStateCreateInfo::default()
                .depth_compare_op(vk::CompareOp::LESS);
            let blend_att = [vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(vk::ColorComponentFlags::RGBA)];
            let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_att);
            let dyn_states = [
                vk::DynamicState::VIEWPORT,
                vk::DynamicState::SCISSOR,
                vk::DynamicState::DEPTH_TEST_ENABLE,
                vk::DynamicState::DEPTH_WRITE_ENABLE,
            ];
            let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dyn_states);
            let color_formats = [color_format];
            // viewMask 0b11: every draw is broadcast to array layers 0 and 1 (left/right eye).
            let mut rendering = vk::PipelineRenderingCreateInfo::default()
                .view_mask(0b11)
                .color_attachment_formats(&color_formats)
                .depth_attachment_format(depth_format);

            let ci = vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport)
                .rasterization_state(&raster)
                .multisample_state(&msaa)
                .depth_stencil_state(&depth)
                .color_blend_state(&blend)
                .dynamic_state(&dynamic)
                .layout(layout)
                .push_next(&mut rendering);
            let pipeline = d
                .create_graphics_pipelines(vk::PipelineCache::null(), &[ci], None)
                .map_err(|(_, e)| e)?[0];

            // Overlay: same shaders, premultiplied "over" blending, colour only.
            let blend_ov = [vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::ONE)
                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .color_blend_op(vk::BlendOp::ADD)
                .src_alpha_blend_factor(vk::BlendFactor::ONE)
                .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .alpha_blend_op(vk::BlendOp::ADD)
                .color_write_mask(vk::ColorComponentFlags::RGBA)];
            let blend_ov_state = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_ov);
            let mut rendering_ov = vk::PipelineRenderingCreateInfo::default()
                .view_mask(0b11)
                .color_attachment_formats(&color_formats)
                .depth_attachment_format(depth_format);
            let ci_ov = vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport)
                .rasterization_state(&raster)
                .multisample_state(&msaa)
                .depth_stencil_state(&depth)
                .color_blend_state(&blend_ov_state)
                .dynamic_state(&dynamic)
                .layout(layout)
                .push_next(&mut rendering_ov);
            let overlay_pipeline = d
                .create_graphics_pipelines(vk::PipelineCache::null(), &[ci_ov], None)
                .map_err(|(_, e)| e)?[0];
            // Occluders: same, no colour writes; they only fill the layer's depth buffer.
            let blend_occ = [vk::PipelineColorBlendAttachmentState::default().color_write_mask(vk::ColorComponentFlags::empty())];
            let blend_occ_state = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_occ);
            let mut rendering_occ = vk::PipelineRenderingCreateInfo::default()
                .view_mask(0b11)
                .color_attachment_formats(&color_formats)
                .depth_attachment_format(depth_format);
            let ci_occ = vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport)
                .rasterization_state(&raster)
                .multisample_state(&msaa)
                .depth_stencil_state(&depth)
                .color_blend_state(&blend_occ_state)
                .dynamic_state(&dynamic)
                .layout(layout)
                .push_next(&mut rendering_occ);
            let occluder_pipeline = d
                .create_graphics_pipelines(vk::PipelineCache::null(), &[ci_occ], None)
                .map_err(|(_, e)| e)?[0];
            d.destroy_shader_module(vert, None);
            d.destroy_shader_module(frag, None);

            Ok(Self {
                pipeline,
                overlay_pipeline,
                occluder_pipeline,
                layout,
                set_layout,
                pool,
                set,
                ubo,
                ubo_mem,
                ubo_ptr,
            })
        }
    }

    pub fn update_uniforms(&self, u: &FrameUniforms) {
        unsafe { std::ptr::write_unaligned(self.ubo_ptr as *mut FrameUniforms, *u) };
    }

    fn begin(&self, d: &ash::Device, cmd: vk::CommandBuffer, pipeline: vk::Pipeline, extent: vk::Extent2D) {
        unsafe {
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
            d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[self.set], &[]);
            d.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport { x: 0.0, y: 0.0, width: extent.width as f32, height: extent.height as f32, min_depth: 0.0, max_depth: 1.0 }],
            );
            d.cmd_set_scissor(cmd, 0, &[vk::Rect2D { offset: vk::Offset2D::default(), extent }]);
        }
    }

    /// The 3D layer: sky and floor. Must be called inside vkCmdBeginRendering with viewMask 0b11
    /// and a depth attachment.
    #[allow(dead_code)]
    pub fn record(&self, d: &ash::Device, cmd: vk::CommandBuffer, extent: vk::Extent2D) {
        self.begin(d, cmd, self.pipeline, extent);
        unsafe {
            // Sky: full-screen, no depth.
            d.cmd_set_depth_test_enable(cmd, false);
            d.cmd_set_depth_write_enable(cmd, false);
            self.push(d, cmd, Mat4::IDENTITY, Vec4::ZERO, MODE_SKY);
            d.cmd_draw(cmd, 3, 1, 0, 0);

            // Floor: depth tested.
            d.cmd_set_depth_test_enable(cmd, true);
            d.cmd_set_depth_write_enable(cmd, true);
            self.push(d, cmd, Mat4::IDENTITY, Vec4::ZERO, MODE_FLOOR);
            d.cmd_draw(cmd, 6, 1, 0, 0);
        }
    }

    /// The overlay layer (over the window quads): window rectangles depth-only, then beams, then
    /// pointer rings, all depth tested, so what is behind a window is hidden. Inside
    /// vkCmdBeginRendering with viewMask 0b11 and a depth attachment cleared to 1.
    /// `occluders`: (model = unit quad scaled to the half size and posed like the window quad,
    /// colour = (half w, half h, corner radius) in metres); `beams`: (model matrix of a unit
    /// cube, linear colour); `rings`: (model matrix of the unit quad scaled to the outer radius,
    /// linear colour; alpha = outer radius in mm).
    pub fn record_overlay(
        &self, d: &ash::Device, cmd: vk::CommandBuffer, extent: vk::Extent2D,
        occluders: &[(Mat4, Vec4)], beams: &[(Mat4, Vec4)], rings: &[(Mat4, Vec4)],
    ) {
        self.begin(d, cmd, self.occluder_pipeline, extent);
        unsafe {
            d.cmd_set_depth_test_enable(cmd, true);
            d.cmd_set_depth_write_enable(cmd, true);
            for (model, params) in occluders {
                self.push(d, cmd, *model, *params, MODE_WINDOW);
                d.cmd_draw(cmd, 6, 1, 0, 0);
            }
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.overlay_pipeline);
            d.cmd_set_depth_write_enable(cmd, false);
            for (model, color) in beams {
                self.push(d, cmd, *model, *color, MODE_LASER);
                d.cmd_draw(cmd, 36, 1, 0, 0);
            }
            for (model, color) in rings {
                self.push(d, cmd, *model, *color, MODE_RING);
                d.cmd_draw(cmd, 6, 1, 0, 0);
            }
        }
    }

    fn push(&self, d: &ash::Device, cmd: vk::CommandBuffer, model: Mat4, color: Vec4, mode: u32) {
        let pc = PushConstants { model, color, mode, _pad: [0; 3] };
        let bytes = unsafe {
            std::slice::from_raw_parts(&pc as *const _ as *const u8, size_of::<PushConstants>())
        };
        unsafe {
            d.cmd_push_constants(
                cmd,
                self.layout,
                vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                0,
                bytes,
            )
        };
    }

    pub unsafe fn destroy(&self, d: &ash::Device) {
        unsafe {
            d.destroy_pipeline(self.pipeline, None);
            d.destroy_pipeline(self.overlay_pipeline, None);
            d.destroy_pipeline(self.occluder_pipeline, None);
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_descriptor_pool(self.pool, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
            d.destroy_buffer(self.ubo, None);
            d.free_memory(self.ubo_mem, None);
        }
    }
}

fn shader_module(d: &ash::Device, spv: &[u8]) -> Result<vk::ShaderModule> {
    let words = ash::util::read_spv(&mut std::io::Cursor::new(spv))?;
    Ok(unsafe { d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)? })
}

/// Vulkan-style projection (clip y points down, depth 0..1) from an asymmetric OpenXR FOV.
pub fn projection(fov: openxr::Fovf, near: f32, far: f32) -> Mat4 {
    let l = fov.angle_left.tan();
    let r = fov.angle_right.tan();
    let u = fov.angle_up.tan();
    let dn = fov.angle_down.tan();
    let w = r - l;
    let h = u - dn;
    Mat4::from_cols(
        Vec4::new(2.0 / w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, -2.0 / h, 0.0, 0.0),
        Vec4::new((r + l) / w, -(u + dn) / h, far / (near - far), -1.0),
        Vec4::new(0.0, 0.0, far * near / (near - far), 0.0),
    )
}

pub fn pose_to_mat(p: openxr::Posef) -> Mat4 {
    let q = glam::Quat::from_xyzw(p.orientation.x, p.orientation.y, p.orientation.z, p.orientation.w);
    let t = Vec3::new(p.position.x, p.position.y, p.position.z);
    Mat4::from_rotation_translation(q, t)
}
