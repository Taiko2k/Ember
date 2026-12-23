//! The VR keyboard (FEATURES 7): its button under the launcher's left end (7.1), the keyboard
//! centred under the launcher and leaning back 30° (7.2), graphite keycaps on a smoked tray
//! (7.3, 7.4), legends from the desktop keymap (7.5, the host's `Keymap` signal) and typing
//! into the focused dashboard window as evdev key codes through the extension's `KeyCode`
//! (7.6). Modifiers latch: tap Shift, then a key; the latch is released after that key.
//! Key sounds (7.5) wait for a sound output in the host.

use std::collections::BTreeMap;

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use underworld_proto::display::{Fill, Rgba, Stop};
use underworld_proto::{Button, Command, CommandId, CommandKind, Hand, Output, PanelDesc, PanelId, PanelUpdate, Placement, PointerKind, Pose, Poses, SoundCue, TextFocus};
use underworld_ui::{Div, Fonts, Id, PanelSize, Theme, Ui};

use crate::drag::{Drag, Tilt};

pub const BUTTON: PanelId = PanelId(2);
pub const KEYBOARD: PanelId = PanelId(3);

const MM: f32 = 0.001;
/// 7.1: the button island, its gutters (tooltip below), the mover band above it.
const BTN: f32 = 60.0;
const BTN_GUTTER: f32 = 40.0;
const MOVER_BAND: f32 = 35.0;
/// 7.2: the keyboard's top edge under the button, and its lean.
const KB_GAP: f32 = 20.0;
const LEAN_DEG: f32 = 30.0;
/// Transparent margin around the tray (its glow and the anti-aliased edge).
const KB_GUTTER: f32 = 20.0;
const AUTO_CLOSE_IDLE_NS: u64 = 2_000_000_000;

// ---------------------------------------------------------------- geometry (evdev codes)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mod {
    Shift,
    Ctrl,
    Alt,
    AltGr,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cap {
    /// Legends from the keymap.
    Char,
    /// A named key ("Esc", "Ctrl").
    Named(&'static str),
    /// An icon key (`icon:<name>`).
    Icon(&'static str),
    Space,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyDef {
    pub code: u32,
    pub units: f32,
    pub cap: Cap,
    pub modifier: Option<Mod>,
}

const fn ch(code: u32) -> KeyDef {
    KeyDef { code, units: 1.0, cap: Cap::Char, modifier: None }
}
const fn named(code: u32, units: f32, name: &'static str) -> KeyDef {
    KeyDef { code, units, cap: Cap::Named(name), modifier: None }
}
const fn icon(code: u32, units: f32, name: &'static str) -> KeyDef {
    KeyDef { code, units, cap: Cap::Icon(name), modifier: None }
}
const fn modk(code: u32, units: f32, cap: Cap, m: Mod) -> KeyDef {
    KeyDef { code, units, cap, modifier: Some(m) }
}

pub const CAPS_LOCK: u32 = 58;

/// The board: ANSI (US-style) or ISO (the key left of Z, Enter over two rows).
pub fn rows(iso: bool) -> Vec<Vec<KeyDef>> {
    let mut r0: Vec<KeyDef> = [41, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13].map(ch).to_vec();
    r0.push(icon(14, 2.0, "icon:backspace"));
    let mut r1 = vec![icon(15, 1.5, "icon:tab")];
    r1.extend([16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27].map(ch));
    let mut r2 = vec![icon(CAPS_LOCK, 1.75, "icon:caps")];
    r2.extend([30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40].map(ch));
    let shift = |u| modk(42, u, Cap::Icon("icon:shift"), Mod::Shift);
    let mut r3;
    if iso {
        r1.push(icon(28, 1.5, "icon:enter"));
        r2.push(ch(43));
        r2.push(icon(28, 1.25, "icon:enter"));
        r3 = vec![shift(2.0), ch(86)];
    } else {
        r1.push(KeyDef { units: 1.5, ..ch(43) });
        r2.push(icon(28, 2.25, "icon:enter"));
        r3 = vec![shift(3.0)];
    }
    r3.extend([44, 45, 46, 47, 48, 49, 50, 51, 52, 53].map(ch));
    r3.push(icon(103, 1.0, "icon:arrow-up"));
    r3.push(named(111, 1.0, "Del"));
    let r4 = vec![
        named(1, 1.0, "Esc"),
        modk(29, 1.5, Cap::Named("Ctrl"), Mod::Ctrl),
        modk(56, 1.5, Cap::Named("Alt"), Mod::Alt),
        KeyDef { code: 57, units: 6.5, cap: Cap::Space, modifier: None },
        modk(100, 1.5, Cap::Named("AltGr"), Mod::AltGr),
        icon(105, 1.0, "icon:arrow-left"),
        icon(108, 1.0, "icon:arrow-down"),
        icon(106, 1.0, "icon:arrow-right"),
    ];
    vec![r0, r1, r2, r3, r4]
}

// ---------------------------------------------------------------- keymap (host `Keymap` signal)

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Keymap {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub iso: bool,
    /// evdev code -> [base, shift, altgr].
    #[serde(default)]
    pub keys: BTreeMap<u32, [String; 3]>,
}

/// US legends until the host sends the desktop's keymap.
fn us_fallback() -> Keymap {
    let pairs: [(u32, &str, &str); 47] = [
        (41, "`", "~"), (2, "1", "!"), (3, "2", "@"), (4, "3", "#"), (5, "4", "$"), (6, "5", "%"),
        (7, "6", "^"), (8, "7", "&"), (9, "8", "*"), (10, "9", "("), (11, "0", ")"), (12, "-", "_"),
        (13, "=", "+"), (16, "q", "Q"), (17, "w", "W"), (18, "e", "E"), (19, "r", "R"), (20, "t", "T"),
        (21, "y", "Y"), (22, "u", "U"), (23, "i", "I"), (24, "o", "O"), (25, "p", "P"), (26, "[", "{"),
        (27, "]", "}"), (43, "\\", "|"), (30, "a", "A"), (31, "s", "S"), (32, "d", "D"), (33, "f", "F"),
        (34, "g", "G"), (35, "h", "H"), (36, "j", "J"), (37, "k", "K"), (38, "l", "L"), (39, ";", ":"),
        (40, "'", "\""), (44, "z", "Z"), (45, "x", "X"), (46, "c", "C"), (47, "v", "V"), (48, "b", "B"),
        (49, "n", "N"), (50, "m", "M"), (51, ",", "<"), (52, ".", ">"), (53, "/", "?"),
    ];
    Keymap {
        name: "English (US)".into(),
        iso: false,
        keys: pairs.iter().map(|(c, b, s)| (*c, [b.to_string(), s.to_string(), String::new()])).collect(),
    }
}

/// A letter key: its shift legend is just the upper case of the base.
fn is_letter(l: &[String; 3]) -> bool {
    let mut c = l[0].chars();
    matches!((c.next(), c.next()), (Some(ch), None) if ch.is_alphabetic()) && l[0].to_uppercase() == l[1]
}

// ---------------------------------------------------------------- the keyboard

/// What survives a reload.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Saved {
    pub open: bool,
    pub keymap_json: String,
    auto_opened: bool,
    focused_window: Option<String>,
    last_interaction_ns: Option<u64>,
}

/// A key pressed while the keyboard types into the dashboard itself (`Keyboard::set_capture`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Typed {
    Text(String),
    Backspace,
    Enter,
    Escape,
}

/// Where the launcher is, in the dashboard anchor's frame (metres): the island's left edge,
/// centre x and bottom edge, and the dock's plane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Launcher {
    pub left: f32,
    pub center_x: f32,
    pub bottom: f32,
    pub z: f32,
}


pub struct Keyboard {
    pub saved: Saved,
    /// FEATURES 7.1's round button under the launcher; off in the concept2 layout.
    pub show_button: bool,
    keymap: Keymap,
    btn_ui: Ui,
    kb_ui: Ui,
    btn_target: Option<Id>,
    btn_tip: Option<Id>,
    keys: Vec<(Id, KeyDef)>,
    hovered: Option<usize>,
    btn_hovered: bool,
    /// Key held down by the trigger (code, hand): sent pressed, released on Up.
    held: Option<(u32, Hand)>,
    latched: Vec<(Mod, u32)>,
    /// Keys go to `typed` instead of the desktop.
    capture: bool,
    typed: Vec<Typed>,
    /// Opened by the search field: closes again with it.
    search_opened: bool,
    caps: bool,
    over_game: bool,
    scale: f32,
    /// Moved by the grip: the keyboard's pose in the anchor's frame (until it is shown again).
    moved: Option<(Vec3, Quat)>,
    grab: Option<Drag>,
    rebuild_btn: bool,
    rebuild_kb: bool,
    pointer: [(f32, f32); 2],
    /// What the host has: panels set and their last placement / size.
    sent_btn: Option<(Pose, [f32; 2])>,
    sent_kb: Option<(Pose, [f32; 2])>,
    last_launcher: Option<Launcher>,
}

impl Default for Keyboard {
    fn default() -> Self {
        Self::new()
    }
}

impl Keyboard {
    pub fn new() -> Self {
        Keyboard {
            show_button: false,
            saved: Saved::default(),
            keymap: us_fallback(),
            btn_ui: Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit),
            kb_ui: Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit),
            btn_target: None,
            btn_tip: None,
            keys: Vec::new(),
            hovered: None,
            btn_hovered: false,
            held: None,
            latched: Vec::new(),
            capture: false,
            typed: Vec::new(),
            search_opened: false,
            caps: false,
            over_game: false,
            scale: 1.0,
            moved: None,
            grab: None,
            rebuild_btn: true,
            rebuild_kb: true,
            pointer: [(-1.0, -1.0); 2],
            sent_btn: None,
            sent_kb: None,
            last_launcher: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.saved.open
    }

    /// After a module reload: everything is re-sent.
    pub fn restore(&mut self, saved: Saved) {
        self.saved = saved;
        let json = std::mem::take(&mut self.saved.keymap_json);
        self.set_keymap(&json);
        self.forget_host();
    }

    pub fn forget_host(&mut self) {
        self.sent_btn = None;
        self.sent_kb = None;
        self.rebuild_btn = true;
        self.rebuild_kb = true;
    }

    pub fn set_theme(&mut self, theme_toml: &str) {
        let mut changed = false;
        for ui in [&mut self.btn_ui, &mut self.kb_ui] {
            changed |= if theme_toml.trim().is_empty() {
                ui.set_theme(Theme::default())
            } else {
                ui.reload_theme(theme_toml).unwrap_or(false)
            };
        }
        if !changed {
            return;
        }
        self.keys.clear();
        self.btn_target = None;
        self.btn_tip = None;
        let t = self.kb_ui.theme();
        let s = if t.has_dim("keyboard.scale") { t.dim("keyboard.scale") } else { 1.0 };
        self.scale = if s.is_finite() && s > 0.1 { s } else { 1.0 };
        self.forget_host();
    }

    pub fn set_over_game(&mut self, g: bool) {
        if g != self.over_game {
            self.over_game = g;
            self.rebuild_btn = true;
            self.rebuild_kb = true;
        }
    }

    /// The host's `Keymap` signal.
    pub fn set_keymap(&mut self, json: &str) {
        if json.is_empty() || json == self.saved.keymap_json {
            return;
        }
        match serde_json::from_str::<Keymap>(json) {
            Ok(k) if !k.keys.is_empty() => {
                self.keymap = k;
                self.saved.keymap_json = json.into();
                self.rebuild_kb = true;
            }
            Ok(_) => {}
            Err(e) => underworld_proto::guest::log_string(underworld_proto::guest::LOG_WARN, format!("dashboard: bad keymap: {e}")),
        }
    }

    // ------------------------------------------------------------ input

    /// Fade the key highlights.
    pub fn advance_motion(&mut self, dt_ms: f32) {
        self.kb_ui.advance_motion(dt_ms);
    }

    /// Sends typing to the dashboard (`take_typed`) while `on`, instead of to the desktop. Keys
    /// held in the desktop are let go first.
    pub fn set_capture(&mut self, on: bool, out: &mut Output) {
        if on == self.capture {
            return;
        }
        self.release_all(out);
        self.capture = on;
        self.typed.clear();
        if !on && std::mem::take(&mut self.search_opened) {
            self.close(out);
        }
    }

    pub fn take_typed(&mut self) -> Vec<Typed> {
        std::mem::take(&mut self.typed)
    }

    /// Shows the keyboard for the dashboard's own search field.
    pub fn open_for_search(&mut self) {
        if !self.saved.open {
            self.open(false);
            self.search_opened = true;
        }
    }

    /// A key to the desktop, unless the dashboard is taking the keys.
    fn send(&self, code: u32, pressed: bool, out: &mut Output) {
        if !self.capture {
            out.commands.push(Self::key_cmd(code, pressed));
        }
    }

    /// What key `i` types with the modifiers as they are.
    fn typed_by(&self, def: &KeyDef) -> Option<Typed> {
        if self.latched.iter().any(|(m, _)| matches!(m, Mod::Ctrl | Mod::Alt)) {
            return None;
        }
        match (def.code, def.cap) {
            (14, _) => Some(Typed::Backspace),
            (28, _) => Some(Typed::Enter),
            (1, _) => Some(Typed::Escape),
            (_, Cap::Space) => Some(Typed::Text(" ".into())),
            (_, Cap::Char) => Some(self.legends(def).0).filter(|t| !t.is_empty()).map(Typed::Text),
            _ => None,
        }
    }

    fn key_cmd(code: u32, pressed: bool) -> Command {
        Command {
            id: CommandId(0),
            kind: CommandKind::Bridge {
                method: "KeyCode".into(),
                args_json: format!("[{code},{pressed}]"),
            },
        }
    }

    fn haptic(out: &mut Output, hand: Hand, strength: f32, duration_ms: u32) {
        out.commands.push(Command {
            id: CommandId(0),
            kind: CommandKind::Haptic { hand, strength, duration_ms },
        });
    }

    /// A UI sound, played by the host (which applies the user's sound settings).
    fn sound(out: &mut Output, hand: Hand, cue: SoundCue) {
        out.commands.push(Command { id: CommandId(0), kind: CommandKind::Sound { hand, cue } });
    }

    pub fn toggle(&mut self, out: &mut Output) {
        if self.saved.open {
            self.close(out);
        } else {
            self.open(false);
        }
    }

    fn open(&mut self, automatic: bool) {
        self.saved.open = true;
        self.saved.auto_opened = automatic;
        // 7.2: showing it again puts it back under the launcher.
        self.moved = None;
        self.rebuild_kb = true;
        self.rebuild_btn = true;
    }

    fn close(&mut self, out: &mut Output) {
        self.release_all(out);
        self.saved.open = false;
        self.saved.auto_opened = false;
        self.saved.last_interaction_ns = None;
        self.hovered = None;
        self.kb_ui.pointer_leave();
        self.search_opened = false;
        self.rebuild_btn = true;
    }

    pub fn text_focus(&mut self, body: &str) {
        let Ok(focus) = serde_json::from_str::<TextFocus>(body) else { return };
        if !focus.focused {
            // The bridge forwards its latest state, which can supersede a focus-in.
            self.saved.focused_window = None;
        } else if self.saved.focused_window.as_deref() != Some(focus.window_id.as_str()) {
            self.saved.focused_window = Some(focus.window_id);
            if !self.saved.open {
                self.open(true);
            }
        }
    }

    pub fn auto_close(&mut self, now_ns: u64, out: &mut Output) {
        if self.saved.auto_opened && self.saved.focused_window.is_none()
            && self.held.is_none() && self.grab.is_none()
            && self.saved.last_interaction_ns.is_none_or(|t| now_ns.saturating_sub(t) >= AUTO_CLOSE_IDLE_NS)
        {
            self.close(out);
        }
    }

    /// Lets go of every key this keyboard holds down in the desktop (closing, hidden, leaving).
    pub fn release_all(&mut self, out: &mut Output) {
        self.grab = None;
        if let Some((code, _)) = self.held.take() {
            self.send(code, false, out);
        }
        for (_, code) in std::mem::take(&mut self.latched) {
            self.send(code, false, out);
        }
        self.rebuild_kb = true;
    }

    pub fn pointer_button(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind, out: &mut Output) {
        match kind {
            PointerKind::Enter | PointerKind::Move | PointerKind::Down(_) => {
                self.btn_ui.pointer_move(x, y);
            }
            PointerKind::Leave => {
                self.btn_ui.pointer_leave();
            }
            _ => {}
        }
        let over = self.btn_target.is_some() && self.btn_ui.hovered() == self.btn_target;
        if over != self.btn_hovered {
            self.btn_hovered = over;
            self.rebuild_btn = true;
            if over {
                if crate::settings::hover_haptics() {
                    Self::haptic(out, hand, 0.15, 15);
                }
                Self::sound(out, hand, SoundCue::Hover);
            }
        }
        if kind == PointerKind::Down(Button::Primary) && over {
            Self::haptic(out, hand, 0.35, 20);
            Self::sound(out, hand, SoundCue::Click);
            self.toggle(out);
        }
    }

    fn key_at(&mut self, x: f32, y: f32) -> Option<usize> {
        self.kb_ui.layout();
        self.keys.iter().position(|(id, _)| {
            let r = self.kb_ui.rect(*id);
            x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
        })
    }

    pub fn pointer_keys(&mut self, hand: Hand, (x, y): (f32, f32), kind: PointerKind, poses: Option<&Poses>, now_ns: u64, out: &mut Output) {
        if let Some(grab) = self.grab {
            if kind == PointerKind::Up(Button::Grip) && grab.hand == hand {
                self.grab = None;
                self.saved.last_interaction_ns = Some(now_ns);
            }
            return;
        }
        let h = hand as usize;
        match kind {
            PointerKind::Enter | PointerKind::Move => {
                self.pointer[h] = (x, y);
                let k = self.key_at(x, y);
                self.kb_ui.pointer_move(x, y);
                if k != self.hovered {
                    self.hovered = k;
                    if k.is_some() && crate::settings::hover_haptics() {
                        Self::haptic(out, hand, 0.12, 10);
                    }
                }
            }
            PointerKind::Leave => {
                self.kb_ui.pointer_leave();
                self.hovered = None;
            }
            PointerKind::Down(Button::Primary) => {
                let Some(i) = self.key_at(x, y) else { return };
                self.hovered = Some(i);
                self.saved.last_interaction_ns = Some(now_ns);
                self.press(i, hand, out);
            }
            PointerKind::Up(Button::Primary) => {
                if self.held.is_some_and(|(_, hh)| hh == hand) {
                    self.saved.last_interaction_ns = Some(now_ns);
                    self.release_held(out);
                }
            }
            PointerKind::Down(Button::Grip) => {
                self.begin_grab(hand, x, y, poses, now_ns, out);
                if self.grab.is_some() {
                    self.saved.last_interaction_ns = Some(now_ns);
                }
            }
            _ => {}
        }
    }

    fn press(&mut self, i: usize, hand: Hand, out: &mut Output) {
        let def = self.keys[i].1;
        Self::haptic(out, hand, 0.3, 18);
        // FEATURES 7.5 key sounds (the host's `--no-key-sounds` turns them off).
        Self::sound(out, hand, SoundCue::Key);
        if let Some(m) = def.modifier {
            // Tap a modifier: it stays down for the next key (or until tapped again).
            if let Some(pos) = self.latched.iter().position(|(lm, _)| *lm == m) {
                let (_, code) = self.latched.remove(pos);
                self.send(code, false, out);
            } else {
                self.latched.push((m, def.code));
                self.send(def.code, true, out);
            }
            self.rebuild_kb = true;
            return;
        }
        if self.held.is_some() {
            self.release_held(out);
        }
        if def.code == CAPS_LOCK {
            self.caps = !self.caps;
        }
        if self.capture {
            let typed = self.typed_by(&def);
            self.typed.extend(typed);
        }
        self.send(def.code, true, out);
        self.held = Some((def.code, hand));
        self.rebuild_kb = true;
    }

    fn release_held(&mut self, out: &mut Output) {
        let Some((code, _)) = self.held.take() else { return };
        self.send(code, false, out);
        // One-shot modifiers: released after the key they modified (not after Caps Lock).
        if code != CAPS_LOCK {
            for (_, m) in std::mem::take(&mut self.latched) {
                self.send(m, false, out);
            }
        }
        self.rebuild_kb = true;
    }

    // ------------------------------------------------------------ moving it (grip)

    fn begin_grab(&mut self, hand: Hand, x: f32, y: f32, poses: Option<&Poses>, now_ns: u64, out: &mut Output) {
        if !self.saved.open {
            return;
        }
        let (Some(poses), Some((pose, size))) = (poses, self.sent_kb) else { return };
        let grip_local = grip_point(x, y, size, MM * self.scale);
        let Some(drag) = Drag::begin(poses, hand, Vec3::from(pose.pos), Quat::from_array(pose.rot), grip_local, Tilt::Lean(LEAN_DEG.to_radians()), now_ns) else { return };
        self.release_all(out);
        self.hovered = None;
        self.grab = Some(drag);
    }

    /// Every update while grabbed: the grabbed point stays on the laser at the distance it
    /// was grabbed at, so it follows the hand's translation and the laser's sweep, and the
    /// keyboard turns towards the head, keeping its lean.
    pub fn follow(&mut self, poses: Option<&Poses>, now_ns: u64) {
        let (Some(g), Some(poses)) = (self.grab.as_mut(), poses) else { return };
        let Some((pos, rot)) = g.target(poses, now_ns) else { return };
        if self.moved.is_none() && pos.distance(g.p0) < 1e-4 && rot.angle_between(Quat::from_rotation_x(-LEAN_DEG.to_radians())) < 1e-4 {
            return; // not moved yet
        }
        self.moved = Some((pos, rot));
    }

    // ------------------------------------------------------------ drawing

    fn scaled(c: Rgba, f: f32) -> Rgba {
        let [r, g, b, a] = c.0;
        let m = |v: u8| (v as f32 * f).round().clamp(0.0, 255.0) as u8;
        Rgba([m(r), m(g), m(b), a])
    }

    /// A theme colour, or the spec's value for themes that don't name it.
    fn hex(ui: &Ui, token: &str, fallback: &str) -> Rgba {
        ui.theme().color_opt(token).or_else(|| Rgba::from_hex(fallback)).unwrap_or(Rgba::TRANSPARENT)
    }

    fn build_button(&mut self) {
        let ui = &mut self.btn_ui;
        ui.clear();
        let glass = ui.theme().glass("card", if self.over_game { 1.0 } else { 0.0 });
        let root = ui.root();
        let outer = ui.add(root, Div::new().col().pad_ltrb(BTN_GUTTER, 0.0, BTN_GUTTER, BTN_GUTTER));
        let mut island = Div::new().size(BTN, BTN).center().glass(glass).radius(BTN / 2.0).interactive();
        if self.btn_hovered {
            island = island.fill(ui.fill("hover_fill_strong"));
        }
        let b = ui.add(outer, island);
        if self.saved.open {
            let glow = ui.fill("shown_glow");
            ui.add(b, Div::new().abs(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(glow).radius(BTN / 2.0));
        }
        ui.icon(b, "icon:keyboard", 34.0, Some("icon"));
        if self.saved.open {
            let accent = ui.fill("accent");
            ui.add(b, Div::new().abs(Some((BTN - 14.0) / 2.0), Some(BTN - 9.0), None, None).size(14.0, 4.0).fill(accent).radius(2.0));
        }
        self.btn_target = Some(b);
        // Tooltip below (7.1).
        self.btn_tip = None;
        if self.btn_hovered {
            let place = Div::new().abs(Some(BTN_GUTTER - 20.0), Some(BTN + 6.0), None, None).w(BTN + 40.0);
            let tip = crate::tooltip(ui, root, place, "Keyboard");
            self.btn_tip = Some(tip);
        }
        self.rebuild_btn = false;
    }

    /// The legends a key shows now: (main, shift legend, altgr legend).
    fn legends(&self, def: &KeyDef) -> (String, String, String) {
        let Some(l) = self.keymap.keys.get(&def.code) else { return Default::default() };
        let shift = self.latched.iter().any(|(m, _)| *m == Mod::Shift);
        let altgr = self.latched.iter().any(|(m, _)| *m == Mod::AltGr);
        if is_letter(l) {
            let main = if shift ^ self.caps { l[1].clone() } else { l[0].clone() };
            let alt = if altgr { String::new() } else { l[2].clone() };
            return (if altgr && !l[2].is_empty() { l[2].clone() } else { main }, String::new(), alt);
        }
        if altgr && !l[2].is_empty() {
            return (l[2].clone(), String::new(), String::new());
        }
        if shift {
            return (l[1].clone(), String::new(), l[2].clone());
        }
        let sh = if l[1] != l[0] { l[1].clone() } else { String::new() };
        (l[0].clone(), sh, l[2].clone())
    }

    fn build_keyboard(&mut self) {
        let unit = if self.kb_ui.theme().has_dim("keyboard.key") { self.kb_ui.dim("keyboard.key") } else { 58.0 };
        let defs = rows(self.keymap.iso);
        let accent = self.kb_ui.color("accent");
        let (cap_top, cap_bottom, cap_border, label_c, named_c) = {
            let ui = &self.kb_ui;
            (
                Self::hex(ui, "key_top", "#2C2926"),
                Self::hex(ui, "key_bottom", "#1E1C1B"),
                Self::hex(ui, "key_border", "#36302B"),
                Self::hex(ui, "text", "#E8E6E3"),
                Self::hex(ui, "text_variant", "#B4B7BD"),
            )
        };
        let legends: Vec<Vec<(String, String, String)>> = defs.iter().map(|r| r.iter().map(|d| self.legends(d)).collect()).collect();
        let latched: Vec<u32> = self.latched.iter().map(|(_, c)| *c).collect();
        let held = self.held.map(|(c, _)| c);
        let caps = self.caps;
        let smoke = if self.over_game { 1.0 } else { 0.0 };
        let name = self.keymap.name.clone();
        let ui = &mut self.kb_ui;
        ui.clear();
        self.keys.clear();
        let root = ui.root();
        let outer = ui.add(root, Div::new().col().pad(KB_GUTTER));
        let tray = ui.add(outer, Div::new().col().pad(14.0).card(ui.theme(), smoke).radius(ui.dim("radius.xl")));
        let style = |ui: &Ui, size: f32, weight: u16, color: Rgba| {
            let mut s = ui.text_style("label");
            s.size = size;
            s.weight = weight;
            s.color = color;
            s
        };
        for (r, row) in defs.iter().enumerate() {
            let line = ui.add(tray, Div::new().row());
            for (k, def) in row.iter().enumerate() {
                let on = latched.contains(&def.code) || (def.code == CAPS_LOCK && caps);
                let down = held == Some(def.code);
                let (fill, border, text) = if on {
                    (Fill::Solid(Self::scaled(accent, 0.28)), Self::scaled(accent, 0.55), accent)
                } else {
                    let stops = vec![Stop { at: 0.0, color: cap_top }, Stop { at: 1.0, color: cap_bottom }];
                    (Fill::Linear { from: [0.5, 0.0], to: [0.5, 1.0], stops }, cap_border, label_c)
                };
                let (bw, bc) = if down { (2.5, accent) } else { (1.0, border) };
                let cell = ui.add(line, Div::new().size(unit * def.units, unit).pad(3.0).no_shrink());
                let key = ui.add(cell, Div::new().grow(1.0).center().radius(10.0).fill(fill).border(bw, bc).hover(Fill::Solid(accent.with_alpha(0.16))));
                match def.cap {
                    Cap::Char => {
                        let (main, sh, alt) = &legends[r][k];
                        let dim = Rgba([text.0[0], text.0[1], text.0[2], (text.0[3] as f32 * 0.78) as u8]);
                        let st = style(ui, 21.0, 500, text);
                        // Clear of the corner symbol, unless a third one needs the opposite corner.
                        let nudge = if !sh.is_empty() && alt.is_empty() { 14.0 } else { 0.0 };
                        let centre = ui.add(key, Div::new().margin_ltrb(nudge, nudge, 0.0, 0.0));
                        ui.label_styled(centre, main, st, 0.5, false);
                        if !sh.is_empty() {
                            let b = ui.add(key, Div::new().abs(Some(7.0), Some(1.0), None, None));
                            let st = style(ui, 18.0, 500, dim);
                            ui.label_styled(b, sh, st, 0.0, false);
                        }
                        if !alt.is_empty() {
                            let b = ui.add(key, Div::new().abs(None, None, Some(7.0), Some(1.0)));
                            let st = style(ui, 18.0, 500, dim);
                            ui.label_styled(b, alt, st, 1.0, false);
                        }
                    }
                    Cap::Named(n) => {
                        let st = style(ui, 16.0, 500, if on { accent } else { named_c });
                        ui.label_styled(key, n, st, 0.5, false);
                    }
                    Cap::Icon(i) => {
                        ui.icon(key, i, 24.0, Some(if on { "accent" } else { "text_variant" }));
                    }
                    Cap::Space => {
                        let st = style(ui, 15.0, 500, Self::scaled(named_c, 0.8));
                        ui.label_styled(key, &name, st, 0.5, false);
                    }
                }
                self.keys.push((cell, *def));
            }
        }
        self.rebuild_kb = false;
    }

    // ------------------------------------------------------------ panels

    fn button_pose(l: &Launcher, size: [f32; 2]) -> Pose {
        // Left edges aligned (7.1): the island's left edge under the launcher's; the panel's
        // top is the button's top, one mover band under the launcher. A hair in front of the
        // dock so its transparent margin never takes the button's hits.
        let x = l.left - BTN_GUTTER * MM + size[0] * MM * 0.5;
        let y = l.bottom - MOVER_BAND * MM - size[1] * MM * 0.5;
        Pose { pos: [x, y, l.z + 0.002], rot: [0.0, 0.0, 0.0, 1.0] }
    }

    fn keyboard_pose(&self, l: &Launcher, size: [f32; 2]) -> Pose {
        let rot = Quat::from_rotation_x(-LEAN_DEG.to_radians());
        if let Some((pos, rot)) = self.moved {
            return Pose { pos: pos.to_array(), rot: rot.to_array() };
        }
        let s = self.scale;
        // 7.2: tray top 2 cm under the button, centred under the launcher, leaning back 30°.
        let top = l.bottom - (MOVER_BAND + BTN + KB_GAP) * MM + KB_GUTTER * MM * s;
        let centre = Vec3::new(l.center_x, top, l.z) + rot * Vec3::new(0.0, -size[1] * MM * s * 0.5, 0.0);
        Pose { pos: centre.to_array(), rot: rot.to_array() }
    }

    /// Panel updates for this update. `launcher` is `None` until the dock has a layout.
    pub fn output(&mut self, launcher: Option<Launcher>, out: &mut Output) {
        let Some(l) = launcher else { return };
        let moved_launcher = self.last_launcher != Some(l);
        self.last_launcher = Some(l);
        // The round keyboard button is gone (concept2): the rail's Keyboard entry toggles it.
        if self.show_button {
            if self.rebuild_btn {
                self.build_button();
            }
            if let Some(dl) = self.btn_ui.update().cloned().or_else(|| self.sent_btn.is_none().then(|| self.btn_ui.current().cloned()).flatten()) {
                let pose = Self::button_pose(&l, dl.size);
                if self.sent_btn.is_none_or(|(_, s)| s != dl.size) {
                    out.panels.push(PanelUpdate::Set {
                        id: BUTTON,
                        desc: PanelDesc { width_m: dl.size[0] * MM, placement: Placement::Anchor(pose), display: dl.clone(), interactive: true, accepts: Vec::new() },
                    });
                } else {
                    out.panels.push(PanelUpdate::Display { id: BUTTON, display: dl.clone() });
                }
                self.sent_btn = Some((pose, dl.size));
            }
            if let Some((pose, size)) = self.sent_btn {
                let want = Self::button_pose(&l, size);
                if moved_launcher && want != pose {
                    out.panels.push(PanelUpdate::Place { id: BUTTON, placement: Placement::Anchor(want) });
                    self.sent_btn = Some((want, size));
                }
            }
        }
        if !self.saved.open {
            if self.sent_kb.take().is_some() {
                out.panels.push(PanelUpdate::Remove { id: KEYBOARD });
            }
            return;
        }
        if self.rebuild_kb {
            self.build_keyboard();
            // Keep the hover on the rebuilt keys.
        }
        let dl = self.kb_ui.update().cloned().or_else(|| self.sent_kb.is_none().then(|| self.kb_ui.current().cloned()).flatten());
        if let Some(dl) = dl {
            let pose = self.keyboard_pose(&l, dl.size);
            if self.sent_kb.is_none_or(|(_, s)| s != dl.size) {
                out.panels.push(PanelUpdate::Set {
                    id: KEYBOARD,
                    desc: PanelDesc { width_m: dl.size[0] * MM * self.scale, placement: Placement::AnchorFlat(pose), display: dl.clone(), interactive: true, accepts: Vec::new() },
                });
                self.sent_kb = Some((pose, dl.size));
            } else {
                out.panels.push(PanelUpdate::Display { id: KEYBOARD, display: dl.clone() });
            }
        }
        if let Some((pose, size)) = self.sent_kb {
            let want = self.keyboard_pose(&l, size);
            if want != pose {
                out.panels.push(PanelUpdate::Place { id: KEYBOARD, placement: Placement::AnchorFlat(want) });
                self.sent_kb = Some((want, size));
            }
        }
    }

    #[cfg(test)]
    pub fn sent_kb_pose(&self) -> Option<(Pose, [f32; 2])> {
        self.sent_kb
    }

    #[cfg(test)]
    pub fn key_center(&mut self, code: u32) -> Option<(f32, f32)> {
        self.kb_ui.layout();
        self.keys.iter().find(|(_, d)| d.code == code).map(|(id, _)| {
            let r = self.kb_ui.rect(*id);
            (r.x + r.w * 0.5, r.y + r.h * 0.5)
        })
    }

    #[cfg(test)]
    pub fn button_center(&mut self) -> Option<(f32, f32)> {
        self.btn_ui.layout();
        self.btn_target.map(|id| {
            let r = self.btn_ui.rect(id);
            (r.x + r.w * 0.5, r.y + r.h * 0.5)
        })
    }
}

/// A point on the keyboard panel, logical px from the top left, in the panel's own frame
/// (metres from its centre, +y up).
fn grip_point(x: f32, y: f32, size: [f32; 2], metres_per_px: f32) -> Vec3 {
    Vec3::new((x - size[0] * 0.5) * metres_per_px, (size[1] * 0.5 - y) * metres_per_px, 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn focus(kb: &mut Keyboard, focused: bool, window_id: &str, purpose: u32) {
        let focus = TextFocus { focused, window_id: window_id.into(), purpose };
        kb.text_focus(&serde_json::to_string(&focus).unwrap());
    }

    #[test]
    fn focus_opens_and_blur_closes_only_an_automatic_keyboard() {
        let mut kb = Keyboard::new();
        let mut out = Output::default();
        focus(&mut kb, true, "win:1", 0);
        assert!(kb.is_open());
        focus(&mut kb, false, "win:2", 0);
        kb.auto_close(1, &mut out);
        assert!(!kb.is_open());

        kb.toggle(&mut out);
        focus(&mut kb, true, "win:1", 0);
        focus(&mut kb, false, "win:1", 0);
        kb.auto_close(AUTO_CLOSE_IDLE_NS, &mut out);
        assert!(kb.is_open());
    }

    #[test]
    fn recent_typing_delays_auto_close_and_refocus_cancels_it() {
        let mut kb = Keyboard::new();
        let mut out = Output::default();
        focus(&mut kb, true, "win:1", 0);
        kb.build_keyboard();
        let key = kb.key_center(16).unwrap();
        kb.pointer_keys(Hand::Right, key, PointerKind::Down(Button::Primary), None, 1, &mut out);
        focus(&mut kb, false, "win:1", 0);
        let release = 2 * AUTO_CLOSE_IDLE_NS;
        kb.auto_close(release, &mut out);
        assert!(kb.is_open(), "the key is still held");
        kb.pointer_keys(Hand::Right, key, PointerKind::Up(Button::Primary), None, release, &mut out);
        kb.auto_close(release + AUTO_CLOSE_IDLE_NS - 1, &mut out);
        assert!(kb.is_open(), "the key was just released");

        focus(&mut kb, true, "win:2", 0);
        kb.auto_close(release + AUTO_CLOSE_IDLE_NS, &mut out);
        assert!(kb.is_open(), "focus returned");
        focus(&mut kb, false, "win:2", 0);
        kb.auto_close(release + AUTO_CLOSE_IDLE_NS, &mut out);
        assert!(!kb.is_open());
    }

    #[test]
    fn manual_dismissal_survives_purpose_updates_and_reload() {
        let mut kb = Keyboard::new();
        focus(&mut kb, true, "win:1", 0);
        kb.toggle(&mut Output::default());

        let mut reloaded = Keyboard::new();
        reloaded.restore(kb.saved);
        focus(&mut reloaded, true, "win:1", 8);
        assert!(!reloaded.is_open());
        focus(&mut reloaded, false, "win:1", 0);
        focus(&mut reloaded, true, "win:1", 8);
        assert!(reloaded.is_open());
    }

    /// Units per row (every row of the board adds up to this).
    const ROW_UNITS: f32 = 15.0;

    #[test]
    fn every_row_is_fifteen_units() {
        for iso in [false, true] {
            for (i, r) in rows(iso).iter().enumerate() {
                let sum: f32 = r.iter().map(|k| k.units).sum();
                assert!((sum - ROW_UNITS).abs() < 1e-4, "iso={iso} row {i}: {sum}");
            }
        }
    }

    #[test]
    fn legends_follow_shift_caps_and_altgr() {
        let mut k = Keyboard::new();
        k.set_keymap(r#"{"name":"German","iso":true,"keys":{"16":["q","Q","@"],"3":["2","\"","²"]}}"#);
        let q = rows(true)[1][1];
        let two = rows(true)[0][2];
        assert_eq!(k.legends(&q), ("q".into(), "".into(), "@".into()));
        assert_eq!(k.legends(&two), ("2".into(), "\"".into(), "²".into()));
        k.caps = true;
        assert_eq!(k.legends(&q).0, "Q");
        k.latched.push((Mod::AltGr, 100));
        assert_eq!(k.legends(&q).0, "@");
    }
}
