//! The dashboard's left-hand system rail. App items are on their own panel.

use halcyon_l10n::Language;
use halcyon_proto::display::Primitive;
use halcyon_proto::{Button, Hand, Output, PanelDesc, PanelId, PanelUpdate, Placement, PointerKind, Pose, SoundCue};
use halcyon_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};

use crate::{Dashboard, LIFT, METRES_PER_PX, MainFrame, Rail, TIP_H, TIP_TOP, settings, tooltip};

pub const PANEL: PanelId = PanelId(7);
const WINDOW_GAP_M: f32 = 0.055;
/// Room above the first icon, px: its round highlight rises by `LIFT` and has a soft edge.
const TOP: f32 = LIFT + 5.0;
/// The marker beside the current page's icon, px.
const MARKER: [f32; 2] = [4.0, 22.0];

/// Left edge of the buttons at the height of the first icon's top.
pub fn drawer_anchor(frame: &MainFrame, theme: &Theme) -> Pose {
    let cell = theme.dim("rail.cell");
    let icon = theme.dim("rail.icon");
    frame.attach(
        frame.left() - WINDOW_GAP_M - cell * METRES_PER_PX,
        frame.top() - (cell - icon) * 0.5 * METRES_PER_PX,
        glam::Vec2::ZERO,
        0.0,
        0.0,
    )
}

pub struct SystemRail {
    pub ui: Ui,
    pub targets: Vec<(Id, Rail)>,
    hand: Option<Hand>,
    tip: Option<(Rail, Id)>,
    sent: Option<(Pose, [f32; 2])>,
}

impl SystemRail {
    pub fn new() -> Self {
        Self {
            ui: Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit),
            targets: Vec::new(),
            hand: None,
            tip: None,
            sent: None,
        }
    }

    pub fn set_theme(&mut self, source: &str) {
        let changed = if source.trim().is_empty() { self.ui.set_theme(Theme::default()) } else { self.ui.reload_theme(source).unwrap_or(false) };
        if changed {
            self.targets.clear();
            self.tip = None;
        }
    }

    pub fn build(&mut self, active: [bool; Rail::ALL.len()], power_armed: bool) {
        let ui = &mut self.ui;
        ui.clear();
        self.targets.clear();
        self.tip = None;
        let (cell, icon, gap, gutter, halo_size) = (
            ui.dim("rail.cell"),
            ui.dim("rail.icon"),
            ui.dim("rail.gap"),
            ui.dim("rail.gutter"),
            ui.dim("rail.halo"),
        );
        let halo = ui.theme().shadow("float");
        let column = ui.add(
            ui.root(),
            Div::new()
                .col()
                .items(Align::CENTER)
                .gap(gap)
                .pad_ltrb(gutter, TOP, 0.0, cell * 0.5),
        );
        for (rail, active) in Rail::ALL.into_iter().zip(active) {
            if rail == Rail::Settings {
                ui.add(
                    column,
                    Div::new().size(ui.dim("rail.separator_w"), 1.5).fill(ui.fill("separator")),
                );
            }
            let target = ui.add(
                column,
                Div::new()
                    .size(cell, cell)
                    .center()
                    .radius(cell * 0.5)
                    .hover(ui.fill("hover_fill"))
                    .press(ui.fill("press_fill"))
                    .lift(LIFT),
            );
            if let Some(h) = halo {
                let inset = (cell - halo_size) * 0.5;
                ui.add(
                    target,
                    Div::new()
                        .abs(Some(inset), Some(inset), None, None)
                        .size(halo_size, halo_size)
                        .radius(halo_size * 0.5)
                        .shadow(h),
                );
            }
            let tint = if rail == Rail::Power && power_armed {
                "battery_low"
            } else if active {
                "rail_icon_active"
            } else {
                "rail_icon"
            };
            ui.icon(target, rail.icon(), icon, Some(tint));
            if active {
                let fill = ui.fill("rail_icon_active");
                ui.add(
                    target,
                    Div::new()
                        .abs(None, Some((cell - MARKER[1]) * 0.5), Some(4.0), None)
                        .size(MARKER[0], MARKER[1])
                        .radius(MARKER[0] * 0.5)
                        .fill(fill),
                );
            }
            self.targets.push((target, rail));
        }
    }

    pub fn hidden(&mut self) {
        self.hand = None;
        self.ui.pointer_leave();
        self.ui.pointer_up();
    }

    pub fn pointer(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind, out: &mut Output) -> Option<Rail> {
        let ui = &mut self.ui;
        let events = match kind {
            PointerKind::Enter | PointerKind::Move => {
                self.hand = Some(hand);
                ui.pointer_move(x, y)
            }
            PointerKind::Leave if self.hand == Some(hand) => {
                self.hand = None;
                ui.pointer_leave()
            }
            PointerKind::Down(Button::Primary) => {
                self.hand = Some(hand);
                let mut events = ui.pointer_move(x, y);
                events.extend(ui.pointer_down());
                events
            }
            PointerKind::Up(Button::Primary) if self.hand.is_none_or(|h| h == hand) => {
                let mut events = if x >= 0.0 { ui.pointer_move(x, y) } else { ui.pointer_leave() };
                events.extend(ui.pointer_up());
                events
            }
            _ => return None,
        };
        let mut clicked = None;
        for event in events {
            match event {
                halcyon_ui::Event::Click(id) => {
                    clicked = self
                        .targets
                        .iter()
                        .find_map(|(target, rail)| (*target == id).then_some(*rail));
                }
                halcyon_ui::Event::HoverChanged(Some(id)) if self.targets.iter().any(|(target, _)| *target == id) => {
                    if settings::hover_haptics() {
                        Dashboard::haptic(out, hand, 0.15, 15);
                    }
                    Dashboard::sound(out, hand, SoundCue::Hover);
                }
                _ => {}
            }
        }
        clicked
    }

    fn sync_tooltip(&mut self, language: Language, power_armed: bool) {
        let want = self.targets.iter().find(|(id, _)| Some(*id) == self.ui.hovered()).copied();
        if self.tip.map(|(rail, _)| rail) == want.map(|(_, rail)| rail) {
            return;
        }
        if let Some((_, id)) = self.tip.take() {
            self.ui.remove(id);
        }
        let Some((target, rail)) = want else { return };
        self.ui.layout();
        let r = self.ui.rect(target);
        let top = (r.y + (r.h - TIP_H) * 0.5).max(0.0);
        let message = if rail == Rail::Power && power_armed { "rail-quit-confirm" } else { rail.message() };
        let root = self.ui.root();
        let place = Div::new().abs(None, Some(top), Some(r.w + TIP_TOP), None);
        let tip = tooltip(&mut self.ui, root, place, &language.text(message));
        self.tip = Some((rail, tip));
    }

    pub fn output(&mut self, frame: &MainFrame, language: Language, power_armed: bool, full: bool, out: &mut Output) {
        self.sync_tooltip(language, power_armed);
        let dl = self
            .ui
            .update()
            .cloned()
            .or_else(|| full.then(|| self.ui.current().cloned()).flatten());
        let Some(size) = dl.as_ref().map(|d| d.size).or(self.sent.map(|(_, size)| size)) else {
            return;
        };
        let size_m = glam::Vec2::from_array(size) * METRES_PER_PX;
        let pose = frame.attach(frame.left() - WINDOW_GAP_M, frame.top() + TOP * METRES_PER_PX, size_m, 1.0, 1.0);
        let placement = Placement::Anchor(pose);
        let set = full || self.sent.is_none_or(|(_, old)| old != size);
        if let Some(mut display) = dl {
            display
                .prims
                .extend(crate::model::hull(self.targets.iter().map(|(id, _)| self.ui.rect(*id))).map(Primitive::InputRegion));
            if set {
                out.panels.push(PanelUpdate::Set {
                    id: PANEL,
                    desc: PanelDesc {
                        width_m: size_m.x,
                        placement,
                        display,
                        interactive: true,
                        accepts: Vec::new(),
                    },
                });
            } else {
                out.panels.push(PanelUpdate::Display { id: PANEL, display });
            }
        }
        if !set && self.sent.is_some_and(|(old, _)| old != pose) {
            out.panels.push(PanelUpdate::Place { id: PANEL, placement });
        }
        self.sent = Some((pose, size));
    }
}
