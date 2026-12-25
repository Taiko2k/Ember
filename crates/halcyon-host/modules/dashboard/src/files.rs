//! The file manager page, and the large preview beside the file grid. The host keeps the
//! folder: its `Files` signal brings the names and pictures of the files in view, and this asks for
//! others as it scrolls (`files.view`) and for other folders (`files.go`). It never sees a path.
//!
//! What is on the page is offered as objects, so that the host knows what a laser is on. A press on
//! a file goes to the host, which opens it or takes it out; the rest is clicked here.

use halcyon_layout::spec::FILE_SHORTCUTS_RIGHT_PX;
use serde::Deserialize;
use serde_json::json;
use halcyon_proto::{Button, Command, CommandId, CommandKind, Hand, ObjectKind, ObjectRef, Output, PanelDesc, PanelId, PanelUpdate, Placement, PointerKind, Pose, SoundCue};
use halcyon_proto::display::{Fill, Rgba, Shadow};
use halcyon_proto::object::ObjectUpdate;
use halcyon_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, TextStyle, Theme, Ui, shorten};

use crate::model::MainFrame;

pub const PANEL: PanelId = PanelId(22);
pub const PREVIEW: PanelId = PanelId(33);
pub const SIGNAL: &str = "Files";
pub const PREVIEW_SIGNAL: &str = "Preview";
/// The host shows a folder on the page.
pub const OPEN_SIGNAL: &str = "OpenFiles";

const MM: f32 = 0.001;
/// The preview has no plate, and that of the page (`files_plate` in the theme) is very faint: this
/// shadow in the shape of letters and symbols, its colour and blur in px, keeps them legible over a
/// bright sky or window. On the page its colour is `files_halo`.
const HALO: (Rgba, f32) = (Rgba([0, 0, 0, 225]), 3.6);
/// What is closest to the edge of the page has room for its shadow, px.
const EDGE: f32 = 10.0;
/// A shortcut, the bar with the way to the folder, and the line below the files, px.
const PLACE: f32 = FILE_SHORTCUTS_RIGHT_PX - EDGE;
const PLACE_ICON: f32 = 30.0;
const PLACE_GAP: f32 = 6.0;
/// Beside the shortcut of the folder that is shown, as in the system rail.
const MARKER: [f32; 2] = [4.0, 20.0];
const BAR_H: f32 = 48.0;
const FOOT_H: f32 = 26.0;
/// The button for a new folder, at the right end of the bar.
const NEW_W: f32 = 146.0;
const PILL_CHARS: usize = 20;
/// So wide is a character of a pill, at most, and its padding; pills that don't fit are left out.
const PILL_CHAR_W: f32 = 10.0;
const PILL_PAD: f32 = 16.0;

/// A file: the cell is never narrower than this, px.
const CELL_W: f32 = 148.0;
const CELL_H: f32 = 174.0;
const CELL_GAP: f32 = 4.0;
/// Files fade out over so much where there are more above or below, px.
const FADE: f32 = 44.0;
/// How much is left of a file that has an object out in the room.
const OUT: f32 = 0.25;
const PICTURE: f32 = 100.0;
const ICON: f32 = 66.0;
const NAME_CHARS: usize = 16;
/// Rows that are asked for above and below those in view.
const AHEAD: usize = 2;
const BAR_W: f32 = 6.0;
/// Where a drop would go, in the colours that file objects have for it.
const MOVES: &str = "#FF5C54";
const COPIES: &str = "#FFB86B";

/// The thumbstick held for longer than this, s, scrolls faster: by this much with each second, and
/// at most so much. A pause starts over.
const FASTER_AFTER: f32 = 0.7;
const FASTER: f32 = 1.8;
const FASTEST: f32 = 12.0;
const PAUSE_NS: u64 = 120_000_000;

/// The preview floats: there is no plate behind it. Its panel never changes its size, px. The picture
/// stands on a line that is always at the same height, with the name and the facts below, so these
/// stay where they are whatever the file is.
const LARGE: [f32; 2] = [LARGE_PICTURE[0] + 50.0, LARGE_PICTURE[1] + 250.0];
/// The one size to change. The host decodes for it (`FULL` in files/preview.rs, `LARGEST` in
/// film/hover.rs).
const LARGE_SIZE: f32 = 1.2;
const LARGE_PICTURE: [f32; 2] = [560.0 * LARGE_SIZE, 460.0 * LARGE_SIZE];
/// It grows upwards as much as downwards, px.
const LARGE_RISE: f32 = 460.0 * (LARGE_SIZE - 1.0) * 0.5;
/// From the panel's right edge and its top.
const LARGE_PAD: [f32; 2] = [25.0, 18.0];
const LARGE_ICON: f32 = 150.0 * LARGE_SIZE;
/// Between picture, line and name: once above the line, once below.
const LARGE_STEP: f32 = 12.0;
/// Of the corners, for each px of the picture's longer side: the host cuts those of a film too.
const LARGE_CORNER: f32 = 0.022;
/// The text may be this wide beside a narrow picture.
const LARGE_TEXT: f32 = 380.0;
/// Sizes of the name and the facts, px.
const LARGE_NAME: f32 = 20.5;
const LARGE_FACTS: f32 = 15.5;
/// It is turned to the user about its right edge, rad.
const LARGE_YAW: f32 = 0.35;
/// How far the preview's content edge stands in front of the shortcuts, m.
const LARGE_NEAR: f32 = 0.025;
/// From the head to the dashboard's curve, about: what is nearer is made smaller, to look the same.
const LARGE_FROM: f32 = 1.5;
const LARGE_SMALLER: f32 = 1.0 - LARGE_NEAR / LARGE_FROM;
/// The dashboard's height that is level with the eyes, m.
const EYES: f32 = 0.28;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
struct Item {
    name: String,
    /// Size of a file, date of a folder.
    sub: String,
    folder: bool,
    icon: String,
    tint: String,
    image: Option<String>,
    /// It is in a hand.
    out: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
struct Place {
    name: String,
    icon: String,
}

/// The host's `Files` signal.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
struct Listing {
    r#gen: u64,
    visit: u64,
    /// The file to begin with, after a visit.
    start: usize,
    crumbs: Vec<String>,
    places: Vec<Place>,
    place: Option<usize>,
    back: bool,
    forward: bool,
    total: usize,
    folders: usize,
    /// Place of the first of `items` in the folder.
    first: usize,
    items: Vec<Item>,
    message: String,
    /// What a drop would go to: `i3`, `c1`, `p0`, `shown`.
    target: Option<String>,
    moves: bool,
}

impl Listing {
    fn item(&self, i: usize) -> Option<&Item> {
        self.items.get(i.checked_sub(self.first)?)
    }

    /// "3 folders, 12 files".
    fn count(&self) -> String {
        let part = |n: usize, one: &str| match n {
            0 => None,
            1 => Some(format!("1 {one}")),
            n => Some(format!("{n} {one}s")),
        };
        [part(self.folders, "folder"), part(self.total - self.folders.min(self.total), "file")].into_iter().flatten().collect::<Vec<_>>().join(", ")
    }
}

/// How many crumbs are left out after the first one, so that the rest fits into `room` px.
fn left_out(crumbs: &[String], room: f32) -> usize {
    let width = |name: &String| name.chars().count().min(PILL_CHARS + 1) as f32 * PILL_CHAR_W + 2.0 * PILL_PAD + 6.0;
    let mut all: f32 = crumbs.iter().map(width).sum();
    let mut out = 0;
    // The first and the last always stay.
    while all > room && out + 2 < crumbs.len() {
        all -= width(&crumbs[out + 1]);
        if out == 0 {
            all += width(&"…".into());
        }
        out += 1;
    }
    out
}

/// Where the files are, px. The grid never has more nodes than are in view.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Grid {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    columns: usize,
    cell_w: f32,
}

impl Grid {
    fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        let w = w.max(CELL_W);
        let columns = (((w - BAR_W) / (CELL_W + CELL_GAP)) as usize).max(1);
        let cell_w = (w - BAR_W - CELL_GAP) / columns as f32 - CELL_GAP;
        Self { x, y, w, h: h.max(1.0), columns, cell_w }
    }

    fn height(&self, total: usize) -> f32 {
        total.div_ceil(self.columns) as f32 * (CELL_H + CELL_GAP)
    }

    fn most(&self, total: usize) -> f32 {
        (self.height(total) - self.h).max(0.0)
    }

    /// Top left corner of a file in the grid's own px, before scrolling.
    fn at(&self, i: usize) -> [f32; 2] {
        [(i % self.columns) as f32 * (self.cell_w + CELL_GAP), (i / self.columns) as f32 * (CELL_H + CELL_GAP)]
    }

    /// The files in view, with `ahead` more rows on both sides.
    fn view(&self, scroll: f32, total: usize, ahead: usize) -> std::ops::Range<usize> {
        let row = CELL_H + CELL_GAP;
        let first = ((scroll / row).floor() as usize).saturating_sub(ahead);
        let end = ((scroll + self.h) / row).ceil() as usize + ahead;
        (first * self.columns).min(total)..(end * self.columns).min(total)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Item(usize),
    Crumb(usize),
    Place(usize),
    Back,
    Forward,
    New,
}

pub struct FilePage {
    ui: Ui,
    list: Listing,
    targets: Vec<(Id, Target)>,
    /// Moves the files, as they are only built again when others come into view.
    sheet: Option<Id>,
    knob: Option<Id>,
    /// Shows the files, and lets them fade out at its edges.
    port: Option<Id>,
    /// The name of the shortcut that is pointed at.
    tag: Option<(usize, Id)>,
    built: std::ops::Range<usize>,
    grid: Grid,
    scroll: f32,
    /// The visit whose first file was gone to.
    started: u64,
    /// Since when the thumbstick scrolls, and when it last did, ns.
    held: Option<(u64, u64)>,
    pub now_ns: u64,
    asked: Option<(u64, usize, usize)>,
    pointer: Option<(Hand, f32, f32)>,
    offered: Vec<ObjectUpdate>,
    size_px: [f32; 2],
    rebuild: bool,
    sent: Option<(Pose, [f32; 2])>,
}

fn call(name: &str, args: serde_json::Value) -> Command {
    Command { id: CommandId(0), kind: CommandKind::Host { name: name.into(), args_json: args.to_string() } }
}

impl FilePage {
    pub fn new() -> Self {
        Self {
            ui: Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit),
            list: Listing::default(),
            targets: Vec::new(),
            sheet: None,
            knob: None,
            port: None,
            tag: None,
            built: 0..0,
            grid: Grid::new(0.0, 0.0, CELL_W, CELL_H),
            scroll: 0.0,
            started: 0,
            held: None,
            now_ns: 0,
            asked: None,
            pointer: None,
            offered: Vec::new(),
            size_px: [0.0; 2],
            rebuild: true,
            sent: None,
        }
    }

    pub fn set_theme(&mut self, toml: &str) {
        let changed = if toml.trim().is_empty() { self.ui.set_theme(Theme::default()) } else { self.ui.reload_theme(toml).unwrap_or(false) };
        if changed {
            self.targets.clear();
            (self.sheet, self.knob, self.port, self.tag, self.rebuild) = (None, None, None, None, true);
        }
    }

    pub fn advance_motion(&mut self, dt_ms: f32) {
        self.ui.advance_motion(dt_ms);
    }

    /// The host forgot everything: it is all sent again.
    pub fn resend(&mut self) {
        (self.sent, self.asked, self.rebuild) = (None, None, true);
        self.offered.clear();
    }

    pub fn set_list(&mut self, json: &str) -> Result<(), String> {
        let new: Listing = serde_json::from_str(json).map_err(|e| format!("{SIGNAL}: {e}"))?;
        if new == self.list {
            return Ok(());
        }
        let visited = new.visit != self.list.visit;
        self.list = new;
        if visited {
            (self.scroll, self.held) = (0.0, None);
        }
        // The folder is read a little after it was gone to: go to the start once there is one.
        if self.started != self.list.visit && self.list.total > 0 {
            self.started = self.list.visit;
            self.scroll = self.grid.at(self.list.start)[1];
        }
        self.scroll = self.scroll.clamp(0.0, self.grid.most(self.list.total));
        self.rebuild = true;
        Ok(())
    }

    fn scroll_by(&mut self, dy: f32) {
        let began = self.held.filter(|h| self.now_ns.saturating_sub(h.1) < PAUSE_NS).map_or(self.now_ns, |h| h.0);
        self.held = Some((began, self.now_ns));
        let long = self.now_ns.saturating_sub(began) as f32 * 1e-9 - FASTER_AFTER;
        let faster = (1.0 + long.max(0.0) * FASTER).min(FASTEST);
        let to = (self.scroll + dy * faster).clamp(0.0, self.grid.most(self.list.total));
        if to != self.scroll {
            self.scroll = to;
            if self.grid.view(self.scroll, self.list.total, 0) == self.built { self.slide() } else { self.rebuild = true }
        }
    }

    fn knob_place(&self) -> Option<(f32, f32)> {
        let most = self.grid.most(self.list.total);
        let long = (self.grid.h * self.grid.h / self.grid.height(self.list.total)).max(36.0);
        (most > 0.0).then(|| (self.scroll / most * (self.grid.h - long), long))
    }

    /// The same files, further up or down.
    fn slide(&mut self) {
        if let Some(sheet) = self.sheet {
            self.ui.set_top(sheet, -self.scroll);
        }
        if let (Some(knob), Some((y, _))) = (self.knob, self.knob_place()) {
            self.ui.set_top(knob, y);
        }
        if let Some(port) = self.port {
            self.ui.set_fade(port, self.fade());
        }
        self.point();
    }

    /// Nothing fades at an end of the folder.
    fn fade(&self) -> [f32; 2] {
        [self.scroll, self.grid.most(self.list.total) - self.scroll].map(|more| more.clamp(0.0, FADE))
    }

    /// The name beside the shortcut that is pointed at. It takes no laser itself.
    fn name_place(&mut self) {
        let want = self.ui.hovered().and_then(|id| self.targets.iter().find(|t| t.0 == id)).and_then(|t| if let Target::Place(i) = t.1 { Some((i, t.0)) } else { None });
        if self.tag.map(|t| t.0) == want.map(|w| w.0) {
            return;
        }
        if let Some((_, tag)) = self.tag.take() {
            self.ui.remove(tag);
        }
        let Some((i, id)) = want else { return };
        self.ui.layout();
        let (r, root) = (self.ui.rect(id), self.ui.root());
        let place = Div::new().abs(Some(r.x + r.w + PLACE_GAP), Some(r.y + (r.h - crate::TIP_H) * 0.5), None, None);
        self.tag = Some((i, crate::tooltip(&mut self.ui, root, place, &self.list.places[i].name)));
    }

    /// Other things are under a laser that hasn't moved.
    fn point(&mut self) {
        if let Some((_, x, y)) = self.pointer {
            self.ui.layout();
            self.ui.pointer_move(x, y);
        }
    }

    fn lit(&self, name: &str) -> bool {
        self.list.target.as_deref() == Some(name)
    }

    fn build(&mut self) {
        self.rebuild = false;
        self.targets.clear();
        let [w, h] = self.size_px;
        let glow = self.ui.color(if self.list.moves { MOVES } else { COPIES });
        let gap = self.ui.dim("space.md");
        let left = EDGE + PLACE + gap;
        let top = EDGE + BAR_H + gap * 0.5;
        self.grid = Grid::new(left, top, w - left - EDGE, h - top - FOOT_H - gap * 0.5 - EDGE);
        self.scroll = self.scroll.clamp(0.0, self.grid.most(self.list.total));
        let (grid, scroll) = (self.grid, self.scroll);
        let (shown_lit, fade) = (self.lit("shown"), self.fade());
        self.tag = None;
        let ui = &mut self.ui;
        ui.set_halo(Some((ui.color("files_halo"), HALO.1)));
        ui.clear();
        let root = ui.root();
        // One faint sheet behind all of it. Not of glass: that is drawn again whenever the head moves.
        // It comes first and is as large as the page, so that it stays when the shortcuts fade.
        let (rim, color) = if shown_lit { (2.0, glow) } else { (1.0, ui.color("files_plate_rim")) };
        let plate = Div::new().size(w, h).radius(ui.dim("radius.lg")).fill(ui.fill("files_plate")).border(rim, color);
        let page = ui.add(root, plate);

        // Shortcuts.
        let side = ui.add(page, Div::new().abs(Some(EDGE), Some(EDGE), None, None).col().w(PLACE).gap(PLACE_GAP));
        for (i, p) in self.list.places.iter().enumerate() {
            let active = self.list.place == Some(i);
            let mut spot = Div::new().size(PLACE, PLACE).no_shrink().center().radius(PLACE * 0.5)
                .hover(ui.fill("hover_fill")).press(ui.fill("press_fill")).lift(crate::LIFT);
            if self.list.target.as_deref() == Some(&format!("p{i}")[..]) {
                spot = spot.border(3.0, glow);
            }
            let spot = ui.add(side, spot);
            ui.icon(spot, &p.icon, PLACE_ICON, Some(if active { "rail_icon_active" } else { "rail_icon" }));
            if active {
                let mark = Div::new().abs(None, Some((PLACE - MARKER[1]) * 0.5), Some(0.0), None).size(MARKER[0], MARKER[1]).radius(MARKER[0] * 0.5);
                ui.add(spot, mark.fill(ui.fill("rail_icon_active")));
            }
            self.targets.push((spot, Target::Place(i)));
        }

        // Back, forward, and the way here.
        let bar = ui.add(page, Div::new().abs(Some(grid.x), Some(EDGE), None, None).row().items(Align::CENTER).size(grid.w, BAR_H).gap(6.0));
        for (icon, target, on) in [("icon:chevron-left", Target::Back, self.list.back), ("icon:chevron-right", Target::Forward, self.list.forward)] {
            let mut b = Div::new().size(BAR_H, BAR_H).no_shrink().center().radius(BAR_H * 0.5);
            if on {
                b = b.hover(ui.fill("hover_fill")).press(ui.fill("press_fill"));
            }
            let b = ui.add(bar, b);
            ui.icon(b, icon, 24.0, Some(if on { "text" } else { "#E9EEF566" }));
            if on {
                self.targets.push((b, target));
            }
        }
        let out = left_out(&self.list.crumbs, grid.w - 2.0 * (BAR_H + 6.0) - NEW_W - 6.0);
        for (i, name) in self.list.crumbs.iter().enumerate() {
            // The dots stand for the last one that is left out.
            if i > 0 && i < out {
                continue;
            }
            let name = if out > 0 && i == out { "…".to_string() } else { shorten(name, PILL_CHARS) };
            let last = i + 1 == self.list.crumbs.len();
            let mut pill = Div::new().row().items(Align::CENTER).h(40.0).no_shrink().pad_xy(PILL_PAD, 0.0).radius(20.0)
                .fill(ui.fill(if last { "hover_fill_strong" } else { "hover_fill" })).hover(ui.fill("press_fill")).press(ui.fill("press_fill"));
            if self.list.target.as_deref() == Some(&format!("c{i}")[..]) || last && shown_lit {
                pill = pill.border(3.0, glow);
            }
            let pill = ui.add(bar, pill);
            ui.label(pill, &name, if last { "label_selected" } else { "label" });
            self.targets.push((pill, Target::Crumb(i)));
        }
        let new = Div::new().abs(None, Some(4.0), Some(0.0), None).row().center().gap(8.0).size(NEW_W, 40.0).radius(20.0)
            .fill(ui.fill("hover_fill")).hover(ui.fill("press_fill")).press(ui.fill("press_fill"));
        let new = ui.add(bar, new);
        ui.icon(new, "file:folder-new", 22.0, Some("text"));
        ui.label(new, "New folder", "label");
        self.targets.push((new, Target::New));

        // The files: only those in view.
        let port = ui.add(page, Div::new().abs(Some(grid.x), Some(grid.y), None, None).size(grid.w, grid.h).clip());
        ui.set_fade(port, fade);
        self.port = Some(port);
        (self.sheet, self.knob) = (None, None);
        self.built = grid.view(scroll, self.list.total, 0);
        if self.list.total > 0 {
            let sheet = ui.add(port, Div::new().abs(Some(0.0), Some(-scroll), None, None).size(grid.w, grid.height(self.list.total)));
            self.sheet = Some(sheet);
            // Lighter than on a card.
            let quiet = TextStyle { color: ui.color("secondary"), ..ui.text_style("media_time") };
            for i in self.built.clone() {
                let [x, y] = grid.at(i);
                let mut cell = Div::new().abs(Some(x), Some(y), None, None).col().items(Align::CENTER).size(grid.cell_w, CELL_H).pad_xy(4.0, 6.0).gap(1.0).radius(ui.dim("radius.lg"));
                let Some(item) = self.list.item(i) else {
                    // Its name is on its way.
                    ui.add(sheet, cell);
                    continue;
                };
                cell = cell.hover(ui.fill("hover_fill")).press(ui.fill("press_fill"));
                if self.list.target.as_deref() == Some(&format!("i{i}")[..]) {
                    cell = cell.border(3.0, glow).fill(ui.fill("hover_fill"));
                }
                let cell = ui.add(sheet, cell);
                let top = ui.add(cell, Div::new().size(PICTURE, PICTURE).no_shrink().center());
                let left = if item.out { OUT } else { 1.0 };
                let faint = |c: Rgba| { let [r, g, b, a] = c.with_alpha(left).0; format!("#{r:02X}{g:02X}{b:02X}{a:02X}") };
                match &item.image {
                    // A tint only makes a picture see-through.
                    Some(id) => ui.icon(top, id, PICTURE, item.out.then(|| faint(Rgba([255; 4]))).as_deref()),
                    None => {
                        let tint = faint(ui.color(&item.tint));
                        ui.icon(top, &item.icon, ICON, Some(&tint))
                    }
                };
                let (name, sub) = (ui.text_style("app_name"), quiet.clone());
                let name = TextStyle { color: name.color.with_alpha(left), ..name };
                let sub = TextStyle { color: sub.color.with_alpha(left), ..sub };
                for line in crate::pages::two_lines(&item.name, NAME_CHARS).iter().filter(|l| !l.is_empty()) {
                    ui.label_styled(cell, line, name.clone(), 0.0, false);
                }
                ui.label_styled(cell, &item.sub, sub, 0.0, false);
                self.targets.push((cell, Target::Item(i)));
            }
        } else if !self.list.message.is_empty() {
            let middle = ui.add(port, Div::new().size(grid.w, grid.h).col().center().gap(14.0));
            ui.icon(middle, "file:folder", 64.0, Some("secondary"));
            ui.label(middle, &self.list.message, "help");
        }
        if let Some((y, long)) = self.knob_place() {
            let fill = self.ui.fill("scrollbar");
            let track = self.ui.add(page, Div::new().abs(Some(grid.x + grid.w - BAR_W), Some(grid.y), None, None).size(BAR_W, grid.h));
            self.knob = Some(self.ui.add(track, Div::new().abs(None, Some(y), Some(0.0), None).size(BAR_W, long).radius(BAR_W * 0.5).fill(fill)));
        }
        let ui = &mut self.ui;
        let foot = ui.add(page, Div::new().abs(Some(grid.x), None, None, Some(EDGE)).row().items(Align::CENTER).size(grid.w, FOOT_H));
        let quiet = TextStyle { color: ui.color("secondary"), ..ui.text_style("media_time") };
        ui.label_styled(foot, &self.list.count(), quiet, 0.0, false);
        self.point();
    }

    fn target_at(&self, id: Option<Id>) -> Option<Target> {
        self.targets.iter().find(|t| Some(t.0) == id).map(|t| t.1)
    }

    pub fn pointer(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind, out: &mut Output) {
        let events = match kind {
            PointerKind::Enter | PointerKind::Move => {
                self.pointer = Some((hand, x, y));
                self.ui.pointer_move(x, y)
            }
            PointerKind::Leave if self.pointer.is_none_or(|p| p.0 == hand) => {
                self.pointer = None;
                self.ui.pointer_leave()
            }
            PointerKind::Down(Button::Primary) => {
                self.pointer = Some((hand, x, y));
                let mut events = self.ui.pointer_move(x, y);
                events.extend(self.ui.pointer_down());
                events
            }
            PointerKind::Up(Button::Primary) => {
                let mut events = if x >= 0.0 { self.ui.pointer_move(x, y) } else { self.ui.pointer_leave() };
                events.extend(self.ui.pointer_up());
                events
            }
            PointerKind::Scroll { dy, .. } => return self.scroll_by(dy),
            _ => return,
        };
        let sound = |out: &mut Output, cue| out.commands.push(Command { id: CommandId(0), kind: CommandKind::Sound { hand, cue } });
        for e in events {
            match e {
                halcyon_ui::Event::Click(id) => {
                    let to = match self.target_at(Some(id)) {
                        Some(Target::Back) => "back".into(),
                        Some(Target::Forward) => "forward".into(),
                        Some(Target::Crumb(i)) => format!("c{i}"),
                        Some(Target::Place(i)) => format!("p{i}"),
                        Some(Target::New) => {
                            sound(out, SoundCue::Click);
                            let hand = if hand == Hand::Left { 0 } else { 1 };
                            out.commands.push(call("files.new", json!({ "visit": self.list.visit, "hand": hand })));
                            continue;
                        }
                        // The host sees to those.
                        Some(Target::Item(_)) | None => continue,
                    };
                    sound(out, SoundCue::Click);
                    out.commands.push(call("files.go", json!({ "visit": self.list.visit, "to": to })));
                }
                halcyon_ui::Event::HoverChanged(Some(id)) if self.target_at(Some(id)).is_some() => sound(out, SoundCue::Hover),
                _ => {}
            }
        }
    }

    /// The parts of the page that a laser can be on. Names are not in there: context goes to agents.
    fn objects(&mut self) -> Vec<ObjectUpdate> {
        self.ui.layout();
        let g = self.grid;
        self.targets.iter().filter_map(|(id, target)| {
            let r = self.ui.rect(*id);
            let (mut top, mut bottom) = (r.y, r.y + r.h);
            let (id, label) = match target {
                Target::Item(i) => {
                    // Only the part in view.
                    (top, bottom) = (top.max(g.y), bottom.min(g.y + g.h));
                    let folder = self.list.item(*i).is_some_and(|i| i.folder);
                    (format!("files:i:{}:{i}", self.list.r#gen), if folder { "a folder" } else { "a file" })
                }
                Target::Crumb(i) => (format!("files:c:{}:{i}", self.list.visit), "a folder on the way here"),
                Target::Place(i) => (format!("files:p:{}:{i}", self.list.visit), "a shortcut"),
                Target::Back => ("files:back".into(), "back"),
                Target::Forward => ("files:forward".into(), "forward"),
                Target::New => ("files:new".into(), "new folder"),
            };
            (bottom > top).then(|| ObjectUpdate::OfferOnPanel {
                panel: PANEL,
                rect: [r.x, top, r.w, bottom - top],
                object: ObjectRef { kind: ObjectKind::Other("control".into()), id, label: format!("file manager / {label}") },
            })
        }).collect()
    }

    fn offer(&mut self, now: Vec<ObjectUpdate>, out: &mut Output) {
        fn object(u: &ObjectUpdate) -> Option<&ObjectRef> {
            if let ObjectUpdate::OfferOnPanel { object, .. } = u { Some(object) } else { None }
        }
        let kept: std::collections::HashSet<&str> = now.iter().filter_map(object).map(|o| o.id.as_str()).collect();
        let gone = self.offered.iter().filter_map(object).filter(|o| !kept.contains(o.id.as_str()));
        out.objects.extend(gone.map(|o| ObjectUpdate::Withdraw { object: o.clone() }));
        out.objects.extend(now.iter().filter(|u| !self.offered.contains(u)).cloned());
        self.offered = now;
    }

    pub fn output(&mut self, open: bool, frame: &MainFrame, out: &mut Output) {
        if !open {
            if self.sent.take().is_some() {
                out.panels.push(PanelUpdate::Remove { id: PANEL });
                self.offer(Vec::new(), out);
                self.ui.clear();
                self.targets.clear();
                (self.sheet, self.knob, self.port, self.tag) = (None, None, None, None);
                (self.pointer, self.asked, self.held) = (None, None, None);
                self.rebuild = true;
            }
            return;
        }
        let size = [(frame.size.x / MM).round().max(750.0), (frame.size.y / MM).round()];
        if size != self.size_px {
            (self.size_px, self.sent, self.rebuild) = (size, None, true);
        }
        if self.rebuild {
            self.build();
        }
        self.name_place();
        let display = self.ui.update().cloned().or_else(|| self.sent.is_none().then(|| self.ui.current().cloned()).flatten());
        let (pose, width_m) = frame.page(size);
        let placement = Placement::Anchor(pose);
        if let Some(display) = display {
            let objects = self.objects();
            self.offer(objects, out);
            out.panels.push(if self.sent.is_none() {
                PanelUpdate::Set { id: PANEL, desc: PanelDesc { width_m, placement, display, interactive: true, accepts: Vec::new() } }
            } else {
                PanelUpdate::Display { id: PANEL, display }
            });
        }
        if self.sent.is_some_and(|s| s.0 != pose) {
            out.panels.push(PanelUpdate::Place { id: PANEL, placement });
        }
        self.sent = Some((pose, size));
        let view = self.grid.view(self.scroll, self.list.total, AHEAD);
        let ask = (self.list.r#gen, view.start, view.len());
        if self.list.total > 0 && self.asked != Some(ask) {
            self.asked = Some(ask);
            out.commands.push(call("files.view", json!({ "gen": ask.0, "first": ask.1, "count": ask.2 })));
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Image {
    id: String,
    w: f32,
    h: f32,
    /// It only keeps the place: the host lays a film of another shape over it.
    #[serde(default)]
    hidden: bool,
}

/// The host's `Preview` signal; an empty one takes the preview away.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct File {
    name: String,
    label: String,
    size: String,
    date: String,
    icon: String,
    tint: String,
    image: Option<Image>,
    /// It may still get a picture.
    pending: bool,
    /// A video, which the host plays in the picture's place, or a sound file. How far it is (0 to 1),
    /// and how long.
    film: bool,
    part: f32,
    length: Option<String>,
}

/// The large preview: the picture of a file, or its icon, and what is known about it.
pub struct Preview {
    ui: Ui,
    file: Option<File>,
    rebuild: bool,
    sent: Option<Pose>,
}

impl Default for Preview {
    fn default() -> Self {
        let ui = Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit);
        Self { ui, file: None, rebuild: true, sent: None }
    }
}

impl Preview {
    pub fn set_theme(&mut self, toml: &str) {
        let changed = if toml.trim().is_empty() { self.ui.set_theme(Theme::default()) } else { self.ui.reload_theme(toml).unwrap_or(false) };
        self.rebuild |= changed;
    }

    pub fn resend(&mut self) {
        (self.sent, self.rebuild) = (None, true);
    }

    pub fn set_file(&mut self, json: &str) -> Result<(), String> {
        let new: File = serde_json::from_str(json).map_err(|e| format!("{PREVIEW_SIGNAL}: {e}"))?;
        let new = Some(new).filter(|f| !f.name.is_empty());
        self.rebuild |= new != self.file;
        self.file = new;
        Ok(())
    }

    fn build(&mut self) {
        self.rebuild = false;
        let Some(f) = &self.file else { return };
        let ui = &mut self.ui;
        ui.set_halo(Some(HALO));
        ui.clear();
        // All along the edge next to the icons.
        let side = Align::FLEX_END;
        let (root, [pad, top]) = (ui.root(), LARGE_PAD);
        let panel = ui.add(root, Div::new().size(LARGE[0], LARGE[1]).col().items(Align::FLEX_END).pad_ltrb(0.0, top, pad, 0.0));
        let column = ui.add(panel, Div::new().w(LARGE_PICTURE[0]).col().items(side).no_shrink());
        let area = ui.add(column, Div::new().size(LARGE_PICTURE[0], LARGE_PICTURE[1]).no_shrink().col().items(side));
        ui.add(area, Div::new().grow(1.0));
        let picture = f.image.as_ref().filter(|i| i.w > 0.0 && i.h > 0.0).map(|i| {
            let k = (LARGE_PICTURE[0] / i.w).min(LARGE_PICTURE[1] / i.h);
            (i, i.w * k, i.h * k)
        });
        if let Some((image, w, h)) = picture {
            // Images are fitted into the middle of a square.
            let long = w.max(h);
            let frame = ui.add(area, Div::new().size(w, h).no_shrink().clip().radius(long * LARGE_CORNER));
            let middle = ui.add(frame, Div::new().abs(Some((w - long) * 0.5), Some((h - long) * 0.5), None, None).size(long, long));
            ui.icon(middle, &image.id, long, image.hidden.then_some("#00000000"));
        } else {
            // One that is still being read shows nothing, instead of an icon for a moment.
            ui.icon(area, &f.icon, LARGE_ICON, Some(if f.pending { "#00000000" } else { &f.tint }));
        }
        // Always there, so that nothing moves when a film starts.
        let w = picture.map_or(LARGE_ICON, |p| p.1);
        let line = ui.add(column, Div::new().size(w, 3.0).no_shrink().margin_xy(0.0, LARGE_STEP));
        if f.film && f.part > 0.0 {
            let color = |c: &str| Fill::Solid(Rgba::from_hex(c).unwrap());
            ui.set_fill(line, Some(color("#FFFFFF38")));
            let shade = Shadow { offset: [0.0; 2], blur: HALO.1, spread: 1.0, color: HALO.0 };
            ui.add(line, Div::new().abs(Some(0.0), Some(0.0), None, None).size(w, 3.0).shadow(shade));
            ui.add(line, Div::new().size(w * f.part.min(1.0), 3.0).fill(color(COPIES)));
        }
        let text = ui.add(column, Div::new().col().items(side).no_shrink().gap(LARGE_STEP / 3.0));
        // A film without a still picture gets no narrower text when it starts.
        let own = picture.filter(|p| p.0.id != f.icon).map_or(LARGE_PICTURE[0], |p| p.1);
        let room = own.max(LARGE_TEXT);
        for line in crate::pages::two_lines(&f.name, (room / 12.0) as usize).iter().filter(|l| !l.is_empty()) {
            let style = TextStyle { size: LARGE_NAME, ..ui.text_style("row_title") };
            ui.label_styled(text, line, style, 0.0, false);
        }
        // Until the length of a film is known, its place is kept.
        let length = f.length.as_deref().unwrap_or(if f.film { "–:––" } else { "" });
        let day = f.date.split(',').next().filter(|_| (!f.film || f.icon == "file:audio") && own >= 420.0).unwrap_or_default();
        let facts: Vec<&str> = [&f.label, length, &f.size, day].into_iter().filter(|s| !s.is_empty()).collect();
        let style = TextStyle { color: ui.text_style("row_title").color.with_alpha(0.92), weight: 500, size: LARGE_FACTS, ..ui.text_style("help") };
        ui.label_styled(text, &facts.join("  ·  "), style, 0.0, false);
    }

    fn pose(frame: &MainFrame) -> Pose {
        let anchor = frame.attach(frame.left() + FILE_SHORTCUTS_RIGHT_PX * MM, frame.top() - EDGE * MM, glam::Vec2::ZERO, 0.0, 0.0);
        let half = (LARGE[0] * 0.5 - LARGE_PAD[0]) * MM * LARGE_SMALLER;
        let (sin, cos) = LARGE_YAW.sin_cos();
        let [x, y, z] = anchor.pos;
        let y = EYES + (y + (LARGE_RISE - LARGE[1] * 0.5) * MM - EYES) * LARGE_SMALLER;
        let pos = [x - half * cos, y, z + half * sin + LARGE_NEAR];
        Pose { pos, rot: glam::Quat::from_rotation_y(LARGE_YAW).to_array() }
    }

    pub fn output(&mut self, frame: &MainFrame, out: &mut Output) {
        if self.file.is_none() {
            if self.sent.take().is_some() {
                out.panels.push(PanelUpdate::Remove { id: PREVIEW });
            }
            return;
        }
        if self.rebuild {
            self.build();
        }
        let pose = Self::pose(frame);
        let placement = Placement::Anchor(pose);
        let display = self.ui.update().cloned().or_else(|| self.sent.is_none().then(|| self.ui.current().cloned()).flatten());
        match display {
            Some(display) if self.sent.is_none() => {
                out.panels.push(PanelUpdate::Set { id: PREVIEW, desc: PanelDesc { width_m: LARGE[0] * MM * LARGE_SMALLER, placement, display, interactive: false, accepts: Vec::new() } });
            }
            display => {
                out.panels.extend(display.map(|display| PanelUpdate::Display { id: PREVIEW, display }));
                if self.sent.is_some_and(|s| s != pose) {
                    out.panels.push(PanelUpdate::Place { id: PREVIEW, placement });
                }
            }
        }
        self.sent = Some(pose);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(visit: u64, total: usize, first: usize, count: usize) -> String {
        let items: Vec<_> = (first..(first + count).min(total))
            .map(|i| json!({ "name": format!("file {i}.png"), "sub": "1 kB", "folder": i < 2, "icon": "file:image", "tint": "#80D6B0", "image": null, "out": false }))
            .collect();
        json!({
            "gen": visit, "visit": visit, "start": 0, "crumbs": ["Home", "Pictures"], "places": [{ "name": "Home", "icon": "icon:home" }], "place": null,
            "back": true, "forward": false, "total": total, "folders": 2.min(total), "first": first, "items": items, "message": "", "target": null, "moves": true,
        })
        .to_string()
    }

    fn calls(out: &Output) -> Vec<(String, serde_json::Value)> {
        let host = |c: &Command| if let CommandKind::Host { name, args_json } = &c.kind { Some((name.clone(), serde_json::from_str(args_json).unwrap())) } else { None };
        out.commands.iter().filter_map(host).collect()
    }

    fn rects(p: &FilePage, kind: &str) -> Vec<(String, [f32; 4])> {
        p.offered.iter().filter_map(|u| if let ObjectUpdate::OfferOnPanel { rect, object, .. } = u { Some((object.id.clone(), *rect)) } else { None }).filter(|o| o.0.starts_with(kind)).collect()
    }

    fn page(total: usize) -> FilePage {
        let mut p = FilePage::new();
        p.set_list(&list(1, total, 0, 48)).unwrap();
        p.output(true, &MainFrame::default(), &mut Output::default());
        p
    }

    #[test]
    fn only_the_files_in_view_are_built_and_the_rest_is_asked_for() {
        let mut p = FilePage::new();
        p.set_list(&list(1, 9000, 0, 48)).unwrap();
        let mut out = Output::default();
        p.output(true, &MainFrame::default(), &mut out);
        assert!(matches!(out.panels[..], [PanelUpdate::Set { id: PANEL, .. }]));
        let [(name, args)] = &calls(&out)[..] else { panic!() };
        assert_eq!((name.as_str(), &args["first"]), ("files.view", &json!(0)));
        assert!(args["count"].as_u64().unwrap() < 80);
        assert!(p.targets.len() < 60);
        let mut out = Output::default();
        p.output(true, &MainFrame::default(), &mut out);
        assert!(out.is_empty(), "nothing has changed");
        p.pointer(Hand::Right, 600.0, 300.0, PointerKind::Scroll { dx: 0.0, dy: 2000.0 }, &mut out);
        p.output(true, &MainFrame::default(), &mut out);
        assert!(calls(&out)[0].1["first"].as_u64().unwrap() > 0);
    }

    #[test]
    fn a_file_that_is_out_is_see_through() {
        use halcyon_proto::display::Primitive;
        for image in ["null", "\"cover:1\""] {
            let mut p = FilePage::new();
            let all = list(1, 3, 0, 3).replace("\"image\":null", &format!("\"image\":{image}"));
            let mut all: serde_json::Value = serde_json::from_str(&all).unwrap();
            all["items"][1]["out"] = json!(true);
            p.set_list(&all.to_string()).unwrap();
            let mut out = Output::default();
            p.output(true, &MainFrame::default(), &mut out);
            let [PanelUpdate::Set { desc, .. }] = &out.panels[..] else { panic!() };
            let of = if image == "null" { "file:image" } else { "cover:1" };
            let alphas: Vec<f32> = desc.display.prims.iter().filter_map(|p| if let Primitive::Image(i) = p { (i.id == of).then(|| i.tint.map_or(1.0, |t| t.a())) } else { None }).collect();
            assert_eq!(alphas.len(), 3);
            assert!(alphas[1] < 0.3 && alphas[0] > 0.9 && alphas[2] > 0.9, "{alphas:?}");
            // Its name and size, and what is dark behind them.
            let faint = desc.display.prims.iter().filter(|p| matches!(p, Primitive::Text(r) | Primitive::TextHalo { run: r, .. } if r.color.a() < 0.3)).count();
            assert!(faint >= 4, "{faint}");
        }
    }

    #[test]
    fn files_are_offered_only_where_they_are_in_view() {
        let mut p = page(500);
        p.pointer(Hand::Right, 600.0, 300.0, PointerKind::Scroll { dx: 0.0, dy: 60.0 }, &mut Output::default());
        p.output(true, &MainFrame::default(), &mut Output::default());
        let files = rects(&p, "files:i:1:");
        assert!(!files.is_empty());
        for (_, [_, y, _, h]) in &files {
            assert!(*y >= p.grid.y - 0.01 && y + h <= p.grid.y + p.grid.h + 0.01);
        }
        assert!(!p.offered.iter().any(|o| format!("{o:?}").contains("file 1.png")), "names stay here");
    }

    #[test]
    fn a_crumb_is_clicked_here_and_a_file_is_not() {
        let mut p = page(20);
        let mut click = |id: &str| {
            let [x, y, w, h] = rects(&p, id)[0].1;
            let mut out = Output::default();
            for kind in [PointerKind::Down(Button::Primary), PointerKind::Up(Button::Primary)] {
                p.pointer(Hand::Right, x + w / 2.0, y + h / 2.0, kind, &mut out);
            }
            calls(&out)
        };
        assert_eq!(click("files:c:1:0"), [("files.go".to_string(), json!({ "visit": 1, "to": "c0" }))]);
        assert_eq!(click("files:back"), [("files.go".to_string(), json!({ "visit": 1, "to": "back" }))]);
        assert_eq!(click("files:new"), [("files.new".to_string(), json!({ "visit": 1, "hand": 1 }))]);
        assert!(click("files:i:1:3").is_empty());
    }

    #[test]
    fn another_folder_begins_at_its_start_and_a_change_stays_put() {
        let mut p = page(500);
        p.pointer(Hand::Right, 600.0, 300.0, PointerKind::Scroll { dx: 0.0, dy: 1000.0 }, &mut Output::default());
        let was = p.scroll;
        assert!(was > 0.0);
        p.set_list(&list(1, 499, 0, 48)).unwrap();
        assert_eq!(p.scroll, was);
        p.set_list(&list(2, 500, 0, 48)).unwrap();
        assert_eq!(p.scroll, 0.0);
    }

    #[test]
    fn a_long_way_leaves_out_crumbs_in_the_middle() {
        let names: Vec<String> = (0..9).map(|i| format!("a long name {i}")).collect();
        assert_eq!(left_out(&names[..2], 100.0), 0, "the first and the last stay");
        let out = left_out(&names, 700.0);
        assert!((3..8).contains(&out), "{out}");
        assert_eq!(left_out(&names, 9000.0), 0);
    }

    #[test]
    fn the_preview_covers_the_rail_and_shortcuts_beside_the_grid() {
        let frame = MainFrame::default();
        let mut p = Preview::default();
        let mut out = Output::default();
        p.output(&frame, &mut out);
        assert!(out.panels.is_empty());
        p.set_file(r##"{"name":"a.png","label":"PNG","icon":"file:image","tint":"#80D6B0","image":{"id":"cover:1","w":960,"h":640}}"##).unwrap();
        p.output(&frame, &mut out);
        assert!(matches!(&out.panels[..], [PanelUpdate::Set { id: PREVIEW, desc }] if !desc.interactive));
        let pose = Preview::pose(&frame);
        let edge = glam::Vec3::from(pose.pos)
            + glam::Quat::from_array(pose.rot) * glam::Vec3::X * (LARGE[0] * 0.5 - LARGE_PAD[0]) * MM * LARGE_SMALLER;
        let shortcut = frame.point(frame.left() + FILE_SHORTCUTS_RIGHT_PX * MM, frame.top());
        let rail = crate::rail::drawer_anchor(&frame, &Theme::default());
        assert!(pose.pos[0] < rail.pos[0] && rail.pos[0] < shortcut.x);
        assert!((edge.x - shortcut.x).abs() < 0.001 && edge.z > shortcut.z, "{edge}");
        let mut out = Output::default();
        p.set_file("{}").unwrap();
        p.output(&frame, &mut out);
        assert!(matches!(out.panels[..], [PanelUpdate::Remove { id: PREVIEW }]));
    }

    #[test]
    fn the_page_takes_the_laser_in_its_gaps_too() {
        let mut p = FilePage::new();
        p.set_list(&list(1, 500, 0, 48)).unwrap();
        let mut out = Output::default();
        p.output(true, &MainFrame::default(), &mut out);
        let [PanelUpdate::Set { desc, .. }] = &out.panels[..] else { panic!() };
        // With any of these the host would let the laser through elsewhere.
        assert!(desc.interactive && !desc.display.prims.iter().any(|p| matches!(p, halcyon_proto::display::Primitive::InputRegion(_))));
        let (x, y) = (p.grid.x + p.grid.cell_w + CELL_GAP * 0.5, p.grid.y + 60.0);
        assert!(p.ui.hit_test(x, y).is_none(), "between two files");
        p.pointer(Hand::Right, x, y, PointerKind::Scroll { dx: 0.0, dy: 60.0 }, &mut out);
        assert!(p.scroll > 0.0);
    }

    #[test]
    fn a_plate_that_needs_no_redraw_is_behind_the_whole_page() {
        use halcyon_proto::display::{Primitive, Rect};
        let mut p = page(500);
        for target in [None, Some("shown")] {
            let mut l: serde_json::Value = serde_json::from_str(&list(1, 500, 0, 48)).unwrap();
            l["target"] = json!(target);
            p.set_list(&l.to_string()).unwrap();
            p.output(true, &MainFrame::default(), &mut Output::default());
            let display = p.ui.current().unwrap();
            // The host draws a page with glass again whenever the head moves.
            assert!(!display.prims.iter().any(|p| matches!(p, Primitive::Glass { .. })));
            assert_eq!(display.back_plate(), 1, "the host keeps it while the shortcuts fade");
            let Primitive::Rect { rect, border: Some(border), .. } = &display.prims[0] else { panic!() };
            assert_eq!(*rect, Rect::new(0.0, 0.0, p.size_px[0], p.size_px[1]));
            assert_eq!(border.color == p.ui.color(MOVES), target.is_some(), "a drop is shown at its edge");
            for (id, [x, y, w, h]) in rects(&p, "files:") {
                assert!(x >= EDGE && y >= EDGE && x + w <= rect.w - EDGE && y + h <= rect.h - EDGE, "{id} touches the edge");
            }
        }
    }

    #[test]
    fn nothing_that_is_clicked_lies_over_something_else() {
        let mut p = FilePage::new();
        let mut l: serde_json::Value = serde_json::from_str(&list(1, 500, 0, 48)).unwrap();
        l["places"] = (0..7).map(|i| json!({ "name": format!("Place {i}"), "icon": "icon:home" })).collect();
        p.set_list(&l.to_string()).unwrap();
        p.output(true, &MainFrame::default(), &mut Output::default());
        let all = rects(&p, "files:");
        for (i, (a, r)) in all.iter().enumerate() {
            for (b, q) in &all[..i] {
                let apart = r[0] + r[2] <= q[0] + 0.01 || q[0] + q[2] <= r[0] + 0.01 || r[1] + r[3] <= q[1] + 0.01 || q[1] + q[3] <= r[1] + 0.01;
                assert!(apart, "{a} {r:?} {b} {q:?}");
            }
        }
        // The name of a shortcut takes no laser from what is below it.
        let [x, y, w, h] = rects(&p, "files:p:1:2")[0].1;
        p.pointer(Hand::Right, x + w * 0.5, y + h * 0.5, PointerKind::Move, &mut Output::default());
        p.output(true, &MainFrame::default(), &mut Output::default());
        let (_, tag) = p.tag.expect("its name is shown");
        p.ui.layout();
        let t = p.ui.rect(tag);
        assert_ne!(p.ui.hit_test(t.x + t.w * 0.5, t.y + t.h * 0.5), Some(tag));
    }

    #[test]
    fn a_film_in_the_preview_moves_nothing() {
        use halcyon_proto::display::Primitive;
        let place = |more: &str| {
            let mut p = Preview::default();
            let mut out = Output::default();
            p.set_file(&format!(r##"{{"name":"a.mp4","label":"MP4","icon":"file:video","tint":"#80D6B0","film":true,"image":{{"id":"cover:1","w":640,"h":360{more}}}"##)).unwrap();
            p.output(&MainFrame::default(), &mut out);
            let [PanelUpdate::Set { desc, .. }] = &out.panels[..] else { panic!() };
            // The host finds the place by the image, also when it can't be seen.
            desc.display.prims.iter().find_map(|p| if let Primitive::Image(i) = p { (i.id == "cover:1").then_some(i.rect) } else { None }).unwrap()
        };
        let still = place("}");
        assert_eq!(still.w, LARGE_PICTURE[0]);
        assert_eq!(place(r#"},"part":0.4,"length":"0:30""#), still);
        assert_eq!(place(r#","hidden":true},"part":0.4,"length":"1:02:30""#), still);
    }
}
