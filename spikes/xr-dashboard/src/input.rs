//! OpenXR actions for both hands: aim pose, select (trigger), menu/system click, thumbstick.
//!
//! Bindings are suggested per interaction profile. A path the runtime refuses would make the
//! whole suggestion fail, so every candidate binding is first tried alone (each suggest call
//! replaces the previous one for that profile), then the accepted set is suggested. The log
//! shows what was accepted, which answers which system/menu inputs Monado lets us bind.

use anyhow::Result;
use openxr as xr;

pub const HANDS: [&str; 2] = ["left", "right"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Aim,
    Select,
    Menu,
    Stick,
    Back,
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
            (Kind::Select, "/input/trigger/click", BOTH),
            // A (and the left controller's A position, which is X on Touch): also left click.
            (Kind::Select, "/input/a/click", BOTH),
            (Kind::Menu, "/input/system/click", BOTH),
            (Kind::Stick, "/input/thumbstick", BOTH),
            // B on the right, and the same physical position (B) on the left Index controller.
            (Kind::Back, "/input/b/click", BOTH),
        ],
    ),
    (
        "/interaction_profiles/oculus/touch_controller",
        &[
            (Kind::Aim, "/input/aim/pose", BOTH),
            (Kind::Select, "/input/trigger/value", BOTH),
            (Kind::Select, "/input/a/click", RIGHT),
            (Kind::Select, "/input/x/click", LEFT),
            (Kind::Menu, "/input/menu/click", LEFT),
            (Kind::Menu, "/input/system/click", RIGHT),
            (Kind::Stick, "/input/thumbstick", BOTH),
            (Kind::Back, "/input/b/click", RIGHT),
            (Kind::Back, "/input/y/click", LEFT),
        ],
    ),
    (
        "/interaction_profiles/khr/generic_controller",
        &[
            (Kind::Aim, "/input/aim/pose", BOTH),
            // Monado v25.1 refuses select/click, menu/click and system/click here
            // (XR_ERROR_PATH_UNSUPPORTED), so this profile has no menu binding.
            (Kind::Select, "/input/trigger/value", BOTH),
            (Kind::Stick, "/input/thumbstick", BOTH),
        ],
    ),
    (
        "/interaction_profiles/khr/simple_controller",
        &[
            (Kind::Aim, "/input/aim/pose", BOTH),
            (Kind::Select, "/input/select/click", BOTH),
            (Kind::Menu, "/input/menu/click", BOTH),
        ],
    ),
];

pub struct Input {
    pub set: xr::ActionSet,
    pub aim: xr::Action<xr::Posef>,
    pub select: xr::Action<bool>,
    pub menu: xr::Action<bool>,
    pub back: xr::Action<bool>,
    pub stick: xr::Action<xr::Vector2f>,
    pub hands: [xr::Path; 2],
    pub aim_spaces: Vec<xr::Space>,
    /// Current interaction profile per hand (path string, "none" if unbound).
    pub profiles: [String; 2],
    stick_engaged: [bool; 2],
}

/// Something that fired this frame.
#[derive(Debug, Clone, Copy)]
pub enum InputEvent {
    Select { hand: usize, pressed: bool },
    Menu { hand: usize, pressed: bool },
    /// B (right) / Y (left; B on Index): right click, or the play-space grab.
    Back { hand: usize, pressed: bool },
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
        let menu = set.create_action::<bool>("menu", "Menu / system click", &hands)?;
        let stick = set.create_action::<xr::Vector2f>("thumbstick", "Thumbstick", &hands)?;
        let back = set.create_action::<bool>("back", "B / Y click", &hands)?;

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
                    let b = binding(*kind, path, &aim, &select, &menu, &back, &stick);
                    match instance.suggest_interaction_profile_bindings(pp, &[b]) {
                        Ok(()) => accepted.push((*kind, full)),
                        Err(e) => refused.push(format!("{full} ({e})")),
                    }
                }
            }
            let mut bindings = Vec::new();
            for (kind, full) in &accepted {
                bindings.push(binding(*kind, instance.string_to_path(full)?, &aim, &select, &menu, &back, &stick));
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
            menu,
            back,
            stick,
            hands,
            aim_spaces: Vec::new(),
            profiles: ["none".into(), "none".into()],
            stick_engaged: [false; 2],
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
        log::info!(
            "[profile] bound sources: select={:?} menu={:?} back={:?} thumbstick={:?} aim={:?}",
            names(self.select.bound_sources(session)),
            names(self.menu.bound_sources(session)),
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
            let sel = self.select.state(session, sub)?;
            if sel.is_active && sel.changed_since_last_sync {
                log::info!(
                    "[input] action 'select' {} hand={} profile={}",
                    if sel.current_state { "PRESSED" } else { "released" },
                    HANDS[h],
                    self.profiles[h]
                );
                events.push(InputEvent::Select { hand: h, pressed: sel.current_state });
            }
            out[h].select = sel.is_active && sel.current_state;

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

fn binding<'a>(
    kind: Kind,
    path: xr::Path,
    aim: &'a xr::Action<xr::Posef>,
    select: &'a xr::Action<bool>,
    menu: &'a xr::Action<bool>,
    back: &'a xr::Action<bool>,
    stick: &'a xr::Action<xr::Vector2f>,
) -> xr::Binding<'a> {
    match kind {
        Kind::Aim => xr::Binding::new(aim, path),
        Kind::Select => xr::Binding::new(select, path),
        Kind::Menu => xr::Binding::new(menu, path),
        Kind::Back => xr::Binding::new(back, path),
        Kind::Stick => xr::Binding::new(stick, path),
    }
}
