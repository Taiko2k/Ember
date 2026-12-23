//! The media bars: one glass card per connected media player, stacked upwards above the status
//! row and centred on the main window. Cover, title, artist, a progress line to seek with, and
//! previous, play/pause and next. No player, no bar.
//!
//! The host's `Media` signal (`src/media/` in ember-host) lists the players in the order they
//! connected; the first sits at the bottom, so playing or pausing never moves a button. Each bar
//! is its own panel: the host fades them in and out, and the ones above a closed bar slide down.
//! The position runs on here between signals and redraws once a second.

use ember_proto::display::{Primitive, Rect};
use ember_proto::{Button, Command, CommandId, CommandKind, Hand, Output, PanelDesc, PanelId, PanelUpdate, Placement, PointerKind, Pose, SoundCue};
use ember_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};
use serde::Deserialize;

use crate::model::MainFrame;

/// One panel per bar; the host fades these ids (panels/module_panels.rs).
pub const PANELS: [PanelId; 3] = [PanelId(8), PanelId(9), PanelId(10)];
pub const SIGNAL: &str = "Media";

const MM: f32 = 0.001;
/// From the main window's top to the lowest bar, m: the status row fits between them.
const CLEARANCE_M: f32 = 0.106;
/// How long the bars above a closed one take to slide down one place.
const SLIDE_NS: f32 = 160e6;

/// One entry of the host's `Media` signal.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Player {
    pub id: u32,
    pub player: String,
    pub icon: String,
    pub track: u32,
    pub title: String,
    pub artist: String,
    pub cover: String,
    pub status: String,
    pub rate: f64,
    pub position_ms: u64,
    pub length_ms: u64,
    pub can_play_pause: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_seek: bool,
}

impl Player {
    fn playing(&self) -> bool {
        self.status == "playing"
    }

    /// The bar's parts: a change here builds it again, anything else is updated in place.
    fn shape(&self) -> (bool, bool, bool, [bool; 4]) {
        (self.cover.is_empty(), self.icon.is_empty(), self.length_ms > 0, [self.can_play_pause, self.can_next, self.can_previous, self.can_seek])
    }

    fn title(&self) -> &str {
        if self.title.is_empty() { &self.player } else { &self.title }
    }

    fn subtitle(&self) -> &str {
        match (self.title.is_empty(), self.artist.is_empty()) {
            (true, _) => "Nothing playing",
            (false, true) => &self.player,
            (false, false) => &self.artist,
        }
    }
}

/// "1:32", or "1:02:03" from an hour up.
pub fn time_text(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Previous,
    PlayPause,
    Next,
}

struct Nodes {
    card: Id,
    title: Id,
    artist: Id,
    art: Option<Id>,
    play: Id,
    elapsed: Option<Id>,
    length: Option<Id>,
    slider: Option<Id>,
    /// The progress line's filled part, when the player can't seek.
    line: Option<Id>,
    buttons: Vec<(Id, Hit)>,
}

struct Bar {
    panel: PanelId,
    player: Player,
    /// When `player.position_ms` was right.
    at: u64,
    ui: Ui,
    nodes: Option<Nodes>,
    hand: Option<Hand>,
    /// Places above the lowest bar; slides towards its index.
    place: f32,
    shown_second: Option<u64>,
    sent: Option<Pose>,
}

impl Bar {
    fn position(&self, now: u64) -> u64 {
        let moved = if self.player.playing() { now.saturating_sub(self.at) as f64 / 1e6 * self.player.rate } else { 0.0 };
        let at = self.player.position_ms + moved as u64;
        if self.player.length_ms > 0 { at.min(self.player.length_ms) } else { at }
    }

    fn release(&mut self) {
        self.ui.pointer_leave();
        self.ui.pointer_up();
        self.hand = None;
    }

    fn update(&mut self, player: Player, now: u64) {
        if self.ui.dragging_slider() && player.track != self.player.track {
            self.release();
        }
        if self.nodes.is_some() && player.shape() != self.player.shape() {
            self.nodes = None;
        }
        self.player = player;
        self.at = now;
        self.shown_second = None;
        self.fill_in();
    }

    /// Text and images of the current track.
    fn fill_in(&mut self) {
        let Some(n) = &self.nodes else { return };
        let p = &self.player;
        fit(&mut self.ui, n.title, p.title());
        fit(&mut self.ui, n.artist, p.subtitle());
        if let Some(art) = n.art {
            self.ui.set_icon(art, if p.cover.is_empty() { &p.icon } else { &p.cover }, None);
        }
        self.ui.set_icon(n.play, if p.playing() { "icon:pause" } else { "icon:play" }, Some(tint(p.can_play_pause)));
        if let Some(l) = n.length {
            self.ui.set_text(l, &time_text(p.length_ms));
        }
    }

    fn build(&mut self, smoke: f32) {
        // A player can change what it allows under the laser: keep pointing, drop the press.
        if self.ui.dragging_slider() {
            self.release();
        }
        let p = &self.player;
        let ui = &mut self.ui;
        ui.clear();
        let [w, h, margin, pad, art_size, radius] = ["w", "h", "margin", "pad", "art", "art_radius"].map(|d| ui.dim(&format!("media.{d}")));
        let root = ui.root();
        let outer = ui.add(root, Div::new().pad(margin));
        let card = ui.add(outer, Div::new().row().items(Align::CENTER).size(w, h).pad_ltrb(pad, 0.0, pad + 4.0, 0.0).gap(16.0).card(ui.theme(), smoke));

        let mut frame = Div::new().size(art_size, art_size).no_shrink().center().radius(radius).clip();
        if p.cover.is_empty() {
            frame = frame.fill(ui.fill("tile_bg"));
        }
        let frame = ui.add(card, frame);
        let art = if !p.cover.is_empty() {
            Some(ui.icon(frame, &p.cover, art_size, None))
        } else if !p.icon.is_empty() {
            Some(ui.icon(frame, &p.icon, ui.dim("media.art_icon"), None))
        } else {
            let initial = p.player.chars().find(|c| c.is_alphanumeric()).map_or("?".into(), |c| c.to_uppercase().to_string());
            ui.label(frame, &initial, "app_initial");
            None
        };

        let text = ui.add(card, Div::new().col().w(0.0).grow(1.0));
        let line = |ui: &mut Ui, style: &str| {
            let row = ui.add(text, Div::new().row().w_pct(1.0).clip());
            ui.label(row, "", style)
        };
        let title = line(ui, "media_title");
        let artist = line(ui, "media_artist");
        let (mut elapsed, mut length, mut slider, mut filled) = (None, None, None, None);
        if p.length_ms > 0 {
            let row = ui.add(text, Div::new().row().items(Align::CENTER).w_pct(1.0).h(ui.dim("slider.h")).gap(10.0));
            elapsed = Some(ui.label(row, "0:00", "media_time"));
            if p.can_seek {
                slider = Some(ui.slider(row, 0.0, 1.0, 0.0, 0.0));
            } else {
                let track = ui.add(row, Div::new().w(0.0).grow(1.0).h(4.0).radius(2.0).fill(ui.fill("slider_track")));
                filled = Some(ui.add(track, Div::new().w_pct(0.0).h(4.0).radius(2.0).fill(ui.fill("slider_fill"))));
            }
            length = Some(ui.label(row, "", "media_time"));
        }

        let row = ui.add(card, Div::new().row().items(Align::CENTER).no_shrink().gap(4.0));
        let mut buttons = Vec::new();
        let mut play = row;
        for (hit, icon, on) in [(Hit::Previous, "icon:previous", p.can_previous), (Hit::PlayPause, "icon:play", p.can_play_pause), (Hit::Next, "icon:next", p.can_next)] {
            let size = ui.dim(if hit == Hit::PlayPause { "media.play" } else { "media.button" });
            let mut d = Div::new().size(size, size).center().radius(size * 0.5);
            if hit == Hit::PlayPause && on {
                d = d.fill(ui.fill("tile_bg"));
            }
            let b = if on { ui.button(row, d) } else { ui.add(row, d) };
            let glyph = ui.icon(b, icon, ui.dim("media.glyph"), Some(tint(on)));
            if hit == Hit::PlayPause {
                play = glyph;
            }
            if on {
                buttons.push((b, hit));
            }
        }
        self.nodes = Some(Nodes { card, title, artist, art, play, elapsed, length, slider, line: filled, buttons });
        self.shown_second = None;
        self.fill_in();
    }

    /// Moves the progress on, once a second (every step while the user drags it).
    fn tick(&mut self, now: u64) {
        let Some(n) = &self.nodes else { return };
        let Some(elapsed) = n.elapsed else { return };
        if let Some(s) = n.slider.filter(|_| self.ui.dragging_slider()) {
            let to = self.ui.slider_value(s) as f64 * self.player.length_ms as f64;
            self.ui.set_text(elapsed, &time_text(to as u64));
            self.shown_second = None;
            return;
        }
        let ms = self.position(now);
        if self.shown_second.replace(ms / 1000) == Some(ms / 1000) {
            return;
        }
        self.ui.set_text(elapsed, &time_text(ms));
        let part = ms as f32 / self.player.length_ms.max(1) as f32;
        if let Some(s) = n.slider {
            self.ui.set_slider(s, part);
        }
        if let Some(l) = n.line {
            self.ui.set_style(l, |s| s.size.width = Div::new().w_pct(part).style.size.width);
        }
    }

    fn pointer(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind, now: u64, out: &mut Output) {
        if self.ui.dragging_slider() && self.hand != Some(hand) {
            return;
        }
        let mut events = Vec::new();
        let mut seek = None;
        match kind {
            PointerKind::Enter | PointerKind::Move => {
                self.hand = Some(hand);
                events = self.ui.pointer_move(x, y);
            }
            PointerKind::Leave if self.hand == Some(hand) && !self.ui.dragging_slider() => {
                self.hand = None;
                events = self.ui.pointer_leave();
            }
            PointerKind::Down(Button::Primary) => {
                self.hand = Some(hand);
                events = self.ui.pointer_move(x, y);
                events.extend(self.ui.pointer_down());
            }
            PointerKind::Up(Button::Primary) if self.hand == Some(hand) => {
                // Released off the panel: the line keeps where it was dragged to.
                if x >= 0.0 {
                    events = self.ui.pointer_move(x, y);
                }
                if self.ui.dragging_slider() {
                    seek = self.nodes.as_ref().and_then(|n| n.slider).map(|s| self.ui.slider_value(s));
                }
                if x < 0.0 {
                    events.extend(self.ui.pointer_leave());
                }
                events.extend(self.ui.pointer_up());
            }
            _ => {}
        }
        for e in events {
            match e {
                ember_ui::Event::HoverChanged(Some(_)) => feedback(out, hand, false),
                ember_ui::Event::Click(id) => {
                    let Some(&(_, hit)) = self.nodes.as_ref().and_then(|n| n.buttons.iter().find(|(b, _)| *b == id)) else { continue };
                    feedback(out, hand, true);
                    let name = match hit {
                        Hit::Previous => "media.previous",
                        Hit::PlayPause => "media.play_pause",
                        Hit::Next => "media.next",
                    };
                    out.commands.push(call(name, serde_json::json!({ "id": self.player.id })));
                }
                _ => {}
            }
        }
        if let Some(part) = seek {
            let to = (part as f64 * self.player.length_ms as f64) as u64;
            feedback(out, hand, true);
            out.commands.push(call("media.seek", serde_json::json!({ "id": self.player.id, "track": self.player.track, "position_ms": to })));
            // Shown at once; the host's next signal confirms or corrects it.
            self.player.position_ms = to;
            self.at = now;
            self.shown_second = None;
        }
    }

    fn pose(&self, frame: &MainFrame, size: [f32; 2]) -> Pose {
        let [h, margin, gap] = ["h", "margin", "gap"].map(|d| self.ui.dim(&format!("media.{d}")));
        let bottom = frame.top() + CLEARANCE_M + (self.place * (h + gap) - margin) * MM;
        frame.attach(0.0, bottom, glam::Vec2::from_array(size) * MM, 0.0, -1.0)
    }

    fn output(&mut self, frame: &MainFrame, smoke: f32, now: u64, out: &mut Output) {
        if self.nodes.is_none() {
            self.build(smoke);
        }
        self.tick(now);
        let new = self.sent.is_none();
        let display = self.ui.update().cloned().or_else(|| new.then(|| self.ui.current().cloned()).flatten());
        let pose = self.pose(frame, self.ui.panel_size());
        if let Some(mut display) = display {
            // Only the card stops the laser, not the shadow's margin around it.
            let card: Option<Rect> = self.nodes.as_ref().map(|n| self.ui.rect(n.card));
            display.prims.extend(card.map(Primitive::InputRegion));
            out.panels.push(if new {
                let desc = PanelDesc { width_m: display.size[0] * MM, placement: Placement::Anchor(pose), display, interactive: true, accepts: Vec::new() };
                PanelUpdate::Set { id: self.panel, desc }
            } else {
                PanelUpdate::Display { id: self.panel, display }
            });
        }
        if self.sent.is_some_and(|p| p != pose) {
            out.panels.push(PanelUpdate::Place { id: self.panel, placement: Placement::Anchor(pose) });
        }
        self.sent = Some(pose);
    }
}

fn tint(on: bool) -> &'static str {
    if on { "icon" } else { "dot_off" }
}

fn call(name: &str, args: serde_json::Value) -> Command {
    Command { id: CommandId(0), kind: CommandKind::Host { name: name.into(), args_json: args.to_string() } }
}

fn feedback(out: &mut Output, hand: Hand, click: bool) {
    let (strength, duration_ms, cue) = if click { (0.3, 20, SoundCue::Click) } else { (0.15, 15, SoundCue::Hover) };
    if click || crate::settings::hover_haptics() {
        out.commands.push(Command { id: CommandId(0), kind: CommandKind::Haptic { hand, strength, duration_ms } });
    }
    out.commands.push(Command { id: CommandId(0), kind: CommandKind::Sound { hand, cue } });
}

/// Sets a label's text, cut with an ellipsis where the column ends.
fn fit(ui: &mut Ui, label: Id, text: &str) {
    ui.set_text(label, text);
    ui.layout();
    let room = {
        let [w, pad, art, button, play] = ["w", "pad", "art", "button", "play"].map(|d| ui.dim(&format!("media.{d}")));
        // The card's paddings, its two 16 px gaps and the 4 px ones between the buttons.
        w - 2.0 * pad - 4.0 - art - 32.0 - 2.0 * button - play - 8.0
    };
    if ui.rect(label).w <= room {
        return;
    }
    let (mut fits, mut over) = (0, text.chars().count());
    while over - fits > 1 {
        let n = (fits + over) / 2;
        ui.set_text(label, &ember_ui::shorten(text, n));
        ui.layout();
        if ui.rect(label).w <= room { fits = n } else { over = n }
    }
    let cut: String = text.chars().take(fits).collect();
    ui.set_text(label, &format!("{}…", cut.trim_end()));
}

#[derive(Default)]
pub struct MediaBars {
    /// Lowest first.
    bars: Vec<Bar>,
    /// Panels of bars that are gone.
    closed: Vec<PanelId>,
    theme: String,
    over_game: bool,
    last_ns: u64,
}

impl MediaBars {
    /// The host's `Media` signal.
    pub fn set_players(&mut self, json: &str, now: u64) -> Result<(), String> {
        let players: Vec<Player> = serde_json::from_str(json).map_err(|e| format!("Media: {e}"))?;
        for b in self.bars.extract_if(.., |b| !players.iter().any(|p| p.id == b.player.id)) {
            self.closed.push(b.panel);
        }
        for (i, p) in players.into_iter().take(PANELS.len()).enumerate() {
            if let Some(b) = self.bars.iter_mut().find(|b| b.player.id == p.id) {
                b.update(p, now);
                continue;
            }
            let Some(panel) = PANELS.into_iter().find(|id| self.bars.iter().all(|b| b.panel != *id)) else { break };
            let theme = Theme::default();
            let mut ui = Ui::new(theme, Fonts::embedded(), PanelSize::Fit);
            if !self.theme.trim().is_empty() {
                let _ = ui.reload_theme(&self.theme);
            }
            let bar = Bar { panel, player: p, at: now, ui, nodes: None, hand: None, place: i as f32, shown_second: None, sent: None };
            self.bars.insert(i.min(self.bars.len()), bar);
        }
        Ok(())
    }

    pub fn set_theme(&mut self, toml: &str) {
        self.theme = toml.into();
        for b in &mut self.bars {
            let r = if toml.trim().is_empty() { Ok(b.ui.set_theme(Theme::default())) } else { b.ui.reload_theme(toml) };
            if r.unwrap_or(false) {
                b.nodes = None;
                b.sent = None;
            }
        }
    }

    pub fn set_over_game(&mut self, over: bool) {
        if self.over_game != over {
            self.over_game = over;
            self.bars.iter_mut().for_each(|b| b.nodes = None);
        }
    }

    pub fn advance_motion(&mut self, dt_ms: f32) {
        for b in &mut self.bars {
            b.ui.advance_motion(dt_ms);
        }
    }

    /// The overlay hid: nothing is pressed or dragged any more.
    pub fn hidden(&mut self) {
        self.bars.iter_mut().for_each(Bar::release);
    }

    pub fn pointer(&mut self, panel: PanelId, hand: Hand, x: f32, y: f32, kind: PointerKind, now: u64, out: &mut Output) {
        if let Some(b) = self.bars.iter_mut().find(|b| b.panel == panel) {
            b.pointer(hand, x, y, kind, now, out);
        }
    }

    pub fn output(&mut self, frame: &MainFrame, visible: bool, now: u64, out: &mut Output) {
        let step = now.saturating_sub(self.last_ns) as f32 / SLIDE_NS;
        self.last_ns = now;
        for panel in self.closed.drain(..) {
            // A new bar may have taken the panel over: its `Set` replaces the old one.
            if self.bars.iter().all(|b| b.panel != panel) {
                out.panels.push(PanelUpdate::Remove { id: panel });
            }
        }
        if !visible {
            return;
        }
        let smoke = if self.over_game { 1.0 } else { 0.0 };
        for (i, b) in self.bars.iter_mut().enumerate() {
            b.place += (i as f32 - b.place).clamp(-step, step);
            b.output(frame, smoke, now, out);
        }
    }

    /// Forget what was sent (after a state restore).
    pub fn resend(&mut self) {
        self.bars.iter_mut().for_each(|b| b.sent = None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1_000_000_000;

    fn player(id: u32) -> serde_json::Value {
        serde_json::json!({
            "id": id, "player": "Example Player", "icon": "", "track": 1, "title": "Harbour Lights", "artist": "The Example Band",
            "cover": "cover:1", "status": "playing", "rate": 1.0, "position_ms": 92_000, "length_ms": 242_000,
            "can_play_pause": true, "can_next": true, "can_previous": true, "can_seek": true
        })
    }

    fn set(m: &mut MediaBars, players: &[serde_json::Value], now: u64) -> Output {
        m.set_players(&serde_json::json!(players).to_string(), now).unwrap();
        step(m, now)
    }

    fn step(m: &mut MediaBars, now: u64) -> Output {
        let mut out = Output::default();
        m.output(&MainFrame::default(), true, now, &mut out);
        out
    }

    fn y(m: &MediaBars, i: usize) -> f32 {
        m.bars[i].sent.unwrap().pos[1]
    }

    fn centre(m: &MediaBars, i: usize, hit: Hit) -> (f32, f32) {
        let b = &m.bars[i];
        let r = b.ui.rect(b.nodes.as_ref().unwrap().buttons.iter().find(|(_, h)| *h == hit).unwrap().0);
        (r.x + r.w * 0.5, r.y + r.h * 0.5)
    }

    fn click(m: &mut MediaBars, i: usize, (x, y): (f32, f32)) -> Vec<(String, serde_json::Value)> {
        let mut out = Output::default();
        let panel = m.bars[i].panel;
        for k in [PointerKind::Enter, PointerKind::Down(Button::Primary), PointerKind::Up(Button::Primary)] {
            m.pointer(panel, Hand::Right, x, y, k, S, &mut out);
        }
        calls(&out)
    }

    fn calls(out: &Output) -> Vec<(String, serde_json::Value)> {
        out.commands
            .iter()
            .filter_map(|c| match &c.kind {
                CommandKind::Host { name, args_json } => Some((name.clone(), serde_json::from_str(args_json).unwrap())),
                _ => None,
            })
            .collect()
    }

    fn text(m: &mut MediaBars, i: usize, id: fn(&Nodes) -> Id) -> f32 {
        let b = &mut m.bars[i];
        b.ui.layout();
        b.ui.rect(id(b.nodes.as_ref().unwrap())).w
    }

    #[test]
    fn no_player_no_panel() {
        let mut m = MediaBars::default();
        assert!(set(&mut m, &[], S).is_empty());
        let out = set(&mut m, &[player(1)], S);
        assert!(matches!(&out.panels[..], [PanelUpdate::Set { id: PanelId(8), desc }] if desc.interactive));
        assert!(matches!(set(&mut m, &[], 2 * S).panels[..], [PanelUpdate::Remove { id: PanelId(8) }]));
        assert!(m.set_players("{", S).is_err());
    }

    #[test]
    fn bars_stack_up_and_slide_down() {
        let mut m = MediaBars::default();
        set(&mut m, &[player(1), player(2), player(3)], S);
        let (low, mid, top) = (y(&m, 0), y(&m, 1), y(&m, 2));
        assert!((mid - low - 0.116).abs() < 1e-4 && (top - mid - 0.116).abs() < 1e-4);
        // The middle player closes: the top bar keeps its panel and slides, the lowest stays.
        let out = set(&mut m, &[player(1), player(3)], S + S / 100);
        assert!(out.panels.iter().any(|p| matches!(p, PanelUpdate::Remove { id: PanelId(9) })));
        assert_eq!(m.bars[1].panel, PanelId(10));
        assert!(y(&m, 1) < top && y(&m, 1) > mid, "on its way");
        step(&mut m, 2 * S);
        assert_eq!((y(&m, 0), y(&m, 1)), (low, mid));
        // The next one takes the free panel, on top.
        set(&mut m, &[player(1), player(3), player(4)], 3 * S);
        assert_eq!((m.bars[2].panel, y(&m, 2)), (PanelId(9), top));
    }

    #[test]
    fn buttons_name_their_player() {
        let mut m = MediaBars::default();
        let mut second = player(7);
        second["can_next"] = false.into();
        set(&mut m, &[player(1), second], S);
        let at = centre(&m, 1, Hit::PlayPause);
        assert_eq!(click(&mut m, 1, at), [("media.play_pause".to_string(), serde_json::json!({ "id": 7 }))]);
        let next = centre(&m, 0, Hit::Next);
        assert_eq!(click(&mut m, 0, next)[0].0, "media.next");
        assert!(click(&mut m, 1, next).is_empty(), "this player has no next track");
    }

    #[test]
    fn progress_runs_and_redraws_once_a_second() {
        let mut m = MediaBars::default();
        set(&mut m, &[player(1)], S);
        assert!(step(&mut m, S + S / 2).is_empty());
        assert_eq!(step(&mut m, 2 * S).panels.len(), 1);
        assert_eq!(m.bars[0].position(11 * S), 102_000);
        assert_eq!(m.bars[0].position(999 * S), 242_000, "stops at the end");
        let mut paused = player(1);
        paused["status"] = "paused".into();
        set(&mut m, &[paused], 3 * S);
        assert!(step(&mut m, 60 * S).is_empty());
        assert_eq!((time_text(92_000), time_text(3_723_000)), ("1:32".into(), "1:02:03".into()));
    }

    #[test]
    fn dragging_the_line_seeks_on_release() {
        let mut m = MediaBars::default();
        set(&mut m, &[player(1)], S);
        let r = m.bars[0].ui.rect(m.bars[0].nodes.as_ref().unwrap().slider.unwrap());
        let (mid, y) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
        let mut out = Output::default();
        m.pointer(PANELS[0], Hand::Right, r.x + 12.0, y, PointerKind::Enter, S, &mut out);
        m.pointer(PANELS[0], Hand::Right, r.x + 12.0, y, PointerKind::Down(Button::Primary), S, &mut out);
        // A signal during the drag doesn't pull the line away.
        set(&mut m, &[player(1)], S);
        m.pointer(PANELS[0], Hand::Right, mid, y, PointerKind::Move, S, &mut out);
        assert!(calls(&out).is_empty());
        m.pointer(PANELS[0], Hand::Right, mid, y, PointerKind::Up(Button::Primary), S, &mut out);
        let c = calls(&out);
        assert_eq!((c[0].0.as_str(), &c[0].1["track"]), ("media.seek", &serde_json::json!(1)));
        assert!((c[0].1["position_ms"].as_i64().unwrap() - 121_000).abs() < 1500, "{c:?}");

        // The track ends under the drag: nothing is sought in the next one.
        let mut out = Output::default();
        m.pointer(PANELS[0], Hand::Right, mid, y, PointerKind::Down(Button::Primary), S, &mut out);
        let mut next = player(1);
        next["track"] = 2.into();
        set(&mut m, &[next], S);
        m.pointer(PANELS[0], Hand::Right, mid, y, PointerKind::Up(Button::Primary), S, &mut out);
        assert!(calls(&out).is_empty());
    }

    #[test]
    fn long_titles_and_idle_players() {
        let mut m = MediaBars::default();
        set(&mut m, &[player(1)], S);
        let short = text(&mut m, 0, |n| n.title);
        let mut long = player(1);
        long["title"] = "A very long title that goes on and on and on, far past the end of its column".into();
        set(&mut m, &[long], S);
        let wide = text(&mut m, 0, |n| n.title);
        assert!(wide > short && wide > 260.0 && wide <= 336.0, "{short} {wide}");
        let idle = set(&mut m, &[serde_json::json!({"id": 1, "player": "Example Player", "status": "stopped"})], S);
        assert!(!idle.is_empty());
        let n = m.bars[0].nodes.as_ref().unwrap();
        assert!(n.slider.is_none() && n.line.is_none() && n.buttons.is_empty());
    }
}
