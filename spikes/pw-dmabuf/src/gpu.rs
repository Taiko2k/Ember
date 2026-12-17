//! Vulkan side: device setup, DRM format modifier query, DMA-BUF import,
//! per-frame "consume" submission (queue-family ownership + sync), readback.
//!
//! Extensions used:
//! - VK_KHR_external_memory_fd + VK_EXT_external_memory_dma_buf: import the fd
//! - VK_EXT_image_drm_format_modifier: explicit tiling/plane layout from PipeWire
//! - VK_EXT_queue_family_foreign: acquire/release ownership vs. the compositor
//! - VK_KHR_external_semaphore_fd: sync_file (implicit sync) / syncobj (explicit)

use std::collections::HashMap;
use std::ffi::{CStr, c_char};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use ash::{ext, khr, vk};

/// Video formats we care about, as (SPA name, DRM fourcc name, Vulkan format).
/// SPA formats name the byte order in memory; DRM fourccs are little-endian
/// words, so SPA BGRx == DRM XRGB8888 == VK B8G8R8A8.
#[allow(clippy::upper_case_acronyms)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PixFmt {
    BGRx,
    BGRA,
    RGBx,
    RGBA,
}

impl PixFmt {
    pub const ALL: [PixFmt; 4] = [PixFmt::BGRx, PixFmt::BGRA, PixFmt::RGBx, PixFmt::RGBA];

    pub fn vk(self) -> vk::Format {
        match self {
            PixFmt::BGRx | PixFmt::BGRA => vk::Format::B8G8R8A8_UNORM,
            PixFmt::RGBx | PixFmt::RGBA => vk::Format::R8G8B8A8_UNORM,
        }
    }

    pub fn drm_name(self) -> &'static str {
        match self {
            PixFmt::BGRx => "XRGB8888",
            PixFmt::BGRA => "ARGB8888",
            PixFmt::RGBx => "XBGR8888",
            PixFmt::RGBA => "ABGR8888",
        }
    }

    pub fn is_bgr(self) -> bool {
        matches!(self, PixFmt::BGRx | PixFmt::BGRA)
    }
}

/// A modifier the device can import and sample/copy from.
#[derive(Clone, Copy, Debug)]
pub struct ModifierInfo {
    pub modifier: u64,
    pub plane_count: u32,
}

/// One memory plane of a DMA-BUF as delivered by PipeWire.
#[derive(Clone, Copy, Debug)]
pub struct DmaBufPlane {
    pub fd: RawFd,
    pub offset: u32,
    pub stride: u32,
}

/// A DMA-BUF imported as a VkImage. Created once per PipeWire buffer.
pub struct ImportedImage {
    pub image: vk::Image,
    memories: Vec<vk::DeviceMemory>,
    pub width: u32,
    pub height: u32,
    pub disjoint: bool,
}

/// How the producer's rendering is ordered before our read.
pub enum FrameSync<'a> {
    /// Implicit sync: we export the dmabuf's current write fence as a sync_file
    /// (DMA_BUF_IOCTL_EXPORT_SYNC_FILE) and wait on it as a binary semaphore.
    Implicit { dmabuf_fd: RawFd },
    /// Explicit sync: DRM syncobj timeline points from SPA_META_SyncTimeline.
    Explicit { acquire_fd: RawFd, acquire_point: u64, release_fd: RawFd, release_point: u64 },
    /// Nothing (MemFd path, not used for images).
    #[allow(dead_code)]
    None(std::marker::PhantomData<&'a ()>),
}

pub struct Gpu {
    _entry: ash::Entry,
    instance: ash::Instance,
    pdev: vk::PhysicalDevice,
    pub device: ash::Device,
    queue: vk::Queue,
    queue_family: u32,
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    mem_props: vk::PhysicalDeviceMemoryProperties,
    ext_mem_fd: khr::external_memory_fd::Device,
    ext_sem_fd: khr::external_semaphore_fd::Device,
    pub device_name: String,
    /// Imported syncobj timelines, keyed by the PipeWire fd number.
    timelines: HashMap<RawFd, vk::Semaphore>,
    pub sync_file_import_ok: bool,
    pub opaque_fd_timeline_ok: bool,
}

const DEVICE_EXTENSIONS: [&CStr; 6] = [
    khr::external_memory_fd::NAME,
    ext::external_memory_dma_buf::NAME,
    ext::image_drm_format_modifier::NAME,
    ext::queue_family_foreign::NAME,
    khr::external_semaphore_fd::NAME,
    khr::image_format_list::NAME, // required by image_drm_format_modifier (core in 1.2)
];

impl Gpu {
    pub fn new() -> Result<Self> {
        unsafe {
            let entry = ash::Entry::load().context("loading libvulkan")?;
            let app = vk::ApplicationInfo::default()
                .application_name(c"pw-dmabuf")
                .api_version(vk::API_VERSION_1_3);
            let instance = entry
                .create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None)?;

            // Prefer a discrete GPU that has all extensions.
            let mut chosen = None;
            for pdev in instance.enumerate_physical_devices()? {
                let props = instance.get_physical_device_properties(pdev);
                let exts = instance.enumerate_device_extension_properties(pdev)?;
                let has = |n: &CStr| exts.iter().any(|e| e.extension_name_as_c_str() == Ok(n));
                if DEVICE_EXTENSIONS.iter().all(|n| has(n)) {
                    let discrete = props.device_type == vk::PhysicalDeviceType::DISCRETE_GPU;
                    if chosen.is_none() || discrete {
                        chosen = Some((pdev, props));
                    }
                }
            }
            let (pdev, props) = chosen.ok_or_else(|| anyhow!("no Vulkan device with dmabuf import"))?;
            let device_name = props.device_name_as_c_str()?.to_string_lossy().into_owned();
            log::info!("Vulkan device: {device_name}");

            let queue_family = instance
                .get_physical_device_queue_family_properties(pdev)
                .iter()
                .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS))
                .ok_or_else(|| anyhow!("no graphics queue"))? as u32;
            let prio = [1.0];
            let qci = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(queue_family)
                .queue_priorities(&prio)];
            let ext_names: Vec<*const c_char> = DEVICE_EXTENSIONS.iter().map(|n| n.as_ptr()).collect();
            let mut f12 = vk::PhysicalDeviceVulkan12Features::default().timeline_semaphore(true);
            let mut f13 = vk::PhysicalDeviceVulkan13Features::default().synchronization2(true);
            let device = instance.create_device(
                pdev,
                &vk::DeviceCreateInfo::default()
                    .queue_create_infos(&qci)
                    .enabled_extension_names(&ext_names)
                    .push_next(&mut f12)
                    .push_next(&mut f13),
                None,
            )?;
            let queue = device.get_device_queue(queue_family, 0);
            let pool = device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(queue_family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )?;
            let cmd = device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .command_buffer_count(1),
            )?[0];
            let fence = device.create_fence(&vk::FenceCreateInfo::default(), None)?;
            let mem_props = instance.get_physical_device_memory_properties(pdev);
            let ext_mem_fd = khr::external_memory_fd::Device::new(&instance, &device);
            let ext_sem_fd = khr::external_semaphore_fd::Device::new(&instance, &device);

            let sem_import = |ty: vk::ExternalSemaphoreHandleTypeFlags, timeline: bool| {
                let mut tci = vk::SemaphoreTypeCreateInfo::default()
                    .semaphore_type(vk::SemaphoreType::TIMELINE);
                let mut info = vk::PhysicalDeviceExternalSemaphoreInfo::default().handle_type(ty);
                if timeline {
                    info = info.push_next(&mut tci);
                }
                let mut out = vk::ExternalSemaphoreProperties::default();
                instance.get_physical_device_external_semaphore_properties(pdev, &info, &mut out);
                out.external_semaphore_features
                    .contains(vk::ExternalSemaphoreFeatureFlags::IMPORTABLE)
            };
            let sync_file_import_ok = sem_import(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD, false);
            let opaque_fd_timeline_ok = sem_import(vk::ExternalSemaphoreHandleTypeFlags::OPAQUE_FD, true);
            log::info!(
                "semaphore import: SYNC_FD binary={sync_file_import_ok}, OPAQUE_FD timeline={opaque_fd_timeline_ok}"
            );

            Ok(Self {
                _entry: entry,
                instance,
                pdev,
                device,
                queue,
                queue_family,
                pool,
                cmd,
                fence,
                mem_props,
                ext_mem_fd,
                ext_sem_fd,
                device_name,
                timelines: HashMap::new(),
                sync_file_import_ok,
                opaque_fd_timeline_ok,
            })
        }
    }

    /// DRM modifiers for `fmt` that we can import from a DMA-BUF and use as a
    /// transfer source + sampled image at `min_extent`.
    pub fn importable_modifiers(&self, fmt: vk::Format, min_extent: (u32, u32)) -> Vec<ModifierInfo> {
        let usage = vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::SAMPLED;
        let mut out = Vec::new();
        unsafe {
            // Two-call idiom for VkDrmFormatModifierPropertiesListEXT.
            let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
            let mut props2 = vk::FormatProperties2::default().push_next(&mut list);
            self.instance.get_physical_device_format_properties2(self.pdev, fmt, &mut props2);
            let n = list.drm_format_modifier_count as usize;
            let mut mods = vec![vk::DrmFormatModifierPropertiesEXT::default(); n];
            let mut list = vk::DrmFormatModifierPropertiesListEXT::default()
                .drm_format_modifier_properties(&mut mods);
            let mut props2 = vk::FormatProperties2::default().push_next(&mut list);
            self.instance.get_physical_device_format_properties2(self.pdev, fmt, &mut props2);

            for m in mods {
                let need = vk::FormatFeatureFlags::TRANSFER_SRC | vk::FormatFeatureFlags::SAMPLED_IMAGE;
                if !m.drm_format_modifier_tiling_features.contains(need) {
                    continue;
                }
                let mut drm_info = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
                    .drm_format_modifier(m.drm_format_modifier)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE);
                let mut ext_info = vk::PhysicalDeviceExternalImageFormatInfo::default()
                    .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
                let info = vk::PhysicalDeviceImageFormatInfo2::default()
                    .format(fmt)
                    .ty(vk::ImageType::TYPE_2D)
                    .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                    .usage(usage)
                    .push_next(&mut drm_info)
                    .push_next(&mut ext_info);
                let mut ext_props = vk::ExternalImageFormatProperties::default();
                let mut props = vk::ImageFormatProperties2::default().push_next(&mut ext_props);
                if self
                    .instance
                    .get_physical_device_image_format_properties2(self.pdev, &info, &mut props)
                    .is_err()
                {
                    continue;
                }
                let ext = props.image_format_properties.max_extent;
                let importable = ext_props
                    .external_memory_properties
                    .external_memory_features
                    .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE);
                if importable && ext.width >= min_extent.0 && ext.height >= min_extent.1 {
                    out.push(ModifierInfo {
                        modifier: m.drm_format_modifier,
                        plane_count: m.drm_format_modifier_plane_count,
                    });
                }
            }
        }
        out
    }

    fn memory_type(&self, bits: u32, want: vk::MemoryPropertyFlags) -> Option<u32> {
        (0..self.mem_props.memory_type_count).find(|&i| {
            bits & (1 << i) != 0
                && self.mem_props.memory_types[i as usize].property_flags.contains(want)
        })
    }

    /// Import a (possibly multi-plane) DMA-BUF as a VkImage. No pixel copies:
    /// the image aliases the compositor's buffer object.
    pub fn import_dmabuf(
        &self,
        fmt: vk::Format,
        width: u32,
        height: u32,
        modifier: u64,
        planes: &[DmaBufPlane],
    ) -> Result<ImportedImage> {
        if planes.is_empty() {
            bail!("dmabuf without planes");
        }
        // Planes that live in different buffer objects need DISJOINT + per-plane binds.
        // PipeWire hands one fd per plane; they are usually dups of the same BO.
        let ino0 = inode(planes[0].fd)?;
        let disjoint = planes.iter().skip(1).any(|p| inode(p.fd).ok() != Some(ino0));

        let layouts: Vec<vk::SubresourceLayout> = planes
            .iter()
            .map(|p| vk::SubresourceLayout {
                offset: p.offset as u64,
                row_pitch: p.stride as u64,
                size: 0, // must be 0 for explicit modifier import
                array_pitch: 0,
                depth_pitch: 0,
            })
            .collect();

        unsafe {
            let mut drm = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
                .drm_format_modifier(modifier)
                .plane_layouts(&layouts);
            let mut ext = vk::ExternalMemoryImageCreateInfo::default()
                .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let ci = vk::ImageCreateInfo::default()
                .flags(if disjoint { vk::ImageCreateFlags::DISJOINT } else { vk::ImageCreateFlags::empty() })
                .image_type(vk::ImageType::TYPE_2D)
                .format(fmt)
                .extent(vk::Extent3D { width, height, depth: 1 })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                .usage(vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::SAMPLED)
                .sharing_mode(vk::SharingMode::EXCLUSIVE)
                .initial_layout(vk::ImageLayout::UNDEFINED)
                .push_next(&mut drm)
                .push_next(&mut ext);
            let image = self.device.create_image(&ci, None).context("vkCreateImage (dmabuf)")?;

            let mut img = ImportedImage { image, memories: Vec::new(), width, height, disjoint };
            let bind_count = if disjoint { planes.len() } else { 1 };
            let plane_aspects = [
                vk::ImageAspectFlags::MEMORY_PLANE_0_EXT,
                vk::ImageAspectFlags::MEMORY_PLANE_1_EXT,
                vk::ImageAspectFlags::MEMORY_PLANE_2_EXT,
                vk::ImageAspectFlags::MEMORY_PLANE_3_EXT,
            ];
            let mut plane_binds: Vec<vk::BindImagePlaneMemoryInfo> = Vec::new();
            for i in 0..bind_count {
                match self.import_plane_memory(image, planes[i].fd, disjoint.then(|| plane_aspects[i])) {
                    Ok(mem) => img.memories.push(mem),
                    Err(e) => {
                        self.destroy_image(img);
                        return Err(e);
                    }
                }
                plane_binds.push(vk::BindImagePlaneMemoryInfo::default().plane_aspect(plane_aspects[i]));
            }
            let mut binds: Vec<vk::BindImageMemoryInfo> = img
                .memories
                .iter()
                .map(|&m| vk::BindImageMemoryInfo::default().image(image).memory(m))
                .collect();
            if disjoint {
                for (b, p) in binds.iter_mut().zip(plane_binds.iter_mut()) {
                    *b = b.push_next(p);
                }
            }
            if let Err(e) = self.device.bind_image_memory2(&binds) {
                self.destroy_image(img);
                return Err(e).context("vkBindImageMemory2");
            }
            Ok(img)
        }
    }

    unsafe fn import_plane_memory(
        &self,
        image: vk::Image,
        fd: RawFd,
        plane: Option<vk::ImageAspectFlags>,
    ) -> Result<vk::DeviceMemory> {
        unsafe {
            let mut fd_props = vk::MemoryFdPropertiesKHR::default();
            self.ext_mem_fd.get_memory_fd_properties(
                vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                fd,
                &mut fd_props,
            )?;
            let mut plane_info = vk::ImagePlaneMemoryRequirementsInfo::default();
            let mut req_info = vk::ImageMemoryRequirementsInfo2::default().image(image);
            if let Some(aspect) = plane {
                plane_info = plane_info.plane_aspect(aspect);
                req_info = req_info.push_next(&mut plane_info);
            }
            let mut reqs = vk::MemoryRequirements2::default();
            self.device.get_image_memory_requirements2(&req_info, &mut reqs);
            let reqs = reqs.memory_requirements;
            let type_idx = self
                .memory_type(reqs.memory_type_bits & fd_props.memory_type_bits, vk::MemoryPropertyFlags::empty())
                .ok_or_else(|| anyhow!("no memory type for dmabuf"))?;

            // Vulkan takes ownership of the fd on success -> hand it a dup.
            let dup = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0);
            if dup < 0 {
                bail!("dup failed: {}", std::io::Error::last_os_error());
            }
            let mut import = vk::ImportMemoryFdInfoKHR::default()
                .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
                .fd(dup);
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
            let mut ai = vk::MemoryAllocateInfo::default()
                .allocation_size(reqs.size)
                .memory_type_index(type_idx)
                .push_next(&mut import);
            if plane.is_none() {
                ai = ai.push_next(&mut dedicated);
            }
            match self.device.allocate_memory(&ai, None) {
                Ok(m) => Ok(m),
                Err(e) => {
                    libc::close(dup);
                    Err(e).context("vkAllocateMemory (import dmabuf)")
                }
            }
        }
    }

    pub fn destroy_image(&self, img: ImportedImage) {
        unsafe {
            self.device.destroy_image(img.image, None);
            for m in img.memories {
                self.device.free_memory(m, None);
            }
        }
    }

    /// Timeline semaphore aliasing a DRM syncobj (RADV/ANV: OPAQUE_FD == syncobj fd).
    fn timeline_for(&mut self, fd: RawFd) -> Result<vk::Semaphore> {
        if let Some(&s) = self.timelines.get(&fd) {
            return Ok(s);
        }
        unsafe {
            let mut tci = vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
            let sem = self
                .device
                .create_semaphore(&vk::SemaphoreCreateInfo::default().push_next(&mut tci), None)?;
            let dup = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0);
            self.ext_sem_fd.import_semaphore_fd(
                &vk::ImportSemaphoreFdInfoKHR::default()
                    .semaphore(sem)
                    .handle_type(vk::ExternalSemaphoreHandleTypeFlags::OPAQUE_FD)
                    .fd(dup),
            )?;
            self.timelines.insert(fd, sem);
            Ok(sem)
        }
    }

    pub fn forget_timeline(&mut self, fd: RawFd) {
        if let Some(s) = self.timelines.remove(&fd) {
            unsafe { self.device.destroy_semaphore(s, None) };
        }
    }

    /// Per-frame consumption of an imported frame: wait for the producer
    /// (implicit or explicit sync), acquire ownership from the foreign queue,
    /// optionally copy into `readback`, release ownership, signal release.
    /// Returns (time spent getting the sync primitive, GPU submit->fence time).
    pub fn consume(
        &mut self,
        img: &ImportedImage,
        sync: FrameSync,
        readback: Option<&Readback>,
    ) -> Result<(Duration, Duration)> {
        let t0 = Instant::now();
        let mut wait_sems = Vec::new();
        let mut wait_vals = Vec::new();
        let mut sig_sems = Vec::new();
        let mut sig_vals = Vec::new();
        let mut temp_sem = None;
        match sync {
            FrameSync::Implicit { dmabuf_fd } => {
                if self.sync_file_import_ok {
                    let sync_file = export_sync_file(dmabuf_fd)?;
                    unsafe {
                        let sem = self.device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?;
                        // Import consumes the fd (TEMPORARY payload, binary semaphore).
                        let raw = sync_file.as_raw_fd();
                        std::mem::forget(sync_file);
                        self.ext_sem_fd.import_semaphore_fd(
                            &vk::ImportSemaphoreFdInfoKHR::default()
                                .semaphore(sem)
                                .flags(vk::SemaphoreImportFlags::TEMPORARY)
                                .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD)
                                .fd(raw),
                        )?;
                        wait_sems.push(sem);
                        wait_vals.push(0);
                        temp_sem = Some(sem);
                    }
                }
            }
            FrameSync::Explicit { acquire_fd, acquire_point, release_fd, release_point } => {
                wait_sems.push(self.timeline_for(acquire_fd)?);
                wait_vals.push(acquire_point);
                sig_sems.push(self.timeline_for(release_fd)?);
                sig_vals.push(release_point);
            }
            FrameSync::None(_) => {}
        }
        let sync_cost = t0.elapsed();

        let t1 = Instant::now();
        unsafe {
            let d = &self.device;
            d.reset_command_buffer(self.cmd, vk::CommandBufferResetFlags::empty())?;
            d.begin_command_buffer(
                self.cmd,
                &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            let range = vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            };
            // Acquire from FOREIGN. oldLayout GENERAL (not UNDEFINED!) keeps the
            // contents and the compression metadata (DCC) intact.
            let acquire = vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::NONE)
                .dst_stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER)
                .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
                .dst_queue_family_index(self.queue_family)
                .image(img.image)
                .subresource_range(range);
            d.cmd_pipeline_barrier2(self.cmd, &vk::DependencyInfo::default().image_memory_barriers(&[acquire]));
            if let Some(rb) = readback {
                let region = vk::BufferImageCopy {
                    buffer_offset: 0,
                    buffer_row_length: 0,
                    buffer_image_height: 0,
                    image_subresource: vk::ImageSubresourceLayers {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        mip_level: 0,
                        base_array_layer: 0,
                        layer_count: 1,
                    },
                    image_offset: vk::Offset3D::default(),
                    image_extent: vk::Extent3D { width: img.width, height: img.height, depth: 1 },
                };
                d.cmd_copy_image_to_buffer(
                    self.cmd,
                    img.image,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    rb.buffer,
                    &[region],
                );
                let to_host = vk::BufferMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER)
                    .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::HOST)
                    .dst_access_mask(vk::AccessFlags2::HOST_READ)
                    .buffer(rb.buffer)
                    .size(vk::WHOLE_SIZE);
                d.cmd_pipeline_barrier2(self.cmd, &vk::DependencyInfo::default().buffer_memory_barriers(&[to_host]));
            }
            // Release back to FOREIGN in GENERAL so the compositor can render again.
            let release = vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER)
                .src_access_mask(vk::AccessFlags2::empty())
                .dst_stage_mask(vk::PipelineStageFlags2::NONE)
                .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(self.queue_family)
                .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
                .image(img.image)
                .subresource_range(range);
            d.cmd_pipeline_barrier2(self.cmd, &vk::DependencyInfo::default().image_memory_barriers(&[release]));
            d.end_command_buffer(self.cmd)?;

            let waits: Vec<vk::SemaphoreSubmitInfo> = wait_sems
                .iter()
                .zip(&wait_vals)
                .map(|(&s, &v)| {
                    vk::SemaphoreSubmitInfo::default()
                        .semaphore(s)
                        .value(v)
                        .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                })
                .collect();
            let signals: Vec<vk::SemaphoreSubmitInfo> = sig_sems
                .iter()
                .zip(&sig_vals)
                .map(|(&s, &v)| {
                    vk::SemaphoreSubmitInfo::default()
                        .semaphore(s)
                        .value(v)
                        .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                })
                .collect();
            let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(self.cmd)];
            let submit = vk::SubmitInfo2::default()
                .wait_semaphore_infos(&waits)
                .command_buffer_infos(&cmds)
                .signal_semaphore_infos(&signals);
            d.queue_submit2(self.queue, &[submit], self.fence)?;
            d.wait_for_fences(&[self.fence], true, 1_000_000_000)?;
            d.reset_fences(&[self.fence])?;
            if let Some(s) = temp_sem {
                d.destroy_semaphore(s, None);
            }
        }
        Ok((sync_cost, t1.elapsed()))
    }

    pub fn create_readback(&self, width: u32, height: u32) -> Result<Readback> {
        unsafe {
            let size = width as u64 * height as u64 * 4;
            let buffer = self.device.create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(size)
                    .usage(vk::BufferUsageFlags::TRANSFER_DST),
                None,
            )?;
            let reqs = self.device.get_buffer_memory_requirements(buffer);
            let host = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let idx = self
                .memory_type(reqs.memory_type_bits, host | vk::MemoryPropertyFlags::HOST_CACHED)
                .or_else(|| self.memory_type(reqs.memory_type_bits, host))
                .ok_or_else(|| anyhow!("no host-visible memory"))?;
            let memory = self.device.allocate_memory(
                &vk::MemoryAllocateInfo::default().allocation_size(reqs.size).memory_type_index(idx),
                None,
            )?;
            self.device.bind_buffer_memory(buffer, memory, 0)?;
            Ok(Readback { buffer, memory, size })
        }
    }

    pub fn read_back(&self, rb: &Readback) -> Result<Vec<u8>> {
        unsafe {
            let p = self.device.map_memory(rb.memory, 0, rb.size, vk::MemoryMapFlags::empty())?;
            let v = std::slice::from_raw_parts(p as *const u8, rb.size as usize).to_vec();
            self.device.unmap_memory(rb.memory);
            Ok(v)
        }
    }

    pub fn destroy_readback(&self, rb: Readback) {
        unsafe {
            self.device.destroy_buffer(rb.buffer, None);
            self.device.free_memory(rb.memory, None);
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            for (_, s) in self.timelines.drain() {
                self.device.destroy_semaphore(s, None);
            }
            self.device.destroy_fence(self.fence, None);
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

pub struct Readback {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    size: u64,
}

fn inode(fd: RawFd) -> Result<u64> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        bail!("fstat: {}", std::io::Error::last_os_error());
    }
    Ok(st.st_ino)
}

/// `DMA_BUF_IOCTL_EXPORT_SYNC_FILE` (Linux 6.0+): a sync_file that signals when
/// all pending *writes* to the dmabuf are done (what a reader must wait for).
fn export_sync_file(dmabuf: RawFd) -> Result<OwnedFd> {
    #[repr(C)]
    struct DmaBufExportSyncFile {
        flags: u32,
        fd: i32,
    }
    const DMA_BUF_SYNC_READ: u32 = 1 << 0;
    // _IOWR('b', 2, struct dma_buf_export_sync_file)
    const DMA_BUF_IOCTL_EXPORT_SYNC_FILE: libc::c_ulong = 0xC008_6202;
    let mut arg = DmaBufExportSyncFile { flags: DMA_BUF_SYNC_READ, fd: -1 };
    let r = unsafe { libc::ioctl(dmabuf, DMA_BUF_IOCTL_EXPORT_SYNC_FILE, &mut arg) };
    if r != 0 {
        bail!("DMA_BUF_IOCTL_EXPORT_SYNC_FILE: {}", std::io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(arg.fd) })
}

/// Human-readable AMD/Linear modifier name (fourcc_mod_code vendor in top byte).
pub fn modifier_name(m: u64) -> String {
    match m {
        0 => "LINEAR".into(),
        0x00ff_ffff_ffff_ffff => "INVALID".into(),
        _ if m >> 56 == 0x02 => {
            // AMD_FMT_MOD (drm_fourcc.h): TILE_VERSION bits 0..7, TILE 8..12, DCC 13, ...
            let tile_ver = m & 0xff;
            let tile = (m >> 8) & 0x1f;
            let dcc = (m >> 13) & 1;
            let dcc_retile = (m >> 14) & 1;
            let dcc_pipe_align = (m >> 15) & 1;
            format!(
                "AMD(tile_ver={tile_ver} tile={tile} dcc={dcc} retile={dcc_retile} pipe_align={dcc_pipe_align} raw=0x{m:016x})"
            )
        }
        _ => format!("0x{m:016x}"),
    }
}
