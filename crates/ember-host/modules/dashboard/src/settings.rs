//! The dashboard's settings page (FEATURES 8).
//!
//! The Settings rail button opens the page. General holds the agent and feedback switches.
//! The host saves these values in `$XDG_CONFIG_HOME/ember/settings.toml`. It sends the effective
//! values in the `Settings` signal, and switches send changes through `ember_settings`.
//!
//! Audio devices and their restore on exit belong to the Patch Bay (audio routing) page.

use serde::Deserialize;
use ember_proto::{Button, Command, CommandId, CommandKind, Event, Hand, Output, PanelDesc, PanelId, PanelUpdate, Placement, PointerKind, Pose, SoundCue};
use ember_ui::display::{Fill, Rgba, Stop};
use ember_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};


pub const PAGE: PanelId = PanelId(20);
pub const SIGNAL: &str = "Settings";

/// The user's hover-haptics switch, for hover pulses sent anywhere in the module (the module
/// is single-threaded; this mirrors the last `Settings` signal).
pub static HOVER_HAPTICS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn hover_haptics() -> bool {
    HOVER_HAPTICS.load(std::sync::atomic::Ordering::Relaxed)
}
pub const KEY: &str = "ember_settings";

/// FEATURES 8: 1100×720 px at 0.78 m per 720 px.
const METRES_PER_PX: f32 = 0.78 / 720.0;
/// The main area's centre (the flat window row, see the orb's offset), a hair in front of it.
const PAGE_POS: [f32; 3] = [0.0, 0.08, -0.34];
/// Switch rows: shorter than 8.7's 104 px so every group (with Display) fits the page.
const ROW_H: f32 = 68.0;

/// The host's `Settings` signal.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Values {
    pub afterglow: bool,
    pub afterglow_unavailable: bool,
    pub agent: bool,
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
        Values { afterglow: false, afterglow_unavailable: false, agent: true, sounds: true, key_sounds: true, hover_haptics: true, block_game_input: true, screenshot_shortcut: true, ui_sound_commands: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Agent,
    Sounds,
    KeySounds,
    HoverHaptics,
    BlockGameInput,
    ScreenshotShortcut,
}

const COMPONENTS: [Field; 1] = [Field::Agent];
const CONTROLS: [Field; 2] = [Field::BlockGameInput, Field::ScreenshotShortcut];
const FEEDBACK: [Field; 3] = [Field::Sounds, Field::KeySounds, Field::HoverHaptics];

impl Field {
    pub fn key(self) -> &'static str {
        match self {
            Field::Agent => "agent",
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
    General,
    Controls,
    Environment,
    About,
}

const TABS: [(Tab, &str, &str); 4] = [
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
    /// The last switch group on the page (for the fit test).
    last: Option<Id>,
    /// The General tab's App UI scale slider: the desktop's selectable scales, the current one's
    /// index, and the slider and its readout. The scale is applied when the slider is let go.
    ui_scales: Vec<f64>,
    ui_index: usize,
    ui_slider: Option<Id>,
    ui_readout: Option<Id>,
    ui_drag: bool,
    rebuild: bool,
    sent: Option<([f32; 2], Pose)>,
    pub placement: Pose,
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
            tab: Tab::General,
            values: Values::default(),
            switches: Vec::new(),
            tabs: Vec::new(),
            skies: Vec::new(),
            last: None,
            ui_scales: Vec::new(),
            ui_index: 0,
            ui_slider: None,
            ui_readout: None,
            ui_drag: false,
            rebuild: true,
            sent: None,
            placement: Pose { pos: PAGE_POS, rot: [0.0, 0.0, 0.0, 1.0] },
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

    /// The desktop's selectable app UI scales and the current one (from the layout).
    pub fn set_ui_scales(&mut self, scales: &[f64], current: f32) {
        let index = scales.iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| (**a - current as f64).abs().total_cmp(&(**b - current as f64).abs()))
            .map_or(0, |(i, _)| i);
        if self.ui_drag {
            return;
        }
        if self.ui_scales != scales {
            self.ui_scales = scales.to_vec();
            self.ui_index = index;
            self.rebuild |= self.open && self.tab == Tab::General;
        } else if self.ui_index != index {
            self.ui_index = index;
            if let Some(slider) = self.ui_slider {
                self.ui.set_slider(slider, index as f32);
                self.update_ui_readout(index);
            }
        }
    }

    fn update_ui_readout(&mut self, index: usize) {
        if let (Some(label), Some(value)) = (self.ui_readout, self.ui_scales.get(index)) {
            self.ui.set_text(label, &format!("{:.0}%", value * 100.0));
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
        self.switches.iter().any(|(i, _)| *i == id) || self.tabs.iter().any(|(i, _)| *i == id) || self.skies.iter().any(|(i, _)| *i == id)
    }

    pub fn pointer(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind, out: &mut Output) {
        if !self.open {
            return;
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
                self.ui_drag = self.ui_slider.is_some() && self.ui.hovered() == self.ui_slider;
                events.extend(self.ui.pointer_down());
            }
            PointerKind::Up(Button::Primary) if self.hand.is_none_or(|h| h == hand) => {
                events = if x >= 0.0 { self.ui.pointer_move(x, y) } else { self.ui.pointer_leave() };
                events.extend(self.ui.pointer_up());
                if std::mem::take(&mut self.ui_drag)
                    && let Some(slider) = self.ui_slider
                {
                    let index = (self.ui.slider_value(slider).round().max(0.0) as usize).min(self.ui_scales.len().saturating_sub(1));
                    if index != self.ui_index
                        && let Some(&scale) = self.ui_scales.get(index)
                    {
                        self.ui_index = index;
                        out.commands.push(Command {
                            id: CommandId(0),
                            kind: CommandKind::Bridge { method: "SetDashboardScale".into(), args_json: serde_json::json!([scale]).to_string() },
                        });
                        self.feedback(out, hand, true);
                    }
                }
            }
            PointerKind::Scroll { dy, .. } => {
                self.ui.scroll(dy);
            }
            _ => {}
        }
        for e in events {
            match e {
                ember_ui::Event::HoverChanged(h) => {
                    if h.is_some_and(|id| self.interactive(id)) {
                        self.feedback(out, hand, false);
                    }
                }
                ember_ui::Event::SliderChanged(id, v) if self.ui_slider == Some(id) => self.update_ui_readout(v.round().max(0.0) as usize),
                ember_ui::Event::Toggled(id, on) => {
                    let Some(field) = self.switches.iter().find(|(i, _)| *i == id).map(|(_, f)| *f) else { continue };
                    field.set(&mut self.values, on);
                    out.commands.push(Command {
                        id: CommandId(0),
                        kind: CommandKind::SetSetting { key: KEY.into(), value_json: serde_json::json!({ field.key(): on }).to_string() },
                    });
                    self.feedback(out, hand, true);
                }
                ember_ui::Event::Click(id) => {
                    if let Some(tab) = self.tabs.iter().find(|(i, _)| *i == id).map(|(_, t)| *t) {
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

    fn build(&mut self) {
        let ui = &mut self.ui;
        ui.clear();
        self.switches.clear();
        self.tabs.clear();
        self.skies.clear();
        self.last = None;
        self.ui_slider = None;
        self.ui_readout = None;
        let d = |ui: &Ui, n: &str| ui.dim(n);
        let root = ui.root();
        let panel = ui.add(root, Div::new().row().w(d(ui, "settings.width")).h(d(ui, "settings.height")).surface(ui.theme(), "panel").clip());
        let page = ui.add(panel, Div::new().col().w(d(ui, "settings.page_w")).pad(d(ui, "settings.pad")).gap(d(ui, "space.md")));
        let (title, subtitle) = match self.tab {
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
                if self.tab == Tab::General && self.ui_scales.len() > 1 {
                    let group = ui.add(page, Div::new().col().w_pct(1.0).margin_ltrb(0.0, d(ui, "space.sm"), 0.0, 0.0));
                    self.last = Some(group);
                    ui.label(group, "Display", "heading");
                    let row = ui.add(group, Div::new().row().items(Align::CENTER).h(ROW_H).w_pct(1.0).gap(d(ui, "space.lg")));
                    let text = ui.add(row, Div::new().col().grow(1.0).gap(d(ui, "space.xs")));
                    ui.label(text, "App UI scale", "row_title");
                    ui.label(text, "The desktop's interface scale. Windows keep their size in VR.", "help");
                    let track = ui.add(row, Div::new().row().items(Align::CENTER).w(240.0));
                    let last = (self.ui_scales.len() - 1) as f32;
                    self.ui_slider = Some(ui.slider(track, 0.0, last, 1.0, self.ui_index as f32));
                    let value = ui.add(row, Div::new().w(64.0).center());
                    let readout = ui.label(value, "", "readout");
                    if let Some(scale) = self.ui_scales.get(self.ui_index) {
                        ui.set_text(readout, &format!("{:.0}%", scale * 100.0));
                    }
                    self.ui_readout = Some(readout);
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
        self.rebuild = false;
    }

    pub fn output(&mut self, out: &mut Output) {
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
        let size = dl.as_ref().map(|d| d.size).or(self.sent.map(|(size, _)| size));
        let Some(size) = size else { return };
        let placement = Placement::Anchor(self.placement);
        match dl {
            Some(dl) if self.sent.is_none_or(|(old, _)| old != size) => {
                out.panels.push(PanelUpdate::Set {
                    id: PAGE,
                    desc: PanelDesc { width_m: size[0] * METRES_PER_PX, placement, display: dl, interactive: true, accepts: Vec::new() },
                });
            }
            dl => {
                if let Some(display) = dl {
                    out.panels.push(PanelUpdate::Display { id: PAGE, display });
                }
                if self.sent.is_some_and(|(_, old)| old != self.placement) {
                    out.panels.push(PanelUpdate::Place { id: PAGE, placement });
                }
            }
        }
        self.sent = Some((size, self.placement));
    }

    #[cfg(test)]
    pub fn switch_center(&mut self, field: Field) -> Option<(f32, f32)> {
        self.ui.layout();
        let id = self.switches.iter().find(|(_, f)| *f == field)?.0;
        let r = self.ui.rect(id);
        Some((r.x + r.w * 0.5, r.y + r.h * 0.5))
    }

    #[cfg(test)]
    fn ui_slider_rect(&mut self) -> Option<ember_ui::display::Rect> {
        self.ui.layout();
        self.ui_slider.map(|id| self.ui.rect(id))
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

/// The settings page, driven from the dashboard's update.
#[derive(Default)]
pub struct Panels {
    pub page: Page,
    theme: Option<String>,
}

impl Panels {
    /// Every event of an update (the dashboard handles them too).
    pub fn event(&mut self, ev: &Event, out: &mut Output) {
        match ev {
            Event::Theme(t) => {
                if self.theme.as_ref() != Some(t) {
                    self.theme = Some(t.clone());
                    self.page.set_theme(t);
                }
            }
            Event::OverlayVisible(false) => self.page.close(),
            Event::BusSignal { name, body } if name == SIGNAL => match serde_json::from_str::<Values>(body) {
                Ok(v) => {
                    self.page.set_values(v);
                    HOVER_HAPTICS.store(v.hover_haptics, std::sync::atomic::Ordering::Relaxed);
                }
                Err(e) => ember_proto::guest::log_string(ember_proto::guest::LOG_WARN, format!("dashboard: bad Settings signal: {e}")),
            },
            Event::Pointer { panel: PAGE, hand, x, y, kind } => self.page.pointer(*hand, *x, *y, *kind, out),
            _ => {}
        }
    }

    /// The Ember symbol on an empty dashboard.
    pub fn ember_clicked(&mut self) {
        self.page.toggle();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(json: &str) -> Event {
        Event::BusSignal { name: SIGNAL.into(), body: json.into() }
    }

    fn ptr(panel: PanelId, xy: (f32, f32), kind: PointerKind) -> Event {
        Event::Pointer { panel, hand: Hand::Right, x: xy.0, y: xy.1, kind }
    }

    fn click(p: &mut Panels, panel: PanelId, xy: (f32, f32), out: &mut Output) {
        for k in [PointerKind::Enter, PointerKind::Down(Button::Primary), PointerKind::Up(Button::Primary)] {
            p.event(&ptr(panel, xy, k), out);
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

    #[test]
    fn values_parse_with_defaults() {
        let v: Values = serde_json::from_str(r#"{"agent":false}"#).unwrap();
        assert_eq!(v, Values { agent: false, ..Values::default() });
    }

    #[test]
    fn page_opens_closes_and_switches_send_settings() {
        let mut p = Panels::default();
        let mut out = Output::default();
        p.page.output(&mut out);
        assert!(!out.panels.iter().any(|u| matches!(u, PanelUpdate::Set { id: PAGE, .. })), "closed at start");
        p.ember_clicked();
        let mut out = Output::default();
        p.page.output(&mut out);
        let size = out.panels.iter().find_map(|u| match u {
            PanelUpdate::Set { id: PAGE, desc } => Some(desc.display.size),
            _ => None,
        });
        assert_eq!(size, Some([1100.0, 720.0]));
        assert_eq!(p.page.tab, Tab::General);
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
        p.event(&settings(r#"{"agent":false,"sounds":true,"key_sounds":true,"hover_haptics":true}"#), &mut out);
        assert!(!p.page.values.agent);
        // Desktop window updates still arrive while Settings is replacing the dashboard row.
        p.event(&Event::BusSignal { name: "ItemsChanged".into(), body: r#"[{"id":"win:1","kind":"window","shown":true}]"#.into() }, &mut out);
        assert!(p.page.is_open());
        p.page.close();
        let mut out = Output::default();
        p.page.output(&mut out);
        assert!(out.panels.iter().any(|u| matches!(u, PanelUpdate::Remove { id: PAGE })));
        // The overlay hiding closes it too.
        p.ember_clicked();
        assert!(p.page.is_open());
        p.event(&Event::OverlayVisible(false), &mut out);
        assert!(!p.page.is_open());
    }

    #[test]
    fn screenshot_shortcut_switch_sends_and_defaults_on() {
        assert!(Values::default().screenshot_shortcut);
        let v: Values = serde_json::from_str(r#"{"screenshot_shortcut":false}"#).unwrap();
        assert!(!v.screenshot_shortcut);
        let mut p = Panels::default();
        p.ember_clicked();
        p.page.output(&mut Output::default());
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
        p.page.set_ui_scales(&[1.0, 1.5, 2.0, 3.0], 2.0);
        p.ember_clicked();
        let mut out = Output::default();
        p.page.output(&mut out);
        assert_eq!(TABS.len(), 4);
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
    fn app_ui_scale_slider_applies_when_let_go() {
        let mut p = Panels::default();
        p.page.set_ui_scales(&[1.0, 1.5, 2.0, 3.0], 2.0);
        p.ember_clicked();
        let mut out = Output::default();
        p.page.output(&mut out);
        let xy = p.page.tab_center(Tab::General).unwrap();
        click(&mut p, PAGE, xy, &mut out);
        p.page.output(&mut out);
        let r = p.page.ui_slider_rect().expect("General has the App UI scale slider");
        let y = r.y + r.h * 0.5;
        let bridge = |out: &Output| -> Vec<(String, String)> {
            out.commands.iter().filter_map(|c| match &c.kind {
                CommandKind::Bridge { method, args_json } => Some((method.clone(), args_json.clone())),
                _ => None,
            }).collect()
        };
        let mut out = Output::default();
        for (x, kind) in [(r.x + 1.0, PointerKind::Enter), (r.x + 1.0, PointerKind::Down(Button::Primary)), (r.x + r.w / 3.0, PointerKind::Move)] {
            p.event(&ptr(PAGE, (x, y), kind), &mut out);
        }
        assert!(bridge(&out).is_empty(), "nothing is applied while dragging");
        p.event(&ptr(PAGE, (r.x + r.w / 3.0, y), PointerKind::Up(Button::Primary)), &mut out);
        assert_eq!(bridge(&out), [("SetDashboardScale".to_string(), "[1.5]".to_string())]);
    }

    #[test]
    fn tabs_switch_pages() {
        let mut p = Panels::default();
        p.ember_clicked();
        let mut out = Output::default();
        p.page.output(&mut out);
        let xy = p.page.tab_center(Tab::About).unwrap();
        click(&mut p, PAGE, xy, &mut out);
        assert_eq!(p.page.tab, Tab::About);
        p.page.output(&mut out);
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
        p.event(&settings(r#"{"afterglow":true}"#), &mut out);
        assert!(p.page.values.afterglow && p.page.rebuild);
        p.event(&settings(r#"{"afterglow_unavailable":true}"#), &mut out);
        p.page.output(&mut out);
        assert_eq!(p.page.skies.len(), 1);
        assert!(!p.page.skies[0].1);
    }

}
