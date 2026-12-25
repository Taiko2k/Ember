//! The dashboard's settings page (FEATURES 8).
//!
//! The Settings rail button opens the page: one board of floating cards with every setting on
//! show at once, no tabs and no backing panel. It takes the main window's place and width.
//! The host saves these values in `$XDG_CONFIG_HOME/halcyon/settings.toml`. It sends the effective
//! values in the `Settings` signal, and switches send changes through `halcyon_settings`.
//!
//! Audio devices and their restore on exit belong to the Patch Bay (audio routing) page.

use halcyon_l10n::{FluentArgs, Language, Preference};
use serde::Deserialize;
use halcyon_proto::{Button, DEFAULT_MEDIA_VOLUME, DEFAULT_SYSTEM_VOLUME, Command, CommandId, CommandKind, Event, Hand, Output, PanelDesc, PanelId, PanelUpdate, Placement, PointerKind, Pose, SoundCue};
use halcyon_ui::display::{Fill, Rgba, Stop};

use crate::LIFT;
use crate::model::MainFrame;
use halcyon_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};


pub const PAGE: PanelId = PanelId(20);
pub const SIGNAL: &str = "Settings";

/// The user's hover-haptics switch, for hover pulses sent anywhere in the module (the module
/// is single-threaded; this mirrors the last `Settings` signal).
pub static HOVER_HAPTICS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn hover_haptics() -> bool {
    HOVER_HAPTICS.load(std::sync::atomic::Ordering::Relaxed)
}
pub const KEY: &str = "halcyon_settings";

/// A sky's picture on its card, px.
const SKY_H: f32 = 104.0;

/// The host's `Settings` signal.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Values {
    pub language: Preference,
    pub ui_language: Language,
    pub afterglow: bool,
    pub afterglow_unavailable: bool,
    pub sounds: bool,
    pub system_volume: u8,
    pub media_volume: u8,
    pub key_sounds: bool,
    pub hover_haptics: bool,
    pub block_game_input: bool,
    pub screenshot_shortcut: bool,
    pub web_covers: bool,
    /// Whether the host can decode `CommandKind::Sound`.
    pub ui_sound_commands: bool,
}

impl Default for Values {
    fn default() -> Self {
        Values { language: Preference::System, ui_language: Language::En, afterglow: false, afterglow_unavailable: false, sounds: true, system_volume: DEFAULT_SYSTEM_VOLUME, media_volume: DEFAULT_MEDIA_VOLUME, key_sounds: true, hover_haptics: true, block_game_input: true, screenshot_shortcut: true, web_covers: true, ui_sound_commands: false }
    }
}

/// An agent the user can pick (also from the `Settings` signal).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct AgentChoice {
    pub id: String,
    pub name: String,
    pub installed: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Agents {
    /// Those that are on.
    pub agents_on: Vec<String>,
    pub agents: Vec<AgentChoice>,
    /// Those that Ollama has on this computer; none before it was asked.
    pub local_models: Option<Vec<LocalModel>>,
    pub local_offers: Vec<Offer>,
    /// Ollama did not answer when it was asked last.
    pub ollama_down: bool,
    /// The one that the local agent uses.
    pub local_model: Option<String>,
}

/// A model for the local agent.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct LocalModel {
    pub name: String,
    pub sees: bool,
}

/// A model that Ollama could download.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Offer {
    pub name: String,
    pub gb: f32,
    pub memory_gb: u32,
    pub percent: Option<u8>,
    pub problem: Option<String>,
}

/// The pages of the settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    General,
    Agents,
    Display,
}

/// What a button of a suggested model does.
#[derive(Clone, Debug, PartialEq)]
enum Get {
    /// Shows how large it is, and asks.
    Ask(String),
    Yes(String),
    No,
    Stop,
}

impl LocalModel {
    /// Without where it was loaded from.
    fn label(&self) -> &str {
        let name = self.name.rsplit('/').next().unwrap_or(&self.name);
        name.strip_suffix(":latest").unwrap_or(name)
    }
}

/// So many fit on the page.
const MODELS: usize = 6;

impl Agents {
    fn on(&self, id: &str) -> bool {
        self.agents_on.iter().any(|a| a == id)
    }

    /// Codex and Claude always, the others when they are installed (or on).
    fn offered(&self) -> impl Iterator<Item = &AgentChoice> {
        self.agents.iter().filter(|a| a.installed || self.on(&a.id) || matches!(a.id.as_str(), "codex" | "claude" | "local"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Sounds,
    KeySounds,
    HoverHaptics,
    BlockGameInput,
    ScreenshotShortcut,
    WebCovers,
}

const CONTROLS: [Field; 2] = [Field::BlockGameInput, Field::ScreenshotShortcut];
const FEEDBACK: [Field; 3] = [Field::Sounds, Field::KeySounds, Field::HoverHaptics];

impl Field {
    pub fn key(self) -> &'static str {
        match self {
            Field::Sounds => "sounds",
            Field::KeySounds => "key_sounds",
            Field::HoverHaptics => "hover_haptics",
            Field::BlockGameInput => "block_game_input",
            Field::ScreenshotShortcut => "screenshot_shortcut",
            Field::WebCovers => "web_covers",
        }
    }

    fn messages(self) -> (&'static str, &'static str) {
        match self {
            Field::Sounds => ("settings-ui-sounds", "settings-ui-sounds-help"),
            Field::KeySounds => ("settings-key-sounds", "settings-key-sounds-help"),
            Field::HoverHaptics => ("settings-hover-haptics", "settings-hover-haptics-help"),
            Field::BlockGameInput => ("settings-block-input", "settings-block-input-help"),
            Field::ScreenshotShortcut => ("settings-screenshot", "settings-screenshot-help"),
            Field::WebCovers => ("settings-web-covers", "settings-web-covers-help"),
        }
    }

    pub fn get(self, v: &Values) -> bool {
        match self {
            Field::Sounds => v.sounds,
            Field::KeySounds => v.key_sounds,
            Field::HoverHaptics => v.hover_haptics,
            Field::BlockGameInput => v.block_game_input,
            Field::ScreenshotShortcut => v.screenshot_shortcut,
            Field::WebCovers => v.web_covers,
        }
    }

    fn set(self, v: &mut Values, on: bool) {
        match self {
            Field::Sounds => v.sounds = on,
            Field::KeySounds => v.key_sounds = on,
            Field::HoverHaptics => v.hover_haptics = on,
            Field::BlockGameInput => v.block_game_input = on,
            Field::ScreenshotShortcut => v.screenshot_shortcut = on,
            Field::WebCovers => v.web_covers = on,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Volume {
    System,
    Media,
}

impl Volume {
    fn key(self) -> &'static str {
        match self {
            Self::System => "system_volume",
            Self::Media => "media_volume",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::System => "settings-system-volume",
            Self::Media => "settings-media-volume",
        }
    }

    fn value(self, values: &mut Values) -> &mut u8 {
        match self {
            Self::System => &mut values.system_volume,
            Self::Media => &mut values.media_volume,
        }
    }
}

// ---------------------------------------------------------------- the page

pub struct Page {
    ui: Ui,
    open: bool,
    pub values: Values,
    switches: Vec<(Id, Field)>,
    skies: Vec<(Id, bool)>,
    agents: Agents,
    agent_buttons: Vec<(Id, String)>,
    model_buttons: Vec<(Id, String)>,
    get_buttons: Vec<(Id, Get)>,
    tab: Tab,
    tabs: Vec<(Id, Tab)>,
    /// The suggested model that the user is asked about.
    asked: Option<String>,
    language_buttons: Vec<(Id, Preference)>,
    volume_sliders: Vec<(Id, Id, Volume)>,
    volume_drag: Option<(Hand, Id)>,
    over_game: bool,
    /// The App UI scale slider: the desktop's selectable scales, the current one's
    /// index, and the slider and its readout. The scale is applied when the slider is let go.
    ui_scales: Vec<f64>,
    ui_index: usize,
    ui_slider: Option<Id>,
    ui_readout: Option<Id>,
    ui_drag: bool,
    rebuild: bool,
    /// Size in px, pose and width in metres.
    sent: Option<([f32; 2], Pose, f32)>,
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
            values: Values::default(),
            switches: Vec::new(),
            skies: Vec::new(),
            agents: Agents::default(),
            agent_buttons: Vec::new(),
            model_buttons: Vec::new(),
            get_buttons: Vec::new(),
            tab: Tab::General,
            tabs: Vec::new(),
            asked: None,
            language_buttons: Vec::new(),
            volume_sliders: Vec::new(),
            volume_drag: None,
            over_game: false,
            ui_scales: Vec::new(),
            ui_index: 0,
            ui_slider: None,
            ui_readout: None,
            ui_drag: false,
            rebuild: true,
            sent: None,
            hand: None,
        }
    }

    pub fn advance_motion(&mut self, dt_ms: f32) {
        self.ui.advance_motion(dt_ms);
    }

    pub fn set_over_game(&mut self, over: bool) {
        self.over_game = over;
        self.rebuild = true;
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
        self.asked = None;
        self.hand = None;
        self.volume_drag = None;
        self.ui.pointer_leave();
        self.ui.pointer_up();
    }

    fn set_theme(&mut self, toml: &str) {
        let changed = if toml.trim().is_empty() { self.ui.set_theme(Theme::default()) } else { self.ui.reload_theme(toml).unwrap_or(false) };
        if changed {
            self.switches.clear();
            self.skies.clear();
            self.agent_buttons.clear();
            self.model_buttons.clear();
            self.get_buttons.clear();
            self.tabs.clear();
            self.language_buttons.clear();
            self.volume_sliders.clear();
            self.volume_drag = None;
            self.ui_slider = None;
            self.ui_readout = None;
            self.rebuild = true;
            self.sent = None;
        }
    }

    /// The host's values (also its answer to a switch).
    pub fn set_values(&mut self, v: Values) {
        self.rebuild |= self.values.afterglow != v.afterglow || self.values.afterglow_unavailable != v.afterglow_unavailable
            || self.values.language != v.language || self.values.ui_language != v.ui_language;
        self.values = v;
        for (id, f) in &self.switches {
            self.ui.set_switch(*id, f.get(&v));
        }
        for &(slider, readout, field) in &self.volume_sliders {
            if self.volume_drag.is_none_or(|(_, held)| held != slider) {
                let value = *field.value(&mut self.values);
                self.ui.set_slider(slider, f32::from(value));
                self.ui.set_text(readout, &format!("{value}%"));
            }
        }
    }

    pub fn set_agents(&mut self, a: Agents) {
        if self.agents != a {
            self.agents = a;
            self.rebuild = true;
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
            self.rebuild = true;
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
        self.switches.iter().any(|(i, _)| *i == id) || self.skies.iter().any(|(i, _)| *i == id) || self.agent_buttons.iter().chain(&self.model_buttons).any(|(i, _)| *i == id) || self.get_buttons.iter().any(|(i, _)| *i == id) || self.tabs.iter().any(|(i, _)| *i == id)
            || self.language_buttons.iter().any(|(i, _)| *i == id)
            || self.volume_sliders.iter().any(|(i, _, _)| *i == id)
    }

    pub fn pointer(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind, out: &mut Output) {
        if !self.open || self.volume_drag.is_some_and(|(owner, _)| hand != owner) {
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
                if self.ui.dragging_slider()
                    && let Some(id) = self.ui.hovered().filter(|id| self.volume_sliders.iter().any(|(slider, _, _)| slider == id))
                {
                    self.volume_drag = Some((hand, id));
                }
            }
            PointerKind::Up(Button::Primary) if self.hand.is_none_or(|h| h == hand) => {
                events = if x >= 0.0 { self.ui.pointer_move(x, y) } else { self.ui.pointer_leave() };
                events.extend(self.ui.pointer_up());
                if let Some((_, slider)) = self.volume_drag.take()
                    && let Some(&(_, _, field)) = self.volume_sliders.iter().find(|(id, _, _)| *id == slider)
                {
                    let percent = self.ui.slider_value(slider).round() as u8;
                    let volume = field.value(&mut self.values);
                    if *volume != percent {
                        *volume = percent;
                        out.commands.push(Command {
                            id: CommandId(0),
                            kind: CommandKind::SetSetting { key: KEY.into(), value_json: serde_json::json!({ field.key(): percent }).to_string() },
                        });
                        self.feedback(out, hand, true);
                    }
                }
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
                halcyon_ui::Event::HoverChanged(h) => {
                    if h.is_some_and(|id| self.interactive(id)) {
                        self.feedback(out, hand, false);
                    }
                }
                halcyon_ui::Event::SliderChanged(id, v) if self.ui_slider == Some(id) => self.update_ui_readout(v.round().max(0.0) as usize),
                halcyon_ui::Event::SliderChanged(id, v) => {
                    if let Some(&(_, readout, _)) = self.volume_sliders.iter().find(|(slider, _, _)| *slider == id) {
                        self.ui.set_text(readout, &format!("{v:.0}%"));
                    }
                }
                halcyon_ui::Event::Toggled(id, on) => {
                    let Some(field) = self.switches.iter().find(|(i, _)| *i == id).map(|(_, f)| *f) else { continue };
                    field.set(&mut self.values, on);
                    out.commands.push(Command {
                        id: CommandId(0),
                        kind: CommandKind::SetSetting { key: KEY.into(), value_json: serde_json::json!({ field.key(): on }).to_string() },
                    });
                    self.feedback(out, hand, true);
                }
                halcyon_ui::Event::Click(id) => {
                    if let Some(&(_, afterglow)) = self.skies.iter().find(|(i, _)| *i == id)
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
                    if let Some(&(_, language)) = self.language_buttons.iter().find(|(i, _)| *i == id)
                        && language != self.values.language
                    {
                        out.commands.push(Command {
                            id: CommandId(0),
                            kind: CommandKind::SetSetting { key: KEY.into(), value_json: serde_json::json!({ "language": language }).to_string() },
                        });
                        self.feedback(out, hand, true);
                    }
                    if let Some(&(_, tab)) = self.tabs.iter().find(|(i, _)| *i == id)
                        && self.tab != tab
                    {
                        (self.tab, self.asked, self.rebuild) = (tab, None, true);
                        self.feedback(out, hand, true);
                    }
                    if let Some((_, get)) = self.get_buttons.iter().find(|(i, _)| *i == id).cloned() {
                        let call = match &get {
                            Get::Yes(name) => Some(("models.download", serde_json::json!({ "name": name }))),
                            Get::Stop => Some(("models.stop", serde_json::json!({}))),
                            _ => None,
                        };
                        if let Some((name, args)) = call {
                            out.commands.push(Command { id: CommandId(0), kind: CommandKind::Host { name: name.into(), args_json: args.to_string() } });
                        }
                        // It shows at once that it was heard; Halcyon says how it goes on.
                        for o in &mut self.agents.local_offers {
                            match &get {
                                Get::Yes(name) if o.name == *name => (o.percent, o.problem) = (Some(0), None),
                                Get::Stop => o.percent = None,
                                _ => {}
                            }
                        }
                        self.asked = if let Get::Ask(name) = get { Some(name) } else { None };
                        self.rebuild = true;
                        self.feedback(out, hand, true);
                    }
                    if let Some((_, model)) = self.model_buttons.iter().find(|(i, _)| *i == id)
                        && self.agents.local_model.as_ref() != Some(model)
                    {
                        let model = model.clone();
                        out.commands.push(Command {
                            id: CommandId(0),
                            kind: CommandKind::SetSetting { key: KEY.into(), value_json: serde_json::json!({ "local_model": model }).to_string() },
                        });
                        self.agents.local_model = Some(model);
                        self.rebuild = true;
                        self.feedback(out, hand, true);
                    }
                    if let Some((_, agent)) = self.agent_buttons.iter().find(|(i, _)| *i == id) {
                        let on = &mut self.agents.agents_on;
                        if self.agents.agents.iter().any(|a| a.id == *agent) && !on.contains(agent) {
                            on.push(agent.clone());
                        } else {
                            on.retain(|a| a != agent);
                        }
                        let on = on.clone();
                        self.rebuild = true;
                        out.commands.push(Command {
                            id: CommandId(0),
                            kind: CommandKind::SetSetting { key: KEY.into(), value_json: serde_json::json!({ "agents_on": on }).to_string() },
                        });
                        self.feedback(out, hand, true);
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ drawing

    /// A glass card with its title.
    fn card(ui: &mut Ui, column: Id, title: &str, smoke: f32) -> Id {
        let card = Div::new().col().w_pct(1.0).pad(ui.dim("space.lg")).gap(ui.dim("page.card_gap")).card(ui.theme(), smoke);
        let card = ui.add(column, card);
        ui.label(card, title, "card_title");
        card
    }

    fn switch_rows(&mut self, card: Id, fields: &[Field]) {
        let ui = &mut self.ui;
        for (i, f) in fields.iter().enumerate() {
            if i > 0 {
                let rule = ui.fill("card_rule");
                ui.add(card, Div::new().h(ui.dim("border.hair")).w_pct(1.0).fill(rule).no_shrink());
            }
            let row = ui.add(card, Div::new().row().items(Align::CENTER).w_pct(1.0).gap(ui.dim("space.md")));
            let text = ui.add(row, Div::new().col().w(0.0).grow(1.0).gap(2.0));
            let (title, help_message) = f.messages();
            let language = self.values.ui_language;
            ui.label(text, &language.text(title), "card_row");
            let help = ui.text_style("card_help");
            ui.label_styled(text, &language.text(help_message), help, 0.0, true);
            let switch = ui.switch(row, f.get(&self.values));
            self.switches.push((switch, *f));
        }
    }

    /// One sky: its picture, its name on a dark foot, and an amber outline and check when chosen.
    fn sky(&mut self, card: Id, afterglow: bool, title: &str, image: &str, width: f32) {
        let selected = self.values.afterglow == afterglow;
        let ui = &mut self.ui;
        let radius = ui.dim("radius.md");
        let mut frame = Div::new().pad(3.0).size(width, SKY_H + 6.0).no_shrink().radius(radius).press(ui.fill("press_fill")).lift(LIFT);
        frame = if selected {
            frame.fill(ui.fill("selected_fill")).border(2.0, ui.color("selected_border"))
        } else {
            frame.border(1.0, ui.color("card_rule"))
        };
        let frame = ui.add(card, frame);
        let inner = width - 6.0;
        let picture = ui.add(frame, Div::new().size(inner, SKY_H).radius(radius - 3.0).clip());
        // The pictures are square: show their middle.
        let square = ui.add(picture, Div::new().abs(Some(0.0), Some((SKY_H - inner) * 0.5), None, None).size(inner, inner));
        ui.icon(square, image, inner, None);
        let shade = Fill::Linear {
            from: [0.5, 0.0],
            to: [0.5, 1.0],
            stops: vec![Stop { at: 0.0, color: Rgba::new(10, 12, 16, 0) }, Stop { at: 1.0, color: Rgba::new(10, 12, 16, 210) }],
        };
        let foot = ui.add(picture, Div::new().row().items(Align::FLEX_END).abs(Some(0.0), None, Some(0.0), Some(0.0)).h(58.0).pad_xy(12.0, 8.0).fill(shade));
        // White in every theme: it lies on the picture.
        let mut name = ui.text_style("card_row");
        name.color = Rgba::new(233, 238, 245, 255);
        ui.label_styled(foot, title, name, 0.0, false);
        if selected {
            let disc = ui.fill("primary");
            let check = ui.add(picture, Div::new().abs(None, Some(9.0), Some(9.0), None).size(26.0, 26.0).center().radius(13.0).fill(disc));
            ui.icon(check, "icon:check", 18.0, Some("on_primary"));
        }
        self.skies.push((frame, afterglow));
    }

    /// The agents: one row of buttons, each switched on and off by itself; those that are on are
    /// filled and have an orb.
    fn agent_choices(&mut self, card: Id) {
        let ui = &mut self.ui;
        let language = self.values.ui_language;
        let line = match self.agents.offered().find(|a| self.agents.on(&a.id) && !a.installed) {
            Some(missing) => {
                let mut args = FluentArgs::new();
                args.set("program", if missing.id == "local" { "ollama" } else { missing.id.as_str() });
                language.message("settings-missing-program", Some(&args))
            }
            None => language.text("settings-voice-agent-help"),
        };
        let help = ui.text_style("card_help");
        ui.label_styled(card, &line, help, 0.0, true);
        let row = ui.add(card, Div::new().row().w_pct(1.0).gap(ui.dim("space.xs")));
        for a in self.agents.offered() {
            // What stays on this computer stands apart.
            if a.id == "local" {
                ui.add(row, Div::new().w(1.0).h(40.0).no_shrink().fill(Fill::Solid(ui.color("card_rule"))));
            }
            let button = Div::new().w(0.0).grow(1.0).h(40.0).center().radius(ui.dim("radius.md")).press(ui.fill("press_fill")).lift(LIFT);
            let button = if self.agents.on(&a.id) {
                button.fill(ui.fill("selected_fill")).border(2.0, ui.color("selected_border"))
            } else {
                button.border(1.0, ui.color("card_rule"))
            };
            let id = ui.add(row, button);
            // Four names share the card's width: the help text's size.
            let mut name = ui.text_style("card_help");
            if a.installed {
                name.color = ui.color("text");
            }
            ui.label_styled(id, &a.name, name, 0.0, false);
            self.agent_buttons.push((id, a.id.clone()));
        }
    }

    /// Models that Ollama could download. The first press only asks.
    fn suggestions(&mut self, card: Id) {
        if self.agents.local_models.is_none() || self.agents.local_offers.is_empty() {
            return;
        }
        let ui = &mut self.ui;
        let language = self.values.ui_language;
        let help = ui.text_style("card_help");
        let list = ui.add(card, Div::new().col().w_pct(1.0).gap(ui.dim("space.xs")));
        let busy = self.agents.local_offers.iter().any(|o| o.percent.is_some());
        for o in &self.agents.local_offers {
            let say = |id: &str| {
                let mut args = FluentArgs::new();
                args.set("size", format!("{:.1}", o.gb));
                args.set("memory", o.memory_gb);
                args.set("percent", o.percent.unwrap_or(0));
                language.message(id, Some(&args))
            };
            let asks = self.asked.as_ref() == Some(&o.name) && !busy;
            let row = ui.add(list, Div::new().row().items(Align::CENTER).w_pct(1.0).gap(ui.dim("space.md")));
            let text = ui.add(row, Div::new().col().w(0.0).grow(1.0).gap(2.0));
            let mut name = help.clone();
            name.color = ui.color("text");
            ui.label_styled(text, &o.name, name.clone(), 0.0, false);
            let line = match (&o.problem, o.percent) {
                (_, Some(_)) => say("settings-model-percent"),
                (Some(p), _) if !asks => p.clone().into(),
                _ => say("settings-model-size"),
            };
            ui.label_styled(text, &line, help.clone(), 0.0, true);
            if let Some(percent) = o.percent {
                let bar = ui.add(text, Div::new().row().w_pct(1.0).h(8.0).radius(4.0).fill(ui.fill("card_rule")).no_shrink());
                ui.add(bar, Div::new().h(8.0).w_pct(f32::from(percent.clamp(1, 100)) / 100.0).radius(4.0).fill(Fill::Solid(ui.color("selected_border"))));
            }
            let buttons = match o.percent {
                Some(_) => vec![("settings-model-stop", Get::Stop, false)],
                None if asks => vec![("settings-model-no", Get::No, false), ("settings-model-yes", Get::Yes(o.name.clone()), true)],
                None if busy => Vec::new(),
                None => vec![("settings-model-get", Get::Ask(o.name.clone()), false)],
            };
            for (label, get, strong) in buttons {
                let button = Div::new().no_shrink().h(36.0).pad_xy(ui.dim("space.sm"), 0.0).center().radius(ui.dim("radius.md")).press(ui.fill("press_fill")).lift(LIFT);
                let button = if strong { button.fill(ui.fill("selected_fill")).border(2.0, ui.color("selected_border")) } else { button.border(1.0, ui.color("card_rule")) };
                let id = ui.add(row, button);
                ui.label_styled(id, &language.text(label), name.clone(), 0.0, false);
                self.get_buttons.push((id, get));
            }
        }
    }

    /// The models for the local agent, below each other: their names are long.
    fn model_choices(&mut self, card: Id) {
        let ui = &mut self.ui;
        let language = self.values.ui_language;
        let Some(models) = &self.agents.local_models else { return };
        let help = ui.text_style("card_help");
        if models.is_empty() {
            ui.label_styled(card, &language.text(if self.agents.ollama_down { "settings-ollama-down" } else { "settings-local-model-none" }), help, 0.0, true);
            return;
        }
        let used = |m: &&LocalModel| self.agents.local_model.as_ref() == Some(&m.name);
        // The one in use is always among them.
        let mut shown: Vec<_> = models.iter().take(MODELS).collect();
        if let Some(m) = models.iter().skip(MODELS).find(used) {
            shown[MODELS - 1] = m;
        }
        let list = ui.add(card, Div::new().col().w_pct(1.0).gap(ui.dim("space.xs")));
        for m in shown {
            let button = Div::new().row().items(Align::CENTER).w_pct(1.0).h(36.0).pad_xy(ui.dim("space.sm"), 0.0).radius(ui.dim("radius.md")).press(ui.fill("press_fill")).lift(LIFT);
            let button = if used(&m) {
                button.fill(ui.fill("selected_fill")).border(2.0, ui.color("selected_border"))
            } else {
                button.border(1.0, ui.color("card_rule"))
            };
            let id = ui.add(list, button);
            let text = if m.sees { m.label().to_string() } else { format!("{} · {}", m.label(), language.text("settings-local-model-blind")) };
            let mut name = help.clone();
            name.color = ui.color("text");
            ui.label_styled(id, &text, name, 0.0, false);
            self.model_buttons.push((id, m.name.clone()));
        }
        if models.len() > MODELS {
            let mut args = FluentArgs::new();
            args.set("count", models.len() - MODELS);
            ui.label_styled(card, &language.message("settings-local-model-more", Some(&args)), help, 0.0, true);
        }
    }

    fn language_choices(&mut self, card: Id) {
        let ui = &mut self.ui;
        ui.label(card, &self.values.ui_language.text("settings-language"), "card_row");
        let row = ui.add(card, Div::new().row().items(Align::CENTER).w_pct(1.0).gap(ui.dim("space.xs")));
        for preference in Preference::ALL {
            let button = Div::new().grow(1.0).h(40.0).pad_xy(ui.dim("space.xs"), 0.0).center().radius(ui.dim("radius.md"))
                .press(ui.fill("press_fill")).lift(LIFT);
            let button = if preference == self.values.language {
                button.fill(ui.fill("selected_fill")).border(2.0, ui.color("selected_border"))
            } else {
                button.border(1.0, ui.color("card_rule"))
            };
            let id = ui.add(row, button);
            ui.label(id, &preference.label(self.values.ui_language), "card_help");
            self.language_buttons.push((id, preference));
        }
    }

    fn volume_controls(&mut self, parent: Id) {
        let ui = &mut self.ui;
        let row = ui.add(parent, Div::new().row().w_pct(1.0).gap(ui.dim("space.sm")));
        for field in [Volume::System, Volume::Media] {
            let value = *field.value(&mut self.values);
            let column = ui.add(row, Div::new().col().w(0.0).grow(1.0));
            ui.label(column, &self.values.ui_language.text(field.title()), "card_row");
            let controls = ui.add(column, Div::new().row().items(Align::CENTER).w_pct(1.0).gap(ui.dim("space.xs")));
            let slider = ui.slider(controls, 0.0, 100.0, 1.0, f32::from(value));
            let readout_box = ui.add(controls, Div::new().w(54.0).no_shrink().row());
            let readout = ui.label(readout_box, &format!("{value}%"), "readout");
            self.volume_sliders.push((slider, readout, field));
        }
    }

    fn build(&mut self) {
        self.ui.clear();
        self.switches.clear();
        self.skies.clear();
        self.agent_buttons.clear();
        self.model_buttons.clear();
        self.get_buttons.clear();
        self.tabs.clear();
        self.language_buttons.clear();
        self.volume_sliders.clear();
        self.volume_drag = None;
        self.ui_slider = None;
        self.ui_readout = None;
        self.rebuild = false;
        let language = self.values.ui_language;
        let smoke = if self.over_game { 1.0 } else { 0.0 };
        let ui = &mut self.ui;
        let (width, pad, gap) = (ui.dim("page.width"), ui.dim("page.pad"), ui.dim("page.gap"));
        let column_w = ((width - 2.0 * pad - 2.0 * gap) / 3.0).floor();
        let inner_w = column_w - 2.0 * ui.dim("space.lg");
        let root = ui.root();
        let page = ui.add(root, Div::new().col().w(width).pad(pad).gap(gap));
        let tabs = ui.add(page, Div::new().row().gap(ui.dim("space.xs")));
        for (tab, label) in [(Tab::General, "settings-tab-general"), (Tab::Agents, "settings-agent"), (Tab::Display, "settings-display")] {
            let button = Div::new().h(44.0).pad_xy(ui.dim("space.lg"), 0.0).center().card(ui.theme(), smoke).radius(ui.dim("radius.md")).press(ui.fill("press_fill")).lift(LIFT);
            let button = if self.tab == tab { button.fill(ui.fill("selected_fill")).border(2.0, ui.color("selected_border")) } else { button };
            let id = ui.add(tabs, button);
            ui.label(id, &language.text(label), "card_row");
            self.tabs.push((id, tab));
        }
        let board = ui.add(page, Div::new().row().items(Align::FLEX_START).gap(gap));
        if self.tab == Tab::Agents {
            let [first, second] = [column_w, 2.0 * column_w + gap].map(|w| ui.add(board, Div::new().col().w(w).gap(gap)));
            let agent = Self::card(ui, first, &language.text("settings-agent"), smoke);
            self.agent_choices(agent);
            if self.agents.on("local") && self.agents.local_models.is_some() {
                let models = Self::card(&mut self.ui, second, &language.text("settings-local-model"), smoke);
                self.model_choices(models);
                if !self.agents.local_offers.is_empty() && !self.agents.ollama_down {
                    let offers = Self::card(&mut self.ui, second, &language.text("settings-suggested-models"), smoke);
                    self.suggestions(offers);
                }
            }
            return;
        }
        if self.tab == Tab::Display {
            let [first, second] = std::array::from_fn(|_| ui.add(board, Div::new().col().w(column_w).gap(gap)));
            self.display_card(first, smoke);
            self.about_card(second, smoke);
            return;
        }
        let [first, second, third] = std::array::from_fn(|_| ui.add(board, Div::new().col().w(column_w).gap(gap)));

        let feedback = Self::card(ui, first, &language.text("settings-feedback"), smoke);
        self.switch_rows(feedback, &FEEDBACK);

        let sky = Self::card(&mut self.ui, second, &language.text("settings-sky"), smoke);
        self.sky(sky, false, "Aurora", "asset:sky-aurora", inner_w);
        if !self.values.afterglow_unavailable {
            self.sky(sky, true, "Afterglow", "asset:sky-afterglow", inner_w);
        } else {
            self.ui.label(sky, &language.text("settings-afterglow-unavailable"), "card_help");
        }

        let controls = Self::card(&mut self.ui, third, &language.text("settings-controls"), smoke);
        self.volume_controls(controls);
        self.switch_rows(controls, &CONTROLS);
    }

    fn display_card(&mut self, column: Id, smoke: f32) {
        let language = self.values.ui_language;
        let display = Self::card(&mut self.ui, column, &language.text("settings-display"), smoke);
        self.switch_rows(display, &[Field::WebCovers]);
        if self.ui_scales.len() > 1 {
            let ui = &mut self.ui;
            let rule = ui.fill("card_rule");
            ui.add(display, Div::new().h(ui.dim("border.hair")).w_pct(1.0).fill(rule).no_shrink());
            let row = ui.add(display, Div::new().row().items(Align::CENTER).w_pct(1.0).gap(ui.dim("space.md")));
            let text = ui.add(row, Div::new().col().w(0.0).grow(1.0));
            ui.label(text, &language.text("settings-app-scale"), "card_row");
            let value = self.ui_scales.get(self.ui_index).map(|s| format!("{:.0}%", s * 100.0)).unwrap_or_default();
            self.ui_readout = Some(ui.label(row, &value, "readout"));
            let track = ui.add(display, Div::new().row().items(Align::CENTER).w_pct(1.0));
            let last = (self.ui_scales.len() - 1) as f32;
            self.ui_slider = Some(ui.slider(track, 0.0, last, 1.0, self.ui_index as f32));
        }

    }

    fn about_card(&mut self, column: Id, smoke: f32) {
        let language = self.values.ui_language;
        let ui = &mut self.ui;
        let about = ui.add(column, Div::new().col().w_pct(1.0).pad(ui.dim("space.lg")).gap(ui.dim("page.card_gap")).card(ui.theme(), smoke));
        let brand = ui.add(about, Div::new().row().items(Align::CENTER).gap(ui.dim("space.md")));
        ui.icon(brand, "asset:halcyon-icon", 64.0, None);
        let credits = ui.add(brand, Div::new().col());
        ui.label(credits, "Halcyon", "heading");
        ui.label(credits, &language.text("settings-author"), "card_help");
        ui.label(credits, &language.text("settings-license"), "card_help");
        let rule = ui.fill("card_rule");
        ui.add(about, Div::new().h(ui.dim("border.hair")).w_pct(1.0).fill(rule).no_shrink());
        self.language_choices(about);
    }

    pub fn output(&mut self, frame: &MainFrame, out: &mut Output) {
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
        let Some(size) = dl.as_ref().map(|d| d.size).or(self.sent.map(|(size, ..)| size)) else { return };
        let (pose, width_m) = frame.page(size);
        let placement = Placement::Anchor(pose);
        let same = self.sent.is_some_and(|(old, _, width)| old == size && width == width_m);
        if same {
            if let Some(display) = dl {
                out.panels.push(PanelUpdate::Display { id: PAGE, display });
            }
            if self.sent.is_some_and(|(_, old, _)| old != pose) {
                out.panels.push(PanelUpdate::Place { id: PAGE, placement });
            }
        } else if let Some(display) = dl.or_else(|| self.ui.current().cloned()) {
            out.panels.push(PanelUpdate::Set {
                id: PAGE,
                desc: PanelDesc { width_m, placement, display, interactive: true, accepts: Vec::new() },
            });
        }
        self.sent = Some((size, pose, width_m));
    }

    #[cfg(test)]
    pub fn switch_center(&mut self, field: Field) -> Option<(f32, f32)> {
        self.ui.layout();
        let id = self.switches.iter().find(|(_, f)| *f == field)?.0;
        let r = self.ui.rect(id);
        Some((r.x + r.w * 0.5, r.y + r.h * 0.5))
    }

    #[cfg(test)]
    fn ui_slider_rect(&mut self) -> Option<halcyon_ui::display::Rect> {
        self.ui.layout();
        self.ui_slider.map(|id| self.ui.rect(id))
    }

    #[cfg(test)]
    fn agent_center(&mut self, agent: &str) -> Option<(f32, f32)> {
        self.ui.layout();
        let id = self.agent_buttons.iter().find(|(_, a)| a == agent)?.0;
        let r = self.ui.rect(id);
        Some((r.x + r.w * 0.5, r.y + r.h * 0.5))
    }

    #[cfg(test)]
    fn sky_center(&mut self, afterglow: bool) -> Option<(f32, f32)> {
        self.ui.layout();
        let id = self.skies.iter().find(|(_, a)| *a == afterglow)?.0;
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
                    self.page.set_agents(serde_json::from_str(body).unwrap_or_default());
                    HOVER_HAPTICS.store(v.hover_haptics, std::sync::atomic::Ordering::Relaxed);
                }
                Err(e) => halcyon_proto::guest::log_string(halcyon_proto::guest::LOG_WARN, format!("dashboard: bad Settings signal: {e}")),
            },
            Event::Pointer { panel: PAGE, hand, x, y, kind } => self.page.pointer(*hand, *x, *y, *kind, out),
            _ => {}
        }
    }

    /// The Halcyon symbol on an empty dashboard.
    pub fn halcyon_clicked(&mut self) {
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
        assert!(Agents::default().agents_on.is_empty(), "agents are opt-in");
        let v: Values = serde_json::from_str(r#"{"key_sounds":false}"#).unwrap();
        assert_eq!(v, Values { key_sounds: false, ..Values::default() });
    }

    fn turn_to(p: &mut Panels, tab: Tab) {
        (p.page.tab, p.page.rebuild) = (tab, true);
        show(p);
        p.page.ui.layout();
    }

    fn show(p: &mut Panels) -> Output {
        let mut out = Output::default();
        p.page.output(&MainFrame::default(), &mut out);
        out
    }

    fn opened() -> Panels {
        let mut p = Panels::default();
        p.page.set_ui_scales(&[1.0, 1.5, 2.0, 3.0], 2.0);
        p.halcyon_clicked();
        show(&mut p);
        p
    }

    #[test]
    fn page_opens_closes_and_switches_send_settings() {
        let mut p = Panels::default();
        assert!(!show(&mut p).panels.iter().any(|u| matches!(u, PanelUpdate::Set { id: PAGE, .. })), "closed at start");
        p.halcyon_clicked();
        let width = show(&mut p).panels.iter().find_map(|u| match u {
            PanelUpdate::Set { id: PAGE, desc } => Some(desc.width_m),
            _ => None,
        });
        assert_eq!(width, Some(MainFrame::default().size.x), "as wide as the window");
        // Turn the key sounds off: the switch flips at once and the host is told.
        let xy = p.page.switch_center(Field::KeySounds).unwrap();
        let mut out = Output::default();
        click(&mut p, PAGE, xy, &mut out);
        assert_eq!(set_settings(&out), vec![r#"{"key_sounds":false}"#.to_string()]);
        assert!(!p.page.values.key_sounds);
        // The host's answer keeps it; another value from the host wins.
        p.event(&settings(r#"{"sounds":true,"key_sounds":true,"hover_haptics":true}"#), &mut out);
        assert!(p.page.values.key_sounds);
        // Desktop window updates still arrive while Settings is replacing the dashboard row.
        p.event(&Event::BusSignal { name: "ItemsChanged".into(), body: r#"[{"id":"win:1","kind":"window","shown":true}]"#.into() }, &mut out);
        assert!(p.page.is_open());
        p.page.close();
        assert!(show(&mut p).panels.iter().any(|u| matches!(u, PanelUpdate::Remove { id: PAGE })));
        // The overlay hiding closes it too.
        p.halcyon_clicked();
        assert!(p.page.is_open());
        p.event(&Event::OverlayVisible(false), &mut out);
        assert!(!p.page.is_open());
    }

    #[test]
    fn every_setting_is_on_the_board_and_sends_its_own_key() {
        assert!(Values::default().screenshot_shortcut);
        let mut p = opened();
        for field in [Field::KeySounds, Field::Sounds, Field::KeySounds, Field::HoverHaptics, Field::BlockGameInput, Field::ScreenshotShortcut, Field::WebCovers] {
            turn_to(&mut p, if field == Field::WebCovers { Tab::Display } else { Tab::General });
            let xy = p.page.switch_center(field).unwrap_or_else(|| panic!("{field:?} is missing"));
            let on = !field.get(&p.page.values);
            let mut out = Output::default();
            click(&mut p, PAGE, xy, &mut out);
            assert_eq!(set_settings(&out), vec![serde_json::json!({ field.key(): on }).to_string()]);
            assert_eq!(field.get(&p.page.values), on);
        }
    }

    #[test]
    fn language_choice_sends_the_preference_and_japanese_fits_the_board() {
        let mut p = opened();
        turn_to(&mut p, Tab::Display);
        let (id, _) = p.page.language_buttons.iter().find(|(_, choice)| *choice == Preference::Ja).unwrap();
        let r = p.page.ui.rect(*id);
        let mut out = Output::default();
        click(&mut p, PAGE, (r.x + r.w * 0.5, r.y + r.h * 0.5), &mut out);
        assert_eq!(set_settings(&out), [r#"{"language":"ja"}"#]);

        p.event(&settings(r#"{"language":"ja","ui_language":"ja"}"#), &mut out);
        for tab in [Tab::Display, Tab::Agents, Tab::General] {
            turn_to(&mut p, tab);
            let [w, h] = p.page.ui.current().unwrap().size;
            let frame = MainFrame::default().size;
            assert!(h / w <= frame.y / frame.x, "the Japanese {tab:?} board is {w} x {h} px");
        }
        let display = p.page.ui.current().unwrap();
        assert!(display.prims.iter().any(|p| matches!(p, halcyon_ui::display::Primitive::Text(run) if run.font.0 == 1)));
    }

    #[test]
    fn the_board_fits_the_window_and_floats() {
        let mut p = opened();
        p.page.ui.layout();
        let [w, h] = p.page.ui.panel_size();
        let frame = MainFrame::default().size;
        assert!(h / w <= frame.y / frame.x, "the board is {w} x {h} px, the window {frame} m");
        let display = p.page.ui.current().unwrap();
        // Three tabs, three cards and nothing behind them.
        let cards = display.prims.iter().filter(|p| matches!(p, halcyon_ui::display::Primitive::Glass { .. })).count();
        assert_eq!(cards, 6);
        assert!(display.prims.iter().all(|p| !matches!(p, halcyon_ui::display::Primitive::Rect { rect, fill, .. } if rect.w > w * 0.5 && *fill != Fill::None)));
    }

    #[test]
    fn agents_can_be_switched_and_missing_ones_are_hidden() {
        let mut p = opened();
        p.page.tab = Tab::Agents;
        p.page.rebuild = true;
        let mut out = Output::default();
        let signal = |current: &[&str], all: bool| {
            let agents: Vec<_> = [("codex", "Codex", true), ("claude", "Claude", all), ("gemini", "Gemini", all), ("qwen", "Qwen", true)]
                .map(|(id, name, installed)| serde_json::json!({ "id": id, "name": name, "installed": installed })).into();
            settings(&serde_json::json!({ "agents_on": current, "agents": agents }).to_string())
        };
        p.event(&signal(&["codex"], false), &mut out);
        show(&mut p);
        assert!(p.page.agent_center("claude").is_some() && p.page.agent_center("gemini").is_none());
        for agent in ["codex", "claude", "qwen"] {
            let xy = p.page.agent_center(agent).unwrap();
            click(&mut p, PAGE, xy, &mut out);
            show(&mut p);
        }
        assert_eq!(set_settings(&out), [r#"{"agents_on":[]}"#, r#"{"agents_on":["claude"]}"#, r#"{"agents_on":["claude","qwen"]}"#]);
        // The fullest card still fits beside the others.
        for (current, all) in [(&["claude"][..], false), (&["codex", "claude", "gemini", "qwen"], true)] {
            p.event(&signal(current, all), &mut out);
            show(&mut p);
            p.page.ui.layout();
            let ([w, h], frame) = (p.page.ui.panel_size(), MainFrame::default().size);
            assert!(h / w <= frame.y / frame.x, "the board is {w} x {h} px, the window {frame} m");
        }
    }

    #[test]
    fn volume_sliders_have_separate_defaults_and_save_on_release() {
        let mut p = opened();
        let slider_id = |p: &Panels, field| p.page.volume_sliders.iter()
            .find(|(_, _, candidate)| *candidate == field).unwrap().0;
        assert_eq!(p.page.ui.slider_value(slider_id(&p, Volume::System)), 100.0);
        assert_eq!(p.page.ui.slider_value(slider_id(&p, Volume::Media)), 80.0);
        let mut out = Output::default();
        for (field, key) in [(Volume::System, "system_volume"), (Volume::Media, "media_volume")] {
            let r = p.page.ui.rect(slider_id(&p, field));
            let xy = (r.x + r.w * 0.5, r.y + r.h * 0.5);
            p.event(&ptr(PAGE, xy, PointerKind::Down(Button::Primary)), &mut out);
            assert!(set_settings(&out).is_empty());
            p.event(&ptr(PAGE, xy, PointerKind::Up(Button::Primary)), &mut out);
            assert_eq!(set_settings(&out), [serde_json::json!({ key: 50 }).to_string()]);
            out.commands.clear();
        }
        p.event(&settings(r#"{"system_volume":0,"media_volume":90}"#), &mut out);
        assert_eq!(p.page.ui.slider_value(slider_id(&p, Volume::System)), 0.0);
        assert_eq!(p.page.ui.slider_value(slider_id(&p, Volume::Media)), 90.0);
    }

    #[test]
    fn app_ui_scale_slider_applies_when_let_go() {
        let mut p = opened();
        turn_to(&mut p, Tab::Display);
        let r = p.page.ui_slider_rect().expect("the App UI scale slider");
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
    fn sky_choices_send_only_changes_and_follow_host() {
        let mut p = opened();
        let mut out = Output::default();
        assert!(!p.page.values.afterglow);
        assert!(p.page.sky_center(false).unwrap().1 < p.page.sky_center(true).unwrap().1, "Aurora is listed first");
        for afterglow in [true, true, false] {
            let xy = p.page.sky_center(afterglow).unwrap();
            click(&mut p, PAGE, xy, &mut out);
            show(&mut p);
            assert_eq!(p.page.values.afterglow, afterglow);
        }
        assert_eq!(set_settings(&out), [r#"{"afterglow":true}"#, r#"{"afterglow":false}"#]);
        p.event(&settings(r#"{"afterglow":true}"#), &mut out);
        assert!(p.page.values.afterglow && p.page.rebuild);
        p.event(&settings(r#"{"afterglow_unavailable":true}"#), &mut out);
        show(&mut p);
        assert_eq!(p.page.skies.len(), 1);
        assert!(!p.page.skies[0].1);
    }

    #[test]
    fn the_local_agent_s_model_is_chosen_from_a_list() {
        let mut p = Panels::default();
        let tell = |on: &[&str], n: usize, used: &str| {
            let models: Vec<_> = (0..n).map(|i| serde_json::json!({ "name": format!("hf.co/someone/m{i}:latest"), "sees": i != 1 })).collect();
            let agents = [("codex", "Codex"), ("local", "Local")].map(|(id, name)| serde_json::json!({ "id": id, "name": name, "installed": true }));
            settings(&serde_json::json!({ "agents_on": on, "agents": agents, "local_models": models, "local_model": used }).to_string())
        };
        let mut out = Output::default();
        p.page.toggle();
        p.page.tab = Tab::Agents;
        p.event(&tell(&["codex"], 3, "m"), &mut out);
        p.page.build();
        assert!(p.page.model_buttons.is_empty(), "only while the local agent is on");
        // The one in use is shown, however many there are.
        p.event(&tell(&["local"], 9, "hf.co/someone/m8:latest"), &mut out);
        p.page.build();
        assert_eq!((p.page.model_buttons.len(), p.page.model_buttons[MODELS - 1].1.as_str()), (MODELS, "hf.co/someone/m8:latest"));
        assert_eq!(p.page.agents.local_models.as_ref().unwrap()[2].label(), "m2");
        p.page.ui.layout();
        for i in [5, 2] {
            let r = p.page.ui.rect(p.page.model_buttons[i].0);
            click(&mut p, PAGE, (r.x + r.w * 0.5, r.y + r.h * 0.5), &mut out);
        }
        assert_eq!(set_settings(&out), [r#"{"local_model":"hf.co/someone/m2:latest"}"#]);
        p.event(&tell(&["local"], 0, ""), &mut out);
        p.page.build();
        assert!(p.page.model_buttons.is_empty());
    }

    #[test]
    fn a_suggested_model_is_only_downloaded_after_a_yes() {
        let mut p = Panels::default();
        let tell = |percent: Option<u8>, problem: Option<&str>| {
            let offers = [("gemma4:12b", percent, problem), ("gemma4:26b", None, None)].map(|(n, p, w)| serde_json::json!({ "name": n, "gb": 8.0, "memory_gb": 10, "percent": p, "problem": w }));
            settings(&serde_json::json!({ "agents_on": ["local"], "agents": [{ "id": "local", "name": "Local", "installed": true }], "local_models": [], "local_offers": offers }).to_string())
        };
        let mut out = Output::default();
        p.page.toggle();
        p.page.tab = Tab::Agents;
        let mut press = |p: &mut Panels, get: Get| {
            p.page.build();
            p.page.ui.layout();
            let r = p.page.ui.rect(p.page.get_buttons.iter().find(|b| b.1 == get).expect("the button").0);
            click(p, PAGE, (r.x + r.w * 0.5, r.y + r.h * 0.5), &mut out);
            out.commands.drain(..).filter_map(|c| if let CommandKind::Host { name, args_json } = c.kind { Some(name + &args_json) } else { None }).collect::<Vec<_>>()
        };
        p.event(&tell(None, None), &mut Output::default());
        let name = || "gemma4:12b".to_string();
        assert!(press(&mut p, Get::Ask(name())).is_empty());
        assert!(press(&mut p, Get::No).is_empty() && p.page.asked.is_none());
        press(&mut p, Get::Ask(name()));
        assert_eq!(press(&mut p, Get::Yes(name())), [r#"models.download{"name":"gemma4:12b"}"#]);
        assert_eq!(p.page.agents.local_offers[0].percent, Some(0), "it shows at once");
        // Halcyon refuses calls that the module has no capability for.
        assert!(include_str!("lib.rs").contains(r#"Capability::Other("models".into())"#));
        // Only that one, which can be stopped.
        p.event(&tell(Some(40), None), &mut Output::default());
        p.page.build();
        assert_eq!(p.page.get_buttons.len(), 1);
        assert_eq!(press(&mut p, Get::Stop), ["models.stop{}"]);
        p.event(&tell(None, Some("no space left")), &mut Output::default());
        p.page.build();
        assert_eq!(p.page.get_buttons.len(), 2);
        if let Some(dir) = std::env::var_os("HALCYON_SETTINGS_OUT") {
            p.page.asked = Some("gemma4:26b".into());
            p.page.agents.local_models = Some([("gemma4:26b", true), ("hf.co/Someone/Qwen3.8-27B-Q4_K_M-GGUF:Q4_K_M", true), ("talks:7b", false)].map(|(n, sees)| LocalModel { name: n.into(), sees }).into());
            p.page.agents.local_model = Some("gemma4:26b".into());
            p.page.agents.agents = [("codex", "Codex"), ("claude", "Claude"), ("local", "Local")].map(|(id, name)| AgentChoice { id: id.into(), name: name.into(), installed: true }).into();
            p.page.agents.local_offers[0].percent = Some(40);
            p.page.build();
            let _ = p.page.ui.update();
            std::fs::write(std::path::Path::new(&dir).join("settings.json"), serde_json::to_string(p.page.ui.current().unwrap()).unwrap()).unwrap();
        }
    }
}
