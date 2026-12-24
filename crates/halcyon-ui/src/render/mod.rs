//! Native Vulkan 1.3 renderer for display lists (host side). Dynamic rendering, no render
//! passes. One pipeline, one instanced quad per primitive, one storage buffer of instances.
//!
//! Colour pipeline: inputs are sRGB straight alpha; shading is in linear light with
//! premultiplied alpha; the target is `R8G8B8A8_SRGB` so blending happens in linear light in
//! hardware and the result is encoded on write (premultiplied linear colour in an sRGB-format
//! image, which an OpenXR sRGB swapchain with premultiplied alpha decodes back correctly).
//! Text coverage is corrected so linear blending keeps the usual gamma-space stroke weight.

mod atlas;
mod icons;
mod pictures;

use crate::display::*;
use ash::vk;
use atlas::Atlas;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

pub use pictures::Picture;

pub const TARGET_FORMAT: vk::Format = vk::Format::R8G8B8A8_SRGB;
const STRIDE: usize = 16; // vec4s per instance
const MAX_INSTANCES: usize = 16384;
const MAX_CLIPS: usize = 4096;
/// Opacity of a full-colour icon drawn where a symbolic one was asked for.
pub const COLOUR_ICON_DIM: f32 = 0.85;
const CLIP_STRIDE: usize = 3;
const STAGING_BYTES: usize = 16 << 20;
const ATLAS_SIZE: u32 = 2048;
/// For new pictures, until the graphics card has them.
const PICTURE_STAGING: usize = 32 << 20;

const VERT_SRC: &str = include_str!("../../shaders/ui.vert");
const FRAG_SRC: &str = include_str!("../../shaders/ui.frag");

type Res<T> = Result<T, String>;
fn vk_err<T>(what: &'static str) -> impl Fn(T) -> String
where
    T: std::fmt::Debug,
{
    move |e| format!("{what}: {e:?}")
}

/// Vulkan handles the renderer needs. The host passes its own; `HeadlessGpu` makes one.
#[derive(Clone)]
pub struct GpuCtx {
    pub instance: ash::Instance,
    pub phys: vk::PhysicalDevice,
    pub device: ash::Device,
    pub queue: vk::Queue,
    pub queue_family: u32,
}

/// Where icons come from. `id` is the display-list image id (`app:<id>`, `icon:<name>`).
pub trait ImageSource {
    fn load(&mut self, id: &str) -> Option<ImageData>;

    /// If this id is a picture: that. It is asked for before [`Self::load`], and again when it is
    /// drawn after a long time.
    fn picture(&mut self, _id: &str) -> Option<Arc<Picture>> {
        None
    }
}

pub enum ImageData {
    Svg(Vec<u8>),
    Png(Vec<u8>),
}

pub struct Target {
    image: vk::Image,
    view: vk::ImageView,
    extent: vk::Extent2D,
    allocation: Option<(ash::Device, vk::DeviceMemory)>,
    /// Layout the image is currently in (tracked by the renderer).
    pub layout: vk::ImageLayout,
    /// Layout left behind after rendering.
    pub final_layout: vk::ImageLayout,
}

impl Target {
    pub fn image(&self) -> vk::Image {
        self.image
    }

    pub fn view(&self) -> vk::ImageView {
        self.view
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        if let Some((device, memory)) = &self.allocation {
            unsafe {
                device.destroy_image_view(self.view, None);
                device.destroy_image(self.image, None);
                device.free_memory(*memory, None);
            }
        }
    }
}

/// Handle to an uploaded radiance map. Ids are not reused: a destroyed map's id stays
/// invalid (rendering with it returns an error) even after its slot holds a newer map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnvId {
    slot: usize,
    generation: u32,
}

/// Common view for both eyes. The rotation is row-major from panel space (x right, y up,
/// z toward the viewer) to world space.
#[derive(Clone, Copy)]
pub struct GlassView {
    pub panel_to_world: [[f32; 3]; 3],
    /// Head centre relative to the panel centre, in panel-space metres.
    pub eye: [f32; 3],
    /// Physical width and height of the complete panel including transparent gutters.
    pub panel_metres: [f32; 2],
}

impl Default for GlassView {
    fn default() -> Self {
        Self {
            panel_to_world: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            eye: [0.0, 0.0, 1.0],
            panel_metres: [0.0, 0.0],
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RenderStats {
    pub instances: usize,
    pub glyphs_rasterized: usize,
    pub icons_rasterized: usize,
    pub pictures_uploaded: usize,
    /// The atlas was full, and everything in it had to be drawn again.
    pub atlas_cleared: bool,
    pub build_ms: f32,
    pub gpu_ms: f32,
}

struct Buf {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    ptr: *mut u8,
}

struct Img {
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
}

struct EnvSlot {
    img: Option<Img>,
    /// Bumped when the slot is reused, so stale `EnvId`s stay invalid.
    generation: u32,
}

#[derive(Clone, Copy)]
struct Slot {
    uv: [f32; 4],
    /// One colour (symbolic): a tint recolours it; otherwise a tint only dims it.
    mono: bool,
    w: f32,
    h: f32,
    left: f32,
    top: f32,
}

/// What a halo belongs to, with the bits of its size and blur in output px.
#[derive(PartialEq, Eq, Hash)]
enum HaloKey {
    Glyph(u32, u16, u16, u32, u32),
    Icon(String, u32, u32),
}

/// Blur of a halo in the atlas, px: it is kept that small, as nothing in it is sharp.
const HALO_SIGMA: f32 = 1.5;
/// Thin strokes lose most of their strength in the blur. This gives it back.
const HALO_GAIN: f32 = 5.0;

/// Blurs a coverage mask, with room for it on all sides: the new mask, its size and that room.
fn halo_mask(mask: &[u8], w: u32, h: u32, sigma: f32) -> (Vec<u8>, u32, u32, u32) {
    let pad = (sigma * 3.0).ceil() as usize;
    let (w, h) = (w as usize, h as usize);
    let (bw, bh) = (w + 2 * pad, h + 2 * pad);
    let mut kernel: Vec<f32> = (0..=2 * pad).map(|i| (-0.5 * ((i as f32 - pad as f32) / sigma).powi(2)).exp()).collect();
    let sum: f32 = kernel.iter().sum();
    kernel.iter_mut().for_each(|k| *k /= sum);
    // Across first, then down.
    let mut across = vec![0.0f32; bw * h];
    for y in 0..h {
        for x in 0..w {
            let v = mask[y * w + x] as f32 / 255.0;
            for (k, weight) in kernel.iter().enumerate() {
                across[y * bw + x + k] += v * weight;
            }
        }
    }
    let mut out = vec![0.0f32; bw * bh];
    for y in 0..h {
        for x in 0..bw {
            let v = across[y * bw + x];
            for (k, weight) in kernel.iter().enumerate() {
                out[(y + k) * bw + x] += v * weight;
            }
        }
    }
    let out = out.into_iter().map(|a| ((1.0 - (-HALO_GAIN * a).exp()) * 255.0).round() as u8).collect();
    (out, bw as u32, bh as u32, pad as u32)
}

struct Upload {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    data: Vec<u8>,
}

pub struct Renderer {
    ctx: GpuCtx,
    mem: vk::PhysicalDeviceMemoryProperties,
    ts_period: f32,
    ts_bits: u32,
    max_extent: u32,
    pool: vk::CommandPool,
    fence: vk::Fence,
    qpool: vk::QueryPool,
    set_layout: vk::DescriptorSetLayout,
    pipe_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    dpool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    sampler: vk::Sampler,
    env_sampler: vk::Sampler,
    inst: Buf,
    staging: Buf,
    atlas_img: Img,
    atlas: Atlas,
    glyphs: HashMap<(u32, u16, u32, u16, u8), Option<Slot>>,
    icons: HashMap<(String, u32), Option<Slot>>,
    /// Blurred letters and icons, with how much smaller they are than the output.
    halos: HashMap<HaloKey, Option<(Slot, f32)>>,
    uploads: Vec<Upload>,
    /// By image id.
    pictures: HashMap<String, pictures::Held>,
    /// Display lists so far.
    lists: u64,
    picture_layout: vk::DescriptorSetLayout,
    picture_pool: vk::DescriptorPool,
    picture_sampler: vk::Sampler,
    /// Bound where there is no picture.
    no_picture: vk::DescriptorSet,
    picture_staging: Buf,
    picture_bytes: usize,
    picture_uploads: Vec<pictures::Fresh>,
    /// The instances that need a picture, in order.
    shows: Vec<(usize, vk::DescriptorSet)>,
    /// Uploaded radiance maps; slot 0 is the neutral map. Freed slots are `None` and reused.
    envs: Vec<EnvSlot>,
    fonts: Vec<Arc<Vec<u8>>>,
    font_hash: u64,
    scale_ctx: swash::scale::ScaleContext,
    source: Box<dyn ImageSource>,
    atlas_overflow: bool,
    next_raster: Option<(f32, u32)>,
    next_opacity: f32,
    next_left_opacity: Option<(f32, f32)>,
}

impl Renderer {
    /// `fonts` is the same table the module shaped with (`Fonts::blobs()`).
    ///
    /// # Safety
    /// The Vulkan handles must remain valid until the renderer and all its targets are dropped.
    /// Enable dynamic
    /// rendering, use a graphics queue with timestamps, and externally synchronize queue/device
    /// access. Destroy the renderer before the device.
    pub unsafe fn new(
        ctx: GpuCtx,
        fonts: Vec<Arc<Vec<u8>>>,
        source: Box<dyn ImageSource>,
    ) -> Res<Renderer> {
        unsafe {
            let d = &ctx.device;
            let mem = ctx.instance.get_physical_device_memory_properties(ctx.phys);
            let limits = ctx.instance.get_physical_device_properties(ctx.phys).limits;
            let ts_period = limits.timestamp_period;
            let ts_bits = ctx
                .instance
                .get_physical_device_queue_family_properties(ctx.phys)
                .get(ctx.queue_family as usize)
                .ok_or("invalid graphics queue family")?
                .timestamp_valid_bits;
            if ts_bits == 0 {
                return Err("UI renderer requires a graphics queue with timestamps".into());
            }
            let pool = d
                .create_command_pool(
                    &vk::CommandPoolCreateInfo::default()
                        .queue_family_index(ctx.queue_family)
                        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                    None,
                )
                .map_err(vk_err("command pool"))?;
            let fence = d
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .map_err(vk_err("fence"))?;
            let qpool = d
                .create_query_pool(
                    &vk::QueryPoolCreateInfo::default()
                        .query_type(vk::QueryType::TIMESTAMP)
                        .query_count(2),
                    None,
                )
                .map_err(vk_err("query pool"))?;
            let sampler = d
                .create_sampler(
                    &vk::SamplerCreateInfo::default()
                        .mag_filter(vk::Filter::LINEAR)
                        .min_filter(vk::Filter::LINEAR)
                        .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                    None,
                )
                .map_err(vk_err("sampler"))?;
            let env_sampler = d
                .create_sampler(
                    &vk::SamplerCreateInfo::default()
                        .mag_filter(vk::Filter::LINEAR)
                        .min_filter(vk::Filter::LINEAR)
                        .address_mode_u(vk::SamplerAddressMode::REPEAT)
                        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                    None,
                )
                .map_err(vk_err("environment sampler"))?;
            let bindings = [
                vk::DescriptorSetLayoutBinding::default()
                    .binding(0)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(1)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(2)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            ];
            let set_layout = d
                .create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                    None,
                )
                .map_err(vk_err("set layout"))?;
            let picture_binding = [vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
            let picture_layout = d
                .create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&picture_binding), None)
                .map_err(vk_err("picture layout"))?;
            // One more for the neutral one.
            let picture_sets = pictures::MOST as u32 + 1;
            let picture_sizes = [vk::DescriptorPoolSize::default().ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).descriptor_count(picture_sets)];
            let picture_pool = d
                .create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default().flags(vk::DescriptorPoolCreateFlags::FREE_DESCRIPTOR_SET).max_sets(picture_sets).pool_sizes(&picture_sizes),
                    None,
                )
                .map_err(vk_err("picture pool"))?;
            let picture_sampler = d
                .create_sampler(
                    &vk::SamplerCreateInfo::default()
                        .mag_filter(vk::Filter::LINEAR)
                        .min_filter(vk::Filter::LINEAR)
                        .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
                        .max_lod(vk::LOD_CLAMP_NONE)
                        .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                    None,
                )
                .map_err(vk_err("picture sampler"))?;
            let layouts = [set_layout];
            let both = [set_layout, picture_layout];
            let pc = [vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
                .offset(0)
                .size(80)];
            let pipe_layout = d
                .create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default()
                        .set_layouts(&both)
                        .push_constant_ranges(&pc),
                    None,
                )
                .map_err(vk_err("pipeline layout"))?;
            let sizes = [
                vk::DescriptorPoolSize::default()
                    .ty(vk::DescriptorType::STORAGE_BUFFER)
                    .descriptor_count(1),
                vk::DescriptorPoolSize::default()
                    .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .descriptor_count(2),
            ];
            let dpool = d
                .create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(1)
                        .pool_sizes(&sizes),
                    None,
                )
                .map_err(vk_err("descriptor pool"))?;
            let set = d
                .allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(dpool)
                        .set_layouts(&layouts),
                )
                .map_err(vk_err("alloc set"))?[0];
            let mut r = Renderer {
                ctx: ctx.clone(),
                mem,
                ts_period,
                ts_bits,
                max_extent: limits.max_image_dimension2_d,
                pool,
                fence,
                qpool,
                set_layout,
                pipe_layout,
                pipeline: vk::Pipeline::null(),
                dpool,
                set,
                sampler,
                env_sampler,
                inst: Buf {
                    buffer: vk::Buffer::null(),
                    memory: vk::DeviceMemory::null(),
                    ptr: std::ptr::null_mut(),
                },
                staging: Buf {
                    buffer: vk::Buffer::null(),
                    memory: vk::DeviceMemory::null(),
                    ptr: std::ptr::null_mut(),
                },
                atlas_img: Img {
                    image: vk::Image::null(),
                    memory: vk::DeviceMemory::null(),
                    view: vk::ImageView::null(),
                },
                atlas: Atlas::new(ATLAS_SIZE),
                glyphs: HashMap::new(),
                icons: HashMap::new(),
                halos: HashMap::new(),
                uploads: vec![],
                pictures: HashMap::new(),
                lists: 0,
                picture_layout,
                picture_pool,
                picture_sampler,
                no_picture: vk::DescriptorSet::null(),
                picture_staging: Buf { buffer: vk::Buffer::null(), memory: vk::DeviceMemory::null(), ptr: std::ptr::null_mut() },
                picture_bytes: 0,
                picture_uploads: vec![],
                shows: vec![],
                envs: vec![],
                font_hash: font_table_hash(fonts.iter().map(|b| b.as_slice())),
                fonts,
                scale_ctx: swash::scale::ScaleContext::new(),
                source,
                atlas_overflow: false,
                next_raster: None,
                next_opacity: 1.0,
                next_left_opacity: None,
            };
            r.inst = r.host_buffer(
                ((MAX_INSTANCES * STRIDE + MAX_CLIPS * CLIP_STRIDE) * 16) as u64,
                vk::BufferUsageFlags::STORAGE_BUFFER,
            )?;
            r.staging = r.host_buffer(STAGING_BYTES as u64, vk::BufferUsageFlags::TRANSFER_SRC)?;
            r.picture_staging = r.host_buffer(PICTURE_STAGING as u64, vk::BufferUsageFlags::TRANSFER_SRC)?;
            r.atlas_img = r.make_image(
                vk::Format::R8G8B8A8_SRGB,
                ATLAS_SIZE,
                ATLAS_SIZE,
                vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            )?;
            r.clear_atlas()?;
            r.no_picture = r.picture_set(r.atlas_img.view)?;
            r.pipeline = r.build_pipeline(None)?;
            // neutral 1x1 environment so the set is always valid
            r.create_environment(1, 1, &[[0.02, 0.02, 0.02, 1.0]])?;
            r.write_descriptors(r.neutral_view());
            Ok(r)
        }
    }

    /// Rebuild the pipeline from shader files in `dir` (`ui.vert`, `ui.frag`), keeping the old
    /// pipeline on error (hot reload, PLAN 6.6). `None` uses the built-in sources.
    pub fn reload_shaders(&mut self, dir: Option<&Path>) -> Res<()> {
        let p = unsafe { self.build_pipeline(dir)? };
        unsafe {
            self.ctx.device.device_wait_idle().ok();
            self.ctx.device.destroy_pipeline(self.pipeline, None);
        }
        self.pipeline = p;
        Ok(())
    }

    fn compile(
        &self,
        dir: Option<&Path>,
        name: &str,
        builtin: &str,
        kind: shaderc::ShaderKind,
    ) -> Res<Vec<u32>> {
        let src = match dir.map(|d| std::fs::read_to_string(d.join(name))) {
            Some(Ok(s)) => s,
            Some(Err(e)) => return Err(format!("{name}: {e}")),
            None => builtin.to_string(),
        };
        let c = shaderc::Compiler::new().ok_or("shaderc init")?;
        let mut o = shaderc::CompileOptions::new().ok_or("shaderc options")?;
        o.set_target_env(
            shaderc::TargetEnv::Vulkan,
            shaderc::EnvVersion::Vulkan1_3 as u32,
        );
        o.set_optimization_level(shaderc::OptimizationLevel::Performance);
        c.compile_into_spirv(&src, kind, name, "main", Some(&o))
            .map(|a| a.as_binary().to_vec())
            .map_err(|e| format!("{name}: {e}"))
    }

    unsafe fn build_pipeline(&self, dir: Option<&Path>) -> Res<vk::Pipeline> {
        unsafe {
            let d = &self.ctx.device;
            let vs = self.compile(dir, "ui.vert", VERT_SRC, shaderc::ShaderKind::Vertex)?;
            let fs = self.compile(dir, "ui.frag", FRAG_SRC, shaderc::ShaderKind::Fragment)?;
            let vm = d
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&vs), None)
                .map_err(vk_err("vs"))?;
            let fm = match d
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&fs), None)
            {
                Ok(fm) => fm,
                Err(error) => {
                    d.destroy_shader_module(vm, None);
                    return Err(vk_err("fs")(error));
                }
            };
            let stages = [
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .module(vm)
                    .name(c"main"),
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .module(fm)
                    .name(c"main"),
            ];
            let vin = vk::PipelineVertexInputStateCreateInfo::default();
            let ia = vk::PipelineInputAssemblyStateCreateInfo::default()
                .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
            let vp = vk::PipelineViewportStateCreateInfo::default()
                .viewport_count(1)
                .scissor_count(1);
            let rs = vk::PipelineRasterizationStateCreateInfo::default()
                .polygon_mode(vk::PolygonMode::FILL)
                .cull_mode(vk::CullModeFlags::NONE)
                .line_width(1.0);
            let ms = vk::PipelineMultisampleStateCreateInfo::default()
                .rasterization_samples(vk::SampleCountFlags::TYPE_1);
            let att = [vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::ONE)
                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .color_blend_op(vk::BlendOp::ADD)
                .src_alpha_blend_factor(vk::BlendFactor::ONE)
                .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .alpha_blend_op(vk::BlendOp::ADD)
                .color_write_mask(vk::ColorComponentFlags::RGBA)];
            let cb = vk::PipelineColorBlendStateCreateInfo::default().attachments(&att);
            let dyns = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
            let dy = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dyns);
            let fmts = [TARGET_FORMAT];
            let mut rendering =
                vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&fmts);
            let info = vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&vin)
                .input_assembly_state(&ia)
                .viewport_state(&vp)
                .rasterization_state(&rs)
                .multisample_state(&ms)
                .color_blend_state(&cb)
                .dynamic_state(&dy)
                .layout(self.pipe_layout)
                .push_next(&mut rendering);
            let r = d.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None);
            d.destroy_shader_module(vm, None);
            d.destroy_shader_module(fm, None);
            r.map(|p| p[0]).map_err(|(_, e)| format!("pipeline: {e:?}"))
        }
    }

    // ---- memory helpers -----------------------------------------------------------------

    fn mem_type(&self, bits: u32, flags: vk::MemoryPropertyFlags) -> Res<u32> {
        (0..self.mem.memory_type_count)
            .find(|&i| {
                bits & (1 << i) != 0
                    && self.mem.memory_types[i as usize]
                        .property_flags
                        .contains(flags)
            })
            .ok_or_else(|| "no suitable memory type".to_string())
    }

    fn host_buffer(&self, size: u64, usage: vk::BufferUsageFlags) -> Res<Buf> {
        unsafe {
            let d = &self.ctx.device;
            let buffer = d
                .create_buffer(
                    &vk::BufferCreateInfo::default().size(size).usage(usage),
                    None,
                )
                .map_err(vk_err("buffer"))?;
            let req = d.get_buffer_memory_requirements(buffer);
            let ty = self.mem_type(
                req.memory_type_bits,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )?;
            let memory = d
                .allocate_memory(
                    &vk::MemoryAllocateInfo::default()
                        .allocation_size(req.size)
                        .memory_type_index(ty),
                    None,
                )
                .map_err(vk_err("alloc"))?;
            d.bind_buffer_memory(buffer, memory, 0)
                .map_err(vk_err("bind"))?;
            let ptr = d
                .map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
                .map_err(vk_err("map"))? as *mut u8;
            Ok(Buf {
                buffer,
                memory,
                ptr,
            })
        }
    }

    fn make_image(
        &self,
        format: vk::Format,
        w: u32,
        h: u32,
        usage: vk::ImageUsageFlags,
    ) -> Res<Img> {
        self.make_image_levels(format, w, h, 1, usage)
    }

    fn make_image_levels(&self, format: vk::Format, w: u32, h: u32, levels: u32, usage: vk::ImageUsageFlags) -> Res<Img> {
        if w == 0 || h == 0 || w > self.max_extent || h > self.max_extent {
            return Err("image extent is unsupported by the Vulkan device".into());
        }
        unsafe {
            let d = &self.ctx.device;
            let image = d
                .create_image(
                    &vk::ImageCreateInfo::default()
                        .image_type(vk::ImageType::TYPE_2D)
                        .format(format)
                        .extent(vk::Extent3D {
                            width: w,
                            height: h,
                            depth: 1,
                        })
                        .mip_levels(levels)
                        .array_layers(1)
                        .samples(vk::SampleCountFlags::TYPE_1)
                        .tiling(vk::ImageTiling::OPTIMAL)
                        .usage(usage)
                        .initial_layout(vk::ImageLayout::UNDEFINED),
                    None,
                )
                .map_err(vk_err("image"))?;
            let req = d.get_image_memory_requirements(image);
            let ty = self.mem_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
            let memory = d
                .allocate_memory(
                    &vk::MemoryAllocateInfo::default()
                        .allocation_size(req.size)
                        .memory_type_index(ty),
                    None,
                )
                .map_err(vk_err("alloc image"))?;
            d.bind_image_memory(image, memory, 0)
                .map_err(vk_err("bind image"))?;
            let view = d
                .create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(format)
                        .subresource_range(vk::ImageSubresourceRange { level_count: levels, ..range() }),
                    None,
                )
                .map_err(vk_err("view"))?;
            Ok(Img {
                image,
                memory,
                view,
            })
        }
    }

    fn submit_wait(&self, f: impl FnOnce(vk::CommandBuffer)) -> Res<()> {
        unsafe {
            let d = &self.ctx.device;
            let cmd = d
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(self.pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
                .map_err(vk_err("cmd"))?[0];
            d.begin_command_buffer(
                cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )
            .map_err(vk_err("begin"))?;
            f(cmd);
            d.end_command_buffer(cmd).map_err(vk_err("end"))?;
            d.reset_fences(&[self.fence])
                .map_err(vk_err("reset fence"))?;
            let cmds = [cmd];
            let r = d
                .queue_submit(
                    self.ctx.queue,
                    &[vk::SubmitInfo::default().command_buffers(&cmds)],
                    self.fence,
                )
                .map_err(vk_err("submit"))
                .and_then(|_| {
                    d.wait_for_fences(&[self.fence], true, u64::MAX)
                        .map_err(vk_err("wait"))
                });
            d.free_command_buffers(self.pool, &cmds);
            r
        }
    }

    fn barrier(
        &self,
        cmd: vk::CommandBuffer,
        image: vk::Image,
        old: vk::ImageLayout,
        new: vk::ImageLayout,
    ) {
        let (sa, ss) = match old {
            vk::ImageLayout::UNDEFINED => (
                vk::AccessFlags::empty(),
                vk::PipelineStageFlags::TOP_OF_PIPE,
            ),
            vk::ImageLayout::TRANSFER_DST_OPTIMAL => (
                vk::AccessFlags::TRANSFER_WRITE,
                vk::PipelineStageFlags::TRANSFER,
            ),
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL => (
                vk::AccessFlags::TRANSFER_READ,
                vk::PipelineStageFlags::TRANSFER,
            ),
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL => (
                vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            ),
            _ => (
                vk::AccessFlags::SHADER_READ,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
            ),
        };
        let (da, ds) = match new {
            vk::ImageLayout::TRANSFER_DST_OPTIMAL => (
                vk::AccessFlags::TRANSFER_WRITE,
                vk::PipelineStageFlags::TRANSFER,
            ),
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL => (
                vk::AccessFlags::TRANSFER_READ,
                vk::PipelineStageFlags::TRANSFER,
            ),
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL => (
                vk::AccessFlags::COLOR_ATTACHMENT_WRITE | vk::AccessFlags::COLOR_ATTACHMENT_READ,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            ),
            _ => (
                vk::AccessFlags::SHADER_READ,
                vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::VERTEX_SHADER,
            ),
        };
        let b = vk::ImageMemoryBarrier::default()
            .image(image)
            .subresource_range(range())
            .old_layout(old)
            .new_layout(new)
            .src_access_mask(sa)
            .dst_access_mask(da)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED);
        unsafe {
            self.ctx.device.cmd_pipeline_barrier(
                cmd,
                ss,
                ds,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[b],
            )
        };
    }

    fn clear_atlas(&mut self) -> Res<()> {
        let img = self.atlas_img.image;
        self.submit_wait(|cmd| unsafe {
            self.barrier(
                cmd,
                img,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            );
            self.ctx.device.cmd_clear_color_image(
                cmd,
                img,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &vk::ClearColorValue { float32: [0.0; 4] },
                &[range()],
            );
            self.barrier(
                cmd,
                img,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            );
        })?;
        self.atlas.clear();
        self.glyphs.clear();
        self.icons.clear();
        self.halos.clear();
        self.uploads.clear();
        self.atlas_overflow = false;
        Ok(())
    }

    fn write_descriptors(&self, env_view: vk::ImageView) {
        let bi = [vk::DescriptorBufferInfo::default()
            .buffer(self.inst.buffer)
            .range(vk::WHOLE_SIZE)];
        let ai = [vk::DescriptorImageInfo::default()
            .sampler(self.sampler)
            .image_view(self.atlas_img.view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let ei = [vk::DescriptorImageInfo::default()
            .sampler(self.env_sampler)
            .image_view(env_view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let w = [
            vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&bi),
            vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .image_info(&ai),
            vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(2)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .image_info(&ei),
        ];
        unsafe { self.ctx.device.update_descriptor_sets(&w, &[]) };
    }

    // ---- public resources ---------------------------------------------------------------

    pub fn create_target(&self, w: u32, h: u32) -> Res<Target> {
        let img = self.make_image(
            TARGET_FORMAT,
            w,
            h,
            vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC,
        )?;
        Ok(Target {
            image: img.image,
            view: img.view,
            extent: vk::Extent2D {
                width: w,
                height: h,
            },
            allocation: Some((self.ctx.device.clone(), img.memory)),
            layout: vk::ImageLayout::UNDEFINED,
            final_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        })
    }

    /// Wrap a host-owned image (e.g. an XR swapchain image). It must be `R8G8B8A8_SRGB` with
    /// COLOR_ATTACHMENT usage. The renderer never destroys it.
    ///
    /// # Safety
    /// The image and view must belong to the renderer's device, match the extent and format,
    /// and stay live and available to the graphics queue through every render.
    pub unsafe fn wrap_target(
        image: vk::Image,
        view: vk::ImageView,
        w: u32,
        h: u32,
        layout: vk::ImageLayout,
        final_layout: vk::ImageLayout,
    ) -> Target {
        Target {
            image,
            view,
            extent: vk::Extent2D {
                width: w,
                height: h,
            },
            allocation: None,
            layout,
            final_layout,
        }
    }

    /// Physical size a display list wants.
    pub fn target_size(dl: &DisplayList) -> (u32, u32) {
        Self::scaled_target_size(dl.size, dl.scale, 0)
    }

    /// Extent for a logical panel rasterized at `scale`, with a transparent border in output px.
    pub fn scaled_target_size(size: [f32; 2], scale: f32, border: u32) -> (u32, u32) {
        let dimension =
            |d: f32| ((d * scale).ceil().max(1.0) as u32).saturating_add(border.saturating_mul(2));
        (dimension(size[0]), dimension(size[1]))
    }

    /// Override the raster geometry for the next render call. The target must match
    /// `scaled_target_size`. Display-list coordinates and the guest's scale stay intact.
    pub fn set_next_raster(&mut self, scale: f32, border: u32) {
        self.next_raster = Some((scale, border));
    }

    /// Multiply the next panel draw's opacity to the left of `x` in logical pixels. A plate behind
    /// everything ([`DisplayList::back_plate`]) stays as it is, or it would show a seam there.
    pub fn set_next_left_opacity(&mut self, x: f32, opacity: f32) {
        self.next_left_opacity = Some((x, opacity.clamp(0.0, 1.0)));
    }

    /// Fade the whole panel in the next render call (1 = opaque as drawn).
    pub fn set_next_opacity(&mut self, opacity: f32) {
        self.next_opacity = opacity.clamp(0.0, 1.0);
    }

    /// Upload an equirectangular environment radiance map (linear RGB, RGBA f32, row-major
    /// from the top). This is the glass material's backdrop: the host passes its baked
    /// lighting map (FEATURES 9.8), tests pass a generated gradient.
    pub fn create_environment(&mut self, w: u32, h: u32, rgba: &[[f32; 4]]) -> Res<EnvId> {
        if w == 0
            || h == 0
            || u64::from(w) * u64::from(h) != rgba.len() as u64
            || rgba.len() > STAGING_BYTES / 8
        {
            return Err("invalid environment size or staging capacity exceeded".into());
        }
        let img = self.make_image(
            vk::Format::R16G16B16A16_SFLOAT,
            w,
            h,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
        )?;
        let bytes: Vec<u8> = rgba
            .iter()
            .flat_map(|p| p.iter().flat_map(|v| f32_to_f16(*v).to_le_bytes()))
            .collect();
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.staging.ptr, bytes.len()) };
        let staging = self.staging.buffer;
        self.submit_wait(|cmd| unsafe {
            self.barrier(
                cmd,
                img.image,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            );
            let region = vk::BufferImageCopy::default()
                .image_subresource(vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                })
                .image_extent(vk::Extent3D {
                    width: w,
                    height: h,
                    depth: 1,
                });
            self.ctx.device.cmd_copy_buffer_to_image(
                cmd,
                staging,
                img.image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[region],
            );
            self.barrier(
                cmd,
                img.image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            );
        })?;
        Ok(self.store_environment(img))
    }

    fn store_environment(&mut self, img: Img) -> EnvId {
        if let Some(slot) = self.envs.iter().position(|e| e.img.is_none()) {
            let e = &mut self.envs[slot];
            e.generation = e.generation.wrapping_add(1);
            e.img = Some(img);
            EnvId { slot, generation: e.generation }
        } else {
            self.envs.push(EnvSlot { img: Some(img), generation: 0 });
            EnvId { slot: self.envs.len() - 1, generation: 0 }
        }
    }

    fn env_view(&self, id: EnvId) -> Option<vk::ImageView> {
        let e = self.envs.get(id.slot)?;
        (e.generation == id.generation).then_some(e.img.as_ref()?.view)
    }

    fn neutral_view(&self) -> vk::ImageView {
        self.envs[0].img.as_ref().expect("neutral environment is never freed").view
    }

    /// Free a map made by [`Renderer::create_environment`] (its image, view and memory).
    /// Returns `false` (and does nothing) for the neutral map or an unknown or already freed
    /// id. Afterwards the id is invalid: `render` with it returns an error.
    ///
    /// In-flight frames: every submission that samples the map is one of this renderer's own
    /// synchronous `render` calls, which wait for their fence before returning, and `&mut self`
    /// rules out a render running concurrently. So once `render` has returned, nothing on the
    /// GPU still reads the map and it is freed at once. The one caller obligation: do not pass
    /// this map's view to other GPU work (there is no public accessor for it, so this holds
    /// unless the renderer gains asynchronous submission, which would add a fence wait here).
    pub fn destroy_environment(&mut self, id: EnvId) -> bool {
        if id.slot == 0 || self.env_view(id).is_none() {
            return false;
        }
        let Some(img) = self.envs[id.slot].img.take() else {
            return false;
        };
        // The descriptor set may still name the freed view; point it at the neutral map so it
        // never holds a dangling handle (render rewrites it before every draw anyway).
        self.write_descriptors(self.neutral_view());
        unsafe {
            let d = &self.ctx.device;
            d.destroy_image_view(img.view, None);
            d.destroy_image(img.image, None);
            d.free_memory(img.memory, None);
        }
        true
    }

    /// Upload a new map in place of `old` and free `old` (see
    /// [`Renderer::destroy_environment`]). If the upload fails, `old` is kept and still valid.
    /// Passing the neutral map as `old` just creates a new map.
    pub fn replace_environment(
        &mut self,
        old: Option<EnvId>,
        w: u32,
        h: u32,
        rgba: &[[f32; 4]],
    ) -> Res<EnvId> {
        let new = self.create_environment(w, h, rgba)?;
        if let Some(old) = old {
            self.destroy_environment(old);
        }
        Ok(new)
    }

    /// Number of live radiance maps, including the neutral one (for leak checks).
    pub fn environment_count(&self) -> usize {
        self.envs.iter().filter(|e| e.img.is_some()).count()
    }

    pub fn neutral_environment(&self) -> EnvId {
        EnvId { slot: 0, generation: 0 }
    }

    /// Clear cached icons and glyphs after the host changes the image resolver or its assets.
    pub fn invalidate_images(&mut self) -> Res<()> {
        self.clear_atlas()
    }

    // ---- glyph / icon atlas -------------------------------------------------------------

    fn place(&mut self, w: u32, h: u32, data: Vec<u8>) -> Option<Slot> {
        let Some((x, y)) = self.atlas.alloc(w, h) else {
            self.atlas_overflow = true;
            return None;
        };
        let s = ATLAS_SIZE as f32;
        self.uploads.push(Upload { x, y, w, h, data });
        Some(Slot {
            mono: true,
            uv: [
                x as f32 / s,
                y as f32 / s,
                (x + w) as f32 / s,
                (y + h) as f32 / s,
            ],
            w: w as f32,
            h: h as f32,
            left: 0.0,
            top: 0.0,
        })
    }

    fn glyph_slot(
        &mut self,
        font: u32,
        glyph: u16,
        px: f32,
        weight: u16,
        xbin: u8,
        stats: &mut RenderStats,
    ) -> Option<Slot> {
        let key = (font, glyph, px.to_bits(), weight, xbin);
        if let Some(s) = self.glyphs.get(&key) {
            return *s;
        }
        stats.glyphs_rasterized += 1;
        let data = self.fonts.get(font as usize)?.clone();
        let fref = swash::FontRef::from_index(&data, 0)?;
        let mut scaler = self
            .scale_ctx
            .builder(fref)
            .size(px)
            .hint(false)
            .variations(&[("wght", weight as f32)])
            .build();
        let img = swash::scale::Render::new(&[swash::scale::Source::Outline])
            .format(swash::zeno::Format::Alpha)
            .offset(swash::zeno::Vector::new(xbin as f32 / 4.0, 0.0))
            .render(&mut scaler, glyph);
        let slot = img.and_then(|img| {
            let (w, h) = (img.placement.width, img.placement.height);
            if w == 0 || h == 0 {
                return None;
            }
            let mut rgba = Vec::with_capacity((w * h * 4) as usize);
            for a in &img.data {
                rgba.extend_from_slice(&[0, 0, 0, *a]);
            }
            let mut s = self.place(w, h, rgba)?;
            s.left = img.placement.left as f32;
            s.top = img.placement.top as f32;
            Some(s)
        });
        self.glyphs.insert(key, slot);
        slot
    }

    fn icon_slot(&mut self, id: &str, px: u32, stats: &mut RenderStats) -> Option<Slot> {
        let key = (id.to_string(), px);
        if let Some(s) = self.icons.get(&key) {
            return *s;
        }
        stats.icons_rasterized += 1;
        let data = self
            .source
            .load(id)
            .or_else(|| icons::builtin(id).map(|s| ImageData::Svg(s.into_bytes())));
        let slot = data
            .and_then(|d| icons::rasterize(d, px))
            .and_then(|(w, h, rgba)| {
                let mono = icons::is_monochrome(&rgba);
                self.place(w, h, rgba).map(|s| Slot { mono, ..s })
            });
        self.icons.insert(key, slot);
        slot
    }

    /// The mask of a glyph, with its place from the pen: left, and up from the baseline.
    fn glyph_mask(&mut self, font: u32, glyph: u16, px: f32, weight: u16) -> Option<(Vec<u8>, u32, u32, f32, f32)> {
        let data = self.fonts.get(font as usize)?.clone();
        let fref = swash::FontRef::from_index(&data, 0)?;
        let mut scaler = self.scale_ctx.builder(fref).size(px).hint(false).variations(&[("wght", weight as f32)]).build();
        let img = swash::scale::Render::new(&[swash::scale::Source::Outline]).format(swash::zeno::Format::Alpha).render(&mut scaler, glyph)?;
        let p = img.placement;
        (p.width > 0 && p.height > 0).then_some((img.data, p.width, p.height, p.left as f32, p.top as f32))
    }

    /// A blurred letter or icon in the atlas, and its size there for each output px.
    fn halo_slot(&mut self, key: HaloKey) -> Option<(Slot, f32)> {
        if let Some(s) = self.halos.get(&key) {
            return *s;
        }
        let (HaloKey::Glyph(.., px, blur) | HaloKey::Icon(_, px, blur)) = &key;
        let (px, blur) = (f32::from_bits(*px), f32::from_bits(*blur));
        let small = (HALO_SIGMA / blur).min(1.0);
        let mask = match &key {
            HaloKey::Glyph(font, glyph, weight, ..) => self.glyph_mask(*font, *glyph, px * small, *weight),
            HaloKey::Icon(id, ..) => {
                let data = self.source.load(id).or_else(|| icons::builtin(id).map(|s| ImageData::Svg(s.into_bytes())));
                data.and_then(|d| icons::rasterize(d, (px * small).round().max(1.0) as u32))
                    .filter(|(.., rgba)| icons::is_monochrome(rgba))
                    .map(|(w, h, rgba)| (rgba.chunks_exact(4).map(|p| p[3]).collect(), w, h, 0.0, 0.0))
            }
        };
        let slot = mask.and_then(|(mask, w, h, left, top)| {
            let (mask, w, h, pad) = halo_mask(&mask, w, h, blur * small);
            let rgba = mask.into_iter().flat_map(|a| [0, 0, 0, a]).collect();
            let s = self.place(w, h, rgba)?;
            Some((Slot { left: left - pad as f32, top: top + pad as f32, ..s }, small))
        });
        self.halos.insert(key, slot);
        slot
    }

    /// A blurred shape whose own origin is at this place, output px.
    fn halo_inst((slot, small): (Slot, f32), at: [f32; 2], color: Rgba, clip_id: usize) -> Inst {
        let [x, y, w, h] = [at[0] + slot.left / small, at[1] - slot.top / small, slot.w / small, slot.h / small];
        let mut i = Inst::new(3.0);
        i.0[0..4].copy_from_slice(&[x, y, x + w, y + h]);
        i.set_box([x, y, w, h], [0.0; 4]);
        i.set_clip(clip_id);
        i.0[3 * 4 + 1] = 1.0;
        i.set4(8, lin(color));
        i.set4(13, slot.uv);
        i
    }

    // ---- rendering ----------------------------------------------------------------------

    /// Render to the target and wait for completion, sampling an uploaded radiance map.
    pub fn render(
        &mut self,
        dl: &DisplayList,
        target: &mut Target,
        env: EnvId,
        glass: GlassView,
    ) -> Res<RenderStats> {
        let Some(env) = self.env_view(env) else {
            self.next_raster = None;
            self.next_opacity = 1.0;
            self.next_left_opacity = None;
            return Err("unrecognized environment id".into());
        };
        // This renderer owns the uploaded, shader-readable image.
        unsafe { self.render_with_radiance(dl, target, env, glass) }
    }

    /// Render to the target and wait for completion, sampling a host-owned radiance map.
    ///
    /// # Safety
    /// The radiance view must be a live, linearly filterable 2D linear-light equirectangular
    /// texture on this device. Synchronize uploads and ownership transfers before calling.
    /// Keep it in `SHADER_READ_ONLY_OPTIMAL` through submission and completion.
    pub unsafe fn render_with_radiance(
        &mut self,
        dl: &DisplayList,
        target: &mut Target,
        env: vk::ImageView,
        glass: GlassView,
    ) -> Res<RenderStats> {
        let raster = self.next_raster.take();
        let opacity = std::mem::replace(&mut self.next_opacity, 1.0);
        let left_opacity = self.next_left_opacity.take();
        let (scale, border) = raster.unwrap_or((dl.scale, 0));
        let (w, h) = (target.extent.width, target.extent.height);
        if dl.version != DISPLAY_LIST_VERSION {
            return Err(format!(
                "display list version {} != {}",
                dl.version, DISPLAY_LIST_VERSION
            ));
        }
        if !dl.size.iter().all(|d| d.is_finite() && *d >= 0.0)
            || !dl.scale.is_finite()
            || !(0.25..=4.0).contains(&dl.scale)
            || !scale.is_finite()
            || scale <= 0.0
            || !dl.text_gamma.is_finite()
            || Self::scaled_target_size(dl.size, scale, border) != (w, h)
        {
            return Err("invalid display list size, scale, gamma or target extent".into());
        }
        if dl.prims.iter().any(|p| matches!(p, Primitive::Text(_)))
            && dl.font_table_hash != Some(self.font_hash)
        {
            return Err("display list font table does not match renderer".into());
        }
        if glass.eye[2] <= 0.0
            || !glass
                .eye
                .into_iter()
                .chain(glass.panel_to_world.into_iter().flatten())
                .chain(glass.panel_metres)
                .all(f32::is_finite)
            || glass.panel_metres.iter().any(|m| *m < 0.0)
        {
            return Err("invalid panel view geometry".into());
        }
        let t0 = std::time::Instant::now();
        let mut stats = RenderStats::default();
        let n = self.prepare_instances(dl, scale, &mut stats)?;
        // It is a single instance, and the first one.
        let plate = dl.back_plate().min(n);
        stats.instances = n;
        stats.build_ms = t0.elapsed().as_secs_f32() * 1000.0;
        self.write_descriptors(env);

        // stage uploads
        let mut off = 0usize;
        let mut regions = vec![];
        for u in &self.uploads {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    u.data.as_ptr(),
                    self.staging.ptr.add(off),
                    u.data.len(),
                )
            };
            regions.push(
                vk::BufferImageCopy::default()
                    .buffer_offset(off as u64)
                    .buffer_row_length(u.w)
                    .image_subresource(vk::ImageSubresourceLayers {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        mip_level: 0,
                        base_array_layer: 0,
                        layer_count: 1,
                    })
                    .image_offset(vk::Offset3D {
                        x: u.x as i32,
                        y: u.y as i32,
                        z: 0,
                    })
                    .image_extent(vk::Extent3D {
                        width: u.w,
                        height: u.h,
                        depth: 1,
                    }),
            );
            off += u.data.len();
        }
        // Translate by whole output pixels so atlas texels stay on the pixel grid.
        let content = [(w - 2 * border) as f32, (h - 2 * border) as f32];
        let atlas = self.atlas_img.image;
        let staging = self.staging.buffer;
        let rot = glass.panel_to_world;
        let mut pc = [
            w as f32,
            h as f32,
            dl.text_gamma,
            opacity,
            rot[0][0],
            rot[0][1],
            rot[0][2],
            glass.eye[0],
            rot[1][0],
            rot[1][1],
            rot[1][2],
            glass.eye[1],
            rot[2][0],
            rot[2][1],
            rot[2][2],
            glass.eye[2],
            glass.panel_metres[0],
            glass.panel_metres[1],
            content[0],
            content[1],
        ];
        let tgt_image = target.image;
        let tgt_view = target.view;
        let old = target.layout;
        let fin = target.final_layout;
        let this = &*self;
        self.submit_wait(|cmd| unsafe {
            let d = &this.ctx.device;
            d.cmd_reset_query_pool(cmd, this.qpool, 0, 2);
            d.cmd_write_timestamp(cmd, vk::PipelineStageFlags::TOP_OF_PIPE, this.qpool, 0);
            this.record_pictures(cmd);
            if !regions.is_empty() {
                this.barrier(
                    cmd,
                    atlas,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                );
                d.cmd_copy_buffer_to_image(
                    cmd,
                    staging,
                    atlas,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &regions,
                );
                this.barrier(
                    cmd,
                    atlas,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                );
            }
            this.barrier(
                cmd,
                tgt_image,
                old,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            );
            let att = [vk::RenderingAttachmentInfo::default()
                .image_view(tgt_view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(vk::ClearValue {
                    color: vk::ClearColorValue { float32: [0.0; 4] },
                })];
            let area = vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: vk::Extent2D {
                    width: w,
                    height: h,
                },
            };
            d.cmd_begin_rendering(
                cmd,
                &vk::RenderingInfo::default()
                    .render_area(area)
                    .layer_count(1)
                    .color_attachments(&att),
            );
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, this.pipeline);
            d.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                this.pipe_layout,
                0,
                &[this.set, this.no_picture],
                &[],
            );
            d.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: w as f32,
                    height: h as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            let inset = vk::Rect2D {
                offset: vk::Offset2D {
                    x: border as i32,
                    y: border as i32,
                },
                extent: vk::Extent2D {
                    width: w - 2 * border,
                    height: h - 2 * border,
                },
            };
            if n > 0 {
                let (left_width, left_alpha) = left_opacity.map_or((0, 1.0), |(x, alpha)| {
                    (((x * scale).round() as u32).min(inset.extent.width), alpha)
                });
                // Scissor two disjoint areas so the shortcut column can fade independently.
                for (offset, width, first, count, alpha) in [
                    (0, left_width, 0, plate, 1.0),
                    (0, left_width, plate, n - plate, left_alpha),
                    (left_width, inset.extent.width - left_width, 0, n, 1.0),
                ] {
                    if width == 0 || count == 0 {
                        continue;
                    }
                    let mut scissor = inset;
                    scissor.offset.x += offset as i32;
                    scissor.extent.width = width;
                    pc[3] = opacity * alpha;
                    d.cmd_set_scissor(cmd, 0, &[scissor]);
                    d.cmd_push_constants(
                        cmd,
                        this.pipe_layout,
                        vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                        0,
                        bytemuck::cast_slice(&pc),
                    );
                    // A picture needs its own image; whatever comes after it doesn't mind that.
                    let draw = |from: usize, to: usize| {
                        if to > from {
                            d.cmd_draw(cmd, 6, (to - from) as u32, 0, from as u32);
                        }
                    };
                    let mut from = first;
                    for (at, set) in this.shows.iter().filter(|s| (first..first + count).contains(&s.0)) {
                        draw(from, *at);
                        d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, this.pipe_layout, 1, &[*set], &[]);
                        from = *at;
                    }
                    draw(from, first + count);
                }
            }
            d.cmd_end_rendering(cmd);
            this.barrier(
                cmd,
                tgt_image,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                fin,
            );
            d.cmd_write_timestamp(cmd, vk::PipelineStageFlags::BOTTOM_OF_PIPE, this.qpool, 1);
        })?;
        self.uploads.clear();
        self.pictures_sent();
        target.layout = fin;
        let mut ts = [0u64; 2];
        unsafe {
            self.ctx
                .device
                .get_query_pool_results(
                    self.qpool,
                    0,
                    &mut ts,
                    vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT,
                )
                .map_err(vk_err("read timestamps"))?;
        }
        let mask = u64::MAX >> (64 - self.ts_bits);
        stats.gpu_ms = (ts[1].wrapping_sub(ts[0]) & mask) as f32 * self.ts_period / 1e6;
        Ok(stats)
    }

    /// Read the target back as straight-from-GPU bytes (RGBA8, sRGB-encoded premultiplied-linear
    /// colour, linear alpha). Mostly for tests and the eye-capture developer command.
    pub fn read_target(&mut self, target: &mut Target) -> Res<Vec<u8>> {
        let (w, h) = (target.extent.width, target.extent.height);
        if target.allocation.is_none() {
            return Err(
                "readback requires a renderer-owned target with transfer-source usage".into(),
            );
        }
        let size = u64::from(w) * u64::from(h) * 4;
        let buf = self.host_buffer(size, vk::BufferUsageFlags::TRANSFER_DST)?;
        let img = target.image;
        let old = target.layout;
        let fin = target.final_layout;
        self.submit_wait(|cmd| unsafe {
            self.barrier(cmd, img, old, vk::ImageLayout::TRANSFER_SRC_OPTIMAL);
            let region = vk::BufferImageCopy::default()
                .image_subresource(vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                })
                .image_extent(vk::Extent3D {
                    width: w,
                    height: h,
                    depth: 1,
                });
            self.ctx.device.cmd_copy_image_to_buffer(
                cmd,
                img,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                buf.buffer,
                &[region],
            );
            self.barrier(cmd, img, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, fin);
        })?;
        target.layout = fin;
        let out = unsafe { std::slice::from_raw_parts(buf.ptr, size as usize).to_vec() };
        unsafe {
            self.ctx.device.unmap_memory(buf.memory);
            self.ctx.device.destroy_buffer(buf.buffer, None);
            self.ctx.device.free_memory(buf.memory, None);
        }
        Ok(out)
    }

    // ---- display list -> instances ------------------------------------------------------

    fn prepare_instances(
        &mut self,
        dl: &DisplayList,
        scale: f32,
        stats: &mut RenderStats,
    ) -> Res<usize> {
        if self.atlas_overflow {
            self.clear_atlas()?;
        }
        self.lists += 1;
        let mut count = self.build_instances(dl, scale, stats)?;
        if self.atlas_overflow {
            stats.atlas_cleared = true;
            self.clear_atlas()?;
            count = self.build_instances(dl, scale, stats)?;
            if self.atlas_overflow {
                return Err("panel exceeds the glyph and icon atlas capacity".into());
            }
        }
        Ok(count)
    }

    fn build_instances(&mut self, dl: &DisplayList, s: f32, stats: &mut RenderStats) -> Res<usize> {
        let mut out: Vec<Inst> = Vec::with_capacity(dl.prims.len().min(MAX_INSTANCES));
        self.shows.clear();
        let full = Rect::new(0.0, 0.0, dl.size[0] * s, dl.size[1] * s);
        let mut stack = vec![(full, 0usize)];
        let mut clips = Vec::<[[f32; 4]; CLIP_STRIDE]>::new();
        for p in &dl.prims {
            let (bounds, clip_id) = *stack.last().unwrap();
            let clip = [bounds.x, bounds.y, bounds.right(), bounds.bottom()];
            match p {
                Primitive::PushClip { .. } | Primitive::PushFade { .. } => {
                    let (rect, radii, soft) = match p {
                        Primitive::PushClip { rect, radii } => (rect, *radii, [0.0; 2]),
                        Primitive::PushFade { rect, top, bottom } => (rect, Default::default(), [*top, *bottom]),
                        _ => unreachable!(),
                    };
                    if stack.len() > MAX_CLIP_DEPTH || clips.len() == MAX_CLIPS {
                        return Err("display list clip limit exceeded".into());
                    }
                    let r = Rect::new(rect.x * s, rect.y * s, rect.w * s, rect.h * s);
                    clips.push([
                        [r.x, r.y, r.w, r.h],
                        radii.0.map(|r| r * s),
                        [clip_id as f32, soft[0].max(0.0) * s, soft[1].max(0.0) * s, 0.0],
                    ]);
                    stack.push((bounds.intersect(&r), clips.len()));
                }
                Primitive::PopClip => {
                    if stack.len() == 1 {
                        return Err("display list pops an empty clip stack".into());
                    }
                    stack.pop();
                }
                _ if bounds.w <= 0.0 || bounds.h <= 0.0 => continue,
                Primitive::Rect {
                    rect,
                    radii,
                    fill,
                    border,
                    shadow,
                } => {
                    let b = [rect.x * s, rect.y * s, rect.w * s, rect.h * s];
                    if rect.w <= 0.0 || rect.h <= 0.0 {
                        continue;
                    }
                    let rr = radii.0.map(|r| r * s);
                    if let Some(sh) = shadow {
                        out.extend(shadow_inst(b, rr, sh, s, clip, clip_id));
                    }
                    if *fill != Fill::None || border.is_some() {
                        let mut i = Inst::new(0.0);
                        i.quad_around(b, 1.0, clip);
                        i.set_box(b, rr);
                        i.set_fill(fill, b);
                        i.set_clip(clip_id);
                        if let Some(bd) = border {
                            i.0[5 * 4 + 1] = bd.width * s;
                            i.set4(12, lin(bd.color));
                        }
                        out.push(i);
                    }
                }
                Primitive::InputRegion(_) => {}
                Primitive::Line { from, to, width, color } => {
                    if !from.iter().chain(to).all(|v| v.is_finite()) || !width.is_finite() || *width <= 0.0 {
                        continue;
                    }
                    let p = from.map(|v| v * s);
                    let q = to.map(|v| v * s);
                    let radius = width * s * 0.5;
                    let mut i = Inst::new(5.0);
                    let b = [p[0].min(q[0]), p[1].min(q[1]), (p[0] - q[0]).abs(), (p[1] - q[1]).abs()];
                    i.quad_around(b, radius + 1.0, clip);
                    i.set_clip(clip_id);
                    i.set4(6, [p[0], p[1], q[0], q[1]]);
                    i.set4(8, lin(*color));
                    i.set4(13, [radius, 0.0, 0.0, 0.0]);
                    out.push(i);
                }
                Primitive::Glass { rect, params } => {
                    let b = [rect.x * s, rect.y * s, rect.w * s, rect.h * s];
                    if rect.w <= 0.0 || rect.h <= 0.0 {
                        continue;
                    }
                    let rr = params.radii.0.map(|r| r * s);
                    if let Some(sh) = &params.shadow {
                        out.extend(shadow_inst(b, rr, sh, s, clip, clip_id));
                    }
                    let mut i = Inst::new(4.0);
                    i.quad_around(b, 2.0, clip);
                    i.set_box(b, rr);
                    i.set_clip(clip_id);
                    i.set4(8, lin(params.tint));
                    i.set4(9, lin(params.top_light));
                    i.set4(10, lin(params.pool));
                    i.set4(
                        11,
                        [
                            params.env_gain[0],
                            params.env_gain[1],
                            params.env_gain[2],
                            params.env_smoke_falloff,
                        ],
                    );
                    i.set4(12, lin(params.highlight));
                    let opacity =
                        (params.opacity_base + params.opacity_smoke * params.smoke).clamp(0.0, 1.0);
                    i.set4(
                        13,
                        [
                            opacity,
                            params.saturation,
                            params.bevel_px * s,
                            params.fresnel_f0,
                        ],
                    );
                    i.set4(
                        14,
                        [
                            params.top_light_radius[0],
                            params.top_light_radius[1],
                            params.top_light_fade,
                            params.pool_center_x,
                        ],
                    );
                    i.set4(
                        15,
                        [
                            params.reflect_gain,
                            params.smoke,
                            params.pool_center_y,
                            params.highlight_px * s,
                        ],
                    );
                    i.set4(6, [params.pool_radius[0], params.pool_radius[1], 0.0, 0.0]);
                    if let Some(g) = &params.glow {
                        // Lit glass has no top light or pool: their slots carry the glow.
                        i.set4(9, lin(g.color));
                        i.set4(10, lin(g.edge));
                        i.set4(14, [g.near, g.near_px.max(0.1) * s, g.far, g.far_px.max(0.1) * s]);
                        i.set4(6, [g.lift, s, 1.0, 0.0]);
                    }
                    out.push(i);
                }
                Primitive::Text(run) => {
                    let px = run.size * s;
                    if !px.is_finite()
                        || px <= 0.0
                        || px > 512.0
                        || run.font.0 as usize >= self.fonts.len()
                    {
                        return Err("invalid glyph run size or font index".into());
                    }
                    let col = lin(run.color);
                    for g in &run.glyphs {
                        if out.len() >= MAX_INSTANCES {
                            return Err("display list instance limit exceeded".into());
                        }
                        let gx = (run.origin[0] + g.x) * s;
                        let gy = ((run.origin[1] + g.y) * s).round();
                        let ix = gx.floor();
                        let xbin = (((gx - ix) * 4.0).floor() as u8).min(3);
                        let Some(slot) =
                            self.glyph_slot(run.font.0, g.id, px, run.weight, xbin, stats)
                        else {
                            continue;
                        };
                        let x0 = ix + slot.left;
                        let y0 = gy - slot.top;
                        let mut i = Inst::new(2.0);
                        i.0[0..4].copy_from_slice(&[x0, y0, x0 + slot.w, y0 + slot.h]);
                        i.set_box([x0, y0, slot.w, slot.h], [0.0; 4]);
                        i.set_clip(clip_id);
                        i.set4(8, col);
                        i.set4(13, slot.uv);
                        out.push(i);
                    }
                }
                Primitive::TextHalo { run, blur } => {
                    let (px, blur) = (run.size * s, blur * s);
                    if !px.is_finite() || px <= 0.0 || px > 512.0 || !blur.is_finite() || !(0.1..=64.0).contains(&blur) {
                        return Err("invalid text halo".into());
                    }
                    for g in &run.glyphs {
                        if out.len() >= MAX_INSTANCES {
                            return Err("display list instance limit exceeded".into());
                        }
                        let key = HaloKey::Glyph(run.font.0, g.id, run.weight, px.to_bits(), blur.to_bits());
                        if let Some(slot) = self.halo_slot(key) {
                            let at = [(run.origin[0] + g.x) * s, (run.origin[1] + g.y) * s];
                            out.push(Self::halo_inst(slot, at, run.color, clip_id));
                        }
                    }
                }
                Primitive::ImageHalo { image, blur } => {
                    let (px, blur) = ((image.rect.w.min(image.rect.h) * s).round(), blur * s);
                    let Some(color) = image.tint.filter(|t| px >= 1.0 && t.a() > 0.0 && (0.1..=64.0).contains(&blur)) else { continue };
                    if let Some(slot) = self.halo_slot(HaloKey::Icon(image.id.clone(), px.to_bits(), blur.to_bits())) {
                        let at = [(image.rect.x + image.rect.w * 0.5) * s - px * 0.5, (image.rect.y + image.rect.h * 0.5) * s - px * 0.5];
                        out.push(Self::halo_inst(slot, at, color, clip_id));
                    }
                }
                Primitive::Image(img) => {
                    if img.rect.w <= 0.0 || img.rect.h <= 0.0 {
                        continue;
                    }
                    let px = (img.rect.w.min(img.rect.h) * s).round().max(1.0) as u32;
                    if let Some(size) = self.hold(&img.id, stats)? {
                        let ([x, y], [w, h], level) = pictures::fit(size, px as f32);
                        let x = (img.rect.x * s + (img.rect.w * s - px as f32) * 0.5).round() + x;
                        let y = (img.rect.y * s + (img.rect.h * s - px as f32) * 0.5).round() + y;
                        let mut i = Inst::new(6.0);
                        i.0[0..4].copy_from_slice(&[x, y, x + w, y + h]);
                        i.set_box([x, y, w, h], [0.0; 4]);
                        i.set_clip(clip_id);
                        // A tint only makes it see-through.
                        i.0[3 * 4 + 1] = level;
                        i.set4(8, [0.0, 0.0, 0.0, img.tint.map_or(1.0, |t| t.a())]);
                        self.shows.push((out.len(), self.pictures[&img.id].set));
                        out.push(i);
                        continue;
                    }
                    let Some(slot) = self.icon_slot(&img.id, px, stats) else {
                        continue;
                    };
                    // Atlas resolution is capped independently of the size in the display list.
                    let span = px as f32;
                    let x0 = (img.rect.x * s + (img.rect.w * s - span) * 0.5).round();
                    let y0 = (img.rect.y * s + (img.rect.h * s - span) * 0.5).round();
                    let mut i = Inst::new(3.0);
                    i.0[0..4].copy_from_slice(&[x0, y0, x0 + span, y0 + span]);
                    i.set_box([x0, y0, span, span], [0.0; 4]);
                    i.set_clip(clip_id);
                    match img.tint {
                        Some(t) if slot.mono => {
                            i.0[3 * 4 + 1] = 1.0;
                            i.set4(8, lin(t));
                        }
                        // A full-colour icon asked for as a symbolic one (an app without a
                        // `-symbolic` icon): its own colours, slightly dimmed.
                        Some(t) => {
                            i.0[3 * 4 + 1] = 2.0;
                            i.set4(8, [0.0, 0.0, 0.0, COLOUR_ICON_DIM * t.a()]);
                        }
                        None => {}
                    }
                    i.set4(13, slot.uv);
                    out.push(i);
                }
            }
            if out.len() > MAX_INSTANCES {
                return Err("display list instance limit exceeded".into());
            }
        }
        if stack.len() != 1 {
            return Err("display list leaves unclosed clips".into());
        }
        unsafe {
            let data: &[[f32; 4]] = clips.as_flattened();
            let src = bytemuck::cast_slice::<_, u8>(data);
            std::ptr::copy_nonoverlapping(
                src.as_ptr(),
                self.inst.ptr.add(MAX_INSTANCES * STRIDE * 16),
                src.len(),
            );
        }
        for (k, i) in out.iter().enumerate() {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    i.0.as_ptr() as *const u8,
                    self.inst.ptr.add(k * STRIDE * 16),
                    STRIDE * 16,
                )
            };
        }
        Ok(out.len())
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            let d = &self.ctx.device;
            let _ = d.device_wait_idle();
            d.destroy_pipeline(self.pipeline, None);
            d.destroy_pipeline_layout(self.pipe_layout, None);
            d.destroy_descriptor_pool(self.dpool, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
            d.destroy_sampler(self.sampler, None);
            d.destroy_sampler(self.env_sampler, None);
            d.destroy_query_pool(self.qpool, None);
            d.destroy_fence(self.fence, None);
            for (_, p) in std::mem::take(&mut self.pictures) {
                self.free_image(&p.img);
            }
            d.destroy_descriptor_pool(self.picture_pool, None);
            d.destroy_descriptor_set_layout(self.picture_layout, None);
            d.destroy_sampler(self.picture_sampler, None);
            for b in [&self.inst, &self.staging, &self.picture_staging] {
                if !b.ptr.is_null() {
                    d.unmap_memory(b.memory);
                }
                d.destroy_buffer(b.buffer, None);
                d.free_memory(b.memory, None);
            }
            for i in self.envs.iter().filter_map(|e| e.img.as_ref()).chain(std::iter::once(&self.atlas_img)) {
                d.destroy_image_view(i.view, None);
                d.destroy_image(i.image, None);
                d.free_memory(i.memory, None);
            }
            d.destroy_command_pool(self.pool, None);
        }
    }
}

fn range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    }
}

// ---- instance packing -------------------------------------------------------------------

struct Inst([f32; STRIDE * 4]);

fn srgb_to_lin(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// sRGB straight 8-bit -> linear premultiplied.
fn lin(c: Rgba) -> [f32; 4] {
    let a = c.0[3] as f32 / 255.0;
    [
        srgb_to_lin(c.0[0] as f32 / 255.0) * a,
        srgb_to_lin(c.0[1] as f32 / 255.0) * a,
        srgb_to_lin(c.0[2] as f32 / 255.0) * a,
        a,
    ]
}

impl Inst {
    fn new(kind: f32) -> Inst {
        let mut i = Inst([0.0; STRIDE * 4]);
        i.0[12] = kind;
        i
    }
    fn set4(&mut self, slot: usize, v: [f32; 4]) {
        self.0[slot * 4..slot * 4 + 4].copy_from_slice(&v);
    }
    fn set_box(&mut self, b: [f32; 4], r: [f32; 4]) {
        self.set4(1, b);
        self.set4(2, r);
    }
    fn set_clip(&mut self, clip_id: usize) {
        self.0[4 * 4] = clip_id as f32;
    }
    /// Quad around the box grown by `m` px, cut to the clip.
    fn quad_around(&mut self, b: [f32; 4], m: f32, clip: [f32; 4]) {
        let q = [b[0] - m, b[1] - m, b[0] + b[2] + m, b[1] + b[3] + m];
        let x0 = q[0].max(clip[0] - 1.0);
        let y0 = q[1].max(clip[1] - 1.0);
        let x1 = q[2].min(clip[2] + 1.0).max(x0);
        let y1 = q[3].min(clip[3] + 1.0).max(y0);
        self.set4(0, [x0, y0, x1, y1]);
    }
    fn set_fill(&mut self, f: &Fill, b: [f32; 4]) {
        match f {
            Fill::None => {}
            Fill::Solid(c) => {
                self.0[14] = 1.0;
                self.set4(8, lin(*c));
            }
            Fill::Linear { from, to, stops } => {
                self.0[14] = 2.0;
                self.set4(
                    6,
                    [
                        b[0] + from[0] * b[2],
                        b[1] + from[1] * b[3],
                        b[0] + to[0] * b[2],
                        b[1] + to[1] * b[3],
                    ],
                );
                self.stops(stops);
            }
            Fill::Radial {
                center,
                radius,
                stops,
            } => {
                self.0[14] = 3.0;
                self.set4(
                    6,
                    [
                        b[0] + center[0] * b[2],
                        b[1] + center[1] * b[3],
                        radius[0] * b[2],
                        radius[1] * b[3],
                    ],
                );
                self.stops(stops);
            }
        }
    }
    fn stops(&mut self, stops: &[Stop]) {
        let n = stops.len().min(MAX_GRADIENT_STOPS);
        self.0[13] = n as f32;
        let mut pos = [0.0; 4];
        for (k, s) in stops.iter().take(MAX_GRADIENT_STOPS).enumerate() {
            pos[k] = s.at;
            self.set4(8 + k, lin(s.color));
        }
        self.set4(7, pos);
    }
}

fn shadow_inst(
    b: [f32; 4],
    r: [f32; 4],
    sh: &Shadow,
    s: f32,
    clip: [f32; 4],
    clip_id: usize,
) -> Option<Inst> {
    let sp = sh.spread * s;
    let sb = [
        b[0] + sh.offset[0] * s - sp,
        b[1] + sh.offset[1] * s - sp,
        b[2] + 2.0 * sp,
        b[3] + 2.0 * sp,
    ];
    if sb[2] <= 0.0 || sb[3] <= 0.0 {
        return None;
    }
    let sigma = (sh.blur * s * 0.5).max(0.5);
    let mut i = Inst::new(1.0);
    i.quad_around(sb, sigma * 3.0 + 2.0, clip);
    i.set_box(sb, r.map(|v| (v + sp).max(0.0)));
    i.set_clip(clip_id);
    i.0[15] = sigma;
    i.set4(8, lin(sh.color));
    Some(i)
}

fn f32_to_f16(v: f32) -> u16 {
    let b = v.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32 - 127 + 15;
    let man = b & 0x7fffff;
    if exp >= 31 {
        sign | 0x7bff
    } else if exp <= 0 {
        if exp < -10 {
            sign
        } else {
            sign | (((man | 0x800000) >> (14 - exp)) as u16)
        }
    } else {
        sign | ((exp as u16) << 10) | ((man >> 13) as u16)
    }
}

// ---- headless Vulkan --------------------------------------------------------------------

/// Instance + device for tools and tests (no OpenXR, no surface).
pub struct HeadlessGpu {
    _entry: ash::Entry,
    pub ctx: GpuCtx,
    pub device_name: String,
}

impl HeadlessGpu {
    pub fn new() -> Res<HeadlessGpu> {
        unsafe {
            let entry = ash::Entry::load().map_err(|e| format!("load vulkan: {e}"))?;
            let app = vk::ApplicationInfo::default().api_version(vk::make_api_version(0, 1, 3, 0));
            let instance = entry
                .create_instance(
                    &vk::InstanceCreateInfo::default().application_info(&app),
                    None,
                )
                .map_err(vk_err("instance"))?;
            let mut best: Option<(i32, vk::PhysicalDevice, u32, vk::PhysicalDeviceProperties)> =
                None;
            for p in instance
                .enumerate_physical_devices()
                .map_err(vk_err("devices"))?
            {
                let props = instance.get_physical_device_properties(p);
                if props.api_version < vk::API_VERSION_1_3 {
                    continue;
                }
                let Some(qf) = instance
                    .get_physical_device_queue_family_properties(p)
                    .iter()
                    .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS))
                else {
                    continue;
                };
                let score = if props.device_type == vk::PhysicalDeviceType::DISCRETE_GPU {
                    2
                } else {
                    1
                };
                if best.map(|(s, ..)| score > s).unwrap_or(true) {
                    best = Some((score, p, qf as u32, props));
                }
            }
            let (_, phys, qf, props) = best.ok_or("no Vulkan 1.3 GPU")?;
            let prio = [1.0];
            let qi = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(qf)
                .queue_priorities(&prio)];
            let mut f13 = vk::PhysicalDeviceVulkan13Features::default()
                .dynamic_rendering(true)
                .synchronization2(true);
            let device = instance
                .create_device(
                    phys,
                    &vk::DeviceCreateInfo::default()
                        .queue_create_infos(&qi)
                        .push_next(&mut f13),
                    None,
                )
                .map_err(vk_err("device"))?;
            let queue = device.get_device_queue(qf, 0);
            let name = props
                .device_name_as_c_str()
                .map(|c| c.to_string_lossy().into_owned())
                .unwrap_or_default();
            Ok(HeadlessGpu {
                _entry: entry,
                ctx: GpuCtx {
                    instance,
                    phys,
                    device,
                    queue,
                    queue_family: qf,
                },
                device_name: name,
            })
        }
    }
}

impl Drop for HeadlessGpu {
    fn drop(&mut self) {
        unsafe {
            let _ = self.ctx.device.device_wait_idle();
            self.ctx.device.destroy_device(None);
            self.ctx.instance.destroy_instance(None);
        }
    }
}
