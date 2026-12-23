//! SteamVR world overlays. All OpenVR calls, including shutdown, stay on the frame thread.
mod api;
mod borders;
mod dashboard;
mod games;
mod input;
mod lasers;
mod manifest;
mod math;
mod overlays;
mod transfer;

use crate::{
    gfx::device::VkContext,
    input::actions::{HandState, InputEvent},
    runtime::{Caps, FrameInfo, RtEvent},
    xr::{layers::Layer, math::to_posef, swapchain::Factory},
};
use anyhow::{Result, bail};
use ash::vk;
use underworld_openvr_sys as vr;
use glam::{Quat, Vec3};
use openxr as xr;
use std::time::{Duration, Instant};

const STANDING: vr::ETrackingUniverseOrigin = vr::ETrackingUniverseOrigin_TrackingUniverseStanding;

pub struct VrRuntime {
    // Drop the OpenVR session before the local Vulkan resources.
    api: api::Api,
    dashboard: Option<dashboard::Dashboard>,
    pool: overlays::Pool,
    lasers: lasers::Lasers,
    borders: borders::Borders,
    transfers: transfer::Transfers,
    games: Option<games::Watch>,
    input: input::Input,
    focused: bool,
    started: bool,
    exiting: bool,
    clock: Instant,
    period_ms: f32,
    photons: f32,
    head: Option<(Vec3, Quat)>,
    pads: [Option<crate::legend::Pad>; 2],
    pads_read: Option<Instant>,
    pub(crate) timeouts: u64,
}

impl VrRuntime {
    pub fn new() -> Result<(VkContext, Self)> {
        let api = api::Api::init()?;
        manifest::register(&api)?;
        let input = input::Input::new(&api)?;
        let hz = api.property(vr::ETrackedDeviceProperty_Prop_DisplayFrequency_Float, 90.);
        let period_ms = 1000. / if hz >= 1. { hz } else { 90. };
        let photons = api.property(
            vr::ETrackedDeviceProperty_Prop_SecondsFromVsyncToPhotons_Float,
            0.,
        );
        let vk = api.vulkan()?;
        let mut transfers = transfer::Transfers::new(&vk)?;
        let lasers = lasers::Lasers::new(&vk, &mut transfers)?;
        let borders = borders::Borders::new(&vk, &mut transfers)?;
        let dashboard = dashboard::Dashboard::new(&api)
            .map_err(|e| log::warn!("SteamVR tab disabled: {e:#}"))
            .ok();
        Ok((
            vk,
            Self {
                api,
                dashboard,
                pool: Default::default(),
                lasers,
                borders,
                transfers,
                input,
                focused: false,
                games: None,
                started: false,
                exiting: false,
                clock: Instant::now(),
                period_ms,
                photons,
                head: None,
                pads: [None; 2],
                pads_read: None,
                timeouts: 0,
            },
        ))
    }
    pub fn caps(&self) -> Caps {
        Caps {
            cylinder: true,
            depth: false,
            projection_layers: false,
            playspace: false,
            libmonado: false,
            system_button: false,
        }
    }
    pub fn formats_and_eye(&self) -> Result<(vk::Format, vk::Format, vk::Extent2D)> {
        let mut eye = vk::Extent2D::default();
        unsafe {
            self.api.system.GetRecommendedRenderTargetSize.unwrap()(&mut eye.width, &mut eye.height)
        };
        anyhow::ensure!(eye.width > 0 && eye.height > 0, "invalid SteamVR eye size");
        Ok((vk::Format::R8G8B8A8_SRGB, vk::Format::D32_SFLOAT, eye))
    }
    pub fn factory(&self) -> Factory<'_> {
        Factory::OpenVr
    }
    pub fn poll_events(&mut self, out: &mut Vec<RtEvent>) -> Result<()> {
        if self.exiting {
            out.push(RtEvent::Exit);
            return Ok(());
        }
        if !self.started {
            self.started = true;
            out.push(RtEvent::Running(true));
            out.push(RtEvent::OverGame(true));
            self.focused = !unsafe { self.api.overlay.IsDashboardVisible.unwrap()() };
            out.push(RtEvent::Focused(self.focused));
        }
        let sys = &self.api.system;
        let mut ev = vr::VREvent_t::default();
        while unsafe { sys.PollNextEvent.unwrap()(&mut ev, size_of::<vr::VREvent_t>() as u32) } {
            if matches!(
                ev.eventType,
                vr::EVREventType_VREvent_DashboardActivated
                    | vr::EVREventType_VREvent_DashboardDeactivated
            ) {
                self.focused = !unsafe { self.api.overlay.IsDashboardVisible.unwrap()() };
                out.push(RtEvent::Focused(self.focused));
            }
            if ev.eventType == vr::EVREventType_VREvent_Quit {
                unsafe { sys.AcknowledgeQuit_Exiting.unwrap()() };
                out.push(RtEvent::Exit);
                return Ok(());
            }
        }
        if let Some(tab) = &mut self.dashboard {
            tab.poll(&self.api, out);
        }
        Ok(())
    }
    pub fn games(&mut self) -> crate::games::Games {
        let (watch, games) = games::Watch::start();
        self.games = Some(watch);
        games
    }
    pub fn current_game(&self) -> u32 {
        games::current_game(&self.api)
    }
    pub fn periodic(&mut self, running: bool) {
        if running && let Some(watch) = &mut self.games {
            watch.tick(&self.api);
        }
        if running && self.pads_read.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.pads_read = Some(Instant::now());
            self.pads = [vr::ETrackedControllerRole_TrackedControllerRole_LeftHand, vr::ETrackedControllerRole_TrackedControllerRole_RightHand]
                .map(|role| Some(crate::legend::Pad::of_steamvr(&self.api.controller(role)?)));
        }
    }
    pub fn begin_frame(&mut self) -> Result<FrameInfo> {
        self.transfers.wait()?;
        if !self.focused {
            self.input.unfocused(&self.api)?;
        }
        let result =
            unsafe { self.api.overlay.WaitFrameSync.unwrap()(self.period_ms.ceil() as u32 + 5) };
        let should_render = match result {
            vr::EVROverlayError_VROverlayError_None => true,
            vr::EVROverlayError_VROverlayError_TimedOut => {
                self.timeouts += 1;
                if self.timeouts % 120 == 1 {
                    log::warn!("SteamVR frame sync timeouts: {}", self.timeouts);
                }
                false
            }
            e => bail!("WaitFrameSync error {e}"),
        };
        let sys = &self.api.system;
        let mut since = 0.;
        let mut count = 0;
        let mut hmd = vr::TrackedDevicePose_t::default();
        unsafe {
            if !sys.GetTimeSinceLastVsync.unwrap()(&mut since, &mut count) {
                since = 0.;
            }
            let dt = math::prediction(self.period_ms / 1000., since, self.photons);
            sys.GetDeviceToAbsoluteTrackingPose.unwrap()(STANDING, dt, &mut hmd, 1);
        }
        self.head = hmd
            .bPoseIsValid
            .then(|| math::pose(hmd.mDeviceToAbsoluteTracking));
        Ok(FrameInfo {
            time: xr::Time::from_nanos(self.clock.elapsed().as_nanos() as i64),
            should_render,
            period_ms: self.period_ms,
        })
    }
    pub fn views(&self, _: &FrameInfo) -> Result<[xr::View; 2]> {
        let sys = &self.api.system;
        let (p, r) = self.head.unwrap_or((Vec3::ZERO, Quat::IDENTITY));
        Ok([vr::EVREye_Eye_Left, vr::EVREye_Eye_Right].map(|eye| {
            let (mut l, mut right, mut t, mut b) = (0., 0., 0., 0.);
            let (off, q) = unsafe {
                sys.GetProjectionRaw.unwrap()(eye, &mut l, &mut right, &mut t, &mut b);
                math::pose(sys.GetEyeToHeadTransform.unwrap()(eye))
            };
            xr::View {
                pose: to_posef(p + r * off, r * q),
                fov: math::fov(l, right, t, b),
            }
        }))
    }
    pub fn head(&self, _: &FrameInfo) -> Option<(Vec3, Quat)> {
        self.head
    }
    pub fn sync_input(
        &mut self,
        _: &FrameInfo,
        events: &mut Vec<InputEvent>,
    ) -> Result<[HandState; 2]> {
        self.input.sync(&self.api, events)
    }
    pub fn pulse(&mut self, hand: usize, strength: f32, ms: u32) {
        self.input.pulse(&self.api, hand, strength, ms);
    }
    pub fn pads(&self) -> [Option<crate::legend::Pad>; 2] {
        self.pads
    }
    pub fn set_input_block(&mut self, on: bool) {
        self.input.block = on && self.focused;
    }
    pub fn submit(
        &mut self,
        vk: &VkContext,
        f: &FrameInfo,
        views: &[xr::View; 2],
        layers: &[Layer],
        pointers: &[crate::runtime::Pointer; 2],
        borders: &[crate::gfx::scene::BorderDraw],
    ) -> Result<()> {
        if !f.should_render {
            return Ok(());
        }
        let hidden = layers.is_empty();
        let mut items = overlays::panels(layers);
        if !hidden {
            let eye = crate::xr::layers::eye_midpoint(views);
            self.borders.insert(&mut items, borders, eye);
            self.lasers.append(&mut items, pointers, eye);
        }
        let mut world = api::World {
            api: &self.api,
            vk,
            transfers: &self.transfers,
            copied: false,
        };
        self.pool
            .submit(&mut world, &items, hidden, Instant::now())?;
        if world.copied {
            self.transfers.signal(vk)?;
        }
        Ok(())
    }
    pub fn request_exit(&mut self) -> Result<()> {
        self.exiting = true;
        Ok(())
    }
}

impl Drop for VrRuntime {
    fn drop(&mut self) {
        let _ = self.transfers.wait();
        self.pool.destroy(&self.api);
        if let Some(tab) = &self.dashboard {
            tab.destroy(&self.api);
        }
    }
}
