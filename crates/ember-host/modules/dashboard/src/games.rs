//! The games sub-dock (TODO "Running VR games in a sub-dock"): a small smoked-glass row under
//! the launcher's right end (right edges aligned, mirroring the keyboard button at the left end,
//! below the mover band) with one icon per running VR game, from the host's `Games` signal
//! (games/mod.rs in ember-host: Monado's active non-overlay sessions matched to Steam games).
//! Shown only while at least one game runs.
//!
//! Hover: a tooltip with the game's name under the row. Click: when the host could identify the
//! game's process reliably (`quit`), a small menu opens under the row with "Quit"; clicking it
//! asks "Quit <name>?", and only that second click sends the host call `games.quit {"id": n}`
//! (the host sends SIGTERM to the game, never to Steam). The menu closes on a click elsewhere on
//! the row, when the pointer stays off the row, when the overlay hides or when the game is gone.

use serde::Deserialize;
use ember_proto::display::Fill;
use ember_proto::{Button, Command, CommandId, CommandKind, Hand, Output, PanelDesc, PanelId, PanelUpdate, Placement, PointerKind, Pose, SoundCue};
use ember_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};

use crate::keyboard::Launcher;

pub const PANEL: PanelId = PanelId(31);
pub const SIGNAL: &str = "Games";
pub const QUIT_CALL: &str = "games.quit";

const MM: f32 = 0.001;
/// The 3.5 cm mover band between the launcher and the row (FEATURES 3.14, 7.1).
const MOVER_BAND: f32 = 35.0;
/// The row: a 60 px island (like the keyboard button) with 48 px cells and 36 px icons.
const ISLAND_H: f32 = 60.0;
const CELL: f32 = 48.0;
const ICON: f32 = 36.0;
const PAD: f32 = 6.0;
const GAP: f32 = 4.0;
/// Transparent margin left, right and below (the glass edge); the tooltip or menu adds a line.
const GUTTER: f32 = 12.0;
const LINE_GAP: f32 = 6.0;
const LINE_H: f32 = 36.0;
/// Tooltip height (the menu line uses [`LINE_H`]).
const TIP_H: f32 = 30.0;
const MENU_PAD: f32 = 4.0;
/// The menu closes when the pointer stays off the row this long.
const LEAVE_GRACE_NS: u64 = 800_000_000;

/// One entry of the host's `Games` signal.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Game {
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub app_id: Option<u32>,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub icon_ok: bool,
    #[serde(default)]
    pub quit: bool,
}

impl Game {
    /// Image id for the host's resolver (`steam:<app id>`), when it resolves.
    pub fn image(&self) -> Option<&str> {
        (self.icon_ok && !self.icon.is_empty()).then_some(self.icon.as_str())
    }

    pub fn initial(&self) -> String {
        self.name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".into())
    }

    pub fn tooltip(&self) -> String {
        if self.name.trim().is_empty() { "VR app".into() } else { self.name.clone() }
    }
}

pub fn parse_games(json: &str) -> Result<Vec<Game>, String> {
    serde_json::from_str(json).map_err(|e| format!("Games: {e}"))
}

/// The menu's step: "Quit", then the confirmation "Quit <name>?".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Quit,
    Confirm,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    pub game: u32,
    pub step: Step,
    /// When the pointer left the row (the menu closes after a grace period).
    pub left_at: Option<u64>,
}

/// The menu's logic, without UI (tested natively).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuState {
    pub menu: Option<Menu>,
}

impl MenuState {
    /// A click on a game's icon: opens its menu when Quit is offered, closes an open one.
    pub fn click_icon(&mut self, game: &Game) {
        let same = self.menu.as_ref().is_some_and(|m| m.game == game.id);
        self.menu = (!same && game.quit).then_some(Menu { game: game.id, step: Step::Quit, left_at: None });
    }

    /// A click on the menu's button: the first asks for confirmation, the second returns the
    /// game to quit (and closes the menu).
    pub fn click_button(&mut self) -> Option<u32> {
        let m = self.menu.as_mut()?;
        match m.step {
            Step::Quit => {
                m.step = Step::Confirm;
                None
            }
            Step::Confirm => self.menu.take().map(|m| m.game),
        }
    }

    /// New game list: the menu closes when its game is gone or no longer quittable.
    pub fn games_changed(&mut self, games: &[Game]) {
        if self.menu.as_ref().is_some_and(|m| !games.iter().any(|g| g.id == m.game && g.quit)) {
            self.menu = None;
        }
    }

    pub fn pointer_left(&mut self, now: u64) {
        if let Some(m) = &mut self.menu {
            m.left_at.get_or_insert(now);
        }
    }

    pub fn pointer_back(&mut self) {
        if let Some(m) = &mut self.menu {
            m.left_at = None;
        }
    }

    /// Closes the menu once the pointer stayed away long enough. True if it closed.
    pub fn tick(&mut self, now: u64) -> bool {
        if self.menu.as_ref().and_then(|m| m.left_at).is_some_and(|t| now.saturating_sub(t) >= LEAVE_GRACE_NS) {
            self.menu = None;
            return true;
        }
        false
    }

    pub fn close(&mut self) {
        self.menu = None;
    }
}

/// The button's text for this step.
pub fn button_text(step: Step, name: &str) -> String {
    match step {
        Step::Quit => "Quit".into(),
        Step::Confirm => format!("Quit {name}?"),
    }
}

pub fn quit_command(game: u32) -> Command {
    Command {
        id: CommandId(0),
        kind: CommandKind::Host { name: QUIT_CALL.into(), args_json: serde_json::json!({ "id": game }).to_string() },
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Game(usize),
    Button,
}

pub struct SubDock {
    pub games: Vec<Game>,
    pub state: MenuState,
    ui: Ui,
    cells: Vec<Id>,
    button: Option<Id>,
    hovered: Option<Hit>,
    over_game: bool,
    rebuild: bool,
    /// Panel set at the host: its pose and size.
    sent: Option<(Pose, [f32; 2])>,
    last_launcher: Option<Launcher>,
}

impl Default for SubDock {
    fn default() -> Self {
        Self::new()
    }
}

impl SubDock {
    pub fn new() -> Self {
        SubDock {
            games: Vec::new(),
            state: MenuState::default(),
            ui: Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit),
            cells: Vec::new(),
            button: None,
            hovered: None,
            over_game: false,
            rebuild: true,
            sent: None,
            last_launcher: None,
        }
    }

    /// The host's `Games` signal.
    pub fn set_games(&mut self, json: &str) -> Result<(), String> {
        let games = parse_games(json)?;
        if games != self.games {
            self.games = games;
            self.state.games_changed(&self.games);
            self.hovered = None;
            self.rebuild = true;
        }
        Ok(())
    }

    pub fn set_theme(&mut self, toml: &str) {
        let changed = if toml.trim().is_empty() { self.ui.set_theme(Theme::default()) } else { self.ui.reload_theme(toml).unwrap_or(false) };
        if changed {
            self.forget_host();
        }
    }

    pub fn set_over_game(&mut self, g: bool) {
        if g != self.over_game {
            self.over_game = g;
            self.rebuild = true;
        }
    }

    /// After a reload or theme change: everything is sent again.
    pub fn forget_host(&mut self) {
        self.sent = None;
        self.rebuild = true;
    }

    /// The overlay hid: no menu, no hover.
    pub fn hidden(&mut self) {
        if self.state.menu.is_some() || self.hovered.is_some() {
            self.state.close();
            self.hovered = None;
            self.rebuild = true;
        }
        self.ui.pointer_leave();
    }

    fn hit(&mut self, x: f32, y: f32) -> Option<Hit> {
        self.ui.layout();
        let inside = |r: ember_proto::display::Rect| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h;
        if self.button.is_some_and(|b| inside(self.ui.rect(b))) {
            return Some(Hit::Button);
        }
        self.cells.iter().position(|c| inside(self.ui.rect(*c))).map(Hit::Game)
    }

    fn feedback(out: &mut Output, hand: Hand, strength: f32, ms: u32, cue: SoundCue) {
        if cue != SoundCue::Hover || crate::settings::hover_haptics() {
            out.commands.push(Command { id: CommandId(0), kind: CommandKind::Haptic { hand, strength, duration_ms: ms } });
        }
        out.commands.push(Command { id: CommandId(0), kind: CommandKind::Sound { hand, cue } });
    }

    /// Pointer events on [`PANEL`]. Clicks act on the press (like the keyboard button).
    pub fn pointer(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind, now: u64, out: &mut Output) {
        match kind {
            PointerKind::Enter | PointerKind::Move => {
                self.state.pointer_back();
                let h = self.hit(x, y);
                if h != self.hovered {
                    self.hovered = h;
                    self.rebuild = true;
                    if h.is_some() {
                        Self::feedback(out, hand, 0.15, 15, SoundCue::Hover);
                    }
                }
            }
            PointerKind::Leave => {
                self.state.pointer_left(now);
                if self.hovered.take().is_some() {
                    self.rebuild = true;
                }
            }
            PointerKind::Down(Button::Primary) => {
                self.state.pointer_back();
                match self.hit(x, y) {
                    Some(Hit::Game(i)) => {
                        if let Some(g) = self.games.get(i).cloned() {
                            self.state.click_icon(&g);
                            if g.quit {
                                Self::feedback(out, hand, 0.35, 20, SoundCue::Click);
                            }
                        }
                    }
                    Some(Hit::Button) => {
                        Self::feedback(out, hand, 0.35, 20, SoundCue::Click);
                        if let Some(id) = self.state.click_button() {
                            out.commands.push(quit_command(id));
                        }
                    }
                    None => self.state.close(),
                }
                self.rebuild = true;
            }
            _ => {}
        }
    }

    fn glass(&self) -> ember_proto::display::GlassParams {
        self.ui.theme().glass("default", if self.over_game { 1.0 } else { 0.0 })
    }

    fn build(&mut self) {
        self.rebuild = false;
        let glass = self.glass();
        let ui = &mut self.ui;
        ui.clear();
        self.cells.clear();
        self.button = None;
        let root = ui.root();
        let outer = ui.add(root, Div::new().col().items(Align::END).pad_ltrb(GUTTER, 0.0, GUTTER, GUTTER));
        let mut island_glass = glass.clone();
        island_glass.radii = ember_proto::display::Radii::all(ISLAND_H / 2.0);
        let island = ui.add(outer, Div::new().row().items(Align::CENTER).h(ISLAND_H).pad_xy(PAD + 2.0, 0.0).gap(GAP).glass(island_glass));
        for (i, g) in self.games.iter().enumerate() {
            let hover = ui.fill("hover_fill");
            let mut cell = Div::new().size(CELL, CELL).center().radius(CELL / 2.0).hover(hover).interactive();
            if self.hovered == Some(Hit::Game(i)) || self.state.menu.as_ref().is_some_and(|m| m.game == g.id) {
                cell = cell.fill(ui.fill("hover_fill"));
            }
            let c = ui.add(island, cell);
            if g.state == "focused" {
                let glow = ui.fill("shown_glow");
                ui.add(c, Div::new().abs(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(glow).radius(CELL / 2.0));
            }
            match g.image() {
                Some(img) => {
                    // Steam's icons are square photos: round their corners like a tile.
                    let tile = ui.add(c, Div::new().size(ICON, ICON).center().no_shrink().radius(ui.dim("radius.sm")));
                    ui.icon(tile, img, ICON, None);
                }
                None => {
                    let tile = ui.add(c, Div::new().size(ICON, ICON).center().no_shrink().fill(ui.fill("tile_bg")).radius(ui.dim("radius.sm")));
                    ui.label(tile, &g.initial(), "app_initial");
                }
            }
            self.cells.push(c);
        }
        // The line under the row: the open menu, else the hovered game's tooltip.
        let menu = self.state.menu.as_ref().and_then(|m| Some((m.step, self.games.iter().find(|g| g.id == m.game)?.tooltip())));
        if let Some((step, name)) = menu {
            let mut g = glass;
            g.radii = ember_proto::display::Radii::all(ui.dim("radius.md"));
            let pop = ui.add(outer, Div::new().margin_ltrb(0.0, LINE_GAP, 0.0, 0.0).h(LINE_H).pad(MENU_PAD).row().items(Align::CENTER).glass(g));
            let mut b = Div::new().h(LINE_H - 2.0 * MENU_PAD).pad_xy(ui.dim("space.md"), 0.0).center().radius(ui.dim("radius.sm"));
            if self.hovered == Some(Hit::Button) {
                b = b.fill(ui.fill("hover_fill_strong"));
            }
            let btn = ui.button(pop, b);
            ui.label(btn, &button_text(step, &name), "label_selected");
            self.button = Some(btn);
        } else if let Some(Hit::Game(i)) = self.hovered
            && let Some(g) = self.games.get(i)
        {
            let bg = Fill::Solid(ui.color("raised").with_alpha(0.92));
            let border = ui.color("outline");
            let tip = ui.add(
                outer,
                Div::new().margin_ltrb(0.0, LINE_GAP, 0.0, 0.0).h(TIP_H).pad_xy(ui.dim("space.md"), 0.0).center().radius(ui.dim("radius.md")).fill(bg).border(1.0, border),
            );
            ui.label(tip, &g.tooltip(), "tooltip");
        }
    }

    /// The panel's pose: the island's right edge under the launcher's, its top one mover band
    /// under the launcher, a hair in front of the dock.
    pub fn pose(l: &Launcher, size: [f32; 2]) -> Pose {
        let right = 2.0 * l.center_x - l.left;
        let x = right + GUTTER * MM - size[0] * MM * 0.5;
        let y = l.bottom - MOVER_BAND * MM - size[1] * MM * 0.5;
        Pose { pos: [x, y, l.z + 0.002], rot: [0.0, 0.0, 0.0, 1.0] }
    }

    /// Per update: the menu's leave timer and the panel (removed while no game runs).
    pub fn output(&mut self, launcher: Option<Launcher>, now: u64, out: &mut Output) {
        if self.state.tick(now) {
            self.rebuild = true;
        }
        if self.games.is_empty() {
            if self.sent.take().is_some() {
                out.panels.push(PanelUpdate::Remove { id: PANEL });
            }
            self.state.close();
            self.hovered = None;
            return;
        }
        let Some(l) = launcher else { return };
        let moved = self.last_launcher != Some(l);
        self.last_launcher = Some(l);
        if self.rebuild || self.sent.is_none() {
            self.build();
        }
        let dl = self.ui.update().cloned().or_else(|| self.sent.is_none().then(|| self.ui.current().cloned()).flatten());
        if let Some(dl) = dl {
            let pose = Self::pose(&l, dl.size);
            if self.sent.is_none_or(|(_, s)| s != dl.size) {
                out.panels.push(PanelUpdate::Set {
                    id: PANEL,
                    desc: PanelDesc { width_m: dl.size[0] * MM, placement: Placement::Anchor(pose), display: dl.clone(), interactive: true, accepts: Vec::new() },
                });
                self.sent = Some((pose, dl.size));
                return;
            }
            out.panels.push(PanelUpdate::Display { id: PANEL, display: dl.clone() });
        }
        if let Some((pose, size)) = self.sent {
            let want = Self::pose(&l, size);
            if moved && want != pose {
                out.panels.push(PanelUpdate::Place { id: PANEL, placement: Placement::Anchor(want) });
                self.sent = Some((want, size));
            }
        }
    }

    /// Centre of a game's icon or of the menu button, in panel px (tests).
    pub fn center_of(&mut self, game: Option<usize>) -> Option<(f32, f32)> {
        self.ui.layout();
        let id = match game {
            Some(i) => *self.cells.get(i)?,
            None => self.button?,
        };
        let r = self.ui.rect(id);
        Some((r.x + r.w * 0.5, r.y + r.h * 0.5))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn games_json() -> String {
        serde_json::json!([
            {"id": 7, "name": "Example Game", "state": "focused", "app_id": 424242, "icon": "steam:424242", "icon_ok": true, "quit": true},
            {"id": 9, "name": "some tool", "state": "active", "app_id": null, "icon": "", "icon_ok": false, "quit": false}
        ])
        .to_string()
    }

    fn launcher() -> Launcher {
        Launcher { left: -0.3, center_x: 0.0, bottom: -0.52, z: -0.35 }
    }

    #[test]
    fn parse_and_model() {
        let g = parse_games(&games_json()).unwrap();
        assert_eq!(g[0].image(), Some("steam:424242"));
        assert_eq!(g[1].image(), None);
        assert_eq!(g[1].initial(), "S");
        assert_eq!(g[0].tooltip(), "Example Game");
        assert_eq!(parse_games(r#"[{"id":1,"name":""}]"#).unwrap()[0].tooltip(), "VR app");
        assert!(parse_games("{").is_err());
        assert!(parse_games("[]").unwrap().is_empty());
    }

    #[test]
    fn menu_needs_two_clicks_and_a_quittable_game() {
        let g = parse_games(&games_json()).unwrap();
        let mut m = MenuState::default();
        m.click_icon(&g[1]);
        assert_eq!(m.menu, None, "no reliable match: no menu");
        m.click_icon(&g[0]);
        assert_eq!(m.menu.as_ref().map(|m| m.step), Some(Step::Quit));
        assert_eq!(m.click_button(), None, "first click only asks");
        assert_eq!(m.menu.as_ref().map(|m| m.step), Some(Step::Confirm));
        assert_eq!(button_text(Step::Confirm, &g[0].name), "Quit Example Game?");
        assert_eq!(m.click_button(), Some(7));
        assert_eq!(m.menu, None);
        assert_eq!(m.click_button(), None, "nothing open");
        // Clicking the icon again closes the menu.
        m.click_icon(&g[0]);
        m.click_icon(&g[0]);
        assert_eq!(m.menu, None);
    }

    #[test]
    fn menu_closes_when_the_game_goes_or_the_pointer_stays_away() {
        let mut g = parse_games(&games_json()).unwrap();
        let mut m = MenuState::default();
        m.click_icon(&g[0]);
        m.click_button();
        g[0].quit = false;
        m.games_changed(&g);
        assert_eq!(m.menu, None, "no longer identifiable: the confirmation is dropped");
        g[0].quit = true;
        m.click_icon(&g[0]);
        m.pointer_left(100);
        assert!(!m.tick(100 + LEAVE_GRACE_NS - 1));
        m.pointer_back();
        assert!(!m.tick(100 + LEAVE_GRACE_NS * 2), "came back in time");
        m.pointer_left(5_000_000_000);
        assert!(m.tick(5_000_000_000 + LEAVE_GRACE_NS));
        assert_eq!(m.menu, None);
        m.click_icon(&g[0]);
        m.games_changed(&[]);
        assert_eq!(m.menu, None);
    }

    #[test]
    fn quit_command_is_a_host_call_by_session_id() {
        let c = quit_command(7);
        assert_eq!(c.kind, CommandKind::Host { name: "games.quit".into(), args_json: r#"{"id":7}"#.into() });
    }

    fn panel_size(out: &Output) -> Option<[f32; 2]> {
        out.panels.iter().find_map(|p| match p {
            PanelUpdate::Set { id: PANEL, desc } => Some(desc.display.size),
            _ => None,
        })
    }

    #[test]
    fn panel_only_with_games_and_click_flow() {
        let mut d = SubDock::new();
        let mut out = Output::default();
        d.output(Some(launcher()), 0, &mut out);
        assert!(out.panels.is_empty(), "no games: no panel");
        d.set_games(&games_json()).unwrap();
        let mut out = Output::default();
        d.output(Some(launcher()), 0, &mut out);
        let size = panel_size(&out).expect("panel set");
        assert_eq!(size[1], ISLAND_H + GUTTER);
        // Right edges aligned with the launcher (right = +0.3), top under the mover band.
        let Some(PanelUpdate::Set { desc, .. }) = out.panels.first() else { panic!() };
        let Placement::Anchor(p) = desc.placement else { panic!() };
        assert!((p.pos[0] + size[0] * MM * 0.5 - GUTTER * MM - 0.3).abs() < 1e-5);
        assert!((p.pos[1] + size[1] * MM * 0.5 - (-0.52 - 0.035)).abs() < 1e-5);

        // Hover the game: tooltip line, the panel grows downwards.
        let (x, y) = d.center_of(Some(0)).unwrap();
        let mut out = Output::default();
        d.pointer(Hand::Right, x, y, PointerKind::Enter, 0, &mut out);
        assert!(out.commands.iter().any(|c| matches!(c.kind, CommandKind::Sound { cue: SoundCue::Hover, .. })));
        d.output(Some(launcher()), 0, &mut out);
        assert_eq!(panel_size(&out).map(|s| s[1]), Some(ISLAND_H + LINE_GAP + TIP_H + GUTTER));

        // Click: the menu; click its button: confirm; click again: the host call. (The panel
        // widened for the tooltip; the island stays right-aligned, so take its new centre.)
        let (x, y) = d.center_of(Some(0)).unwrap();
        let mut out = Output::default();
        d.pointer(Hand::Right, x, y, PointerKind::Down(Button::Primary), 0, &mut out);
        d.output(Some(launcher()), 0, &mut out);
        assert!(d.state.menu.is_some());
        let (bx, by) = d.center_of(None).expect("menu button");
        let mut out = Output::default();
        d.pointer(Hand::Right, bx, by, PointerKind::Down(Button::Primary), 0, &mut out);
        d.output(Some(launcher()), 0, &mut out);
        assert!(!out.commands.iter().any(|c| matches!(c.kind, CommandKind::Host { .. })), "only asks");
        let (bx, by) = d.center_of(None).expect("confirm button");
        let mut out = Output::default();
        d.pointer(Hand::Right, bx, by, PointerKind::Down(Button::Primary), 0, &mut out);
        let host: Vec<_> = out.commands.iter().filter(|c| matches!(c.kind, CommandKind::Host { .. })).collect();
        assert_eq!(host.len(), 1);
        assert_eq!(host[0].kind, quit_command(7).kind);

        // The unidentified game: a click opens nothing.
        let (x2, y2) = d.center_of(Some(1)).unwrap();
        let mut out = Output::default();
        d.pointer(Hand::Right, x2, y2, PointerKind::Down(Button::Primary), 0, &mut out);
        assert_eq!(d.state.menu, None);
        assert!(out.commands.is_empty());

        // Games gone: the panel is removed.
        d.set_games("[]").unwrap();
        let mut out = Output::default();
        d.output(Some(launcher()), 0, &mut out);
        assert!(out.panels.iter().any(|p| matches!(p, PanelUpdate::Remove { id: PANEL })));
    }

    #[test]
    fn hiding_closes_the_menu() {
        let mut d = SubDock::new();
        d.set_games(&games_json()).unwrap();
        d.output(Some(launcher()), 0, &mut Output::default());
        let (x, y) = d.center_of(Some(0)).unwrap();
        d.pointer(Hand::Left, x, y, PointerKind::Down(Button::Primary), 0, &mut Output::default());
        assert!(d.state.menu.is_some());
        d.hidden();
        assert!(d.state.menu.is_none());
    }
}
