//! Runtime capability dump: extension list, system properties, swapchain limits.

use std::ptr;

use anyhow::Result;
use openxr as xr;
use openxr::sys;

/// All instance extensions the runtime (plus implicit API layers) advertises, with spec version.
pub fn runtime_extensions(entry: &xr::Entry) -> Result<Vec<(String, u32)>> {
    unsafe {
        let f = entry.fp().enumerate_instance_extension_properties;
        let mut count = 0u32;
        xr_ok(f(ptr::null(), 0, &mut count, ptr::null_mut()))?;
        let mut props = vec![
            sys::ExtensionProperties {
                ty: sys::ExtensionProperties::TYPE,
                next: ptr::null_mut(),
                extension_name: [0; sys::MAX_EXTENSION_NAME_SIZE],
                extension_version: 0,
            };
            count as usize
        ];
        xr_ok(f(ptr::null(), count, &mut count, props.as_mut_ptr()))?;
        props.truncate(count as usize);
        let mut out: Vec<_> = props
            .iter()
            .map(|p| {
                let name = std::ffi::CStr::from_ptr(p.extension_name.as_ptr())
                    .to_string_lossy()
                    .into_owned();
                (name, p.extension_version)
            })
            .collect();
        out.sort();
        Ok(out)
    }
}

pub fn print_extensions(exts: &[(String, u32)]) {
    println!("== OpenXR runtime extensions ({}) ==", exts.len());
    for (name, ver) in exts {
        println!("  {name} v{ver}");
    }
    let has = |n: &str| exts.iter().any(|(e, _)| e == n);
    println!("== Extensions of interest ==");
    for n in [
        "XR_EXTX_overlay",
        "XR_KHR_vulkan_enable2",
        "XR_KHR_composition_layer_depth",
        "XR_KHR_composition_layer_cylinder",
        "XR_KHR_composition_layer_equirect2",
        "XR_FB_render_model",
        "XR_MSFT_controller_model",
        "XR_EXT_hand_tracking",
        "XR_FB_composition_layer_alpha_blend",
        "XR_FB_passthrough",
    ] {
        println!("  {n:40} {}", if has(n) { "YES" } else { "no" });
    }
    let mndx: Vec<_> = exts.iter().filter(|(e, _)| e.starts_with("XR_MNDX_")).collect();
    println!("  XR_MNDX_* : {}", if mndx.is_empty() { "none".into() } else {
        mndx.iter().map(|(e, v)| format!("{e} v{v}")).collect::<Vec<_>>().join(", ")
    });
}

pub fn print_system(instance: &xr::Instance, system: xr::SystemId) -> Result<()> {
    let ip = instance.properties()?;
    println!("== Runtime: {} {} ==", ip.runtime_name, ip.runtime_version);
    let p = instance.system_properties(system)?;
    println!("== System ==");
    println!("  name            : {}", p.system_name);
    println!("  vendor id       : {:#x}", p.vendor_id);
    println!("  maxLayerCount   : {}", p.graphics_properties.max_layer_count);
    println!(
        "  max swapchain   : {} x {}",
        p.graphics_properties.max_swapchain_image_width,
        p.graphics_properties.max_swapchain_image_height
    );
    println!(
        "  tracking        : orientation={} position={}",
        p.tracking_properties.orientation_tracking, p.tracking_properties.position_tracking
    );
    if instance.exts().ext_hand_tracking.is_some() {
        println!("  hand tracking   : {:?}", instance.supports_hand_tracking(system));
    }
    let views = instance.enumerate_view_configuration_views(
        system,
        xr::ViewConfigurationType::PRIMARY_STEREO,
    )?;
    for (i, v) in views.iter().enumerate() {
        println!(
            "  view {i}: recommended {}x{} (max {}x{}), samples rec {} max {}",
            v.recommended_image_rect_width,
            v.recommended_image_rect_height,
            v.max_image_rect_width,
            v.max_image_rect_height,
            v.recommended_swapchain_sample_count,
            v.max_swapchain_sample_count
        );
    }
    let blend = instance.enumerate_environment_blend_modes(
        system,
        xr::ViewConfigurationType::PRIMARY_STEREO,
    )?;
    println!("  blend modes     : {blend:?}");
    Ok(())
}

pub fn xr_ok(r: sys::Result) -> Result<sys::Result> {
    if r.into_raw() < 0 {
        anyhow::bail!("OpenXR call failed: {r:?}");
    }
    Ok(r)
}
