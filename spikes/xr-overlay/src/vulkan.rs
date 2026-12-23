//! Vulkan instance/device creation *through the OpenXR runtime*
//! (XR_KHR_vulkan_enable2: xrCreateVulkanInstanceKHR / xrCreateVulkanDeviceKHR).
//!
//! The runtime appends whatever instance/device extensions it needs (external memory,
//! timeline semaphores, ...), so the app only asks for what *it* needs:
//! Vulkan 1.3 with dynamicRendering + synchronization2 and 1.1 multiview.

use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, bail};
use ash::vk::{self, Handle};

/// Number of validation messages with ERROR severity seen so far.
pub static VALIDATION_ERRORS: AtomicUsize = AtomicUsize::new(0);
/// Number of validation messages with WARNING severity seen so far.
pub static VALIDATION_WARNINGS: AtomicUsize = AtomicUsize::new(0);

const VALIDATION_LAYER: &CStr = c"VK_LAYER_KHRONOS_validation";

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
        let want_validation = std::env::var_os("XR_OVERLAY_NO_VALIDATION").is_none()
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
            .application_name(c"underworld-xr-overlay-spike")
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
        if f11.multiview == 0 || f13.dynamic_rendering == 0 || f13.synchronization2 == 0 {
            bail!("missing multiview / dynamicRendering / synchronization2");
        }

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
        let mut en13 = vk::PhysicalDeviceVulkan13Features::default()
            .dynamic_rendering(true)
            .synchronization2(true);
        let device_ci = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queue_ci)
            .push_next(&mut en11)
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
