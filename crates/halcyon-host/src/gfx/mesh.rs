//! Lit 3D models in the lasers layer: hand tools such as the sort gun, partly of glass. They are
//! uploaded once. Solid parts write depth and come first; then the screen on the model, which is a
//! panel; then the glass, blended, its back faces before its front faces ([`LaserLayer::record_objects`]
//! calls for it at the right time). The shading is in shaders/mesh.glsl.

use std::ops::Range;

use anyhow::Result;
use ash::vk;
use glam::{Mat4, Vec4};
use halcyon_proto::PanelId;

use super::device::VkContext;
use super::image::HostBuffer;
use super::scene::{LaserLayer, PushConstants};
use super::shaders::{ShaderSet, module};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    /// Linear, not premultiplied.
    pub color: [f32; 4],
    pub emissive: f32,
}

/// Metres, triangles counter-clockwise from outside.
pub struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// The first so many are solid, the rest is glass.
    pub solid_indices: usize,
    /// Vertices of a part that is not always there.
    pub loaded: Range<usize>,
}

/// One to draw.
#[derive(Clone, Copy, Debug)]
pub struct Instance {
    /// Its place among the meshes.
    pub mesh: usize,
    /// With the part that is not always there.
    pub loaded: bool,
    /// The panel among the file objects that is its screen: the glass follows it.
    pub picture: PanelId,
    pub model: Mat4,
}

/// Solid and glass indices.
type Parts = [Range<u32>; 2];

struct Uploaded {
    vertices: HostBuffer,
    indices: HostBuffer,
    /// Without and with the part that is not always there.
    parts: [Parts; 2],
}

struct Pipelines {
    solid: vk::Pipeline,
    glass: vk::Pipeline,
}

pub struct MeshLayer {
    device: ash::Device,
    formats: [vk::Format; 2],
    layout: vk::PipelineLayout,
    frame: vk::DescriptorSet,
    pipes: Pipelines,
    meshes: Vec<Uploaded>,
}

/// The indices as they are drawn: solid and glass, first without the part in `loaded`, then all.
fn sorted(m: &Mesh) -> (Vec<u32>, [Parts; 2]) {
    let mut out = Vec::with_capacity(m.indices.len() * 2);
    let (solid, glass) = m.indices.split_at(m.solid_indices);
    let mut add = |all: bool, from: &[u32]| {
        let start = out.len() as u32;
        out.extend(from.chunks_exact(3).filter(|t| all || !m.loaded.contains(&(t[0] as usize))).flatten());
        start..out.len() as u32
    };
    let parts = [false, true].map(|all| [add(all, solid), add(all, glass)]);
    (out, parts)
}

fn bytes<T: Copy>(of: &[T]) -> &[u8] {
    // SAFETY: only used for plain numbers without padding.
    unsafe { std::slice::from_raw_parts(of.as_ptr().cast(), size_of_val(of)) }
}

impl MeshLayer {
    /// Drawn in the pass of `lasers`, with its cameras. Dropped before it.
    pub fn new(vkc: &VkContext, shaders: &ShaderSet, lasers: &LaserLayer, color: vk::Format, depth: vk::Format, meshes: &[Mesh]) -> Result<Self> {
        let d = &vkc.device;
        let (layout, frame) = lasers.frame_layout();
        let formats = [color, depth];
        let pipes = Self::build(d, layout, shaders, formats)?;
        let upload = |data: &[u8], usage| -> Result<HostBuffer> {
            let b = HostBuffer::new(vkc, data.len().max(4) as u64, usage)?;
            unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), b.ptr, data.len()) };
            Ok(b)
        };
        let mut out = Self { device: d.clone(), formats, layout, frame, pipes, meshes: Vec::new() };
        for m in meshes {
            let (indices, parts) = sorted(m);
            out.meshes.push(Uploaded { vertices: upload(bytes(&m.vertices), vk::BufferUsageFlags::VERTEX_BUFFER)?, indices: upload(bytes(&indices), vk::BufferUsageFlags::INDEX_BUFFER)?, parts });
        }
        Ok(out)
    }

    fn build(d: &ash::Device, layout: vk::PipelineLayout, shaders: &ShaderSet, [color, depth]: [vk::Format; 2]) -> Result<Pipelines> {
        let vert = module(d, shaders.get("mesh.vert"))?;
        let frag = module(d, shaders.get("mesh.frag"))?;
        let stages = [
            vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::VERTEX).module(vert).name(c"main"),
            vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(frag).name(c"main"),
        ];
        let bindings = [vk::VertexInputBindingDescription { binding: 0, stride: size_of::<Vertex>() as u32, input_rate: vk::VertexInputRate::VERTEX }];
        let attribute = |location, format, offset: usize| vk::VertexInputAttributeDescription { location, binding: 0, format, offset: offset as u32 };
        let attributes = [
            attribute(0, vk::Format::R32G32B32_SFLOAT, std::mem::offset_of!(Vertex, pos)),
            attribute(1, vk::Format::R32G32B32_SFLOAT, std::mem::offset_of!(Vertex, normal)),
            attribute(2, vk::Format::R32G32B32A32_SFLOAT, std::mem::offset_of!(Vertex, color)),
            attribute(3, vk::Format::R32_SFLOAT, std::mem::offset_of!(Vertex, emissive)),
        ];
        let vi = vk::PipelineVertexInputStateCreateInfo::default().vertex_binding_descriptions(&bindings).vertex_attribute_descriptions(&attributes);
        let ia = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let vp = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let rs = vk::PipelineRasterizationStateCreateInfo::default().polygon_mode(vk::PolygonMode::FILL).front_face(vk::FrontFace::COUNTER_CLOCKWISE).line_width(1.0);
        let ms = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let ds = vk::PipelineDepthStencilStateCreateInfo::default().depth_test_enable(true).depth_compare_op(vk::CompareOp::LESS);
        let dynamic = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR, vk::DynamicState::CULL_MODE, vk::DynamicState::DEPTH_WRITE_ENABLE];
        let dy = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic);
        let colors = [color];
        let mk = |blend: bool| -> Result<vk::Pipeline> {
            let att = [vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(blend)
                .src_color_blend_factor(vk::BlendFactor::ONE)
                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .color_blend_op(vk::BlendOp::ADD)
                .src_alpha_blend_factor(vk::BlendFactor::ONE)
                .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .alpha_blend_op(vk::BlendOp::ADD)
                .color_write_mask(vk::ColorComponentFlags::RGBA)];
            let cb = vk::PipelineColorBlendStateCreateInfo::default().attachments(&att);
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
        let r = (|| Ok(Pipelines { solid: mk(false)?, glass: mk(true)? }))();
        unsafe {
            d.destroy_shader_module(vert, None);
            d.destroy_shader_module(frag, None);
        }
        r
    }

    /// Like [`LaserLayer::rebuild`].
    pub fn rebuild(&mut self, shaders: &ShaderSet) -> Result<()> {
        let old = std::mem::replace(&mut self.pipes, Self::build(&self.device, self.layout, shaders, self.formats)?);
        unsafe {
            self.device.destroy_pipeline(old.solid, None);
            self.device.destroy_pipeline(old.glass, None);
        }
        Ok(())
    }

    /// After the occluders, before anything that is blended.
    pub fn record_solid(&self, cmd: vk::CommandBuffer, extent: vk::Extent2D, all: &[Instance]) {
        for i in all {
            self.record(cmd, extent, i, 0, vk::CullModeFlags::BACK);
        }
    }

    /// Right after its screen.
    pub fn record_glass(&self, cmd: vk::CommandBuffer, extent: vk::Extent2D, i: &Instance) {
        self.record(cmd, extent, i, 1, vk::CullModeFlags::FRONT);
        self.record(cmd, extent, i, 1, vk::CullModeFlags::BACK);
    }

    fn record(&self, cmd: vk::CommandBuffer, extent: vk::Extent2D, i: &Instance, part: usize, cull: vk::CullModeFlags) {
        let (d, Some(m)) = (&self.device, self.meshes.get(i.mesh)) else { return };
        let range = &m.parts[usize::from(i.loaded)][part];
        if range.is_empty() {
            return;
        }
        let stages = vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT;
        let pc = [PushConstants::of(i.model, Vec4::ZERO)];
        unsafe {
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, if part == 0 { self.pipes.solid } else { self.pipes.glass });
            d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[self.frame], &[]);
            d.cmd_set_viewport(cmd, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: extent.width as f32, height: extent.height as f32, min_depth: 0.0, max_depth: 1.0 }]);
            d.cmd_set_scissor(cmd, 0, &[vk::Rect2D { offset: vk::Offset2D::default(), extent }]);
            d.cmd_set_cull_mode(cmd, cull);
            d.cmd_set_depth_write_enable(cmd, part == 0);
            d.cmd_push_constants(cmd, self.layout, stages, 0, bytes(&pc));
            d.cmd_bind_vertex_buffers(cmd, 0, &[m.vertices.buffer], &[0]);
            d.cmd_bind_index_buffer(cmd, m.indices.buffer, 0, vk::IndexType::UINT32);
            d.cmd_draw_indexed(cmd, range.len() as u32, 1, range.start, 0, 0);
        }
    }
}

impl Drop for MeshLayer {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_pipeline(self.pipes.solid, None);
            self.device.destroy_pipeline(self.pipes.glass, None);
            for m in &self.meshes {
                m.vertices.destroy(&self.device);
                m.indices.destroy(&self.device);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_loaded_part_can_be_left_out() {
        let m = Mesh { vertices: Vec::new(), indices: vec![0, 1, 2, 3, 4, 5, 6, 7, 8], solid_indices: 6, loaded: 3..6 };
        let (indices, parts) = sorted(&m);
        let of = |r: &Range<u32>| indices[r.start as usize..r.end as usize].to_vec();
        assert_eq!(parts.map(|p| p.map(|r| of(&r))), [[vec![0, 1, 2], vec![6, 7, 8]], [vec![0, 1, 2, 3, 4, 5], vec![6, 7, 8]]]);
    }
}
