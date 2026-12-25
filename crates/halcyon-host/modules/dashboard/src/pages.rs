//! Pages in the main area (concept2 rail): All apps, Audio routing (a patch bay), System
//! monitor. A page takes the main window's place and size, and floats with no backing panel;
//! Home on the rail (or the same entry again) closes it. Data comes from host calls
//! (`apps.list`, `audio.*`, `system.stats`), polled while the page is open.

use halcyon_l10n::Language;
use halcyon_proto::{Button, Command, CommandId, CommandKind, Hand, Output, PanelDesc, PanelId, PanelUpdate, Placement, PointerKind, Pose};
use halcyon_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};
use serde::Deserialize;
use serde_json::{Value, json};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub const PANEL: PanelId = PanelId(6);
const MM: f32 = 0.001;
use crate::LIFT;
const NS: u64 = 1_000_000_000;

/// All apps grid: cell size, icon size and the characters that fit one line of a name.
const APP_CELL: [f32; 2] = [150.0, 156.0];
const APP_ICON: f32 = 72.0;
const NAME_CHARS: usize = 16;
/// One sample a second: the monitor's graphs show the last minute.
const HISTORY: usize = 60;
const GRAPH_H: f32 = 92.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Apps,
    Audio,
    Monitor,
    /// Drawn by [`crate::files::FilePage`].
    Files,
}

impl Page {
    fn poll_ns(self) -> Option<u64> {
        match self {
            Page::Monitor => Some(NS),
            Page::Audio => Some(NS / 2),
            Page::Apps | Page::Files => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    /// False when the host found no icon: the app's initial is drawn instead.
    #[serde(default = "yes")]
    pub icon_ok: bool,
}

fn yes() -> bool {
    true
}

/// A name on at most two lines. Full-width glyphs use two columns.
pub(crate) fn two_lines(name: &str, columns: usize) -> [String; 2] {
    let name = name.trim();
    if name.width() <= columns {
        return [name.into(), String::new()];
    }
    let end = column_end(name, columns);
    let split = if name.as_bytes().get(end) == Some(&b' ') { Some(end) } else { name[..end].rfind(' ') };
    let (first, rest) = name.split_at(split.filter(|i| *i > 0).unwrap_or(end));
    let rest = rest.trim();
    let second = if rest.width() > columns {
        format!("{}…", &rest[..column_end(rest, columns.saturating_sub(1))])
    } else {
        rest.into()
    };
    [first.trim_end().into(), second]
}

fn column_end(text: &str, columns: usize) -> usize {
    let mut used = 0;
    for (offset, grapheme) in text.grapheme_indices(true) {
        used += grapheme.width();
        if used > columns {
            return offset;
        }
    }
    text.len()
}

/// What a temperature sensor's kernel driver measures, in plain words.
fn sensor_name(driver: &str) -> &'static str {
    match driver {
        "k10temp" | "zenpower" | "coretemp" | "cpu_thermal" => "CPU",
        "amdgpu" | "radeon" | "nouveau" | "nvidia" | "i915" | "xe" => "Graphics card",
        "nvme" | "drivetemp" => "Storage",
        "spd5118" | "jc42" | "ee1004" => "Memory",
        d if d.starts_with("iwlwifi") || d.starts_with("mt7") || d.starts_with("ath") || d.starts_with("rtw") => "Wi-Fi",
        d if d.starts_with("r8") || d.starts_with("igc") || d.starts_with("enp") || d.starts_with("atlantic") => "Network",
        d if d.starts_with("acpi") || d.starts_with("nct") || d.starts_with("it8") || d.starts_with("asus") || d.starts_with("gigabyte") => "Mainboard",
        _ => "Other",
    }
}

/// The hottest reading of each part, in the order the parts first appear.
fn temperatures(temps: &Value) -> Vec<(&'static str, f64)> {
    let mut out: Vec<(&'static str, f64)> = Vec::new();
    for t in temps.as_array().into_iter().flatten() {
        let (Some(driver), Some(c)) = (t["name"].as_str(), t["c"].as_f64()) else { continue };
        let name = sensor_name(driver);
        match out.iter_mut().find(|(n, _)| *n == name) {
            Some((_, hottest)) => *hottest = hottest.max(c),
            None => out.push((name, c)),
        }
    }
    out
}

/// One of the monitor's graphs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Meter {
    Cpu,
    Gpu,
    Memory,
    Vram,
}

impl Meter {
    const ALL: [Meter; 4] = [Meter::Cpu, Meter::Gpu, Meter::Memory, Meter::Vram];
    fn title(self) -> &'static str {
        match self {
            Meter::Cpu => "CPU",
            Meter::Gpu => "Graphics card",
            Meter::Memory => "Memory",
            Meter::Vram => "Graphics memory",
        }
    }
    /// The load, 0..=1.
    fn load(self, s: &Value) -> Option<f64> {
        let part = |used: &Value, total: &Value| used.as_f64().zip(total.as_f64()).filter(|(_, t)| *t > 0.0).map(|(u, t)| u / t);
        match self {
            Meter::Cpu => s["cpu"].as_f64().map(|v| v / 100.0),
            Meter::Gpu => s["gpu"]["busy"].as_f64().map(|v| v / 100.0),
            Meter::Memory => part(&s["mem_used"], &s["mem_total"]),
            Meter::Vram => part(&s["gpu"]["vram_used"], &s["gpu"]["vram_total"]),
        }
    }
    /// The line under the title.
    fn detail(self, s: &Value) -> String {
        let (used, total) = match self {
            Meter::Memory => (&s["mem_used"], &s["mem_total"]),
            Meter::Vram => (&s["gpu"]["vram_used"], &s["gpu"]["vram_total"]),
            Meter::Cpu | Meter::Gpu => return "Last minute".into(),
        };
        used.as_f64().zip(total.as_f64()).map(|(u, t)| format!("{} of {}", gib(u), gib(t))).unwrap_or_default()
    }
}

/// What the dashboard does for a page.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Launch an app (`ActivateItem("app:<id>")`); the page closes.
    Launch(String),
    /// The search field was clicked: show the keyboard.
    Search,
    Hover(Hand),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    App(usize),
    Search,
    ClearSearch,
}

pub struct Pages {
    language: Language,
    ui: Ui,
    page: Option<Page>,
    targets: Vec<(Id, Target)>,
    /// The search text on All apps.
    query: String,
    history: [Vec<f32>; Meter::ALL.len()],
    over_game: bool,
    apps: Option<Vec<App>>,
    patchbay: crate::patchbay::Patchbay,
    pub files: crate::files::FilePage,
    stats: Value,
    pending: Vec<(CommandId, &'static str)>,
    next_poll: u64,
    rebuild: bool,
    hand: Option<Hand>,
    sent: Option<(Pose, [f32; 2])>,
    size_px: [f32; 2],
}

fn host(id: CommandId, name: &str, args: Value) -> Command {
    Command { id, kind: CommandKind::Host { name: name.into(), args_json: args.to_string() } }
}

fn gib(b: f64) -> String {
    format!("{:.1} GiB", b / (1024.0 * 1024.0 * 1024.0))
}

impl Pages {
    pub fn new() -> Self {
        Pages {
            language: Language::En,
            ui: Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit),
            page: None,
            targets: Vec::new(),
            query: String::new(),
            history: Default::default(),
            over_game: false,
            apps: None,
            patchbay: crate::patchbay::Patchbay::new(),
            files: crate::files::FilePage::new(),
            stats: Value::Null,
            pending: Vec::new(),
            next_poll: 0,
            rebuild: true,
            hand: None,
            sent: None,
            size_px: [0.0; 2],
        }
    }

    pub fn set_language(&mut self, language: Language) {
        self.language = language;
        self.rebuild = true;
    }

    pub fn set_theme(&mut self, toml: &str) {
        self.patchbay.set_theme(toml);
        self.files.set_theme(toml);
        let r = if toml.trim().is_empty() { Ok(self.ui.set_theme(Theme::default())) } else { self.ui.reload_theme(toml) };
        if r.unwrap_or(false) {
            self.targets.clear();
            self.rebuild = true;
        }
    }

    pub fn advance_motion(&mut self, dt_ms: f32) {
        self.ui.advance_motion(dt_ms);
        self.files.advance_motion(dt_ms);
    }

    pub fn set_over_game(&mut self, over: bool) {
        self.over_game = over;
        self.rebuild = true;
    }

    pub fn current(&self) -> Option<Page> {
        self.page
    }

    /// Opens `page`, or closes it when it is already open.
    pub fn toggle(&mut self, page: Page) {
        self.page = if self.page == Some(page) { None } else { Some(page) };
        self.query.clear();
        self.history = Default::default();
        self.next_poll = 0;
        self.rebuild = true;
    }

    pub fn open(&mut self, page: Page) {
        if self.page != Some(page) {
            self.toggle(page);
        }
    }

    pub fn close(&mut self) {
        if self.page.take().is_some() {
            self.rebuild = true;
        }
    }

    fn request(&mut self, next_id: &mut u64, name: &'static str, args: Value, out: &mut Output) {
        let id = CommandId(*next_id);
        *next_id += 1;
        self.pending.push((id, name));
        out.commands.push(host(id, name, args));
    }

    /// Asks the host for the open page's data when due.
    pub fn poll(&mut self, now_ns: u64, next_id: &mut u64, out: &mut Output) {
        self.files.now_ns = now_ns;
        let Some(page) = self.page else { return };
        if now_ns < self.next_poll || !self.pending.is_empty() {
            return;
        }
        self.next_poll = now_ns + page.poll_ns().unwrap_or(NS / 2);
        match page {
            Page::Apps if self.apps.is_none() => self.request(next_id, "apps.list", json!({}), out),
            Page::Audio => self.request(next_id, "audio.graph", json!({}), out),
            Page::Monitor => self.request(next_id, "system.stats", json!({}), out),
            _ => {}
        }
    }

    /// A command result; true when it was one of ours.
    pub fn result(&mut self, id: CommandId, body: Option<&str>) -> bool {
        let Some(i) = self.pending.iter().position(|(p, _)| *p == id) else { return false };
        let (_, name) = self.pending.remove(i);
        let Some(body) = body else {
            if name == "apps.list" {
                // Still loading on the host: ask again soon.
                self.next_poll = 1;
            }
            return true;
        };
        let changed = match name {
            "apps.list" => {
                self.apps = serde_json::from_str(body).ok();
                true
            }
            "audio.graph" => {
                self.patchbay.set_graph(body);
                false
            }
            "system.stats" => {
                self.stats = serde_json::from_str(body).unwrap_or(Value::Null);
                for (history, meter) in self.history.iter_mut().zip(Meter::ALL) {
                    if let Some(load) = meter.load(&self.stats) {
                        if history.len() == HISTORY {
                            history.remove(0);
                        }
                        history.push(load as f32);
                    }
                }
                true
            }
            _ => false,
        };
        self.rebuild |= changed;
        true
    }

    /// The apps that match the search, as indices into the full list.
    fn matches(&self) -> Vec<usize> {
        let query = self.query.trim().to_lowercase();
        let apps = self.apps.as_deref().unwrap_or_default();
        apps.iter().enumerate().filter(|(_, a)| a.name.to_lowercase().contains(&query)).map(|(i, _)| i).collect()
    }

    /// A key typed on the VR keyboard while All apps is open. Enter launches the first match.
    pub fn typed(&mut self, key: crate::keyboard::Typed) -> Option<Action> {
        use crate::keyboard::Typed;
        if self.page != Some(Page::Apps) {
            return None;
        }
        self.rebuild = true;
        match key {
            Typed::Text(t) => self.query.push_str(&t),
            Typed::Backspace => {
                self.query.pop();
            }
            Typed::Escape => self.query.clear(),
            Typed::Enter if self.query.trim().is_empty() => {}
            Typed::Enter => {
                let first = self.matches().first().copied()?;
                return self.launch(first);
            }
        }
        None
    }

    fn build(&mut self) {
        self.rebuild = false;
        self.targets.clear();
        self.ui.clear();
        match self.page {
            Some(Page::Apps) => self.build_apps(),
            Some(Page::Monitor) => self.build_monitor(),
            Some(Page::Audio | Page::Files) | None => {}
        }
    }

    fn build_apps(&mut self) {
        let matches = self.matches();
        let smoke = if self.over_game { 1.0 } else { 0.0 };
        let [w, h] = self.size_px;
        let ui = &mut self.ui;
        let pad = (ui.dim("page.pad") / ui.dim("page.width") * w).round();
        let root = ui.root();
        let sheet = ui.add(root, Div::new().col().items(Align::CENTER).size(w, h).pad(pad).gap(ui.dim("space.lg")).clip());
        let field = Div::new().row().items(Align::CENTER).size(440.0_f32.min(w - 2.0 * pad), 52.0).no_shrink()
            .pad_ltrb(ui.dim("space.md"), 0.0, 6.0, 0.0).gap(ui.dim("space.sm") + 2.0)
            .card(ui.theme(), smoke).hover(ui.fill("hover_fill"));
        let field = ui.add(sheet, field);
        self.targets.push((field, Target::Search));
        ui.icon(field, "icon:search", 24.0, Some("text_variant"));
        let text = ui.add(field, Div::new().row().items(Align::CENTER).w(0.0).grow(1.0).clip());
        if self.query.is_empty() {
            ui.label(text, &self.language.text("apps-search"), "help");
        } else {
            ui.label(text, &self.query, "card_row");
            let caret = ui.fill("primary");
            ui.add(text, Div::new().size(2.0, 24.0).margin_ltrb(2.0, 0.0, 0.0, 0.0).fill(caret));
            let clear = ui.button(field, Div::new().size(40.0, 40.0).center().radius(20.0));
            ui.icon(clear, "icon:close", 20.0, Some("text_variant"));
            self.targets.push((clear, Target::ClearSearch));
        }
        let Some(apps) = &self.apps else {
            ui.label(sheet, &self.language.text("apps-loading"), "help");
            return;
        };
        if matches.is_empty() {
            ui.label(sheet, &self.language.text("apps-empty"), "help");
            return;
        }
        let (_, content) = ui.scroll_list(sheet, Div::new().w(w - 2.0 * pad).grow(1.0));
        let gap = ui.dim("space.md");
        let cols = ((w - 2.0 * pad + gap) / (APP_CELL[0] + gap)).floor().max(1.0);
        // Centre the grid on the page.
        let side = ((w - 2.0 * pad - cols * (APP_CELL[0] + gap) + gap) * 0.5).max(0.0);
        let grid = ui.add(content, Div::new().grid(cols as u16, APP_CELL[0], APP_CELL[1], gap).pad_ltrb(side, LIFT, 0.0, LIFT));
        for i in matches {
            let app = &apps[i];
            let cell = Div::new().col().items(Align::CENTER).size(APP_CELL[0], APP_CELL[1]).pad_ltrb(4.0, 14.0, 4.0, 0.0)
                .gap(ui.dim("space.sm")).radius(ui.dim("radius.lg")).hover(ui.fill("hover_fill")).press(ui.fill("press_fill")).lift(LIFT);
            let cell = ui.add(grid, cell);
            if app.icon_ok {
                ui.icon(cell, &format!("app:{}", app.id), APP_ICON, None);
            } else {
                let tile = ui.add(cell, Div::new().size(APP_ICON, APP_ICON).center().no_shrink().radius(ui.dim("radius.lg")).fill(ui.fill("tile_bg")));
                let initial = app.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
                ui.label(tile, &initial, "app_tile_initial");
            }
            let name = ui.add(cell, Div::new().col().items(Align::CENTER));
            for line in two_lines(&app.name, NAME_CHARS).iter().filter(|l| !l.is_empty()) {
                ui.label(name, line, "app_name");
            }
            self.targets.push((cell, Target::App(i)));
        }
    }

    fn build_monitor(&mut self) {
        let smoke = if self.over_game { 1.0 } else { 0.0 };
        let ui = &mut self.ui;
        let (width, pad, gap) = (ui.dim("page.width"), ui.dim("page.pad"), ui.dim("page.gap"));
        let card_w = ((width - 2.0 * pad - gap) * 0.5).floor();
        let root = ui.root();
        let page = ui.add(root, Div::new().col().w(width).pad(pad).gap(gap));
        let s = &self.stats;
        // A machine without a readable graphics card has only the first and third.
        let shown: Vec<(Meter, &Vec<f32>)> = Meter::ALL.into_iter().zip(&self.history)
            .filter(|(m, _)| matches!(m, Meter::Cpu | Meter::Memory) || m.load(s).is_some()).collect();
        for pair in shown.chunks(2) {
            let row = ui.add(page, Div::new().row().gap(gap));
            for (meter, history) in pair {
                let load = meter.load(s);
                let warn = load.is_some_and(|l| l > 0.9) && *meter != Meter::Gpu;
                let card = Div::new().col().w(card_w).pad(ui.dim("space.lg")).gap(ui.dim("space.sm")).card(ui.theme(), smoke);
                let card = ui.add(row, card);
                let head = ui.add(card, Div::new().row().items(Align::CENTER));
                let text = ui.add(head, Div::new().col().w(0.0).grow(1.0).gap(2.0));
                ui.label(text, meter.title(), "card_title");
                ui.label(text, &meter.detail(s), "card_help");
                let mut stat = ui.text_style("stat");
                if warn {
                    stat.color = ui.color("primary");
                }
                ui.label_styled(head, &load.map(|l| format!("{:.0}%", l * 100.0)).unwrap_or("…".into()), stat, 1.0, false);
                let line = ui.color(if warn { "primary" } else { "running" });
                let graph = ui.add(card, Div::new().w_pct(1.0).h(GRAPH_H).no_shrink());
                let rule = ui.fill("card_rule");
                for y in [0.0, GRAPH_H * 0.5, GRAPH_H - 1.0] {
                    ui.add(graph, Div::new().abs(Some(0.0), Some(y), Some(0.0), None).h(1.0).fill(rule.clone()));
                }
                ui.graph(graph, Div::new().abs(Some(0.0), Some(0.0), Some(0.0), Some(0.0)), history, HISTORY, line);
            }
        }
        let temps = temperatures(&s["temps"]);
        if !temps.is_empty() {
            let card = Div::new().row().items(Align::CENTER).pad(ui.dim("space.lg")).gap(ui.dim("space.xl")).card(ui.theme(), smoke);
            let card = ui.add(page, card);
            ui.label(card, "Temperatures", "card_title");
            for (name, c) in temps {
                let part = ui.add(card, Div::new().row().items(Align::CENTER).gap(ui.dim("space.sm")));
                ui.label(part, name, "card_help");
                let mut value = ui.text_style("card_row");
                if c >= 85.0 {
                    value.color = ui.color("primary");
                }
                ui.label_styled(part, &format!("{c:.0} °C"), value, 0.0, false);
            }
        }
    }

    fn target(&self, id: Id) -> Option<Target> {
        self.targets.iter().find(|(i, _)| *i == id).map(|(_, t)| *t)
    }

    fn launch(&mut self, app: usize) -> Option<Action> {
        let id = self.apps.as_ref()?.get(app)?.id.clone();
        self.close();
        Some(Action::Launch(id))
    }

    fn clicked(&mut self, target: Target) -> Option<Action> {
        match target {
            Target::App(i) => self.launch(i),
            Target::Search => Some(Action::Search),
            Target::ClearSearch => {
                self.query.clear();
                self.rebuild = true;
                None
            }
        }
    }

    pub fn pointer(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind, next_id: &mut u64, out: &mut Output) -> Vec<Action> {
        if self.page == Some(Page::Audio) {
            self.patchbay.pointer(hand, x, y, kind, next_id, out);
            return Vec::new();
        }
        if self.page == Some(Page::Files) {
            self.files.pointer(hand, x, y, kind, out);
            return Vec::new();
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
            PointerKind::Up(Button::Primary) => {
                events = if x >= 0.0 { self.ui.pointer_move(x, y) } else { self.ui.pointer_leave() };
                events.extend(self.ui.pointer_up());
            }
            PointerKind::Scroll { dy, .. } => {
                let _ = self.ui.scroll(dy);
            }
            _ => {}
        }
        let mut actions = Vec::new();
        for e in events {
            match e {
                halcyon_ui::Event::Click(id) => {
                    if let Some(a) = self.target(id).and_then(|t| self.clicked(t)) {
                        actions.push(a);
                    }
                }
                halcyon_ui::Event::HoverChanged(Some(id)) if self.target(id).is_some() => actions.push(Action::Hover(hand)),
                _ => {}
            }
        }
        actions
    }

    /// The page's panel over the main window (removed when no page is open).
    pub fn output(&mut self, frame: &crate::model::MainFrame, out: &mut Output) {
        let audio = self.page == Some(Page::Audio);
        let files = self.page == Some(Page::Files);
        self.patchbay.output(audio, frame, out);
        self.files.output(files, frame, out);
        if self.page.is_none() || audio || files {
            if self.sent.take().is_some() {
                out.panels.push(PanelUpdate::Remove { id: PANEL });
                self.ui.clear();
            }
            return;
        }
        let size = [(frame.size.x / MM).round(), (frame.size.y / MM).round()];
        if size != self.size_px {
            self.size_px = size;
            self.rebuild = true;
            self.sent = None;
        }
        if self.rebuild {
            self.build();
        }
        let dl = self.ui.update().cloned().or_else(|| self.sent.is_none().then(|| self.ui.current().cloned()).flatten());
        let Some(dsize) = dl.as_ref().map(|d| d.size).or(self.sent.map(|s| s.1)) else { return };
        let (pose, width_m) = frame.page(dsize);
        match dl {
            Some(dl) if self.sent.is_none_or(|(_, s)| s != dl.size) => out.panels.push(PanelUpdate::Set {
                id: PANEL,
                desc: PanelDesc { width_m, placement: Placement::Anchor(pose), display: dl, interactive: true, accepts: Vec::new() },
            }),
            Some(dl) => out.panels.push(PanelUpdate::Display { id: PANEL, display: dl }),
            None => {}
        }
        if self.sent.is_some_and(|(p, s)| s == dsize && p != pose) {
            out.panels.push(PanelUpdate::Place { id: PANEL, placement: Placement::Anchor(pose) });
        }
        self.sent = Some((pose, dsize));
    }

    pub fn resend(&mut self) {
        self.patchbay.resend();
        self.files.resend();
        self.sent = None;
        self.rebuild = true;
    }

    #[cfg(test)]
    fn centre_of(&mut self, t: Target) -> Option<(f32, f32)> {
        let id = self.targets.iter().find(|(_, x)| *x == t)?.0;
        self.ui.layout();
        let r = self.ui.rect(id);
        Some((r.x + r.w * 0.5, r.y + r.h * 0.5))
    }
}

impl Default for Pages {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(p: &mut Pages, out: &Output, name: &str, body: &str) {
        let id = out.commands.iter().rev().find_map(|c| match &c.kind {
            CommandKind::Host { name: n, .. } if n == name => Some(c.id),
            _ => None,
        });
        assert!(p.result(id.expect(name), Some(body)));
    }

    fn click(p: &mut Pages, t: Target, next: &mut u64, out: &mut Output) -> Vec<Action> {
        let (x, y) = p.centre_of(t).unwrap();
        p.pointer(Hand::Right, x, y, PointerKind::Down(Button::Primary), next, out);
        p.pointer(Hand::Right, x, y, PointerKind::Up(Button::Primary), next, out)
    }

    #[test]
    fn apps_page_lists_and_launches() {
        let mut p = Pages::new();
        let frame = crate::model::MainFrame::default();
        let (mut out, mut next) = (Output::default(), 1);
        p.toggle(Page::Apps);
        p.poll(0, &mut next, &mut out);
        ok(&mut p, &out, "apps.list", r#"[{"id":"a.desktop","name":"Alpha"},{"id":"b.desktop","name":"Beta"}]"#);
        p.output(&frame, &mut out);
        assert!(out.panels.iter().any(|u| matches!(u, PanelUpdate::Set { id: PANEL, .. })));
        let a = click(&mut p, Target::App(1), &mut next, &mut out);
        assert_eq!(a, vec![Action::Launch("b.desktop".into())]);
        assert_eq!(p.current(), None, "launching closes the page");
        let mut out2 = Output::default();
        p.output(&frame, &mut out2);
        assert!(out2.panels.iter().any(|u| matches!(u, PanelUpdate::Remove { id: PANEL })));
    }

    #[test]
    fn monitor_polls_every_second() {
        let mut p = Pages::new();
        let (mut out, mut next) = (Output::default(), 1);
        p.toggle(Page::Monitor);
        p.poll(5, &mut next, &mut out);
        ok(&mut p, &out, "system.stats", r#"{"cpu":12.5,"mem_used":1073741824,"mem_total":4294967296,"gpu":{"busy":40,"vram_used":1,"vram_total":4},"temps":[{"name":"k10temp","c":51.0}]}"#);
        let n = out.commands.len();
        p.poll(NS / 2, &mut next, &mut out);
        assert_eq!(out.commands.len(), n);
        p.poll(NS + 5, &mut next, &mut out);
        assert_eq!(out.commands.len(), n + 1);
        p.output(&crate::model::MainFrame::default(), &mut out);
    }

    #[test]
    fn search_filters_and_enter_launches_the_first_match() {
        use crate::keyboard::Typed;
        let mut p = Pages::new();
        let frame = crate::model::MainFrame::default();
        let (mut out, mut next) = (Output::default(), 1);
        p.toggle(Page::Apps);
        p.poll(0, &mut next, &mut out);
        ok(&mut p, &out, "apps.list", r#"[{"id":"a.desktop","name":"Alpha"},{"id":"b.desktop","name":"Beta","icon_ok":false},{"id":"c.desktop","name":"Better"}]"#);
        p.output(&frame, &mut out);
        assert_eq!(click(&mut p, Target::Search, &mut next, &mut out), vec![Action::Search]);
        for t in ["B", "e", "x"] {
            assert_eq!(p.typed(Typed::Text(t.into())), None);
        }
        assert!(p.matches().is_empty());
        p.typed(Typed::Backspace);
        assert_eq!(p.matches(), [1, 2]);
        p.output(&frame, &mut out);
        assert!(p.centre_of(Target::App(0)).is_none());
        // An app without an icon shows its initial, not an empty picture.
        let images: Vec<_> = p.ui.current().unwrap().prims.iter().filter_map(|x| match x {
            halcyon_ui::display::Primitive::Image(i) if i.id.starts_with("app:") => Some(i.id.clone()),
            _ => None,
        }).collect();
        assert_eq!(images, ["app:c.desktop"]);
        assert_eq!(p.typed(Typed::Enter), Some(Action::Launch("b.desktop".into())));
        assert_eq!(p.current(), None);
    }

    #[test]
    fn names_take_two_lines() {
        assert_eq!(two_lines("Files", 16), ["Files", ""]);
        assert_eq!(two_lines("LibreOffice Impress", 16), ["LibreOffice", "Impress"]);
        assert_eq!(two_lines("Advanced Network Configuration Tool", 16), ["Advanced Network", "Configuration T…"]);
        assert_eq!(two_lines("Supercalifragilistic", 16), ["Supercalifragili", "stic"]);
        assert_eq!(two_lines("日本語の長いファイル名の例です.txt", 16), ["日本語の長いファ", "イル名の例です.…"]);
        assert_eq!(two_lines("か\u{3099}きくけこ", 4), ["か\u{3099}き", "く…"]);

    }

    #[test]
    fn sensors_get_plain_names_and_the_hottest_wins() {
        let temps = json!([{"name": "nvme", "c": 40.0}, {"name": "k10temp", "c": 61.0}, {"name": "nvme", "c": 52.0}, {"name": "amdgpu", "c": 55.0}]);
        assert_eq!(temperatures(&temps), [("Storage", 52.0), ("CPU", 61.0), ("Graphics card", 55.0)]);
    }
}
