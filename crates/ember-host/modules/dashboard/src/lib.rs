//! The dashboard module (PLAN 3, 6.3, 12.1; concept2): the system rail and app column left of
//! the main window, the status row above it, the window controls under it, and the placement
//! of the dashboard's desktop windows.
//!
//! In: the extension's `ItemsChanged` (as the `ListItems` JSON) and `LayoutChanged` signals,
//! the theme TOML, the clock, overlay visibility, and pointer events on the panels in panel px.
//! Out: the dock's display list (one panel at 1 mm per px left of the main window), the window
//! placement (`Output::windows`, from ember-layout: flat for 1-2 windows, curved for 3+,
//! popups in front of their parents), `ActivateItem` / `HideAll` commands, and the dock's
//! items as typed objects (so the host's GetContext can name what the laser points at).

pub mod controls;
pub mod drag;
pub mod games;
pub mod keyboard;
pub mod model;
pub mod pages;
pub mod press;
pub mod settings;
pub mod status;
pub mod volume;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ember_layout::{LayoutSettings, crossed_unity};
use ember_proto::display::Fill;
use ember_proto::guest::{LOG_INFO, LOG_WARN, Module, log_string};
use ember_proto::object::{ObjectKind, ObjectRef, ObjectUpdate};
use ember_proto::windows::WindowLayout;
use ember_proto::{
    Button, Capability, Command, CommandId, CommandKind, CommandResult, Event, Hand, Init, ModuleInfo, Output, PanelDesc, PanelId, PanelUpdate, Placement,
    PointerKind, Pose, SoundCue, StateEnvelope, TextFocus, Topic, Update, abi,
};
use ember_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};

use controls::{CtlEvent, SCALE_KEY, Scale, WindowControls};
use model::{Item, ItemState, MainFrame};
use press::LongPress;

pub const DOCK: PanelId = PanelId(1);
const STATE_VERSION: u32 = 4;
/// Dashboard panels are drawn at 1 mm per panel pixel.
pub const METRES_PER_PX: f32 = 0.001;
/// Tooltip height and its top inset in the 40 px gutter above the island.
const TIP_H: f32 = 30.0;
const TIP_TOP: f32 = 4.0;
/// The item menu (long press): a glass popover in the gutter above the item.
const MENU_H: f32 = 36.0;
const MENU_TOP: f32 = 2.0;
const MENU_PAD: f32 = 4.0;
/// The menu closes when its pointer stays off the dock this long (clicks elsewhere, on windows
/// or in the room, never reach the module).
const MENU_LEAVE_GRACE_NS: u64 = 800_000_000;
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
    /// Every window back to the desktop (`HideAll`).
    HideAll,
    Apps,
    Desktop,
    Audio,
    Monitor,
    Files,
    Keyboard,
    Settings,
    /// Quit Ember: a second press within a few seconds confirms.
    Power,
}

impl Rail {
    pub const ALL: [Rail; 10] = [Rail::Home, Rail::HideAll, Rail::Apps, Rail::Desktop, Rail::Audio, Rail::Monitor, Rail::Files, Rail::Keyboard, Rail::Settings, Rail::Power];
    fn icon(self) -> &'static str {
        match self {
            Rail::Home => "icon:home",
            Rail::HideAll => "icon:windows",
            Rail::Apps => "icon:grid",
            Rail::Desktop => "icon:desktop",
            Rail::Audio => "icon:patchbay",
            Rail::Monitor => "icon:activity",
            Rail::Files => "icon:folder",
            Rail::Keyboard => "icon:keyboard",
            Rail::Settings => "icon:settings",
            Rail::Power => "icon:power",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Rail::Home => "Windows",
            Rail::HideAll => "Minimize all",
            Rail::Apps => "All apps",
            Rail::Desktop => "Desktop mirroring",
            Rail::Audio => "Audio routing",
            Rail::Monitor => "System monitor",
            Rail::Files => "Files",
            Rail::Keyboard => "Keyboard",
            Rail::Settings => "Settings",
            Rail::Power => "Quit Ember",
        }
    }
    fn id(self) -> &'static str {
        match self {
            Rail::Home => "rail-home",
            Rail::HideAll => "rail-minimize-all",
            Rail::Apps => "rail-apps",
            Rail::Desktop => "rail-desktop",
            Rail::Audio => "rail-audio",
            Rail::Monitor => "rail-monitor",
            Rail::Files => "rail-files",
            Rail::Keyboard => "rail-keyboard",
            Rail::Settings => "rail-settings",
            Rail::Power => "rail-power",
        }
    }
}

/// A second press on Power within this time quits Ember.
const POWER_CONFIRM_NS: u64 = 4_000_000_000;
/// Gap between the dock's right edge (the app column) and the main window, metres.
const DOCK_GAP_M: f32 = 0.025;

/// The open item menu (FEATURES 3.16, first entry: Close).
struct Menu {
    /// The item's id (`win:<id>`): the dock is rebuilt by index, the menu follows the id.
    item: String,
    hand: Hand,
    /// Popover and its Close button, once added to the tree.
    nodes: Option<(Id, Id)>,
    /// When its pointer left the dock.
    left_at: Option<u64>,
}

pub struct Dashboard {
    st: State,
    ui: Ui,
    targets: Vec<(Id, Target)>,
    scale: Scale,
    /// The window controls (grab bar, size slider) and the status row (clock, batteries).
    ctl: WindowControls,
    status: status::Status,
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
    press: LongPress,
    menu: Option<Menu>,
    /// The settings page and the volume panel (settings.rs, volume.rs).
    extra: settings::Panels,
}

fn info() -> ModuleInfo {
    ModuleInfo {
        name: "dashboard".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        state_version: STATE_VERSION,
        subscriptions: vec![Topic::Overlay, Topic::Bridge, Topic::Theme, Topic::Clock, Topic::Frames, Topic::Poses],
        capabilities: vec![Capability::Bridge, Capability::Windows, Capability::Settings, Capability::Other("games".into())],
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
            targets: Vec::new(),
            scale: Scale::default(),
            ctl: WindowControls::new(),
            status: status::Status::new(),
            frame: MainFrame::fallback(1.0),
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
            press: LongPress::default(),
            menu: None,
            extra: settings::Panels::default(),
        }
    }

    fn apply_theme(&mut self) {
        self.kb.set_theme(&self.st.theme);
        self.games.set_theme(&self.st.theme);
        self.status.set_theme(&self.st.theme);
        self.ctl.set_theme(&self.st.theme);
        self.pages.set_theme(&self.st.theme);
        let was_dragging = self.ui.dragging_slider();
        let r = if self.st.theme.trim().is_empty() {
            Ok(self.ui.set_theme(Theme::default()))
        } else {
            self.ui.reload_theme(&self.st.theme)
        };
        match r {
            Ok(true) => {
                if was_dragging {
                    self.scale.release(self.now_ns);
                }
                self.targets.clear();
                self.tip = None;
                log_string(LOG_INFO, "dashboard: theme changed, rebuilding the dock".into());
                self.rebuild = true;
            }
            Ok(false) => {}
            Err(e) => log_string(LOG_WARN, format!("dashboard: theme rejected, keeping the current one: {e}")),
        }
    }

    // ------------------------------------------------------------ the dock (concept2)

    /// Whether a rail entry is lit: the open page, else Home.
    fn rail_active(&self, r: Rail) -> bool {
        let (settings, keyboard, _, page) = self.rail_state;
        match r {
            Rail::Settings => settings,
            Rail::Keyboard => keyboard,
            Rail::Home => !settings && page.is_none(),
            Rail::Apps => page == Some(pages::Page::Apps),
            Rail::Audio => page == Some(pages::Page::Audio),
            Rail::Monitor => page == Some(pages::Page::Monitor),
            Rail::Files => page == Some(pages::Page::Files),
            _ => false,
        }
    }

    fn current_rail_state(&self) -> (bool, bool, bool, Option<pages::Page>) {
        (self.extra.page.is_open(), self.kb.is_open(), self.power_armed.is_some(), self.pages.current())
    }

    /// The rail (outer column) and the app column (inner, half a step lower), floating with no
    /// backing panel; a transparent gutter on the left holds tooltips and the item menu.
    fn build(&mut self) {
        self.rail_state = self.current_rail_state();
        let actives: Vec<bool> = Rail::ALL.iter().map(|r| self.rail_active(*r)).collect();
        let power_armed = self.power_armed.is_some();
        let ui = &mut self.ui;
        ui.clear();
        self.targets.clear();
        self.tip = None;
        if let Some(m) = &mut self.menu {
            m.nodes = None;
        }
        // The pressed cell is gone: a hold in progress can't fire on the new one.
        if self.press.holding() {
            self.press.unfire();
        }
        let d = |ui: &Ui, n: &str| ui.dim(n);
        let (cell, icon, gap, app_icon, col_gap, dot, gutter, halo_size) = (
            d(ui, "rail.cell"),
            d(ui, "rail.icon"),
            d(ui, "rail.gap"),
            d(ui, "rail.app_icon"),
            d(ui, "rail.column_gap"),
            d(ui, "rail.dot"),
            d(ui, "rail.gutter"),
            d(ui, "rail.halo"),
        );
        let halo = ui.theme().shadow("float");
        let root = ui.root();
        let outer = ui.add(root, Div::new().row().items(Align::FLEX_START).pad_ltrb(gutter, 0.0, 0.0, cell * 0.5).gap(col_gap));
        // A cell: a round hover target with a soft halo behind the glyph (no panel behind).
        let add_cell = |ui: &mut Ui, parent: Id, lit: bool| {
            let hover = ui.fill("hover_fill_strong");
            let mut c = Div::new().size(cell, cell).center().radius(cell * 0.5).hover(hover).press(ui.fill("press_fill")).interactive();
            if lit {
                c = c.fill(ui.fill("hover_fill"));
            }
            let c = ui.add(parent, c);
            if let Some(h) = halo {
                let inset = (cell - halo_size) * 0.5;
                ui.add(c, Div::new().abs(Some(inset), Some(inset), None, None).size(halo_size, halo_size).radius(halo_size * 0.5).shadow(h));
            }
            c
        };
        let rail = ui.add(outer, Div::new().col().gap(gap).items(Align::CENTER));
        for (r, lit) in Rail::ALL.into_iter().zip(actives) {
            if r == Rail::Settings {
                let sep = ui.fill("separator");
                ui.add(rail, Div::new().size(d(ui, "rail.separator_w"), 1.5).fill(sep));
            }
            let c = add_cell(ui, rail, lit);
            let tint = if lit || (r == Rail::Power && power_armed) {
                if r == Rail::Power { "battery_low" } else { "rail_icon_active" }
            } else {
                "rail_icon"
            };
            ui.icon(c, r.icon(), icon, Some(tint));
            self.targets.push((c, Target::Rail(r)));
        }
        if !self.st.items.is_empty() {
            let apps = ui.add(outer, Div::new().col().gap(gap).items(Align::CENTER).margin_ltrb(0.0, (cell + gap) * 0.5, 0.0, 0.0));
            for (i, it) in self.st.items.iter().enumerate() {
                let state = it.state();
                let c = add_cell(ui, apps, state == ItemState::Shown);
                match it.symbolic_image() {
                    Some(img) => {
                        let tint = if state == ItemState::Shown { "rail_icon_active" } else { "rail_icon" };
                        ui.icon(c, &img, app_icon, Some(tint));
                    }
                    None => {
                        let tile = ui.add(c, Div::new().size(app_icon, app_icon).center().no_shrink().fill(ui.fill("tile_bg")).radius(ui.dim("radius.sm")));
                        ui.label(tile, &it.initial(), "app_initial");
                    }
                }
                if state != ItemState::Idle {
                    // The running dot, right of the icon; blue and glowing while running.
                    let colour = if state == ItemState::Shown { ui.fill("running") } else { ui.fill("running") };
                    let mut dot_div = Div::new().abs(None, Some((cell - dot) * 0.5), Some(-dot * 0.25), None).size(dot, dot).radius(dot * 0.5).fill(colour);
                    let glow = ui.color("running").with_alpha(0.6);
                    dot_div = dot_div.shadow(ember_proto::display::Shadow { offset: [0.0, 0.0], blur: 5.0, spread: 0.0, color: glow });
                    ui.add(c, dot_div);
                }
                self.targets.push((c, Target::Item(i)));
            }
        }
        self.rebuild = false;
    }

    fn target_of(&self, id: Option<Id>) -> Option<Target> {
        let id = id?;
        self.targets.iter().find(|(i, _)| *i == id).map(|(_, t)| *t)
    }

    fn tooltip_text(&self, t: Target) -> Option<String> {
        match t {
            Target::Item(i) => self.st.items.get(i).map(Item::tooltip),
            Target::Rail(Rail::Power) if self.power_armed.is_some() => Some("Press again to quit Ember".into()),
            Target::Rail(r) => Some(r.label().into()),
        }
    }

    /// The tooltip sits in the gutter left of the dock, level with the hovered item.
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
        let text = self.tooltip_text(t).unwrap_or_default();
        let cy = {
            let r = self.ui.rect(cell);
            r.y + r.h * 0.5
        };
        let right_edge = self.ui.dim("rail.gutter") - TIP_TOP;
        let add = |ui: &mut Ui, left: f32| {
            let bg = Fill::Solid(ui.color("raised").with_alpha(0.92));
            let border = ui.color("outline");
            let tip = ui.add(
                ui.root(),
                Div::new()
                    .abs(Some(left), Some((cy - TIP_H * 0.5).max(0.0)), None, None)
                    .h(TIP_H)
                    .pad_xy(ui.dim("space.md"), 0.0)
                    .center()
                    .radius(ui.dim("radius.md"))
                    .fill(bg)
                    .border(1.0, border),
            );
            ui.label(tip, &text, "tooltip");
            tip
        };
        // Measure, then right-align it against the dock (kept inside the panel).
        let probe = add(&mut self.ui, 0.0);
        self.ui.layout();
        let w = self.ui.rect(probe).w;
        self.ui.remove(probe);
        let left = (right_edge - w).max(0.0);
        let id = add(&mut self.ui, left);
        self.tip = Some((t, id));
    }

    fn item_index(&self, id: &str) -> Option<usize> {
        self.st.items.iter().position(|it| it.id == id)
    }

    fn item_closable(&self, i: usize) -> bool {
        let layout = model::parse_layout(&self.st.layout_json).ok();
        self.st.items.get(i).is_some_and(|it| model::closable(it, layout.as_ref()))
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

    fn menu_button(&self) -> Option<Id> {
        self.menu.as_ref()?.nodes.map(|(_, b)| b)
    }

    /// The long press fired on `item`: open its menu if it has something to offer.
    fn open_menu(&mut self, item: String, hand: Hand, out: &mut Output) {
        let Some(i) = self.item_index(&item) else {
            self.press.unfire();
            return;
        };
        if !self.item_closable(i) {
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

    /// Adds the open menu to the tree (after it opened or after a rebuild), centred above its
    /// item and kept inside the panel; drops it when its item no longer offers Close.
    fn sync_menu(&mut self) {
        let Some(m) = &self.menu else { return };
        if m.nodes.is_some() {
            return;
        }
        let cell = self.item_index(&m.item).filter(|i| self.item_closable(*i)).and_then(|i| {
            self.targets.iter().find(|(_, t)| *t == Target::Item(i)).map(|(id, _)| *id)
        });
        let Some(cell) = cell else {
            self.menu = None;
            return;
        };
        self.ui.layout();
        let r = self.ui.rect(cell);
        let cy = r.y + r.h * 0.5;
        let right_edge = self.ui.dim("rail.gutter") - MENU_TOP;
        // Menus keep a light, clear glass (concept2).
        let glass = self.ui.theme().glass("clear", if self.st.over_game { 1.0 } else { 0.0 });
        let add = |ui: &mut Ui, left: f32| {
            let mut glass = glass.clone();
            glass.radii = ember_proto::display::Radii::all(ui.dim("radius.md"));
            let popover = ui.add(
                ui.root(),
                Div::new()
                    .abs(Some(left), Some((cy - MENU_H * 0.5).max(0.0)), None, None)
                    .h(MENU_H)
                    .pad(MENU_PAD)
                    .row()
                    .items(Align::CENTER)
                    .glass(glass),
            );
            let inner = ui.dim("radius.sm");
            let close = ui.button(
                popover,
                Div::new()
                    .h(MENU_H - 2.0 * MENU_PAD)
                    .pad_xy(ui.dim("space.md"), 0.0)
                    .center()
                    .radius(inner)
                    .hover(ui.fill("hover_fill_strong"))
                    .press(ui.fill("press_fill")),
            );
            ui.label(close, "Close", "label_selected");
            (popover, close)
        };
        // Measure, then right-align it against the dock (as the tooltip does).
        let (probe, _) = add(&mut self.ui, 0.0);
        self.ui.layout();
        let w = self.ui.rect(probe).w;
        self.ui.remove(probe);
        let left = (right_edge - w).max(0.0);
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
                    let (m, a) = model::activate(&it);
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
            Rail::Apps | Rail::Audio | Rail::Monitor | Rail::Files => {
                if self.extra.page.is_open() {
                    self.extra.page.toggle();
                }
                self.pages.toggle(match r {
                    Rail::Apps => pages::Page::Apps,
                    Rail::Audio => pages::Page::Audio,
                    Rail::Monitor => pages::Page::Monitor,
                    _ => pages::Page::Files,
                });
            }
            Rail::Desktop => {
                out.commands.push(Command {
                    id: CommandId(0),
                    kind: CommandKind::Notify { text: format!("{} is not built yet", r.label()) },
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
        if self.ui.dragging_slider() && self.hand != Some(hand) {
            return;
        }
        let mut events = Vec::new();
        let mut released_slider = false;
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
                    if !self.ui.dragging_slider() {
                        self.hand = None;
                    }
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
                if self.menu.is_some() && self.ui.hovered() != self.menu_button() {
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
                    released_slider = self.ui.dragging_slider();
                    if x >= 0.0 {
                        events = self.ui.pointer_move(x, y);
                    } else {
                        events = self.ui.pointer_leave();
                    }
                    events.extend(self.ui.pointer_up());
                    if released_slider {
                        self.hand = (x >= 0.0).then_some(hand);
                    }
                }
            }
            PointerKind::Scroll { dy, .. } => {
                self.ui.scroll(dy);
            }
            _ => {}
        }
        for event in events {
            match event {
                ember_ui::Event::Click(_) if !click => {}
                ember_ui::Event::Click(id) if Some(id) == self.menu_button() => {
                    let item = self.menu.as_ref().and_then(|m| self.item_index(&m.item));
                    self.close_menu();
                    if let Some(it) = item.and_then(|i| self.st.items.get(i)).cloned() {
                        let (m, a) = model::close(&it);
                        let c = self.command(m, a);
                        out.commands.push(c);
                    }
                }
                ember_ui::Event::HoverChanged(Some(id)) if Some(id) == self.menu_button() => {
                    if settings::hover_haptics() {
                        Self::haptic(out, hand, 0.15, 15);
                    }
                    Self::sound(out, hand, SoundCue::Hover);
                }
                ember_ui::Event::Click(id) => {
                    if let Some(t) = self.target_of(Some(id)) {
                        self.clicked(t, out);
                    }
                }
                ember_ui::Event::HoverChanged(id) if self.target_of(id).is_some() => {
                    if settings::hover_haptics() {
                        Self::haptic(out, hand, 0.15, 15);
                    }
                    Self::sound(out, hand, SoundCue::Hover);
                }
                _ => {}
            }
        }
        if released_slider {
            self.scale.release(self.now_ns);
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

    /// The window controls in the anchor's frame, as the keyboard, games row and panels expect
    /// (FEATURES 7.1, 7.2 hang off it): the main window's left edge and centre line, and the
    /// controls' bottom edge.
    fn launcher(&mut self) -> Option<keyboard::Launcher> {
        let (bottom, z) = self.controls_bottom?;
        let (left, _) = self.frame.point(self.frame.left(), 0.0);
        let (centre, _) = self.frame.point(0.0, 0.0);
        Some(keyboard::Launcher { left: left.x, center_x: centre.x, bottom, z })
    }

    /// The dock's pose: its right edge (the app column) a little left of the main window's
    /// left edge, its top level with the window's top.
    fn dock_pose(&self, size_px: [f32; 2]) -> Pose {
        let m = glam::Vec2::new(size_px[0], size_px[1]) * METRES_PER_PX;
        self.frame.attach(self.frame.left() - DOCK_GAP_M, self.frame.top(), m, 1.0, 1.0)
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
        if !layout.open {
            self.st.base_logical = None;
        } else if self.st.base_logical.is_none() {
            self.st.base_logical = model::base_logical(&layout);
        }
        let mut settings = LayoutSettings {
            window_scale: self.scale.value,
            ..LayoutSettings::default()
        };
        if let Some([w, h]) = self.st.base_logical {
            settings.base_logical = glam::Vec2::new(w, h);
        }
        let wl = model::window_layout(&layout, &settings, ember_layout::spec::ANCHOR_DISTANCE_DEFAULT, self.st.visible);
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
        for (id, t) in &self.targets {
            let r = self.ui.rect(*id);
            let object = match t {
                Target::Item(i) => {
                    let Some(it) = self.st.items.get(*i) else { continue };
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
                    label: format!("rail / {}", r.label()),
                },
            };
            now.insert(
                object.id.clone(),
                ObjectUpdate::OfferOnPanel {
                    panel: DOCK,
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
        let mut out = Output::default();
        for ev in &u.events {
            self.extra.event(ev, u.time_ns, u.poses.as_ref(), &mut out);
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
                            self.ui.pointer_leave();
                            if self.ui.dragging_slider() {
                                self.scale.release(self.now_ns);
                            }
                            self.ui.pointer_up();
                            self.hand = None;
                            if let Some(h) = self.ctl.cancel() {
                                self.anchor_call("anchor.release", h, &mut out);
                            }
                            if self.ctl.dragging() {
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
                        self.rebuild = true;
                    }
                }
                Event::Clock { unix_s, utc_offset_s } => {
                    self.st.unix_s = *unix_s;
                    self.st.utc_offset_s = *utc_offset_s;
                    self.status.set_time(*unix_s, *utc_offset_s);
                }
                Event::Pointer { panel: DOCK, hand, x, y, kind } => self.pointer(*hand, *x, *y, *kind, &mut out),
                Event::Pointer { panel: games::PANEL, hand, x, y, kind } => self.games.pointer(*hand, *x, *y, *kind, u.time_ns, &mut out),
                Event::Pointer { panel: controls::PANEL, hand, x, y, kind } => self.controls_pointer(*hand, *x, *y, *kind, &mut out),
                Event::Pointer { panel: pages::PANEL, hand, x, y, kind } => {
                    let mut next = self.next_cmd;
                    let actions = self.pages.pointer(*hand, *x, *y, *kind, &mut next, &mut out);
                    self.next_cmd = next;
                    for a in actions {
                        match a {
                            pages::Action::Launch(id) => {
                                let c = self.command("ActivateItem", serde_json::json!([format!("app:{id}")]).to_string());
                                out.commands.push(c);
                            }
                            pages::Action::Hover(h) => Self::haptic(&mut out, h, 0.12, 8),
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
        let poll_id = CommandId(self.next_cmd);
        if self.status.poll(self.now_ns, poll_id, &mut out) {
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
        self.frame = self.last_windows.as_ref().and_then(MainFrame::from_layout).unwrap_or_else(|| MainFrame::fallback(self.scale.value));
        self.sync_menu();
        self.sync_tooltip();
        let changed = self.ui.update().cloned();
        let display = match (changed, self.full) {
            (Some(dl), _) => Some(dl),
            (None, true) => self.ui.current().cloned(),
            _ => None,
        };
        if let Some(dl) = display {
            if self.full || dl.size != self.last_size {
                self.last_size = dl.size;
                let pose = self.dock_pose(dl.size);
                self.dock_pose = Some(pose);
                out.panels.push(PanelUpdate::Set {
                    id: DOCK,
                    desc: PanelDesc {
                        width_m: dl.size[0] * METRES_PER_PX,
                        placement: Placement::Anchor(pose),
                        display: dl,
                        interactive: true,
                        accepts: Vec::new(),
                    },
                });
            } else {
                out.panels.push(PanelUpdate::Display { id: DOCK, display: dl });
            }
        }
        if let Some(old) = self.dock_pose {
            let pose = self.dock_pose(self.last_size);
            if pose != old {
                self.dock_pose = Some(pose);
                out.panels.push(PanelUpdate::Place { id: DOCK, placement: Placement::Anchor(pose) });
            }
        }
        self.status.output(&self.frame, true, &mut out);
        self.controls_bottom = self.ctl.output(&self.frame, &self.scale, true, &mut out);
        self.kb.auto_close(u.time_ns, &mut out);
        self.kb.follow(u.poses.as_ref(), u.time_ns);
        let launcher = self.launcher();
        self.kb.output(launcher, &mut out);
        self.games.output(launcher, u.time_ns, &mut out);
        // The volume pill: its left edge on the main window's, level with the controls.
        let vol = self.controls_bottom.map(|(bottom, z)| {
            let (left, _) = self.frame.point(self.frame.left(), 0.0);
            let centre_y = bottom + self.ctl.ui.dim("controls.h") * METRES_PER_PX * 0.5;
            volume::Dock {
                left: left.x + volume::WIDTH_M + volume::DEFAULT_SHIFT_LEFT_M + volume::DOCK_GAP_M,
                center_y: centre_y + volume::DEFAULT_DROP_M,
                z,
            }
        });
        self.extra.output_at(vol, u.poses.as_ref(), u.time_ns, &mut out);
        self.pages.output(&self.frame, &mut out);
        if rebuilt {
            out.objects = self.objects();
        }
        // Older hosts with the same ABI version reject the whole output if it contains Sound.
        if !self.extra.page.values.ui_sound_commands {
            out.commands.retain(|command| !matches!(command.kind, CommandKind::Sound { .. }));
        }
        self.full = false;
        (!out.is_empty()).then_some(out)
    }

    fn save(&self) -> StateEnvelope {
        let mut scale = self.scale.clone();
        if self.ui.dragging_slider() {
            scale.release(self.now_ns);
        }
        StateEnvelope {
            version: STATE_VERSION,
            body: ember_proto::encode(&(&self.st, scale, &self.kb.saved)).unwrap_or_default(),
        }
    }

    fn restore(&mut self, s: StateEnvelope) -> Result<(), i32> {
        match s.version {
            1 => {
                self.st = ember_proto::decode(&s.body).map_err(|_| abi::RESTORE_BAD_BYTES)?;
                self.scale = Scale::default();
            }
            2 => (self.st, self.scale) = ember_proto::decode(&s.body).map_err(|_| abi::RESTORE_BAD_BYTES)?,
            3 => {
                let mut kb = keyboard::Saved::default();
                (self.st, self.scale, (kb.open, kb.keymap_json)) = ember_proto::decode(&s.body).map_err(|_| abi::RESTORE_BAD_BYTES)?;
                self.kb.restore(kb);
            }
            STATE_VERSION => {
                let kb: keyboard::Saved;
                (self.st, self.scale, kb) = ember_proto::decode(&s.body).map_err(|_| abi::RESTORE_BAD_BYTES)?;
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
        self.ctl.resend();
        self.pages.resend();
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
ember_proto::export_module!(Dashboard);

#[cfg(test)]
mod tests {
    use super::*;
    use ember_proto::display::Primitive;

    fn items_json() -> String {
        serde_json::json!([
            {"id":"app:org.gnome.Nautilus.desktop","kind":"app","app_id":"org.gnome.Nautilus.desktop","name":"Files","icon":"org.gnome.Nautilus","favorite":true,"running":false,"shown":false,"pending":false,"icon_ok":false},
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

    fn dock_display(out: &Output) -> Option<&ember_proto::display::DisplayList> {
        out.panels.iter().find_map(|p| match p {
            PanelUpdate::Set { desc, .. } => Some(&desc.display),
            PanelUpdate::Display { display, .. } => Some(display),
            _ => None,
        })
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
        assert!(!dl.prims.iter().any(|p| matches!(p, Primitive::Glass { .. })), "no glass behind the rail");
        for icon in ["icon:home", "icon:windows", "icon:keyboard", "icon:power"] {
            assert!(dl.prims.iter().any(|p| matches!(p, Primitive::Image(i) if i.id == icon)), "{icon}");
        }
        assert!(dl.prims.iter().filter(|p| matches!(p, Primitive::Text(_))).count() >= 2, "two initials");
        let [w, h] = dl.size;
        assert!(h > 9.0 * 72.0, "nine rail entries: {h}");
        // 1 mm per px, left of the main area (FEATURES 2.4: 1.6 m wide, centred).
        let PanelUpdate::Set { desc, .. } = &out.panels[0] else {
            panic!("first output sets the panel")
        };
        assert!((desc.width_m - w * 0.001).abs() < 1e-6);
        let Placement::Anchor(pose) = &desc.placement else { panic!() };
        assert!(pose.pos[0] + w * 0.0005 < -0.8, "right edge left of the window: {:?}", pose.pos);
        assert!(out.panels.iter().any(|p| matches!(p, PanelUpdate::Set { id: status::PANEL, .. })), "status row");
        assert!(out.panels.iter().any(|p| matches!(p, PanelUpdate::Set { id: controls::PANEL, .. })), "window controls");
        assert_eq!(out.objects.len(), 12, "ten rail entries and two items");
        // Find the second item's rect from the offered objects and click it.
        let rect = out
            .objects
            .iter()
            .find_map(|o| match o {
                ObjectUpdate::OfferOnPanel { rect, object, .. } if object.id == "win:7" => Some(*rect),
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
            pointer(x, y, PointerKind::Down(Button::Grip)),
            pointer(x, y, PointerKind::Down(Button::Primary)),
            pointer(x, y, PointerKind::Up(Button::Primary)),
        ])).unwrap();
        assert!(panel_set(&opened, settings::PAGE).is_some());

        let (x, y) = d.extra.page.tab_center(settings::Tab::Environment).unwrap();
        let enter = d.update(&ev(vec![ptr(settings::PAGE, x, y, PointerKind::Enter)])).unwrap();
        assert!(enter.commands.iter().any(|c| matches!(c.kind, CommandKind::Haptic { .. })));
        assert!(enter.commands.iter().all(|c| !matches!(c.kind, CommandKind::Sound { .. })));
        assert!(d.extra.page.is_open());

        let tab = d.update(&ev(vec![
            host_with_sound_commands(),
            ptr(settings::PAGE, x, y, PointerKind::Down(Button::Primary)),
            ptr(settings::PAGE, x, y, PointerKind::Up(Button::Primary)),
        ])).unwrap();
        assert_eq!(d.extra.page.tab, settings::Tab::Environment);
        assert!(tab.commands.iter().any(|c| matches!(c.kind, CommandKind::Sound { cue: SoundCue::Click, .. })));
    }

    #[test]
    fn slider_updates_window_geometry_pulses_and_saves_after_release() {
        let mut d = Dashboard::new();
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
        let y = y + h / 2.0;
        let half_knob = d.ctl.ui.dim("slider.knob") / 2.0;
        let track_x = |fraction| x + half_knob + (w - 2.0 * half_knob) * fraction;
        let unity = track_x(0.6);
        let display = ctl.display.clone();
        for width in [d.ui.dim("window_scale.tick_w"), 2.0 * half_knob] {
            assert!(display.prims.iter().any(|p| matches!(p, Primitive::Rect { rect, .. }
                if rect.w == width
                    && (rect.x + rect.w * 0.5 - unity).abs() < 1e-4
                    && (rect.y + rect.h * 0.5 - y).abs() < 1e-4)));
        }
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
        assert_eq!(d.scale.readout(), "0.50×");
        assert!((down.windows.unwrap().panels[0].size_m[0] - initial * 0.5).abs() < 1e-5);
        d.update(&update(15, vec![cptr(track_x(0.3), y, PointerKind::Move)]));
        assert_eq!(d.scale.readout(), "0.75×");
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
        assert_eq!(d.scale.readout(), "1.00×");
        d.update(&update(25, vec![cptr(track_x(0.8), y, PointerKind::Move)]));
        assert_eq!(d.scale.readout(), "1.30×");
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
        assert_eq!(d.scale.readout(), "1.30×");
        let mut reloaded = Dashboard::new();
        reloaded.restore(d.save()).unwrap();
        reloaded.update(&Update::default()).unwrap();
        assert_eq!(reloaded.scale.readout(), "1.30×");

        let mut old = Dashboard::new();
        let old_state = StateEnvelope {
            version: 1,
            body: ember_proto::encode(&d.st).unwrap(),
        };
        old.restore(old_state).unwrap();
        assert_eq!(old.scale.readout(), "1.00×");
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
        assert!((w.panels[0].size_m[0] - 1888.0 * 1.6 / 1920.0).abs() < 1e-4);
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
        d.update(&ev(vec![ptr(DOCK, x, y, PointerKind::Down(Button::Primary)), ptr(DOCK, x, y, PointerKind::Up(Button::Primary))])).unwrap()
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
        let Placement::Anchor(p) = kb.placement else { panic!() };
        assert!(p.pos[1] < d.controls_bottom.unwrap().0, "below the window controls: {:?}", p.pos);
        let lean = Quat::from_array(p.rot).to_euler(glam::EulerRot::XYZ).0.to_degrees();
        assert!((lean + 30.0).abs() < 0.1, "lean {lean}");
        d
    }

    use glam::Quat;
    use ember_proto::Poses;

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
            PanelUpdate::Place { id, placement: Placement::Anchor(p) } if *id == keyboard::KEYBOARD => Some(p.pos),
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
        let Placement::Anchor(p) = panel_set(&out, keyboard::KEYBOARD).unwrap().placement else { panic!() };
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
            PanelUpdate::Place { id, placement: Placement::Anchor(p) } if *id == keyboard::KEYBOARD => Some(*p),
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

    fn menu_rect(d: &Dashboard) -> [f32; 4] {
        let r = d.ui.rect(d.menu_button().expect("menu shown"));
        [r.x, r.y, r.w, r.h]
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
        // In the gutter left of the dock, level with the item.
        let item = out_rect(&mut d, "win:7");
        let m = menu_rect(&d);
        assert!(m[0] + m[2] <= item[0], "left of the item: {m:?} {item:?}");
        assert!((m[1] + m[3] / 2.0 - (item[1] + item[3] / 2.0)).abs() < 1.0, "level: {m:?} {item:?}");
        // Releasing the long press is not a click.
        let (x, y) = centre(item);
        let up = d.update(&at(t + 10, vec![pointer(x, y, PointerKind::Up(Button::Primary))]));
        assert!(bridge_calls(&up).is_empty(), "no ActivateItem after the menu opened");
        assert!(d.menu.is_some());
        // Close.
        let (mx, my) = centre(m);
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
        let m = menu_rect(&d);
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
        let out = d.update(&ev(vec![Event::Theme("[dims]\nrail.cell = 90\n".into())])).unwrap();
        let w1 = dock_display(&out).unwrap().size[0];
        assert!(w1 > w0, "{w1} > {w0}");
        assert!(
            d.update(&ev(vec![Event::Theme("this is not toml [[[".into())])).is_none(),
            "bad theme: no change"
        );
    }
}
