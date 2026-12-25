//! The agents' orbs in the host, one for each agent that is on (PLAN "Orb design"): halcyon-orb drawn into the lasers' projection
//! pass (depth-tested against the window and panel occluders), placed relative to the dashboard
//! anchor (above and right, about 1.1 m from the head), grabbable with the trigger or grip, and remembered.
//! The animation state comes from the agent, the voice level and the approval state.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

use ash::vk;
use glam::{Mat4, Quat, Vec3};
use halcyon_orb::{DeviceContext, Hit, Orb, OrbConfig, ReloadJob, State, View};

use crate::input::hints::{Button, Hints, Way};
use crate::agent::{AgentSet, AgentState, Backend};

/// Default offset from the anchor (x right, y up, z towards the user), metres: just right of the
/// flat window row (1.6 m wide, centre z = -0.35, y = +0.08), level with its upper part, 3 cm in front of it.
pub const DEFAULT_OFFSET: Vec3 = Vec3::new(0.86, 0.28, -0.32);
/// A new orb goes this much below one that is in its place, and closer than `CLEAR` counts as that.
const NEXT: Vec3 = Vec3::new(0.0, -0.27, 0.0);
const CLEAR: f32 = 0.18;

pub fn settings_path() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config/halcyon/orb.json")
}

fn vec3(v: &serde_json::Value) -> Option<Vec3> {
    let o = Vec3::new(v["x"].as_f64()? as f32, v["y"].as_f64()? as f32, v["z"].as_f64()? as f32);
    o.is_finite().then_some(o)
}

fn read(path: &Path) -> serde_json::Value {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Where the orb of `b` goes: its own saved place, else the first free one from the place of the
/// only orb there used to be (`{x, y, z}` without a name), or the default.
fn place_for(saved: &serde_json::Value, b: Backend, taken: &[Vec3]) -> Vec3 {
    if let Some(o) = vec3(&saved[b.id()]) {
        return o;
    }
    let mut o = vec3(saved).unwrap_or(DEFAULT_OFFSET);
    while taken.iter().any(|t| t.distance(o) < CLEAR) {
        o += NEXT;
    }
    o
}

fn save_offset(path: &Path, b: Backend, o: Vec3) {
    let mut all = read(path);
    if !all.is_object() {
        all = serde_json::json!({});
    }
    all[b.id()] = serde_json::json!({ "x": o.x, "y": o.y, "z": o.z });
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(path, all.to_string());
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GrabButton {
    Trigger,
    Grip,
}

/// The laser is on the orb. `busy`: the agent can be stopped; `selected`: requests go to it.
pub fn hints(hand: usize, busy: bool, selected: bool, out: &mut Hints) {
    if hand == 1 && !selected {
        out.add(Button::B, Way::Double, "Choose agent");
    }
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

/// The orb of one agent.
pub struct OrbHost {
    pub backend: Backend,
    pub orb: Orb,
    /// Offset from the anchor, in the anchor's frame.
    pub offset: Vec3,
    pub center: Vec3,
    grab: Option<Grab>,
    saved: PathBuf,
    pub last_state: &'static str,
}

/// All orbs. They share their GPU objects, so that another one costs next to nothing.
pub struct Orbs {
    /// Never drawn: the others are its siblings.
    base: Orb,
    list: Vec<OrbHost>,
    saved: PathBuf,
    reload: Option<Receiver<Result<ReloadJob, String>>>,
    reload_again: bool,
}

impl Orbs {
    /// `views`: 2 inside the lasers' multiview pass, 1 for [`flat`](crate::gfx::orb_flat).
    ///
    /// # Safety
    /// The device must have dynamic rendering and multiview (the host's does) and outlive this.
    pub unsafe fn new(ctx: &DeviceContext, color: vk::Format, depth: vk::Format, orb_dir: &Path, views: u32) -> Result<Self, String> {
        let mut cfg = OrbConfig::new(color, depth);
        cfg.view_count = views;
        cfg.reverse_z = false;
        let theme = orb_dir.join("orb-theme.toml");
        let shaders = orb_dir.join("shaders");
        cfg.theme_path = theme.is_file().then_some(theme);
        cfg.shader_dir = shaders.is_dir().then_some(shaders);
        let base = unsafe { Orb::new(ctx, cfg)? };
        if let Some(e) = base.last_error() {
            log::error!("[orb] override files at startup: {e} (built-in version in use)");
        }
        Ok(Self { base, list: Vec::new(), saved: settings_path(), reload: None, reload_again: false })
    }

    /// One orb for each of these agents.
    pub fn sync(&mut self, want: AgentSet) {
        for o in self.list.iter_mut().filter(|o| !want.has(o.backend)) {
            o.end_grab();
        }
        // The GPU objects of the current build live on in `base`. A build that was replaced is
        // held there, too, until the GPU is done with it.
        self.list.retain(|o| want.has(o.backend));
        let saved = read(&self.saved);
        for b in want.iter() {
            if self.get(b).is_some() {
                continue;
            }
            let taken: Vec<Vec3> = self.list.iter().map(|o| o.offset).collect();
            let offset = place_for(&saved, b, &taken);
            log::info!("[orb] {}: offset from the anchor {offset:?}", b.label());
            self.list.push(OrbHost { backend: b, orb: self.base.sibling(), offset, center: Vec3::ZERO, grab: None, saved: self.saved.clone(), last_state: "idle" });
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &OrbHost> {
        self.list.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut OrbHost> {
        self.list.iter_mut()
    }

    pub fn get(&self, b: Backend) -> Option<&OrbHost> {
        self.list.iter().find(|o| o.backend == b)
    }

    pub fn get_mut(&mut self, b: Backend) -> Option<&mut OrbHost> {
        self.list.iter_mut().find(|o| o.backend == b)
    }

    /// The nearest one on a ray.
    pub fn hit(&self, origin: Vec3, dir: Vec3) -> Option<(Backend, Hit)> {
        self.list.iter().filter_map(|o| Some((o.backend, o.orb.hit_test(origin, dir)?))).min_by(|a, b| a.1.distance.total_cmp(&b.1.distance))
    }

    /// The one that `hand` moves.
    pub fn held(&self, hand: usize) -> Option<&OrbHost> {
        self.list.iter().find(|o| o.grabbing() == Some(hand))
    }

    pub fn grabbing(&self) -> bool {
        self.list.iter().any(|o| o.grab.is_some())
    }

    pub fn end_grabs(&mut self) {
        self.list.iter_mut().for_each(OrbHost::end_grab);
    }

    pub fn release_grab(&mut self, hand: usize, button: GrabButton) {
        self.list.iter_mut().for_each(|o| o.release_grab(hand, button));
    }

    /// The agents whose orbs are being moved, for the agent module.
    pub fn held_json(&self) -> String {
        serde_json::json!(self.list.iter().filter(|o| o.grab.is_some()).map(|o| o.backend.id()).collect::<Vec<_>>()).to_string()
    }

    /// Their offsets by agent, for the agent module.
    pub fn poses_json(&self) -> String {
        let all: serde_json::Map<_, _> = self.list.iter().map(|o| (o.backend.id().to_string(), serde_json::json!([o.offset.x, o.offset.y, o.offset.z]))).collect();
        serde_json::Value::Object(all).to_string()
    }

    /// The watcher saw a change under the orbs' theme / shader files: prepare off-thread.
    pub fn changed(&mut self) {
        if self.reload.is_some() {
            self.reload_again = true;
            return;
        }
        let worker = self.base.reload_worker();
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
        let res = res.and_then(|job| {
            for o in &mut self.list {
                o.orb.apply_reload(job.clone(), serial)?;
            }
            self.base.apply_reload(job, serial)
        });
        match res {
            Ok(true) => log::info!("[orb] reload OK"),
            Ok(false) => log::info!("[orb] reload: nothing changed"),
            Err(e) => log::error!("[orb] reload FAILED (previous version stays in use): {e}"),
        }
        // One frame in flight and every frame waited on its fence: all uses are complete.
        for o in self.list.iter_mut().map(|o| &mut o.orb).chain([&mut self.base]) {
            unsafe { o.retire_completed(serial) };
        }
        if std::mem::take(&mut self.reload_again) {
            self.changed();
        }
    }

    /// Inside the lasers' rendering pass (view mask 0b11, formats as configured).
    pub fn draw(&self, cmd: vk::CommandBuffer, extent: vk::Extent2D, vps: &[Mat4; 2], eyes: [Vec3; 2]) {
        let views = [View { view_proj: vps[0], eye: eyes[0] }, View { view_proj: vps[1], eye: eyes[1] }];
        // They glow over what is behind them: the farthest first.
        let mut order: Vec<&OrbHost> = self.list.iter().collect();
        order.sort_by(|a, b| b.center.distance_squared(eyes[0]).total_cmp(&a.center.distance_squared(eyes[0])));
        for o in order {
            // SAFETY: called inside the lasers' pass, whose attachments and view mask the orbs were built for.
            unsafe { o.orb.record_draw(cmd, extent, &views) };
        }
    }
}

impl OrbHost {
    /// Pose from the anchor; call every frame before drawing / hit testing.
    pub fn place(&mut self, anchor: Option<(Vec3, Quat)>) {
        let Some((p, r)) = anchor else { return };
        self.center = p + r * self.offset;
        let _ = self.orb.set_pose(Mat4::from_rotation_translation(r, self.center));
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
            save_offset(&self.saved, self.backend, self.offset);
            log::info!("[orb] {} placed at offset {:?} (saved)", self.backend.label(), self.offset);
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_orb_takes_a_free_place_and_a_saved_one_its_own() {
        let none = serde_json::Value::Null;
        assert_eq!(place_for(&none, Backend::Codex, &[]), DEFAULT_OFFSET);
        assert_eq!(place_for(&none, Backend::Claude, &[DEFAULT_OFFSET]), DEFAULT_OFFSET + NEXT);
        // The file of a single orb, as older versions wrote it.
        let old = serde_json::json!({ "x": 0.5, "y": 0.5, "z": 0.0 });
        assert_eq!(place_for(&old, Backend::Qwen, &[]), Vec3::new(0.5, 0.5, 0.0));
        let new = serde_json::json!({ "x": 0.5, "y": 0.5, "z": 0.0, "claude": { "x": 1.0, "y": 0.0, "z": 0.0 } });
        assert_eq!(place_for(&new, Backend::Claude, &[Vec3::X]), Vec3::X);
    }
}
