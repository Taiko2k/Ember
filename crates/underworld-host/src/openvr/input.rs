//! SteamVR Input. Translate per-source snapshots into the same edges as OpenXR.
use super::{STANDING, api::Api, math};
use crate::{
    input::actions::{
        GRIP_RELEASE, HANDS, HandState, InputEvent, WINDOW_GRIP_PRESS, grip_step, threshold_step,
        trigger_step,
    },
    xr::math::to_posef,
};
use anyhow::{Result, ensure};
use underworld_openvr_sys::{
    self as vr, InputAnalogActionData_t as Analog, InputDigitalActionData_t as Digital,
    InputPoseActionData_t as Pose,
};
use std::ffi::{CString, c_char};

const HAPTIC_HZ: f32 = 160.;
pub const ACTIONS: [(&str, &str); 9] = [
    ("/actions/underworld/in/aim", "pose"),
    ("/actions/underworld/in/trigger", "vector1"),
    ("/actions/underworld/in/select", "boolean"),
    ("/actions/underworld/in/back", "boolean"),
    ("/actions/underworld/in/abutton", "boolean"),
    ("/actions/underworld/in/grip", "vector1"),
    ("/actions/underworld/in/stick", "vector2"),
    ("/actions/underworld/in/toggle", "boolean"),
    ("/actions/underworld/out/haptic", "vibration"),
];

#[derive(Default)]
struct Sample {
    aim: Pose,
    trigger: Analog,
    select: Digital,
    back: Digital,
    abutton: Digital,
    grip: Analog,
    stick: Analog,
    toggle: Digital,
}

#[derive(Default)]
struct State {
    trigger: bool,
    select: bool,
    grip: bool,
    window_grip: bool,
    scroll: bool,
}

impl State {
    fn map(&mut self, hand: usize, s: Sample, events: &mut Vec<InputEvent>) -> HandState {
        let analog = |v: Analog| if v.bActive { v.x } else { 0. };
        let edge = |d: Digital| (d.bActive && d.bChanged).then_some(d.bState);
        let mut emit = |name: &str, pressed: bool, event| {
            log::info!(
                "[input] action '{name}' {} hand={} profile=SteamVR",
                if pressed { "PRESSED" } else { "released" },
                HANDS[hand]
            );
            events.push(event);
        };
        trigger_step(&mut self.trigger, analog(s.trigger));
        let select = self.trigger || (s.select.bActive && s.select.bState);
        if self.select != select {
            self.select = select;
            emit(
                "select",
                select,
                InputEvent::Select {
                    hand,
                    pressed: select,
                },
            );
        }
        if let Some(pressed) = edge(s.toggle) {
            emit("menu", pressed, InputEvent::Menu { hand, pressed });
        }
        if let Some(pressed) = edge(s.back) {
            emit("back", pressed, InputEvent::Back { hand, pressed });
        }
        if let Some(pressed) = edge(s.abutton) {
            emit("a", pressed, InputEvent::AButton { hand, pressed });
        }
        let squeeze = analog(s.grip);
        if let Some(pressed) = grip_step(&mut self.grip, squeeze) {
            emit("grip", pressed, InputEvent::Grip { hand, pressed });
        }
        if threshold_step(
            &mut self.window_grip,
            squeeze,
            WINDOW_GRIP_PRESS,
            GRIP_RELEASE,
        ) == Some(true)
        {
            emit("window grip", true, InputEvent::WindowGrip { hand });
        }
        let stick = if s.stick.bActive {
            (s.stick.x, s.stick.y)
        } else {
            (0., 0.)
        };
        if self.scroll != (stick.1.abs() > 0.5) {
            self.scroll = !self.scroll;
            log::info!(
                "[input] action 'thumbstick' {} hand={} y={:.2} profile=SteamVR",
                if self.scroll {
                    "engaged"
                } else {
                    "back to centre"
                },
                HANDS[hand],
                stick.1
            );
        }
        let aim = (s.aim.bActive && s.aim.pose.bPoseIsValid).then(|| {
            let (p, r) = math::pose(s.aim.pose.mDeviceToAbsoluteTracking);
            to_posef(p, r)
        });
        HandState { aim, select, stick }
    }
}

pub struct Input {
    set: u64,
    actions: [u64; 9],
    hands: [u64; 2],
    states: [State; 2],
    pub block: bool,
    override_rejected: bool,
}
type Lookup = unsafe extern "C" fn(*mut c_char, *mut u64) -> vr::EVRInputError;
fn lookup(call: Lookup, path: &str) -> Result<u64> {
    let name = CString::new(path)?;
    let mut handle = 0;
    let e = unsafe { call(name.as_ptr().cast_mut(), &mut handle) };
    ensure!(
        e == 0 && handle != 0,
        "OpenVR handle for {path} failed ({e})"
    );
    Ok(handle)
}

fn read<T: Default>(call: impl FnOnce(&mut T, u32) -> vr::EVRInputError) -> Result<T> {
    let mut data = T::default();
    let e = call(&mut data, size_of::<T>() as u32);
    if matches!(
        e,
        vr::EVRInputError_VRInputError_NoData | vr::EVRInputError_VRInputError_InvalidDevice
    ) {
        return Ok(T::default());
    }
    ensure!(e == 0, "OpenVR action data error {e}");
    Ok(data)
}

impl Input {
    pub fn new(api: &Api) -> Result<Self> {
        let t = &api.input;
        let set = lookup(t.GetActionSetHandle.unwrap(), "/actions/underworld")?;
        let mut actions = [0; 9];
        for (dst, (name, _)) in actions.iter_mut().zip(ACTIONS) {
            *dst = lookup(t.GetActionHandle.unwrap(), name)?;
        }
        let source = t.GetInputSourceHandle.unwrap();
        let hands = [
            lookup(source, "/user/hand/left")?,
            lookup(source, "/user/hand/right")?,
        ];
        Ok(Self {
            set,
            actions,
            hands,
            states: Default::default(),
            block: false,
            override_rejected: false,
        })
    }
    fn update(&mut self, t: &vr::VR_IVRInput_FnTable) -> Result<()> {
        let mut set = vr::VRActiveActionSet_t {
            ulActionSet: self.set,
            ..Default::default()
        };
        if self.block && !self.override_rejected {
            set.nPriority = vr::k_nActionSetOverlayGlobalPriorityMin;
        }
        let update = |s: &mut vr::VRActiveActionSet_t| unsafe {
            t.UpdateActionState.unwrap()(s, size_of::<vr::VRActiveActionSet_t>() as u32, 1)
        };
        let mut e = update(&mut set);
        if set.nPriority != 0
            && matches!(
                e,
                vr::EVRInputError_VRInputError_InvalidPriority
                    | vr::EVRInputError_VRInputError_PermissionDenied
            )
        {
            log::warn!(
                "SteamVR rejected input blocking ({e}), check Experimental overlay input overrides"
            );
            self.override_rejected = true;
            set.nPriority = 0;
            e = update(&mut set);
        }
        ensure!(e == 0, "SteamVR UpdateActionState failed ({e})");
        Ok(())
    }
    pub fn unfocused(&mut self, api: &Api) -> Result<()> {
        self.block = false;
        self.update(&api.input)
    }
    pub fn sync(&mut self, api: &Api, events: &mut Vec<InputEvent>) -> Result<[HandState; 2]> {
        let t = &api.input;
        self.update(t)?;
        let [aim, trigger, select, back, abutton, grip, stick, toggle, _] = self.actions;
        let mut result = [HandState::default(); 2];
        for (h, out) in result.iter_mut().enumerate() {
            let source = self.hands[h];
            let digital =
                |a| read(|d, n| unsafe { t.GetDigitalActionData.unwrap()(a, d, n, source) });
            let analog =
                |a| read(|d, n| unsafe { t.GetAnalogActionData.unwrap()(a, d, n, source) });
            let sample = Sample {
                aim: read(|d, n| unsafe {
                    t.GetPoseActionDataForNextFrame.unwrap()(aim, STANDING, d, n, source)
                })?,
                trigger: analog(trigger)?,
                select: digital(select)?,
                back: digital(back)?,
                abutton: digital(abutton)?,
                grip: analog(grip)?,
                stick: analog(stick)?,
                toggle: digital(toggle)?,
            };
            *out = self.states[h].map(h, sample, events);
        }
        Ok(result)
    }
    pub fn pulse(&self, api: &Api, hand: usize, strength: f32, ms: u32) {
        let haptic = self.actions[8];
        let e = unsafe {
            api.input.TriggerHapticVibrationAction.unwrap()(
                haptic,
                0.,
                ms as f32 / 1000.,
                HAPTIC_HZ,
                strength.clamp(0., 1.),
                self.hands[hand],
            )
        };
        if e != 0 {
            log::debug!("[haptic] {}: OpenVR {e}", HANDS[hand]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn analog(x: f32) -> Analog {
        Analog {
            bActive: true,
            x,
            ..Default::default()
        }
    }
    fn click(pressed: bool) -> Digital {
        Digital {
            bActive: true,
            bChanged: true,
            bState: pressed,
            ..Default::default()
        }
    }
    #[test]
    fn priority_is_scoped_and_rejection_retries_without_blocking() {
        unsafe extern "C" fn update(
            set: *mut vr::VRActiveActionSet_t,
            size: u32,
            count: u32,
        ) -> u32 {
            if count != 1 || size != size_of::<vr::VRActiveActionSet_t>() as u32 {
                return vr::EVRInputError_VRInputError_InvalidParam;
            }
            let set = unsafe { &*set };
            if set.ulActionSet != 42
                || set.ulRestrictedToDevice != 0
                || set.ulSecondaryActionSet != 0
            {
                return vr::EVRInputError_VRInputError_InvalidHandle;
            }
            match set.nPriority {
                vr::k_nActionSetOverlayGlobalPriorityMin => {
                    vr::EVRInputError_VRInputError_InvalidPriority
                }
                0 => 0,
                _ => vr::EVRInputError_VRInputError_InvalidParam,
            }
        }
        let t = vr::VR_IVRInput_FnTable {
            UpdateActionState: Some(update),
            ..Default::default()
        };
        let mut input = Input {
            set: 42,
            actions: [0; 9],
            hands: [0; 2],
            states: Default::default(),
            block: false,
            override_rejected: false,
        };
        input.update(&t).unwrap();
        assert!(!input.override_rejected);
        input.block = true;
        input.update(&t).unwrap();
        assert!(input.override_rejected);
    }

    #[test]
    fn select_combines_trigger_and_button() {
        let mut state = State::default();
        let mut events = vec![];
        for (value, button, expected) in [
            (0.91, false, true),
            (0.8, false, true),
            (0.3, true, true),
            (0., false, false),
        ] {
            let s = Sample {
                trigger: analog(value),
                select: click(button),
                ..Default::default()
            };
            assert_eq!(state.map(1, s, &mut events).select, expected);
        }
        assert!(matches!(
            &events[..],
            [
                InputEvent::Select {
                    pressed: true,
                    hand: 1
                },
                InputEvent::Select {
                    pressed: false,
                    hand: 1
                }
            ]
        ));
    }
    #[test]
    fn edges_grip_pose_and_inactive() {
        let mut state = State::default();
        let mut events = vec![];
        let mut s = Sample {
            toggle: click(true),
            back: click(true),
            abutton: click(false),
            grip: analog(0.96),
            stick: analog(0.9),
            ..Default::default()
        };
        s.aim.bActive = true;
        s.aim.pose.bPoseIsValid = true;
        s.aim.pose.mDeviceToAbsoluteTracking = math::matrix(glam::Vec3::X, glam::Quat::IDENTITY);
        let hand = state.map(0, s, &mut events);
        assert_eq!(hand.aim.unwrap().position.x, 1.);
        assert_eq!(hand.stick, (0.9, 0.));
        assert!(matches!(
            &events[..],
            [
                InputEvent::Menu { pressed: true, .. },
                InputEvent::Back { .. },
                InputEvent::AButton { pressed: false, .. },
                InputEvent::Grip { pressed: true, .. },
                InputEvent::WindowGrip { .. }
            ]
        ));
        events.clear();
        let s = Sample {
            toggle: Digital {
                bActive: false,
                ..click(true)
            },
            back: Digital {
                bChanged: false,
                ..click(true)
            },
            ..Default::default()
        };
        assert!(state.map(0, s, &mut events).aim.is_none());
        assert!(matches!(
            &events[..],
            [InputEvent::Grip { pressed: false, .. }]
        ));
    }
}
