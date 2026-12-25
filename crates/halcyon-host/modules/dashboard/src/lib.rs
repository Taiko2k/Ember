//! The dashboard module places the system rail to the left, status above the main window,
//! and the window controls and app dock below it.
//!
//! In: the extension's `ItemsChanged` (as the `ListItems` JSON) and `LayoutChanged` signals,
//! the theme TOML, the clock, overlay visibility, and pointer events on the panels in panel px.
//! Out: the dashboard display lists, the window placement (`Output::windows`, from halcyon-layout: flat for 1-2 windows, curved for 3+,
//! popups in front of their parents), `ActivateItem` / `HideAll` commands, and the dock's
//! items as typed objects (so the host's GetContext can name what the laser points at).

pub mod controls;
pub mod drag;
pub mod games;
pub mod files;
pub mod gizmos;
mod hints;
pub mod keyboard;
pub mod media;
pub mod model;
pub mod pages;
mod patchbay;
mod rail;
pub mod press;
pub mod settings;
pub mod status;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use halcyon_layout::{LayoutSettings, crossed_unity};
use halcyon_l10n::FluentArgs;
use halcyon_proto::display::Primitive;
use halcyon_proto::guest::{LOG_INFO, LOG_WARN, Module, log_string};
use halcyon_proto::object::{ObjectKind, ObjectRef, ObjectUpdate};
use halcyon_proto::windows::{WindowInstance, WindowLayout};
use halcyon_proto::{
    Button, Capability, Command, CommandId, CommandKind, CommandResult, Event, Hand, Init, ModuleInfo, Output, PanelDesc, PanelId, PanelUpdate, Placement,
    PointerKind, Pose, SoundCue, StateEnvelope, TextFocus, Topic, Update, abi,
};
use halcyon_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};

use controls::{CtlEvent, SCALE_KEY, Scale, WindowControls};
use model::{Item, ItemState, MainFrame, MenuAction};
use press::LongPress;

pub const DOCK: PanelId = PanelId(1);
const STATE_VERSION: u32 = 4;
/// Dashboard panels are drawn at 1 mm per panel pixel.
pub const METRES_PER_PX: f32 = 0.001;
/// Tooltip size and clearance from the hovered item.
const TIP_H: f32 = 30.0;
const TIP_TOP: f32 = 4.0;
/// The item menu (long press): a glass popover next to the item.
const MENU_H: f32 = 36.0;
const MENU_TOP: f32 = 2.0;
const MENU_PAD: f32 = 4.0;
/// The menu closes when its pointer stays off the dock this long (clicks elsewhere, on windows
/// or in the room, never reach the module).
const MENU_LEAVE_GRACE_NS: u64 = 800_000_000;
/// How far a floating control rises while the laser is on it, px.
pub const LIFT: f32 = 3.0;

/// The one tooltip: a small, thicker piece of the card material. `place` positions it.
pub fn tooltip(ui: &mut Ui, parent: Id, place: Div, text: &str) -> Id {
    let tip = place.h(TIP_H).pad_xy(ui.dim("space.md"), 0.0).center().card(ui.theme(), 1.0).radius(ui.dim("radius.sm"));
    let tip = ui.add(parent, tip);
    ui.label(tip, text, "tooltip");
    tip
}

/// Haptic when the menu opens: lighter than a click.
const MENU_HAPTIC: (f32, u32) = (0.25, 20);

/// Everything that survives a reload (the UI tree is rebuilt from it).
#[derive(Serialize, Deserialize, Default, Clone)]
struct State {
    items: Vec<Item>,
    layout_json: String,
    theme: String,
    visible: bool,
    over_game: bool,
    unix_s: i64,
    utc_offset_s: i32,
    base_logical: Option<[f32; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Item(usize),
    Rail(Rail),
}

/// The system rail (concept2), top to bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rail {
    /// The windows (closes any page).
    Home,
    /// Every window back to the desktop (`HideAll`): a small dock button after All apps, not on the rail (`ALL`).
    HideAll,
    /// All apps: a small button after the dock's icons, not on the rail (`ALL`).
    Apps,
    /// Desktop mirroring: not built yet, so it is left off the rail (`ALL`).
    #[allow(dead_code)]
    Desktop,
    /// The file manager (files.rs).
    Files,
    Audio,
    Monitor,
    Keyboard,
    /// Opens the drawer beside the system rail (gizmos.rs).
    Gizmos,
    Settings,
    /// Quit Halcyon: a second press within a few seconds confirms.
    Power,
}

impl Rail {
    pub const ALL: [Rail; 8] = [Rail::Home, Rail::Files, Rail::Audio, Rail::Monitor, Rail::Gizmos, Rail::Keyboard, Rail::Settings, Rail::Power];
    fn icon(self) -> &'static str {
        match self {
            Rail::Home => "icon:home",
            Rail::HideAll => "icon:hide-all",
            Rail::Apps => "icon:grid",
            Rail::Desktop => "icon:desktop",
            Rail::Files => "file:manager",
            Rail::Audio => "icon:patchbay",
            Rail::Monitor => "icon:activity",
            Rail::Keyboard => "icon:keyboard",
            Rail::Gizmos => "file:gizmos",
            Rail::Settings => "icon:rail-settings",
            Rail::Power => "icon:power",
        }
    }
    fn message(self) -> &'static str {
        match self {
            Rail::Home => "rail-windows",
            Rail::HideAll => "rail-minimize",
            Rail::Apps => "rail-apps",
            Rail::Desktop => "rail-desktop",
            Rail::Files => "rail-files",
            Rail::Audio => "rail-audio",
            Rail::Monitor => "rail-monitor",
            Rail::Keyboard => "rail-keyboard",
            Rail::Gizmos => "rail-gizmos",
            Rail::Settings => "rail-settings",
            Rail::Power => "rail-quit",
        }
    }
    fn id(self) -> &'static str {
        match self {
            Rail::Home => "rail-home",
            Rail::HideAll => "rail-minimize-all",
            Rail::Apps => "rail-apps",
            Rail::Desktop => "rail-desktop",
            Rail::Files => "rail-files",
            Rail::Audio => "rail-audio",
            Rail::Monitor => "rail-monitor",
            Rail::Keyboard => "rail-keyboard",
            Rail::Gizmos => "rail-gizmos",
            Rail::Settings => "rail-settings",
            Rail::Power => "rail-power",
        }
    }
}

/// A second press on Power within this time quits Halcyon.
const POWER_CONFIRM_NS: u64 = 4_000_000_000;
/// Gap between the window controls and the app dock.
const DOCK_GAP_M: f32 = 0.013;
const DOCK_PAD: f32 = 6.0;
const DOCK_POPUP_GUTTER: f32 = 44.0;
/// A dock with few items gets this wide with clear space, so that the item menu fits below any.
const DOCK_MIN_W: f32 = 340.0;

/// The open item menu (FEATURES 3.16).
struct Menu {
    /// The item's id (`win:<id>`): the dock is rebuilt by index, the menu follows the id.
    item: String,
    hand: Hand,
    /// Popover and its buttons, once added to the tree.
    nodes: Option<(Id, Vec<(Id, MenuAction)>)>,
    /// When its pointer left the dock.
    left_at: Option<u64>,
}

pub struct Dashboard {
    st: State,
    ui: Ui,
    rail: rail::SystemRail,
    targets: Vec<(Id, Target)>,
    scale: Scale,
    /// The window controls (grab bar, size slider) and the status row (clock, batteries).
    ctl: WindowControls,
    status: status::Status,
    /// One bar per media player, above the status row.
    media: media::MediaBars,
    /// The main window's frame the panels hang off.
    frame: MainFrame,
    dock_pose: Option<Pose>,
    /// Power was pressed once, at this time: the next press within the window quits.
    power_armed: Option<u64>,
    /// What the rail shows as active (the open page, else Home), to rebuild on change.
    rail_state: (bool, bool, bool, Option<pages::Page>),
    /// The open page in the main area (All apps, Audio routing, ...).
    pages: pages::Pages,
    now_ns: u64,
    tip: Option<(Target, Id)>,
    /// Hand whose pointer is on the dock (the toolkit has one pointer).
    hand: Option<Hand>,
    rebuild: bool,
    /// Re-send everything (after init/restore).
    full: bool,
    windows_dirty: bool,
    last_windows: Option<WindowLayout>,
    last_size: [f32; 2],
    offered: BTreeMap<String, ObjectUpdate>,
    next_cmd: u64,
    /// The controls' bottom edge (y, z) in the anchor's frame: the keyboard hangs below it.
    controls_bottom: Option<(f32, f32)>,
    kb: keyboard::Keyboard,
    /// Running VR games under the launcher's right end (games.rs).
    games: games::SubDock,
    /// The gizmo drawer to the left of the system rail (gizmos.rs).
    gizmos: gizmos::Drawer,
    /// To the left of that (files.rs).
    preview: files::Preview,
    press: LongPress,
    menu: Option<Menu>,
    /// The settings page.
    extra: settings::Panels,
}

fn info() -> ModuleInfo {
    ModuleInfo {
        name: "dashboard".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        state_version: STATE_VERSION,
        subscriptions: vec![Topic::Overlay, Topic::Bridge, Topic::Theme, Topic::Clock, Topic::Frames, Topic::Poses],
        capabilities: vec![Capability::Bridge, Capability::Windows, Capability::Settings, Capability::Other("games".into()), Capability::Other("gizmos".into()), Capability::Other("models".into()), Capability::Other("files".into())],
    }
}

impl Dashboard {
    pub fn new() -> Self {
        Dashboard {
            st: State {
                visible: true,
                ..Default::default()
            },
            ui: Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit),
            rail: rail::SystemRail::new(),
            targets: Vec::new(),
            scale: Scale::default(),
            ctl: WindowControls::new(),
            status: status::Status::new(),
            media: media::MediaBars::default(),
            frame: MainFrame::default(),
            dock_pose: None,
            power_armed: None,
            rail_state: (false, false, false, None),
            pages: pages::Pages::new(),
            now_ns: 0,
            tip: None,
            hand: None,
            rebuild: true,
            full: true,
            windows_dirty: true,
            last_windows: None,
            last_size: [0.0; 2],
            offered: BTreeMap::new(),
            next_cmd: 1,
            controls_bottom: None,
            kb: keyboard::Keyboard::new(),
            games: games::SubDock::new(),
            gizmos: gizmos::Drawer::new(),
            preview: files::Preview::default(),
            press: LongPress::default(),
            menu: None,
            extra: settings::Panels::default(),
        }
    }

    fn apply_theme(&mut self) {
        self.kb.set_theme(&self.st.theme);
        self.games.set_theme(&self.st.theme);
        self.gizmos.set_theme(&self.st.theme);
        self.preview.set_theme(&self.st.theme);
        self.status.set_theme(&self.st.theme);
        self.media.set_theme(&self.st.theme);
        self.ctl.set_theme(&self.st.theme);
        self.pages.set_theme(&self.st.theme);
        self.rail.set_theme(&self.st.theme);
        let r = if self.st.theme.trim().is_empty() {
            Ok(self.ui.set_theme(Theme::default()))
        } else {
            self.ui.reload_theme(&self.st.theme)
        };
        match r {
            Ok(true) => {
                self.targets.clear();
                self.tip = None;
                if let Some(m) = self.menu.as_mut() {
                    m.nodes = None;
                }
                log_string(LOG_INFO, "dashboard: theme changed, rebuilding the dock".into());
                self.rebuild = true;
            }
            Ok(false) => {}
            Err(e) => log_string(LOG_WARN, format!("dashboard: theme rejected, keeping the current one: {e}")),
        }
    }

    // ------------------------------------------------------------ the dashboard controls

    /// Whether a rail entry is lit: the open page, else Home.
    fn rail_active(&self, r: Rail) -> bool {
        let (settings, keyboard, _, page) = self.rail_state;
        match r {
            Rail::Settings => settings,
            Rail::Keyboard => keyboard,
            Rail::Gizmos => self.gizmos.open,
            Rail::Home => !settings && page.is_none(),
            Rail::Apps => page == Some(pages::Page::Apps),
            Rail::Files => page == Some(pages::Page::Files),
            Rail::Audio => page == Some(pages::Page::Audio),
            Rail::Monitor => page == Some(pages::Page::Monitor),
            _ => false,
        }
    }

    fn current_rail_state(&self) -> (bool, bool, bool, Option<pages::Page>) {
        (self.extra.page.is_open(), self.kb.is_open(), self.power_armed.is_some(), self.pages.current())
    }

    /// The left system rail and the compact app dock under the window controls.
    fn build(&mut self) {
        self.rail_state = self.current_rail_state();
        self.rail.build(Rail::ALL.map(|rail| self.rail_active(rail)), self.power_armed.is_some());
        let ui = &mut self.ui;
        ui.clear();
        self.targets.clear();
        self.tip = None;
        if let Some(m) = &mut self.menu {
            m.nodes = None;
        }
        if self.press.holding() {
            self.press.unfire();
        }
        let disc = ui.dim("app_dock.disc");
        let icon = ui.dim("app_dock.icon");
        let gap = ui.dim("app_dock.gap");
        let dot = ui.dim("app_dock.dot");
        // The All apps button: a smaller disc floating after the last icon.
        let small = (disc * 0.78).round();
        let small_icon = (icon * 0.9).round();
        let apps_lead = 7.0;
        let icons_width = (self.st.items.len() as f32 * (disc + gap) - gap).max(0.0) + (gap + small) * 2.0 + apps_lead;
        let side_pad = ((DOCK_MIN_W - icons_width) * 0.5).max(DOCK_PAD);
        let row = ui.add(ui.root(), Div::new().row().items(Align::CENTER)
            .gap(gap).pad_ltrb(side_pad, DOCK_PAD, side_pad, DOCK_POPUP_GUTTER));
        let mut glass = ui.theme().glass("dock_disc", if self.st.over_game { 1.0 } else { 0.0 });
        glass.radii = halcyon_proto::display::Radii::all(disc * 0.5);
        glass.bevel_px = disc * 0.5;
        for (i, item) in self.st.items.iter().enumerate() {
            let state = item.state();
            let active = state != ItemState::Idle;
            let cell = Div::new().size(disc, disc).interactive();
            let cell = if active {
                cell.glass(glass.clone()).hover(ui.fill("dock_hover")).press(ui.fill("dock_press"))
            } else {
                cell
            };
            let c = ui.add(row, cell);
            let y = (disc - icon) * 0.5 - if active { 3.0 } else { 0.0 };
            let plate = ui.add(c, Div::new().size(icon, icon).abs(Some((disc - icon) * 0.5), Some(y), None, None).center());
            if let Some(image) = item.image() {
                ui.icon(plate, &image, icon, None);
            } else {
                ui.label(plate, &item.initial(), "dock_initial");
            }
            if active {
                let colour = if state == ItemState::Shown { "accent" } else { "running" };
                ui.add(c, Div::new().abs(Some((disc - dot) * 0.5), Some(disc - dot - 5.0), None, None)
                    .size(dot, dot).radius(dot * 0.5).fill(ui.fill(colour))
                    .shadow(halcyon_proto::display::Shadow { offset: [0.0, 0.0], blur: 3.0, spread: 0.0, color: ui.color(colour).with_alpha(0.55) }));
            }
            self.targets.push((c, Target::Item(i)));
        }
        let apps_open = self.rail_state.3 == Some(pages::Page::Apps);
        let apps = ui.add(row, Div::new().size(small, small).center().radius(small * 0.5)
            .margin_ltrb(apps_lead, 0.0, 0.0, 0.0)
            .hover(ui.fill("hover_fill")).press(ui.fill("press_fill")).interactive());
        ui.icon(apps, Rail::Apps.icon(), small_icon, Some(if apps_open { "accent" } else { "text_variant" }));
        self.targets.push((apps, Target::Rail(Rail::Apps)));
        let hide = ui.add(row, Div::new().size(small, small).center().radius(small * 0.5)
            .hover(ui.fill("hover_fill")).press(ui.fill("press_fill")).interactive());
        ui.icon(hide, Rail::HideAll.icon(), small_icon, Some("text_variant"));
        self.targets.push((hide, Target::Rail(Rail::HideAll)));
        self.rebuild = false;
    }

    fn target_of(&self, id: Option<Id>) -> Option<Target> {
        let id = id?;
        self.targets.iter().find(|(i, _)| *i == id).map(|(_, t)| *t)
    }

    fn tooltip_text(&self, t: Target) -> Option<String> {
        match t {
            Target::Item(i) => self.st.items.get(i).map(Item::tooltip),
            Target::Rail(r) => Some(self.extra.page.values.ui_language.text(r.message()).into_owned()),
        }
    }

    /// The tooltip sits beneath its disc and stays inside the panel edges.
    fn sync_tooltip(&mut self) {
        self.ui.layout();
        let want = self
            .target_of(self.ui.hovered())
            .filter(|t| self.menu.is_none() && self.tooltip_text(*t).is_some());
        if self.tip.map(|(t, _)| t) == want {
            return;
        }
        if let Some((_, id)) = self.tip.take() {
            self.ui.remove(id);
        }
        let Some(t) = want else { return };
        let Some(cell) = self.targets.iter().find(|(_, x)| *x == t).map(|(i, _)| *i) else {
            return;
        };
        let text = halcyon_ui::shorten(&self.tooltip_text(t).unwrap_or_default(), 24);
        let r = self.ui.rect(cell);
        let add = |ui: &mut Ui, left: f32| {
            let place = Div::new().abs(Some(left), Some(r.bottom() + TIP_TOP), None, None);
            tooltip(ui, ui.root(), place, &text)
        };
        let probe = add(&mut self.ui, 0.0);
        self.ui.layout();
        let width = self.ui.rect(probe).w.min(self.ui.rect(self.ui.root()).w);
        self.ui.remove(probe);
        let left = (r.x + (r.w - width) * 0.5).clamp(0.0, (self.ui.rect(self.ui.root()).w - width).max(0.0));
        let id = add(&mut self.ui, left);
        self.tip = Some((t, id));
    }

    fn item_index(&self, id: &str) -> Option<usize> {
        self.st.items.iter().position(|it| it.id == id)
    }

    fn menu_actions(&self, i: usize) -> Vec<MenuAction> {
        let layout = model::parse_layout(&self.st.layout_json).ok();
        self.st.items.get(i).map(|it| model::menu_actions(it, layout.as_ref())).unwrap_or_default()
    }

    /// The dock item under the pointer, by id.
    fn hovered_item(&self) -> Option<String> {
        match self.target_of(self.ui.hovered()) {
            Some(Target::Item(i)) => self.st.items.get(i).map(|it| it.id.clone()),
            _ => None,
        }
    }

    fn close_menu(&mut self) {
        if let Some(Menu { nodes: Some((popover, _)), .. }) = self.menu.take() {
            self.ui.remove(popover);
        }
    }

    /// What the button `id` of the open menu does, if it is one.
    fn menu_action(&self, id: Option<Id>) -> Option<MenuAction> {
        let (_, buttons) = self.menu.as_ref()?.nodes.as_ref()?;
        buttons.iter().find(|(b, _)| Some(*b) == id).map(|(_, a)| *a)
    }

    /// The long press fired on `item`: open its menu if it has something to offer.
    fn open_menu(&mut self, item: String, hand: Hand, out: &mut Output) {
        let Some(i) = self.item_index(&item) else {
            self.press.unfire();
            return;
        };
        if self.menu_actions(i).is_empty() {
            // Nothing to show: the release clicks as usual.
            self.press.unfire();
            return;
        }
        self.close_menu();
        log_string(LOG_INFO, format!("dashboard: menu for {item}"));
        self.menu = Some(Menu { item, hand, nodes: None, left_at: None });
        Self::haptic(out, hand, MENU_HAPTIC.0, MENU_HAPTIC.1);
        Self::sound(out, hand, SoundCue::Click);
    }

    /// Adds the open menu to the tree (after it opened or after a rebuild), centred below its
    /// item and kept inside the panel; drops it when its item has nothing to offer any more.
    fn sync_menu(&mut self) {
        let Some(m) = &self.menu else { return };
        if m.nodes.is_some() {
            return;
        }
        let found = self.item_index(&m.item).and_then(|i| {
            let cell = self.targets.iter().find(|(_, t)| *t == Target::Item(i)).map(|(id, _)| *id)?;
            Some((cell, self.menu_actions(i)))
        });
        let Some((cell, actions)) = found.filter(|(_, a)| !a.is_empty()) else {
            self.menu = None;
            return;
        };
        self.ui.layout();
        let r = self.ui.rect(cell);
        let language = self.extra.page.values.ui_language;
        let add = |ui: &mut Ui, left: f32| {
            let popover = ui.add(
                ui.root(),
                Div::new()
                    .abs(Some(left), Some(r.bottom() + MENU_TOP), None, None)
                    .h(MENU_H)
                    .pad(MENU_PAD)
                    .row()
                    .items(Align::CENTER)
                    .card(ui.theme(), 1.0)
                    .radius(ui.dim("radius.md")),
            );
            let inner = ui.dim("radius.sm");
            let buttons = actions.iter().map(|action| {
                let button = ui.button(
                    popover,
                    Div::new()
                        .h(MENU_H - 2.0 * MENU_PAD)
                        .pad_xy(ui.dim("space.md"), 0.0)
                        .center()
                        .radius(inner)
                        .hover(ui.fill("hover_fill_strong"))
                        .press(ui.fill("press_fill")),
                );
                ui.label(button, &language.text(action.message()), "label_selected");
                (button, *action)
            });
            let buttons = buttons.collect::<Vec<_>>();
            (popover, buttons)
        };
        // Measure, then centre under the icon while keeping the menu inside the panel.
        let (probe, _) = add(&mut self.ui, 0.0);
        self.ui.layout();
        let w = self.ui.rect(probe).w;
        self.ui.remove(probe);
        let left = (r.x + (r.w - w) * 0.5).clamp(0.0, (self.ui.rect(self.ui.root()).w - w).max(0.0));
        let nodes = add(&mut self.ui, left);
        if let Some(m) = &mut self.menu {
            m.nodes = Some(nodes);
        }
        // The pointer may already be on the new button.
        self.ui.layout();
    }

    fn command(&mut self, method: &str, args_json: String) -> Command {
        let id = CommandId(self.next_cmd);
        self.next_cmd += 1;
        log_string(LOG_INFO, format!("dashboard: {method}({args_json})"));
        Command {
            id,
            kind: CommandKind::Bridge {
                method: method.into(),
                args_json,
            },
        }
    }

    fn clicked(&mut self, t: Target, out: &mut Output) {
        if t != Target::Rail(Rail::Power) && self.power_armed.take().is_some() {
            self.rebuild = true;
        }
        match t {
            Target::Item(i) => {
                if let Some(it) = self.st.items.get(i).cloned() {
                    // Behind another page its window can't be seen: the click shows it, never hides it.
                    let covered = self.extra.page.is_open() || self.pages.current().is_some();
                    self.extra.page.close();
                    self.pages.close();
                    let (m, a) = if covered && it.kind == "window" && it.shown { model::focus(&it) } else { model::activate(&it) };
                    let c = self.command(m, a);
                    out.commands.push(c);
                }
            }
            Target::Rail(r) => self.rail_clicked(r, out),
        }
    }

    fn rail_clicked(&mut self, r: Rail, out: &mut Output) {
        log_string(LOG_INFO, format!("dashboard: rail {}", r.id()));
        match r {
            Rail::Home => {
                if self.extra.page.is_open() {
                    self.extra.page.toggle();
                }
                self.pages.close();
            }
            Rail::HideAll => {
                let c = self.command("HideAll", "[]".into());
                out.commands.push(c);
            }
            Rail::Keyboard => self.kb.toggle(out),
            Rail::Gizmos => {
                self.gizmos.toggle();
                self.build();
            }
            Rail::Settings => {
                self.pages.close();
                self.extra.page.toggle();
            }
            Rail::Power => {
                if self.power_armed.is_some_and(|t| self.now_ns.saturating_sub(t) < POWER_CONFIRM_NS) {
                    self.power_armed = None;
                    let id = CommandId(self.next_cmd);
                    self.next_cmd += 1;
                    out.commands.push(Command { id, kind: CommandKind::Host { name: "system.quit".into(), args_json: "{}".into() } });
                } else {
                    self.power_armed = Some(self.now_ns);
                }
                self.tip = None;
            }
            Rail::Apps | Rail::Files | Rail::Audio | Rail::Monitor => {
                if self.extra.page.is_open() {
                    self.extra.page.toggle();
                }
                self.pages.toggle(match r {
                    Rail::Apps => pages::Page::Apps,
                    Rail::Files => pages::Page::Files,
                    Rail::Audio => pages::Page::Audio,
                    Rail::Monitor => pages::Page::Monitor,
                    _ => unreachable!("only page buttons reach this arm"),
                });
            }
            Rail::Desktop => {
                let language = self.extra.page.values.ui_language;
                let mut args = FluentArgs::new();
                args.set("feature", language.text(r.message()));
                out.commands.push(Command {
                    id: CommandId(0),
                    kind: CommandKind::Notify { text: language.message("rail-unavailable", Some(&args)).into_owned() },
                });
            }
        }
        self.rebuild = true;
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

    fn pointer(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind, out: &mut Output) {
        let mut events = Vec::new();
        // False while releasing a press that opened or dismissed the item menu.
        let mut click = true;
        match kind {
            PointerKind::Enter | PointerKind::Move => {
                self.hand = Some(hand);
                events = self.ui.pointer_move(x, y);
                let item = self.hovered_item();
                self.press.hover(item.as_deref());
                if let Some(m) = self.menu.as_mut().filter(|m| m.hand == hand) {
                    m.left_at = None;
                }
            }
            PointerKind::Leave => {
                if self.hand.is_none_or(|h| h == hand) {
                    self.hand = None;
                    events = self.ui.pointer_leave();
                    self.press.hover(None);
                    let now = self.now_ns;
                    if let Some(m) = self.menu.as_mut().filter(|m| m.hand == hand) {
                        m.left_at = Some(now);
                    }
                }
            }
            PointerKind::Down(Button::Primary) => {
                self.hand = Some(hand);
                events = self.ui.pointer_move(x, y);
                if self.menu.is_some() && self.menu_action(self.ui.hovered()).is_none() {
                    // A press elsewhere only dismisses the menu.
                    self.close_menu();
                    self.press.swallow(hand);
                } else {
                    events.extend(self.ui.pointer_down());
                    if let Some(m) = self.menu.as_mut() {
                        m.hand = hand;
                        m.left_at = None;
                    }
                    let item = if self.menu.is_some() { None } else { self.hovered_item() };
                    self.press.press(hand, item, self.now_ns);
                }
            }
            PointerKind::Up(Button::Primary) => {
                if self.hand.is_none_or(|h| h == hand) {
                    click = self.press.release(hand);
                    if x >= 0.0 {
                        events = self.ui.pointer_move(x, y);
                    } else {
                        events = self.ui.pointer_leave();
                    }
                    events.extend(self.ui.pointer_up());
                }
            }
            PointerKind::Scroll { dy, .. } => {
                self.ui.scroll(dy);
            }
            _ => {}
        }
        for event in events {
            match event {
                halcyon_ui::Event::Click(_) if !click => {}
                halcyon_ui::Event::Click(id) if self.menu_action(Some(id)).is_some() => {
                    let action = self.menu_action(Some(id));
                    let item = self.menu.as_ref().and_then(|m| self.item_index(&m.item));
                    self.close_menu();
                    if let Some((action, it)) = action.zip(item.and_then(|i| self.st.items.get(i))) {
                        let (m, a) = action.command(it);
                        let c = self.command(m, a);
                        out.commands.push(c);
                    }
                }
                halcyon_ui::Event::HoverChanged(Some(id)) if self.menu_action(Some(id)).is_some() => {
                    if settings::hover_haptics() {
                        Self::haptic(out, hand, 0.15, 15);
                    }
                    Self::sound(out, hand, SoundCue::Hover);
                }
                halcyon_ui::Event::Click(id) => {
                    if let Some(t) = self.target_of(Some(id)) {
                        self.clicked(t, out);
                    }
                }
                halcyon_ui::Event::HoverChanged(id) if self.target_of(id).is_some() => {
                    if settings::hover_haptics() {
                        Self::haptic(out, hand, 0.15, 15);
                    }
                    Self::sound(out, hand, SoundCue::Hover);
                }
                _ => {}
            }
        }
    }

    fn scale_changed(&mut self) {
        self.windows_dirty = true;
        self.ctl.set_scale(&self.scale);
    }

    /// Pointer events on the window controls.
    fn controls_pointer(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind, out: &mut Output) {
        for e in self.ctl.pointer(hand, x, y, kind) {
            match e {
                CtlEvent::Scale(v) => {
                    let previous = self.scale.value;
                    if self.scale.drag(v) {
                        self.scale_changed();
                        if crossed_unity(previous, self.scale.value) {
                            Self::haptic(out, hand, 0.35, 25);
                            Self::sound(out, hand, SoundCue::Tick);
                        }
                    }
                }
                CtlEvent::ScaleReleased => self.scale.release(self.now_ns),
                CtlEvent::Grab(h) => self.anchor_call("anchor.grab", h, out),
                CtlEvent::Release(h) => self.anchor_call("anchor.release", h, out),
                CtlEvent::Hover(h) => {
                    if settings::hover_haptics() {
                        Self::haptic(out, h, 0.15, 15);
                    }
                    Self::sound(out, h, SoundCue::Hover);
                }
            }
        }
    }

    fn anchor_call(&mut self, name: &str, hand: Hand, out: &mut Output) {
        let side = if hand == Hand::Left { "left" } else { "right" };
        out.commands.push(Command {
            id: CommandId(0),
            kind: CommandKind::Host { name: name.into(), args_json: format!("{{\"hand\":\"{side}\"}}") },
        });
    }

    /// Reserve space below the controls and app dock for the keyboard and games row.
    fn launcher(&mut self) -> Option<keyboard::Launcher> {
        let (mut bottom, z) = self.controls_bottom?;
        if !self.st.items.is_empty() {
            bottom -= DOCK_GAP_M + self.last_size[1] * METRES_PER_PX;
        }
        let frame = self.frame;
        let left = frame.point(frame.left(), 0.0);
        Some(keyboard::Launcher { left: left.x, center_x: frame.point(0.0, 0.0).x, bottom, z })
    }

    /// Align the first dock slot with the main window, excluding the variable tooltip gutter.
    fn dock_pose(&self, size_px: [f32; 2], bottom: f32) -> Pose {
        let frame = self.frame;
        let m = glam::Vec2::from_array(size_px) * METRES_PER_PX;
        let inset = self.ui.rect(self.targets[0].0).x * METRES_PER_PX;
        frame.attach(frame.left() - inset, bottom - frame.point(0.0, 0.0).y - DOCK_GAP_M, m, -1.0, 1.0)
    }

    fn output_dock(&mut self, bottom: f32, out: &mut Output) {
        if self.st.items.is_empty() {
            if self.dock_pose.take().is_some() {
                out.panels.push(PanelUpdate::Remove { id: DOCK });
            }
            self.last_size = [0.0; 2];
            return;
        }
        self.sync_menu();
        self.sync_tooltip();
        let display = self.ui.update().cloned()
            .or_else(|| self.dock_pose.is_none().then(|| self.ui.current().cloned()).flatten());
        let size = display.as_ref().map_or(self.last_size, |dl| dl.size);
        let pose = self.dock_pose(size, bottom);
        let placement = Placement::Anchor(pose);
        let set = self.full || self.dock_pose.is_none() || size != self.last_size;
        if let Some(mut display) = display {
            display.prims.extend(crate::model::hull(self.targets.iter().map(|(id, _)| self.ui.rect(*id))).map(Primitive::InputRegion));
            if let Some((popover, _)) = self.menu.as_ref().and_then(|menu| menu.nodes.as_ref()) {
                display.prims.push(Primitive::InputRegion(self.ui.rect(*popover)));
            }
            if set {
                out.panels.push(PanelUpdate::Set {
                    id: DOCK,
                    desc: PanelDesc { width_m: size[0] * METRES_PER_PX, placement, display, interactive: true, accepts: Vec::new() },
                });
            } else {
                out.panels.push(PanelUpdate::Display { id: DOCK, display });
            }
        }
        if !set && self.dock_pose != Some(pose) {
            out.panels.push(PanelUpdate::Place { id: DOCK, placement });
        }
        self.dock_pose = Some(pose);
        self.last_size = size;
    }

    // ------------------------------------------------------------ windows

    fn windows(&mut self) -> Option<WindowLayout> {
        if !self.windows_dirty && !self.full {
            return None;
        }
        self.windows_dirty = false;
        if self.st.layout_json.is_empty() {
            return None;
        }
        let layout = match model::parse_layout(&self.st.layout_json) {
            Ok(l) => l,
            Err(e) => {
                log_string(LOG_WARN, format!("dashboard: {e}"));
                return None;
            }
        };
        self.extra.page.set_ui_scales(&layout.ui_scales, layout.scale());
        if !layout.open {
            self.st.base_logical = None;
        } else if self.st.base_logical.is_none() || layout.base_logical.is_some() {
            self.st.base_logical = model::base_logical(&layout);
        }
        let mut settings = LayoutSettings {
            window_scale: self.scale.value,
            ..LayoutSettings::default()
        };
        if let Some([w, h]) = self.st.base_logical {
            settings.base_logical = glam::Vec2::new(w, h);
        }
        let wl = model::window_layout(&layout, &settings, halcyon_layout::spec::ANCHOR_DISTANCE_DEFAULT, self.st.visible);
        const MIN_CHROME_FRACTION: f32 = 0.8;
        let mut size = settings.main_slot_size(layout.gap());
        if let Some(primary) = halcyon_layout::predict::main_window(&layout)
            && let Some(tile) = wl.panels.iter().find(|p| {
                p.window == primary && p.instance == WindowInstance::Tile && p.popup_of.is_none()
            })
        {
            size = (size * MIN_CHROME_FRACTION).max(glam::Vec2::from_array(tile.size_m));
        } else {
            // No main window: follow the default rectangle at the slider's scale, as a window would.
            let scaled = size * settings.window_scale.clamp(halcyon_layout::spec::WINDOW_SCALE_MIN, halcyon_layout::spec::WINDOW_SCALE_MAX);
            size = (size * MIN_CHROME_FRACTION).max(scaled);
        }
        self.frame = MainFrame { size };
        if !self.full && self.last_windows.as_ref() == Some(&wl) {
            return None;
        }
        if self
            .last_windows
            .as_ref()
            .is_none_or(|l| l.panels.len() != wl.panels.len() || l.curved != wl.curved)
        {
            log_string(
                LOG_INFO,
                format!("dashboard: {} window panel(s), {}", wl.panels.len(), if wl.curved { "curved" } else { "flat" }),
            );
        }
        self.last_windows = Some(wl.clone());
        Some(wl)
    }

    /// The dock's items as typed objects with their rects (GetContext, drag and drop later).
    fn objects(&mut self) -> Vec<ObjectUpdate> {
        let mut now: BTreeMap<String, ObjectUpdate> = BTreeMap::new();
        for (panel, r, t) in self.targets.iter().map(|(id, t)| (DOCK, self.ui.rect(*id), *t))
            .chain(self.rail.targets.iter().map(|(id, rail)| (rail::PANEL, self.rail.ui.rect(*id), Target::Rail(*rail)))) {
            let object = match t {
                Target::Item(i) => {
                    let Some(it) = self.st.items.get(i) else { continue };
                    let kind = if it.kind == "window" {
                        ObjectKind::Window
                    } else {
                        ObjectKind::Other("app".into())
                    };
                    let state = match it.state() {
                        ItemState::Shown => "shown",
                        ItemState::Running => "running",
                        ItemState::Idle => "idle",
                    };
                    ObjectRef {
                        kind,
                        id: it.id.clone(),
                        label: format!("apps / {} ({state})", it.tooltip()),
                    }
                }
                Target::Rail(r) => ObjectRef {
                    kind: ObjectKind::Other("control".into()),
                    id: r.id().into(),
                    label: format!("rail / {}", self.extra.page.values.ui_language.text(r.message())),
                },
            };
            now.insert(
                object.id.clone(),
                ObjectUpdate::OfferOnPanel {
                    panel,
                    rect: [r.x, r.y, r.w, r.h],
                    object,
                },
            );
        }
        let mut out: Vec<ObjectUpdate> = Vec::new();
        for (k, old) in &self.offered {
            if !now.contains_key(k) {
                if let ObjectUpdate::OfferOnPanel { object, .. } = old {
                    out.push(ObjectUpdate::Withdraw { object: object.clone() });
                }
            }
        }
        for (k, u) in &now {
            if self.full || self.offered.get(k) != Some(u) {
                out.push(u.clone());
            }
        }
        self.offered = now;
        out
    }
}

impl Default for Dashboard {
    fn default() -> Self {
        Self::new()
    }
}

impl Module for Dashboard {
    fn init(init: &Init) -> (Self, ModuleInfo) {
        log_string(LOG_INFO, format!("dashboard: init as {:?} ({})", init.module, init.name));
        (Dashboard::new(), info())
    }

    fn update(&mut self, u: &Update) -> Option<Output> {
        self.now_ns = u.time_ns;
        self.ui.advance_motion(u.dt_ms);
        self.rail.ui.advance_motion(u.dt_ms);
        self.ctl.ui.advance_motion(u.dt_ms);
        self.media.advance_motion(u.dt_ms);
        self.kb.advance_motion(u.dt_ms);
        self.games.advance_motion(u.dt_ms);
        self.gizmos.advance_motion(u.dt_ms);
        self.pages.advance_motion(u.dt_ms);
        self.extra.page.advance_motion(u.dt_ms);
        let mut out = Output::default();
        for ev in &u.events {
            let previous_language = self.extra.page.values.ui_language;
            self.extra.event(ev, &mut out);
            let language = self.extra.page.values.ui_language;
            if previous_language != language {
                self.status.set_language(language);
                self.pages.set_language(language);
                self.rebuild = true;
            }
            match ev {
                Event::Theme(t) => {
                    if *t != self.st.theme || self.full {
                        self.st.theme = t.clone();
                        self.apply_theme();
                    }
                }
                Event::BusSignal { name, body } if name == "ItemsChanged" => match model::parse_items(body) {
                    Ok(items) => {
                        if items != self.st.items {
                            self.st.items = items;
                            self.rebuild = true;
                        }
                    }
                    Err(e) => log_string(LOG_WARN, format!("dashboard: {e}")),
                },
                Event::BusSignal { name, body } if name == "LayoutChanged" => {
                    if *body != self.st.layout_json {
                        self.st.layout_json = body.clone();
                        self.windows_dirty = true;
                    }
                }
                Event::BusSignal { name, body } if name == "Keymap" => self.kb.set_keymap(body),
                Event::BusSignal { name, body } if name == games::SIGNAL => {
                    if let Err(e) = self.games.set_games(body) {
                        log_string(LOG_WARN, format!("dashboard: {e}"));
                    }
                }
                Event::BusSignal { name, body } if name == gizmos::SIGNAL => {
                    if let Err(e) = self.gizmos.set_gizmos(body) {
                        log_string(LOG_WARN, format!("dashboard: {e}"));
                    }
                }
                Event::BusSignal { name, body } if name == files::SIGNAL => {
                    if let Err(e) = self.pages.files.set_list(body) {
                        log_string(LOG_WARN, format!("dashboard: {e}"));
                    }
                }
                Event::BusSignal { name, .. } if name == files::OPEN_SIGNAL => {
                    if self.extra.page.is_open() {
                        self.extra.page.toggle();
                    }
                    self.pages.open(pages::Page::Files);
                    self.rebuild = true;
                }
                Event::BusSignal { name, body } if name == files::PREVIEW_SIGNAL => {
                    if let Err(e) = self.preview.set_file(body) {
                        log_string(LOG_WARN, format!("dashboard: {e}"));
                    }
                }
                Event::BusSignal { name, body } if name == media::SIGNAL => {
                    if let Err(e) = self.media.set_players(body, u.time_ns) {
                        log_string(LOG_WARN, format!("dashboard: {e}"));
                    }
                }
                Event::BusSignal { name, body } if name == TextFocus::SIGNAL => self.kb.text_focus(body),
                Event::BusSignal { name, body } if name == SCALE_KEY => {
                    if self.scale.load(body) {
                        self.scale_changed();
                    }
                }
                Event::OverlayVisible(v) => {
                    if *v != self.st.visible {
                        self.st.visible = *v;
                        self.windows_dirty = true;
                        if !v {
                            self.close_menu();
                            self.press.reset();
                            self.kb.release_all(&mut out);
                            self.games.hidden();
                            self.gizmos.hidden();
                            self.media.hidden();
                            self.pages.close();
                            self.ui.pointer_leave();
                            self.rail.hidden();
                            self.ui.pointer_up();
                            self.hand = None;
                            if let Some(h) = self.ctl.cancel() {
                                self.anchor_call("anchor.release", h, &mut out);
                            }
                            if self.ctl.release_slider() {
                                self.scale.release(self.now_ns);
                            }
                            self.ctl.pointer(Hand::Left, -1.0, -1.0, PointerKind::Leave);
                        }
                    }
                }
                Event::OverGame(g) => {
                    if *g != self.st.over_game {
                        self.st.over_game = *g;
                        self.kb.set_over_game(*g);
                        self.games.set_over_game(*g);
                        self.gizmos.set_over_game(*g);
                        self.pages.set_over_game(*g);
                        self.extra.page.set_over_game(*g);
                        self.rebuild = true;
                    }
                }
                Event::Clock { unix_s, utc_offset_s } => {
                    self.st.unix_s = *unix_s;
                    self.st.utc_offset_s = *utc_offset_s;
                    self.status.set_time(*unix_s, *utc_offset_s);
                }
                Event::Pointer { panel: DOCK, hand, x, y, kind } => self.pointer(*hand, *x, *y, *kind, &mut out),
                Event::Pointer { panel: rail::PANEL, hand, x, y, kind } => {
                    if let Some(rail) = self.rail.pointer(*hand, *x, *y, *kind, &mut out) {
                        self.close_menu();
                        self.clicked(Target::Rail(rail), &mut out);
                    }
                }
                Event::Pointer { panel: gizmos::PANEL, hand, x, y, kind } => self.gizmos.pointer(*hand, *x, *y, *kind, &mut out),
                Event::Pointer { panel: games::PANEL, hand, x, y, kind } => self.games.pointer(*hand, *x, *y, *kind, u.time_ns, &mut out),
                Event::Pointer { panel, hand, x, y, kind } if media::PANELS.contains(panel) => {
                    self.media.pointer(*panel, *hand, *x, *y, *kind, u.time_ns, &mut out)
                }
                Event::Pointer { panel: controls::PANEL, hand, x, y, kind } => self.controls_pointer(*hand, *x, *y, *kind, &mut out),
                Event::Pointer { panel: pages::PANEL | patchbay::PANEL | files::PANEL, hand, x, y, kind } => {
                    let mut next = self.next_cmd;
                    let actions = self.pages.pointer(*hand, *x, *y, *kind, &mut next, &mut out);
                    self.next_cmd = next;
                    for a in actions {
                        match a {
                            pages::Action::Launch(id) => {
                                let c = self.command("ActivateItem", serde_json::json!([format!("app:{id}")]).to_string());
                                out.commands.push(c);
                            }
                            pages::Action::Search => self.kb.open_for_search(),
                            pages::Action::Hover(h) => {
                                if settings::hover_haptics() {
                                    Self::haptic(&mut out, h, 0.12, 8);
                                }
                                Self::sound(&mut out, h, SoundCue::Hover);
                            }
                        }
                    }
                }
                Event::Pointer { panel: keyboard::KEYBOARD, hand, x, y, kind } => {
                    self.kb.pointer_keys(*hand, (*x, *y), *kind, u.poses.as_ref(), u.time_ns, &mut out)
                }
                Event::CommandResult { id, result } => match result {
                    CommandResult::Ok(body) => {
                        if !self.status.result(*id, Some(body)) {
                            self.pages.result(*id, Some(body));
                        }
                    }
                    CommandResult::Err(e) => {
                        if !self.status.result(*id, None) && !self.pages.result(*id, None) {
                            log_string(LOG_WARN, format!("dashboard: command {} failed: {e}", id.0));
                        }
                    }
                    CommandResult::Denied(c) => log_string(LOG_WARN, format!("dashboard: command {} denied: no {c:?} capability", id.0)),
                },
                _ => {}
            }
        }
        // While All apps is open the VR keyboard types into its search field.
        self.kb.set_capture(self.pages.current() == Some(pages::Page::Apps), &mut out);
        for typed in self.kb.take_typed() {
            if let Some(pages::Action::Launch(id)) = self.pages.typed(typed) {
                let c = self.command("ActivateItem", serde_json::json!([format!("app:{id}")]).to_string());
                out.commands.push(c);
            }
        }
        if let Some((item, hand)) = self.press.due(self.now_ns) {
            self.open_menu(item, hand, &mut out);
        }
        if self.menu.as_ref().and_then(|m| m.left_at).is_some_and(|t| self.now_ns.saturating_sub(t) >= MENU_LEAVE_GRACE_NS) {
            self.close_menu();
        }
        if self.power_armed.is_some_and(|t| self.now_ns.saturating_sub(t) >= POWER_CONFIRM_NS) {
            self.power_armed = None;
            self.rebuild = true;
        }
        if self.current_rail_state() != self.rail_state {
            self.rebuild = true;
        }
        while self.status.poll(self.now_ns, CommandId(self.next_cmd), &mut out) {
            self.next_cmd += 1;
        }
        let mut next = self.next_cmd;
        self.pages.poll(self.now_ns, &mut next, &mut out);
        self.next_cmd = next;
        if !self.ctl.dragging() && self.scale.save_due(self.now_ns) {
            let id = CommandId(self.next_cmd);
            self.next_cmd += 1;
            out.commands.push(Command {
                id,
                kind: CommandKind::SetSetting {
                    key: SCALE_KEY.into(),
                    value_json: self.scale.value.to_string(),
                },
            });
        }
        let rebuilt = self.full || self.rebuild;
        if rebuilt {
            self.build();
        }
        // Windows first: the panels below hang off the main window.
        out.windows = self.windows();
        let frame = self.frame;
        self.status.output(&frame, true, &mut out);
        self.media.output(&frame, self.st.visible, u.time_ns, &mut out);
        let patchbay_open = self.pages.current() == Some(pages::Page::Audio);
        if patchbay_open {
            if let Some(hand) = self.ctl.cancel() {
                self.anchor_call("anchor.release", hand, &mut out);
            }
            if self.ctl.release_slider() {
                self.scale.release(self.now_ns);
            }
        }
        self.controls_bottom = self.ctl.output(&frame, &self.scale, !patchbay_open, &mut out)
            .or_else(|| patchbay_open.then(|| self.ctl.bottom(&frame)));
        self.rail.output(&frame, self.extra.page.values.ui_language, self.power_armed.is_some(), self.full, &mut out);
        if let Some((bottom, _)) = self.controls_bottom {
            self.output_dock(bottom, &mut out);
        }
        self.kb.auto_close(u.time_ns, &mut out);
        self.kb.follow(u.poses.as_ref(), u.time_ns);
        let launcher = self.launcher();
        self.kb.output(launcher, &mut out);
        self.games.output(launcher, u.time_ns, &mut out);
        let beside_rail = rail::drawer_anchor(&frame, self.rail.ui.theme());
        self.gizmos.output(beside_rail, &mut out);
        self.preview.output(&frame, &mut out);
        self.extra.page.output(&frame, &mut out);
        self.pages.output(&self.frame, &mut out);
        if rebuilt {
            let objects = self.objects();
            out.objects.extend(objects);
        }
        // Older hosts with the same ABI version reject the whole output if it contains Sound.
        if !self.extra.page.values.ui_sound_commands {
            out.commands.retain(|command| !matches!(command.kind, CommandKind::Sound { .. }));
        }
        if self.full {
            out.commands.extend(hints::commands());
        }
        self.full = false;
        (!out.is_empty()).then_some(out)
    }

    fn save(&self) -> StateEnvelope {
        let mut scale = self.scale.clone();
        if self.ctl.dragging() {
            scale.release(self.now_ns);
        }
        StateEnvelope {
            version: STATE_VERSION,
            body: halcyon_proto::encode(&(&self.st, scale, &self.kb.saved)).unwrap_or_default(),
        }
    }

    fn restore(&mut self, s: StateEnvelope) -> Result<(), i32> {
        match s.version {
            1 => {
                self.st = halcyon_proto::decode(&s.body).map_err(|_| abi::RESTORE_BAD_BYTES)?;
                self.scale = Scale::default();
            }
            2 => (self.st, self.scale) = halcyon_proto::decode(&s.body).map_err(|_| abi::RESTORE_BAD_BYTES)?,
            3 => {
                let mut kb = keyboard::Saved::default();
                (self.st, self.scale, (kb.open, kb.keymap_json)) = halcyon_proto::decode(&s.body).map_err(|_| abi::RESTORE_BAD_BYTES)?;
                self.kb.restore(kb);
            }
            STATE_VERSION => {
                let kb: keyboard::Saved;
                (self.st, self.scale, kb) = halcyon_proto::decode(&s.body).map_err(|_| abi::RESTORE_BAD_BYTES)?;
                self.kb.restore(kb);
            }
            _ => return Err(abi::RESTORE_UNSUPPORTED_VERSION),
        }
        self.apply_theme();
        self.rebuild = true;
        self.full = true;
        self.offered.clear();
        self.last_windows = None;
        self.dock_pose = None;
        self.status.resend();
        self.media.resend();
        self.ctl.resend();
        self.pages.resend();
        self.preview.resend();
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
halcyon_proto::export_module!(Dashboard);

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_proto::display::Primitive;

    fn items_json() -> String {
        serde_json::json!([
            {"id":"app:org.gnome.Nautilus.desktop","kind":"app","app_id":"org.gnome.Nautilus.desktop","name":"Files","icon":"org.gnome.Nautilus","favorite":true,"running":false,"shown":false,"pending":false,"icon_ok":true},
            {"id":"win:7","kind":"window","app_id":"org.gnome.TextEditor.desktop","name":"Text Editor","icon":"","favorite":true,"title":"Notes","running":true,"shown":true,"pending":false}
        ])
        .to_string()
    }

    fn ev(events: Vec<Event>) -> Update {
        Update { events, ..Default::default() }
    }

    fn host_with_sound_commands() -> Event {
        Event::BusSignal { name: settings::SIGNAL.into(), body: r#"{"ui_sound_commands":true}"#.into() }
    }

    fn dock_display(out: &Output) -> Option<&halcyon_proto::display::DisplayList> {
        out.panels.iter().find_map(|p| match p {
            PanelUpdate::Set { id: DOCK, desc } => Some(&desc.display),
            PanelUpdate::Display { id: DOCK, display } => Some(display),
            _ => None,
        })
    }

    #[test]
    fn audio_panel_only_exists_while_the_patch_bay_is_open() {
        let mut dashboard = Dashboard::new();
        let initial = dashboard.update(&Update::default()).unwrap();
        assert!(panel_set(&initial, patchbay::PANEL).is_none());

        dashboard.rail_clicked(Rail::Audio, &mut Output::default());
        let opened = dashboard.update(&Update::default()).unwrap();
        assert!(panel_set(&opened, patchbay::PANEL).is_some());

        dashboard.rail_clicked(Rail::Home, &mut Output::default());
        let closed = dashboard.update(&Update::default()).unwrap();
        assert!(closed.panels.iter().any(|update| matches!(update, PanelUpdate::Remove { id: patchbay::PANEL })));
    }

    #[test]
    fn dock_builds_and_clicks_activate() {
        let (mut d, info) = Dashboard::init(&Init::default());
        assert!(info.capabilities.contains(&Capability::Windows));
        let out = d
            .update(&ev(vec![
                Event::BusSignal {
                    name: "ItemsChanged".into(),
                    body: items_json(),
                },
                Event::Clock {
                    unix_s: 3600 * 9 + 60 * 5,
                    utc_offset_s: 0,
                },
            ]))
            .unwrap();
        let dl = dock_display(&out).expect("dock display list");
        let bubbles: Vec<_> = dl.prims.iter().filter_map(|p| match p {
            Primitive::Glass { rect, .. } => Some(*rect),
            _ => None,
        }).collect();
        assert_eq!(bubbles, [d.ui.rect(d.targets[1].0)]);
        assert!(dl.prims.iter().any(|p| matches!(p, Primitive::Image(i) if i.id == "app:org.gnome.Nautilus.desktop" && i.tint.is_none())));
        let indicators: Vec<_> = dl.prims.iter().filter_map(|p| match p {
            Primitive::Rect { fill, shadow: Some(_), .. } => Some(fill),
            _ => None,
        }).collect();
        assert_eq!(indicators, [&d.ui.fill("accent")]);
        let rail = panel_set(&out, rail::PANEL).unwrap();
        assert!(!rail.display.prims.iter().any(|p| matches!(p, Primitive::Glass { .. })));
        for icon in ["icon:home", "icon:keyboard", "icon:power"] {
            assert!(rail.display.prims.iter().any(|p| matches!(p, Primitive::Image(i) if i.id == icon)), "{icon}");
            assert!(!dl.prims.iter().any(|p| matches!(p, Primitive::Image(i) if i.id == icon)), "{icon}");
        }
        let desc = panel_set(&out, DOCK).unwrap();
        let Placement::Anchor(pose) = desc.placement else { panic!() };
        let Placement::Anchor(rail_pose) = rail.placement else { panic!() };
        let first = d.ui.rect(d.targets[0].0);
        let slot_left = pose.pos[0] - desc.width_m * 0.5 + first.x * METRES_PER_PX;
        assert!((slot_left - d.frame.left()).abs() < 1e-6);
        assert!((rail_pose.pos[0] + rail.width_m * 0.5) < -0.8);
        assert!(pose.pos[1] + desc.display.size[1] * METRES_PER_PX * 0.5 < d.controls_bottom.unwrap().0);
        assert_eq!(desc.width_m, dl.size[0] * METRES_PER_PX);
        assert!(out.panels.iter().any(|p| matches!(p, PanelUpdate::Set { id: status::PANEL, .. })), "status row");
        assert!(out.panels.iter().any(|p| matches!(p, PanelUpdate::Set { id: controls::PANEL, .. })), "window controls");
        assert_eq!(out.objects.len(), 12, "eight rail entries, the All apps and Minimize all buttons and two items");
        assert!(d.targets.iter().any(|(_, t)| *t == Target::Rail(Rail::Apps)), "All apps is in the dock");
        assert!(d.targets.iter().any(|(_, t)| *t == Target::Rail(Rail::HideAll)), "so is Minimize all");
        assert!(!d.rail.targets.iter().any(|(_, r)| matches!(r, Rail::Apps | Rail::HideAll)), "and neither is on the rail");
        // Find the second item's rect from the offered objects and click it.
        let rect = out
            .objects
            .iter()
            .find_map(|o| match o {
                ObjectUpdate::OfferOnPanel { panel: DOCK, rect, object } if object.id == "win:7" => Some(*rect),
                _ => None,
            })
            .unwrap();
        let (x, y) = (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
        let out = d
            .update(&ev(vec![Event::Pointer {
                panel: DOCK,
                hand: Hand::Right,
                x,
                y,
                kind: PointerKind::Enter,
            }]))
            .unwrap();
        // Hover: a tooltip appears ("Text Editor — Notes").
        assert!(dock_display(&out).is_some());
        assert!(d.tip.is_some());
        let out = d
            .update(&ev(vec![
                Event::Pointer {
                    panel: DOCK,
                    hand: Hand::Right,
                    x,
                    y,
                    kind: PointerKind::Down(Button::Primary),
                },
                Event::Pointer {
                    panel: DOCK,
                    hand: Hand::Right,
                    x,
                    y,
                    kind: PointerKind::Up(Button::Primary),
                },
            ]))
            .unwrap();
        let cmd = out.commands.iter().find_map(|c| match &c.kind {
            CommandKind::Bridge { method, args_json } => Some((method.clone(), args_json.clone())),
            _ => None,
        });
        assert_eq!(cmd, Some(("ActivateItem".into(), r#"["win:7"]"#.into())));
        // Minimize all.
        let rect = out_rect(&mut d, "rail-minimize-all");
        let (x, y) = (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
        let out = d
            .update(&ev(vec![
                Event::Pointer {
                    panel: DOCK,
                    hand: Hand::Left,
                    x,
                    y,
                    kind: PointerKind::Down(Button::Primary),
                },
                Event::Pointer {
                    panel: DOCK,
                    hand: Hand::Left,
                    x,
                    y,
                    kind: PointerKind::Up(Button::Primary),
                },
            ]))
            .unwrap();
        assert!(
            out.commands
                .iter()
                .any(|c| matches!(&c.kind, CommandKind::Bridge { method, .. } if method == "HideAll"))
        );
    }

    fn out_rect(d: &mut Dashboard, id: &str) -> [f32; 4] {
        d.offered
            .get(id)
            .and_then(|u| match u {
                ObjectUpdate::OfferOnPanel { rect, .. } => Some(*rect),
                _ => None,
            })
            .unwrap()
    }

    fn pointer(x: f32, y: f32, kind: PointerKind) -> Event {
        Event::Pointer {
            panel: DOCK,
            hand: Hand::Right,
            x,
            y,
            kind,
        }
    }

    #[test]
    fn settings_stays_open_when_the_host_cannot_decode_sound() {
        let mut d = Dashboard::new();
        d.update(&Update::default()).unwrap();
        let [x, y, w, h] = out_rect(&mut d, "rail-settings");
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        let opened = d.update(&ev(vec![
            ptr(rail::PANEL, x, y, PointerKind::Down(Button::Grip)),
            ptr(rail::PANEL, x, y, PointerKind::Down(Button::Primary)),
            ptr(rail::PANEL, x, y, PointerKind::Up(Button::Primary)),
        ])).unwrap();
        assert!(panel_set(&opened, settings::PAGE).is_some());

        let (x, y) = d.extra.page.switch_center(settings::Field::KeySounds).unwrap();
        let enter = d.update(&ev(vec![ptr(settings::PAGE, x, y, PointerKind::Enter)])).unwrap();
        assert!(enter.commands.iter().any(|c| matches!(c.kind, CommandKind::Haptic { .. })));
        assert!(enter.commands.iter().all(|c| !matches!(c.kind, CommandKind::Sound { .. })));
        assert!(d.extra.page.is_open());

        let toggled = d.update(&ev(vec![
            host_with_sound_commands(),
            ptr(settings::PAGE, x, y, PointerKind::Down(Button::Primary)),
            ptr(settings::PAGE, x, y, PointerKind::Up(Button::Primary)),
        ])).unwrap();
        assert!(!d.extra.page.values.key_sounds);
        assert!(toggled.commands.iter().any(|c| matches!(c.kind, CommandKind::Sound { cue: SoundCue::Click, .. })));
    }

    #[test]
    fn main_slot_centres_the_dashboard_with_the_rail_left_and_side_slots_right() {
        for (main, sides) in [(true, 0), (true, 1), (true, 2), (false, 1), (false, 0)] {
            let mut d = Dashboard::new();
            let n = usize::from(main) + sides;
            let (w, h) = halcyon_layout::predict::default_tile([1920.0, 1080.0], 16.0);
            let (rects, width, height) = halcyon_layout::predict::pack_tiles(&vec![(w, h); n], 16.0, 4096.0, h);
            let tiles: Vec<_> = rects.into_iter().enumerate().map(|(i, r)| serde_json::json!({
                "id": format!("win:{i}"), "locked": !main || i > 0,
                "x": r.x, "y": r.y, "width": r.w, "height": r.h
            })).collect();
            let layout = serde_json::json!({
                "open": true, "view_open": true, "ready": true, "row_height": height,
                "base_logical": [1920, 1080], "tiles": tiles,
                "monitor": {"width": width.max(1920.0), "height": height, "scale": 2}
            });
            let out = d.update(&ev(vec![
                Event::BusSignal { name: "ItemsChanged".into(), body: items_json() },
                Event::BusSignal { name: "LayoutChanged".into(), body: layout.to_string() },
            ])).unwrap();
            let frame = d.frame;
            assert!((frame.size - MainFrame::default().size * halcyon_layout::spec::WINDOW_SCALE_DEFAULT).abs().max_element() < 1e-5, "{frame:?}");
            let rail = panel_set(&out, rail::PANEL).unwrap();
            let Placement::Anchor(pose) = rail.placement else { panic!() };
            let rail_right = pose.pos[0] + rail.width_m * 0.5;
            assert!((frame.left() - rail_right - 0.055).abs() < 1e-5);
            let dock = panel_set(&out, DOCK).unwrap();
            let Placement::Anchor(dock_pose) = dock.placement else { panic!() };
            let first = d.ui.rect(d.targets[0].0);
            let disc_left = dock_pose.pos[0] - dock.width_m * 0.5 + first.x * METRES_PER_PX;
            assert!((disc_left - frame.left()).abs() < 1e-5);

            let windows = out.windows.unwrap();
            let mut right = frame.size.x * 0.5;
            for (i, window) in windows.panels.iter().enumerate() {
                assert!(glam::Vec2::from_array(window.size_m).abs_diff_eq(frame.size, 1e-5));
                let Placement::Anchor(pose) = window.placement else { panic!() };
                if main && i == 0 {
                    assert!(glam::Vec3::from_array(pose.pos).abs_diff_eq(halcyon_layout::spec::MAIN_AREA_OFFSET, 1e-5));
                    continue;
                }
                let x = if windows.curved {
                    let distance = halcyon_layout::spec::ANCHOR_DISTANCE_DEFAULT;
                    pose.pos[0].atan2(distance - pose.pos[2]) * (distance - halcyon_layout::spec::MAIN_AREA_OFFSET.z)
                } else {
                    pose.pos[0]
                };
                assert!(x - window.size_m[0] * 0.5 > right);
                right = x + window.size_m[0] * 0.5;
            }
        }
    }

    #[test]
    fn chrome_tracks_the_primary_window_until_it_reaches_its_minimum_frame() {
        let preview = |width, height, scale| {
            let mut d = Dashboard::new();
            d.scale.value = scale;
            let layout = serde_json::json!({
                "open": true, "view_open": true, "ready": true, "row_height": 1080,
                "base_logical": [1920, 1080],
                "tiles": [{"id": "win:1", "x": 16, "y": 16, "width": width, "height": height}]
            });
            let out = d.update(&ev(vec![Event::BusSignal {
                name: "LayoutChanged".into(), body: layout.to_string(),
            }])).unwrap();
            let rail = panel_set(&out, rail::PANEL).unwrap().placement.clone();
            let status = panel_set(&out, status::PANEL).unwrap().placement.clone();
            let controls = panel_set(&out, controls::PANEL).unwrap().placement.clone();
            let tile = out.windows.unwrap().panels.remove(0);
            let anchor_pos = |placement| {
                let Placement::Anchor(pose) = placement else { panic!() };
                glam::Vec3::from_array(pose.pos)
            };
            (anchor_pos(rail), anchor_pos(status), anchor_pos(controls), tile, d.frame)
        };
        let (rail, status, controls, default_tile, default_frame) = preview(1888, 1048, 1.0);
        let (closer_rail, closer_status, closer_controls, tile, frame) = preview(1888, 1048, 0.9);
        assert!(frame.size.abs_diff_eq(glam::Vec2::from_array(tile.size_m), 1e-6));
        assert!(closer_rail.x > rail.x);
        assert!(closer_status.x > status.x && closer_status.y < status.y);
        assert!(closer_controls.y > controls.y);
        let minimum = preview(1888, 1048, 0.8);
        for (w, h, scale) in [(640, 480, 1.0), (1888, 1048, 0.5)] {
            let (new_rail, new_status, new_controls, small_tile, small_frame) = preview(w, h, scale);
            assert!(small_frame.size.abs_diff_eq(default_frame.size * 0.8, 1e-6));
            assert!(new_rail.abs_diff_eq(minimum.0, 1e-6));
            assert!(new_status.abs_diff_eq(minimum.1, 1e-6));
            assert!(new_controls.abs_diff_eq(minimum.2, 1e-6));
            assert_eq!(default_tile.placement, small_tile.placement);
            assert!(small_tile.size_m[0] < default_tile.size_m[0]);
            assert!(small_tile.size_m[1] < default_tile.size_m[1]);
        }
    }

    #[test]
    fn slider_updates_window_geometry_pulses_and_saves_after_release() {
        let mut d = Dashboard::new();
        d.scale.load("1.0");
        let layout = serde_json::json!({
            "open": true, "view_open": true, "ready": true, "row_height": 1080,
            "monitor": {"connector": "Meta-0", "x": 0, "y": 0, "width": 1920, "height": 1080, "scale": 1},
            "tiles": [{"id": "win:7", "title": "Notes", "x": 16, "y": 16, "width": 1888, "height": 1048}]
        });
        let initial_out = d
            .update(&ev(vec![host_with_sound_commands(), Event::BusSignal {
                name: "LayoutChanged".into(),
                body: layout.to_string(),
            }]))
            .unwrap();
        let initial = initial_out.windows.as_ref().unwrap().panels[0].size_m[0];
        // The size slider is in the window controls under the main window (concept2).
        let [x, y, w, h] = d.ctl.slider_rect().unwrap();
        let ctl = panel_set(&initial_out, controls::PANEL).expect("window controls");
        let Placement::Anchor(pose) = &ctl.placement else { panic!() };
        let window = &initial_out.windows.as_ref().unwrap().panels[0];
        let Placement::Anchor(wpose) = &window.placement else { panic!() };
        assert!(pose.pos[1] < wpose.pos[1] - window.size_m[1] * 0.5, "under the main window");
        assert!(x > ctl.display.size[0] * 0.5, "the size slider sits in the right half of the strip");
        assert!(ctl.display.size[0] > 1000.0, "the strip spans the window");
        let y = y + h / 2.0;
        let half_knob = d.ctl.ui.dim("slider.knob") / 2.0;
        let track_x = |fraction| x + half_knob + (w - 2.0 * half_knob) * fraction;
        let unity = track_x(0.6);
        assert!(ctl.display.prims.iter().any(|p| matches!(p, Primitive::Rect { rect, .. }
            if rect.w == 2.0 * half_knob
                && (rect.x + rect.w * 0.5 - unity).abs() < 1e-4
                && (rect.y + rect.h * 0.5 - y).abs() < 1e-4)));
        let squares: Vec<_> = ctl.display.prims.iter().filter_map(|p| match p {
            Primitive::Rect { rect, border: Some(_), .. } if rect.w == rect.h => Some(rect),
            _ => None,
        }).collect();
        let [small, large] = squares.as_slice() else { panic!("expected two square icons") };
        assert!(small.w < large.w && small.x + small.w < x && large.x > x + w);
        assert!((small.y + small.h * 0.5 - y).abs() < 1e-4);
        assert!((large.y + large.h * 0.5 - y).abs() < 1e-4);
        assert!(!ctl.display.prims.iter().any(|p| matches!(p, Primitive::Text(_))));
        let cptr = |x, y, kind| ptr(controls::PANEL, x, y, kind);
        let update = |time_ns, events| Update {
            time_ns,
            events,
            ..Default::default()
        };
        let down = d
            .update(&update(
                10,
                vec![cptr(x + 1.0, y, PointerKind::Enter), cptr(x + 1.0, y, PointerKind::Down(Button::Primary))],
            ))
            .unwrap();
        assert!(down.commands.iter().any(|c| matches!(
            c.kind,
            CommandKind::Haptic {
                hand: Hand::Right,
                duration_ms: 15,
                ..
            }
        )));
        for id in [controls::PANEL, status::PANEL] {
            assert!(down.panels.iter().any(|update| matches!(update,
                PanelUpdate::Place { id: changed, .. } if *changed == id
            )), "scaling should move {id:?} inward");
        }
        assert_eq!(d.scale.value, 0.5);
        assert!((down.windows.unwrap().panels[0].size_m[0] - initial * 0.5).abs() < 1e-5);
        let below_minimum = d.update(&update(15, vec![cptr(track_x(0.3), y, PointerKind::Move)])).unwrap();
        assert_eq!(d.scale.value, 0.75);
        assert!(!below_minimum.panels.iter().any(|update| matches!(update,
            PanelUpdate::Place { id, .. } if [controls::PANEL, status::PANEL].contains(id)
        )));
        let detent = d.update(&update(20, vec![cptr(unity, y, PointerKind::Move)])).unwrap();
        assert!(detent.commands.iter().any(|c| matches!(
            c.kind,
            CommandKind::Haptic {
                hand: Hand::Right,
                duration_ms: 25,
                ..
            }
        )));
        assert!(detent.commands.iter().any(|c| c.kind == CommandKind::Sound { hand: Hand::Right, cue: SoundCue::Tick }));
        assert_eq!(d.scale.value, 1.0);
        d.update(&update(25, vec![cptr(track_x(0.8), y, PointerKind::Move)]));
        assert_eq!(d.scale.value, 1.3);
        let upper = x + w - 1.0;
        let drag = d.update(&update(30, vec![cptr(upper, y, PointerKind::Move)])).unwrap();
        assert!((drag.windows.unwrap().panels[0].size_m[0] - initial * 1.6).abs() < 1e-5);
        assert!(d.update(&update(1_500_000_000, Vec::new())).is_none());

        let release_ns = 2_000_000_000;
        d.update(&update(
            release_ns,
            vec![cptr(upper, y, PointerKind::Leave), cptr(-1.0, -1.0, PointerKind::Up(Button::Primary))],
        ));
        assert!(d.update(&update(release_ns + 999_999_999, Vec::new())).is_none());
        let save = d.update(&update(release_ns + 1_000_000_000, Vec::new())).unwrap();
        assert!(
            save.commands
                .iter()
                .any(|c| matches!(&c.kind, CommandKind::SetSetting { key, value_json } if key == SCALE_KEY && value_json == "1.6"))
        );
        assert!(d.update(&update(release_ns + 1_000_000_001, Vec::new())).is_none());
    }

    #[test]
    fn scale_loads_from_settings_and_survives_hot_reload() {
        let mut d = Dashboard::new();
        d.update(&ev(vec![Event::BusSignal {
            name: SCALE_KEY.into(),
            body: "1.278".into(),
        }]))
        .unwrap();
        assert_eq!(d.scale.value, 1.3);
        let mut reloaded = Dashboard::new();
        reloaded.restore(d.save()).unwrap();
        reloaded.update(&Update::default()).unwrap();
        assert_eq!(reloaded.scale.value, 1.3);

        let mut old = Dashboard::new();
        let old_state = StateEnvelope {
            version: 1,
            body: halcyon_proto::encode(&d.st).unwrap(),
        };
        old.restore(old_state).unwrap();
        assert_eq!(old.scale.value, 0.8);
    }

    #[test]
    fn layout_gives_windows_and_survives_reload() {
        let (mut d, _) = Dashboard::init(&Init::default());
        let layout = serde_json::json!({
            "open": true, "view_open": true, "ready": true, "window_mode": 3,
            "monitor": {"connector": "Meta-0", "x": 0, "y": 0, "width": 1920, "height": 1080, "scale": 2},
            "row_height": 1080,
            "tiles": [{"id": "win:7", "title": "Notes", "x": 16, "y": 16, "width": 1888, "height": 1048}],
            "popups": [{"id": "win:8", "parent": "win:7", "x": 300, "y": 100, "width": 200, "height": 300}],
            "pinned": []
        })
        .to_string();
        let out = d
            .update(&ev(vec![Event::BusSignal {
                name: "LayoutChanged".into(),
                body: layout,
            }]))
            .unwrap();
        let w = out.windows.expect("windows");
        assert_eq!(w.panels.len(), 2);
        assert_eq!(w.panels[1].popup_of.as_deref(), Some("win:7"));
        assert!((w.panels[0].size_m[0] - 1888.0 * 1.6 / 1920.0 * 0.8).abs() < 1e-4);
        // Nothing new: no output.
        assert!(d.update(&ev(vec![])).is_none());
        // Reload: state handed over, everything re-sent.
        let saved = d.save();
        let (mut d2, _) = Dashboard::init(&Init::default());
        d2.restore(saved).unwrap();
        let out = d2.update(&Update::default()).unwrap();
        assert!(out.windows.is_some());
        assert!(matches!(out.panels.first(), Some(PanelUpdate::Set { .. })));
        // Hidden overlay: tiles go.
        let out = d2.update(&ev(vec![Event::OverlayVisible(false)])).unwrap();
        assert!(out.windows.unwrap().panels.is_empty());
    }

    fn ptr(panel: PanelId, x: f32, y: f32, kind: PointerKind) -> Event {
        Event::Pointer { panel, hand: Hand::Right, x, y, kind }
    }

    fn keycodes(out: &Output) -> Vec<String> {
        out.commands
            .iter()
            .filter_map(|c| match &c.kind {
                CommandKind::Bridge { method, args_json } if method == "KeyCode" => Some(args_json.clone()),
                _ => None,
            })
            .collect()
    }

    fn panel_set(out: &Output, id: PanelId) -> Option<&PanelDesc> {
        out.panels.iter().find_map(|p| match p {
            PanelUpdate::Set { id: i, desc } if *i == id => Some(desc),
            _ => None,
        })
    }

    /// Presses and releases a rail entry.
    fn click_rail(d: &mut Dashboard, id: &str) -> Output {
        let [x, y, w, h] = out_rect(d, id);
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        d.update(&ev(vec![ptr(rail::PANEL, x, y, PointerKind::Down(Button::Primary)), ptr(rail::PANEL, x, y, PointerKind::Up(Button::Primary))])).unwrap()
    }

    /// A dashboard with its dock built and the keyboard opened from the rail.
    fn open_keyboard() -> Dashboard {
        let (mut d, _) = Dashboard::init(&Init::default());
        let out = d.update(&ev(vec![Event::BusSignal { name: "ItemsChanged".into(), body: items_json() }])).unwrap();
        assert!(panel_set(&out, keyboard::BUTTON).is_none(), "no round keyboard button (concept2)");
        assert!(panel_set(&out, keyboard::KEYBOARD).is_none(), "the keyboard starts closed");
        let out = click_rail(&mut d, "rail-keyboard");
        let kb = panel_set(&out, keyboard::KEYBOARD).expect("the keyboard opens");
        // 7.2: under the window controls, leaning back 30°.
        let Placement::AnchorFlat(p) = kb.placement else { panic!() };
        assert!(p.pos[1] < d.controls_bottom.unwrap().0, "below the window controls: {:?}", p.pos);
        let lean = Quat::from_array(p.rot).to_euler(glam::EulerRot::XYZ).0.to_degrees();
        assert!((lean + 30.0).abs() < 0.1, "lean {lean}");
        d
    }

    use glam::Quat;
    use halcyon_proto::Poses;

    #[test]
    fn keyboard_types_keys_with_one_shot_shift() {
        let mut d = open_keyboard();
        d.update(&ev(vec![host_with_sound_commands()]));
        let (qx, qy) = d.kb.key_center(16).unwrap();
        let out = d.update(&ev(vec![ptr(keyboard::KEYBOARD, qx, qy, PointerKind::Down(Button::Primary))])).unwrap();
        assert_eq!(keycodes(&out), ["[16,true]"]);
        // 7.5: a key click per press, played by the host.
        assert!(out.commands.iter().any(|c| c.kind == CommandKind::Sound { hand: Hand::Right, cue: SoundCue::Key }));
        let out = d.update(&ev(vec![ptr(keyboard::KEYBOARD, qx, qy, PointerKind::Up(Button::Primary))])).unwrap();
        assert_eq!(keycodes(&out), ["[16,false]"]);
        // Shift latches, then goes up after the next key.
        let (sx, sy) = d.kb.key_center(42).unwrap();
        let out = d.update(&ev(vec![ptr(keyboard::KEYBOARD, sx, sy, PointerKind::Down(Button::Primary)), ptr(keyboard::KEYBOARD, sx, sy, PointerKind::Up(Button::Primary))])).unwrap();
        assert_eq!(keycodes(&out), ["[42,true]"]);
        let (ax, ay) = d.kb.key_center(30).unwrap();
        let out = d.update(&ev(vec![ptr(keyboard::KEYBOARD, ax, ay, PointerKind::Down(Button::Primary)), ptr(keyboard::KEYBOARD, ax, ay, PointerKind::Up(Button::Primary))])).unwrap();
        assert_eq!(keycodes(&out), ["[30,true]", "[30,false]", "[42,false]"]);
        // Hiding the overlay mid-press lets go of the key.
        let out = d.update(&ev(vec![ptr(keyboard::KEYBOARD, ax, ay, PointerKind::Down(Button::Primary))])).unwrap();
        assert_eq!(keycodes(&out), ["[30,true]"]);
        let out = d.update(&ev(vec![Event::OverlayVisible(false)])).unwrap();
        assert_eq!(keycodes(&out), ["[30,false]"]);
    }

    #[test]
    fn keyboard_takes_the_desktop_keymap_and_survives_a_reload() {
        let mut d = open_keyboard();
        let iso = r#"{"name":"German","iso":true,"keys":{"16":["q","Q","@"],"86":["<",">","|"]}}"#;
        d.update(&ev(vec![Event::BusSignal { name: "Keymap".into(), body: iso.into() }])).unwrap();
        assert!(d.kb.key_center(86).is_some(), "ISO board has the key left of Z");
        let saved = d.save();
        let (mut d2, _) = Dashboard::init(&Init::default());
        d2.restore(saved).unwrap();
        let out = d2.update(&Update::default()).unwrap();
        assert!(panel_set(&out, keyboard::KEYBOARD).is_some(), "still open after the reload");
        assert!(d2.kb.key_center(86).is_some(), "keymap kept");
        // Closing from the rail removes the panel.
        let out = click_rail(&mut d2, "rail-keyboard");
        assert!(out.panels.iter().any(|p| matches!(p, PanelUpdate::Remove { id } if *id == keyboard::KEYBOARD)));
    }

    #[test]
    fn grip_moves_the_keyboard_and_showing_it_again_puts_it_back() {
        let mut d = open_keyboard();
        let pose = |x: f32| Pose { pos: [x, 1.0, -0.4], rot: [0.0, 0.0, 0.0, 1.0] };
        let poses = |x: f32| Poses { head: Pose::default(), hands: [None, Some(pose(x))], anchor: Some(Pose::default()) };
        let at = |out: &Output| out.panels.iter().find_map(|p| match p {
            PanelUpdate::Place { id, placement: Placement::AnchorFlat(p) } if *id == keyboard::KEYBOARD => Some(p.pos),
            _ => None,
        });
        let (qx, qy) = d.kb.key_center(16).unwrap();
        let home = d.kb.sent_kb_pose().unwrap().0.pos;
        let mut u = ev(vec![ptr(keyboard::KEYBOARD, qx, qy, PointerKind::Down(Button::Grip))]);
        u.poses = Some(poses(0.0));
        let start = d.update(&u);
        let _ = start; // the grab may turn it towards the head, but the drag below moves it
        let mut u = ev(vec![]);
        u.poses = Some(poses(0.1));
        let moved = at(&d.update(&u).unwrap()).expect("follows the hand");
        let mut u = ev(vec![ptr(keyboard::KEYBOARD, qx, qy, PointerKind::Up(Button::Grip))]);
        u.poses = Some(poses(0.3));
        assert!(d.update(&u).is_none_or(|o| at(&o).is_none()), "let go: stays");
        // Close and open again: back under the launcher.
        click_rail(&mut d, "rail-keyboard");
        let out = click_rail(&mut d, "rail-keyboard");
        let Placement::AnchorFlat(p) = panel_set(&out, keyboard::KEYBOARD).unwrap().placement else { panic!() };
        assert!((p.pos[0] - home[0]).abs() < 1e-4, "back at {:?}, home {home:?}, moved was {moved:?}", p.pos);
    }

    #[test]
    fn turning_the_wrist_drags_the_keyboard_under_the_laser() {
        let mut d = open_keyboard();
        let (qx, qy) = d.kb.key_center(16).unwrap();
        let Some((kb_pose, size)) = d.kb.sent_kb_pose() else { panic!("keyboard shown") };
        let kb_rot = glam::Quat::from_array(kb_pose.rot);
        let local = glam::Vec3::new((qx - size[0] * 0.5) * 0.001, (size[1] * 0.5 - qy) * 0.001, 0.0);
        let grabbed = glam::Vec3::from(kb_pose.pos) + kb_rot * local;
        let hand = glam::Vec3::new(0.2, -0.4, 0.3);
        let aim = |yaw: f32| {
            let r = glam::Quat::from_rotation_arc(glam::Vec3::NEG_Z, (grabbed - hand).normalize());
            glam::Quat::from_rotation_y(yaw.to_radians()) * r
        };
        let poses = |yaw: f32| Poses { head: Pose::default(), hands: [None, Some(Pose { pos: hand.to_array(), rot: aim(yaw).to_array() })], anchor: Some(Pose::default()) };
        let mut u = ev(vec![ptr(keyboard::KEYBOARD, qx, qy, PointerKind::Down(Button::Grip))]);
        u.poses = Some(poses(0.0));
        d.update(&u);
        let mut u = ev(vec![]);
        u.poses = Some(poses(15.0));
        let out = d.update(&u).unwrap();
        let p = out.panels.iter().find_map(|p| match p {
            PanelUpdate::Place { id, placement: Placement::AnchorFlat(p) } if *id == keyboard::KEYBOARD => Some(*p),
            _ => None,
        });
        let p = p.expect("a wrist turn alone moves it");
        let rot = glam::Quat::from_array(p.rot);
        assert!(((rot * glam::Vec3::Z).y - 30f32.to_radians().sin()).abs() < 1e-4, "lean kept");
        assert!((rot * glam::Vec3::X).y.abs() < 1e-5, "no roll");
        let cursor = hand + aim(15.0) * glam::Vec3::NEG_Z * grabbed.distance(hand);
        let now = glam::Vec3::from(p.pos) + rot * local;
        assert!(now.distance(cursor) < 1e-4, "grabbed point {now:?} under the cursor {cursor:?}");
    }

    fn at(t: u64, events: Vec<Event>) -> Update {
        Update { time_ns: t, events, ..Default::default() }
    }

    fn bridge_calls(out: &Option<Output>) -> Vec<(String, String)> {
        out.iter()
            .flat_map(|o| &o.commands)
            .filter_map(|c| match &c.kind {
                CommandKind::Bridge { method, args_json } => Some((method.clone(), args_json.clone())),
                _ => None,
            })
            .collect()
    }

    fn centre(r: [f32; 4]) -> (f32, f32) {
        (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0)
    }

    /// A built dock; trigger held on the shown window item (`win:7`) past the long press.
    fn menu_open() -> (Dashboard, Output, u64) {
        let mut d = Dashboard::new();
        d.update(&at(1, vec![Event::BusSignal { name: "ItemsChanged".into(), body: items_json() }])).unwrap();
        let (x, y) = centre(out_rect(&mut d, "win:7"));
        let t0 = 1_000_000_000;
        d.update(&at(t0, vec![pointer(x, y, PointerKind::Enter), pointer(x, y, PointerKind::Down(Button::Primary))]));
        assert!(d.update(&at(t0 + press::LONG_PRESS_NS - 1, vec![])).is_none_or(|o| o.commands.is_empty()), "not yet");
        assert!(d.menu.is_none());
        let t = t0 + press::LONG_PRESS_NS;
        let out = d.update(&at(t, vec![])).unwrap();
        (d, out, t)
    }

    fn menu_rect(d: &Dashboard, action: Option<MenuAction>) -> [f32; 4] {
        let (popover, buttons) = d.menu.as_ref().and_then(|m| m.nodes.as_ref()).expect("menu shown");
        let id = action.map_or(*popover, |a| buttons.iter().find(|b| b.1 == a).expect("offered").0);
        let r = d.ui.rect(id);
        [r.x, r.y, r.w, r.h]
    }

    fn click(d: &mut Dashboard, t: u64, (x, y): (f32, f32)) -> Option<Output> {
        d.update(&at(t, [PointerKind::Move, PointerKind::Down(Button::Primary), PointerKind::Up(Button::Primary)].map(|k| pointer(x, y, k)).into()))
    }

    #[test]
    fn long_press_opens_the_menu_and_close_closes_the_window() {
        let (mut d, out, t) = menu_open();
        assert!(
            out.commands.iter().any(|c| matches!(c.kind, CommandKind::Haptic { hand: Hand::Right, duration_ms, .. } if duration_ms == MENU_HAPTIC.1)),
            "light haptic on open"
        );
        let dl = dock_display(&out).expect("menu drawn");
        assert!(dl.prims.iter().any(|p| matches!(p, Primitive::Text(_))));
        assert!(d.tip.is_none(), "the menu replaces the tooltip");
        // Under the item, centred unless constrained by the panel edge.
        let item = out_rect(&mut d, "win:7");
        let m = menu_rect(&d, None);
        assert!(m[1] >= item[1] + item[3], "below the item: {m:?} {item:?}");
        assert!((m[0] + m[2] / 2.0 - (item[0] + item[2] / 2.0)).abs() < 1.0, "centred: {m:?} {item:?}");
        // Releasing the long press is not a click.
        let (x, y) = centre(item);
        let up = d.update(&at(t + 10, vec![pointer(x, y, PointerKind::Up(Button::Primary))]));
        assert!(bridge_calls(&up).is_empty(), "no ActivateItem after the menu opened");
        assert!(d.menu.is_some());
        // Close.
        let (mx, my) = centre(menu_rect(&d, Some(MenuAction::Close)));
        let out = d.update(&at(
            t + 20,
            vec![
                pointer(mx, my, PointerKind::Move),
                pointer(mx, my, PointerKind::Down(Button::Primary)),
                pointer(mx, my, PointerKind::Up(Button::Primary)),
            ],
        ));
        assert_eq!(bridge_calls(&out), [("CloseWindow".to_string(), r#"["win:7"]"#.to_string())]);
        assert!(d.menu.is_none(), "choosing closes the menu");
        // A short click activates as before.
        let out = d.update(&at(
            t + 30,
            vec![pointer(x, y, PointerKind::Move), pointer(x, y, PointerKind::Down(Button::Primary)), pointer(x, y, PointerKind::Up(Button::Primary))],
        ));
        assert_eq!(bridge_calls(&out), [("ActivateItem".to_string(), r#"["win:7"]"#.to_string())]);
    }

    #[test]
    fn from_another_page_a_click_on_a_shown_window_does_not_hide_it() {
        for rail in [Rail::Files, Rail::Audio, Rail::Settings] {
            let mut d = Dashboard::new();
            d.update(&at(1, vec![Event::BusSignal { name: "ItemsChanged".into(), body: items_json() }])).unwrap();
            d.rail_clicked(rail, &mut Output::default());
            d.update(&at(2, vec![]));
            let window = centre(out_rect(&mut d, "win:7"));
            let out = click(&mut d, 10, window);
            assert_eq!(bridge_calls(&out), [("FocusWindow".to_string(), r#"["win:7"]"#.to_string())], "{rail:?}");
            assert!(d.pages.current().is_none() && !d.extra.page.is_open(), "the windows are back");
            // There, a click hides it as before.
            let window = centre(out_rect(&mut d, "win:7"));
            let out = click(&mut d, 1_000_000_000, window);
            assert_eq!(bridge_calls(&out), [("ActivateItem".to_string(), r#"["win:7"]"#.to_string())]);
        }
        // One that is not shown is brought up from any page.
        let mut d = Dashboard::new();
        let items = items_json().replace(r#""shown":true"#, r#""shown":false"#);
        d.update(&at(1, vec![Event::BusSignal { name: "ItemsChanged".into(), body: items }])).unwrap();
        d.rail_clicked(Rail::Files, &mut Output::default());
        let window = centre(out_rect(&mut d, "win:7"));
        assert_eq!(bridge_calls(&click(&mut d, 10, window)), [("ActivateItem".to_string(), r#"["win:7"]"#.to_string())]);
    }

    #[test]
    fn the_menu_opens_another_window_of_a_running_app() {
        let (mut d, _, t) = menu_open();
        let (x, y) = centre(out_rect(&mut d, "win:7"));
        d.update(&at(t + 1, vec![pointer(x, y, PointerKind::Up(Button::Primary))]));
        let [new, close] = [MenuAction::NewWindow, MenuAction::Close].map(|a| menu_rect(&d, Some(a)));
        assert!(new[0] + new[2] <= close[0], "side by side: {new:?} {close:?}");
        let all = menu_rect(&d, None);
        assert!(all[0] >= 0.0 && all[0] + all[2] <= d.last_size[0] && all[1] + all[3] <= d.last_size[1], "inside the panel: {all:?} {:?}", d.last_size);
        let out = click(&mut d, t + 2, centre(new));
        assert_eq!(bridge_calls(&out), [("ActivateItem".to_string(), r#"["app:org.gnome.TextEditor.desktop"]"#.to_string())], "the app, not the window");
        assert!(d.menu.is_none(), "choosing closes the menu");
    }

    #[test]
    fn a_window_on_the_desktop_offers_only_a_new_window() {
        let (mut d, _, _) = menu_open();
        let items = items_json().replace(r#""shown":true"#, r#""shown":false"#);
        d.update(&at(9_000_000_000, vec![Event::BusSignal { name: "ItemsChanged".into(), body: items }]));
        let i = d.item_index("win:7").unwrap();
        assert_eq!(d.menu_actions(i), [MenuAction::NewWindow]);
        d.st.items[i].app_id.clear();
        assert!(d.menu_actions(i).is_empty(), "nothing to open");
    }

    #[test]
    fn press_outside_the_menu_only_dismisses_it() {
        let (mut d, _, t) = menu_open();
        let (x, y) = centre(out_rect(&mut d, "win:7"));
        d.update(&at(t + 1, vec![pointer(x, y, PointerKind::Up(Button::Primary))]));
        // Press on the other item: the menu goes, nothing launches.
        let (fx, fy) = centre(out_rect(&mut d, "app:org.gnome.Nautilus.desktop"));
        let out = d.update(&at(
            t + 2,
            vec![pointer(fx, fy, PointerKind::Move), pointer(fx, fy, PointerKind::Down(Button::Primary)), pointer(fx, fy, PointerKind::Up(Button::Primary))],
        ));
        assert!(d.menu.is_none());
        assert!(bridge_calls(&out).is_empty(), "the dismissing click does nothing else");
        // Hit test: just outside the button (in the popover's padding) is outside too.
        let (mut d, _, t) = menu_open();
        d.update(&at(t + 1, vec![pointer(x, y, PointerKind::Up(Button::Primary))]));
        let m = menu_rect(&d, Some(MenuAction::NewWindow));
        let out = d.update(&at(t + 2, vec![pointer(m[0] - 2.0, m[1] + 1.0, PointerKind::Down(Button::Primary))]));
        assert!(d.menu.is_none());
        assert!(bridge_calls(&out).is_empty());
    }

    #[test]
    fn menu_closes_on_hide_and_after_leaving_the_dock() {
        let (mut d, _, t) = menu_open();
        d.update(&at(t + 1, vec![Event::OverlayVisible(false)]));
        assert!(d.menu.is_none(), "dashboard hidden");
        d.update(&at(t + 2, vec![Event::OverlayVisible(true)]));

        let (mut d, _, t) = menu_open();
        let (x, y) = centre(out_rect(&mut d, "win:7"));
        d.update(&at(t + 1, vec![pointer(x, y, PointerKind::Up(Button::Primary)), pointer(-1.0, -1.0, PointerKind::Leave)]));
        // Back within the grace: stays.
        d.update(&at(t + MENU_LEAVE_GRACE_NS / 2, vec![pointer(x, y, PointerKind::Enter)]));
        d.update(&at(t + MENU_LEAVE_GRACE_NS * 2, vec![]));
        assert!(d.menu.is_some(), "came back in time");
        d.update(&at(t + MENU_LEAVE_GRACE_NS * 2, vec![pointer(-1.0, -1.0, PointerKind::Leave)]));
        d.update(&at(t + MENU_LEAVE_GRACE_NS * 3 - 1, vec![]));
        assert!(d.menu.is_some());
        d.update(&at(t + MENU_LEAVE_GRACE_NS * 3, vec![]));
        assert!(d.menu.is_none(), "pointer stayed away");
    }

    #[test]
    fn long_press_without_a_window_or_after_moving_off_is_a_normal_press() {
        let mut d = Dashboard::new();
        d.update(&at(1, vec![Event::BusSignal { name: "ItemsChanged".into(), body: items_json() }])).unwrap();
        // An app item (no window): no menu, no haptic, the release launches as usual.
        let (fx, fy) = centre(out_rect(&mut d, "app:org.gnome.Nautilus.desktop"));
        d.update(&at(10, vec![pointer(fx, fy, PointerKind::Enter), pointer(fx, fy, PointerKind::Down(Button::Primary))]));
        let held = d.update(&at(10 + press::LONG_PRESS_NS * 2, vec![]));
        assert!(d.menu.is_none());
        assert!(held.is_none_or(|o| !o.commands.iter().any(|c| matches!(c.kind, CommandKind::Haptic { .. }))));
        let out = d.update(&at(20 + press::LONG_PRESS_NS * 2, vec![pointer(fx, fy, PointerKind::Up(Button::Primary))]));
        assert_eq!(bridge_calls(&out).first().map(|c| c.0.as_str()), Some("ActivateItem"));
        // Moving off the window item before the time is up: no menu.
        let (x, y) = centre(out_rect(&mut d, "win:7"));
        let t = 5_000_000_000;
        d.update(&at(t, vec![pointer(x, y, PointerKind::Move), pointer(x, y, PointerKind::Down(Button::Primary))]));
        d.update(&at(t + 1, vec![pointer(fx, fy, PointerKind::Move)]));
        d.update(&at(t + 2, vec![pointer(x, y, PointerKind::Move)]));
        d.update(&at(t + press::LONG_PRESS_NS * 2, vec![]));
        assert!(d.menu.is_none(), "moved off: cancelled");
    }

    #[test]
    fn theme_reload_rebuilds_and_bad_theme_is_ignored() {
        let (mut d, _) = Dashboard::init(&Init::default());
        d.update(&ev(vec![Event::BusSignal {
            name: "ItemsChanged".into(),
            body: items_json(),
        }]))
        .unwrap();
        let w0 = d.last_size[0];
        let out = d.update(&ev(vec![Event::Theme("[dims]\napp_dock.disc = 110\n".into())])).unwrap();
        let w1 = dock_display(&out).unwrap().size[0];
        assert!(w1 > w0, "{w1} > {w0}");
        assert!(
            d.update(&ev(vec![Event::Theme("this is not toml [[[".into())])).is_none(),
            "bad theme: no change"
        );
    }

    /// The glass changes with the sky while everything is on screen: no panel may keep element
    /// ids from before the change, including for input that arrives in the same update.
    #[test]
    fn a_theme_change_with_everything_open_is_safe() {
        for id in ["rail-settings", "rail-audio", "rail-monitor", "rail-files"] {
            let mut d = Dashboard::new();
            d.update(&Update::default()).unwrap();
            d.update(&ev(vec![Event::BusSignal { name: "ItemsChanged".into(), body: items_json() }, Event::Clock { unix_s: 1, utc_offset_s: 0 }]));
            let [x, y, w, h] = out_rect(&mut d, id);
            let (x, y) = (x + w / 2.0, y + h / 2.0);
            d.update(&ev(vec![ptr(rail::PANEL, x, y, PointerKind::Down(Button::Primary)), ptr(rail::PANEL, x, y, PointerKind::Up(Button::Primary))]));
            d.kb.toggle(&mut Output::default());
            d.update(&ev(vec![]));
            for (i, sky) in ["afterglow", "aurora"].into_iter().enumerate() {
                let theme = halcyon_ui::theme::for_sky("", sky).unwrap();
                let mut events = vec![Event::Theme(theme), Event::Clock { unix_s: 100 + i as i64 * 60, utc_offset_s: 0 }];
                for panel in [DOCK, rail::PANEL, controls::PANEL, pages::PANEL, patchbay::PANEL, settings::PAGE, keyboard::BUTTON, keyboard::KEYBOARD, games::PANEL, gizmos::PANEL, files::PANEL] {
                    for kind in [PointerKind::Move, PointerKind::Down(Button::Primary), PointerKind::Up(Button::Primary), PointerKind::Leave] {
                        events.push(ptr(panel, 60.0, 60.0, kind));
                    }
                }
                assert!(d.update(&ev(events)).is_some(), "{id}: redrawn for {sky}");
                d.update(&ev(vec![Event::Clock { unix_s: 1000, utc_offset_s: 0 }]));
            }
        }
    }
}
