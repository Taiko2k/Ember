//! Runtime dispatch stays static so factories can borrow sessions and layers can borrow chains.
pub mod select;
mod xr_backend;

use crate::{
    config::Args,
    gfx::device::VkContext,
    input::actions::{HandState, InputEvent},
    xr::{layers::Layer, swapchain::Factory},
};
use anyhow::Result;
use ash::vk;
use glam::{Quat, Vec3};
use openxr as xr;
pub use select::RuntimeKind;

pub enum Runtime {
    OpenXr(Box<xr_backend::XrRuntime>),
    #[cfg(feature = "openvr")]
    OpenVr(Box<crate::openvr::VrRuntime>),
}

pub struct Caps {
    pub cylinder: bool,
    pub depth: bool,
    pub projection_layers: bool,
    pub playspace: bool,
    pub libmonado: bool,
    pub system_button: bool,
}
#[derive(Clone, Copy)]
pub struct FrameInfo {
    pub time: xr::Time,
    pub should_render: bool,
    pub period_ms: f32,
}

#[derive(Default, Clone, Copy)]
pub struct Pointer {
    pub beam: Option<(Vec3, Vec3, f32, Vec3)>,
    pub ring: Option<(Vec3, Quat, glam::Vec4)>,
    /// From the node of a file object to where the laser ends, like `beam`.
    pub wire: Option<(Vec3, Vec3, f32, Vec3)>,
}

pub enum RtEvent {
    Running(bool),
    Focused(bool),
    OverGame(bool),
    Exit,
    #[allow(dead_code)]
    Toggle(String),
}

macro_rules! dispatch {
    ($rt:expr, $method:ident $(, $arg:expr)*) => {
        match $rt {
            Runtime::OpenXr(x) => x.$method($($arg),*),
            #[cfg(feature = "openvr")]
            Runtime::OpenVr(x) => x.$method($($arg),*),
        }
    }
}

impl Runtime {
    pub fn new(kind: RuntimeKind, args: &Args) -> Result<(VkContext, Self)> {
        match kind {
            RuntimeKind::OpenXr => {
                let (vk, x) = xr_backend::XrRuntime::new(args)?;
                Ok((vk, Self::OpenXr(Box::new(x))))
            }
            #[cfg(feature = "openvr")]
            RuntimeKind::OpenVr => {
                let (vk, x) = crate::openvr::VrRuntime::new()?;
                Ok((vk, Self::OpenVr(Box::new(x))))
            }
            #[cfg(not(feature = "openvr"))]
            RuntimeKind::OpenVr => anyhow::bail!("built without SteamVR support (--no-openvr); rebuild with tools/build-host.sh"),
        }
    }
    pub fn kind(&self) -> RuntimeKind {
        match self {
            Self::OpenXr(_) => RuntimeKind::OpenXr,
            #[cfg(feature = "openvr")]
            Self::OpenVr(_) => RuntimeKind::OpenVr,
        }
    }
    pub fn games(&mut self) -> crate::games::Games {
        match self {
            Self::OpenXr(_) => crate::games::Games::start(),
            #[cfg(feature = "openvr")]
            Self::OpenVr(v) => v.games(),
        }
    }
    pub fn quit_game(&self, games: &crate::games::Games, args: &str) -> Result<String, String> {
        match self {
            Self::OpenXr(_) => games.quit(args),
            #[cfg(feature = "openvr")]
            Self::OpenVr(v) => games.quit_checked(args, Some(v.current_game())),
        }
    }
    pub fn frame_timeouts(&self) -> Option<u64> {
        match self {
            Self::OpenXr(_) => None,
            #[cfg(feature = "openvr")]
            Self::OpenVr(v) => Some(v.timeouts),
        }
    }
    pub fn caps(&self) -> Caps {
        dispatch!(self, caps)
    }
    pub fn formats_and_eye(&self) -> Result<(vk::Format, vk::Format, vk::Extent2D)> {
        dispatch!(self, formats_and_eye)
    }
    pub fn factory(&self) -> Factory<'_> {
        dispatch!(self, factory)
    }
    pub fn poll_events(&mut self, out: &mut Vec<RtEvent>) -> Result<()> {
        dispatch!(self, poll_events, out)
    }
    pub fn periodic(&mut self, running: bool) {
        dispatch!(self, periodic, running)
    }
    pub fn begin_frame(&mut self) -> Result<FrameInfo> {
        dispatch!(self, begin_frame)
    }
    pub fn views(&self, f: &FrameInfo) -> Result<[xr::View; 2]> {
        dispatch!(self, views, f)
    }
    pub fn head(&self, f: &FrameInfo) -> Option<(Vec3, Quat)> {
        dispatch!(self, head, f)
    }
    pub fn sync_input(
        &mut self,
        f: &FrameInfo,
        ev: &mut Vec<InputEvent>,
    ) -> Result<[HandState; 2]> {
        dispatch!(self, sync_input, f, ev)
    }
    /// The controller of each hand, for the control legend.
    pub fn pads(&self) -> [Option<crate::legend::Pad>; 2] {
        dispatch!(self, pads)
    }
    pub fn set_input_block(&mut self, on: bool) {
        dispatch!(self, set_input_block, on)
    }
    pub fn pulse(&mut self, hand: usize, strength: f32, ms: u32) {
        dispatch!(self, pulse, hand, strength, ms)
    }
    pub fn submit(
        &mut self,
        vkc: &VkContext,
        f: &FrameInfo,
        views: &[xr::View; 2],
        layers: &[Layer],
        pointers: &[Pointer; 2],
        borders: &[crate::gfx::scene::BorderDraw],
    ) -> Result<()> {
        dispatch!(self, submit, vkc, f, views, layers, pointers, borders)
    }
    pub fn request_exit(&mut self) -> Result<()> {
        dispatch!(self, request_exit)
    }
}
