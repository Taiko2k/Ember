use anyhow::{Context as _, Result, anyhow, ensure};
use ash::vk;
use std::ffi::CStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use underworld_orb::{DeviceContext, Orb, RadianceTexture, View};

pub const COLOR: vk::Format = vk::Format::R8G8B8A8_SRGB;
pub const DEPTH: vk::Format = vk::Format::D32_SFLOAT;
const VIEW_MASK: u32 = 0b11;

pub struct Context {
    pub device: DeviceContext,
    instance: Instance,
    queue: vk::Queue,
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    memory: vk::PhysicalDeviceMemoryProperties,
    timestamp_bits: u32,
    timestamp_period: f32,
}

struct Instance {
    _entry: ash::Entry,
    handle: ash::Instance,
    validation: Option<Validation>,
}

struct Validation {
    utils: ash::ext::debug_utils::Instance,
    messenger: vk::DebugUtilsMessengerEXT,
    errors: Box<AtomicUsize>,
}

impl Instance {
    fn new(want_validation: bool) -> Result<Self> {
        unsafe {
            let entry = ash::Entry::load()?;
            let layer_name = c"VK_LAYER_KHRONOS_validation";
            let available = entry
                .enumerate_instance_layer_properties()?
                .iter()
                .any(|layer| layer.layer_name_as_c_str() == Ok(layer_name));
            ensure!(
                !want_validation || available,
                "VK_LAYER_KHRONOS_validation is unavailable"
            );
            let app = vk::ApplicationInfo::default()
                .application_name(c"orb-preview")
                .api_version(vk::API_VERSION_1_3);
            let layers = [layer_name.as_ptr()];
            let extensions = [
                ash::ext::debug_utils::NAME.as_ptr(),
                ash::ext::validation_features::NAME.as_ptr(),
            ];
            let mut errors = Box::new(AtomicUsize::new(0));
            let mut debug = vk::DebugUtilsMessengerCreateInfoEXT::default()
                .message_severity(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR)
                .message_type(
                    vk::DebugUtilsMessageTypeFlagsEXT::GENERAL
                        | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION,
                )
                .pfn_user_callback(Some(validation_message))
                .user_data((&mut *errors as *mut AtomicUsize).cast());
            let enabled = [vk::ValidationFeatureEnableEXT::SYNCHRONIZATION_VALIDATION];
            let mut features =
                vk::ValidationFeaturesEXT::default().enabled_validation_features(&enabled);
            let mut info = vk::InstanceCreateInfo::default().application_info(&app);
            if want_validation {
                info = info
                    .enabled_layer_names(&layers)
                    .enabled_extension_names(&extensions)
                    .push_next(&mut features)
                    .push_next(&mut debug);
            }
            let handle = entry.create_instance(&info, None)?;
            let mut instance = Self {
                _entry: entry,
                handle,
                validation: None,
            };
            if want_validation {
                debug.p_next = std::ptr::null();
                let utils =
                    ash::ext::debug_utils::Instance::new(&instance._entry, &instance.handle);
                let messenger = utils.create_debug_utils_messenger(&debug, None)?;
                instance.validation = Some(Validation {
                    utils,
                    messenger,
                    errors,
                });
            }
            Ok(instance)
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            if let Some(validation) = &self.validation {
                validation
                    .utils
                    .destroy_debug_utils_messenger(validation.messenger, None);
            }
            self.handle.destroy_instance(None);
        }
    }
}

unsafe extern "system" fn validation_message(
    _: vk::DebugUtilsMessageSeverityFlagsEXT,
    _: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    errors: *mut std::ffi::c_void,
) -> vk::Bool32 {
    unsafe {
        (&*errors.cast::<AtomicUsize>()).fetch_add(1, Ordering::Relaxed);
        eprintln!("{}", CStr::from_ptr((*data).p_message).to_string_lossy());
    }
    vk::FALSE
}

pub struct Target {
    color: Image,
    depth: Image,
    pub extent: vk::Extent2D,
}

#[derive(Clone, Copy)]
pub struct Capture {
    pub area: vk::Rect2D,
    pub eye: u32,
    pub clear_depth: f32,
    pub plane: Plane,
}

#[derive(Clone, Copy)]
pub enum Plane {
    Color,
    Depth,
}

impl Capture {
    pub fn color(area: vk::Rect2D, eye: u32) -> Self {
        Self {
            area,
            eye,
            clear_depth: 1.0,
            plane: Plane::Color,
        }
    }
}

pub struct Image {
    device: ash::Device,
    handle: vk::Image,
    view: vk::ImageView,
    memory: vk::DeviceMemory,
    range: vk::ImageSubresourceRange,
}

impl Drop for Image {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_image_view(self.view, None);
            self.device.destroy_image(self.handle, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

struct Readback {
    device: ash::Device,
    handle: vk::Buffer,
    memory: vk::DeviceMemory,
    size: usize,
}

impl Drop for Readback {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_buffer(self.handle, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

impl Context {
    pub fn new(validation: bool) -> Result<Self> {
        let instance = Instance::new(validation)?;
        let i = &instance.handle;
        unsafe {
            let mut devices = Vec::new();
            for physical in i.enumerate_physical_devices()? {
                let properties = i.get_physical_device_properties(physical);
                if properties.api_version < vk::API_VERSION_1_3 {
                    continue;
                }
                let mut v13 = vk::PhysicalDeviceVulkan13Features::default();
                let mut v11 = vk::PhysicalDeviceVulkan11Features::default();
                i.get_physical_device_features2(
                    physical,
                    &mut vk::PhysicalDeviceFeatures2::default()
                        .push_next(&mut v11)
                        .push_next(&mut v13),
                );
                if v13.dynamic_rendering == 0 || v11.multiview == 0 {
                    continue;
                }
                let families = i.get_physical_device_queue_family_properties(physical);
                if let Some((index, queue)) = families.iter().enumerate().find(|(_, queue)| {
                    queue.queue_flags.contains(vk::QueueFlags::GRAPHICS)
                        && queue.timestamp_valid_bits > 0
                }) {
                    devices.push((
                        physical,
                        properties,
                        index as u32,
                        queue.timestamp_valid_bits,
                    ));
                }
            }
            let (physical_device, props, family, timestamp_bits) = devices
                .into_iter()
                .max_by_key(|(_, prop, _, _)| match prop.device_type {
                    vk::PhysicalDeviceType::DISCRETE_GPU => 2,
                    vk::PhysicalDeviceType::INTEGRATED_GPU => 1,
                    _ => 0,
                })
                .context("no Vulkan 1.3 multiview graphics device with timestamps")?;
            println!(
                "device: {}",
                props.device_name_as_c_str()?.to_string_lossy()
            );
            let priorities = [1.0];
            let queues = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&priorities)];
            let mut v13 = vk::PhysicalDeviceVulkan13Features::default().dynamic_rendering(true);
            let mut v11 = vk::PhysicalDeviceVulkan11Features::default().multiview(true);
            let info = vk::DeviceCreateInfo::default()
                .queue_create_infos(&queues)
                .push_next(&mut v11)
                .push_next(&mut v13);
            let device = i.create_device(physical_device, &info, None)?;
            let queue = device.get_device_queue(family, 0);
            let memory = i.get_physical_device_memory_properties(physical_device);
            let device = DeviceContext {
                instance: i.clone(),
                physical_device,
                device,
            };
            let mut ctx = Self {
                device,
                instance,
                queue,
                memory,
                timestamp_bits,
                timestamp_period: props.limits.timestamp_period,
                pool: vk::CommandPool::null(),
                cmd: vk::CommandBuffer::null(),
                fence: vk::Fence::null(),
            };
            let d = &ctx.device.device;
            ctx.pool = d.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )?;
            ctx.cmd = d.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(ctx.pool)
                    .command_buffer_count(1),
            )?[0];
            ctx.fence = d.create_fence(&vk::FenceCreateInfo::default(), None)?;
            Ok(ctx)
        }
    }

    pub fn check_validation(&self) -> Result<()> {
        if let Some(validation) = &self.instance.validation {
            let count = validation.errors.load(Ordering::Relaxed);
            ensure!(count == 0, "{count} Vulkan validation errors");
        }
        Ok(())
    }

    fn allocate(
        &self,
        req: vk::MemoryRequirements,
        flags: vk::MemoryPropertyFlags,
    ) -> Result<vk::DeviceMemory> {
        let index = (0..self.memory.memory_type_count)
            .find(|&i| {
                req.memory_type_bits & (1 << i) != 0
                    && self.memory.memory_types[i as usize]
                        .property_flags
                        .contains(flags)
            })
            .ok_or_else(|| anyhow!("no memory type for {flags:?}"))?;
        Ok(unsafe {
            self.device.device.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(req.size)
                    .memory_type_index(index),
                None,
            )?
        })
    }

    fn image(
        &self,
        extent: vk::Extent2D,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        aspect: vk::ImageAspectFlags,
        layers: u32,
    ) -> Result<Image> {
        let d = &self.device.device;
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(aspect)
            .level_count(1)
            .layer_count(layers);
        let mut image = Image {
            device: d.clone(),
            handle: vk::Image::null(),
            view: vk::ImageView::null(),
            memory: vk::DeviceMemory::null(),
            range,
        };
        unsafe {
            image.handle = d.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(format)
                    .extent(vk::Extent3D {
                        width: extent.width,
                        height: extent.height,
                        depth: 1,
                    })
                    .mip_levels(1)
                    .array_layers(layers)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .usage(usage),
                None,
            )?;
            image.memory = self.allocate(
                d.get_image_memory_requirements(image.handle),
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
            )?;
            d.bind_image_memory(image.handle, image.memory, 0)?;
            image.view = d.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image.handle)
                    .format(format)
                    .view_type(if layers > 1 {
                        vk::ImageViewType::TYPE_2D_ARRAY
                    } else {
                        vk::ImageViewType::TYPE_2D
                    })
                    .subresource_range(range),
                None,
            )?;
        }
        Ok(image)
    }

    pub fn target(&self, size: u32) -> Result<Target> {
        let extent = vk::Extent2D {
            width: size,
            height: size,
        };
        let color = self.image(
            extent,
            COLOR,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
            vk::ImageAspectFlags::COLOR,
            2,
        )?;
        let depth = self.image(
            extent,
            DEPTH,
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
            vk::ImageAspectFlags::DEPTH,
            2,
        )?;
        Ok(Target {
            extent,
            color,
            depth,
        })
    }

    pub fn test_radiance(&self) -> Result<(Image, RadianceTexture)> {
        let texture = self.image(
            vk::Extent2D {
                width: 4,
                height: 2,
            },
            COLOR,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            vk::ImageAspectFlags::COLOR,
            1,
        )?;
        let layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        self.run(|cmd| unsafe {
            let d = &self.device.device;
            texture.barrier(cmd, Access::UNDEFINED, Access::UPLOAD);
            d.cmd_clear_color_image(
                cmd,
                texture.handle,
                Access::UPLOAD.layout,
                &vk::ClearColorValue {
                    float32: [0.5, 0.07, 0.02, 1.0],
                },
                &[texture.range],
            );
            texture.barrier(
                cmd,
                Access::UPLOAD,
                Access {
                    layout,
                    stage: vk::PipelineStageFlags::FRAGMENT_SHADER,
                    flags: vk::AccessFlags::SHADER_READ,
                },
            );
        })?;
        let view = texture.view;
        Ok((texture, RadianceTexture { view, layout }))
    }

    fn run(&self, record: impl FnOnce(vk::CommandBuffer)) -> Result<()> {
        self.record(self.cmd, record)?;
        self.submit(&[self.cmd])
    }

    fn record(&self, cmd: vk::CommandBuffer, record: impl FnOnce(vk::CommandBuffer)) -> Result<()> {
        let d = &self.device.device;
        unsafe {
            d.reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty())?;
            d.begin_command_buffer(
                cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            record(cmd);
            d.end_command_buffer(cmd)?;
        }
        Ok(())
    }

    fn submit(&self, cmds: &[vk::CommandBuffer]) -> Result<()> {
        let d = &self.device.device;
        unsafe {
            d.reset_fences(&[self.fence])?;
            d.queue_submit(
                self.queue,
                &[vk::SubmitInfo::default().command_buffers(cmds)],
                self.fence,
            )?;
            d.wait_for_fences(&[self.fence], true, u64::MAX)?;
        }
        Ok(())
    }

    fn pass(&self, cmd: vk::CommandBuffer, t: &Target, depth_clear: f32, draw: impl FnOnce()) {
        let d = &self.device.device;
        t.color.barrier(cmd, Access::UNDEFINED, Access::COLOR);
        t.depth.barrier(cmd, Access::UNDEFINED, Access::DEPTH);
        let color = [vk::RenderingAttachmentInfo::default()
            .image_view(t.color.view)
            .image_layout(Access::COLOR.layout)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue {
                color: vk::ClearColorValue { float32: [0.0; 4] },
            })];
        let depth = vk::RenderingAttachmentInfo::default()
            .image_view(t.depth.view)
            .image_layout(Access::DEPTH.layout)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: depth_clear,
                    stencil: 0,
                },
            });
        unsafe {
            d.cmd_begin_rendering(
                cmd,
                &vk::RenderingInfo::default()
                    .render_area(vk::Rect2D::default().extent(t.extent))
                    .layer_count(1)
                    .view_mask(VIEW_MASK)
                    .color_attachments(&color)
                    .depth_attachment(&depth),
            );
            draw();
            d.cmd_end_rendering(cmd);
        }
    }

    pub fn capture(
        &self,
        t: &Target,
        orb: &Orb,
        views: &[View; 2],
        capture: Capture,
    ) -> Result<Vec<u8>> {
        let d = &self.device.device;
        let b = self.readback(capture.area)?;
        self.run(|cmd| {
            self.pass(cmd, t, capture.clear_depth, || unsafe {
                orb.record_draw(cmd, t.extent, views)
            });
            self.copy_capture(cmd, t, capture, &b);
        })?;
        unsafe {
            let mapped = d.map_memory(b.memory, 0, b.size as u64, vk::MemoryMapFlags::empty())?;
            let data = std::slice::from_raw_parts(mapped.cast(), b.size).to_vec();
            d.unmap_memory(b.memory);
            Ok(data)
        }
    }

    fn readback(&self, area: vk::Rect2D) -> Result<Readback> {
        let d = &self.device.device;
        let size = (area.extent.width * area.extent.height * 4) as usize;
        let mut buffer = Readback {
            device: d.clone(),
            handle: vk::Buffer::null(),
            memory: vk::DeviceMemory::null(),
            size,
        };
        unsafe {
            buffer.handle = d.create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(size as u64)
                    .usage(vk::BufferUsageFlags::TRANSFER_DST),
                None,
            )?;
            buffer.memory = self.allocate(
                d.get_buffer_memory_requirements(buffer.handle),
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )?;
            d.bind_buffer_memory(buffer.handle, buffer.memory, 0)?;
        }
        Ok(buffer)
    }

    fn copy_capture(&self, cmd: vk::CommandBuffer, t: &Target, capture: Capture, b: &Readback) {
        let Capture {
            area, eye, plane, ..
        } = capture;
        let (image, access) = match plane {
            Plane::Depth => (&t.depth, Access::DEPTH),
            Plane::Color => (&t.color, Access::COLOR),
        };
        image.barrier(cmd, access, Access::DOWNLOAD);
        unsafe {
            self.device.device.cmd_copy_image_to_buffer(
                cmd,
                image.handle,
                Access::DOWNLOAD.layout,
                b.handle,
                &[vk::BufferImageCopy::default()
                    .image_offset(vk::Offset3D {
                        x: area.offset.x,
                        y: area.offset.y,
                        z: 0,
                    })
                    .image_extent(vk::Extent3D {
                        width: area.extent.width,
                        height: area.extent.height,
                        depth: 1,
                    })
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(image.range.aspect_mask)
                            .base_array_layer(eye)
                            .layer_count(1),
                    )],
            );
        }
    }

    pub fn timed(&self, t: &Target, orb: &Orb, views: &[View; 2]) -> Result<f64> {
        let d = &self.device.device;
        unsafe {
            let queries = d.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(2),
                None,
            )?;
            let mut times = [0u64; 2];
            let result = (|| -> Result<()> {
                // Separate marker command buffers keep llvmpipe's timestamp path out of
                // the multiview command buffer while timing all three in one submission.
                let marker = d.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(self.pool)
                        .command_buffer_count(2),
                )?;
                let result = (|| -> Result<()> {
                    self.record(marker[0], |cmd| {
                        d.cmd_reset_query_pool(cmd, queries, 0, 2);
                        d.cmd_write_timestamp(cmd, vk::PipelineStageFlags::TOP_OF_PIPE, queries, 0);
                    })?;
                    self.record(self.cmd, |cmd| {
                        self.pass(cmd, t, 1.0, || orb.record_draw(cmd, t.extent, views))
                    })?;
                    self.record(marker[1], |cmd| {
                        d.cmd_write_timestamp(
                            cmd,
                            vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                            queries,
                            1,
                        );
                    })?;
                    self.submit(&[marker[0], self.cmd, marker[1]])
                })();
                d.free_command_buffers(self.pool, &marker);
                result?;
                d.get_query_pool_results(
                    queries,
                    0,
                    &mut times,
                    vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT,
                )?;
                Ok(())
            })();
            d.destroy_query_pool(queries, None);
            result?;
            let mask = u64::MAX >> (64 - self.timestamp_bits);
            Ok((times[1].wrapping_sub(times[0]) & mask) as f64
                * f64::from(self.timestamp_period)
                * 1e-6)
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        let d = &self.device.device;
        unsafe {
            let _ = d.device_wait_idle();
            d.destroy_fence(self.fence, None);
            d.destroy_command_pool(self.pool, None);
            d.destroy_device(None);
        }
    }
}

#[derive(Clone, Copy)]
struct Access {
    layout: vk::ImageLayout,
    stage: vk::PipelineStageFlags,
    flags: vk::AccessFlags,
}

impl Access {
    const UNDEFINED: Self = Self {
        layout: vk::ImageLayout::UNDEFINED,
        stage: vk::PipelineStageFlags::TOP_OF_PIPE,
        flags: vk::AccessFlags::empty(),
    };
    const COLOR: Self = Self {
        layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        stage: vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
        flags: vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
    };
    const DEPTH: Self = Self {
        layout: vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
        stage: vk::PipelineStageFlags::from_raw(
            vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS.as_raw()
                | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS.as_raw(),
        ),
        flags: vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
    };
    const DOWNLOAD: Self = Self {
        layout: vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        stage: vk::PipelineStageFlags::TRANSFER,
        flags: vk::AccessFlags::TRANSFER_READ,
    };
    const UPLOAD: Self = Self {
        layout: vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        stage: vk::PipelineStageFlags::TRANSFER,
        flags: vk::AccessFlags::TRANSFER_WRITE,
    };
}

impl Image {
    fn barrier(&self, cmd: vk::CommandBuffer, from: Access, to: Access) {
        let barrier = vk::ImageMemoryBarrier::default()
            .old_layout(from.layout)
            .new_layout(to.layout)
            .src_access_mask(from.flags)
            .dst_access_mask(to.flags)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(self.handle)
            .subresource_range(self.range);
        unsafe {
            self.device.cmd_pipeline_barrier(
                cmd,
                from.stage,
                to.stage,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier],
            );
        }
    }
}
