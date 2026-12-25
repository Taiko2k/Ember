use super::{Caps, FrameInfo, RtEvent};
use crate::{
    app::headless_views,
    config::Args,
    gfx::device::VkContext,
    input::actions::{HandState, Input, InputEvent},
    xr::{
        info, instance,
        layers::{self, Layer},
        math::{to_quat, to_vec3},
        swapchain::Factory,
    },
};
use anyhow::{Context, Result, bail};
use ash::vk;
use glam::{Quat, Vec3};
use openxr as xr;
use std::{
    cell::Cell,
    time::{Duration, Instant},
};
const VIEW_TYPE: xr::ViewConfigurationType = xr::ViewConfigurationType::PRIMARY_STEREO;
pub struct XrRuntime {
    event_buf: xr::EventDataBuffer,
    last_profile_refresh: Instant,
    system_button: bool,
    instance: xr::Instance,
    session: xr::Session<xr::Vulkan>,
    waiter: xr::FrameWaiter,
    stream: xr::FrameStream<xr::Vulkan>,
    space: xr::Space,
    view_space: xr::Space,
    /// The last views with a valid pose, and whether tracking is lost since.
    last_views: Cell<Option<[xr::View; 2]>>,
    lost: Cell<bool>,
    input: Input,
    use_depth: bool,
    use_cylinder: bool,
}
/// Instance + system + actions (before the Vulkan device exists).
struct PartialXr {
    system_button: bool,
    instance: xr::Instance,
    input: Input,
    use_depth: bool,
    use_cylinder: bool,
}
fn create_xr_parts(args: &Args) -> Result<(PartialXr, xr::SystemId)> {
    let entry = unsafe { xr::Entry::load()? };
    let ext_list = info::runtime_extensions(&entry)?;
    let has_ext = |n: &str| ext_list.iter().any(|(e, _)| e == n);
    let available = entry.enumerate_extensions()?;
    if !available.khr_vulkan_enable2 || !available.extx_overlay {
        bail!("runtime lacks XR_KHR_vulkan_enable2 or XR_EXTX_overlay");
    }
    let mut required = xr::ExtensionSet::default();
    required.khr_vulkan_enable2 = true;
    required.extx_overlay = true;
    required.khr_composition_layer_depth = available.khr_composition_layer_depth;
    required.khr_composition_layer_cylinder = available.khr_composition_layer_cylinder;
    required.khr_generic_controller = available.khr_generic_controller;
    let system_buttons = args.system_buttons_ext && has_ext("XR_MNDX_system_buttons");
    if system_buttons {
        required.other.push(b"XR_MNDX_system_buttons\0".to_vec());
    }
    log::info!(
        "extensions: depth={} cylinder={} generic_controller={} XR_MNDX_system_buttons={system_buttons}",
        required.khr_composition_layer_depth,
        required.khr_composition_layer_cylinder,
        required.khr_generic_controller
    );
    let instance = instance::create_instance(&entry, &required)?;
    let system = instance::wait_for_system(&instance)?;
    info::print_system(&instance, system)?;
    let input = Input::new(&instance)?;
    Ok((
        PartialXr {
            system_button: system_buttons,
            instance,
            input,
            use_depth: required.khr_composition_layer_depth,
            use_cylinder: required.khr_composition_layer_cylinder,
        },
        system,
    ))
}

fn attach_session(p: PartialXr, system: xr::SystemId, vkc: &VkContext) -> Result<XrRuntime> {
    let (session, waiter, stream) = instance::create_overlay_session(&p.instance, system, vkc)?;
    let mut input = p.input;
    input.attach(&session)?;
    let spaces = session.enumerate_reference_spaces()?;
    let (ty, y) = if spaces.contains(&xr::ReferenceSpaceType::STAGE) {
        (xr::ReferenceSpaceType::STAGE, 0.0)
    } else if spaces.contains(&xr::ReferenceSpaceType::LOCAL_FLOOR) {
        (xr::ReferenceSpaceType::LOCAL_FLOOR, 0.0)
    } else {
        (xr::ReferenceSpaceType::LOCAL, -1.6)
    };
    log::info!("reference space {ty:?}");
    let space = session.create_reference_space(
        ty,
        crate::xr::math::to_posef(Vec3::new(0.0, y, 0.0), Quat::IDENTITY),
    )?;
    let view_space =
        session.create_reference_space(xr::ReferenceSpaceType::VIEW, xr::Posef::IDENTITY)?;
    Ok(XrRuntime {
        event_buf: xr::EventDataBuffer::new(),
        last_profile_refresh: Instant::now(),
        system_button: p.system_button,
        instance: p.instance,
        session,
        waiter,
        stream,
        space,
        view_space,
        last_views: Cell::new(None),
        lost: Cell::new(false),
        input,
        use_depth: p.use_depth,
        use_cylinder: p.use_cylinder,
    })
}

/// The views, if they have a pose. While tracking is lost the runtime may leave it all zeros, and
/// refuses a frame that is handed in with that.
fn usable(flags: xr::ViewStateFlags, views: [xr::View; 2]) -> Option<[xr::View; 2]> {
    let valid = xr::ViewStateFlags::POSITION_VALID | xr::ViewStateFlags::ORIENTATION_VALID;
    let sound = |v: &xr::View| {
        let (p, q) = (to_vec3(v.pose.position), to_quat(v.pose.orientation));
        p.is_finite() && q.is_finite() && (q.length() - 1.0).abs() < 0.01
    };
    (flags.contains(valid) && views.iter().all(sound)).then_some(views)
}

impl XrRuntime {
    pub fn new(args: &Args) -> Result<(VkContext, Self)> {
        let (partial, system) = create_xr_parts(args)?;
        let vkc = VkContext::new(&partial.instance, system)?;
        let x = attach_session(partial, system, &vkc)?;
        Ok((vkc, x))
    }

    pub fn caps(&self) -> Caps {
        Caps {
            cylinder: self.use_cylinder,
            depth: self.use_depth,
            projection_layers: true,
            playspace: true,
            libmonado: true,
            system_button: self.system_button,
        }
    }
    pub fn formats_and_eye(&self) -> Result<(vk::Format, vk::Format, vk::Extent2D)> {
        let formats = self.session.enumerate_swapchain_formats()?;
        let color = instance::pick_format(
            &formats,
            &[vk::Format::R8G8B8A8_SRGB, vk::Format::B8G8R8A8_SRGB],
        )
        .context("no sRGB swapchain format")?;
        let depth =
            instance::pick_format(&formats, &[vk::Format::D32_SFLOAT, vk::Format::D16_UNORM])
                .unwrap_or(vk::Format::D32_SFLOAT);
        let system = self.instance.system(xr::FormFactor::HEAD_MOUNTED_DISPLAY)?;
        let v = self
            .instance
            .enumerate_view_configuration_views(system, VIEW_TYPE)?;
        Ok((
            color,
            depth,
            vk::Extent2D {
                width: v[0].recommended_image_rect_width,
                height: v[0].recommended_image_rect_height,
            },
        ))
    }

    pub fn factory(&self) -> Factory<'_> {
        Factory::Xr(&self.session)
    }
    pub fn poll_events(&mut self, out: &mut Vec<RtEvent>) -> Result<()> {
        while let Some(event) = self.instance.poll_event(&mut self.event_buf)? {
            use xr::Event::*;
            match event {
                SessionStateChanged(e) => {
                    log::info!("session state -> {:?}", e.state());
                    out.push(RtEvent::Focused(e.state() == xr::SessionState::FOCUSED));
                    match e.state() {
                        xr::SessionState::READY => {
                            self.session.begin(VIEW_TYPE)?;
                            out.push(RtEvent::Running(true));
                        }
                        xr::SessionState::STOPPING => {
                            self.session.end()?;
                            out.push(RtEvent::Running(false));
                        }
                        xr::SessionState::EXITING | xr::SessionState::LOSS_PENDING => {
                            out.push(RtEvent::Exit);
                            break;
                        }
                        _ => {}
                    }
                }
                InteractionProfileChanged(_) => self.input.refresh_profiles(&self.session, true),

                MainSessionVisibilityChangedEXTX(e) => out.push(RtEvent::OverGame(e.visible())),
                InstanceLossPending(_) => {
                    out.push(RtEvent::Exit);
                    break;
                }
                EventsLost(e) => log::warn!("lost {} events", e.lost_event_count()),
                _ => {}
            }
        }
        Ok(())
    }
    pub fn periodic(&mut self, running: bool) {
        if running && self.last_profile_refresh.elapsed() > Duration::from_secs(2) {
            self.last_profile_refresh = Instant::now();
            self.input.refresh_profiles(&self.session, false);
        }
    }
    pub fn begin_frame(&mut self) -> Result<FrameInfo> {
        let fs = self.waiter.wait()?;
        self.stream.begin()?;
        Ok(FrameInfo {
            time: fs.predicted_display_time,
            should_render: fs.should_render,
            period_ms: fs.predicted_display_period.as_nanos() as f32 / 1e6,
        })
    }
    pub fn views(&self, f: &FrameInfo) -> Result<[xr::View; 2]> {
        let (flags, v) = self.session.locate_views(VIEW_TYPE, f.time, &self.space)?;
        let found = usable(flags, [v[0], v[1]]);
        if self.lost.replace(found.is_none()) != found.is_none() {
            log::info!("head tracking {}", if found.is_some() { "is back" } else { "is lost: the last view is kept" });
        }
        if found.is_some() {
            self.last_views.set(found);
        }
        Ok(found.or(self.last_views.get()).unwrap_or_else(headless_views))
    }
    pub fn head(&self, f: &FrameInfo) -> Option<(Vec3, Quat)> {
        self.view_space
            .locate(&self.space, f.time)
            .ok()
            .and_then(|l| {
                let ok = xr::SpaceLocationFlags::POSITION_VALID
                    | xr::SpaceLocationFlags::ORIENTATION_VALID;
                l.location_flags
                    .contains(ok)
                    .then(|| (to_vec3(l.pose.position), to_quat(l.pose.orientation)))
            })
    }
    pub fn sync_input(
        &mut self,
        f: &FrameInfo,
        ev: &mut Vec<InputEvent>,
    ) -> Result<[HandState; 2]> {
        self.input.sync(&self.session, &self.space, f.time, ev)
    }
    pub fn pads(&self) -> [Option<crate::legend::Pad>; 2] {
        [0, 1].map(|h| crate::legend::Pad::of_profile(&self.input.profiles[h], self.input.menu_bound[h]))
    }
    pub fn set_input_block(&mut self, _on: bool) {}
    pub fn pulse(&mut self, hand: usize, strength: f32, ms: u32) {
        self.input.pulse(&self.session, hand, strength, ms)
    }
    pub fn submit(
        &mut self,
        _vkc: &VkContext,
        f: &FrameInfo,
        views: &[xr::View; 2],
        ls: &[Layer],
        _pointers: &[super::Pointer; 2],
        _borders: &[crate::gfx::scene::BorderDraw],
    ) -> Result<()> {
        layers::submit(&self.session, &self.space, f.time, views, ls)
    }
    pub fn request_exit(&mut self) -> Result<()> {
        self.session.request_exit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_without_a_pose_is_never_used() {
        let valid = xr::ViewStateFlags::POSITION_VALID | xr::ViewStateFlags::ORIENTATION_VALID;
        assert!(usable(valid, headless_views()).is_some());
        assert!(usable(xr::ViewStateFlags::EMPTY, headless_views()).is_none());
        assert!(usable(xr::ViewStateFlags::POSITION_VALID, headless_views()).is_none());
        // Monado's while tracking is lost, should it ever call that valid.
        for eye in 0..2 {
            let mut v = headless_views();
            v[eye].pose.orientation = xr::Quaternionf { x: 0.0, y: 0.0, z: 0.0, w: 0.0 };
            assert!(usable(valid, v).is_none());
            let mut v = headless_views();
            v[eye].pose.position.x = f32::NAN;
            assert!(usable(valid, v).is_none());
        }
    }
}
