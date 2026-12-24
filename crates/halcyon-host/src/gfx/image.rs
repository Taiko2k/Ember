//! Images, buffers, barriers and PNG output.

use anyhow::Result;
use ash::vk;

use super::device::VkContext;

pub fn range(aspect: vk::ImageAspectFlags, layers: u32) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange { aspect_mask: aspect, base_mip_level: 0, level_count: 1, base_array_layer: 0, layer_count: layers }
}

/// A layout transition that discards the old contents (`old` is usually UNDEFINED).
pub fn image_barrier(
    image: vk::Image,
    aspect: vk::ImageAspectFlags,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
    dst_stage: vk::PipelineStageFlags2,
    dst_access: vk::AccessFlags2,
) -> vk::ImageMemoryBarrier2<'static> {
    vk::ImageMemoryBarrier2::default()
        .src_stage_mask(dst_stage)
        .src_access_mask(vk::AccessFlags2::NONE)
        .dst_stage_mask(dst_stage)
        .dst_access_mask(dst_access)
        .old_layout(old)
        .new_layout(new)
        .image(image)
        .subresource_range(range(aspect, vk::REMAINING_ARRAY_LAYERS))
}

/// A full barrier with a layout change (contents kept).
pub fn transition(image: vk::Image, layers: u32, old: vk::ImageLayout, new: vk::ImageLayout) -> vk::ImageMemoryBarrier2<'static> {
    vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
        .old_layout(old)
        .new_layout(new)
        .image(image)
        .subresource_range(range(vk::ImageAspectFlags::COLOR, layers))
}

pub unsafe fn barriers(d: &ash::Device, cmd: vk::CommandBuffer, b: &[vk::ImageMemoryBarrier2]) {
    unsafe { d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(b)) };
}

/// A device-local image with one view (2D, or 2D array when `layers > 1`).
pub struct GpuImage {
    pub image: vk::Image,
    pub mem: vk::DeviceMemory,
    pub view: vk::ImageView,
    pub extent: vk::Extent2D,
    #[allow(dead_code)]
    pub format: vk::Format,
    #[allow(dead_code)]
    pub layers: u32,
}

impl GpuImage {
    pub fn new(vkc: &VkContext, format: vk::Format, extent: vk::Extent2D, usage: vk::ImageUsageFlags) -> Result<Self> {
        Self::with_layers(vkc, format, extent, 1, usage)
    }

    pub fn with_layers(vkc: &VkContext, format: vk::Format, extent: vk::Extent2D, layers: u32, usage: vk::ImageUsageFlags) -> Result<Self> {
        let d = &vkc.device;
        let aspect = if is_depth(format) { vk::ImageAspectFlags::DEPTH } else { vk::ImageAspectFlags::COLOR };
        unsafe {
            let image = d.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(format)
                    .extent(vk::Extent3D { width: extent.width, height: extent.height, depth: 1 })
                    .mip_levels(1)
                    .array_layers(layers)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(usage)
                    .initial_layout(vk::ImageLayout::UNDEFINED),
                None,
            )?;
            let req = d.get_image_memory_requirements(image);
            let ty = vkc.find_memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
            let mem = d.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(ty), None)?;
            d.bind_image_memory(image, mem, 0)?;
            let view = d.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(if layers > 1 { vk::ImageViewType::TYPE_2D_ARRAY } else { vk::ImageViewType::TYPE_2D })
                    .format(format)
                    .subresource_range(range(aspect, layers)),
                None,
            )?;
            Ok(Self { image, mem, view, extent, format, layers })
        }
    }

    pub unsafe fn destroy(&self, d: &ash::Device) {
        unsafe {
            d.destroy_image_view(self.view, None);
            d.destroy_image(self.image, None);
            d.free_memory(self.mem, None);
        }
    }
}

pub fn is_depth(f: vk::Format) -> bool {
    matches!(f, vk::Format::D32_SFLOAT | vk::Format::D16_UNORM | vk::Format::D32_SFLOAT_S8_UINT | vk::Format::D24_UNORM_S8_UINT)
}

/// A persistently mapped host-visible buffer.
pub struct HostBuffer {
    pub buffer: vk::Buffer,
    pub mem: vk::DeviceMemory,
    pub ptr: *mut u8,
    pub size: u64,
}

// The mapping is only touched by the thread that owns the buffer.
unsafe impl Send for HostBuffer {}

impl HostBuffer {
    pub fn new(vkc: &VkContext, size: u64, usage: vk::BufferUsageFlags) -> Result<Self> {
        let (buffer, mem, ptr) = vkc.host_buffer(size, usage)?;
        Ok(Self { buffer, mem, ptr, size })
    }

    pub fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.size as usize) }
    }

    pub unsafe fn destroy(&self, d: &ash::Device) {
        unsafe {
            d.destroy_buffer(self.buffer, None);
            d.free_memory(self.mem, None);
        }
    }
}

/// Copies `layers` array layers of a colour image (currently in `layout`) into `buf`, tightly
/// packed one after another, and puts the image back into `layout`.
pub unsafe fn record_readback(
    d: &ash::Device,
    cmd: vk::CommandBuffer,
    img: vk::Image,
    layers: u32,
    layout: vk::ImageLayout,
    ext: vk::Extent2D,
    buf: vk::Buffer,
) {
    let r = range(vk::ImageAspectFlags::COLOR, layers);
    let to_src = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::COPY)
        .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
        .old_layout(layout)
        .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
        .image(img)
        .subresource_range(r)];
    let back = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COPY)
        .src_access_mask(vk::AccessFlags2::TRANSFER_READ)
        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
        .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
        .new_layout(layout)
        .image(img)
        .subresource_range(r)];
    let to_host = [vk::BufferMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COPY)
        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::HOST)
        .dst_access_mask(vk::AccessFlags2::HOST_READ)
        .buffer(buf)
        .size(vk::WHOLE_SIZE)];
    unsafe {
        d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&to_src));
        d.cmd_copy_image_to_buffer(
            cmd,
            img,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            buf,
            &[vk::BufferImageCopy {
                image_subresource: vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, base_array_layer: 0, layer_count: layers },
                image_extent: vk::Extent3D { width: ext.width, height: ext.height, depth: 1 },
                ..Default::default()
            }],
        );
        d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&back).buffer_memory_barriers(&to_host));
    }
}

/// Writes tightly packed 4-byte pixels as an RGBA PNG (`bgr`: the bytes are B, G, R, A).
pub fn write_png(path: &std::path::Path, w: u32, h: u32, bgr: bool, data: &[u8]) -> Result<()> {
    let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
    for px in data.chunks_exact(4).take(w as usize * h as usize) {
        if bgr {
            rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        } else {
            rgba.extend_from_slice(px);
        }
    }
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&rgba)?;
    Ok(())
}
