//! The library and all function tables belong to the frame thread.
use crate::gfx::device::{DeviceReq, VkContext};
use anyhow::{Context, Result, bail, ensure};
use ash::vk::{self, Handle};
use underworld_openvr_sys as vr;
use std::{
    ffi::{CStr, CString, c_char, c_void},
    path::PathBuf,
    ptr,
};

struct Library(*mut c_void);
impl Library {
    fn open() -> Result<Self> {
        let mut paths = Vec::new();
        if let Some(p) = std::env::var_os("UNDERWORLD_OPENVR_LIB") {
            paths.push(PathBuf::from(p));
        }
        paths.push("libopenvr_api.so".into());
        if let Some(d) =
            std::env::var_os("XDG_DATA_HOME").filter(|p| std::path::Path::new(p).is_absolute())
        {
            paths.push(
                PathBuf::from(d)
                    .join("Steam/steamapps/common/SteamVR/bin/linux64/libopenvr_api.so"),
            );
        }
        if let Some(home) =
            std::env::var_os("HOME").filter(|p| std::path::Path::new(p).is_absolute())
        {
            for d in [".local/share/Steam", ".steam/steam"] {
                paths.push(
                    PathBuf::from(&home)
                        .join(d)
                        .join("steamapps/common/SteamVR/bin/linux64/libopenvr_api.so"),
                );
            }
        }
        for path in paths {
            let path = CString::new(path.as_os_str().as_encoded_bytes())?;
            let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if !handle.is_null() {
                return Ok(Self(handle));
            }
        }
        bail!("cannot load libopenvr_api.so (set UNDERWORLD_OPENVR_LIB to its path)")
    }
    // SAFETY: T must match the export in Valve's openvr.h and stay within this library's lifetime.
    unsafe fn symbol<T: Copy>(&self, name: &CStr) -> Result<T> {
        let sym = unsafe { libc::dlsym(self.0, name.as_ptr()) };
        ensure!(!sym.is_null(), "missing OpenVR export {name:?}");
        Ok(unsafe { std::mem::transmute_copy(&sym) })
    }
}
impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            libc::dlclose(self.0);
        }
    }
}

type Interface = unsafe extern "C" fn(*const c_char, *mut vr::EVRInitError) -> *mut c_void;
type Describe = unsafe extern "C" fn(vr::EVRInitError) -> *const c_char;
struct Session {
    _library: Library,
    _token: u32,
    shutdown: unsafe extern "C" fn(),
}
impl Drop for Session {
    fn drop(&mut self) {
        unsafe { (self.shutdown)() }
    }
}

pub struct Api {
    pub system: vr::VR_IVRSystem_FnTable,
    pub overlay: vr::VR_IVROverlay_FnTable,
    pub input: vr::VR_IVRInput_FnTable,
    pub apps: vr::VR_IVRApplications_FnTable,
    compositor: Option<vr::VR_IVRCompositor_FnTable>,
    _session: Session,
}

fn description(describe: Describe, error: u32) -> String {
    let p = unsafe { describe(error) };
    if p.is_null() {
        return error.to_string();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

impl Api {
    pub fn init() -> Result<Self> {
        let lib = Library::open()?;
        // SAFETY: signatures from openvr.h. Every successful init is paired with Shutdown,
        // including errors while fetching tables. Each name selects exactly one table layout.
        unsafe {
            let path: unsafe extern "C" fn(*mut c_char, u32, *mut u32) -> bool =
                lib.symbol(c"VR_GetRuntimePath")?;
            let init: unsafe extern "C" fn(
                *mut vr::EVRInitError,
                vr::EVRApplicationType,
                *const c_char,
            ) -> u32 = lib.symbol(c"VR_InitInternal2")?;
            let shutdown = lib.symbol(c"VR_ShutdownInternal")?;
            let interface: Interface = lib.symbol(c"VR_GetGenericInterface")?;
            let valid: unsafe extern "C" fn(*const c_char) -> bool =
                lib.symbol(c"VR_IsInterfaceVersionValid")?;
            let describe: Describe = lib.symbol(c"VR_GetVRInitErrorAsEnglishDescription")?;
            let mut buf = [0u8; 4096];
            let mut needed = 0;
            if path(buf.as_mut_ptr().cast(), buf.len() as u32, &mut needed)
                && needed <= buf.len() as u32
            {
                let name = CStr::from_bytes_until_nul(&buf)?.to_string_lossy();
                log::info!("OpenVR runtime: {name}");
                if !name.to_ascii_lowercase().contains("steamvr") {
                    log::warn!("OpenVR runtime path may point to a translation layer");
                }
            } else {
                log::warn!("OpenVR runtime path unavailable");
            }
            ensure!(
                crate::runtime::select::vrserver_running(),
                "SteamVR is not running; start it first"
            );
            let mut err = 0;
            let token = init(
                &mut err,
                vr::EVRApplicationType_VRApplication_Overlay,
                ptr::null(),
            );
            ensure!(err == 0, "OpenVR init: {}", description(describe, err));
            let session = Session {
                _library: lib,
                _token: token,
                shutdown,
            };
            let table = |version: &CStr| -> Result<*mut c_void> {
                let name = version
                    .to_bytes_with_nul()
                    .strip_prefix(b"FnTable:")
                    .unwrap();
                ensure!(
                    valid(name.as_ptr().cast()),
                    "unsupported OpenVR interface {version:?}"
                );
                let mut error = 0;
                let p = interface(version.as_ptr(), &mut error);
                ensure!(
                    error == 0 && !p.is_null(),
                    "OpenVR {version:?}: {}",
                    description(describe, error)
                );
                Ok(p)
            };
            Ok(Self {
                system: *table(vr::IVRSystem_Version)?.cast(),
                overlay: *table(vr::IVROverlay_Version)?.cast(),
                input: *table(vr::IVRInput_Version)?.cast(),
                apps: *table(vr::IVRApplications_Version)?.cast(),
                compositor: match table(vr::IVRCompositor_Version) {
                    Ok(p) => Some(*p.cast()),
                    Err(e) => {
                        log::warn!("{e:#}, using standalone Vulkan extensions");
                        None
                    }
                },
                _session: session,
            })
        }
    }

    pub fn vulkan(&self) -> Result<VkContext> {
        let pick = |instance: vk::Instance| {
            let mut raw = 0;
            unsafe {
                self.system.GetOutputDevice.unwrap()(
                    &mut raw,
                    vr::ETextureType_TextureType_Vulkan,
                    instance.as_raw() as _,
                )
            };
            if raw == 0 {
                log::warn!("no OpenVR output GPU identified, using standalone selection");
                None
            } else {
                Some(vk::PhysicalDevice::from_raw(raw))
            }
        };
        let instance_exts = match &self.compositor {
            Some(c) => {
                extensions(|p, n| unsafe { c.GetVulkanInstanceExtensionsRequired.unwrap()(p, n) })?
            }
            None => vec![],
        };
        let device_exts = |pd: vk::PhysicalDevice| match &self.compositor {
            Some(c) => extensions(|p, n| unsafe {
                c.GetVulkanDeviceExtensionsRequired.unwrap()(pd.as_raw() as _, p, n)
            }),
            None => Ok(vec![]),
        };
        VkContext::custom(DeviceReq {
            extra_instance_exts: instance_exts,
            pick: Some(&pick),
            extra_device_exts: Some(&device_exts),
        })
    }
    pub fn property(&self, id: vr::ETrackedDeviceProperty, default: f32) -> f32 {
        let mut err = 0;
        let value = unsafe { self.system.GetFloatTrackedDeviceProperty.unwrap()(0, id, &mut err) };
        if err == 0 && value.is_finite() {
            value
        } else {
            default
        }
    }
    /// SteamVR's name for the kind of controller in this hand, as in its binding files.
    pub fn controller(&self, role: vr::ETrackedControllerRole) -> Option<String> {
        let (mut name, mut err) = ([0u8; 64], 0);
        unsafe {
            let device = self.system.GetTrackedDeviceIndexForControllerRole.unwrap()(role);
            if device == u32::MAX {
                return None;
            }
            let kind = vr::ETrackedDeviceProperty_Prop_ControllerType_String;
            self.system.GetStringTrackedDeviceProperty.unwrap()(device, kind, name.as_mut_ptr().cast(), name.len() as u32, &mut err);
        }
        let name = CStr::from_bytes_until_nul(&name).ok()?.to_str().ok()?;
        (err == 0 && !name.is_empty()).then(|| name.to_owned())
    }
}

fn extensions(query: impl Fn(*mut c_char, u32) -> u32) -> Result<Vec<CString>> {
    let n = query(ptr::null_mut(), 0);
    ensure!(
        n > 0 && n <= 65536,
        "invalid OpenVR Vulkan extension list size {n}"
    );
    let mut buf = vec![0u8; n as usize];
    ensure!(
        query(buf.as_mut_ptr().cast(), n) == n,
        "OpenVR Vulkan extension query failed"
    );
    CStr::from_bytes_until_nul(&buf)?
        .to_str()?
        .split_ascii_whitespace()
        .map(|s| CString::new(s).context("Vulkan extension name"))
        .collect()
}

use super::{
    overlays::{Change, Key, Texture},
    transfer::Transfers,
};

pub trait OverlayApi {
    fn create(&mut self, key: Key) -> Result<u64>;
    fn set(&mut self, handle: u64, change: Change) -> Result<()>;
    fn transition(&mut self, images: &[vk::Image]) -> Result<()>;
    fn texture(&mut self, handle: u64, texture: Texture) -> Result<()>;
    fn destroy(&mut self, handle: u64);
}
pub struct World<'a> {
    pub api: &'a Api,
    pub vk: &'a VkContext,
    pub transfers: &'a Transfers,
    pub copied: bool,
}
pub fn check(op: &str, error: vr::EVROverlayError) -> Result<()> {
    ensure!(error == 0, "OpenVR {op}: overlay error {error}");
    Ok(())
}
impl Api {
    pub fn destroy_overlay(&self, h: u64) {
        if let Err(e) = check("DestroyOverlay", unsafe {
            self.overlay.DestroyOverlay.unwrap()(h)
        }) {
            log::warn!("{e}");
        }
    }
}
impl OverlayApi for World<'_> {
    fn create(&mut self, key: Key) -> Result<u64> {
        let o = &self.api.overlay;
        let name = CString::new(key.name())?;
        let mut h = 0;
        unsafe {
            check(
                "CreateOverlay",
                o.CreateOverlay.unwrap()(
                    name.as_ptr().cast_mut(),
                    c"Underworld".as_ptr().cast_mut(),
                    &mut h,
                ),
            )?;
            let setup = (|| {
                check(
                    "SetOverlayInputMethod",
                    o.SetOverlayInputMethod.unwrap()(h, vr::VROverlayInputMethod_None),
                )?;
                for flag in [
                    vr::VROverlayFlags_IsPremultiplied,
                    vr::VROverlayFlags_HideLaserIntersection,
                    vr::VROverlayFlags_NoDashboardTab,
                ] {
                    check("SetOverlayFlag", o.SetOverlayFlag.unwrap()(h, flag, true))?;
                }
                check(
                    "SetOverlayTextureColorSpace",
                    o.SetOverlayTextureColorSpace.unwrap()(h, vr::EColorSpace_ColorSpace_Auto),
                )
            })();
            if setup.is_err() {
                self.destroy(h);
            }
            setup?;
        }
        Ok(h)
    }
    fn set(&mut self, h: u64, change: Change) -> Result<()> {
        let o = &self.api.overlay;
        let result = unsafe {
            match change {
                Change::Pose(mut m) => {
                    o.SetOverlayTransformAbsolute.unwrap()(h, super::STANDING, &mut m)
                }
                Change::Width(w) => o.SetOverlayWidthInMeters.unwrap()(h, w),
                Change::Curvature(c) => o.SetOverlayCurvature.unwrap()(h, c),
                Change::Bounds([u_min, v_min, u_max, v_max]) => o.SetOverlayTextureBounds.unwrap()(
                    h,
                    &mut vr::VRTextureBounds_t {
                        uMin: u_min,
                        vMin: v_min,
                        uMax: u_max,
                        vMax: v_max,
                    },
                ),
                Change::Aspect(a) => o.SetOverlayTexelAspect.unwrap()(h, a),
                Change::Order(n) => o.SetOverlaySortOrder.unwrap()(h, n),
                Change::Color(c) => o.SetOverlayColor.unwrap()(h, c.x, c.y, c.z),
                Change::Visible(true) => o.ShowOverlay.unwrap()(h),
                Change::Visible(false) => o.HideOverlay.unwrap()(h),
            }
        };
        ensure!(result == 0, "OpenVR overlay {h} {change:?}: error {result}");
        Ok(())
    }
    fn transition(&mut self, images: &[vk::Image]) -> Result<()> {
        self.transfers.panels(self.vk, images)
    }
    fn texture(&mut self, h: u64, t: Texture) -> Result<()> {
        let vk = self.vk;
        let mut data = vr::VRVulkanTextureData_t {
            m_nImage: t.image.as_raw(),
            m_pDevice: vk.device.handle().as_raw() as _,
            m_pPhysicalDevice: vk.physical_device.as_raw() as _,
            m_pInstance: vk.instance.handle().as_raw() as _,
            m_pQueue: vk.queue.as_raw() as _,
            m_nQueueFamilyIndex: vk.queue_family,
            m_nWidth: t.extent.width,
            m_nHeight: t.extent.height,
            m_nFormat: t.format.as_raw() as u32,
            m_nSampleCount: 1,
        };
        let mut texture = vr::Texture_t {
            handle: ptr::from_mut(&mut data).cast(),
            eType: vr::ETextureType_TextureType_Vulkan,
            eColorSpace: vr::EColorSpace_ColorSpace_Auto,
        };
        self.copied = true;
        check("SetOverlayTexture", unsafe {
            self.api.overlay.SetOverlayTexture.unwrap()(h, &mut texture)
        })
    }
    fn destroy(&mut self, h: u64) {
        self.api.destroy_overlay(h);
    }
}
