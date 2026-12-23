//! The Vulkan device. Normally created *through the OpenXR runtime*
//! (XR_KHR_vulkan_enable2: xrCreateVulkanInstanceKHR / xrCreateVulkanDeviceKHR), so the runtime
//! can append the instance/device extensions it needs; `standalone()` creates one directly for
//! headless mode and tests.
//!
//! What we ask for: Vulkan 1.3 with dynamicRendering + synchronization2, 1.1 multiview,
//! samplerAnisotropy (underworld-env), timeline semaphores, plus the DMA-BUF import extensions so the
//! *same* device renders for OpenXR and imports the PipeWire stream.
//!
//! The Khronos validation layer is enabled when installed (`UNDERWORLD_NO_VALIDATION=1` turns it
//! off); its messages are logged and counted.

use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, bail};
use ash::vk::{self, Handle};

/// Number of validation messages with ERROR severity seen so far.
pub static VALIDATION_ERRORS: AtomicUsize = AtomicUsize::new(0);
/// Number of validation messages with WARNING severity seen so far.
pub static VALIDATION_WARNINGS: AtomicUsize = AtomicUsize::new(0);

const VALIDATION_LAYER: &CStr = c"VK_LAYER_KHRONOS_validation";

/// Device extensions needed for the zero-copy dmabuf import (see dmabuf.rs). Some of them are
/// also added by the runtime; Vulkan forbids duplicates in ppEnabledExtensionNames, so the
/// runtime's xrCreateVulkanDeviceKHR is expected to merge; we test that empirically.
pub const DMABUF_DEVICE_EXTENSIONS: [&CStr; 6] = [
    ash::khr::external_memory_fd::NAME,
    ash::ext::external_memory_dma_buf::NAME,
    ash::ext::image_drm_format_modifier::NAME,
    ash::ext::queue_family_foreign::NAME,
    ash::khr::external_semaphore_fd::NAME,
    ash::khr::image_format_list::NAME,
];

pub type PhysicalPick<'a> = &'a dyn Fn(vk::Instance) -> Option<vk::PhysicalDevice>;
pub type DeviceExtensions<'a> = &'a dyn Fn(vk::PhysicalDevice) -> Result<Vec<CString>>;

#[derive(Default)]
pub struct DeviceReq<'a> {
    pub extra_instance_exts: Vec<CString>,
    pub pick: Option<PhysicalPick<'a>>,
    pub extra_device_exts: Option<DeviceExtensions<'a>>,
}

fn extension_ptrs(mut names: Vec<&CStr>) -> Vec<*const c_char> {
    names.sort_unstable();
    names.dedup();
    names.into_iter().map(CStr::as_ptr).collect()
}

pub struct VkContext {
    /// Keeps the Vulkan loader library loaded for the lifetime of the context.
    #[allow(dead_code)]
    pub entry: ash::Entry,
    pub instance: ash::Instance,
    pub physical_device: vk::PhysicalDevice,
    pub device: ash::Device,
    pub queue_family: u32,
    pub queue: vk::Queue,
    pub memory_props: vk::PhysicalDeviceMemoryProperties,
    /// Nanoseconds per timestamp tick.
    pub timestamp_period: f32,
    pub timeline_ok: bool,
    /// The dmabuf import extensions are enabled.
    pub dmabuf_ok: bool,
    debug: Option<(ash::ext::debug_utils::Instance, vk::DebugUtilsMessengerEXT)>,
}

impl VkContext {
    pub fn new(xr: &openxr::Instance, system: openxr::SystemId) -> Result<Self> {
        // The runtime tells us the Vulkan version range it can work with. Must be called
        // before xrCreateVulkanInstanceKHR (spec requirement).
        let reqs = xr.graphics_requirements::<openxr::Vulkan>(system)?;
        log::info!(
            "XR Vulkan requirements: min {} max {}",
            reqs.min_api_version_supported,
            reqs.max_api_version_supported
        );
        let target = openxr::Version::new(1, 3, 0);
        if reqs.min_api_version_supported > target {
            bail!("runtime requires Vulkan > 1.3");
        }

        let entry = unsafe { ash::Entry::load()? };

        // --- instance -------------------------------------------------------------------
        let available_layers = unsafe { entry.enumerate_instance_layer_properties()? };
        let want_validation = std::env::var_os("UNDERWORLD_NO_VALIDATION").is_none()
            && available_layers
                .iter()
                .any(|l| l.layer_name_as_c_str() == Ok(VALIDATION_LAYER));
        if want_validation {
            log::info!("enabling {VALIDATION_LAYER:?}");
        } else {
            log::warn!("Vulkan validation layer not enabled (not installed or disabled)");
        }
        let layers: Vec<*const c_char> = if want_validation {
            vec![VALIDATION_LAYER.as_ptr()]
        } else {
            vec![]
        };
        let instance_exts: Vec<*const c_char> = if want_validation {
            vec![ash::ext::debug_utils::NAME.as_ptr()]
        } else {
            vec![]
        };

        let app_info = vk::ApplicationInfo::default()
            .application_name(c"underworld-host")
            .api_version(vk::make_api_version(0, 1, 3, 0));
        let instance_ci = vk::InstanceCreateInfo::default()
            .application_info(&app_info)
            .enabled_layer_names(&layers)
            .enabled_extension_names(&instance_exts);

        let gipa = entry.static_fn().get_instance_proc_addr;
        // openxr-sys and ash declare the same C function pointer type with different Rust types.
        let gipa_xr: openxr::sys::platform::VkGetInstanceProcAddr =
            unsafe { std::mem::transmute(gipa) };

        let raw_instance = unsafe {
            xr.create_vulkan_instance(
                system,
                gipa_xr,
                &instance_ci as *const _ as *const c_void,
            )?
            .map_err(|r| anyhow::anyhow!("xrCreateVulkanInstanceKHR: VkResult {r}"))?
        };
        let instance = unsafe {
            ash::Instance::load(
                entry.static_fn(),
                vk::Instance::from_raw(raw_instance as u64),
            )
        };

        let debug = if want_validation {
            let du = ash::ext::debug_utils::Instance::new(&entry, &instance);
            let ci = vk::DebugUtilsMessengerCreateInfoEXT::default()
                .message_severity(
                    vk::DebugUtilsMessageSeverityFlagsEXT::WARNING
                        | vk::DebugUtilsMessageSeverityFlagsEXT::ERROR,
                )
                .message_type(
                    vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
                        | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE
                        | vk::DebugUtilsMessageTypeFlagsEXT::GENERAL,
                )
                .pfn_user_callback(Some(debug_callback));
            let m = unsafe { du.create_debug_utils_messenger(&ci, None)? };
            Some((du, m))
        } else {
            None
        };

        // --- physical device: the runtime picks it (must match the HMD's GPU) -----------
        let pd_raw = unsafe { xr.vulkan_graphics_device(system, raw_instance)? };
        let physical_device = vk::PhysicalDevice::from_raw(pd_raw as u64);
        let props = unsafe { instance.get_physical_device_properties(physical_device) };
        let name = props
            .device_name_as_c_str()
            .unwrap_or(c"?")
            .to_string_lossy()
            .into_owned();
        log::info!(
            "GPU: {name}, Vulkan {}.{}.{}",
            vk::api_version_major(props.api_version),
            vk::api_version_minor(props.api_version),
            vk::api_version_patch(props.api_version)
        );
        if props.api_version < vk::make_api_version(0, 1, 3, 0) {
            bail!("GPU does not support Vulkan 1.3");
        }

        // --- check features -------------------------------------------------------------
        let mut f11 = vk::PhysicalDeviceVulkan11Features::default();
        let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
        let mut f2 = vk::PhysicalDeviceFeatures2::default()
            .push_next(&mut f11)
            .push_next(&mut f13);
        unsafe { instance.get_physical_device_features2(physical_device, &mut f2) };
        // underworld-env: anisotropic filtering of the floor grid.
        if f2.features.sampler_anisotropy == 0 {
            bail!("missing samplerAnisotropy (needed by underworld-env)");
        }
        if f11.multiview == 0 || f13.dynamic_rendering == 0 || f13.synchronization2 == 0 {
            bail!("missing multiview / dynamicRendering / synchronization2");
        }
        let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut f2b = vk::PhysicalDeviceFeatures2::default().push_next(&mut f12);
        unsafe { instance.get_physical_device_features2(physical_device, &mut f2b) };
        let timeline_ok = f12.timeline_semaphore != 0;

        // --- dmabuf import extensions: check the runtime's device supports them -----------
        let dev_exts = unsafe { instance.enumerate_device_extension_properties(physical_device)? };
        let has = |n: &CStr| dev_exts.iter().any(|e| e.extension_name_as_c_str() == Ok(n));
        let missing: Vec<_> = DMABUF_DEVICE_EXTENSIONS.iter().filter(|n| !has(n)).collect();
        if !missing.is_empty() {
            bail!("the runtime's GPU lacks dmabuf import extensions: {missing:?}");
        }
        log::info!(
            "dmabuf import extensions supported on the runtime's device: {:?}; timelineSemaphore={timeline_ok}",
            DMABUF_DEVICE_EXTENSIONS
        );
        let dev_ext_ptrs: Vec<*const c_char> =
            DMABUF_DEVICE_EXTENSIONS.iter().map(|n| n.as_ptr()).collect();

        let mut mv_props = vk::PhysicalDeviceMultiviewProperties::default();
        let mut p2 = vk::PhysicalDeviceProperties2::default().push_next(&mut mv_props);
        unsafe { instance.get_physical_device_properties2(physical_device, &mut p2) };
        log::info!(
            "multiview: maxMultiviewViewCount={} maxMultiviewInstanceIndex={}",
            mv_props.max_multiview_view_count,
            mv_props.max_multiview_instance_index
        );

        // --- queue ----------------------------------------------------------------------
        let qf_props =
            unsafe { instance.get_physical_device_queue_family_properties(physical_device) };
        let queue_family = qf_props
            .iter()
            .position(|q| {
                q.queue_flags.contains(vk::QueueFlags::GRAPHICS) && q.timestamp_valid_bits > 0
            })
            .context("no graphics queue with timestamps")? as u32;

        // --- device ---------------------------------------------------------------------
        let prio = [1.0f32];
        let queue_ci = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family)
            .queue_priorities(&prio)];
        let mut en11 = vk::PhysicalDeviceVulkan11Features::default().multiview(true);
        let mut en12 = vk::PhysicalDeviceVulkan12Features::default().timeline_semaphore(timeline_ok);
        let mut en13 = vk::PhysicalDeviceVulkan13Features::default()
            .dynamic_rendering(true)
            .synchronization2(true);
        let mut en10 = vk::PhysicalDeviceFeatures2::default()
            .features(vk::PhysicalDeviceFeatures::default().sampler_anisotropy(true));
        let device_ci = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queue_ci)
            .enabled_extension_names(&dev_ext_ptrs)
            .push_next(&mut en10)
            .push_next(&mut en11)
            .push_next(&mut en12)
            .push_next(&mut en13);

        let raw_device = unsafe {
            xr.create_vulkan_device(
                system,
                gipa_xr,
                pd_raw,
                &device_ci as *const _ as *const c_void,
            )?
            .map_err(|r| anyhow::anyhow!("xrCreateVulkanDeviceKHR: VkResult {r}"))?
        };
        let device =
            unsafe { ash::Device::load(instance.fp_v1_0(), vk::Device::from_raw(raw_device as u64)) };
        let queue = unsafe { device.get_device_queue(queue_family, 0) };
        let memory_props =
            unsafe { instance.get_physical_device_memory_properties(physical_device) };

        Ok(Self {
            entry,
            instance,
            physical_device,
            device,
            queue_family,
            queue,
            memory_props,
            timestamp_period: props.limits.timestamp_period,
            timeline_ok,
            dmabuf_ok: true,
            debug,
        })
    }

    /// A Vulkan 1.3 device created directly (no OpenXR runtime involved), for headless mode.
    /// Picks the first discrete GPU (else the first GPU); enables the dmabuf import extensions
    /// when present.
    pub fn standalone() -> Result<Self> {
        Self::custom(DeviceReq::default())
    }

    pub fn custom(req: DeviceReq<'_>) -> Result<Self> {
        let entry = unsafe { ash::Entry::load()? };
        let app_info = vk::ApplicationInfo::default()
            .application_name(c"underworld-host-headless")
            .api_version(vk::make_api_version(0, 1, 3, 0));
        let available_layers = unsafe { entry.enumerate_instance_layer_properties()? };
        let validation = std::env::var_os("UNDERWORLD_NO_VALIDATION").is_none()
            && available_layers.iter().any(|l| l.layer_name_as_c_str() == Ok(VALIDATION_LAYER));
        let layers: Vec<*const c_char> = if validation { vec![VALIDATION_LAYER.as_ptr()] } else { vec![] };
        let mut names: Vec<_> = req.extra_instance_exts.iter().map(CString::as_c_str).collect();
        if validation { names.push(ash::ext::debug_utils::NAME); }
        let inst_exts = extension_ptrs(names);
        let instance = unsafe {
            entry.create_instance(
                &vk::InstanceCreateInfo::default().application_info(&app_info).enabled_layer_names(&layers).enabled_extension_names(&inst_exts),
                None,
            )?
        };
        let debug = if validation {
            log::info!("enabling {VALIDATION_LAYER:?}");
            let du = ash::ext::debug_utils::Instance::new(&entry, &instance);
            let ci = vk::DebugUtilsMessengerCreateInfoEXT::default()
                .message_severity(vk::DebugUtilsMessageSeverityFlagsEXT::WARNING | vk::DebugUtilsMessageSeverityFlagsEXT::ERROR)
                .message_type(vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION | vk::DebugUtilsMessageTypeFlagsEXT::GENERAL)
                .pfn_user_callback(Some(debug_callback));
            let m = unsafe { du.create_debug_utils_messenger(&ci, None)? };
            Some((du, m))
        } else {
            log::warn!("Vulkan validation layer not enabled (not installed or disabled): the validation count below means nothing");
            None
        };
        let pds = unsafe { instance.enumerate_physical_devices()? };
        let requested = req.pick.and_then(|pick| pick(instance.handle()));
        let physical_device = *pds.iter().find(|&&p| Some(p) == requested).or_else(|| pds
            .iter()
            .find(|&&p| unsafe { instance.get_physical_device_properties(p) }.device_type == vk::PhysicalDeviceType::DISCRETE_GPU))
            .or(pds.first())
            .context("no Vulkan GPU")?;
        if requested.is_some_and(|p| p != physical_device) { bail!("runtime requested an unknown Vulkan GPU"); }
        let props = unsafe { instance.get_physical_device_properties(physical_device) };
        log::info!("standalone GPU: {}", props.device_name_as_c_str().unwrap_or(c"?").to_string_lossy());
        let qf_props = unsafe { instance.get_physical_device_queue_family_properties(physical_device) };
        let queue_family = qf_props
            .iter()
            .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS) && q.timestamp_valid_bits > 0)
            .context("no graphics queue with timestamps")? as u32;
        let dev_exts = unsafe { instance.enumerate_device_extension_properties(physical_device)? };
        let has = |n: &CStr| dev_exts.iter().any(|e| e.extension_name_as_c_str() == Ok(n));
        let dmabuf = DMABUF_DEVICE_EXTENSIONS.iter().all(|n| has(n));
        let extra = req.extra_device_exts.map(|query| query(physical_device)).transpose()?.unwrap_or_default();
        let mut names: Vec<_> = extra.iter().map(CString::as_c_str).collect();
        if dmabuf { names.extend(DMABUF_DEVICE_EXTENSIONS); }
        let ext_ptrs = extension_ptrs(names);
        let prio = [1.0f32];
        let queue_ci = [vk::DeviceQueueCreateInfo::default().queue_family_index(queue_family).queue_priorities(&prio)];
        let mut en11 = vk::PhysicalDeviceVulkan11Features::default().multiview(true);
        let mut en12 = vk::PhysicalDeviceVulkan12Features::default().timeline_semaphore(true);
        let mut supported = vk::PhysicalDeviceVulkan13Features::default();
        unsafe { instance.get_physical_device_features2(physical_device, &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut supported)) };
        let mut en13 = vk::PhysicalDeviceVulkan13Features::default().dynamic_rendering(true).synchronization2(true)
            .shader_demote_to_helper_invocation(supported.shader_demote_to_helper_invocation != 0);
        let mut en10 = vk::PhysicalDeviceFeatures2::default().features(vk::PhysicalDeviceFeatures::default().sampler_anisotropy(true));
        let device = unsafe {
            instance.create_device(
                physical_device,
                &vk::DeviceCreateInfo::default()
                    .queue_create_infos(&queue_ci)
                    .enabled_extension_names(&ext_ptrs)
                    .push_next(&mut en10)
                    .push_next(&mut en11)
                    .push_next(&mut en12)
                    .push_next(&mut en13),
                None,
            )?
        };
        let queue = unsafe { device.get_device_queue(queue_family, 0) };
        let memory_props = unsafe { instance.get_physical_device_memory_properties(physical_device) };
        if !dmabuf {
            log::warn!("standalone device lacks the dmabuf import extensions (capture unavailable)");
        }
        Ok(Self {
            entry,
            instance,
            physical_device,
            device,
            queue_family,
            queue,
            memory_props,
            timestamp_period: props.limits.timestamp_period,
            timeline_ok: true,
            dmabuf_ok: dmabuf,
            debug,
        })
    }

    pub fn find_memory_type(&self, bits: u32, flags: vk::MemoryPropertyFlags) -> Result<u32> {
        (0..self.memory_props.memory_type_count)
            .find(|&i| {
                bits & (1 << i) != 0
                    && self.memory_props.memory_types[i as usize]
                        .property_flags
                        .contains(flags)
            })
            .context("no suitable memory type")
    }

    /// Allocates a host-visible, coherent buffer and maps it persistently.
    pub fn host_buffer(
        &self,
        size: u64,
        usage: vk::BufferUsageFlags,
    ) -> Result<(vk::Buffer, vk::DeviceMemory, *mut u8)> {
        unsafe {
            let buf = self
                .device
                .create_buffer(&vk::BufferCreateInfo::default().size(size).usage(usage), None)?;
            let req = self.device.get_buffer_memory_requirements(buf);
            let mem_type = self.find_memory_type(
                req.memory_type_bits,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )?;
            let mem = self.device.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(req.size)
                    .memory_type_index(mem_type),
                None,
            )?;
            self.device.bind_buffer_memory(buf, mem, 0)?;
            let ptr = self
                .device
                .map_memory(mem, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())?
                as *mut u8;
            Ok((buf, mem, ptr))
        }
    }

    /// Destroys the device and instance. The OpenXR session must be destroyed first.
    pub unsafe fn destroy(&mut self) {
        unsafe {
            self.device.destroy_device(None);
            if let Some((du, m)) = self.debug.take() {
                du.destroy_debug_utils_messenger(m, None);
            }
            self.instance.destroy_instance(None);
        }
    }
}

unsafe extern "system" fn debug_callback(
    severity: vk::DebugUtilsMessageSeverityFlagsEXT,
    ty: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    _user: *mut c_void,
) -> vk::Bool32 {
    let msg = unsafe {
        data.as_ref()
            .and_then(|d| d.message_as_c_str())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    if severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR) {
        VALIDATION_ERRORS.fetch_add(1, Ordering::Relaxed);
        log::error!("[vk {ty:?}] {msg}");
    } else {
        VALIDATION_WARNINGS.fetch_add(1, Ordering::Relaxed);
        log::warn!("[vk {ty:?}] {msg}");
    }
    vk::FALSE
}

impl VkContext {
    pub fn env_context(&self) -> underworld_env::DeviceContext {
        underworld_env::DeviceContext {
            instance: self.instance.clone(),
            physical_device: self.physical_device,
            device: self.device.clone(),
            queue: self.queue,
            queue_family_index: self.queue_family,
        }
    }
}
