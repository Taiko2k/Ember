//! The volume panel (TODO "Settings: component toggles"): a small floating glass pill left of
//! the launcher with a mute button, a speaker volume slider (0-100%) and a readout. It acts on
//! the desktop's default output device through the host (`audio.set_volume`, `audio.set_mute`,
//! panels/volume.rs) and shows the host's `Volume` signal. It follows the dashboard (anchor
//! placement) and the grip moves it, like the keyboard (FEATURES 7.2): the grabbed point stays on
//! the laser at its grab distance. Turning it off in Settings hides it; turning it on puts it
//! back next to the launcher.

use glam::{Quat, Vec3};
use serde::Deserialize;
use ember_proto::{
    Button, Command, CommandId, CommandKind, Hand, Output, PanelDesc, PanelId, PanelUpdate, Placement, PointerKind, Pose, Poses, SoundCue,
};
use ember_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};

use crate::drag::{Drag, Tilt};
use crate::keyboard::Launcher;

pub const PANEL: PanelId = PanelId(21);
pub const SIGNAL: &str = "Volume";

const MM: f32 = 0.001;
/// Transparent margin around the pill (its anti-aliased edge).
const GUTTER: f32 = 12.0;
const PILL_H: f32 = 64.0;
const BTN: f32 = 48.0;
const TRACK_W: f32 = 200.0;
const VALUE_W: f32 = 64.0;
/// Space between the dock panel's left edge and this panel's right edge.
const DOCK_GAP_M: f32 = 0.004;
/// Default placement: further left of the dock than the gap alone, and a little below the
/// launcher island's centre (user preference after a headset test).
const DEFAULT_SHIFT_LEFT_M: f32 = 0.12;
const DEFAULT_DROP_M: f32 = 0.04;
/// Where the head sits in the anchor's frame when the dashboard opens (PLAN 6.4: the anchor
/// is 1.2 m in front of the head, yaw only), used to turn the default pose towards the user.
const HEAD_IN_ANCHOR: [f32; 3] = [0.0, 0.0, 1.2];
/// After a change here, the host's polls don't overwrite the shown value for this long.
const HOLD_NS: u64 = 2_000_000_000;

/// The host's `Volume` signal.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct Device {
    pub available: bool,
    pub volume: f32,
    pub muted: bool,
}

/// Where the dock is in the anchor's frame: its panel's left edge, the launcher island's
/// vertical centre, and its plane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dock {
    pub left: f32,
    pub center_y: f32,
    pub z: f32,
}

impl Dock {
    pub fn from_launcher(l: &Launcher, dock_left: f32, island_h_px: f32) -> Self {
        Dock { left: dock_left, center_y: l.bottom + island_h_px * MM * 0.5, z: l.z }
    }
}

pub struct VolumePanel {
    ui: Ui,
    enabled: bool,
    pub hover_haptics: bool,
    device: Option<Device>,
    /// What the panel shows (the device's state, or the user's newer change).
    pub value: f32,
    pub muted: bool,
    held_until: u64,
    button: Option<Id>,
    slider: Option<Id>,
    readout: Option<Id>,
    rebuild: bool,
    over_game: bool,
    hand: Option<Hand>,
    moved: Option<(Vec3, Quat)>,
    grab: Option<Drag>,
    sent: Option<(Pose, [f32; 2])>,
}

impl Default for VolumePanel {
    fn default() -> Self {
        Self::new()
    }
}

impl VolumePanel {
    pub fn new() -> Self {
        VolumePanel {
            ui: Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit),
            enabled: true,
            hover_haptics: true,
            device: None,
            value: 0.0,
            muted: false,
            held_until: 0,
            button: None,
            slider: None,
            readout: None,
            rebuild: true,
            over_game: false,
            hand: None,
            moved: None,
            grab: None,
            sent: None,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_theme(&mut self, toml: &str) {
        let changed = if toml.trim().is_empty() { self.ui.set_theme(Theme::default()) } else { self.ui.reload_theme(toml).unwrap_or(false) };
        if changed {
            self.release();
            self.rebuild = true;
            self.sent = None;
        }
    }

    pub fn set_over_game(&mut self, g: bool) {
        if g != self.over_game {
            self.over_game = g;
            self.rebuild = true;
        }
    }

    pub fn set_enabled(&mut self, on: bool) {
        if on == self.enabled {
            return;
        }
        self.enabled = on;
        self.release();
        // Turned on again: back next to the launcher.
        self.moved = None;
        self.rebuild = true;
    }

    /// Lets go of the pointer and any grab (overlay hidden, turned off, theme change).
    pub fn release(&mut self) {
        self.ui.pointer_leave();
        self.ui.pointer_up();
        self.hand = None;
        self.grab = None;
    }

    /// The host's `Volume` signal.
    pub fn set_device(&mut self, json: &str, now: u64) {
        let Ok(d) = serde_json::from_str::<Device>(json) else {
            ember_proto::guest::log_string(ember_proto::guest::LOG_WARN, format!("dashboard: bad Volume signal: {json}"));
            return;
        };
        let was_available = self.device.is_some_and(|d| d.available);
        self.device = Some(d);
        if d.available != was_available {
            self.rebuild = true;
        }
        if now < self.held_until || self.ui.dragging_slider() {
            return;
        }
        self.show(d.volume, d.muted);
    }

    fn show(&mut self, value: f32, muted: bool) {
        if muted != self.muted {
            self.muted = muted;
            self.rebuild = true;
        }
        self.value = value;
        if let Some(s) = self.slider {
            self.ui.set_slider(s, value.clamp(0.0, 1.0));
        }
        if let Some(r) = self.readout {
            self.ui.set_text(r, &readout(value));
        }
    }

    fn available(&self) -> bool {
        self.device.is_some_and(|d| d.available)
    }

    // ------------------------------------------------------------ input

    fn host(out: &mut Output, name: &str, args: serde_json::Value) {
        out.commands.push(Command { id: CommandId(0), kind: CommandKind::Host { name: name.into(), args_json: args.to_string() } });
    }

    fn feedback(&self, out: &mut Output, hand: Hand, click: bool) {
        let (strength, ms, cue) = if click { (0.3, 20, SoundCue::Click) } else { (0.15, 15, SoundCue::Hover) };
        if click || self.hover_haptics {
            out.commands.push(Command { id: CommandId(0), kind: CommandKind::Haptic { hand, strength, duration_ms: ms } });
        }
        out.commands.push(Command { id: CommandId(0), kind: CommandKind::Sound { hand, cue } });
    }

    pub fn pointer(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind, poses: Option<&Poses>, now: u64, out: &mut Output) {
        if let Some(g) = self.grab {
            if kind == PointerKind::Up(Button::Grip) && g.hand == hand {
                self.grab = None;
            }
            return;
        }
        if !self.enabled || (self.ui.dragging_slider() && self.hand != Some(hand)) {
            return;
        }
        let mut events = Vec::new();
        match kind {
            PointerKind::Enter | PointerKind::Move => {
                self.hand = Some(hand);
                events = self.ui.pointer_move(x, y);
            }
            PointerKind::Leave => {
                if !self.ui.dragging_slider() {
                    self.hand = None;
                    events = self.ui.pointer_leave();
                }
            }
            PointerKind::Down(Button::Primary) => {
                self.hand = Some(hand);
                events = self.ui.pointer_move(x, y);
                events.extend(self.ui.pointer_down());
            }
            PointerKind::Up(Button::Primary) => {
                events = if x >= 0.0 { self.ui.pointer_move(x, y) } else { self.ui.pointer_leave() };
                events.extend(self.ui.pointer_up());
            }
            PointerKind::Down(Button::Grip) => self.begin_grab(hand, x, y, poses, now),
            _ => {}
        }
        for e in events {
            match e {
                ember_ui::Event::HoverChanged(Some(id)) if Some(id) == self.button || Some(id) == self.slider => self.feedback(out, hand, false),
                ember_ui::Event::Click(id) if Some(id) == self.button && self.available() => {
                    self.held_until = now.saturating_add(HOLD_NS);
                    let muted = !self.muted;
                    self.show(self.value, muted);
                    Self::host(out, "audio.set_mute", serde_json::json!({ "muted": muted }));
                    self.feedback(out, hand, true);
                }
                ember_ui::Event::SliderChanged(id, v) if Some(id) == self.slider && self.available() => {
                    self.held_until = now.saturating_add(HOLD_NS);
                    let v = (v * 100.0).round() / 100.0;
                    if v != self.value {
                        self.value = v;
                        if let Some(r) = self.readout {
                            self.ui.set_text(r, &readout(v));
                        }
                        Self::host(out, "audio.set_volume", serde_json::json!({ "volume": v }));
                    }
                }
                _ => {}
            }
        }
    }

    // ------------------------------------------------------------ moving it (grip)

    fn begin_grab(&mut self, hand: Hand, x: f32, y: f32, poses: Option<&Poses>, now_ns: u64) {
        let (Some(poses), Some((pose, size))) = (poses, self.sent) else { return };
        let grip_local = Vec3::new((x - size[0] * 0.5) * MM, (size[1] * 0.5 - y) * MM, 0.0);
        let Some(drag) = Drag::begin(poses, hand, Vec3::from(pose.pos), Quat::from_array(pose.rot), grip_local, Tilt::ToHead, now_ns) else { return };
        self.ui.pointer_leave();
        self.ui.pointer_up();
        self.grab = Some(drag);
    }

    /// Every update while grabbed: the grabbed point stays on the laser and the panel turns
    /// towards the head.
    pub fn follow(&mut self, poses: Option<&Poses>, now_ns: u64) {
        let (Some(g), Some(poses)) = (self.grab.as_mut(), poses) else { return };
        let Some((pos, rot)) = g.target(poses, now_ns) else { return };
        if self.moved.is_none() && pos.distance(g.p0) < 1e-4 && rot.angle_between(Quat::IDENTITY) < 1e-4 {
            return;
        }
        self.moved = Some((pos, rot));
    }

    pub fn grabbed(&self) -> bool {
        self.grab.is_some()
    }

    // ------------------------------------------------------------ drawing and panels

    fn build(&mut self) {
        let available = self.available();
        let ui = &mut self.ui;
        ui.clear();
        let mut glass = ui.theme().glass("default", if self.over_game { 1.0 } else { 0.0 });
        glass.radii = ember_proto::display::Radii::all(PILL_H * 0.5);
        let root = ui.root();
        let outer = ui.add(root, Div::new().pad(GUTTER));
        let pad = (PILL_H - BTN) * 0.5;
        let pill = ui.add(outer, Div::new().row().items(Align::CENTER).h(PILL_H).pad_ltrb(pad, 0.0, ui.dim("space.md"), 0.0).gap(ui.dim("space.sm")).glass(glass));
        let button = ui.button(pill, Div::new().size(BTN, BTN).radius(BTN * 0.5));
        let (icon, tint) = if self.muted { ("icon:volume-off", "accent") } else { ("icon:volume", "icon") };
        ui.icon(button, icon, ui.dim("icon.sm"), Some(tint));
        let track = ui.add(pill, Div::new().w(TRACK_W).row().items(Align::CENTER));
        let slider = ui.slider(track, 0.0, 1.0, 0.01, self.value.clamp(0.0, 1.0));
        let value = ui.add(pill, Div::new().w(VALUE_W).center());
        let text = if available { readout(self.value) } else { "—".into() };
        let readout = ui.label(value, &text, "readout");
        self.button = Some(button);
        self.slider = Some(slider);
        self.readout = Some(readout);
        self.rebuild = false;
    }

    fn default_pose(dock: &Dock, size: [f32; 2]) -> Pose {
        let x = dock.left - DOCK_GAP_M - DEFAULT_SHIFT_LEFT_M - size[0] * MM * 0.5;
        let pos = Vec3::new(x, dock.center_y - DEFAULT_DROP_M, dock.z);
        let rot = crate::drag::facing(pos, Vec3::from_array(HEAD_IN_ANCHOR), crate::drag::Tilt::ToHead);
        Pose { pos: pos.to_array(), rot: rot.to_array() }
    }

    fn pose(&self, dock: &Dock, size: [f32; 2]) -> Pose {
        match self.moved {
            Some((p, r)) => Pose { pos: p.to_array(), rot: r.to_array() },
            None => Self::default_pose(dock, size),
        }
    }

    /// Panel updates for this update; `dock` is `None` until the dock has a layout.
    pub fn output(&mut self, dock: Option<Dock>, out: &mut Output) {
        if !self.enabled {
            if self.sent.take().is_some() {
                out.panels.push(PanelUpdate::Remove { id: PANEL });
            }
            return;
        }
        let Some(dock) = dock else { return };
        if self.rebuild && !self.ui.dragging_slider() {
            let pointer = self.hand;
            self.build();
            if pointer.is_none() {
                self.ui.pointer_leave();
            }
        }
        let dl = self.ui.update().cloned().or_else(|| self.sent.is_none().then(|| self.ui.current().cloned()).flatten());
        if let Some(dl) = dl {
            let pose = self.pose(&dock, dl.size);
            if self.sent.is_none_or(|(_, s)| s != dl.size) {
                out.panels.push(PanelUpdate::Set {
                    id: PANEL,
                    desc: PanelDesc { width_m: dl.size[0] * MM, placement: Placement::Anchor(pose), display: dl.clone(), interactive: true, accepts: Vec::new() },
                });
                self.sent = Some((pose, dl.size));
            } else {
                out.panels.push(PanelUpdate::Display { id: PANEL, display: dl });
            }
        }
        if let Some((pose, size)) = self.sent {
            let want = self.pose(&dock, size);
            if want != pose {
                out.panels.push(PanelUpdate::Place { id: PANEL, placement: Placement::Anchor(want) });
                self.sent = Some((want, size));
            }
        }
    }

    #[cfg(test)]
    pub fn sent_pose(&self) -> Option<(Pose, [f32; 2])> {
        self.sent
    }

    #[cfg(test)]
    pub fn center_of(&mut self, what: &str) -> Option<(f32, f32)> {
        self.ui.layout();
        let id = match what {
            "button" => self.button?,
            _ => self.slider?,
        };
        let r = self.ui.rect(id);
        Some((r.x + r.w * 0.5, r.y + r.h * 0.5))
    }

    #[cfg(test)]
    pub fn slider_x(&mut self, fraction: f32) -> Option<(f32, f32)> {
        self.ui.layout();
        let r = self.ui.rect(self.slider?);
        Some((r.x + r.w * fraction, r.y + r.h * 0.5))
    }
}

fn readout(v: f32) -> String {
    format!("{}%", (v * 100.0).round() as i32)
}
