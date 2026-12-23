//! The agent module (PLAN "Priority track: voice and in-app iteration"):
//! - the live transcript widget near the right controller (partials, level meter, target name,
//!   final text after release, "Cancelled");
//! - the speech bubbles to the orb's right (user right/warm, agent left, tool chips, short
//!   thinking summaries, approval bubbles with Allow / Deny); newest at the bottom, the older
//!   ones fade, scroll to read back;
//! - the stop button above and slightly left of the orb while the agent works.
//!
//! In (`Topic::Bridge` BusSignals from the host): `Voice` (widget state JSON), `Agent` (state,
//! busy, bubbles JSON), `OrbPose` (`{x,y,z}` from the anchor). Out: panels, `CommandKind::Host`
//! (`agent.stop`, `agent.approve`) and `CommandKind::Haptic` for hover and clicks.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use underworld_proto::display::Fill;
use underworld_proto::hints::{Button as HintButton, Hint, SET_CALL, SetHints, Way};
use underworld_proto::guest::{LOG_INFO, LOG_WARN, Module, log_string};
use underworld_proto::{
    Button, Capability, Command, CommandId, CommandKind, Event, Hand, Init, ModuleInfo, Output, PanelDesc, PanelId, PanelUpdate, Placement,
    PointerKind, Pose, StateEnvelope, Topic, Update, abi,
};
use underworld_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};

pub const TRANSCRIPT: PanelId = PanelId(1);
pub const BUBBLES: PanelId = PanelId(2);
pub const STOP: PanelId = PanelId(3);
const STATE_VERSION: u32 = 1;

/// Metres per panel pixel of the bubbles / stop panels, and their sizes in px.
const MM_PER_PX: f32 = 0.0011;
const BUBBLES_SIZE: [f32; 2] = [420.0, 640.0];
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
    state: String,
    busy: bool,
    pending_approval: bool,
    bubbles: Vec<BubbleView>,
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct State {
    theme: String,
    voice: VoiceView,
    agent: AgentView,
    orb: Option<[f32; 3]>,
    visible: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Btn {
    Allow(String),
    Deny(String),
    Stop,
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
    rebuild: [bool; 3],
    full: bool,
    bubble_scroll: Option<(Id, Id)>,
    bubble_scroll_from_bottom: f32,
    /// Where the transcript widget floats (re-aimed at the head every frame while shown).
    transcript_place: Placement,
}

fn style(ui: &Ui, name: &str, size: f32) -> underworld_ui::TextStyle {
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
            rebuild: [true; 3],
            full: true,
            bubble_scroll: None,
            bubble_scroll_from_bottom: 0.0,
            transcript_place: Placement::Hand(Hand::Right, TRANSCRIPT_POSE),
        }
    }

    fn apply_theme(&mut self) {
        for panel in [&mut self.transcript, &mut self.bubbles, &mut self.stop] {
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
        let list = &self.st.agent.bubbles;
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
        let hf = Fill::Solid(ui.color("danger").with_alpha(0.55));
        let size = ui.dim("agent_stop.size");
        let disc = Div::new().size(size, size).center().card(ui.theme(), 1.0).radius(size * 0.5).hover(hf);
        let bt = ui.button(root, disc);
        let icon = ui.dim("agent_stop.icon");
        let sq = Fill::Solid(ui.color("text"));
        ui.add(bt, Div::new().size(icon, icon).radius(6.0).fill(sq));
        self.stop.buttons.push((bt, Btn::Stop));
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
        let mut hover_haptic = false;
        let mut clicks: Vec<Btn> = Vec::new();
        for e in events {
            match e {
                underworld_ui::Event::HoverChanged(Some(id)) if buttons.iter().any(|(b, _)| *b == id) => hover_haptic = true,
                underworld_ui::Event::Click(id) => {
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
                Btn::Stop => ("agent.stop", "{}".to_string()),
                Btn::Allow(id) => ("agent.approve", serde_json::json!({ "id": id, "allow": true }).to_string()),
                Btn::Deny(id) => ("agent.approve", serde_json::json!({ "id": id, "allow": false }).to_string()),
            };
            let c = self.cmd(CommandKind::Host { name: name.into(), args_json: args });
            out.commands.push(c);
        }
    }

    // ------------------------------------------------------------ output

    fn flush(&mut self, out: &mut Output) {
        let orb = self.st.orb;
        let bubbles_wanted = self.st.visible && orb.is_some() && !self.st.agent.bubbles.is_empty();
        let stop_wanted = self.st.visible && orb.is_some() && self.st.agent.busy;
        let transcript_wanted = self.transcript_wanted();
        let bub_place = orb.map(|o| {
            let ui = &self.bubbles.ui;
            let yaw = ui.dim("agent_chat.yaw_deg").to_radians();
            let (sin, cos) = yaw.sin_cos();
            let (half_sin, half_cos) = (yaw * 0.5).sin_cos();
            let half_width = BUBBLES_SIZE[0] * MM_PER_PX * 0.5;
            // The host uses the panel centre. Rotate it around the original left edge.
            Placement::Anchor(Pose {
                pos: [
                    o[0] + ui.dim("agent_chat.offset_x_m") + half_width * (cos - 1.0),
                    o[1] + ui.dim("agent_chat.offset_y_m"),
                    o[2] - half_width * sin,
                ],
                rot: [0.0, half_sin, 0.0, half_cos],
            })
        });
        let stop_place = orb.map(|o| {
            let ui = &self.stop.ui;
            let (sin, cos) = (ui.dim("agent_stop.yaw_deg").to_radians() * 0.5).sin_cos();
            Placement::Anchor(Pose {
                pos: [
                    o[0] + ui.dim("agent_stop.offset_x_m"),
                    o[1] + ui.dim("agent_stop.offset_y_m"),
                    o[2],
                ],
                rot: [0.0, sin, 0.0, cos],
            })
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
                    "Agent" => match serde_json::from_str::<AgentView>(body) {
                        Ok(v) => {
                            if v != self.st.agent {
                                if v.bubbles.last().map(|b| b.id) != self.st.agent.bubbles.last().map(|b| b.id) {
                                    self.bubble_scroll_from_bottom = 0.0;
                                }
                                self.rebuild[1] |= v.bubbles != self.st.agent.bubbles;
                                self.st.agent = v;
                                self.rebuild[2] = true;
                            }
                        }
                        Err(e) => log_string(LOG_WARN, format!("agent: Agent: {e}")),
                    },
                    "OrbPose" => {
                        if let Ok(v) = serde_json::from_str::<Value>(body) {
                            if let (Some(x), Some(y), Some(z)) = (v["x"].as_f64(), v["y"].as_f64(), v["z"].as_f64()) {
                                self.st.orb = Some([x as f32, y as f32, z as f32]);
                            }
                        }
                    }
                    _ => {}
                },
                Event::Pointer { panel, hand, x, y, kind } if *panel == BUBBLES || *panel == STOP => self.pointer(*panel, *hand, *x, *y, *kind, &mut out),
                _ => {}
            }
        }
        self.flush(&mut out);
        (!out.is_empty()).then_some(out)
    }

    fn save(&self) -> StateEnvelope {
        StateEnvelope { version: STATE_VERSION, body: underworld_proto::encode(&serde_json::to_string(&self.st).unwrap_or_default()).unwrap_or_default() }
    }

    fn restore(&mut self, s: StateEnvelope) -> Result<(), i32> {
        match s.version {
            STATE_VERSION => {
                let text: String = underworld_proto::decode(&s.body).map_err(|_| abi::RESTORE_BAD_BYTES)?;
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
underworld_proto::export_module!(AgentModule);

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(name: &str, body: &str) -> Event {
        Event::BusSignal { name: name.into(), body: body.into() }
    }

    fn upd(m: &mut AgentModule, events: Vec<Event>) -> Option<Output> {
        m.update(&Update { events, ..Default::default() })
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
        use underworld_proto::display::Primitive;

        let mut m = AgentModule::new();
        let body = serde_json::to_string(&AgentView {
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
        }).unwrap();
        upd(&mut m, vec![sig("OrbPose", r#"{"x":0.9,"y":0.5,"z":0.1}"#), sig("Agent", &body)]).unwrap();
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
        let body = r#"{"state":"waiting_approval","busy":true,"pending_approval":true,"bubbles":[
            {"id":1,"kind":"user","text":"make the sky dimmer","resolved":null,"request_id":null},
            {"id":2,"kind":"tool","text":"editing env-params.toml","resolved":null,"request_id":null},
            {"id":3,"kind":"approval","text":"Allow: Restart PipeWire?","resolved":null,"request_id":"req1"}]}"#;
        let o = upd(&mut m, vec![sig("OrbPose", r#"{"x":0.9,"y":0.5,"z":0.1}"#), sig("Agent", body)]).unwrap();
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
