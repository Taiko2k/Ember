//! Host notices: a short title and body shown on a panel straight ahead in the headset
//! (the GNOME extension is missing, a model is not installed, ...). A notice is set and cleared
//! by key, so unrelated causes do not clear each other; the most recently set one is shown.
//! One-shot notices without buttons are a small message level with the dashboard's status row, at
//! the window's right edge, so they never cover what the user is doing.
//!
//! The panel is an ordinary retained panel owned by the host ([`HOST_MODULE`]), drawn by the same
//! underworld-ui renderer as module panels, so [`Notices::sync`] only has to keep `Retained` current.
//!
//! A notice can also carry up to [`MAX_BUTTONS`] buttons and a progress bar. Such a notice is an
//! interactive panel: the app feeds the laser position and trigger to [`Notices::pointer_move`],
//! [`Notices::press`] and [`Notices::release`], and reads the pressed buttons from
//! [`Notices::take_clicks`]. A progress change on an otherwise identical notice updates the bar
//! in place, so a press on a button is not lost to a rebuild.

use underworld_proto::{ModuleId, Output, PanelDesc, PanelId, PanelUpdate, Placement, Pose};
use underworld_ui::{AlignItemsReexport as Align, Div, Event, Fonts, Id, PanelSize, Theme, Ui};

use crate::modules::retained::Retained;

/// Pseudo module id of the host's own panels (real modules count up from 0).
pub const HOST_MODULE: ModuleId = ModuleId(u32::MAX);
pub const PANEL: PanelId = PanelId(1);
pub const PROGRESS_PANEL: PanelId = PanelId(2);

const WIDTH: f32 = 640.0;
const PAD: f32 = 36.0;
/// Width of a one-shot message.
const TOAST_WIDTH: f32 = 420.0;
/// The dashboard module's status row, and the padding around its text (`status.pad`), m.
const STATUS: PanelId = PanelId(4);
const STATUS_PAD_M: f32 = 0.012;
/// Panel px to metres: 640 px is 0.64 m, at the dashboard's distance in front of the head.
const MM: f32 = 0.001;
/// Height above the anchor (head height).
const HEIGHT_M: f32 = 0.0;

/// Most buttons a notice shows. The first three share a row; a fourth sits below them.
pub const MAX_BUTTONS: usize = 4;
/// Buttons per row.
const ROW_BUTTONS: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeButton {
    /// Returned by [`Notices::take_clicks`].
    pub id: String,
    pub label: String,
    /// Small second line ("recommended").
    pub hint: Option<String>,
    /// Drawn with an accent outline.
    pub primary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeProgress {
    /// 0..=1000.
    pub permille: u16,
    /// Line under the bar ("512 / 1600 MB · 12 MB/s").
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
    pub buttons: Vec<NoticeButton>,
    pub progress: Option<NoticeProgress>,
}

impl Notice {
    pub fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self { title: title.into(), body: body.into(), buttons: Vec::new(), progress: None }
    }

    /// Adds a button (ignored past [`MAX_BUTTONS`]).
    pub fn button(mut self, id: &str, label: impl Into<String>, hint: Option<&str>, primary: bool) -> Self {
        if self.buttons.len() < MAX_BUTTONS {
            self.buttons.push(NoticeButton { id: id.into(), label: label.into(), hint: hint.map(str::to_string), primary });
        }
        self
    }

    /// Adds a progress bar at `fraction` (0..=1) with a line of text under it.
    pub fn progress(mut self, fraction: f32, text: impl Into<String>) -> Self {
        self.progress = Some(NoticeProgress { permille: (fraction.clamp(0.0, 1.0) * 1000.0).round() as u16, text: text.into() });
        self
    }

    pub fn is_interactive(&self) -> bool {
        !self.buttons.is_empty()
    }

    /// Same layout (progress aside): the bar can be updated in place.
    fn same_shape(&self, o: &Notice) -> bool {
        self.title == o.title && self.body == o.body && self.buttons == o.buttons && self.progress.is_some() == o.progress.is_some()
    }
}

/// Node ids of the built panel that change after the build.
#[derive(Default)]
struct Built {
    buttons: Vec<(Id, String)>,
    bar_fill: Option<Id>,
    bar_rest: Option<Id>,
    bar_text: Option<Id>,
}

pub struct Notices {
    panel: PanelId,
    /// Newest last; one per key.
    items: Vec<(String, Notice)>,
    /// When a one-shot notice clears itself ([`Notices::set_for`]).
    expiries: Vec<(String, std::time::Instant)>,
    ui: Ui,
    shown: Option<Notice>,
    on_panel: bool,
    /// Whether the panel is the small one-shot form, its height (m), and where it is.
    toast: bool,
    height_m: f32,
    placed: Option<Placement>,
    built: Built,
    /// Laser position on the panel (px), if a laser is on it.
    pointer: Option<(f32, f32)>,
    clicks: Vec<(String, String)>,
}

impl Default for Notices {
    fn default() -> Self {
        Self::new()
    }
}

impl Notices {
    pub fn new() -> Self {
        Self { panel: PANEL, items: Vec::new(), expiries: Vec::new(), ui: Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit), shown: None, on_panel: false, toast: false, height_m: 0.0, placed: None, built: Built::default(), pointer: None, clicks: Vec::new() }
    }

    pub fn dashboard_progress() -> Self {
        Self { panel: PROGRESS_PANEL, ..Self::new() }
    }

    /// The theme the modules got (empty = the built-in one).
    pub fn set_theme(&mut self, toml: &str) {
        let changed = if toml.trim().is_empty() { Ok(self.ui.set_theme(Theme::default())) } else { self.ui.reload_theme(toml) };
        match changed {
            Ok(true) => {
                self.built = Built::default();
                self.shown = None;
            }
            Ok(false) => {}
            Err(e) => log::warn!("[ui] theme rejected for the notices: {e}"),
        }
    }

    /// Shows `notice` under `key` (replacing that key's earlier one, and becoming the visible one).
    pub fn set(&mut self, key: &str, notice: Notice) {
        self.expiries.retain(|(k, _)| k != key);
        self.put(key, notice);
    }

    /// Like [`Notices::set`], and clears itself at `until` (for one-shot events).
    pub fn set_for(&mut self, key: &str, notice: Notice, until: std::time::Instant) {
        self.put(key, notice);
        self.expiries.retain(|(k, _)| k != key);
        self.expiries.push((key.to_string(), until));
    }

    /// Clears the notices whose time is up (call once per frame).
    pub fn expire(&mut self, now: std::time::Instant) {
        let gone: Vec<String> = self.expiries.iter().filter(|(_, t)| now >= *t).map(|(k, _)| k.clone()).collect();
        for k in gone {
            self.clear(&k);
        }
    }

    fn put(&mut self, key: &str, notice: Notice) {
        match self.items.iter().position(|(k, _)| k == key) {
            Some(i) if self.items[i].1 == notice && i + 1 == self.items.len() => return,
            Some(i) => {
                self.items.remove(i);
            }
            None => {}
        }
        self.items.push((key.to_string(), notice));
    }

    pub fn clear(&mut self, key: &str) {
        self.expiries.retain(|(k, _)| k != key);
        self.items.retain(|(k, _)| k != key);
    }

    /// The notice that is on show.
    pub fn current(&self) -> Option<&Notice> {
        self.items.last().map(|(_, n)| n)
    }

    fn current_is_toast(&self) -> bool {
        self.items.last().is_some_and(|(key, n)| !n.is_interactive() && n.progress.is_none() && self.expiries.iter().any(|(k, _)| k == key))
    }

    /// The bottom centre of a card anchored to the dashboard's notification area.
    fn status_anchor(&self, retained: &Retained, dashboard: Option<ModuleId>, notification_top: Option<f32>) -> Option<Pose> {
        let dashboard = dashboard?;
        let status = retained.panels.get(&(dashboard, STATUS))?;
        let Placement::Anchor(pose) = status.desc.placement else { return None };
        // The row starts at the window's left edge; the window is centred on the main area.
        let left = pose.pos[0] - status.desc.width_m * 0.5 + STATUS_PAD_M;
        let mut right = 2.0 * underworld_layout::spec::MAIN_AREA_OFFSET.x - left;
        let bottom = pose.pos[1] - status.height_m() * 0.5 + STATUS_PAD_M;
        let (width, bottom) = if self.panel == PROGRESS_PANEL {
            let status_top = pose.pos[1] + status.height_m() * 0.5;
            let gap = self.ui.dim("notice_progress.gap") * MM;
            let width = self.ui.dim("notice_progress.width");
            for panel in super::module_panels::MEDIA {
                if let Some(media) = retained.panels.get(&(dashboard, panel))
                    && let Placement::Anchor(media_pose) = media.desc.placement
                {
                    right = right.max(media_pose.pos[0] + media.desc.width_m * 0.5 + gap + width * MM);
                }
            }
            (width, status_top.max(notification_top.unwrap_or(status_top)) + gap)
        } else {
            (TOAST_WIDTH, bottom)
        };
        let pos = [right - width * MM * 0.5, bottom, pose.pos[2] + 0.004];
        Some(Pose { pos, rot: pose.rot })
    }

    /// Brings the retained panel in line with the notices (call once per frame; cheap).
    pub fn sync(&mut self, retained: &mut Retained, dashboard: Option<ModuleId>) {
        self.sync_panel(retained, dashboard, None);
    }

    pub fn sync_above_status(&mut self, retained: &mut Retained, dashboard: Option<ModuleId>, notifications: &Self) {
        let notification_top = match notifications.placed {
            Some(Placement::Anchor(pose)) if notifications.on_panel && notifications.toast => Some(pose.pos[1] + notifications.height_m * 0.5),
            _ => None,
        };
        self.sync_panel(retained, dashboard, notification_top);
    }

    fn sync_panel(&mut self, retained: &mut Retained, dashboard: Option<ModuleId>, notification_top: Option<f32>) {
        let toast = self.current_is_toast();
        let status_anchor = (toast || self.panel == PROGRESS_PANEL).then(|| self.status_anchor(retained, dashboard, notification_top)).flatten();
        let want = self.current().filter(|_| self.panel != PROGRESS_PANEL || status_anchor.is_some()).cloned();
        let placement = |height_m| match status_anchor {
            Some(mut pose) => {
                pose.pos[1] += height_m * 0.5;
                Placement::Anchor(pose)
            }
            _ => Placement::Anchor(Pose { pos: [0.0, HEIGHT_M, 0.0], rot: [0.0, 0.0, 0.0, 1.0] }),
        };
        let mut out = Output::default();
        let mut display = None;
        match &want {
            Some(n) if self.on_panel && self.toast == toast && self.shown.as_ref().is_some_and(|s| s.same_shape(n)) => {
                if self.shown.as_ref() != Some(n) {
                    self.update_bar(n);
                }
                display = self.ui.update().cloned();
            }
            Some(n) => {
                self.toast = toast;
                display = Some(if toast { self.build_toast(n) } else { self.build(n) });
            }
            None if self.on_panel => {
                out.panels.push(PanelUpdate::Remove { id: self.panel });
                self.on_panel = false;
                self.pointer = None;
            }
            None => {}
        }
        if let (Some(dl), Some(n)) = (display, &want) {
            self.height_m = dl.size[1] * MM;
            let placement = placement(self.height_m);
            self.placed = Some(placement);
            let desc = PanelDesc {
                width_m: dl.size[0] * MM,
                placement,
                display: dl,
                interactive: n.is_interactive(),
                accepts: Vec::new(),
            };
            out.panels.push(PanelUpdate::Set { id: self.panel, desc });
            self.on_panel = true;
        } else if self.on_panel {
            // The window it stands on may have been resized.
            let placement = placement(self.height_m);
            if self.placed != Some(placement) {
                self.placed = Some(placement);
                out.panels.push(PanelUpdate::Place { id: self.panel, placement });
            }
        }
        if !out.panels.is_empty() {
            let (_, problems) = retained.apply(HOST_MODULE, false, out);
            for p in problems {
                log::error!("[notice] {p}");
            }
        }
        self.shown = want;
    }

    // ---- pointer (the app calls these for a laser on the notice panel)

    /// The laser is at `(x, y)` panel px.
    pub fn pointer_move(&mut self, x: f32, y: f32) {
        if self.pointer == Some((x, y)) {
            return;
        }
        self.pointer = Some((x, y));
        let _ = self.ui.pointer_move(x, y);
    }

    /// No laser on the panel any more.
    pub fn pointer_leave(&mut self) {
        if self.pointer.take().is_some() {
            let _ = self.ui.pointer_leave();
        }
    }

    /// Trigger pressed at `(x, y)`.
    pub fn press(&mut self, x: f32, y: f32) {
        self.pointer = None;
        self.pointer_move(x, y);
        let _ = self.ui.pointer_down();
    }

    /// Trigger released (at `at`, or off the panel): a press that ends on its button is a click.
    pub fn release(&mut self, at: Option<(f32, f32)>) {
        match at {
            Some((x, y)) => self.pointer_move(x, y),
            None => self.pointer_leave(),
        }
        let key = self.items.last().map(|(k, _)| k.clone());
        for e in self.ui.pointer_up() {
            if let (Event::Click(id), Some(key)) = (e, &key) {
                if let Some((_, b)) = self.built.buttons.iter().find(|(i, _)| *i == id) {
                    self.clicks.push((key.clone(), b.clone()));
                }
            }
        }
    }

    /// Buttons pressed since the last call: (notice key, button id).
    pub fn take_clicks(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.clicks)
    }

    fn update_bar(&mut self, n: &Notice) {
        let Some(p) = &n.progress else { return };
        let f = f32::from(p.permille) / 1000.0;
        if let (Some(a), Some(b)) = (self.built.bar_fill, self.built.bar_rest) {
            self.ui.set_style(a, |s| s.flex_grow = f);
            self.ui.set_style(b, |s| s.flex_grow = 1.0 - f);
        }
        if let Some(t) = self.built.bar_text {
            self.ui.set_text(t, &p.text);
        }
    }

    fn build_toast(&mut self, n: &Notice) -> underworld_proto::display::DisplayList {
        self.built = Built::default();
        let ui = &mut self.ui;
        ui.clear();
        let card = Div::new().row().items(Align::CENTER).w(TOAST_WIDTH).pad_xy(ui.dim("space.lg"), ui.dim("space.md")).gap(ui.dim("space.md")).card(ui.theme(), 1.0);
        let root = ui.root();
        let card = ui.add(root, card);
        ui.icon(card, "icon:info", 26.0, Some("primary"));
        let text = ui.add(card, Div::new().col().w(0.0).grow(1.0).gap(2.0));
        for (line, style) in [(&n.title, "card_row"), (&n.body, "card_help")] {
            if !line.is_empty() {
                let style = ui.theme().text_style(style);
                ui.label_styled(text, line, style, 0.0, true);
            }
        }
        self.ui.update().cloned().or_else(|| self.ui.current().cloned()).expect("notice display list")
    }

    fn build(&mut self, n: &Notice) -> underworld_proto::display::DisplayList {
        self.built = Built::default();
        let ui = &mut self.ui;
        ui.clear();
        let (width, pad, gap, title, body) = if self.panel == PROGRESS_PANEL {
            (ui.dim("notice_progress.width"), ui.dim("space.lg"), ui.dim("space.sm"), "card_row", "card_help")
        } else {
            (WIDTH, PAD, 14.0, "title_small", "body")
        };
        let inner = width - 2.0 * pad;
        let root = ui.root();
        let panel = ui.add(root, Div::new().col().w(width).pad(pad).gap(gap).items(Align::FLEX_START).card(ui.theme(), 1.0).radius(ui.dim("radius.xl")));
        let title = ui.theme().text_style(title);
        let body = ui.theme().text_style(body);
        ui.label_styled(panel, &n.title, title, 0.0, true);
        ui.label_styled(panel, &n.body, body, 0.0, true);
        if let Some(p) = &n.progress {
            let f = f32::from(p.permille) / 1000.0;
            let track = ui.fill("slider_track");
            let fill = ui.fill("slider_fill");
            let bar = ui.add(panel, Div::new().row().w(inner).h(10.0).radius(5.0).fill(track).clip());
            self.built.bar_fill = Some(ui.add(bar, Div::new().grow(f).h(10.0).radius(5.0).fill(fill)));
            self.built.bar_rest = Some(ui.add(bar, Div::new().grow(1.0 - f).h(10.0)));
            let help = ui.theme().text_style("help");
            self.built.bar_text = Some(ui.label_styled(panel, &p.text, help, 0.0, false));
        }
        // A fourth button sits alone on a second row.
        for chunk in n.buttons.chunks(ROW_BUTTONS) {
            let row = ui.add(panel, Div::new().row().w(inner).gap(12.0));
            for b in chunk {
                let mut d = Div::new().col().w_pct(0.0).grow(1.0).pad_xy(12.0, 12.0).gap(2.0).radius(ui.dim("radius.md")).fill(ui.fill("button_bg")).items(Align::CENTER);
                if b.primary {
                    d = d.border(2.0, ui.color("accent"));
                }
                let id = ui.button(row, d);
                let label = ui.theme().text_style("button");
                ui.label_styled(id, &b.label, label, 0.5, false);
                if let Some(h) = &b.hint {
                    let help = ui.theme().text_style("help");
                    ui.label_styled(id, h, help, 0.5, false);
                }
                self.built.buttons.push((id, b.id.clone()));
            }
        }
        if let Some((x, y)) = self.pointer {
            let _ = self.ui.pointer_move(x, y);
        }
        self.ui.update().cloned().or_else(|| self.ui.current().cloned()).expect("notice display list")
    }

    /// Centre of button `i` in panel px (tests, and the app's `--aim-at` style checks).
    #[allow(dead_code)]
    pub fn button_center(&mut self, i: usize) -> Option<(f32, f32)> {
        let (id, _) = self.built.buttons.get(i)?;
        self.ui.layout();
        let r = self.ui.rect(*id);
        Some((r.x + r.w * 0.5, r.y + r.h * 0.5))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(t: &str) -> Notice {
        Notice::new(t, "body")
    }

    #[test]
    fn newest_notice_shows_and_clearing_reveals_the_older_one() {
        let mut s = Notices::new();
        assert_eq!(s.current(), None);
        s.set("a", n("A"));
        s.set("b", n("B"));
        assert_eq!(s.current(), Some(&n("B")));
        s.clear("b");
        assert_eq!(s.current(), Some(&n("A")));
        s.clear("a");
        assert_eq!(s.current(), None);
    }

    #[test]
    fn one_shot_notices_expire() {
        let mut s = Notices::new();
        let t0 = std::time::Instant::now();
        s.set("a", n("A"));
        s.set_for("b", n("B"), t0 + std::time::Duration::from_secs(10));
        s.expire(t0 + std::time::Duration::from_secs(9));
        assert_eq!(s.current(), Some(&n("B")));
        s.expire(t0 + std::time::Duration::from_secs(10));
        assert_eq!(s.current(), Some(&n("A")));
        // a plain set makes it permanent again
        s.set_for("b", n("B"), t0);
        s.set("b", n("B2"));
        s.expire(t0 + std::time::Duration::from_secs(99));
        assert_eq!(s.current(), Some(&n("B2")));
    }

    #[test]
    fn setting_a_key_again_replaces_it() {
        let mut s = Notices::new();
        s.set("a", n("A1"));
        s.set("a", n("A2"));
        assert_eq!(s.current(), Some(&n("A2")));
        s.clear("a");
        assert_eq!(s.current(), None);
    }

    #[test]
    fn sync_adds_and_removes_the_panel() {
        let mut s = Notices::new();
        let mut r = Retained::default();
        s.set("a", n("A"));
        s.sync(&mut r, None);
        let p = &r.panels[&(HOST_MODULE, PANEL)];
        assert!(!p.desc.interactive);
        assert!(p.desc.display.size[0] >= WIDTH && p.desc.display.size[1] > 50.0);
        let rev = p.revision;
        s.sync(&mut r, None);
        assert_eq!(r.panels[&(HOST_MODULE, PANEL)].revision, rev);
        s.clear("a");
        s.sync(&mut r, None);
        assert!(r.panels.is_empty());
    }

    fn choice() -> Notice {
        Notice::new("Download?", "body").button("a", "Large", Some("recommended"), true).button("b", "Medium", None, false).button("c", "Small", None, false).button("no", "Not now", None, false)
    }

    #[test]
    fn button_press_and_release_is_a_click_with_the_notice_key() {
        let mut s = Notices::new();
        let mut r = Retained::default();
        s.set("dl", choice());
        s.sync(&mut r, None);
        assert!(r.panels[&(HOST_MODULE, PANEL)].desc.interactive);
        let (x, y) = s.button_center(1).unwrap();
        s.press(x, y);
        s.release(Some((x, y)));
        assert_eq!(s.take_clicks(), vec![("dl".to_string(), "b".to_string())]);
        // the fourth button is on its own row below the first three
        let (x4, y4) = s.button_center(3).unwrap();
        let (_, y1) = s.button_center(0).unwrap();
        assert!(y4 > y1 + 20.0);
        s.press(x4, y4);
        s.release(Some((x4, y4)));
        assert_eq!(s.take_clicks(), vec![("dl".to_string(), "no".to_string())]);
        // pressing a button and releasing off it is not a click; empty space is not a button
        s.press(x, y);
        s.release(None);
        s.press(2.0, 2.0);
        s.release(Some((2.0, 2.0)));
        assert!(s.take_clicks().is_empty());
    }

    #[test]
    fn plain_notices_stay_non_interactive_and_extra_buttons_are_dropped() {
        let n = Notice::new("T", "B").button("1", "1", None, false).button("2", "2", None, false).button("3", "3", None, false).button("4", "4", None, false).button("5", "5", None, false);
        assert_eq!(n.buttons.len(), MAX_BUTTONS);
        assert!(!Notice::new("T", "B").is_interactive());
    }

    #[test]
    fn progress_updates_in_place_so_a_press_survives() {
        let mut s = Notices::new();
        let mut r = Retained::default();
        let n = |f: f32, t: &str| Notice::new("Downloading", "x").progress(f, t).button("cancel", "Cancel", None, false);
        s.set("dl", n(0.1, "1 MB"));
        s.sync(&mut r, None);
        let rev = r.panels[&(HOST_MODULE, PANEL)].revision;
        let (x, y) = s.button_center(0).unwrap();
        s.press(x, y);
        s.set("dl", n(0.5, "500 / 1000 MB"));
        let glyphs = |r: &Retained| r.panels[&(HOST_MODULE, PANEL)].desc.display.prims.iter().filter_map(|p| if let underworld_proto::display::Primitive::Text(t) = p { Some(t.glyphs.len()) } else { None }).collect::<Vec<_>>();
        let before = glyphs(&r);
        s.sync(&mut r, None);
        let p = &r.panels[&(HOST_MODULE, PANEL)];
        assert!(p.revision > rev, "the bar and text changed");
        let _ = p;
        assert_ne!(glyphs(&r), before, "the progress text changed");
        s.release(Some((x, y)));
        assert_eq!(s.take_clicks(), vec![("dl".to_string(), "cancel".to_string())]);
    }

    #[test]
    fn one_shot_notices_are_small_and_stand_at_the_windows_right_edge() {
        let dashboard = ModuleId(3);
        let mut r = Retained::default();
        let mut display = underworld_proto::display::DisplayList::new([500.0, 80.0], 1.0);
        display.prims.clear();
        let status = PanelDesc {
            width_m: 0.5,
            placement: Placement::Anchor(Pose { pos: [-0.5, 0.5, -0.2], rot: [0.0, 0.0, 0.0, 1.0] }),
            display,
            interactive: false,
            accepts: Vec::new(),
        };
        r.apply(dashboard, false, Output { panels: vec![PanelUpdate::Set { id: STATUS, desc: status }], ..Default::default() });
        let mut s = Notices::new();
        let t0 = std::time::Instant::now();
        s.set_for("shot", Notice::new("Screenshot saved", "In your pictures folder."), t0 + std::time::Duration::from_secs(5));
        s.sync(&mut r, Some(dashboard));
        let edge = |r: &Retained| {
            let p = &r.panels[&(HOST_MODULE, PANEL)];
            let Placement::Anchor(pose) = p.desc.placement else { panic!() };
            (pose.pos[0] + p.desc.width_m * 0.5, p.desc.width_m, pose.pos[1])
        };
        let (right, width, y) = edge(&r);
        let left = -0.75 + STATUS_PAD_M;
        assert!((right + left - 2.0 * underworld_layout::spec::MAIN_AREA_OFFSET.x).abs() < 1e-5);
        assert!(width < 0.5 && y > 0.4);
        // It follows the row, and a lasting or clickable notice stays in the middle.
        r.apply(dashboard, false, Output { panels: vec![PanelUpdate::Place { id: STATUS, placement: Placement::Anchor(Pose { pos: [-0.6, 0.5, -0.2], rot: [0.0, 0.0, 0.0, 1.0] }) }], ..Default::default() });
        s.sync(&mut r, Some(dashboard));
        assert!((edge(&r).0 - right - 0.1).abs() < 1e-5);
        s.set_for("dl", choice(), t0 + std::time::Duration::from_secs(5));
        s.sync(&mut r, Some(dashboard));
        assert_eq!(edge(&r).2, HEIGHT_M);
    }
}
