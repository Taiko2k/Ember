//! OpenXR + Vulkan helpers copied from spikes/xr-overlay/src/main.rs (swapchain wrapper,
//! raw acquire/release/end_frame, instance/system/overlay-session creation, barriers,
//! projection readback). Changes: names, pub visibility, a readback helper for 2D images.

use std::ffi::c_void;
use std::ptr;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use ash::vk::{self, Handle};
use openxr as xr;
use openxr::sys;
use openxr::sys::Handle as _;

use crate::{info, vulkan};

/// An OpenXR swapchain together with per-image Vulkan views.
pub struct XrSwapchain {
    pub handle: xr::Swapchain<xr::Vulkan>,
    pub images: Vec<vk::Image>,
    pub views: Vec<vk::ImageView>,
    pub extent: vk::Extent2D,
}

impl XrSwapchain {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        session: &xr::Session<xr::Vulkan>,
        device: &ash::Device,
        format: vk::Format,
        extent: vk::Extent2D,
        layers: u32,
        usage: xr::SwapchainUsageFlags,
        flags: xr::SwapchainCreateFlags,
        aspect: vk::ImageAspectFlags,
    ) -> Result<Self> {
        let handle = session.create_swapchain(&xr::SwapchainCreateInfo {
            create_flags: flags,
            usage_flags: usage,
            format: format.as_raw() as u32,
            sample_count: 1,
            width: extent.width,
            height: extent.height,
            face_count: 1,
            array_size: layers,
            mip_count: 1,
        })?;
        let images: Vec<vk::Image> =
            handle.enumerate_images()?.into_iter().map(vk::Image::from_raw).collect();
        let views = images
            .iter()
            .map(|&img| unsafe {
                device.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(img)
                        .view_type(if layers > 1 {
                            vk::ImageViewType::TYPE_2D_ARRAY
                        } else {
                            vk::ImageViewType::TYPE_2D
                        })
                        .format(format)
                        .subresource_range(range(aspect, layers)),
                    None,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            handle,
            images,
            views,
            extent,
        })
    }

    pub unsafe fn destroy_views(&self, device: &ash::Device) {
        for &v in &self.views {
            unsafe { device.destroy_image_view(v, None) };
        }
    }
}

pub fn range(aspect: vk::ImageAspectFlags, layers: u32) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: aspect,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: layers,
    }
}

pub fn pick_format(available: &[u32], wanted: &[vk::Format]) -> Option<vk::Format> {
    wanted
        .iter()
        .copied()
        .find(|f| available.contains(&(f.as_raw() as u32)))
}

impl XrSwapchain {
    pub fn handle_release(&self) -> Result<()> {
        release(&self.handle)
    }
}

// The openxr crate wants `&mut Swapchain` for acquire/release; we only ever touch a swapchain
// from this thread, so use the raw entry points with a shared reference instead.
pub fn acquire(sc: &xr::Swapchain<xr::Vulkan>) -> Result<usize> {
    let fp = sc.instance().fp();
    let mut idx = 0u32;
    unsafe {
        info::xr_ok((fp.acquire_swapchain_image)(sc.as_raw(), ptr::null(), &mut idx))?;
        let wait = sys::SwapchainImageWaitInfo {
            ty: sys::SwapchainImageWaitInfo::TYPE,
            next: ptr::null(),
            timeout: xr::Duration::INFINITE,
        };
        info::xr_ok((fp.wait_swapchain_image)(sc.as_raw(), &wait))?;
    }
    Ok(idx as usize)
}

pub fn release(sc: &xr::Swapchain<xr::Vulkan>) -> Result<()> {
    let fp = sc.instance().fp();
    unsafe { info::xr_ok((fp.release_swapchain_image)(sc.as_raw(), ptr::null()))? };
    Ok(())
}

pub fn end_frame(
    session: &xr::Session<xr::Vulkan>,
    display_time: xr::Time,
    layers: &[*const sys::CompositionLayerBaseHeader],
) -> Result<()> {
    let info = sys::FrameEndInfo {
        ty: sys::FrameEndInfo::TYPE,
        next: ptr::null(),
        display_time,
        environment_blend_mode: xr::EnvironmentBlendMode::OPAQUE,
        layer_count: layers.len() as u32,
        layers: layers.as_ptr(),
    };
    unsafe { info::xr_ok((session.instance().fp().end_frame)(session.as_raw(), &info))? };
    Ok(())
}

pub fn create_instance(entry: &xr::Entry, exts: &xr::ExtensionSet) -> Result<xr::Instance> {
    // Try OpenXR 1.1 first, fall back to 1.0.
    let mut last_err = None;
    for api in [xr::Version::new(1, 1, 0), xr::Version::new(1, 0, 0)] {
        match entry.create_instance(
            &xr::ApplicationInfo {
                application_name: "ember-xr-dashboard",
                application_version: 0,
                engine_name: "ember",
                engine_version: 0,
                api_version: api,
            },
            exts,
            &[],
        ) {
            Ok(i) => {
                log::info!("XrInstance created with API {api}");
                return Ok(i);
            }
            Err(e) => {
                log::warn!("xrCreateInstance with API {api} failed: {e}");
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap().into())
}

pub fn wait_for_system(instance: &xr::Instance) -> Result<xr::SystemId> {
    for attempt in 0..30 {
        match instance.system(xr::FormFactor::HEAD_MOUNTED_DISPLAY) {
            Ok(s) => return Ok(s),
            Err(sys::Result::ERROR_FORM_FACTOR_UNAVAILABLE) => {
                if attempt == 0 {
                    log::warn!("HMD not available yet, waiting...");
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => return Err(e.into()),
        }
    }
    bail!("no HMD")
}

/// xrCreateSession with XrGraphicsBindingVulkan2KHR -> XrSessionCreateInfoOverlayEXTX.
pub fn create_overlay_session(
    instance: &xr::Instance,
    system: xr::SystemId,
    vkc: &vulkan::VkContext,
) -> Result<(xr::Session<xr::Vulkan>, xr::FrameWaiter, xr::FrameStream<xr::Vulkan>)> {
    let overlay = sys::SessionCreateInfoOverlayEXTX {
        ty: sys::SessionCreateInfoOverlayEXTX::TYPE,
        next: ptr::null(),
        create_flags: sys::OverlaySessionCreateFlagsEXTX::EMPTY,
        // 0 = closest to the main app's layers; higher numbers are composited on top.
        session_layers_placement: 0,
    };
    let binding = sys::GraphicsBindingVulkanKHR {
        ty: sys::GraphicsBindingVulkanKHR::TYPE,
        next: &overlay as *const _ as *const c_void,
        instance: vkc.instance.handle().as_raw() as _,
        physical_device: vkc.physical_device.as_raw() as _,
        device: vkc.device.handle().as_raw() as _,
        queue_family_index: vkc.queue_family,
        queue_index: 0,
    };
    let info = sys::SessionCreateInfo {
        ty: sys::SessionCreateInfo::TYPE,
        next: &binding as *const _ as *const c_void,
        create_flags: sys::SessionCreateFlags::EMPTY,
        system_id: system,
    };
    let mut handle = sys::Session::NULL;
    unsafe {
        info::xr_ok((instance.fp().create_session)(instance.as_raw(), &info, &mut handle))
            .context("xrCreateSession (overlay)")?;
        log::info!("overlay session created (placement 0)");
        Ok(xr::Session::from_raw(instance.clone(), handle, Box::new(())))
    }
}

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

/// Copies both array layers of the rendered color image into `buf` (for --dump).
pub unsafe fn record_dump_copy(d: &ash::Device, cmd: vk::CommandBuffer, img: vk::Image, ext: vk::Extent2D, buf: vk::Buffer) {
    let to_src = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
        .src_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::COPY)
        .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
        .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
        .image(img)
        .subresource_range(range(vk::ImageAspectFlags::COLOR, 2))];
    let back = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COPY)
        .src_access_mask(vk::AccessFlags2::TRANSFER_READ)
        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .dst_access_mask(vk::AccessFlags2::MEMORY_READ)
        .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
        .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .image(img)
        .subresource_range(range(vk::ImageAspectFlags::COLOR, 2))];
    unsafe {
        d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&to_src));
        d.cmd_copy_image_to_buffer(
            cmd, img, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, buf,
            &[vk::BufferImageCopy {
                image_subresource: vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, base_array_layer: 0, layer_count: 2,
                },
                image_extent: vk::Extent3D { width: ext.width, height: ext.height, depth: 1 },
                ..Default::default()
            }],
        );
        d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&back));
    }
}

/// Copies a single-layer colour image that is in COLOR_ATTACHMENT_OPTIMAL into `buf` and puts
/// it back into COLOR_ATTACHMENT_OPTIMAL (for the panel readback).
pub unsafe fn record_readback_2d(d: &ash::Device, cmd: vk::CommandBuffer, img: vk::Image, ext: vk::Extent2D, buf: vk::Buffer) {
    let to_src = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::COPY)
        .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
        .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
        .image(img)
        .subresource_range(range(vk::ImageAspectFlags::COLOR, 1))];
    let back = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COPY)
        .src_access_mask(vk::AccessFlags2::TRANSFER_READ)
        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .dst_access_mask(vk::AccessFlags2::MEMORY_READ)
        .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
        .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .image(img)
        .subresource_range(range(vk::ImageAspectFlags::COLOR, 1))];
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
            cmd, img, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, buf,
            &[vk::BufferImageCopy {
                image_subresource: vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, base_array_layer: 0, layer_count: 1,
                },
                image_extent: vk::Extent3D { width: ext.width, height: ext.height, depth: 1 },
                ..Default::default()
            }],
        );
        d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&back).buffer_memory_barriers(&to_host));
    }
}

/// Writes tightly packed 4-byte pixels as an RGB PNG.
pub fn write_png(path: &std::path::Path, w: u32, h: u32, bgr: bool, data: &[u8]) -> Result<()> {
    let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
    for px in data.chunks_exact(4).take(w as usize * h as usize) {
        if bgr {
            rgb.extend_from_slice(&[px[2], px[1], px[0]]);
        } else {
            rgb.extend_from_slice(&px[..3]);
        }
    }
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&rgb)?;
    Ok(())
}

/// A static (one-image) swapchain with RGBA8 sRGB pixels uploaded once.
pub fn static_texture(
    session: &xr::Session<xr::Vulkan>,
    vkc: &vulkan::VkContext,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    w: u32,
    h: u32,
    pixels: &[u8],
) -> Result<XrSwapchain> {
    let device = &vkc.device;
    let formats = session.enumerate_swapchain_formats()?;
    let format = pick_format(&formats, &[vk::Format::R8G8B8A8_SRGB]).context("no RGBA8 sRGB")?;
    let extent = vk::Extent2D { width: w, height: h };
    // COLOR_ATTACHMENT too: Monado transitions client images through COLOR_ATTACHMENT_OPTIMAL.
    let usage = xr::SwapchainUsageFlags::TRANSFER_DST | xr::SwapchainUsageFlags::SAMPLED | xr::SwapchainUsageFlags::COLOR_ATTACHMENT;
    let sc = XrSwapchain::new(session, device, format, extent, 1, usage, xr::SwapchainCreateFlags::STATIC_IMAGE, vk::ImageAspectFlags::COLOR)
        .or_else(|_| XrSwapchain::new(session, device, format, extent, 1, usage, xr::SwapchainCreateFlags::EMPTY, vk::ImageAspectFlags::COLOR))?;
    let (staging, staging_mem, ptr) = vkc.host_buffer(pixels.len() as u64, vk::BufferUsageFlags::TRANSFER_SRC)?;
    unsafe { ptr::copy_nonoverlapping(pixels.as_ptr(), ptr, pixels.len()) };
    let idx = acquire(&sc.handle)?;
    unsafe {
        device.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
        let to_dst = [image_barrier(
            sc.images[idx], vk::ImageAspectFlags::COLOR,
            vk::ImageLayout::UNDEFINED, vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_WRITE,
        )];
        device.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&to_dst));
        device.cmd_copy_buffer_to_image(
            cmd, staging, sc.images[idx], vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &[vk::BufferImageCopy {
                image_subresource: vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, base_array_layer: 0, layer_count: 1,
                },
                image_extent: vk::Extent3D { width: w, height: h, depth: 1 },
                ..Default::default()
            }],
        );
        let to_color = [vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .dst_access_mask(vk::AccessFlags2::MEMORY_READ)
            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .image(sc.images[idx])
            .subresource_range(range(vk::ImageAspectFlags::COLOR, 1))];
        device.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&to_color));
        device.end_command_buffer(cmd)?;
        let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
        device.queue_submit2(vkc.queue, &[vk::SubmitInfo2::default().command_buffer_infos(&cmds)], fence)?;
        device.wait_for_fences(&[fence], true, u64::MAX)?;
        device.reset_fences(&[fence])?;
        device.destroy_buffer(staging, None);
        device.free_memory(staging_mem, None);
    }
    release(&sc.handle)?;
    Ok(sc)
}
