//! Instance, system and XR_EXTX_overlay session creation; raw acquire/release/end_frame
//! (ported from spikes/xr-dashboard xr_util.rs).

use std::ffi::c_void;
use std::ptr;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use ash::vk::{self, Handle};
use openxr as xr;
use openxr::sys;
use openxr::sys::Handle as _;

use super::info;
use crate::gfx::device::VkContext;

pub fn pick_format(available: &[u32], wanted: &[vk::Format]) -> Option<vk::Format> {
    wanted
        .iter()
        .copied()
        .find(|f| available.contains(&(f.as_raw() as u32)))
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
                application_name: "ember-host",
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
    vkc: &VkContext,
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

