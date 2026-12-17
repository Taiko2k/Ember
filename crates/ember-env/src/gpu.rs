//! Small Vulkan helpers: memory, images, buffers, one-shot submissions, pipelines.

use ash::vk;
use std::sync::{Arc, Mutex};

pub(crate) struct Gpu {
    pub device: ash::Device,
    pub queue: vk::Queue,
    pub mem_props: vk::PhysicalDeviceMemoryProperties,
    pool: vk::CommandPool,
    fence: vk::Fence,
    queue_lock: Option<Arc<Mutex<()>>>,
    _single_thread: std::marker::PhantomData<std::cell::Cell<()>>,
}

pub(crate) struct Image {
    device: ash::Device,
    pub image: vk::Image,
    pub memory: vk::DeviceMemory,
    pub view: vk::ImageView,
    pub format: vk::Format,
    pub extent: vk::Extent2D,
    pub mips: u32,
}

pub(crate) struct Buffer {
    allocation: Option<BufferMemory>,
    pub buffer: vk::Buffer,
    pub ptr: *mut u8,
}

pub(crate) struct BufferMemory {
    pub buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    device: ash::Device,
}

impl Drop for BufferMemory {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_buffer(self.buffer, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

impl Buffer {
    pub fn unmap(mut self) -> BufferMemory {
        self.take_allocation()
    }

    fn take_allocation(&mut self) -> BufferMemory {
        let allocation = self.allocation.take().unwrap();
        unsafe { allocation.device.unmap_memory(allocation.memory) };
        allocation
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        if self.allocation.is_some() {
            self.take_allocation();
        }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_image_view(self.view, None);
            self.device.destroy_image(self.image, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

pub(crate) fn vkerr(what: &str) -> impl Fn(vk::Result) -> String + '_ {
    move |e| format!("{what}: {e:?}")
}

impl Gpu {
    pub fn new(
        device: &ash::Device,
        queue: vk::Queue,
        family: u32,
        mem_props: vk::PhysicalDeviceMemoryProperties,
        queue_lock: Option<Arc<Mutex<()>>>,
    ) -> Result<Self, String> {
        unsafe {
            let pool = device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(family)
                    .flags(vk::CommandPoolCreateFlags::TRANSIENT),
                None,
            ).map_err(vkerr("command pool"))?;
            let mut gpu = Self {
                device: device.clone(), queue, mem_props, pool, fence: vk::Fence::null(), queue_lock,
                _single_thread: std::marker::PhantomData,
            };
            gpu.fence = device.create_fence(&vk::FenceCreateInfo::default(), None).map_err(vkerr("fence"))?;
            Ok(gpu)
        }
    }

    pub fn memory_type(&self, bits: u32, flags: vk::MemoryPropertyFlags) -> Option<u32> {
        (0..self.mem_props.memory_type_count).find(|&i| {
            bits & (1 << i) != 0 && self.mem_props.memory_types[i as usize].property_flags.contains(flags)
        })
    }

    pub fn create_image(
        &self,
        format: vk::Format,
        extent: vk::Extent2D,
        mips: u32,
        usage: vk::ImageUsageFlags,
    ) -> Result<Image, String> {
        unsafe {
            let info = vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(format)
                .extent(vk::Extent3D { width: extent.width, height: extent.height, depth: 1 })
                .mip_levels(mips)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::OPTIMAL)
                .usage(usage)
                .initial_layout(vk::ImageLayout::UNDEFINED);
            let image = self.device.create_image(&info, None).map_err(vkerr("create_image"))?;
            let req = self.device.get_image_memory_requirements(image);
            let Some(ty) = self.memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL) else {
                self.device.destroy_image(image, None);
                return Err("no device-local memory type".into());
            };
            let memory = match self.device.allocate_memory(
                &vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(ty),
                None,
            ) {
                Ok(m) => m,
                Err(e) => {
                    self.device.destroy_image(image, None);
                    return Err(format!("allocate {} MiB: {e:?}", req.size >> 20));
                }
            };
            let mut img = Image { device: self.device.clone(), image, memory, view: vk::ImageView::null(), format, extent, mips };
            self.device.bind_image_memory(image, memory, 0).map_err(vkerr("bind_image_memory"))?;
            img.view = self.device.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(format)
                    .subresource_range(color_range(0, mips)),
                None,
            ).map_err(vkerr("create_image_view"))?;
            Ok(img)
        }
    }

    pub fn create_host_buffer(&self, size: u64, usage: vk::BufferUsageFlags) -> Result<Buffer, String> {
        unsafe {
            let buffer = self
                .device
                .create_buffer(&vk::BufferCreateInfo::default().size(size).usage(usage), None)
                .map_err(vkerr("create_buffer"))?;
            let mut allocation = BufferMemory { buffer, memory: vk::DeviceMemory::null(), device: self.device.clone() };
            let req = self.device.get_buffer_memory_requirements(buffer);
            let ty = self
                .memory_type(
                    req.memory_type_bits,
                    vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
                )
                .ok_or("no host-visible memory")?;
            allocation.memory = self.device
                .allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(ty), None)
                .map_err(vkerr("allocate_memory"))?;
            self.device.bind_buffer_memory(buffer, allocation.memory, 0).map_err(vkerr("bind_buffer_memory"))?;
            let ptr = self.device
                .map_memory(allocation.memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
                .map_err(vkerr("map_memory"))? as *mut u8;
            Ok(Buffer { allocation: Some(allocation), buffer, ptr })
        }
    }

    pub fn shares_queue(&self) -> bool {
        self.queue_lock.is_some()
    }

    /// Record and submit one command buffer, wait for it.
    pub fn submit_wait(&self, f: impl FnOnce(vk::CommandBuffer)) -> Result<(), String> {
        unsafe {
            let cmd = self
                .device
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(self.pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
                .map_err(vkerr("allocate_command_buffers"))?[0];
            let result = (|| {
                self.device.begin_command_buffer(
                    cmd, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                ).map_err(vkerr("begin_command_buffer"))?;
                f(cmd);
                self.device.end_command_buffer(cmd).map_err(vkerr("end_command_buffer"))?;
                self.submit(self.queue, self.queue_lock.as_deref(), &vk::SubmitInfo::default().command_buffers(&[cmd]))
            })();
            self.device.free_command_buffers(self.pool, &[cmd]);
            result
        }
    }

    fn submit(&self, queue: vk::Queue, lock: Option<&Mutex<()>>, info: &vk::SubmitInfo<'_>) -> Result<(), String> {
        unsafe {
            self.device.reset_fences(&[self.fence]).map_err(vkerr("reset_fences"))?;
            {
                let _guard = lock.map(|lock| lock.lock()).transpose().map_err(|_| "queue mutex poisoned")?;
                self.device.queue_submit(queue, &[*info], self.fence).map_err(vkerr("queue_submit"))?;
            }
            let wait = || self.device.wait_for_fences(&[self.fence], true, u64::MAX);
            let Err(error) = wait() else { return Ok(()) };
            if error != vk::Result::ERROR_DEVICE_LOST {
                // Even on a transient wait failure, the submission still owns its resources.
                while !matches!(wait(), Ok(()) | Err(vk::Result::ERROR_DEVICE_LOST)) {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
            Err(vkerr("wait_for_fences")(error))
        }
    }

    /// Publish writes on a second queue from the same family to later graphics submissions.
    pub fn publish(&self, render_queue: vk::Queue, lock: &Mutex<()>) -> Result<(), String> {
        unsafe {
            let semaphore = self.device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
                .map_err(vkerr("publish semaphore"))?;
            let semaphores = [semaphore];
            let result = self.submit(self.queue, self.queue_lock.as_deref(), &vk::SubmitInfo::default().signal_semaphores(&semaphores))
                .and_then(|()| self.submit(render_queue, Some(lock), &vk::SubmitInfo::default()
                    .wait_semaphores(&semaphores)
                    .wait_dst_stage_mask(&[vk::PipelineStageFlags::ALL_COMMANDS])));
            self.device.destroy_semaphore(semaphore, None);
            result
        }
    }

    pub fn shader_module(&self, spirv: &[u32]) -> Result<vk::ShaderModule, String> {
        unsafe {
            self.device
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(spirv), None)
                .map_err(vkerr("create_shader_module"))
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_fence(self.fence, None);
            self.device.destroy_command_pool(self.pool, None);
        }
    }
}

pub(crate) fn color_range(base_mip: u32, mips: u32) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: base_mip,
        level_count: mips,
        base_array_layer: 0,
        layer_count: 1,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn barrier(
    device: &ash::Device,
    cmd: vk::CommandBuffer,
    image: vk::Image,
    range: vk::ImageSubresourceRange,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
    src_stage: vk::PipelineStageFlags,
    src_access: vk::AccessFlags,
    dst_stage: vk::PipelineStageFlags,
    dst_access: vk::AccessFlags,
) {
    let b = vk::ImageMemoryBarrier::default()
        .image(image)
        .subresource_range(range)
        .old_layout(old)
        .new_layout(new)
        .src_access_mask(src_access)
        .dst_access_mask(dst_access)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED);
    unsafe { device.cmd_pipeline_barrier(cmd, src_stage, dst_stage, vk::DependencyFlags::empty(), &[], &[], &[b]) };
}

pub(crate) struct PipelineDesc<'a> {
    pub vert: &'a [u32],
    pub frag: &'a [u32],
    pub layout: vk::PipelineLayout,
    pub color_format: vk::Format,
    pub depth_format: vk::Format,
    pub view_mask: u32,
    pub blend: Option<(vk::BlendFactor, vk::BlendFactor)>,
    pub depth_test: Option<vk::CompareOp>,
    pub depth_write: bool,
}

pub(crate) fn create_pipeline(gpu: &Gpu, d: &PipelineDesc) -> Result<vk::Pipeline, String> {
    let vs = gpu.shader_module(d.vert)?;
    let fs = match gpu.shader_module(d.frag) {
        Ok(m) => m,
        Err(e) => {
            unsafe { gpu.device.destroy_shader_module(vs, None) };
            return Err(e);
        }
    };
    let stages = [
        vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::VERTEX).module(vs).name(c"main"),
        vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(fs).name(c"main"),
    ];
    let vi = vk::PipelineVertexInputStateCreateInfo::default();
    let ia = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
    let vp = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
    let rs = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(vk::CullModeFlags::NONE)
        .line_width(1.0);
    let ms = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let ds = vk::PipelineDepthStencilStateCreateInfo::default()
        .depth_test_enable(d.depth_test.is_some())
        .depth_compare_op(d.depth_test.unwrap_or(vk::CompareOp::ALWAYS))
        .depth_write_enable(d.depth_write);
    let att = [match d.blend {
        Some((src, dst)) => vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(src)
            .dst_color_blend_factor(dst)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(src)
            .dst_alpha_blend_factor(dst)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA),
        None => vk::PipelineColorBlendAttachmentState::default().color_write_mask(vk::ColorComponentFlags::RGBA),
    }];
    let cb = vk::PipelineColorBlendStateCreateInfo::default().attachments(&att);
    let dyn_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dy = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dyn_states);
    let formats = [d.color_format];
    let mut rendering = vk::PipelineRenderingCreateInfo::default()
        .view_mask(d.view_mask)
        .color_attachment_formats(&formats)
        .depth_attachment_format(d.depth_format);
    let info = vk::GraphicsPipelineCreateInfo::default()
        .stages(&stages)
        .vertex_input_state(&vi)
        .input_assembly_state(&ia)
        .viewport_state(&vp)
        .rasterization_state(&rs)
        .multisample_state(&ms)
        .depth_stencil_state(&ds)
        .color_blend_state(&cb)
        .dynamic_state(&dy)
        .layout(d.layout)
        .push_next(&mut rendering);
    let r = unsafe { gpu.device.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None) };
    unsafe {
        gpu.device.destroy_shader_module(vs, None);
        gpu.device.destroy_shader_module(fs, None);
    }
    r.map(|p| p[0]).map_err(|(pipelines, e)| {
        for pipeline in pipelines {
            unsafe { gpu.device.destroy_pipeline(pipeline, None) };
        }
        format!("create_graphics_pipelines: {e:?}")
    })
}

/// Decode an unsigned packed float with `m` mantissa bits and 5 exponent bits.
fn ufloat(bits: u32, m: u32) -> f32 {
    let e = (bits >> m) & 0x1f;
    let man = (bits & ((1 << m) - 1)) as f32 / (1 << m) as f32;
    if e == 0 { man * 2f32.powi(-14) } else { 2f32.powi(e as i32 - 15) * (1.0 + man) }
}

pub(crate) fn decode_b10g11r11(v: u32) -> [f32; 3] {
    [ufloat(v & 0x7ff, 6), ufloat((v >> 11) & 0x7ff, 6), ufloat((v >> 22) & 0x3ff, 5)]
}

pub(crate) fn half_to_f32(h: u16) -> f32 {
    let s = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = ((h >> 10) & 0x1f) as i32;
    let m = (h & 0x3ff) as f32 / 1024.0;
    s * if e == 0 { m * 2f32.powi(-14) } else { 2f32.powi(e - 15) * (1.0 + m) }
}
