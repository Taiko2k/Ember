//! The gizmo drawer: things to take out into the space, in columns to the left of the system rail. The
//! rail's button beside the keyboard's opens and closes it. What is in it comes from the host as
//! data (its `Gizmos` signal): Underworld's own first, then those of scaffolds.
//!
//! A press takes one out: the host brings it from the drawer to the hand. It stays in the drawer,
//! and the drawer stays open, as there can be any number of each.

use serde::Deserialize;
use underworld_proto::{Button, Command, CommandId, CommandKind, Hand, Output, PanelDesc, PanelId, PanelUpdate, Placement, PointerKind, Pose, SoundCue};
use underworld_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};

pub const PANEL: PanelId = PanelId(32);
pub const SIGNAL: &str = "Gizmos";
pub const TAKE_CALL: &str = "gizmos.take";

const MM: f32 = 0.001;
/// More than these take another column: this many are about as high as the main window.
const ROWS: usize = 8;

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Gizmo {
    pub id: String,
    pub label: String,
    /// Image id.
    pub icon: String,
}

#[derive(Deserialize)]
struct Signal {
    gizmos: Vec<Gizmo>,
}

pub fn take_command(id: &str, hand: Hand) -> Command {
    let args = serde_json::json!({ "id": id, "hand": if hand == Hand::Left { 0 } else { 1 } });
    Command { id: CommandId(0), kind: CommandKind::Host { name: TAKE_CALL.into(), args_json: args.to_string() } }
}

pub struct Drawer {
    pub gizmos: Vec<Gizmo>,
    pub open: bool,
    ui: Ui,
    cells: Vec<Id>,
    hovered: Option<usize>,
    over_game: bool,
    rebuild: bool,
    /// The panel at the host: its pose and size.
    sent: Option<(Pose, [f32; 2])>,
}

impl Default for Drawer {
    fn default() -> Self {
        Self::new()
    }
}

impl Drawer {
    pub fn new() -> Self {
        let ui = Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit);
        Self { gizmos: Vec::new(), open: false, ui, cells: Vec::new(), hovered: None, over_game: false, rebuild: true, sent: None }
    }

    /// The host's `Gizmos` signal.
    pub fn set_gizmos(&mut self, json: &str) -> Result<(), String> {
        let new = serde_json::from_str::<Signal>(json).map_err(|e| format!("{SIGNAL}: {e}"))?.gizmos;
        if new != self.gizmos {
            (self.gizmos, self.hovered, self.rebuild) = (new, None, true);
        }
        Ok(())
    }

    pub fn set_theme(&mut self, toml: &str) {
        let changed = if toml.trim().is_empty() { self.ui.set_theme(Theme::default()) } else { self.ui.reload_theme(toml).unwrap_or(false) };
        if changed {
            self.cells.clear();
            self.forget_host();
        }
    }

    pub fn set_over_game(&mut self, g: bool) {
        self.rebuild |= g != self.over_game;
        self.over_game = g;
    }

    /// After a reload or theme change: everything is sent again.
    pub fn forget_host(&mut self) {
        (self.sent, self.rebuild) = (None, true);
    }

    pub fn toggle(&mut self) {
        (self.open, self.hovered, self.rebuild) = (!self.open, None, true);
    }

    pub fn hidden(&mut self) {
        self.rebuild |= self.hovered.take().is_some();
        self.ui.pointer_leave();
    }

    fn hit(&mut self, x: f32, y: f32) -> Option<usize> {
        self.ui.layout();
        self.cells.iter().position(|c| {
            let r = self.ui.rect(*c);
            x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
        })
    }

    /// Pointer events on [`PANEL`]. A press takes one out.
    pub fn pointer(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind, out: &mut Output) {
        let mut feel = |strength: f32, ms: u32, cue: SoundCue| {
            if cue != SoundCue::Hover || crate::settings::hover_haptics() {
                out.commands.push(Command { id: CommandId(0), kind: CommandKind::Haptic { hand, strength, duration_ms: ms } });
            }
            out.commands.push(Command { id: CommandId(0), kind: CommandKind::Sound { hand, cue } });
        };
        match kind {
            PointerKind::Enter | PointerKind::Move => {
                self.ui.pointer_move(x, y);
                let h = self.hit(x, y);
                if h != self.hovered {
                    (self.hovered, self.rebuild) = (h, true);
                    if h.is_some() {
                        feel(0.15, 15, SoundCue::Hover);
                    }
                }
            }
            PointerKind::Leave => self.hidden(),
            PointerKind::Down(Button::Primary) => {
                if let Some(g) = self.hit(x, y).and_then(|i| self.gizmos.get(i)) {
                    feel(0.35, 20, SoundCue::Click);
                    out.commands.push(take_command(&g.id, hand));
                }
            }
            _ => {}
        }
    }

    pub fn advance_motion(&mut self, dt_ms: f32) {
        self.ui.advance_motion(dt_ms);
    }

    fn build(&mut self) {
        self.rebuild = false;
        let smoke = if self.over_game { 1.0 } else { 0.0 };
        let ui = &mut self.ui;
        ui.clear();
        self.cells.clear();
        let root = ui.root();
        let [width, height, icon, pad, gap, gutter, label_gap] =
            ["w", "h", "icon", "pad", "gap", "gutter", "label_gap"].map(|key| ui.dim(&format!("gizmo_drawer.{key}")));
        let outer = ui.add(root, Div::new().col().pad(gutter));
        let sheet = ui.add(outer, Div::new().row().items(Align::START).gap(gap).pad(pad).card(ui.theme(), smoke).radius(ui.dim("radius.lg")));
        // Columns of about the same length.
        let rows = self.gizmos.len().div_ceil(self.gizmos.len().div_ceil(ROWS).max(1));
        let mut column = sheet;
        for (i, g) in self.gizmos.iter().enumerate() {
            if i % rows == 0 {
                column = ui.add(sheet, Div::new().col().gap(gap));
            }
            let mut cell = Div::new().size(width, height).col().center().gap(label_gap).radius(ui.dim("radius.md")).hover(ui.fill("hover_fill")).interactive();
            if self.hovered == Some(self.cells.len()) {
                cell = cell.fill(ui.fill("hover_fill"));
            }
            let c = ui.add(column, cell);
            ui.icon(c, &g.icon, icon, Some("text"));
            let name = ui.add(c, Div::new().row().items(Align::CENTER));
            ui.label(name, &g.label, "label");
            self.cells.push(c);
        }
    }

    /// Align the visible card's top with the first system icon.
    fn pose(&self, mut rail_anchor: Pose, size: [f32; 2]) -> Pose {
        rail_anchor.pos[0] -= (size[0] * 0.5 + self.ui.dim("gizmo_drawer.clearance")) * MM;
        rail_anchor.pos[1] -= (size[1] * 0.5 - self.ui.dim("gizmo_drawer.gutter")) * MM;
        rail_anchor
    }

    /// The space to the left of the rail's buttons that it takes, m; none while it is closed.
    pub fn beside(&self) -> f32 {
        self.sent.map_or(0.0, |(_, size)| (size[0] + self.ui.dim("gizmo_drawer.clearance")) * MM)
    }

    pub fn output(&mut self, rail_anchor: Pose, out: &mut Output) {
        if !self.open || self.gizmos.is_empty() {
            if self.sent.take().is_some() {
                out.panels.push(PanelUpdate::Remove { id: PANEL });
            }
            return;
        }
        if self.rebuild || self.sent.is_none() {
            self.build();
        }
        let display = self.ui.update().cloned().or_else(|| self.sent.is_none().then(|| self.ui.current().cloned()).flatten());
        let Some(size) = display.as_ref().map(|d| d.size).or(self.sent.map(|s| s.1)) else { return };
        let pose = self.pose(rail_anchor, size);
        let placement = Placement::Anchor(pose);
        match display {
            Some(display) if self.sent.is_none_or(|s| s.1 != size) => {
                out.panels.push(PanelUpdate::Set { id: PANEL, desc: PanelDesc { width_m: size[0] * MM, placement, display, interactive: true, accepts: Vec::new() } });
            }
            display => {
                out.panels.extend(display.map(|display| PanelUpdate::Display { id: PANEL, display }));
                if self.sent.is_none_or(|s| s.0 != pose) {
                    out.panels.push(PanelUpdate::Place { id: PANEL, placement });
                }
            }
        }
        self.sent = Some((pose, size));
    }

    /// Centre of a cell, in panel px (tests).
    pub fn center(&mut self, i: usize) -> Option<(f32, f32)> {
        self.ui.layout();
        let r = self.ui.rect(*self.cells.get(i)?);
        Some((r.x + r.w * 0.5, r.y + r.h * 0.5))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAIL_ANCHOR: Pose = Pose { pos: [-0.4, 0.2, 0.01], rot: [0.0, 0.0, 0.0, 1.0] };

    #[test]
    fn it_opens_left_of_the_rail_and_a_press_takes_one_out() {
        let mut d = Drawer::new();
        d.set_gizmos(r#"{"gizmos":[{"id":"underworld.folder","label":"Empty folder","icon":"file:folder"},{"id":"x","label":"X","icon":"icon:grid"}]}"#).unwrap();
        assert!(d.set_gizmos("{}").is_err());
        let mut out = Output::default();
        d.output(RAIL_ANCHOR, &mut out);
        assert!(out.panels.is_empty(), "closed");
        d.toggle();
        d.output(RAIL_ANCHOR, &mut out);
        let [PanelUpdate::Set { id: PANEL, desc }] = &out.panels[..] else { panic!("{:?}", out.panels) };
        let Placement::Anchor(p) = desc.placement else { panic!() };
        assert!(p.pos[0] + desc.width_m * 0.5 < RAIL_ANCHOR.pos[0]);
        let card_top = p.pos[1] + (desc.display.size[1] * 0.5 - d.ui.dim("gizmo_drawer.gutter")) * MM;
        assert!((card_top - RAIL_ANCHOR.pos[1]).abs() < 1e-5);
        let (first_x, first_y) = d.center(0).unwrap();
        let (x, y) = d.center(1).unwrap();
        assert_eq!(x, first_x);
        assert!(y > first_y);
        let mut out = Output::default();
        d.pointer(Hand::Left, x, y, PointerKind::Down(Button::Primary), &mut out);
        let calls: Vec<_> = out.commands.iter().filter_map(|c| if let CommandKind::Host { name, args_json } = &c.kind { Some((name.as_str(), args_json.as_str())) } else { None }).collect();
        assert_eq!(calls, [(TAKE_CALL, r#"{"hand":0,"id":"x"}"#)]);
        let mut out = Output::default();
        d.output(RAIL_ANCHOR, &mut out);
        assert!(out.panels.is_empty(), "nothing has changed");
        d.output(Pose { pos: [-0.5, 0.2, 0.01], ..RAIL_ANCHOR }, &mut out);
        assert!(matches!(out.panels[..], [PanelUpdate::Place { .. }]));
        d.toggle();
        d.output(RAIL_ANCHOR, &mut out);
        assert!(matches!(out.panels.last(), Some(PanelUpdate::Remove { id: PANEL })));
    }

    #[test]
    fn many_gizmos_take_another_column_and_never_more_height_than_the_window() {
        let window = crate::model::MainFrame::default().size.y * underworld_layout::spec::WINDOW_SCALE_DEFAULT;
        for (n, columns) in [(7, 1), (8, 1), (9, 2), (16, 2), (17, 3)] {
            let mut d = Drawer::new();
            let all: Vec<_> = (0..n).map(|i| serde_json::json!({ "id": i.to_string(), "label": "Sort gun", "icon": "file:gun" })).collect();
            d.set_gizmos(&serde_json::json!({ "gizmos": all }).to_string()).unwrap();
            d.toggle();
            d.output(RAIL_ANCHOR, &mut Output::default());
            let mut at: Vec<_> = (0..n).map(|i| d.center(i).unwrap()).collect();
            at.dedup_by(|a, b| a.0 == b.0);
            assert_eq!(at.len(), columns, "{n}");
            let (_, size) = d.sent.unwrap();
            assert!((size[1] - 2.0 * d.ui.dim("gizmo_drawer.gutter")) * MM < window, "{n}: {size:?}");
        }
    }
}
