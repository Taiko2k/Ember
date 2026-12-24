//! OpenXR actions for both hands: aim pose, select (trigger), menu/system click, thumbstick.
//!
//! Bindings are suggested per interaction profile. A path the runtime refuses would make the
//! whole suggestion fail, so every candidate binding is first tried alone (each suggest call
//! replaces the previous one for that profile), then the accepted set is suggested. The log
//! shows what was accepted, which answers which system/menu inputs Monado lets us bind.

use anyhow::Result;
use openxr as xr;

pub const HANDS: [&str; 2] = ["left", "right"];

/// Squeeze needed to start a grip (move the keyboard, grab the orb): a firm squeeze, so a
/// hand resting on the grip doesn't pick things up.
pub const GRIP_PRESS: f32 = 0.85;
/// The grip lets go once the squeeze falls below this (hysteresis, so a hold doesn't flicker).
pub const GRIP_RELEASE: f32 = 0.6;

/// Squeeze needed to start dragging a window (a firmer squeeze than `GRIP_PRESS`, so a
/// normal grip on the keyboard or orb never accidentally picks up a window). Released with
/// `GRIP_RELEASE`.
pub const WINDOW_GRIP_PRESS: f32 = 0.95;

/// Trigger travel that counts as a click: just before the physical bottom-out, so the click
/// registers a hair early. Hysteresis: it lets go below `TRIGGER_RELEASE`.
pub const TRIGGER_PRESS: f32 = 0.9;
/// The trigger click ends once the value falls below this.
pub const TRIGGER_RELEASE: f32 = 0.75;

/// Turns the analog squeeze (0..1) into a pressed state with hysteresis. Returns the new
/// state when it changed.
pub fn grip_step(pressed: &mut bool, value: f32) -> Option<bool> {
    threshold_step(pressed, value, GRIP_PRESS, GRIP_RELEASE)
}

/// Analog trigger (0..1) into a click, see `TRIGGER_PRESS`.
pub fn trigger_step(pressed: &mut bool, value: f32) -> Option<bool> {
    threshold_step(pressed, value, TRIGGER_PRESS, TRIGGER_RELEASE)
}

/// Pressed state with hysteresis: starts at `press`, ends below `release`. Returns the new
/// state when it changed.
pub fn threshold_step(pressed: &mut bool, value: f32, press: f32, release: f32) -> Option<bool> {
    let next = if *pressed { value >= release } else { value >= press };
    (next != *pressed).then(|| {
        *pressed = next;
        next
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Aim,
    Select,
    /// Analog trigger value; the click is derived from it (`TRIGGER_PRESS`).
    Trigger,
    Menu,
    Stick,
    Back,
    /// The A / X button alone (cancel a recording, stop the agent on the orb).
    AButton,
    /// Grip / squeeze (grab the orb).
    Grip,
    /// Haptic output.
    Haptic,
}

/// (profile, [(kind, path-suffix after /user/hand/<hand>)], hands the suffix applies to)
type Candidates = &'static [(Kind, &'static str, &'static [usize])];

const BOTH: &[usize] = &[0, 1];
const LEFT: &[usize] = &[0];
const RIGHT: &[usize] = &[1];

const PROFILES: &[(&str, Candidates)] = &[
    (
        "/interaction_profiles/valve/index_controller",
        &[
            (Kind::Aim, "/input/aim/pose", BOTH),
            (Kind::Trigger, "/input/trigger/value", BOTH),
            // A (and the left controller's A position, which is X on Touch): also left click.
            (Kind::Select, "/input/a/click", BOTH),
            (Kind::Menu, "/input/system/click", BOTH),
            (Kind::Stick, "/input/thumbstick", BOTH),
            // B on the right, and the same physical position (B) on the left Index controller.
            (Kind::Back, "/input/b/click", BOTH),
            (Kind::AButton, "/input/a/click", BOTH),
            (Kind::Grip, "/input/squeeze/value", BOTH),
            (Kind::Haptic, "/output/haptic", BOTH),
        ],
    ),
    (
        "/interaction_profiles/oculus/touch_controller",
        &[
            (Kind::Aim, "/input/aim/pose", BOTH),
            (Kind::Trigger, "/input/trigger/value", BOTH),
            (Kind::Select, "/input/a/click", RIGHT),
            (Kind::Select, "/input/x/click", LEFT),
            (Kind::Menu, "/input/menu/click", LEFT),
            (Kind::Menu, "/input/system/click", RIGHT),
            (Kind::Stick, "/input/thumbstick", BOTH),
            (Kind::Back, "/input/b/click", RIGHT),
            (Kind::Back, "/input/y/click", LEFT),
            (Kind::AButton, "/input/a/click", RIGHT),
            (Kind::AButton, "/input/x/click", LEFT),
            (Kind::Grip, "/input/squeeze/value", BOTH),
            (Kind::Haptic, "/output/haptic", BOTH),
        ],
    ),
    (
        "/interaction_profiles/khr/generic_controller",
        &[
            (Kind::Aim, "/input/aim/pose", BOTH),
            // Monado v25.1 refuses select/click, menu/click and system/click here
            // (XR_ERROR_PATH_UNSUPPORTED), so this profile has no menu binding.
            (Kind::Trigger, "/input/trigger/value", BOTH),
            (Kind::Stick, "/input/thumbstick", BOTH),
            (Kind::Grip, "/input/squeeze/value", BOTH),
            (Kind::Haptic, "/output/haptic", BOTH),
        ],
    ),
    (
        "/interaction_profiles/khr/simple_controller",
        &[
            (Kind::Aim, "/input/aim/pose", BOTH),
            (Kind::Select, "/input/select/click", BOTH),
            (Kind::Menu, "/input/menu/click", BOTH),
            (Kind::Haptic, "/output/haptic", BOTH),
        ],
    ),
];

pub struct Input {
    pub set: xr::ActionSet,
    pub aim: xr::Action<xr::Posef>,
    pub select: xr::Action<bool>,
    pub trigger: xr::Action<f32>,
    pub menu: xr::Action<bool>,
    pub back: xr::Action<bool>,
    pub stick: xr::Action<xr::Vector2f>,
    pub abtn: xr::Action<bool>,
    /// Analog squeeze, turned into presses by `grip_step`.
    pub grip: xr::Action<f32>,
    pub haptic: xr::Action<xr::Haptic>,
    pub hands: [xr::Path; 2],
    pub aim_spaces: Vec<xr::Space>,
    /// Current interaction profile per hand (path string, "none" if unbound).
    pub profiles: [String; 2],
    /// The runtime gives us the menu or system button of the hand.
    pub menu_bound: [bool; 2],
    stick_engaged: [bool; 2],
    grip_pressed: [bool; 2],
    window_grip_pressed: [bool; 2],
    trigger_pressed: [bool; 2],
    /// Select as last reported (button click or trigger click).
    select_down: [bool; 2],
}

/// Something that fired this frame.
#[derive(Debug, Clone, Copy)]
pub enum InputEvent {
    Select { hand: usize, pressed: bool },
    Menu { hand: usize, pressed: bool },
    /// B (right) / Y (left; B on Index): right click, or the play-space grab.
    Back { hand: usize, pressed: bool },
    /// A (right) / X (left) on its own: cancels a recording, stops the agent when on the orb.
    AButton { hand: usize, pressed: bool },
    /// A firm grip (see `GRIP_PRESS`): grabs the orb, moves the keyboard.
    Grip { hand: usize, pressed: bool },
    /// Only on press: the squeeze reached `WINDOW_GRIP_PRESS` (starts a window drag).
    WindowGrip { hand: usize },
}

/// Per-hand state after `sync`.
#[derive(Default, Clone, Copy)]
pub struct HandState {
    pub aim: Option<xr::Posef>,
    pub select: bool,
    pub stick: (f32, f32),
}

impl Input {
    pub fn new(instance: &xr::Instance) -> Result<Self> {
        let set = instance.create_action_set("dashboard", "Dashboard", 0)?;
        let hands = [
            instance.string_to_path("/user/hand/left")?,
            instance.string_to_path("/user/hand/right")?,
        ];
        let aim = set.create_action::<xr::Posef>("aim", "Aim pose", &hands)?;
        let select = set.create_action::<bool>("select", "Select / trigger click", &hands)?;
        let trigger = set.create_action::<f32>("trigger", "Trigger (analog value)", &hands)?;
        let menu = set.create_action::<bool>("menu", "Menu / system click", &hands)?;
        let stick = set.create_action::<xr::Vector2f>("thumbstick", "Thumbstick", &hands)?;
        let back = set.create_action::<bool>("back", "B / Y click", &hands)?;
        let abtn = set.create_action::<bool>("abutton", "A / X click", &hands)?;
        let grip = set.create_action::<f32>("grip", "Grip (squeeze value)", &hands)?;
        let haptic = set.create_action::<xr::Haptic>("haptic", "Haptic feedback", &hands)?;

        let acts = Acts { aim: &aim, select: &select, trigger: &trigger, menu: &menu, back: &back, stick: &stick, abtn: &abtn, grip: &grip, haptic: &haptic };
        for (profile, cands) in PROFILES {
            let Ok(pp) = instance.string_to_path(profile) else {
                log::warn!("bindings: profile {profile}: invalid path");
                continue;
            };
            let mut accepted: Vec<(Kind, String)> = Vec::new();
            let mut refused: Vec<String> = Vec::new();
            for (kind, suffix, which) in cands.iter() {
                for &h in which.iter() {
                    let full = format!("/user/hand/{}{}", HANDS[h], suffix);
                    let Ok(path) = instance.string_to_path(&full) else {
                        refused.push(full);
                        continue;
                    };
                    let b = binding(*kind, path, &acts);
                    match instance.suggest_interaction_profile_bindings(pp, &[b]) {
                        Ok(()) => accepted.push((*kind, full)),
                        Err(e) => refused.push(format!("{full} ({e})")),
                    }
                }
            }
            let mut bindings = Vec::new();
            for (kind, full) in &accepted {
                bindings.push(binding(*kind, instance.string_to_path(full)?, &acts));
            }
            match instance.suggest_interaction_profile_bindings(pp, &bindings) {
                Ok(()) => log::info!(
                    "bindings {profile}: accepted {:?}{}",
                    accepted.iter().map(|(k, p)| format!("{k:?}={p}")).collect::<Vec<_>>(),
                    if refused.is_empty() { String::new() } else { format!("; REFUSED {refused:?}") }
                ),
                Err(e) => log::warn!("bindings {profile}: final suggest failed: {e}"),
            }
        }
        Ok(Self {
            set,
            aim,
            select,
            trigger,
            menu,
            back,
            stick,
            abtn,
            grip,
            haptic,
            hands,
            aim_spaces: Vec::new(),
            profiles: ["none".into(), "none".into()],
            menu_bound: [false; 2],
            stick_engaged: [false; 2],
            grip_pressed: [false; 2],
            window_grip_pressed: [false; 2],
            trigger_pressed: [false; 2],
            select_down: [false; 2],
        })
    }

    pub fn attach(&mut self, session: &xr::Session<xr::Vulkan>) -> Result<()> {
        session.attach_action_sets(&[&self.set])?;
        for h in 0..2 {
            self.aim_spaces
                .push(self.aim.create_space(session, self.hands[h], xr::Posef::IDENTITY)?);
        }
        Ok(())
    }

    /// One haptic pulse on `hand` (strength 0..1, duration in ms). Errors are only logged.
    pub fn pulse(&self, session: &xr::Session<xr::Vulkan>, hand: usize, strength: f32, duration_ms: u32) {
        let v = xr::HapticVibration::new().amplitude(strength.clamp(0.0, 1.0)).frequency(xr::FREQUENCY_UNSPECIFIED).duration(xr::Duration::from_nanos(duration_ms as i64 * 1_000_000));
        if let Err(e) = self.haptic.apply_feedback(session, self.hands[hand], &v) {
            log::debug!("[haptic] {}: {e}", HANDS[hand]);
        }
    }

    /// Re-reads xrGetCurrentInteractionProfile per hand and logs changes (plus what each
    /// action is bound to now).
    pub fn refresh_profiles(&mut self, session: &xr::Session<xr::Vulkan>, force_log: bool) {
        let instance = session.instance();
        let mut changed = false;
        for h in 0..2 {
            let p = session
                .current_interaction_profile(self.hands[h])
                .ok()
                .and_then(|p| if p == xr::Path::NULL { None } else { instance.path_to_string(p).ok() })
                .unwrap_or_else(|| "none".into());
            if p != self.profiles[h] {
                log::info!(
                    "[profile] xrGetCurrentInteractionProfile(/user/hand/{}) = {p} (was {})",
                    HANDS[h],
                    self.profiles[h]
                );
                self.profiles[h] = p;
                changed = true;
            }
        }
        if !changed && !force_log {
            return;
        }
        let names = |srcs: Result<Vec<xr::Path>, _>| -> Vec<String> {
            srcs.map(|v| v.into_iter().filter_map(|p| instance.path_to_string(p).ok()).collect())
                .unwrap_or_default()
        };
        let menu = names(self.menu.bound_sources(session));
        self.menu_bound = HANDS.map(|h| menu.iter().any(|m| m.starts_with(&format!("/user/hand/{h}/"))));
        log::info!(
            "[profile] bound sources: select={:?} menu={menu:?} back={:?} thumbstick={:?} aim={:?}",
            names(self.select.bound_sources(session)),
            names(self.back.bound_sources(session)),
            names(self.stick.bound_sources(session)),
            names(self.aim.bound_sources(session)),
        );
    }

    /// xrSyncActions + read everything. Logs every input that fires.
    pub fn sync(
        &mut self,
        session: &xr::Session<xr::Vulkan>,
        base: &xr::Space,
        time: xr::Time,
        events: &mut Vec<InputEvent>,
    ) -> Result<[HandState; 2]> {
        session.sync_actions(&[xr::ActiveActionSet::new(&self.set)])?;
        let mut out = [HandState::default(); 2];
        for h in 0..2 {
            let sub = self.hands[h];
            // Select = a button click (A/X, simple profile) or the trigger passing
            // TRIGGER_PRESS, so it fires just before the physical bottom-out.
            let sel = self.select.state(session, sub)?;
            let trig = self.trigger.state(session, sub)?;
            let trigger_value = if trig.is_active { trig.current_state } else { 0.0 };
            trigger_step(&mut self.trigger_pressed[h], trigger_value);
            let down = (sel.is_active && sel.current_state) || self.trigger_pressed[h];
            if down != self.select_down[h] {
                self.select_down[h] = down;
                log::info!(
                    "[input] action 'select' {} hand={} trigger={trigger_value:.2} profile={}",
                    if down { "PRESSED" } else { "released" },
                    HANDS[h],
                    self.profiles[h]
                );
                events.push(InputEvent::Select { hand: h, pressed: down });
            }
            out[h].select = down;

            let menu = self.menu.state(session, sub)?;
            if menu.is_active && menu.changed_since_last_sync {
                log::info!(
                    "[input] action 'menu' (menu/system click) {} hand={} profile={}",
                    if menu.current_state { "PRESSED" } else { "released" },
                    HANDS[h],
                    self.profiles[h]
                );
                events.push(InputEvent::Menu { hand: h, pressed: menu.current_state });
            }

            let back = self.back.state(session, sub)?;
            if back.is_active && back.changed_since_last_sync {
                log::info!(
                    "[input] action 'back' (B/Y click) {} hand={} profile={}",
                    if back.current_state { "PRESSED" } else { "released" },
                    HANDS[h],
                    self.profiles[h]
                );
                events.push(InputEvent::Back { hand: h, pressed: back.current_state });
            }

            let st = self.abtn.state(session, sub)?;
            if st.is_active && st.changed_since_last_sync {
                log::info!("[input] action 'a' {} hand={}", if st.current_state { "PRESSED" } else { "released" }, HANDS[h]);
                events.push(InputEvent::AButton { hand: h, pressed: st.current_state });
            }

            let st = self.grip.state(session, sub)?;
            let squeeze = if st.is_active { st.current_state } else { 0.0 };
            if let Some(pressed) = grip_step(&mut self.grip_pressed[h], squeeze) {
                log::info!("[input] action 'grip' {} hand={} squeeze={squeeze:.2}", if pressed { "PRESSED" } else { "released" }, HANDS[h]);
                events.push(InputEvent::Grip { hand: h, pressed });
            }
            if threshold_step(&mut self.window_grip_pressed[h], squeeze, WINDOW_GRIP_PRESS, GRIP_RELEASE) == Some(true) {
                log::info!("[input] action 'window grip' PRESSED hand={} squeeze={squeeze:.2}", HANDS[h]);
                events.push(InputEvent::WindowGrip { hand: h });
            }

            let st = self.stick.state(session, sub)?;
            if st.is_active {
                out[h].stick = (st.current_state.x, st.current_state.y);
                let engaged = st.current_state.y.abs() > 0.5;
                if engaged != self.stick_engaged[h] {
                    self.stick_engaged[h] = engaged;
                    log::info!(
                        "[input] action 'thumbstick' {} hand={} y={:.2} profile={}",
                        if engaged { "engaged" } else { "back to centre" },
                        HANDS[h],
                        st.current_state.y,
                        self.profiles[h]
                    );
                }
            }

            if self.aim.is_active(session, sub)? {
                let loc = self.aim_spaces[h].locate(base, time)?;
                let ok = xr::SpaceLocationFlags::POSITION_VALID | xr::SpaceLocationFlags::ORIENTATION_VALID;
                if loc.location_flags.contains(ok) {
                    out[h].aim = Some(loc.pose);
                }
            }
        }
        Ok(out)
    }
}

struct Acts<'a> {
    aim: &'a xr::Action<xr::Posef>,
    select: &'a xr::Action<bool>,
    trigger: &'a xr::Action<f32>,
    menu: &'a xr::Action<bool>,
    back: &'a xr::Action<bool>,
    stick: &'a xr::Action<xr::Vector2f>,
    abtn: &'a xr::Action<bool>,
    grip: &'a xr::Action<f32>,
    haptic: &'a xr::Action<xr::Haptic>,
}

fn binding<'a>(kind: Kind, path: xr::Path, a: &Acts<'a>) -> xr::Binding<'a> {
    match kind {
        Kind::Aim => xr::Binding::new(a.aim, path),
        Kind::Select => xr::Binding::new(a.select, path),
        Kind::Trigger => xr::Binding::new(a.trigger, path),
        Kind::Menu => xr::Binding::new(a.menu, path),
        Kind::Back => xr::Binding::new(a.back, path),
        Kind::Stick => xr::Binding::new(a.stick, path),
        Kind::AButton => xr::Binding::new(a.abtn, path),
        Kind::Grip => xr::Binding::new(a.grip, path),
        Kind::Haptic => xr::Binding::new(a.haptic, path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grip_needs_a_firm_squeeze_and_lets_go_with_hysteresis() {
        let mut down = false;
        let mut events = Vec::new();
        for v in [0.3, 0.7, 0.84, 0.9, 0.8, 0.65, 0.61, 0.59, 0.7, 0.84, 0.86, 0.0] {
            if let Some(p) = grip_step(&mut down, v) {
                events.push((v, p));
            }
        }
        // A light touch (up to 0.84) never grabs; dips that stay above 0.6 keep it held.
        assert_eq!(events, [(0.9, true), (0.59, false), (0.86, true), (0.0, false)]);
    }

    #[test]
    fn trigger_clicks_just_before_the_end_of_travel() {
        let mut down = false;
        let mut events = Vec::new();
        for v in [0.2, 0.6, 0.89, 0.91, 0.8, 0.76, 0.74, 0.95, 1.0, 0.0] {
            if let Some(p) = trigger_step(&mut down, v) {
                events.push((v, p));
            }
        }
        assert_eq!(events, [(0.91, true), (0.74, false), (0.95, true), (0.0, false)]);
    }

    #[test]
    fn window_grip_needs_more_squeeze_than_a_normal_grip() {
        const { assert!(WINDOW_GRIP_PRESS > GRIP_PRESS) };
        let (mut grip, mut win) = (false, false);
        for v in [0.9, 0.94] {
            assert_eq!(grip_step(&mut grip, v).is_some(), v == 0.9);
            assert_eq!(threshold_step(&mut win, v, WINDOW_GRIP_PRESS, GRIP_RELEASE), None);
        }
        assert_eq!(threshold_step(&mut win, 0.96, WINDOW_GRIP_PRESS, GRIP_RELEASE), Some(true));
        assert_eq!(threshold_step(&mut win, 0.7, WINDOW_GRIP_PRESS, GRIP_RELEASE), None);
        assert_eq!(threshold_step(&mut win, 0.5, WINDOW_GRIP_PRESS, GRIP_RELEASE), Some(false));
    }
}
