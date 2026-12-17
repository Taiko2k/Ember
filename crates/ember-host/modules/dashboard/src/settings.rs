//! The settings page (FEATURES 8) and the dashboard's other optional panels (the volume panel).
//!
//! The page opens from the Ember symbol on an empty dashboard and closes again from it, when a
//! window is shown and when the overlay hides. Smoked glass at the main-area centre (8, 8.1):
//! the page on the left, tabs Audio / General / Controls / Environment / About on the right. General holds the
//! **Components** switches (the agent, the volume panel) and the **Feedback** switches (UI
//! sounds, keyboard key sounds, hover haptics), in the switch style of 8.7. The values live in
//! the host (`$XDG_CONFIG_HOME/ember/settings.toml`, panels/settings.rs): it sends them as the
//! `Settings` signal and a switch sends `SetSetting { key: "ember_settings" }` with the one
//! changed key; the switch flips at once and the host's answer confirms it.
//!
//! The Audio tab (8.3-8.6) lists Speakers and Microphone devices from the host's `AudioDevices`
//! signal (panels/audio.rs): "Desktop default" on top, the preferred row highlighted. A click
//! sends `SetSetting { key: "ember_audio_output" | "ember_audio_input", value_json }` (a JSON
//! string, `null` = desktop default); "Use desktop defaults" sends `ember_audio_defaults`. While
//! the tab is shown the module tells the host to poll (`audio.watch_devices`).
//!
//! Not built yet: the Audio tab's volume sliders (they live on the volume panel), 8.7's watch / clock / input-blocking
//! switches, the credits (8.8).

use serde::Deserialize;
use ember_proto::{Button, Command, CommandId, CommandKind, Event, Hand, Output, PanelDesc, PanelId, PanelUpdate, Placement, PointerKind, Pose, Poses, SoundCue};
use ember_ui::display::{Fill, Rgba, Stop};
use ember_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};

use crate::keyboard::Launcher;
use crate::volume::{self, Dock, VolumePanel};

pub const PAGE: PanelId = PanelId(20);
pub const SIGNAL: &str = "Settings";

/// The user's hover-haptics switch, for hover pulses sent anywhere in the module (the module
/// is single-threaded; this mirrors the last `Settings` signal).
pub static HOVER_HAPTICS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn hover_haptics() -> bool {
    HOVER_HAPTICS.load(std::sync::atomic::Ordering::Relaxed)
}
pub const KEY: &str = "ember_settings";
pub const DEVICES_SIGNAL: &str = "AudioDevices";
const KEY_OUTPUT: &str = "ember_audio_output";
const KEY_INPUT: &str = "ember_audio_input";
const KEY_DEFAULTS: &str = "ember_audio_defaults";
/// Device names are shown shortened to this many characters (8.4).
const NAME_CHARS: usize = 36;
const TIP_DEFAULT: &str = "Point at a device to see its full name.";
const NO_PACTL: &str = "Audio devices need `pactl` (PipeWire's pulse tools)";

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub desc: String,
    #[serde(default = "yes")]
    pub connected: bool,
}

fn yes() -> bool {
    true
}

/// The host's `AudioDevices` signal.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Devices {
    pub available: bool,
    pub outputs: Vec<Device>,
    pub inputs: Vec<Device>,
    pub output: Option<String>,
    pub input: Option<String>,
}

impl Default for Devices {
    fn default() -> Self {
        Devices { available: true, outputs: Vec::new(), inputs: Vec::new(), output: None, input: None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Output,
    Input,
}

impl Dir {
    fn key(self) -> &'static str {
        match self {
            Dir::Output => KEY_OUTPUT,
            Dir::Input => KEY_INPUT,
        }
    }
}

/// What a clickable Audio-tab row does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    Device(Dir, Option<String>),
    Defaults,
}

/// FEATURES 8: 1100×720 px at 0.78 m per 720 px.
const METRES_PER_PX: f32 = 0.78 / 720.0;
/// The main area's centre (the flat window row, see the orb's offset), a hair in front of it.
const PAGE_POS: [f32; 3] = [0.0, 0.08, -0.34];
/// Switch rows: shorter than 8.7's 104 px so both groups fit the page.
const ROW_H: f32 = 84.0;

/// The host's `Settings` signal.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Values {
    pub afterglow: bool,
    pub afterglow_unavailable: bool,
    pub agent: bool,
    pub volume_panel: bool,
    pub sounds: bool,
    pub key_sounds: bool,
    pub hover_haptics: bool,
    pub block_game_input: bool,
    pub screenshot_shortcut: bool,
    /// Whether the host can decode `CommandKind::Sound`.
    pub ui_sound_commands: bool,
}

impl Default for Values {
    fn default() -> Self {
        Values { afterglow: false, afterglow_unavailable: false, agent: true, volume_panel: true, sounds: true, key_sounds: true, hover_haptics: true, block_game_input: true, screenshot_shortcut: true, ui_sound_commands: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Agent,
    VolumePanel,
    Sounds,
    KeySounds,
    HoverHaptics,
    BlockGameInput,
    ScreenshotShortcut,
}

const COMPONENTS: [Field; 2] = [Field::Agent, Field::VolumePanel];
const CONTROLS: [Field; 2] = [Field::BlockGameInput, Field::ScreenshotShortcut];
const FEEDBACK: [Field; 3] = [Field::Sounds, Field::KeySounds, Field::HoverHaptics];

impl Field {
    pub fn key(self) -> &'static str {
        match self {
            Field::Agent => "agent",
            Field::VolumePanel => "volume_panel",
            Field::Sounds => "sounds",
            Field::KeySounds => "key_sounds",
            Field::HoverHaptics => "hover_haptics",
            Field::BlockGameInput => "block_game_input",
            Field::ScreenshotShortcut => "screenshot_shortcut",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Field::Agent => "Agent",
            Field::VolumePanel => "Volume panel",
            Field::Sounds => "UI sounds",
            Field::KeySounds => "Keyboard key sounds",
            Field::HoverHaptics => "Hover haptics",
            Field::BlockGameInput => "Block game input",
            Field::ScreenshotShortcut => "Screenshot shortcut",
        }
    }

    fn help(self) -> &'static str {
        match self {
            Field::Agent => "The agent orb, its bubbles and its voice shortcut.",
            Field::VolumePanel => "Speaker volume and mute next to the launcher.",
            Field::Sounds => "Soft ticks for hover, clicks and slider steps.",
            Field::KeySounds => "A click for each key on the VR keyboard.",
            Field::HoverHaptics => "A light pulse when the laser reaches a control.",
            Field::BlockGameInput => "Stop controller input reaching the game while you point at Ember.",
            Field::ScreenshotShortcut => "Hold the system button to save a screenshot to Pictures/Ember.",
        }
    }

    pub fn get(self, v: &Values) -> bool {
        match self {
            Field::Agent => v.agent,
            Field::VolumePanel => v.volume_panel,
            Field::Sounds => v.sounds,
            Field::KeySounds => v.key_sounds,
            Field::HoverHaptics => v.hover_haptics,
            Field::BlockGameInput => v.block_game_input,
            Field::ScreenshotShortcut => v.screenshot_shortcut,
        }
    }

    fn set(self, v: &mut Values, on: bool) {
        match self {
            Field::Agent => v.agent = on,
            Field::VolumePanel => v.volume_panel = on,
            Field::Sounds => v.sounds = on,
            Field::KeySounds => v.key_sounds = on,
            Field::HoverHaptics => v.hover_haptics = on,
            Field::BlockGameInput => v.block_game_input = on,
            Field::ScreenshotShortcut => v.screenshot_shortcut = on,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Audio,
    General,
    Controls,
    Environment,
    About,
}

const TABS: [(Tab, &str, &str); 5] = [
    (Tab::Audio, "icon:volume", "Audio"),
    (Tab::General, "icon:settings", "General"),
    (Tab::Controls, "icon:controller", "Controls"),
    (Tab::Environment, "icon:weather-clear-night", "Environment"),
    (Tab::About, "icon:info", "About"),
];

// ---------------------------------------------------------------- the page

pub struct Page {
    ui: Ui,
    open: bool,
    pub tab: Tab,
    pub values: Values,
    switches: Vec<(Id, Field)>,
    tabs: Vec<(Id, Tab)>,
    skies: Vec<(Id, bool)>,
    pub devices: Devices,
    picks: Vec<(Id, Pick)>,
    /// Full names for the hint line: row -> text.
    tips: Vec<(Id, String)>,
    tip: Option<Id>,
    /// The Audio tab's hint line (or the missing-`pactl` notice), for tests.
    hint: String,
    /// The two device lists' scroll nodes (kept across rebuilds).
    lists: [Option<Id>; 2],
    /// The last switch group on the page (for the fit test).
    last: Option<Id>,
    watching: bool,
    rebuild: bool,
    sent: Option<[f32; 2]>,
    hand: Option<Hand>,
}

impl Default for Page {
    fn default() -> Self {
        Self::new()
    }
}

impl Page {
    pub fn new() -> Self {
        Page {
            ui: Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit),
            open: false,
            tab: Tab::Audio,
            values: Values::default(),
            switches: Vec::new(),
            tabs: Vec::new(),
            skies: Vec::new(),
            devices: Devices::default(),
            picks: Vec::new(),
            tips: Vec::new(),
            tip: None,
            hint: String::new(),
            lists: [None, None],
            last: None,
            watching: false,
            rebuild: true,
            sent: None,
            hand: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open = true;
            self.rebuild = true;
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.hand = None;
        self.ui.pointer_leave();
        self.ui.pointer_up();
    }

    fn set_theme(&mut self, toml: &str) {
        let changed = if toml.trim().is_empty() { self.ui.set_theme(Theme::default()) } else { self.ui.reload_theme(toml).unwrap_or(false) };
        if changed {
            self.rebuild = true;
            self.sent = None;
        }
    }

    /// The host's values (also its answer to a switch).
    pub fn set_values(&mut self, v: Values) {
        self.rebuild |= self.tab == Tab::Environment
            && (self.values.afterglow != v.afterglow || self.values.afterglow_unavailable != v.afterglow_unavailable);
        self.values = v;
        for (id, f) in &self.switches {
            self.ui.set_switch(*id, f.get(&v));
        }
    }

    /// The host's device lists and preferences.
    pub fn set_devices(&mut self, d: Devices) {
        if self.devices != d {
            self.devices = d;
            self.rebuild |= self.tab == Tab::Audio;
        }
    }

    fn feedback(&self, out: &mut Output, hand: Hand, click: bool) {
        let (strength, ms, cue) = if click { (0.3, 20, SoundCue::Click) } else { (0.15, 15, SoundCue::Hover) };
        if click || self.values.hover_haptics {
            out.commands.push(Command { id: CommandId(0), kind: CommandKind::Haptic { hand, strength, duration_ms: ms } });
        }
        out.commands.push(Command { id: CommandId(0), kind: CommandKind::Sound { hand, cue } });
    }

    fn interactive(&self, id: Id) -> bool {
        self.switches.iter().any(|(i, _)| *i == id) || self.tabs.iter().any(|(i, _)| *i == id) || self.skies.iter().any(|(i, _)| *i == id) || self.picks.iter().any(|(i, _)| *i == id)
    }

    fn pick(&mut self, pick: Pick, out: &mut Output) {
        let command = match pick {
            Pick::Device(dir, name) => {
                let slot = match dir {
                    Dir::Output => &mut self.devices.output,
                    Dir::Input => &mut self.devices.input,
                };
                if *slot == name {
                    return;
                }
                *slot = name.clone();
                (dir.key(), serde_json::to_string(&name).unwrap_or_else(|_| "null".into()))
            }
            Pick::Defaults => {
                self.devices.output = None;
                self.devices.input = None;
                (KEY_DEFAULTS, "{}".to_string())
            }
        };
        self.rebuild = true;
        out.commands.push(Command { id: CommandId(0), kind: CommandKind::SetSetting { key: command.0.into(), value_json: command.1 } });
    }

    /// Returns the field a switch changed, if any (already sent to the host).
    pub fn pointer(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind, out: &mut Output) -> Option<(Field, bool)> {
        if !self.open {
            return None;
        }
        let mut events = Vec::new();
        match kind {
            PointerKind::Enter | PointerKind::Move => {
                self.hand = Some(hand);
                events = self.ui.pointer_move(x, y);
            }
            PointerKind::Leave => {
                if self.hand.is_none_or(|h| h == hand) {
                    self.hand = None;
                    events = self.ui.pointer_leave();
                }
            }
            PointerKind::Down(Button::Primary) => {
                self.hand = Some(hand);
                events = self.ui.pointer_move(x, y);
                events.extend(self.ui.pointer_down());
            }
            PointerKind::Up(Button::Primary) if self.hand.is_none_or(|h| h == hand) => {
                events = if x >= 0.0 { self.ui.pointer_move(x, y) } else { self.ui.pointer_leave() };
                events.extend(self.ui.pointer_up());
            }
            PointerKind::Scroll { dy, .. } => {
                self.ui.scroll(dy);
            }
            _ => {}
        }
        let mut changed = None;
        for e in events {
            match e {
                ember_ui::Event::HoverChanged(h) => {
                    if let Some(tip) = self.tip {
                        let text = h.and_then(|id| self.tips.iter().find(|(i, _)| *i == id)).map_or(TIP_DEFAULT, |(_, t)| t.as_str());
                        self.ui.set_text(tip, text);
                        self.hint = text.to_string();
                    }
                    if h.is_some_and(|id| self.interactive(id)) {
                        self.feedback(out, hand, false);
                    }
                }
                ember_ui::Event::Toggled(id, on) => {
                    let Some(field) = self.switches.iter().find(|(i, _)| *i == id).map(|(_, f)| *f) else { continue };
                    field.set(&mut self.values, on);
                    out.commands.push(Command {
                        id: CommandId(0),
                        kind: CommandKind::SetSetting { key: KEY.into(), value_json: serde_json::json!({ field.key(): on }).to_string() },
                    });
                    self.feedback(out, hand, true);
                    changed = Some((field, on));
                }
                ember_ui::Event::Click(id) => {
                    if let Some(pick) = self.picks.iter().find(|(i, _)| *i == id).map(|(_, p)| p.clone()) {
                        self.feedback(out, hand, true);
                        self.pick(pick, out);
                    } else if let Some(tab) = self.tabs.iter().find(|(i, _)| *i == id).map(|(_, t)| *t) {
                        self.feedback(out, hand, true);
                        if tab != self.tab {
                            self.tab = tab;
                            self.rebuild = true;
                        }
                    } else if let Some(&(_, afterglow)) = self.skies.iter().find(|(i, _)| *i == id)
                        && afterglow != self.values.afterglow
                    {
                        self.values.afterglow = afterglow;
                        self.rebuild = true;
                        out.commands.push(Command {
                            id: CommandId(0),
                            kind: CommandKind::SetSetting { key: KEY.into(), value_json: serde_json::json!({ "afterglow": afterglow }).to_string() },
                        });
                        self.feedback(out, hand, true);
                    }
                }
                _ => {}
            }
        }
        changed
    }

    // ------------------------------------------------------------ drawing

    fn rule(ui: &mut Ui, parent: Id, w: Option<f32>) {
        let fill = ui.fill("separator");
        let mut d = Div::new().h(ui.dim("border.hair")).fill(fill).no_shrink();
        d = match w {
            Some(w) => d.w(w),
            None => d.w_pct(1.0),
        };
        ui.add(parent, d);
    }

    /// One device row (8.4): dot, name; the preferred one has the amber plate and dot.
    fn device_row(ui: &mut Ui, list: Id, name: &str, selected: bool, connected: bool) -> Id {
        let (rh, dot) = (ui.dim("row.h"), ui.dim("dot.size"));
        let mut d = Div::new()
            .row()
            .items(Align::CENTER)
            .h(rh)
            .w_pct(1.0)
            .pad_xy(ui.dim("settings.row_pad"), 0.0)
            .gap(ui.dim("space.md"))
            .radius(ui.dim("radius.md"))
            .hover(ui.fill("hover_fill"))
            .press(ui.fill("press_fill"))
            .interactive();
        if selected {
            d = d.fill(ui.fill("selected_fill"));
        }
        let row = ui.add(list, d);
        let dc = ui.fill(if selected { "accent" } else { "dot_off" });
        ui.add(row, Div::new().size(dot, dot).radius(ui.dim("dot.radius")).fill(dc).no_shrink());
        let label = ui.label(row, name, if selected { "label_selected" } else { "label" });
        if !connected {
            ui.set_text_style(label, "help");
        }
        row
    }

    fn build(&mut self) {
        let ui = &mut self.ui;
        let offsets = self.lists.map(|l| l.map_or(0.0, |id| ui.scroll_offset(id)));
        self.lists = [None, None];
        ui.clear();
        self.picks.clear();
        self.tips.clear();
        self.tip = None;
        self.switches.clear();
        self.tabs.clear();
        self.skies.clear();
        self.last = None;
        let d = |ui: &Ui, n: &str| ui.dim(n);
        let glass = ui.theme().glass("panel", 1.0);
        let root = ui.root();
        let panel = ui.add(root, Div::new().row().w(d(ui, "settings.width")).h(d(ui, "settings.height")).glass(glass).clip());
        let page = ui.add(panel, Div::new().col().w(d(ui, "settings.page_w")).pad(d(ui, "settings.pad")).gap(d(ui, "space.md")));
        let (title, subtitle) = match self.tab {
            Tab::Audio => ("Audio", "Ember restores your desktop audio devices when you exit."),
            Tab::General => ("General", "Changes are saved automatically."),
            Tab::Controls => ("Controls", "How your controllers work with Ember."),
            Tab::Environment => ("Environment", "Choose a sky for your home. Changes are saved automatically."),
            Tab::About => ("About", ""),
        };
        if self.tab != Tab::About {
            ui.label(page, title, "title");
            ui.label(page, subtitle, "subtitle");
            let gap = d(ui, "space.sm");
            let r = ui.add(page, Div::new().w_pct(1.0).margin_xy(0.0, gap).col());
            Self::rule(ui, r, None);
        }
        match self.tab {
            Tab::General | Tab::Controls => {
                let groups: &[(&str, &[Field])] = if self.tab == Tab::General { &[("Components", &COMPONENTS), ("Feedback", &FEEDBACK)] } else { &[("Input", &CONTROLS)] };
                for &(heading, fields) in groups {
                    let group = ui.add(page, Div::new().col().w_pct(1.0).margin_ltrb(0.0, d(ui, "space.sm"), 0.0, 0.0));
                    self.last = Some(group);
                    ui.label(group, heading, "heading");
                    for (i, f) in fields.iter().enumerate() {
                        if i > 0 {
                            Self::rule(ui, group, None);
                        }
                        let row = ui.add(group, Div::new().row().items(Align::CENTER).h(ROW_H).w_pct(1.0).gap(d(ui, "space.lg")));
                        let text = ui.add(row, Div::new().col().grow(1.0).gap(d(ui, "space.xs")));
                        ui.label(text, f.title(), "row_title");
                        ui.label(text, f.help(), "help");
                        let sw = ui.switch(row, f.get(&self.values));
                        self.switches.push((sw, *f));
                    }
                }
            }
            Tab::Environment => {
                for (afterglow, title, detail, icon, horizon) in [
                    (false, "Aurora", "Stars and teal northern lights", "icon:weather-clear-night", Rgba::new(28, 121, 106, 255)),
                    (true, "Afterglow", "Crimson clouds over mountain ridges", "icon:daytime-sunset", Rgba::new(182, 52, 29, 255)),
                ] {
                    if afterglow && self.values.afterglow_unavailable {
                        ui.label(page, "Afterglow is unavailable this session.", "help");
                        continue;
                    }
                    let selected = self.values.afterglow == afterglow;
                    let mut card = Div::new().row().items(Align::CENTER).w_pct(1.0).pad(d(ui, "space.lg")).gap(d(ui, "space.lg"))
                        .radius(d(ui, "radius.lg")).hover(ui.fill("hover_fill_strong")).press(ui.fill("press_fill")).interactive();
                    if selected {
                        card = card.fill(ui.fill("selected_fill")).border(d(ui, "border.hair"), ui.color("accent"));
                    } else {
                        card = card.fill(ui.fill("list_bg"));
                    }
                    let row = ui.add(page, card);
                    let swatch = Fill::Linear {
                        from: [0.5, 0.0],
                        to: [0.5, 1.0],
                        stops: vec![
                            Stop { at: 0.0, color: Rgba::new(13, 12, 24, 255) },
                            Stop { at: 0.85, color: horizon },
                            Stop { at: 1.0, color: Rgba::new(18, 16, 22, 255) },
                        ],
                    };
                    let tile = ui.add(row, Div::new().size(140.0, 90.0).center().radius(d(ui, "radius.md")).fill(swatch));
                    ui.icon(tile, icon, d(ui, "icon.md"), Some("text"));
                    let text = ui.add(row, Div::new().col().grow(1.0).gap(d(ui, "space.xs")));
                    ui.label(text, title, "row_title");
                    ui.label(text, detail, "help");
                    if selected {
                        ui.icon(row, "icon:check", d(ui, "icon.md"), Some("accent"));
                    }
                    self.skies.push((row, afterglow));
                }
            }
            Tab::Audio => {
                if !self.devices.available {
                    ui.label(page, NO_PACTL, "body");
                    self.hint = NO_PACTL.to_string();
                } else {
                    let cols = ui.add(page, Div::new().row().w_pct(1.0).gap(d(ui, "settings.columns_gap")));
                    for (dir, title, icon, list, pref) in [
                        (Dir::Output, "Speakers", "icon:volume", &self.devices.outputs, &self.devices.output),
                        (Dir::Input, "Microphone", "icon:microphone", &self.devices.inputs, &self.devices.input),
                    ] {
                        let col = ui.add(cols, Div::new().col().w(d(ui, "settings.col_w")).gap(d(ui, "space.md")));
                        let head = ui.add(col, Div::new().row().items(Align::CENTER).gap(d(ui, "space.md")));
                        ui.icon(head, icon, d(ui, "icon.md"), Some("accent"));
                        ui.label(head, title, "heading");
                        ui.label(col, "Device", "help");
                        let (scroll, content) = ui.scroll_list(
                            col,
                            Div::new().w_pct(1.0).h(d(ui, "settings.list_h")).fill(ui.fill("list_bg")).radius(d(ui, "radius.md")),
                        );
                        self.lists[dir as usize] = Some(scroll);
                        let gap = d(ui, "space.xs");
                        ui.set_style(content, |s| s.gap = ember_ui::gap_size(gap));
                        let rows = std::iter::once(("Desktop default".to_string(), None, pref.is_none(), true))
                            .chain(list.iter().map(|dev| (dev.desc.clone(), Some(dev.name.clone()), pref.as_deref() == Some(dev.name.as_str()), dev.connected)));
                        for (text, name, selected, connected) in rows {
                            let row = Self::device_row(ui, content, &ember_ui::shorten(&text, NAME_CHARS), selected, connected);
                            if name.is_some() {
                                self.tips.push((row, text.clone()));
                            }
                            self.picks.push((row, Pick::Device(dir, name)));
                        }
                    }
                    self.tip = Some(ui.label(page, TIP_DEFAULT, "help"));
                    self.hint = TIP_DEFAULT.to_string();
                    let btn = ui.button(
                        page,
                        Div::new().h(56.0).pad_xy(d(ui, "space.lg"), 0.0).radius(d(ui, "radius.md")).fill(ui.fill("button_bg")).border(d(ui, "border.hair"), ui.color("outline")),
                    );
                    ui.label(btn, "Use desktop defaults", "button");
                    self.picks.push((btn, Pick::Defaults));
                }
            }
            Tab::About => {
                let col = ui.add(page, Div::new().col().items(Align::CENTER).w_pct(1.0).gap(d(ui, "space.md")));
                ui.icon(col, "asset:ember-mascot-front", 390.0, None);
                let brand = ui.add(col, Div::new().row().items(Align::CENTER).gap(d(ui, "space.md")));
                ui.icon(brand, "icon:ember", 44.0, Some("accent"));
                let mut big = ui.text_style("title");
                big.size = 48.0;
                ui.label_styled(brand, "Ember XR", big, 0.5, false);
                let mut by = ui.text_style("subtitle");
                by.size = 21.0;
                ui.label_styled(col, "by Taiko2k", by, 0.5, false);
                Self::rule(ui, col, Some(240.0));
                ui.label(col, "An app-centric VR dashboard for GNOME on Monado.", "help");
                ui.label(col, "Licensed under the GNU GPL v3 or later.", "help");
            }
        }
        let divider = ui.fill("separator");
        ui.add(panel, Div::new().w(d(ui, "border.hair")).h_pct(1.0).fill(divider));
        let tint = ui.fill("sidebar_tint");
        let tabs = ui.add(panel, Div::new().col().w(d(ui, "settings.tabs_w")).pad(d(ui, "settings.tab_pad")).gap(d(ui, "space.xs")).fill(tint));
        let hd = ui.add(tabs, Div::new().row().items(Align::CENTER).gap(d(ui, "space.md")).pad_xy(d(ui, "space.sm"), d(ui, "space.md")));
        ui.icon(hd, "icon:ember", d(ui, "settings.logo"), Some("accent"));
        ui.label(hd, "Ember", "title_small");
        for (tab, icon, name) in TABS {
            let sel = tab == self.tab;
            let mut dv = Div::new()
                .row()
                .items(Align::CENTER)
                .h(d(ui, "settings.tab_h"))
                .pad_xy(d(ui, "space.md"), 0.0)
                .gap(d(ui, "space.md"))
                .radius(d(ui, "radius.md"))
                .hover(ui.fill("hover_fill_strong"))
                .interactive();
            if sel {
                dv = dv.fill(ui.fill("selected_fill"));
            }
            let row = ui.add(tabs, dv);
            if sel {
                let bar = ui.fill("accent");
                ui.add(
                    row,
                    Div::new()
                        .abs(Some(0.0), Some(d(ui, "settings.selection_top")), None, None)
                        .size(d(ui, "settings.selection_w"), d(ui, "settings.selection_h"))
                        .fill(bar)
                        .radius(d(ui, "settings.selection_radius")),
                );
            }
            ui.icon(row, icon, d(ui, "icon.sm"), Some(if sel { "accent" } else { "tab_icon" }));
            ui.label(row, name, if sel { "tab_selected" } else { "tab" });
            self.tabs.push((row, tab));
        }
        for (l, off) in self.lists.iter().zip(offsets) {
            if let (Some(id), true) = (l, off > 0.0) {
                self.ui.set_scroll(*id, off);
            }
        }
        self.rebuild = false;
    }

    pub fn output(&mut self, out: &mut Output) {
        // The host polls devices only while the Audio tab is on screen.
        let want = self.open && self.tab == Tab::Audio;
        if want != self.watching {
            self.watching = want;
            out.commands.push(Command { id: CommandId(0), kind: CommandKind::Host { name: "audio.watch_devices".into(), args_json: serde_json::json!({ "on": want }).to_string() } });
        }
        if !self.open {
            if self.sent.take().is_some() {
                out.panels.push(PanelUpdate::Remove { id: PAGE });
            }
            return;
        }
        if self.rebuild {
            self.build();
            if self.hand.is_none() {
                self.ui.pointer_leave();
            }
        }
        let dl = self.ui.update().cloned().or_else(|| self.sent.is_none().then(|| self.ui.current().cloned()).flatten());
        let Some(dl) = dl else { return };
        if self.sent != Some(dl.size) {
            let pose = Pose { pos: PAGE_POS, rot: [0.0, 0.0, 0.0, 1.0] };
            out.panels.push(PanelUpdate::Set {
                id: PAGE,
                desc: PanelDesc { width_m: dl.size[0] * METRES_PER_PX, placement: Placement::Anchor(pose), display: dl.clone(), interactive: true, accepts: Vec::new() },
            });
            self.sent = Some(dl.size);
        } else {
            out.panels.push(PanelUpdate::Display { id: PAGE, display: dl });
        }
    }

    #[cfg(test)]
    pub fn switch_center(&mut self, field: Field) -> Option<(f32, f32)> {
        self.ui.layout();
        let id = self.switches.iter().find(|(_, f)| *f == field)?.0;
        let r = self.ui.rect(id);
        Some((r.x + r.w * 0.5, r.y + r.h * 0.5))
    }

    #[cfg(test)]
    pub fn tab_center(&mut self, tab: Tab) -> Option<(f32, f32)> {
        self.ui.layout();
        let id = self.tabs.iter().find(|(_, t)| *t == tab)?.0;
        let r = self.ui.rect(id);
        Some((r.x + r.w * 0.5, r.y + r.h * 0.5))
    }
}

// ---------------------------------------------------------------- the dashboard's hook

/// The settings page and the volume panel, driven from the dashboard's update.
#[derive(Default)]
pub struct Panels {
    pub page: Page,
    pub volume: VolumePanel,
    theme: Option<String>,
    over_game: bool,
}

impl Panels {
    /// Every event of an update (the dashboard handles them too).
    pub fn event(&mut self, ev: &Event, now: u64, poses: Option<&Poses>, out: &mut Output) {
        match ev {
            Event::Theme(t) => {
                if self.theme.as_ref() != Some(t) {
                    self.theme = Some(t.clone());
                    self.page.set_theme(t);
                    self.volume.set_theme(t);
                }
            }
            Event::OverGame(g) => {
                self.over_game = *g;
                self.volume.set_over_game(*g);
            }
            Event::OverlayVisible(false) => {
                self.page.close();
                self.volume.release();
            }
            Event::BusSignal { name, body } if name == SIGNAL => match serde_json::from_str::<Values>(body) {
                Ok(v) => {
                    self.page.set_values(v);
                    self.volume.set_enabled(v.volume_panel);
                    self.volume.hover_haptics = v.hover_haptics;
                    HOVER_HAPTICS.store(v.hover_haptics, std::sync::atomic::Ordering::Relaxed);
                }
                Err(e) => ember_proto::guest::log_string(ember_proto::guest::LOG_WARN, format!("dashboard: bad Settings signal: {e}")),
            },
            Event::BusSignal { name, body } if name == DEVICES_SIGNAL => match serde_json::from_str::<Devices>(body) {
                Ok(d) => self.page.set_devices(d),
                Err(e) => ember_proto::guest::log_string(ember_proto::guest::LOG_WARN, format!("dashboard: bad AudioDevices signal: {e}")),
            },
            Event::BusSignal { name, body } if name == volume::SIGNAL => self.volume.set_device(body, now),
            // 8: the page closes when a window is shown.
            Event::BusSignal { name, body } if name == "ItemsChanged" => {
                if crate::model::parse_items(body).is_ok_and(|items| items.iter().any(|i| i.shown)) {
                    self.page.close();
                }
            }
            Event::Pointer { panel: PAGE, hand, x, y, kind } => {
                if let Some((Field::VolumePanel, on)) = self.page.pointer(*hand, *x, *y, *kind, out) {
                    self.volume.set_enabled(on);
                }
            }
            Event::Pointer { panel: volume::PANEL, hand, x, y, kind } => self.volume.pointer(*hand, *x, *y, *kind, poses, now, out),
            _ => {}
        }
    }

    /// The Ember symbol on an empty dashboard.
    pub fn ember_clicked(&mut self) {
        self.page.toggle();
    }

    /// Panel updates. `launcher`: the island (None until laid out); `dock_w_px`: the dock
    /// panel's width (1 mm per px, centred on `dock_x`).
    pub fn output(&mut self, launcher: Option<Launcher>, dock_x: f32, dock_w_px: f32, poses: Option<&Poses>, now_ns: u64, out: &mut Output) {
        self.volume.follow(poses, now_ns);
        let island_h = self.page.ui.dim("launcher.island_h");
        let dock = launcher.filter(|_| dock_w_px > 0.0).map(|l| Dock::from_launcher(&l, dock_x - dock_w_px * 0.0005, island_h));
        self.volume.output(dock, out);
        self.page.output(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launcher() -> Launcher {
        Launcher { left: -0.3, center_x: 0.0, bottom: -0.5, z: -0.35 }
    }

    fn settings(json: &str) -> Event {
        Event::BusSignal { name: SIGNAL.into(), body: json.into() }
    }

    fn ptr(panel: PanelId, xy: (f32, f32), kind: PointerKind) -> Event {
        Event::Pointer { panel, hand: Hand::Right, x: xy.0, y: xy.1, kind }
    }

    fn click(p: &mut Panels, panel: PanelId, xy: (f32, f32), out: &mut Output) {
        for k in [PointerKind::Enter, PointerKind::Down(Button::Primary), PointerKind::Up(Button::Primary)] {
            p.event(&ptr(panel, xy, k), 0, None, out);
        }
    }

    fn set_settings(out: &Output) -> Vec<String> {
        out.commands
            .iter()
            .filter_map(|c| match &c.kind {
                CommandKind::SetSetting { key, value_json } if key == KEY => Some(value_json.clone()),
                _ => None,
            })
            .collect()
    }

    fn devices_signal(json: &str) -> Event {
        Event::BusSignal { name: DEVICES_SIGNAL.into(), body: json.into() }
    }

    fn device_key_values(out: &Output) -> Vec<(String, String)> {
        out.commands
            .iter()
            .filter_map(|c| match &c.kind {
                CommandKind::SetSetting { key, value_json } if key != KEY => Some((key.clone(), value_json.clone())),
                _ => None,
            })
            .collect()
    }

    const DEVICES: &str = r#"{"available":true,
        "outputs":[{"name":"spk","desc":"Built-in Speakers","connected":true},{"name":"usb","desc":"A very long device description that surely needs shortening","connected":false}],
        "inputs":[{"name":"mic","desc":"Built-in Mic","connected":true}],
        "output":"usb","input":null}"#;

    fn audio_page() -> (Panels, Output) {
        let mut p = Panels::default();
        let mut out = Output::default();
        p.ember_clicked();
        p.event(&devices_signal(DEVICES), 0, None, &mut out);
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        (p, out)
    }

    fn row_center(p: &mut Panels, pick: &Pick) -> (f32, f32) {
        p.page.ui.layout();
        let id = p.page.picks.iter().find(|(_, k)| k == pick).unwrap().0;
        let r = p.page.ui.rect(id);
        (r.x + r.w * 0.5, r.y + r.h * 0.5)
    }

    #[test]
    fn audio_tab_lists_devices_and_marks_the_preferred_one() {
        let (mut p, out) = audio_page();
        assert_eq!(p.page.tab, Tab::Audio);
        // Desktop default + devices per column; the missing preferred one stays listed.
        let kinds: Vec<_> = p.page.picks.iter().map(|(_, k)| k.clone()).collect();
        assert_eq!(kinds.iter().filter(|k| matches!(k, Pick::Device(Dir::Output, _))).count(), 3);
        assert_eq!(kinds.iter().filter(|k| matches!(k, Pick::Device(Dir::Input, _))).count(), 2);
        assert!(kinds.contains(&Pick::Device(Dir::Output, Some("usb".into()))) && kinds.last() == Some(&Pick::Defaults));
        // The page asked the host to poll while it is open.
        assert!(out.commands.iter().any(|c| matches!(&c.kind, CommandKind::Host { name, args_json } if name == "audio.watch_devices" && args_json == r#"{"on":true}"#)));
        // The button fits on the page.
        let (_, y) = row_center(&mut p, &Pick::Defaults);
        assert!(y < 720.0 - 20.0, "{y}");
        // Long names are cut at 36 characters + an ellipsis; the hint shows the full one on hover.
        let long = "A very long device description that surely needs shortening";
        assert!(ember_ui::shorten(long, NAME_CHARS).chars().count() == 37);
        let xy = row_center(&mut p, &Pick::Device(Dir::Output, Some("usb".into())));
        let mut out = Output::default();
        p.event(&ptr(PAGE, xy, PointerKind::Enter), 0, None, &mut out);
        assert_eq!(p.page.hint, long);
        // Closing the page stops the polling.
        p.event(&Event::OverlayVisible(false), 0, None, &mut out);
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        assert!(out.commands.iter().any(|c| matches!(&c.kind, CommandKind::Host { args_json, .. } if args_json == r#"{"on":false}"#)));
    }

    #[test]
    fn choosing_a_device_sends_the_key_once() {
        let (mut p, _) = audio_page();
        let mut out = Output::default();
        let xy = row_center(&mut p, &Pick::Device(Dir::Output, Some("spk".into())));
        click(&mut p, PAGE, xy, &mut out);
        p.page.output(&mut out);
        assert_eq!(device_key_values(&out), [("ember_audio_output".to_string(), r#""spk""#.to_string())]);
        assert_eq!(p.page.devices.output.as_deref(), Some("spk"));
        // The same row again: nothing new.
        let xy = row_center(&mut p, &Pick::Device(Dir::Output, Some("spk".into())));
        click(&mut p, PAGE, xy, &mut out);
        assert_eq!(device_key_values(&out).len(), 1);
        // Microphone: Desktop default is already selected, a device is chosen, then default again.
        let xy = row_center(&mut p, &Pick::Device(Dir::Input, Some("mic".into())));
        click(&mut p, PAGE, xy, &mut out);
        let xy = row_center(&mut p, &Pick::Device(Dir::Input, None));
        click(&mut p, PAGE, xy, &mut out);
        let v = device_key_values(&out);
        assert_eq!(v[1], ("ember_audio_input".to_string(), r#""mic""#.to_string()));
        assert_eq!(v[2], ("ember_audio_input".to_string(), "null".to_string()));
    }

    #[test]
    fn use_desktop_defaults_clears_both() {
        let (mut p, _) = audio_page();
        let mut out = Output::default();
        let xy = row_center(&mut p, &Pick::Defaults);
        click(&mut p, PAGE, xy, &mut out);
        assert_eq!(device_key_values(&out), [("ember_audio_defaults".to_string(), "{}".to_string())]);
        assert_eq!((p.page.devices.output.clone(), p.page.devices.input.clone()), (None, None));
    }

    #[test]
    fn without_pactl_the_page_says_so() {
        let mut p = Panels::default();
        let mut out = Output::default();
        p.ember_clicked();
        p.event(&devices_signal(r#"{"available":false}"#), 0, None, &mut out);
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        assert!(p.page.picks.is_empty());
        assert_eq!(p.page.hint, NO_PACTL);
    }

    #[test]
    fn values_parse_with_defaults() {
        let v: Values = serde_json::from_str(r#"{"agent":false}"#).unwrap();
        assert_eq!(v, Values { agent: false, ..Values::default() });
    }

    #[test]
    fn page_opens_closes_and_switches_send_settings() {
        let mut p = Panels::default();
        let mut out = Output::default();
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        assert!(!out.panels.iter().any(|u| matches!(u, PanelUpdate::Set { id: PAGE, .. })), "closed at start");
        p.ember_clicked();
        let mut out = Output::default();
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        let size = out.panels.iter().find_map(|u| match u {
            PanelUpdate::Set { id: PAGE, desc } => Some(desc.display.size),
            _ => None,
        });
        assert_eq!(size, Some([1100.0, 720.0]));
        assert_eq!(p.page.tab, Tab::Audio);
        let xy = p.page.tab_center(Tab::General).unwrap();
        click(&mut p, PAGE, xy, &mut Output::default());
        p.page.output(&mut Output::default());
        // Turn the agent off: the switch flips at once and the host is told.
        let xy = p.page.switch_center(Field::Agent).unwrap();
        let mut out = Output::default();
        click(&mut p, PAGE, xy, &mut out);
        assert_eq!(set_settings(&out), vec![r#"{"agent":false}"#.to_string()]);
        assert!(!p.page.values.agent);
        // The host's answer keeps it; another value from the host wins.
        p.event(&settings(r#"{"agent":false,"volume_panel":true,"sounds":true,"key_sounds":true,"hover_haptics":true}"#), 0, None, &mut out);
        assert!(!p.page.values.agent);
        // A shown window closes the page.
        p.event(&Event::BusSignal { name: "ItemsChanged".into(), body: r#"[{"id":"win:1","kind":"window","shown":true}]"#.into() }, 0, None, &mut out);
        assert!(!p.page.is_open());
        let mut out = Output::default();
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        assert!(out.panels.iter().any(|u| matches!(u, PanelUpdate::Remove { id: PAGE })));
        // The overlay hiding closes it too.
        p.ember_clicked();
        assert!(p.page.is_open());
        p.event(&Event::OverlayVisible(false), 0, None, &mut out);
        assert!(!p.page.is_open());
    }

    #[test]
    fn screenshot_shortcut_switch_sends_and_defaults_on() {
        assert!(Values::default().screenshot_shortcut);
        let v: Values = serde_json::from_str(r#"{"screenshot_shortcut":false}"#).unwrap();
        assert!(!v.screenshot_shortcut);
        let mut p = Panels::default();
        p.ember_clicked();
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut Output::default());
        let xy = p.page.tab_center(Tab::Controls).unwrap();
        click(&mut p, PAGE, xy, &mut Output::default());
        p.page.output(&mut Output::default());
        let xy = p.page.switch_center(Field::ScreenshotShortcut).unwrap();
        let mut out = Output::default();
        click(&mut p, PAGE, xy, &mut out);
        assert_eq!(set_settings(&out), vec![r#"{"screenshot_shortcut":false}"#.to_string()]);
        assert!(!p.page.values.screenshot_shortcut);
    }

    #[test]
    fn every_tab_fits_the_page() {
        let mut p = Panels::default();
        p.ember_clicked();
        let mut out = Output::default();
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        assert_eq!(TABS.len(), 5);
        for (tab, _, name) in TABS {
            let xy = p.page.tab_center(tab).unwrap();
            click(&mut p, PAGE, xy, &mut out);
            p.page.output(&mut out);
            p.page.ui.layout();
            // Every tab button sits inside the page too.
            let last_tab = p.page.tabs.last().unwrap().0;
            let r = p.page.ui.rect(last_tab);
            assert!(r.y + r.h <= 720.0 - 16.0, "{name}: tabs end at {}", r.y + r.h);
            let bottom = match (p.page.last, p.page.skies.last()) {
                (Some(id), _) | (None, Some(&(id, _))) => {
                    let r = p.page.ui.rect(id);
                    r.y + r.h
                }
                _ => continue, // Audio's lists scroll; About is fixed art.
            };
            assert!(bottom <= 720.0 - 36.0, "{name}: content ends at {bottom}");
        }
    }

    #[test]
    fn tabs_switch_pages() {
        let mut p = Panels::default();
        p.ember_clicked();
        let mut out = Output::default();
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        let xy = p.page.tab_center(Tab::About).unwrap();
        click(&mut p, PAGE, xy, &mut out);
        assert_eq!(p.page.tab, Tab::About);
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        assert!(p.page.switch_center(Field::Agent).is_none(), "no switches on About");
        let display = p.page.ui.current().unwrap();
        assert!(display.prims.iter().any(|primitive| matches!(
            primitive,
            ember_ui::display::Primitive::Image(image) if image.id == "asset:ember-mascot-front" && image.tint.is_none()
        )));
    }

    #[test]
    fn environment_choices_send_only_changes_and_follow_host() {
        let mut p = Panels::default();
        p.ember_clicked();
        let mut out = Output::default();
        p.page.output(&mut out);
        let xy = p.page.tab_center(Tab::Environment).unwrap();
        click(&mut p, PAGE, xy, &mut out);
        p.page.output(&mut out);
        assert_eq!(p.page.tab, Tab::Environment);
        assert!(!p.page.values.afterglow);
        for afterglow in [true, true, false] {
            let id = p.page.skies.iter().find(|(_, value)| *value == afterglow).unwrap().0;
            let r = p.page.ui.rect(id);
            assert!(r.w > 600.0 && r.y + r.h < 720.0);
            click(&mut p, PAGE, (r.x + r.w * 0.5, r.y + r.h * 0.5), &mut out);
            p.page.output(&mut out);
            assert_eq!(p.page.values.afterglow, afterglow);
        }
        assert_eq!(set_settings(&out), [r#"{"afterglow":true}"#, r#"{"afterglow":false}"#]);
        p.event(&settings(r#"{"afterglow":true}"#), 0, None, &mut out);
        assert!(p.page.values.afterglow && p.page.rebuild);
        p.event(&settings(r#"{"afterglow_unavailable":true}"#), 0, None, &mut out);
        p.page.output(&mut out);
        assert_eq!(p.page.skies.len(), 1);
        assert!(!p.page.skies[0].1);
    }

    #[test]
    fn volume_panel_follows_the_setting() {
        let mut p = Panels::default();
        let mut out = Output::default();
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        let (pose, size) = p.volume.sent_pose().expect("shown by default");
        // Well left of the dock panel (900 px wide, centred on 0), a little below the island.
        assert!(pose.pos[0] + size[0] * 0.0005 <= -0.45 - 0.1, "{pose:?} {size:?}");
        assert!((pose.pos[1] - (-0.5 + 0.05 - 0.04)).abs() < 1e-4, "{pose:?}");
        // Turned towards the head (1.2 m behind the anchor): its normal points right and up.
        let n = glam::Quat::from_array(pose.rot) * glam::Vec3::Z;
        assert!(n.x > 0.2 && n.y > 0.0 && n.z > 0.0, "{n:?}");
        // Turned off in settings: removed. On again: back.
        p.event(&settings(r#"{"volume_panel":false}"#), 0, None, &mut out);
        let mut out = Output::default();
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        assert!(out.panels.iter().any(|u| matches!(u, PanelUpdate::Remove { id: volume::PANEL })));
        p.event(&settings(r#"{"volume_panel":true}"#), 0, None, &mut out);
        let mut out = Output::default();
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        assert!(out.panels.iter().any(|u| matches!(u, PanelUpdate::Set { id: volume::PANEL, .. })));
        // The page's switch hides it right away (before the host answers).
        p.ember_clicked();
        p.page.tab = Tab::General;
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        let xy = p.page.switch_center(Field::VolumePanel).unwrap();
        click(&mut p, PAGE, xy, &mut out);
        assert!(!p.volume.enabled());
    }

    #[test]
    fn volume_panel_sends_changes_and_holds_them_against_polls() {
        let mut p = Panels::default();
        let mut out = Output::default();
        p.event(&Event::BusSignal { name: volume::SIGNAL.into(), body: r#"{"available":true,"volume":0.4,"muted":false}"#.into() }, 0, None, &mut out);
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        assert!((p.volume.value - 0.4).abs() < 1e-6);
        // Mute.
        let xy = p.volume.center_of("button").unwrap();
        let mut out = Output::default();
        click(&mut p, volume::PANEL, xy, &mut out);
        let hosts: Vec<_> = out
            .commands
            .iter()
            .filter_map(|c| match &c.kind {
                CommandKind::Host { name, args_json } => Some(format!("{name} {args_json}")),
                _ => None,
            })
            .collect();
        assert_eq!(hosts, vec![r#"audio.set_mute {"muted":true}"#.to_string()]);
        assert!(p.volume.muted);
        // A stale poll right after does not undo it; a later one does show the device.
        p.event(&Event::BusSignal { name: volume::SIGNAL.into(), body: r#"{"available":true,"volume":0.4,"muted":false}"#.into() }, 1_000_000_000, None, &mut out);
        assert!(p.volume.muted);
        p.event(&Event::BusSignal { name: volume::SIGNAL.into(), body: r#"{"available":true,"volume":0.7,"muted":false}"#.into() }, 3_000_000_000, None, &mut out);
        assert!(!p.volume.muted && (p.volume.value - 0.7).abs() < 1e-6);
        // Drag the slider to about 25%.
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        let start = p.volume.slider_x(0.5).unwrap();
        let end = p.volume.slider_x(0.25).unwrap();
        let mut out = Output::default();
        for (xy, k) in [(start, PointerKind::Enter), (start, PointerKind::Down(Button::Primary)), (end, PointerKind::Move), (end, PointerKind::Up(Button::Primary))] {
            p.event(&ptr(volume::PANEL, xy, k), 4_000_000_000, None, &mut out);
        }
        let last = out.commands.iter().rev().find_map(|c| match &c.kind {
            CommandKind::Host { name, args_json } if name == "audio.set_volume" => Some(args_json.clone()),
            _ => None,
        });
        let v: serde_json::Value = serde_json::from_str(&last.expect("a volume was sent")).unwrap();
        let v = v["volume"].as_f64().unwrap();
        assert!(v > 0.1 && v < 0.35, "{v}");
    }

    #[test]
    fn volume_panel_moves_with_the_grip() {
        let mut p = Panels::default();
        let mut out = Output::default();
        p.event(&Event::BusSignal { name: volume::SIGNAL.into(), body: r#"{"available":true,"volume":0.4,"muted":false}"#.into() }, 0, None, &mut out);
        p.output(Some(launcher()), 0.0, 900.0, None, 0, &mut out);
        let (pose0, size) = p.volume.sent_pose().unwrap();
        let ident = [0.0, 0.0, 0.0, 1.0];
        let hand_at = |x: f32| Pose { pos: [x, pose0.pos[1], 0.0], rot: ident };
        let mut poses = Poses { anchor: Some(Pose { pos: [0.0; 3], rot: ident }), ..Default::default() };
        // The hand points straight at the panel's centre.
        poses.hands[1] = Some(hand_at(pose0.pos[0]));
        let centre = (size[0] * 0.5, size[1] * 0.5);
        p.event(&ptr(volume::PANEL, centre, PointerKind::Down(Button::Grip)), 0, Some(&poses), &mut out);
        assert!(p.volume.grabbed());
        poses.hands[1] = Some(hand_at(pose0.pos[0] + 0.2));
        let mut out = Output::default();
        p.output(Some(launcher()), 0.0, 900.0, Some(&poses), 0, &mut out);
        let (pose1, _) = p.volume.sent_pose().unwrap();
        assert!((pose1.pos[0] - pose0.pos[0] - 0.2).abs() < 1e-4, "{pose0:?} -> {pose1:?}");
        assert!(out.panels.iter().any(|u| matches!(u, PanelUpdate::Place { id: volume::PANEL, .. })));
        p.event(&ptr(volume::PANEL, (-1.0, -1.0), PointerKind::Up(Button::Grip)), 0, Some(&poses), &mut out);
        assert!(!p.volume.grabbed());
    }
}
