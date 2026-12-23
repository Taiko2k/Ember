//! The agent orb in the host (PLAN "Orb design"): underworld-orb drawn into the lasers' projection
//! pass (depth-tested against the window and panel occluders), placed relative to the dashboard
//! anchor (above and right, about 1.1 m from the head), grabbable with the trigger or grip, and remembered.
//! The animation state comes from the agent, the voice level and the approval state.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

use ash::vk;
use glam::{Mat4, Quat, Vec3};
use underworld_orb::{DeviceContext, Hit, Orb, OrbConfig, ReloadJob, State, View};

use crate::input::hints::{Button, Hints, Way};
use crate::agent::AgentState;

/// Default offset from the anchor (x right, y up, z towards the user), metres: just right of the
/// flat window row (1.6 m wide, centre z = -0.35, y = +0.08), level with its upper part, 3 cm in front of it.
pub const DEFAULT_OFFSET: Vec3 = Vec3::new(0.86, 0.28, -0.32);

pub fn settings_path() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config/underworld/orb.json")
}

pub fn load_offset(path: &Path) -> Option<Vec3> {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let o = Vec3::new(v["x"].as_f64()? as f32, v["y"].as_f64()? as f32, v["z"].as_f64()? as f32);
    o.is_finite().then_some(o)
}

pub fn save_offset(path: &Path, o: Vec3) {
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(path, serde_json::json!({ "x": o.x, "y": o.y, "z": o.z }).to_string());
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GrabButton {
    Trigger,
    Grip,
}

/// The laser is on the orb. `busy`: the agent can be stopped.
pub fn hints(busy: bool, out: &mut Hints) {
    out.add(Button::A, Way::Press, if busy { "Stop agent" } else { "" });
    out.add(Button::Trigger, Way::Press, "Move");
    out.add(Button::Grip, Way::Press, "Move");
}

struct Grab {
    hand: usize,
    button: GrabButton,
    /// Orb centre in the hand's aim frame.
    local: Vec3,
}

pub struct OrbHost {
    pub orb: Orb,
    /// Offset from the anchor, in the anchor's frame.
    pub offset: Vec3,
    pub center: Vec3,
    grab: Option<Grab>,
    saved: PathBuf,
    reload: Option<Receiver<Result<ReloadJob, String>>>,
    reload_again: bool,
    pub last_state: &'static str,
}

impl OrbHost {
    /// # Safety
    /// The device must have dynamic rendering and multiview (the host's does) and outlive this.
    pub unsafe fn new(ctx: &DeviceContext, color: vk::Format, depth: vk::Format, orb_dir: &Path) -> Result<Self, String> {
        let mut cfg = OrbConfig::new(color, depth);
        cfg.view_count = 2;
        cfg.reverse_z = false;
        let theme = orb_dir.join("orb-theme.toml");
        let shaders = orb_dir.join("shaders");
        cfg.theme_path = theme.is_file().then_some(theme);
        cfg.shader_dir = shaders.is_dir().then_some(shaders);
        let orb = unsafe { Orb::new(ctx, cfg)? };
        if let Some(e) = orb.last_error() {
            log::error!("[orb] override files at startup: {e} (built-in version in use)");
        }
        let saved = settings_path();
        let offset = load_offset(&saved).unwrap_or(DEFAULT_OFFSET);
        log::info!("[orb] ready, offset from the anchor {offset:?}");
        Ok(Self { orb, offset, center: Vec3::ZERO, grab: None, saved, reload: None, reload_again: false, last_state: "idle" })
    }

    /// Pose from the anchor; call every frame before drawing / hit testing.
    pub fn place(&mut self, anchor: Option<(Vec3, Quat)>) {
        let Some((p, r)) = anchor else { return };
        self.center = p + r * self.offset;
        let _ = self.orb.set_pose(Mat4::from_rotation_translation(r, self.center));
    }

    pub fn hit(&self, origin: Vec3, dir: Vec3) -> Option<Hit> {
        self.orb.hit_test(origin, dir)
    }

    pub fn grabbing(&self) -> Option<usize> {
        self.grab.as_ref().map(|g| g.hand)
    }

    /// While `hand` moves it.
    pub fn held_hints(&self, hand: usize, busy: bool, out: &mut Hints) {
        let Some(grab) = self.grab.as_ref().filter(|g| g.hand == hand) else { return };
        out.add(Button::A, Way::Press, if busy { "Stop agent" } else { "" });
        out.release(if grab.button == GrabButton::Trigger { Button::Trigger } else { Button::Grip }, "Place");
    }

    pub fn begin_grab(&mut self, hand: usize, button: GrabButton, hand_pose: (Vec3, Quat)) {
        let local = hand_pose.1.inverse() * (self.center - hand_pose.0);
        self.grab = Some(Grab { hand, button, local });
    }

    pub fn release_grab(&mut self, hand: usize, button: GrabButton) {
        if self.grab.as_ref().is_some_and(|g| g.hand == hand && g.button == button) {
            self.end_grab();
        }
    }

    /// While grabbed: follow the hand; updates `offset`.
    pub fn update_grab(&mut self, hand_pose: (Vec3, Quat), anchor: Option<(Vec3, Quat)>) {
        let (Some(g), Some((ap, ar))) = (&self.grab, anchor) else { return };
        let world = hand_pose.0 + hand_pose.1 * g.local;
        self.offset = ar.inverse() * (world - ap);
    }

    pub fn end_grab(&mut self) {
        if self.grab.take().is_some() {
            save_offset(&self.saved, self.offset);
            log::info!("[orb] placed at offset {:?} (saved)", self.offset);
        }
    }

    /// Animation state: voice level while listening, else the agent's state.
    pub fn drive(&mut self, now: f64, listening: Option<f32>, agent: AgentState, pulses: u32) {
        self.orb.set_time(now);
        let (state, name) = match (listening, agent) {
            (Some(level), _) => (State::Listening { level }, "listening"),
            (None, AgentState::Idle) => (State::Idle, "idle"),
            (None, AgentState::Thinking) => (State::Thinking, "thinking"),
            (None, AgentState::Working) => (State::Working, "working"),
            (None, AgentState::WaitingApproval) => (State::WaitingApproval, "waiting_approval"),
            (None, AgentState::Done) => (State::Done, "done"),
            (None, AgentState::Error) => (State::Error, "error"),
        };
        self.orb.set_state(state);
        self.last_state = name;
        for _ in 0..pulses.min(4) {
            self.orb.pulse();
        }
    }

    /// The watcher saw a change under the orb's theme / shader files: prepare off-thread.
    pub fn changed(&mut self) {
        if self.reload.is_some() {
            self.reload_again = true;
            return;
        }
        let worker = self.orb.reload_worker();
        let (tx, rx) = mpsc::channel();
        self.reload = Some(rx);
        let _ = std::thread::Builder::new().name("orb-reload".into()).spawn(move || {
            let _ = tx.send(worker.prepare_reload());
        });
    }

    /// Between frames: install a prepared build. `serial` = the last completed submission.
    pub fn apply_ready(&mut self, serial: u64) {
        let Some(rx) = &self.reload else { return };
        let Ok(res) = rx.try_recv() else { return };
        self.reload = None;
        match res.and_then(|job| self.orb.apply_reload(job, serial)) {
            Ok(true) => log::info!("[orb] reload OK"),
            Ok(false) => log::info!("[orb] reload: nothing changed"),
            Err(e) => log::error!("[orb] reload FAILED (previous version stays in use): {e}"),
        }
        // One frame in flight and every frame waited on its fence: all uses are complete.
        unsafe { self.orb.retire_completed(serial) };
        if std::mem::take(&mut self.reload_again) {
            self.changed();
        }
    }

    /// Inside the lasers' rendering pass (view mask 0b11, formats as configured).
    pub fn draw(&self, cmd: vk::CommandBuffer, extent: vk::Extent2D, vps: &[Mat4; 2], eyes: [Vec3; 2]) {
        let views = [View { view_proj: vps[0], eye: eyes[0] }, View { view_proj: vps[1], eye: eyes[1] }];
        // SAFETY: called inside the lasers' pass, whose attachments and view mask the orb was built for.
        unsafe { self.orb.record_draw(cmd, extent, &views) };
    }
}
