//! Pages in the main area (concept2 rail): All apps, Audio routing (a patch bay), System
//! monitor and Files. A page is a flat sheet over the main window, the size of the window;
//! Home on the rail (or the same entry again) closes it. Data comes from host calls
//! (`apps.list`, `audio.*`, `system.stats`, `files.*`), polled while the page is open.

use ember_proto::{Button, Command, CommandId, CommandKind, Hand, Output, PanelDesc, PanelId, PanelUpdate, Placement, PointerKind, Pose};
use ember_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};
use serde::Deserialize;
use serde_json::{Value, json};

pub const PANEL: PanelId = PanelId(6);
const MM: f32 = 0.001;
const NS: u64 = 1_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Apps,
    Audio,
    Monitor,
    Files,
}

impl Page {
    pub fn title(self) -> &'static str {
        match self {
            Page::Apps => "All apps",
            Page::Audio => "Audio routing",
            Page::Monitor => "System monitor",
            Page::Files => "Files",
        }
    }
    fn poll_ns(self) -> Option<u64> {
        match self {
            Page::Monitor => Some(NS),
            Page::Audio => Some(2 * NS),
            Page::Apps | Page::Files => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct AudioNode {
    pub id: u32,
    pub name: String,
    pub kind: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct AudioGraph {
    pub outputs: Vec<AudioNode>,
    pub inputs: Vec<AudioNode>,
    pub links: Vec<(u32, u32)>,
}

impl AudioGraph {
    pub fn linked(&self, out: u32, inp: u32) -> bool {
        self.links.contains(&(out, inp))
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Folder {
    pub path: String,
    #[serde(default)]
    pub home: bool,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    App(usize),
    Output(u32),
    Input(u32),
    Entry(usize),
    Up,
}

/// What the dashboard does for a page.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Launch an app (`ActivateItem("app:<id>")`); the page closes.
    Launch(String),
    Hover(Hand),
}

pub struct Pages {
    ui: Ui,
    page: Option<Page>,
    targets: Vec<(Id, Target)>,
    apps: Option<Vec<App>>,
    audio: AudioGraph,
    selected_out: Option<u32>,
    stats: Value,
    folder: Option<Folder>,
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
            ui: Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit),
            page: None,
            targets: Vec::new(),
            apps: None,
            audio: AudioGraph::default(),
            selected_out: None,
            stats: Value::Null,
            folder: None,
            pending: Vec::new(),
            next_poll: 0,
            rebuild: true,
            hand: None,
            sent: None,
            size_px: [0.0; 2],
        }
    }

    pub fn set_theme(&mut self, toml: &str) {
        let r = if toml.trim().is_empty() { Ok(self.ui.set_theme(Theme::default())) } else { self.ui.reload_theme(toml) };
        if r.unwrap_or(false) {
            self.rebuild = true;
        }
    }

    pub fn current(&self) -> Option<Page> {
        self.page
    }

    /// Opens `page`, or closes it when it is already open.
    pub fn toggle(&mut self, page: Page) {
        self.page = if self.page == Some(page) { None } else { Some(page) };
        self.next_poll = 0;
        self.rebuild = true;
        if page == Page::Files && self.page.is_some() {
            self.folder = None;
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
        let Some(page) = self.page else { return };
        if now_ns < self.next_poll || !self.pending.is_empty() {
            return;
        }
        let first = self.next_poll == 0;
        self.next_poll = now_ns + page.poll_ns().unwrap_or(NS / 2);
        match page {
            Page::Apps if self.apps.is_none() => self.request(next_id, "apps.list", json!({}), out),
            Page::Audio => self.request(next_id, "audio.graph", json!({}), out),
            Page::Monitor => self.request(next_id, "system.stats", json!({}), out),
            Page::Files if self.folder.is_none() && first => self.request(next_id, "files.list", json!({"path": ""}), out),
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
                let g: AudioGraph = serde_json::from_str(body).unwrap_or_default();
                let c = g != self.audio;
                self.audio = g;
                c
            }
            "system.stats" => {
                self.stats = serde_json::from_str(body).unwrap_or(Value::Null);
                true
            }
            "files.list" => {
                self.folder = serde_json::from_str(body).ok();
                true
            }
            _ => false,
        };
        self.rebuild |= changed;
        true
    }

    fn header(&mut self, root: Id, title: &str) -> Id {
        let ui = &mut self.ui;
        let head = ui.add(root, Div::new().row().items(Align::CENTER).gap(ui.dim("space.md")).margin_ltrb(0.0, 0.0, 0.0, ui.dim("space.lg")));
        ui.label(head, title, "title_small");
        head
    }

    fn bar(ui: &mut Ui, parent: Id, label: &str, value: &str, fraction: Option<f64>, warn: bool) {
        let row = ui.add(parent, Div::new().col().gap(ui.dim("space.xs")).margin_ltrb(0.0, 0.0, 0.0, ui.dim("space.md")));
        let line = ui.add(row, Div::new().row().items(Align::CENTER).gap(ui.dim("space.sm")));
        ui.label(line, label, "label");
        ui.add(line, Div::new().grow(1.0));
        ui.label(line, value, "readout");
        let track = ui.add(row, Div::new().h(8.0).w_pct(1.0).radius(4.0).fill(ui.fill("slider_track")));
        if let Some(f) = fraction {
            let fill = if warn { ui.fill("battery_low") } else { ui.fill("accent") };
            ui.add(track, Div::new().h(8.0).w_pct(f.clamp(0.0, 1.0) as f32).radius(4.0).fill(fill));
        }
    }

    fn build(&mut self) {
        self.rebuild = false;
        self.targets.clear();
        self.ui.clear();
        let Some(page) = self.page else { return };
        let [w, h] = self.size_px;
        let root = self.ui.root();
        let pad = self.ui.dim("space.xl");
        let sheet = self.ui.add(root, Div::new().col().size(w, h).pad(pad).surface(self.ui.theme(), "panel").clip());
        let head = self.header(sheet, page.title());
        let ui = &mut self.ui;
        let inner_w = w - 2.0 * pad;
        match page {
            Page::Apps => match &self.apps {
                None => {
                    ui.label(sheet, "Loading…", "help");
                }
                Some(apps) => {
                    let (scroll, content) = ui.scroll_list(sheet, Div::new().grow(1.0));
                    let _ = scroll;
                    let cell = 150.0;
                    let gap = ui.dim("space.md");
                    let cols = ((inner_w + gap) / (cell + gap)).floor().max(1.0) as u16;
                    let grid = ui.add(content, Div::new().grid(cols, cell, cell, gap));
                    for (i, a) in apps.iter().enumerate() {
                        let c = ui.button(grid, Div::new().col().size(cell, cell).gap(ui.dim("space.sm")).radius(ui.dim("radius.md")));
                        ui.icon(c, &format!("app:{}", a.id), 72.0, None);
                        let name: String = if a.name.chars().count() > 13 { a.name.chars().take(12).chain(['…']).collect() } else { a.name.clone() };
                        ui.label(c, &name, "label");
                        self.targets.push((c, Target::App(i)));
                    }
                }
            },
            Page::Audio => {
                ui.label(head, "Pick an output, then the inputs it should play into", "help");
                let cols = ui.add(sheet, Div::new().row().gap(ui.dim("space.xl")).grow(1.0));
                let col_w = (inner_w - ui.dim("space.xl")) * 0.5;
                let icon = |kind: &str| match kind {
                    "speaker" => "icon:volume",
                    "mic" => "icon:microphone",
                    "app" => "icon:apps",
                    _ => "icon:patchbay",
                };
                for (side, nodes) in [(true, &self.audio.outputs), (false, &self.audio.inputs)] {
                    let col = ui.add(cols, Div::new().col().w(col_w).gap(ui.dim("space.xs")));
                    ui.label(col, if side { "Outputs" } else { "Inputs" }, "heading");
                    let (_, list) = ui.scroll_list(col, Div::new().grow(1.0));
                    for n in nodes.iter() {
                        let lit = if side { self.selected_out == Some(n.id) } else { self.selected_out.is_some_and(|o| self.audio.linked(o, n.id)) };
                        let mut row = Div::new().row().w_pct(1.0).h(ui.dim("row.h")).pad_xy(ui.dim("space.md"), 0.0).gap(ui.dim("space.md")).radius(ui.dim("radius.md"));
                        if lit {
                            row = row.fill(ui.fill("selected_fill"));
                        }
                        let r = ui.button(list, row);
                        ui.icon(r, icon(&n.kind), 26.0, Some("rail_icon"));
                        ui.label(r, &ember_ui::shorten(&n.name, ((col_w - 140.0) / 12.0) as usize), if lit { "label_selected" } else { "label" });
                        ui.add(r, Div::new().grow(1.0));
                        let links = if side { self.audio.links.iter().filter(|l| l.0 == n.id).count() } else { self.audio.links.iter().filter(|l| l.1 == n.id).count() };
                        if !side && lit {
                            ui.icon(r, "icon:check", 22.0, Some("success"));
                        } else if links > 0 {
                            ui.label(r, &format!("{links}"), "readout");
                        }
                        self.targets.push((r, if side { Target::Output(n.id) } else { Target::Input(n.id) }));
                    }
                }
            }
            Page::Monitor => {
                let s = &self.stats;
                let f = |v: &Value| v.as_f64();
                let body = ui.add(sheet, Div::new().col().w(inner_w.min(720.0)));
                let cpu = f(&s["cpu"]);
                Self::bar(ui, body, "Processor", &cpu.map(|c| format!("{c:.0}%")).unwrap_or("…".into()), cpu.map(|c| c / 100.0), cpu.is_some_and(|c| c > 90.0));
                let (mu, mt) = (f(&s["mem_used"]), f(&s["mem_total"]));
                let mem = mu.zip(mt);
                Self::bar(ui, body, "Memory", &mem.map(|(u, t)| format!("{} of {}", gib(u), gib(t))).unwrap_or("…".into()), mem.map(|(u, t)| u / t), mem.is_some_and(|(u, t)| u / t > 0.9));
                if let Some(busy) = f(&s["gpu"]["busy"]) {
                    Self::bar(ui, body, "Graphics", &format!("{busy:.0}%"), Some(busy / 100.0), false);
                }
                if let (Some(u), Some(t)) = (f(&s["gpu"]["vram_used"]), f(&s["gpu"]["vram_total"])) {
                    Self::bar(ui, body, "Video memory", &format!("{} of {}", gib(u), gib(t)), Some(u / t), u / t > 0.9);
                }
                if let Some(temps) = s["temps"].as_array().filter(|t| !t.is_empty()) {
                    let row = ui.add(body, Div::new().row().gap(ui.dim("space.xl")).margin_ltrb(0.0, ui.dim("space.md"), 0.0, 0.0));
                    for t in temps {
                        let c = ui.add(row, Div::new().col());
                        ui.label(c, t["name"].as_str().unwrap_or("?"), "help");
                        let deg = t["c"].as_f64().unwrap_or(0.0);
                        ui.label(c, &format!("{deg:.0} °C"), if deg >= 85.0 { "status_battery_low" } else { "readout" });
                    }
                }
            }
            Page::Files => match &self.folder {
                None => {
                    ui.label(sheet, "Loading…", "help");
                }
                Some(folder) => {
                    if !folder.home {
                        let up = ui.button(head, Div::new().h(40.0).pad_xy(ui.dim("space.md"), 0.0).radius(ui.dim("radius.sm")));
                        ui.icon(up, "icon:arrow-up", 22.0, Some("rail_icon"));
                        self.targets.push((up, Target::Up));
                    }
                    let name = folder.path.rsplit('/').next().unwrap_or("");
                    ui.label(head, if folder.home { "Home" } else { name }, "subtitle");
                    let (_, list) = ui.scroll_list(sheet, Div::new().grow(1.0));
                    let cell = 170.0;
                    let gap = ui.dim("space.md");
                    let cols = ((inner_w + gap) / (cell + gap)).floor().max(1.0) as u16;
                    let grid = ui.add(list, Div::new().grid(cols, cell, 130.0, gap));
                    if folder.entries.is_empty() {
                        ui.label(list, "This folder is empty", "help");
                    }
                    for (i, e) in folder.entries.iter().enumerate() {
                        let c = ui.button(grid, Div::new().col().size(cell, 130.0).gap(ui.dim("space.sm")).radius(ui.dim("radius.md")));
                        ui.icon(c, if e.dir { "icon:folder" } else { "icon:file" }, 52.0, Some("rail_icon"));
                        let name: String = if e.name.chars().count() > 15 { e.name.chars().take(14).chain(['…']).collect() } else { e.name.clone() };
                        ui.label(c, &name, "label");
                        self.targets.push((c, Target::Entry(i)));
                    }
                }
            },
        }
    }

    fn target(&self, id: Id) -> Option<Target> {
        self.targets.iter().find(|(i, _)| *i == id).map(|(_, t)| *t)
    }

    fn clicked(&mut self, t: Target, next_id: &mut u64, out: &mut Output) -> Option<Action> {
        match t {
            Target::App(i) => {
                let id = self.apps.as_ref()?.get(i)?.id.clone();
                self.close();
                return Some(Action::Launch(id));
            }
            Target::Output(o) => {
                self.selected_out = if self.selected_out == Some(o) { None } else { Some(o) };
                self.rebuild = true;
            }
            Target::Input(i) => {
                let o = self.selected_out?;
                let name = if self.audio.linked(o, i) { "audio.disconnect" } else { "audio.connect" };
                self.request(next_id, name, json!({"out": o, "in": i}), out);
                // Show it at once; the next graph poll confirms.
                if name == "audio.connect" {
                    self.audio.links.push((o, i));
                } else {
                    self.audio.links.retain(|l| *l != (o, i));
                }
                self.next_poll = 0;
                self.rebuild = true;
            }
            Target::Entry(i) => {
                let folder = self.folder.as_ref()?;
                let e = folder.entries.get(i)?;
                let path = format!("{}/{}", folder.path.trim_end_matches('/'), e.name);
                if e.dir {
                    self.request(next_id, "files.list", json!({"path": path}), out);
                } else {
                    self.request(next_id, "files.open", json!({"path": path}), out);
                }
            }
            Target::Up => {
                let folder = self.folder.as_ref()?;
                let parent = folder.path.rsplit_once('/').map(|(p, _)| p).filter(|p| !p.is_empty()).unwrap_or("/").to_string();
                self.request(next_id, "files.list", json!({"path": parent}), out);
            }
        }
        None
    }

    pub fn pointer(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind, next_id: &mut u64, out: &mut Output) -> Vec<Action> {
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
                ember_ui::Event::Click(id) => {
                    if let Some(a) = self.target(id).and_then(|t| self.clicked(t, next_id, out)) {
                        actions.push(a);
                    }
                }
                ember_ui::Event::HoverChanged(Some(id)) if self.target(id).is_some() => actions.push(Action::Hover(hand)),
                _ => {}
            }
        }
        actions
    }

    /// The page's panel over the main window (removed when no page is open).
    pub fn output(&mut self, frame: &crate::model::MainFrame, out: &mut Output) {
        if self.page.is_none() {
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
        }
        if self.rebuild {
            self.build();
        }
        let dl = self.ui.update().cloned().or_else(|| self.sent.is_none().then(|| self.ui.current().cloned()).flatten());
        let Some(dsize) = dl.as_ref().map(|d| d.size).or(self.sent.map(|s| s.1)) else { return };
        let m = glam::Vec2::new(dsize[0], dsize[1]) * MM;
        let pose = frame.attach(0.0, 0.0, m, 0.0, 0.0);
        match dl {
            Some(dl) if self.sent.is_none_or(|(_, s)| s != dl.size) => out.panels.push(PanelUpdate::Set {
                id: PANEL,
                desc: PanelDesc { width_m: m.x, placement: Placement::Anchor(pose), display: dl, interactive: true, accepts: Vec::new() },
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
        let frame = crate::model::MainFrame::fallback(1.0);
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
    fn patch_bay_links_and_unlinks() {
        let mut p = Pages::new();
        let frame = crate::model::MainFrame::fallback(1.0);
        let (mut out, mut next) = (Output::default(), 1);
        p.toggle(Page::Audio);
        p.poll(0, &mut next, &mut out);
        ok(&mut p, &out, "audio.graph", r#"{"outputs":[{"id":41,"name":"Player","kind":"app"}],"inputs":[{"id":40,"name":"Speakers","kind":"speaker"},{"id":43,"name":"Headset","kind":"speaker"}],"links":[[41,40]]}"#);
        p.output(&frame, &mut out);
        click(&mut p, Target::Output(41), &mut next, &mut out);
        p.output(&frame, &mut out);
        let mut out = Output::default();
        click(&mut p, Target::Input(43), &mut next, &mut out);
        assert!(out.commands.iter().any(|c| matches!(&c.kind, CommandKind::Host { name, args_json } if name == "audio.connect" && args_json.contains("43"))));
        assert!(p.audio.linked(41, 43));
        p.output(&frame, &mut out);
        let mut out = Output::default();
        click(&mut p, Target::Input(40), &mut next, &mut out);
        assert!(out.commands.iter().any(|c| matches!(&c.kind, CommandKind::Host { name, .. } if name == "audio.disconnect")));
    }

    #[test]
    fn files_navigate_and_open() {
        let mut p = Pages::new();
        let frame = crate::model::MainFrame::fallback(1.0);
        let (mut out, mut next) = (Output::default(), 1);
        p.toggle(Page::Files);
        p.poll(0, &mut next, &mut out);
        ok(&mut p, &out, "files.list", r#"{"path":"/h","home":true,"entries":[{"name":"Music","dir":true},{"name":"a.txt","dir":false}]}"#);
        p.output(&frame, &mut out);
        let mut out = Output::default();
        click(&mut p, Target::Entry(1), &mut next, &mut out);
        assert!(out.commands.iter().any(|c| matches!(&c.kind, CommandKind::Host { name, args_json } if name == "files.open" && args_json.contains("/h/a.txt"))));
        let mut out = Output::default();
        click(&mut p, Target::Entry(0), &mut next, &mut out);
        ok(&mut p, &out, "files.list", r#"{"path":"/h/Music","home":false,"entries":[]}"#);
        p.output(&frame, &mut out);
        let mut out = Output::default();
        click(&mut p, Target::Up, &mut next, &mut out);
        assert!(out.commands.iter().any(|c| matches!(&c.kind, CommandKind::Host { args_json, .. } if args_json.contains("\"/h\""))));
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
        p.output(&crate::model::MainFrame::fallback(1.0), &mut out);
    }
}
