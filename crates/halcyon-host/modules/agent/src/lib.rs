//! The agent module (PLAN "Priority track: voice and in-app iteration"):
//! - the live transcript widget near the right controller (partials, level meter, target name,
//!   final text after release, "Cancelled");
//! - the speech bubbles of the chosen agent to its orb's right (user right/warm, agent left, tool chips, short
//!   thinking summaries, approval bubbles with Allow / Deny); newest at the bottom, the older
//!   ones fade, scroll to read back;
//! - a label at each orb: which model it is, whether requests go to it, and what it is doing;
//! - the stop button above and slightly left of the orb while the agent works.
//!
//! In (`Topic::Bridge` BusSignals from the host): `Voice` (widget state JSON), `Agent` (for
//! each agent that is on: state, busy, bubbles), `OrbPose` (`{id: [x, y, z]}` from the anchor). Out: panels, `CommandKind::Host`
//! (`agent.stop`, `agent.approve`) and `CommandKind::Haptic` for hover and clicks.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use halcyon_proto::display::Fill;
use halcyon_proto::hints::{Button as HintButton, Hint, SET_CALL, SetHints, Way};
use halcyon_proto::guest::{LOG_INFO, LOG_WARN, Module, log_string};
use halcyon_proto::{
    Button, Capability, Command, CommandId, CommandKind, Event, Hand, Init, ModuleInfo, Output, PanelDesc, PanelId, PanelUpdate, Placement,
    PointerKind, Pose, StateEnvelope, Topic, Update, abi,
};
use halcyon_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};

pub const TRANSCRIPT: PanelId = PanelId(1);
pub const BUBBLES: PanelId = PanelId(2);
pub const STOP: PanelId = PanelId(3);
/// The label of the agent with slot n is panel LABELS + n.
pub const LABELS: u32 = 10;
const STATE_VERSION: u32 = 2;

/// Metres per panel pixel of the bubbles / stop panels, and their sizes in px.
const MM_PER_PX: f32 = 0.0011;
const BUBBLES_SIZE: [f32; 2] = [420.0, 640.0];
/// Metres per panel pixel of a label.
const LABEL_MM: f32 = 0.0008;
/// The badge with the model's name below a label: its height and the gap above it, px.
const MODEL_H: f32 = 32.0;
const MODEL_GAP: f32 = 6.0;
const TRANSCRIPT_W: f32 = 540.0;
const TRANSCRIPT_MM: f32 = 0.00066;
/// The transcript widget in the right controller's aim frame: above and a little ahead.
const TRANSCRIPT_POSE: Pose = Pose { pos: [0.0, 0.11, -0.12], rot: [0.0, 0.0, 0.0, 1.0] };
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
struct VoiceView {
    phase: String,
    target: String,
    text: String,
    note: String,
    level: f32,
    mode: Option<String>,
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
struct BubbleView {
    id: u64,
    kind: String,
    text: String,
    resolved: Option<bool>,
    request_id: Option<String>,
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
struct AgentView {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    slot: u32,
    #[serde(default)]
    selected: bool,
    /// A request waits until another agent is done.
    #[serde(default)]
    waiting: bool,
    /// The conversation is only here, and can be forgotten.
    #[serde(default)]
    forgets: bool,
    /// Which model answers, if that is worth saying.
    #[serde(default)]
    model: Option<String>,
    state: String,
    busy: bool,
    pending_approval: bool,
    bubbles: Vec<BubbleView>,
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct State {
    theme: String,
    voice: VoiceView,
    agents: Vec<AgentView>,
    orbs: BTreeMap<String, [f32; 3]>,
    /// The agents whose orbs are being moved.
    #[serde(default)]
    held: Vec<String>,
    /// Where the panels around each orb look: they only turn to the user while it is moved.
    #[serde(default)]
    facing: BTreeMap<String, [f32; 3]>,
    /// The last bubble that was on show, by agent.
    #[serde(default)]
    read: BTreeMap<String, u64>,
    visible: bool,
}

#[derive(Deserialize)]
struct Team {
    agents: Vec<AgentView>,
}

impl State {
    /// The one that is talked to.
    fn agent(&self) -> Option<&AgentView> {
        self.agents.iter().find(|a| a.selected)
    }

    fn orb(&self) -> Option<[f32; 3]> {
        self.orbs.get(&self.agent()?.id).copied()
    }

    /// What the label says after the name; empty when there is nothing to say.
    fn status(&self, a: &AgentView) -> &'static str {
        let unread = a.bubbles.last().is_some_and(|b| self.read.get(&a.id).is_none_or(|r| *r < b.id));
        match a.state.as_str() {
            _ if a.pending_approval => "Needs approval",
            _ if a.waiting => "Waiting",
            "error" => "Stopped",
            _ if a.busy => "Working",
            _ if unread && !a.selected => "New reply",
            _ => "",
        }
    }
}

/// Two letters at most, as a sign for the model.
fn sign(name: &str) -> String {
    match name {
        "Codex" => "Cx".into(),
        "Claude" => "Cl".into(),
        other => other.chars().take(1).collect(),
    }
}

/// A model's name for its badge: without the publisher and what says nothing.
fn short_model(name: &str) -> String {
    let n = name.rsplit('/').next().unwrap_or(name);
    let n = n.strip_suffix(":latest").unwrap_or(n);
    if n.chars().count() > 24 { n.chars().take(23).chain(['…']).collect() } else { n.into() }
}

#[derive(Clone, Debug, PartialEq)]
enum Btn {
    Allow(String),
    Deny(String),
    Stop,
    Forget,
}

struct Panel {
    ui: Ui,
    shown: bool,
    size: [f32; 2],
    pose: Option<Placement>,
    buttons: Vec<(Id, Btn)>,
    hand: Option<Hand>,
}

impl Panel {
    fn new(size: PanelSize) -> Self {
        Panel { ui: Ui::new(Theme::default(), Fonts::embedded(), size), shown: false, size: [0.0; 2], pose: None, buttons: Vec::new(), hand: None }
    }
}

pub struct AgentModule {
    st: State,
    transcript: Panel,
    bubbles: Panel,
    stop: Panel,
    /// By slot, with what each says: name, status, whether it is the chosen one, model.
    labels: BTreeMap<u32, (Panel, Option<(String, &'static str, bool, String)>)>,
    rebuild: [bool; 3],
    full: bool,
    bubble_scroll: Option<(Id, Id)>,
    bubble_scroll_from_bottom: f32,
    /// Where the transcript widget floats (re-aimed at the head every frame while shown).
    transcript_place: Placement,
    viewer: Viewer,
}

/// Where the user's head is, from the anchor: what the panels around an orb turn to while it is moved. It
/// follows the head at ease and ignores small movements, so that text stays still to read.
struct Viewer {
    at: [f32; 3],
    seen: bool,
    moving: bool,
}

impl Viewer {
    /// The usual place of the head, until poses arrive.
    const START: Viewer = Viewer { at: [0.0, 0.4, 0.9], seen: false, moving: false };

    fn follow(&mut self, head: [f32; 3], dt_ms: f32) {
        let away = [0, 1, 2].map(|i| head[i] - self.at[i]);
        let far = away.iter().map(|d| d * d).sum::<f32>().sqrt();
        // A jump, such as when the dashboard is placed anew.
        if !self.seen || far > 0.6 {
            *self = Viewer { at: head, seen: true, moving: false };
            return;
        }
        self.moving = far > if self.moving { 0.01 } else { 0.06 };
        if self.moving {
            ease(&mut self.at, head, dt_ms);
        }
    }
}

fn ease(at: &mut [f32; 3], to: [f32; 3], dt_ms: f32) {
    let part = 1.0 - (-dt_ms.clamp(0.0, 100.0) / 120.0).exp();
    [0, 1, 2].into_iter().for_each(|i| at[i] += (to[i] - at[i]) * part);
}

/// `head` in the frame of `anchor`.
fn from_anchor(anchor: Pose, head: [f32; 3]) -> [f32; 3] {
    let d = [0, 1, 2].map(|i| head[i] - anchor.pos[i]);
    let [x, y, z, w] = anchor.rot;
    let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    // The inverse rotation: v + 2w(q x v) + 2q x (q x v), with q negated.
    let q = [-x, -y, -z];
    let t = cross(q, d).map(|c| 2.0 * c);
    let u = cross(q, t);
    [0, 1, 2].map(|i| d[i] + w * t[i] + u[i])
}

/// The turn about +y that points the front (+z) of something at `from` to `to`.
fn yaw_to(from: [f32; 3], to: [f32; 3]) -> f32 {
    (to[0] - from[0]).atan2(to[2] - from[2])
}

/// `right`, `up` and `ahead` (towards the viewer) from `at`, for someone it is turned to with `yaw`.
fn beside(at: [f32; 3], yaw: f32, right: f32, up: f32, ahead: f32) -> [f32; 3] {
    let (sin, cos) = yaw.sin_cos();
    [at[0] + cos * right + sin * ahead, at[1] + up, at[2] - sin * right + cos * ahead]
}

fn upright(pos: [f32; 3], yaw: f32) -> Placement {
    let (sin, cos) = (yaw * 0.5).sin_cos();
    Placement::Anchor(Pose { pos, rot: [0.0, sin, 0.0, cos] })
}

/// The bubbles: their left edge `gap` to the right of the orb, as the viewer sees it, and the
/// panel turned about that edge until its middle faces the viewer.
fn bubbles_place(orb: [f32; 3], viewer: [f32; 3], gap: f32, up: f32, half_width: f32) -> Placement {
    let to_orb = yaw_to(orb, viewer);
    let edge = beside(orb, to_orb, gap, up, 0.0);
    let yaw = yaw_to(beside(edge, to_orb, half_width, 0.0, 0.0), viewer);
    upright(beside(edge, yaw, half_width, 0.0, 0.0), yaw)
}

fn style(ui: &Ui, name: &str, size: f32) -> halcyon_ui::TextStyle {
    let mut s = ui.text_style(name);
    s.size = size;
    s
}

/// A point above and ahead of the aim pose, turned (yaw only) to face the head.
fn billboard(hand: Pose, head: Pose) -> Pose {
    let [x, y, z, w] = hand.rot;
    // aim forward = q * (0, 0, -1)
    let fwd = [-(2.0 * (x * z + w * y)), -(2.0 * (y * z - w * x)), -(1.0 - 2.0 * (x * x + y * y))];
    let pos = [hand.pos[0] + fwd[0] * 0.14, hand.pos[1] + fwd[1] * 0.14 + 0.13, hand.pos[2] + fwd[2] * 0.14];
    let (dx, dz) = (head.pos[0] - pos[0], head.pos[2] - pos[2]);
    let yaw = dx.atan2(dz); // rotation about +y that turns +z towards the head
    let (s, c) = ((yaw * 0.5).sin(), (yaw * 0.5).cos());
    Pose { pos, rot: [0.0, s, 0.0, c] }
}

impl AgentModule {
    pub fn new() -> Self {
        AgentModule {
            st: State { visible: true, ..Default::default() },
            transcript: Panel::new(PanelSize::Fit),
            bubbles: Panel::new(PanelSize::Fixed(BUBBLES_SIZE[0], BUBBLES_SIZE[1])),
            stop: Panel::new(PanelSize::Fit),
            labels: BTreeMap::new(),
            rebuild: [true; 3],
            full: true,
            bubble_scroll: None,
            bubble_scroll_from_bottom: 0.0,
            transcript_place: Placement::Hand(Hand::Right, TRANSCRIPT_POSE),
            viewer: Viewer::START,
        }
    }

    fn apply_theme(&mut self) {
        self.labels.values_mut().for_each(|l| l.1 = None);
        for panel in [&mut self.transcript, &mut self.bubbles, &mut self.stop].into_iter().chain(self.labels.values_mut().map(|l| &mut l.0)) {
            let r = if self.st.theme.trim().is_empty() { Ok(panel.ui.set_theme(Theme::default())) } else { panel.ui.reload_theme(&self.st.theme) };
            if let Err(e) = r {
                log_string(LOG_WARN, format!("agent: theme rejected: {e}"));
            }
        }
        self.rebuild = [true; 3];
    }

    // ------------------------------------------------------------ transcript widget

    fn transcript_wanted(&self) -> bool {
        self.st.visible && self.st.voice.phase != "hidden" && !self.st.voice.phase.is_empty()
    }

    fn build_transcript(&mut self) {
        let v = self.st.voice.clone();
        let ui = &mut self.transcript.ui;
        ui.clear();
        let root = ui.root();
        let pad = ui.dim("space.lg");
        let card = Div::new().col().w(TRANSCRIPT_W).pad(pad).gap(12.0).card(ui.theme(), 1.0).radius(ui.dim("radius.xl"));
        let card = ui.add(root, card);
        let (dot, head) = match v.phase.as_str() {
            "recording" => (ui.color("danger"), if v.mode.as_deref() == Some("agent") { "Listening to you" } else { "Dictating" }),
            "transcribing" => (ui.color("primary"), "Transcribing"),
            "final" => (ui.color("success"), "Sent"),
            "empty" => (ui.color("text_dim"), "Nothing heard"),
            "cancelled" => (ui.color("text_dim"), "Cancelled"),
            _ => (ui.color("danger"), "Voice"),
        };
        let header = ui.add(card, Div::new().row().items(Align::CENTER).gap(10.0));
        ui.add(header, Div::new().size(16.0, 16.0).radius(8.0).fill(Fill::Solid(dot)));
        let st = style(ui, "label", 22.0);
        ui.label_styled(header, head, st, 0.0, false);
        if !v.target.is_empty() && v.phase != "cancelled" {
            let mut st = style(ui, "label", 22.0);
            st.color = ui.color("primary");
            ui.label_styled(header, &format!("→ {}", v.target), st, 0.0, false);
        }
        if v.phase == "recording" {
            let meter = ui.add(card, Div::new().row().gap(5.0).items(Align::CENTER));
            let on = (v.level * 24.0).round() as usize;
            for i in 0..24 {
                let c = if i < on { if i > 18 { ui.color("danger") } else { ui.color("primary") } } else { ui.color("outline") };
                ui.add(meter, Div::new().size(16.0, 8.0).radius(4.0).fill(Fill::Solid(c)));
            }
        }
        if v.phase != "cancelled" {
            let (text, dim) = if v.text.is_empty() {
                (if v.phase == "recording" { "…" } else { "" }.to_string(), true)
            } else {
                (v.text.clone(), v.phase == "recording")
            };
            if !text.is_empty() {
                let mut st = style(ui, "body", 26.0);
                if dim {
                    st.color = ui.color("text_variant");
                }
                ui.label_styled(card, &text, st, 0.0, true);
            }
        }
        if !v.note.is_empty() {
            let mut st = style(ui, "help", 20.0);
            st.color = ui.color("text_dim");
            ui.label_styled(card, &v.note, st, 0.0, true);
        }
    }

    // ------------------------------------------------------------ bubbles

    fn build_bubbles(&mut self) {
        let list = self.st.agent().map(|a| a.bubbles.as_slice()).unwrap_or_default();
        let ui = &mut self.bubbles.ui;
        ui.clear();
        self.bubbles.buttons.clear();
        let root = ui.root();
        let stack = ui.add(root, Div::new().col().size(BUBBLES_SIZE[0], BUBBLES_SIZE[1]));
        ui.add(stack, Div::new().grow(1.0)); // bottom-aligns short conversations
        let (scroll, content) = ui.scroll_list(stack, Div::new().w(BUBBLES_SIZE[0]));
        let col = ui.add(content, Div::new().col().gap(10.0).pad(6.0));
        for (i, bub) in list.iter().enumerate() {
            let age = list.len() - 1 - i;
            let fade = (1.0 - 0.3 * age.saturating_sub(3) as f32).max(0.7);
            let text_len = bub.text.chars().count() as f32;
            let w = (text_len * 12.0 + 44.0).clamp(130.0, 330.0);
            match bub.kind.as_str() {
                "user" => {
                    let fill = Fill::Solid(ui.color("primary").with_alpha(0.26 * fade));
                    let border = ui.color("primary").with_alpha(0.7 * fade);
                    let row = ui.add(col, Div::new().row().w(BUBBLES_SIZE[0] - 12.0).items(Align::FLEX_END));
                    ui.add(row, Div::new().grow(1.0));
                    let bx = ui.add(row, Div::new().w(w).pad_xy(18.0, 12.0).radii([22.0, 22.0, 6.0, 22.0]).fill(fill).border(1.5, border));
                    let mut st = style(ui, "body", 22.0);
                    st.color = st.color.with_alpha(fade);
                    ui.label_styled(bx, &bub.text, st, 0.0, true);
                }
                "agent" => {
                    let fill = Fill::Solid(ui.color("raised").with_alpha(0.94 * fade));
                    let border = ui.color("outline").with_alpha(fade);
                    let bx = ui.add(col, Div::new().w(w.max(190.0)).pad_xy(18.0, 12.0).radii([22.0, 22.0, 22.0, 6.0]).fill(fill).border(1.5, border));
                    let mut st = style(ui, "body", 22.0);
                    st.color = st.color.with_alpha(fade);
                    ui.label_styled(bx, &bub.text, st, 0.0, true);
                }
                "thinking" => {
                    let mut st = style(ui, "help", 19.0);
                    st.color = ui.color("text_dim").with_alpha(fade);
                    let bx = ui.add(col, Div::new().w(BUBBLES_SIZE[0] - 40.0).pad_xy(14.0, 2.0));
                    ui.label_styled(bx, &format!("thinking: {}", bub.text), st, 0.0, true);
                }
                "tool" => {
                    let failed = bub.resolved == Some(false);
                    let fill = Fill::Solid(ui.color("raised").with_alpha(0.8 * fade));
                    let chip = ui.add(col, Div::new().row().items(Align::CENTER).gap(8.0).pad_xy(12.0, 6.0).radius(16.0).fill(fill));
                    let dot = if failed { ui.color("danger") } else { ui.color("primary") };
                    ui.add(chip, Div::new().size(8.0, 8.0).radius(4.0).fill(Fill::Solid(dot.with_alpha(fade))));
                    let mut st = style(ui, "label", 18.0);
                    st.color = ui.color("text_variant").with_alpha(fade);
                    ui.label_styled(chip, &bub.text, st, 0.0, false);
                }
                "approval" => {
                    let amber = ui.color("primary");
                    let bx = Div::new().col().w(BUBBLES_SIZE[0] - 24.0).gap(10.0).pad(16.0).card(ui.theme(), 1.0).radius(ui.dim("radius.xl")).border(1.5, amber);
                    let bx = ui.add(col, bx);
                    let st = style(ui, "body", 21.0);
                    ui.label_styled(bx, &bub.text, st, 0.0, true);
                    match (bub.resolved, bub.request_id.clone()) {
                        (None, Some(rid)) => {
                            let row = ui.add(bx, Div::new().row().gap(12.0));
                            for (label, btn, primary) in [("Allow", Btn::Allow(rid.clone()), true), ("Deny", Btn::Deny(rid), false)] {
                                let (f, hf) = if primary {
                                    (Fill::Solid(ui.color("primary").with_alpha(0.9)), Fill::Solid(ui.color("primary")))
                                } else {
                                    (Fill::Solid(ui.color("outline")), Fill::Solid(ui.color("separator")))
                                };
                                let bt = ui.button(row, Div::new().w(120.0).h(44.0).radius(22.0).fill(f).hover(hf));
                                let mut st = style(ui, "button", 21.0);
                                if primary {
                                    st.color = ui.color("on_primary");
                                }
                                ui.label_styled(bt, label, st, 0.0, false);
                                self.bubbles.buttons.push((bt, btn));
                            }
                        }
                        (Some(ok), _) => {
                            let mut st = style(ui, "help", 19.0);
                            st.color = if ok { ui.color("success") } else { ui.color("text_dim") };
                            ui.label_styled(bx, if ok { "Allowed" } else { "Denied" }, st, 0.0, false);
                        }
                        _ => {}
                    }
                }
                "note" => {
                    let mut st = style(ui, "help", 19.0);
                    st.color = ui.color("text_dim").with_alpha(fade);
                    let bx = ui.add(col, Div::new().pad_xy(14.0, 2.0));
                    ui.label_styled(bx, &bub.text, st, 0.0, false);
                }
                _ => {
                    let fill = Fill::Solid(ui.color("danger").with_alpha(0.2 * fade));
                    let bx = ui.add(col, Div::new().w(w.max(150.0)).pad_xy(16.0, 10.0).radius(18.0).fill(fill));
                    let st = style(ui, "body", 20.0);
                    ui.label_styled(bx, &bub.text, st, 0.0, true);
                }
            }
        }
        ui.layout();
        let max = (ui.rect(content).h - ui.rect(scroll).h).max(0.0);
        let offset = (max - self.bubble_scroll_from_bottom).max(0.0);
        ui.set_scroll(scroll, offset);
        self.bubble_scroll_from_bottom = max - offset;
        self.bubble_scroll = Some((scroll, content));
    }

    fn build_stop(&mut self) {
        let ui = &mut self.stop.ui;
        ui.clear();
        self.stop.buttons.clear();
        let root = ui.root();
        if !self.st.agent().is_some_and(|a| a.busy || a.waiting) {
            // Nothing to stop: here the local agent's conversation is ended.
            let hover = ui.fill("press_fill");
            let size = ui.dim("agent_stop.size");
            let bt = ui.button(root, Div::new().row().items(Align::CENTER).h(size * 0.75).pad_xy(18.0, 0.0).card(ui.theme(), 1.0).radius(size * 0.375).hover(hover));
            let st = style(ui, "body", 20.0);
            ui.label_styled(bt, "Forget", st, 0.0, false);
            self.stop.buttons.push((bt, Btn::Forget));
            return;
        }
        let hf = Fill::Solid(ui.color("danger").with_alpha(0.55));
        let size = ui.dim("agent_stop.size");
        let disc = Div::new().size(size, size).center().card(ui.theme(), 1.0).radius(size * 0.5).hover(hf);
        let bt = ui.button(root, disc);
        let icon = ui.dim("agent_stop.icon");
        let sq = Fill::Solid(ui.color("text"));
        ui.add(bt, Div::new().size(icon, icon).radius(6.0).fill(sq));
        self.stop.buttons.push((bt, Btn::Stop));
    }

    /// A pill below the orb: the agent's sign, its name and its status. The chosen one is outlined.
    /// Below it is a badge with the model, if there is one.
    fn build_label(panel: &mut Panel, name: &str, status: &str, selected: bool, model: &str) {
        let ui = &mut panel.ui;
        ui.clear();
        let root = ui.root();
        let col = ui.add(root, Div::new().col().items(Align::CENTER).gap(MODEL_GAP));
        let mut pill = Div::new().row().items(Align::CENTER).gap(10.0).pad_xy(10.0, 7.0).card(ui.theme(), 1.0).radius(24.0);
        if selected {
            pill = pill.border(2.0, ui.color("primary"));
        }
        let pill = ui.add(col, pill);
        let (fill, ink) = if selected { ("primary", "on_primary") } else { ("outline", "text") };
        let disc = Div::new().size(34.0, 34.0).center().radius(17.0).fill(Fill::Solid(ui.color(fill)));
        let disc = ui.add(pill, disc);
        let mut st = style(ui, "label", 17.0);
        st.color = ui.color(ink);
        ui.label_styled(disc, &sign(name), st, 0.0, false);
        let st = style(ui, "label", 20.0);
        ui.label_styled(pill, name, st, 0.0, false);
        if !status.is_empty() {
            let mut st = style(ui, "help", 18.0);
            st.color = ui.color(match status {
                "Needs approval" | "New reply" => "primary",
                "Stopped" => "danger",
                _ => "text_dim",
            });
            ui.label_styled(pill, status, st, 0.0, false);
        }
        ui.add(pill, Div::new().size(4.0, 1.0));
        if !model.is_empty() {
            let badge = Div::new().row().items(Align::CENTER).h(MODEL_H).pad_xy(12.0, 0.0).card(ui.theme(), 1.0).radius(MODEL_H * 0.5);
            let badge = ui.add(col, badge);
            let mut st = style(ui, "label", 16.0);
            st.color = ui.color("text_variant");
            ui.label_styled(badge, model, st, 0.0, false);
        }
    }

    // ------------------------------------------------------------ input

    fn cmd(&mut self, kind: CommandKind) -> Command {
        // Id 0: no result wanted.
        Command { id: CommandId(0), kind }
    }

    fn haptic(&mut self, hand: Hand, strength: f32, ms: u32, out: &mut Output) {
        let c = self.cmd(CommandKind::Haptic { hand, strength, duration_ms: ms });
        out.commands.push(c);
    }

    fn pointer(&mut self, which: PanelId, hand: Hand, x: f32, y: f32, kind: PointerKind, out: &mut Output) {
        let panel = if which == BUBBLES { &mut self.bubbles } else { &mut self.stop };
        let mut events = Vec::new();
        match kind {
            PointerKind::Enter | PointerKind::Move => {
                panel.hand = Some(hand);
                events = panel.ui.pointer_move(x, y);
            }
            PointerKind::Leave => {
                if panel.hand.is_none_or(|h| h == hand) {
                    panel.hand = None;
                    events = panel.ui.pointer_leave();
                }
            }
            PointerKind::Down(Button::Primary) => {
                panel.hand = Some(hand);
                panel.ui.pointer_move(x, y);
                events = panel.ui.pointer_down();
            }
            PointerKind::Up(Button::Primary) => {
                if x >= 0.0 {
                    panel.ui.pointer_move(x, y);
                } else {
                    panel.ui.pointer_leave();
                }
                events = panel.ui.pointer_up();
            }
            PointerKind::Scroll { dy, .. } if which == BUBBLES => {
                if let Some((scroll, content)) = self.bubble_scroll {
                    let offset = panel.ui.scroll_offset(scroll);
                    panel.ui.set_scroll(scroll, offset + dy);
                    self.bubble_scroll_from_bottom = (panel.ui.rect(content).bottom() - panel.ui.rect(scroll).bottom()).max(0.0);
                }
            }
            _ => {}
        }
        let buttons = panel.buttons.clone();
        let whose = self.st.agent().map(|a| a.id.clone()).unwrap_or_default();
        let mut hover_haptic = false;
        let mut clicks: Vec<Btn> = Vec::new();
        for e in events {
            match e {
                halcyon_ui::Event::HoverChanged(Some(id)) if buttons.iter().any(|(b, _)| *b == id) => hover_haptic = true,
                halcyon_ui::Event::Click(id) => {
                    if let Some((_, b)) = buttons.iter().find(|(b, _)| *b == id) {
                        clicks.push(b.clone());
                    }
                }
                _ => {}
            }
        }
        if hover_haptic {
            self.haptic(hand, 0.12, 12, out);
        }
        for b in clicks {
            self.haptic(hand, 0.3, 25, out);
            let (name, args) = match b {
                Btn::Forget => ("agent.forget", serde_json::json!({ "agent": whose }).to_string()),
                Btn::Stop => ("agent.stop", serde_json::json!({ "agent": whose }).to_string()),
                Btn::Allow(id) => ("agent.approve", serde_json::json!({ "agent": whose, "id": id, "allow": true }).to_string()),
                Btn::Deny(id) => ("agent.approve", serde_json::json!({ "agent": whose, "id": id, "allow": false }).to_string()),
            };
            let c = self.cmd(CommandKind::Host { name: name.into(), args_json: args });
            out.commands.push(c);
        }
    }

    /// What is around an orb turns to the user while that is moved, and otherwise stays as it is.
    fn turn(&mut self, dt_ms: f32) {
        let State { orbs, held, facing, visible, .. } = &mut self.st;
        facing.retain(|id, _| orbs.contains_key(id));
        if !self.viewer.seen || !*visible {
            return;
        }
        for id in orbs.keys() {
            let at = facing.entry(id.clone()).or_insert(self.viewer.at);
            if held.contains(id) {
                ease(at, self.viewer.at, dt_ms);
            }
        }
    }

    // ------------------------------------------------------------ output

    fn flush(&mut self, out: &mut Output) {
        let orb = self.st.orb();
        let (talked, busy) = self.st.agent().map_or((false, false), |a| (!a.bubbles.is_empty(), a.busy || a.waiting || a.forgets));
        let bubbles_wanted = self.st.visible && orb.is_some() && talked;
        let stop_wanted = self.st.visible && orb.is_some() && busy;
        let transcript_wanted = self.transcript_wanted();
        let live = self.viewer.at;
        let viewer = self.st.agent().and_then(|a| self.st.facing.get(&a.id)).copied().unwrap_or(live);
        let bub_place = orb.map(|o| {
            let ui = &self.bubbles.ui;
            // The host uses the panel centre; the theme's offset is that of a panel hung there.
            let half_width = BUBBLES_SIZE[0] * MM_PER_PX * 0.5;
            bubbles_place(o, viewer, ui.dim("agent_chat.offset_x_m") - half_width, ui.dim("agent_chat.offset_y_m"), half_width)
        });
        let stop_place = orb.map(|o| {
            let (ui, yaw) = (&self.stop.ui, yaw_to(o, viewer));
            upright(beside(o, yaw, ui.dim("agent_stop.offset_x_m"), ui.dim("agent_stop.offset_y_m"), 0.0), yaw)
        });
        let tr_place = Some(self.transcript_place);

        if self.rebuild[0] && transcript_wanted {
            self.build_transcript();
            self.rebuild[0] = false;
        }
        if self.rebuild[1] && bubbles_wanted {
            self.build_bubbles();
            self.rebuild[1] = false;
        }
        if bubbles_wanted && let Some((id, last)) = self.st.agent().and_then(|a| Some((a.id.clone(), a.bubbles.last()?.id))) {
            self.st.read.insert(id, last);
        }
        if self.rebuild[2] && stop_wanted {
            self.build_stop();
            self.rebuild[2] = false;
        }
        let full = self.full;
        let sync = |panel: &mut Panel, id: PanelId, wanted: bool, place: Option<Placement>, width_of: &dyn Fn([f32; 2]) -> f32, interactive: bool, out: &mut Output| {
            if !wanted {
                if panel.shown {
                    panel.shown = false;
                    panel.pose = None;
                    out.panels.push(PanelUpdate::Remove { id });
                }
                return;
            }
            let Some(place) = place else { return };
            let dl = panel.ui.update().cloned().or_else(|| if !panel.shown || full { panel.ui.current().cloned() } else { None });
            match dl {
                Some(dl) => {
                    if !panel.shown || full || dl.size != panel.size {
                        panel.shown = true;
                        panel.size = dl.size;
                        panel.pose = Some(place);
                        out.panels.push(PanelUpdate::Set {
                            id,
                            desc: PanelDesc { width_m: width_of(dl.size), placement: place, display: dl, interactive, accepts: Vec::new() },
                        });
                    } else {
                        out.panels.push(PanelUpdate::Display { id, display: dl });
                    }
                }
                None => {}
            }
            if panel.shown && panel.pose != Some(place) {
                panel.pose = Some(place);
                out.panels.push(PanelUpdate::Place { id, placement: place });
            }
        };
        sync(&mut self.transcript, TRANSCRIPT, transcript_wanted, tr_place, &|s| s[0] * TRANSCRIPT_MM, false, out);
        sync(&mut self.bubbles, BUBBLES, bubbles_wanted, bub_place, &|s| s[0] * MM_PER_PX, true, out);
        sync(&mut self.stop, STOP, stop_wanted, stop_place, &|s| s[0] * MM_PER_PX, true, out);
        for a in &self.st.agents {
            self.labels.entry(a.slot).or_insert_with(|| {
                let mut panel = Panel::new(PanelSize::Fit);
                if !self.st.theme.trim().is_empty() {
                    // A theme that is rejected was reported by apply_theme.
                    let _ = panel.ui.reload_theme(&self.st.theme);
                }
                (panel, None)
            });
        }
        for (slot, (panel, says)) in &mut self.labels {
            let a = self.st.agents.iter().find(|a| a.slot == *slot);
            let at = a.and_then(|a| self.st.orbs.get(&a.id));
            let wanted = self.st.visible && at.is_some();
            if let Some(a) = a.filter(|_| wanted) {
                let now = (a.name.clone(), self.st.status(a), a.selected, a.model.as_deref().map(short_model).unwrap_or_default());
                if says.as_ref() != Some(&now) {
                    Self::build_label(panel, &now.0, now.1, now.2, &now.3);
                    *says = Some(now);
                }
            }
            let ui = &panel.ui;
            let viewer = a.and_then(|a| self.st.facing.get(&a.id)).copied().unwrap_or(live);
            // The panel is placed by its middle: with a badge the pill stays where it is.
            let lower = if a.is_some_and(|a| a.model.is_some()) { (MODEL_H + MODEL_GAP) * 0.5 * LABEL_MM } else { 0.0 };
            let place = at.map(|&o| {
                let yaw = yaw_to(o, viewer);
                upright(beside(o, yaw, 0.0, ui.dim("agent_label.offset_y_m") - lower, ui.dim("agent_label.offset_z_m")), yaw)
            });
            sync(panel, PanelId(LABELS + slot), wanted, place, &|s| s[0] * LABEL_MM, false, out);
        }
        if self.full {
            // For the control legend; the transcript takes no input.
            for (panel, scrolls) in [(BUBBLES, true), (STOP, false)] {
                let mut hints = [HintButton::Trigger, HintButton::A].map(|b| Hint::new(b, Way::Press, "Press")).to_vec();
                hints.extend(scrolls.then(|| Hint::new(HintButton::Stick, Way::UpDown, "Scroll")));
                let args_json = serde_json::to_string(&SetHints { panel: panel.0, hints }).unwrap_or_default();
                out.commands.push(Command { id: CommandId(0), kind: CommandKind::Host { name: SET_CALL.into(), args_json } });
            }
        }
        self.full = false;
    }
}

impl Default for AgentModule {
    fn default() -> Self {
        Self::new()
    }
}

impl Module for AgentModule {
    fn init(init: &Init) -> (Self, ModuleInfo) {
        log_string(LOG_INFO, format!("agent: init as {:?} ({})", init.module, init.name));
        let info = ModuleInfo {
            name: "agent".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            state_version: STATE_VERSION,
            subscriptions: vec![Topic::Overlay, Topic::Bridge, Topic::Theme, Topic::Frames, Topic::Poses],
            capabilities: vec![Capability::Other("agent".into())],
        };
        (AgentModule::new(), info)
    }

    fn update(&mut self, u: &Update) -> Option<Output> {
        let mut out = Output::default();
        if let (Some(po), true) = (&u.poses, self.transcript_wanted()) {
            if let Some(hand) = po.hands[1] {
                self.transcript_place = Placement::Stage(billboard(hand, po.head));
            }
        }
        if let Some((po, anchor)) = u.poses.as_ref().and_then(|p| Some((p, p.anchor?))) {
            self.viewer.follow(from_anchor(anchor, po.head.pos), u.dt_ms);
        }
        for ev in &u.events {
            match ev {
                Event::Theme(t) => {
                    if *t != self.st.theme || self.full {
                        self.st.theme = t.clone();
                        self.apply_theme();
                    }
                }
                Event::OverlayVisible(v) => {
                    self.st.visible = *v;
                    self.rebuild = [true; 3];
                }
                Event::BusSignal { name, body } => match name.as_str() {
                    "Voice" => match serde_json::from_str::<VoiceView>(body) {
                        Ok(v) => {
                            if v != self.st.voice {
                                self.st.voice = v;
                                self.rebuild[0] = true;
                            }
                        }
                        Err(e) => log_string(LOG_WARN, format!("agent: Voice: {e}")),
                    },
                    "Agent" => match serde_json::from_str::<Team>(body) {
                        Ok(v) => {
                            if v.agents != self.st.agents {
                                let old = std::mem::replace(&mut self.st.agents, v.agents);
                                let old = old.iter().find(|a| a.selected);
                                let new = self.st.agent();
                                let end = |a: Option<&AgentView>| a.map(|a| (a.id.clone(), a.bubbles.last().map(|b| b.id)));
                                if end(old) != end(new) {
                                    self.bubble_scroll_from_bottom = 0.0;
                                }
                                let changed = old.map(|a| (&a.id, &a.bubbles)) != new.map(|a| (&a.id, &a.bubbles));
                                self.rebuild[1] |= changed;
                                self.rebuild[2] = true;
                                // An agent that is switched on again counts its bubbles from one.
                                let on = &self.st.agents;
                                self.st.read.retain(|id, _| on.iter().any(|a| a.id == *id));
                            }
                        }
                        Err(e) => log_string(LOG_WARN, format!("agent: Agent: {e}")),
                    },
                    "OrbPose" => {
                        if let Ok(v) = serde_json::from_str(body) {
                            self.st.orbs = v;
                        }
                    }
                    "OrbHeld" => self.st.held = serde_json::from_str(body).unwrap_or_default(),
                    _ => {}
                },
                Event::Pointer { panel, hand, x, y, kind } if *panel == BUBBLES || *panel == STOP => self.pointer(*panel, *hand, *x, *y, *kind, &mut out),
                _ => {}
            }
        }
        self.turn(u.dt_ms);
        self.flush(&mut out);
        (!out.is_empty()).then_some(out)
    }

    fn save(&self) -> StateEnvelope {
        StateEnvelope { version: STATE_VERSION, body: halcyon_proto::encode(&serde_json::to_string(&self.st).unwrap_or_default()).unwrap_or_default() }
    }

    fn restore(&mut self, s: StateEnvelope) -> Result<(), i32> {
        match s.version {
            STATE_VERSION => {
                let text: String = halcyon_proto::decode(&s.body).map_err(|_| abi::RESTORE_BAD_BYTES)?;
                self.st = serde_json::from_str(&text).map_err(|_| abi::RESTORE_BAD_BYTES)?;
            }
            _ => return Err(abi::RESTORE_UNSUPPORTED_VERSION),
        }
        self.apply_theme();
        self.rebuild = [true; 3];
        self.full = true;
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
halcyon_proto::export_module!(AgentModule);

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(name: &str, body: &str) -> Event {
        Event::BusSignal { name: name.into(), body: body.into() }
    }

    fn upd(m: &mut AgentModule, events: Vec<Event>) -> Option<Output> {
        m.update(&Update { events, ..Default::default() })
    }

    const ORBS: &str = r#"{"codex":[0.9,0.5,0.1],"claude":[0.9,0.28,0.1]}"#;

    /// Codex as given and chosen, and Claude with a finished reply.
    fn team(a: AgentView) -> String {
        let codex = AgentView { id: "codex".into(), name: "Codex".into(), selected: true, ..a };
        let reply = BubbleView { id: 7, kind: "agent".into(), text: "Done.".into(), ..Default::default() };
        let claude = AgentView { id: "claude".into(), name: "Claude".into(), slot: 1, bubbles: vec![reply], ..Default::default() };
        serde_json::json!({ "agents": [codex, claude] }).to_string()
    }

    #[test]
    fn each_orb_has_a_label_and_only_the_chosen_agent_its_bubbles() {
        let mut m = AgentModule::new();
        let o = upd(&mut m, vec![sig("OrbPose", ORBS), sig("Agent", &team(AgentView::default()))]).unwrap();
        let shown = |o: &Output| o.panels.iter().filter_map(|p| if let PanelUpdate::Set { id, .. } = p { Some(id.0) } else { None }).collect::<Vec<_>>();
        assert_eq!(shown(&o), [LABELS, LABELS + 1]);
        assert_eq!(m.labels[&0].1, Some(("Codex".into(), "", true, String::new())));
        assert_eq!(m.labels[&1].1, Some(("Claude".into(), "New reply", false, String::new())));
        // Claude is chosen: its reply is on show and read, also after that.
        let swap = |on: &str| {
            let mut v: serde_json::Value = serde_json::from_str(&team(AgentView::default())).unwrap();
            v["agents"].as_array_mut().unwrap().iter_mut().for_each(|a| a["selected"] = (a["id"] == on).into());
            v.to_string()
        };
        let o = upd(&mut m, vec![sig("Agent", &swap("claude"))]).unwrap();
        assert!(shown(&o).contains(&BUBBLES.0));
        let o = upd(&mut m, vec![sig("Agent", &swap("codex"))]).unwrap();
        assert!(o.panels.iter().any(|p| matches!(p, PanelUpdate::Remove { id: BUBBLES })));
        assert_eq!(m.labels[&1].1, Some(("Claude".into(), "", false, String::new())));
        // Switched off: the label goes with the orb.
        let o = upd(&mut m, vec![sig("OrbPose", r#"{"codex":[0.9,0.5,0.1]}"#)]).unwrap();
        assert!(o.panels.iter().any(|p| matches!(p, PanelUpdate::Remove { id } if id.0 == LABELS + 1)));
    }

    /// The front of a placed panel, and its middle.
    fn front(p: &Placement) -> ([f32; 3], [f32; 3]) {
        let Placement::Anchor(p) = p else { panic!("{p:?}") };
        let (s, c) = (p.rot[1], p.rot[3]);
        ([2.0 * s * c, 0.0, 1.0 - 2.0 * s * s], p.pos)
    }

    #[test]
    fn everything_around_an_orb_faces_the_head_wherever_the_orb_is() {
        let head = [0.1, 0.4, 0.9];
        for orb in [[0.86, 0.28, -0.32], [-1.0, 0.0, 0.0], [1.2, 0.2, 0.9], [-1.2, 0.2, 0.9], [0.2, 0.3, 2.2], [0.1, 0.0, -0.5]] {
            let mut m = AgentModule::new();
            let (sin, cos) = (0.35f32).sin_cos();
            // The anchor stands somewhere in the room, turned.
            let anchor = Pose { pos: [1.0, 1.1, -2.0], rot: [0.0, sin, 0.0, cos] };
            let (s2, c2) = (0.7f32).sin_cos();
            let stage = [1.0 + c2 * head[0] + s2 * head[2], 1.1 + head[1], -2.0 - s2 * head[0] + c2 * head[2]];
            let poses = halcyon_proto::Poses { head: Pose { pos: stage, rot: [0.0, 0.0, 0.0, 1.0] }, anchor: Some(anchor), ..Default::default() };
            let body = team(AgentView { busy: true, bubbles: vec![BubbleView { id: 1, kind: "agent".into(), text: "Hi".into(), ..Default::default() }], ..Default::default() });
            let events = vec![sig("OrbPose", &serde_json::json!({ "codex": orb }).to_string()), sig("Agent", &body)];
            let o = m.update(&Update { events, poses: Some(poses), dt_ms: 11.0, ..Default::default() }).unwrap();
            let mut seen = Vec::new();
            for p in &o.panels {
                let PanelUpdate::Set { id, desc } = p else { continue };
                let (z, at) = front(&desc.placement);
                let to = [head[0] - at[0], head[2] - at[2]];
                let facing = (z[0] * to[0] + z[2] * to[1]) / to[0].hypot(to[1]);
                assert!(facing > 0.95, "{orb:?} panel {id:?}: {facing}");
                if *id == BUBBLES {
                    // On the right of the orb for someone who looks at it, and clear of it.
                    let look = [orb[0] - head[0], orb[2] - head[2]];
                    let side = [at[0] - orb[0], at[2] - orb[2]];
                    let right = (-look[1] * side[0] + look[0] * side[1]) / look[0].hypot(look[1]);
                    assert!(right > 0.3, "{orb:?}: {right}");
                }
                seen.push(id.0);
            }
            assert!([BUBBLES.0, STOP.0, LABELS].iter().all(|p| seen.contains(p)), "{seen:?}");
        }
    }

    #[test]
    fn they_only_turn_while_the_orb_is_moved() {
        let mut m = AgentModule::new();
        let bubble = BubbleView { id: 1, kind: "agent".into(), text: "Hi".into(), ..Default::default() };
        let body = team(AgentView { bubbles: vec![bubble], ..Default::default() });
        let mut frames = |head: [f32; 3], events: Vec<Event>| {
            let poses = halcyon_proto::Poses { head: Pose { pos: head, rot: [0.0, 0.0, 0.0, 1.0] }, anchor: Some(Pose { pos: [0.0; 3], rot: [0.0, 0.0, 0.0, 1.0] }), ..Default::default() };
            m.update(&Update { events, poses: Some(poses.clone()), dt_ms: 11.0, ..Default::default() });
            (0..200).for_each(|_| drop(m.update(&Update { poses: Some(poses.clone()), dt_ms: 11.0, ..Default::default() })));
            (m.bubbles.pose.clone().unwrap(), m.labels[&0].0.pose.clone().unwrap(), m.labels[&1].0.pose.clone().unwrap())
        };
        let first = frames([0.0, 0.4, 0.9], vec![sig("OrbPose", ORBS), sig("Agent", &body)]);
        assert_eq!(frames([1.5, 0.4, 0.9], vec![]), first, "the user walks about");
        let moved = frames([1.5, 0.4, 0.9], vec![sig("OrbHeld", r#"["codex"]"#)]);
        assert!(moved.0 != first.0 && moved.1 != first.1);
        assert_eq!(moved.2, first.2, "not those of another agent");
        let (z, at) = front(&moved.0);
        let to = [1.5 - at[0], 0.9 - at[2]];
        assert!((z[0] * to[0] + z[2] * to[1]) / to[0].hypot(to[1]) > 0.99);
        assert_eq!(frames([-1.0, 0.4, 0.9], vec![sig("OrbHeld", "[]")]), moved, "let go, it stays");
    }

    #[test]
    fn a_badge_says_which_model_it_is() {
        assert_eq!(["gemma4:12b", "llava:latest", "hf.co/Someone/Qwen3.8-27B-GGUF:Q4_K_M"].map(short_model), ["gemma4:12b", "llava", "Qwen3.8-27B-GGUF:Q4_K_M"]);
        assert_eq!(short_model(&"x".repeat(40)).chars().count(), 24);
        let mut m = AgentModule::new();
        let mut size = |model: Option<&str>| {
            upd(&mut m, vec![sig("OrbPose", ORBS), sig("Agent", &team(AgentView { model: model.map(Into::into), ..Default::default() }))]);
            m.labels[&0].0.size
        };
        let (without, with) = (size(None), size(Some("gemma4:12b")));
        assert!((with[1] - without[1] - MODEL_H - MODEL_GAP).abs() < 0.6, "{without:?} {with:?}");
    }

    #[test]
    fn panels_hold_still_for_small_movements_and_follow_larger_ones() {
        let mut v = Viewer::START;
        v.follow([0.0, 0.0, 1.0], 11.0);
        assert_eq!(v.at, [0.0, 0.0, 1.0]);
        v.follow([0.03, 0.0, 1.0], 11.0);
        assert_eq!(v.at, [0.0, 0.0, 1.0]);
        v.follow([0.3, 0.0, 1.0], 11.0);
        assert!(v.at[0] > 0.0 && v.at[0] < 0.1);
        (0..90).for_each(|_| v.follow([0.3, 0.0, 1.0], 11.0));
        assert!((v.at[0] - 0.3).abs() < 0.011);
        v.follow([2.0, 0.0, 1.0], 11.0);
        assert_eq!(v.at, [2.0, 0.0, 1.0]);
    }

    #[test]
    fn billboard_faces_the_head() {
        let hand = Pose { pos: [0.3, 1.2, -0.4], rot: [0.0, 0.0, 0.0, 1.0] };
        let head = Pose { pos: [0.0, 1.6, 0.0], rot: [0.0, 0.0, 0.0, 1.0] };
        let b = billboard(hand, head);
        assert!((b.pos[1] - 1.33).abs() < 1e-4);
        // +z of the panel points towards the head: x component negative (head is to the left).
        let (s, c) = (b.rot[1], b.rot[3]);
        let z_axis = [2.0 * s * c, 0.0, 1.0 - 2.0 * s * s];
        let to_head = [head.pos[0] - b.pos[0], head.pos[2] - b.pos[2]];
        assert!(z_axis[0] * to_head[0] + z_axis[2] * to_head[1] > 0.0);
    }

    #[test]
    fn transcript_appears_while_recording_and_hides() {
        let mut m = AgentModule::new();
        let o = upd(&mut m, vec![sig("Voice", r#"{"phase":"recording","target":"Agent","text":"hello","note":"","level":0.5,"mode":"agent"}"#)]).unwrap();
        assert!(matches!(&o.panels[0], PanelUpdate::Set { id: TRANSCRIPT, .. }));
        let o = upd(&mut m, vec![sig("Voice", r#"{"phase":"hidden","target":"","text":"","note":"","level":0.0,"mode":null}"#)]).unwrap();
        assert!(matches!(&o.panels[0], PanelUpdate::Remove { id: TRANSCRIPT }));
    }

    #[test]
    fn bubbles_scroll_to_both_ends_of_a_reply_taller_than_the_panel() {
        use halcyon_proto::display::Primitive;

        let mut m = AgentModule::new();
        let body = team(AgentView {
            bubbles: vec![
                BubbleView { id: 1, kind: "agent".into(), text: "Earlier reply".into(), ..Default::default() },
                BubbleView {
                    id: 2,
                    kind: "agent".into(),
                    text: format!("{}Last line", "A line in a long reply.\n".repeat(40)),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        upd(&mut m, vec![sig("OrbPose", ORBS), sig("Agent", &body)]).unwrap();
        let (scroll, content) = m.bubble_scroll.unwrap();
        let last_line_y = |m: &AgentModule| {
            m.bubbles.ui.current().unwrap().prims.iter().rev().find_map(|p| match p {
                Primitive::Text(run) => Some(run.origin[1]),
                _ => None,
            }).unwrap()
        };
        let bottom_line = last_line_y(&m);
        assert!(bottom_line > 0.0 && bottom_line < BUBBLES_SIZE[1]);
        assert!(m.bubbles.ui.scroll_offset(scroll) > 0.0);

        let wheel = |dy| Event::Pointer {
            panel: BUBBLES,
            hand: Hand::Right,
            x: 100.0,
            y: 300.0,
            kind: PointerKind::Scroll { dx: 0.0, dy },
        };
        upd(&mut m, vec![wheel(-10_000.0)]).unwrap();
        assert_eq!(m.bubbles.ui.scroll_offset(scroll), 0.0);
        assert!(last_line_y(&m) > BUBBLES_SIZE[1]);
        upd(&mut m, vec![wheel(30.0)]).unwrap();
        assert_eq!(m.bubbles.ui.scroll_offset(scroll), 30.0);
        upd(&mut m, vec![wheel(10_000.0)]).unwrap();
        assert!((last_line_y(&m) - bottom_line).abs() < 1e-4);
        assert_eq!(m.bubbles.ui.rect(content).bottom(), m.bubbles.ui.rect(scroll).bottom());
    }

    #[test]
    fn bubbles_stop_and_approval_commands() {
        let mut m = AgentModule::new();
        let body = team(serde_json::from_str(r#"{"state":"waiting_approval","busy":true,"pending_approval":true,"bubbles":[
            {"id":1,"kind":"user","text":"make the sky dimmer","resolved":null,"request_id":null},
            {"id":2,"kind":"tool","text":"editing env-params.toml","resolved":null,"request_id":null},
            {"id":3,"kind":"approval","text":"Allow: Restart PipeWire?","resolved":null,"request_id":"req1"}]}"#).unwrap());
        let o = upd(&mut m, vec![sig("OrbPose", ORBS), sig("Agent", &body)]).unwrap();
        let ids: Vec<_> = o.panels.iter().filter_map(|p| if let PanelUpdate::Set { id, .. } = p { Some(*id) } else { None }).collect();
        assert!(ids.contains(&BUBBLES) && ids.contains(&STOP));
        // Click the Allow button.
        let (allow, _) = m.bubbles.buttons[0].clone();
        let r = m.bubbles.ui.rect(allow);
        let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let hand = Hand::Right;
        let o = upd(
            &mut m,
            vec![
                Event::Pointer { panel: BUBBLES, hand, x, y, kind: PointerKind::Enter },
                Event::Pointer { panel: BUBBLES, hand, x, y, kind: PointerKind::Down(Button::Primary) },
                Event::Pointer { panel: BUBBLES, hand, x, y, kind: PointerKind::Up(Button::Primary) },
            ],
        )
        .unwrap();
        let host: Vec<_> = o.commands.iter().filter_map(|c| if let CommandKind::Host { name, args_json } = &c.kind { Some((name.clone(), args_json.clone())) } else { None }).collect();
        assert_eq!(host.len(), 1);
        assert_eq!(host[0].0, "agent.approve");
        assert!(host[0].1.contains("req1") && host[0].1.contains("true"));
        assert!(o.commands.iter().any(|c| matches!(c.kind, CommandKind::Haptic { .. })));
        // Stop button.
        let (stop, _) = m.stop.buttons[0].clone();
        let r = m.stop.ui.rect(stop);
        let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let o = upd(
            &mut m,
            vec![
                Event::Pointer { panel: STOP, hand, x, y, kind: PointerKind::Enter },
                Event::Pointer { panel: STOP, hand, x, y, kind: PointerKind::Down(Button::Primary) },
                Event::Pointer { panel: STOP, hand, x, y, kind: PointerKind::Up(Button::Primary) },
            ],
        )
        .unwrap();
        assert!(o.commands.iter().any(|c| matches!(&c.kind, CommandKind::Host { name, .. } if name == "agent.stop")));
    }
}
