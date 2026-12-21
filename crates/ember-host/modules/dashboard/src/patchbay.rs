//! The floating patch bay from the dashboard concept. All coordinates are in its 920 px design.
use std::collections::{BTreeMap, BTreeSet};

use ember_proto::display::{Fill, Primitive, Rect, Rgba};
use ember_proto::{
    Button, Command, CommandId, CommandKind, Hand, Output, PanelDesc, PanelId, PanelUpdate, Placement, PointerKind, Pose,
};
use ember_ui::{AlignItemsReexport as Align, Div, Fonts, Id, PanelSize, Theme, Ui};
use glam::Vec2;
use serde::Deserialize;
use serde_json::{Value, json};

pub const PANEL: PanelId = PanelId(21);
const SIZE: [f32; 2] = [920.0, 560.0];
const CARD: [f32; 2] = [180.0, 91.0];
/// The title section of a card (name and DEFAULT badge): the trigger drags the card from here.
const TITLE_H: f32 = 31.0;
/// The "Default input" label, its box, and the add button clear of the box's right edge.
const INPUT_X: f32 = 495.0;
const INPUT_FIELD: f32 = 86.0;
const DEVICE_W: f32 = 200.0;
const ADD_X: f32 = INPUT_X + INPUT_FIELD + DEVICE_W + 14.0;
const INK: Rgba = Rgba::new(233, 238, 245, 255);
const CARD_FILL: Rgba = Rgba::new(20, 24, 32, 255);
const BORDER: Rgba = Rgba::new(233, 238, 245, 45);
const DEFAULT_BORDER: Rgba = Rgba::new(233, 238, 245, 132);
const BLUE: Rgba = Rgba::new(113, 189, 247, 255);
const AMBER: Rgba = Rgba::new(255, 179, 107, 255);

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Node {
    id: u32,
    key: String,
    name: String,
    kind: String,
    active: bool,
    ins: usize,
    outs: usize,
    volume: Option<u16>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Graph {
    nodes: Vec<Node>,
    links: Vec<(u32, u32)>,
    defaults: [Option<u32>; 2],
    profile: String,
    profiles: Vec<String>,
    error: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Profile,
    Devices(usize),
    AddNode,
    PickProfile(usize),
    NewProfile,
    PickDevice(usize, u32),
    Reveal(u32),
    Card(u32),
    Output(u32),
    Volume(u32, f32, f32),
    Remove(u32, u32),
}

#[derive(Clone, Copy, PartialEq)]
enum Menu {
    Profile,
    Devices(usize),
    Add,
    Wire(u32, u32, Vec2),
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Cable(u32),
    Card(u32, Vec2),
    Volume(u32, f32, f32),
}

#[derive(Clone, Copy)]
struct Wire {
    from: Vec2,
    to: Vec2,
    out: u32,
    input: u32,
    mono: bool,
    color: Rgba,
}

impl Wire {
    fn point(self, t: f32) -> Vec2 {
        let d = ((self.to.x - self.from.x).abs() * 0.5).clamp(36.0, 170.0);
        let a = self.from.lerp(self.from + Vec2::X * d, t);
        let b = (self.from + Vec2::X * d).lerp(self.to - Vec2::X * d, t);
        let c = (self.to - Vec2::X * d).lerp(self.to, t);
        a.lerp(b, t).lerp(b.lerp(c, t), t)
    }

    fn segments(self) -> impl Iterator<Item = (Vec2, Vec2)> {
        (0..24).map(move |i| (self.point(i as f32 / 24.0), self.point((i + 1) as f32 / 24.0)))
    }

    fn hit(self, point: Vec2) -> Option<f32> {
        self.segments()
            .map(|(a, b)| {
                let d = b - a;
                let t = ((point - a).dot(d) / d.length_squared().max(0.001)).clamp(0.0, 1.0);
                point.distance(a + d * t)
            })
            .min_by(f32::total_cmp)
            .filter(|d| *d <= 8.0)
    }

    fn draw(self, prims: &mut Vec<Primitive>) {
        let lines: &[f32] = if self.mono { &[0.0] } else { &[-2.15, 2.15] };
        for y in lines {
            let offset = Vec2::Y * *y;
            prims.extend(self.segments().map(|(a, b)| Primitive::Line {
                from: (a + offset).to_array(),
                to: (b + offset).to_array(),
                width: 1.8,
                color: self.color,
            }));
        }
    }
}

pub struct Patchbay {
    ui: Ui,
    graph: Graph,
    shown: BTreeSet<String>,
    revealed: BTreeSet<String>,
    /// Nodes that have been on screen since the page opened: unlinking them leaves them there.
    kept: BTreeSet<String>,
    order: Vec<String>,
    positions: BTreeMap<String, Vec2>,
    targets: Vec<(Rect, Target)>,
    wires: Vec<Wire>,
    menu: Option<Menu>,
    menu_scroll: usize,
    scroll: f32,
    scroll_max: f32,
    hover: Option<Target>,
    pressed: Option<(Hand, Button, Target)>,
    drag: Option<(Hand, Button, Drag)>,
    cursor: Option<Vec2>,
    dirty: bool,
    redraw: bool,
    sent: Option<(Pose, f32)>,
}

impl Patchbay {
    pub fn new() -> Self {
        Self {
            ui: Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit),
            graph: Graph::default(),
            shown: BTreeSet::new(),
            revealed: BTreeSet::new(),
            kept: BTreeSet::new(),
            order: Vec::new(),
            positions: BTreeMap::new(),
            targets: Vec::new(),
            wires: Vec::new(),
            menu: None,
            menu_scroll: 0,
            scroll: 0.0,
            scroll_max: 0.0,
            hover: None,
            pressed: None,
            drag: None,
            cursor: None,
            dirty: true,
            redraw: true,
            sent: None,
        }
    }

    pub fn set_theme(&mut self, toml: &str) {
        if toml.is_empty() {
            self.ui.set_theme(Theme::default());
        } else {
            let _ = self.ui.reload_theme(toml);
        }
        self.dirty = true;
    }

    pub fn set_graph(&mut self, json: &str) {
        let Ok(graph) = serde_json::from_str::<Graph>(json) else {
            return;
        };
        self.shown = graph
            .nodes
            .iter()
            .filter(|node| node.active || self.revealed.contains(&node.key) || self.kept.contains(&node.key))
            .map(|node| node.key.clone())
            .collect();
        self.kept.extend(self.shown.iter().cloned());
        for node in &graph.nodes {
            if self.shown.contains(&node.key) && !self.order.contains(&node.key) {
                self.order.push(node.key.clone());
            }
        }
        if self.graph != graph {
            self.graph = graph;
            self.dirty = true;
        }
    }

    pub fn hidden(&mut self) {
        self.kept.clear();
        self.drag = None;
        self.pressed = None;
        self.menu = None;
        self.hover = None;
        self.cursor = None;
        self.dirty = true;
    }

    pub fn resend(&mut self) {
        self.sent = None;
        self.dirty = true;
    }

    fn name(&self, id: u32) -> Option<&str> {
        self.graph.nodes.iter().find(|n| n.id == id).map(|n| n.name.as_str())
    }

    fn profile(&self) -> &str {
        if self.graph.profile.is_empty() {
            "VR"
        } else {
            &self.graph.profile
        }
    }

    fn editable(&self) -> bool {
        self.profile() != "Desktop"
    }

    fn cards(&mut self) -> Vec<(Node, Vec2)> {
        let mut columns = [0, 0, 0];
        let mut cards = vec![];
        self.scroll_max = 0.0;
        for key in &self.order {
            if !self.shown.contains(key) {
                continue;
            }
            let Some(n) = self.graph.nodes.iter().find(|n| &n.key == key) else {
                continue;
            };
            let col = if n.ins == 0 {
                0
            } else if n.outs == 0 {
                2
            } else {
                1
            };
            let i = columns[col];
            columns[col] += 1;
            let y = [100.0, 142.0, 112.0][col]
                + i as f32 * [122.0, 120.0, 135.0][col]
                + if i >= 2 { [28.0, 0.0, 10.0][col] } else { 0.0 };
            let p = self
                .positions
                .get(key)
                .copied()
                .unwrap_or(Vec2::new([40.0, 368.0, 690.0][col], y));
            self.scroll_max = self.scroll_max.max(p.y + CARD[1] + 12.0 - SIZE[1]);
            cards.push((n.clone(), p));
        }
        self.scroll = self.scroll.clamp(0.0, self.scroll_max);
        for (_, p) in &mut cards {
            p.y -= self.scroll;
        }
        cards.retain(|(_, p)| p.y >= 72.0 && p.y + CARD[1] <= SIZE[1]);
        cards
    }

    fn dropdown(&mut self, root: Id, rect: Rect, label: &str, target: Target) {
        let color = if self.hover == Some(target) { DEFAULT_BORDER } else { BORDER };
        // Characters that fit between the padding (names run ~7.2 px a character), less the ellipsis.
        let text = ember_ui::shorten(label, (((rect.w - 24.0) / 7.2) as usize).saturating_sub(1).max(4));
        let id = self.ui.add(
            root,
            at(rect)
                .row()
                .items(Align::CENTER)
                .pad_xy(12.0, 0.0)
                .radius(8.0)
                .border(1.0, color),
        );
        self.ui.label(id, &text, "patch_name");
        self.targets.push((rect, target));
    }

    fn slider(&mut self, root: Id, x: f32, y: f32, width: f32, node: u32, value: u16, color: Rgba) {
        let value = self
            .drag
            .and_then(|(_, _, drag)| match (drag, self.cursor) {
                (Drag::Volume(id, a, b), Some(p)) if node == id => Some(((p.x - a) / b * 100.0).clamp(0.0, 100.0) as u16),
                _ => None,
            })
            .unwrap_or(value);
        let fill = width * (f32::from(value) / 100.0).min(1.0);
        shape(&mut self.ui, root, Rect::new(x, y - 1.0, width, 2.0), 1.0, BORDER);
        shape(&mut self.ui, root, Rect::new(x, y - 1.0, fill, 2.0), 1.0, color);
        shape(&mut self.ui, root, Rect::new(x + fill - 5.0, y - 5.0, 10.0, 10.0), 5.0, INK);
        self.targets.push((
            Rect::new(x - 8.0, y - 9.0, width + 16.0, 18.0),
            Target::Volume(node, x, width),
        ));
    }

    fn build(&mut self) {
        self.ui.clear();
        self.targets.clear();
        let root = self.ui.root();
        let canvas = self.ui.add(root, Div::new().size(SIZE[0], SIZE[1]).clip());
        let cards = self.cards();
        let clip = self.ui.add(canvas, at(Rect::new(0.0, 0.0, SIZE[0], SIZE[1])));

        let glass = self.ui.theme().glass("patch_node", 0.0);
        let outline = self.ui.color("card_border");
        for (node, p) in &cards {
            let is_default = self.graph.defaults.contains(&Some(node.id));
            let border = if is_default { DEFAULT_BORDER } else { outline };
            let card_rect = Rect::new(p.x, p.y, CARD[0], CARD[1]);
            let card = self.ui.add(clip, at(card_rect).glass(glass.clone()).border(1.0, border));
            let name = ember_ui::shorten(&node.name, if is_default { 15 } else { 23 });
            label(&mut self.ui, card, &name, 11.0, 0.0, 158.0, 31.0, "patch_name");
            shape(
                &mut self.ui,
                card,
                Rect::new(1.0, 31.0, 178.0, 1.0),
                0.0,
                Rgba::new(233, 238, 245, 20),
            );
            if is_default {
                let badge = self.ui.add(
                    card,
                    at(Rect::new(111.0, 8.0, 58.0, 16.0))
                        .center()
                        .radius(4.0)
                        .fill(Fill::Solid(INK)),
                );
                self.ui.label(badge, "DEFAULT", "patch_default");
            }
            if node.ins > 0 {
                if node.ins == 2 {
                    stereo_marker(&mut self.ui, card, 39.0);
                }
                label(&mut self.ui, card, channels(node.ins), 12.0, 33.0, 54.0, 30.0, "patch_detail");
                port(
                    &mut self.ui,
                    clip,
                    *p + Vec2::new(0.0, 48.0),
                    node.ins == 1,
                    if node.ins == 1 { AMBER } else { BLUE },
                    false,
                );
            }
            if node.outs > 0 {
                if node.outs == 2 {
                    stereo_marker(&mut self.ui, card, 129.0);
                }
                let x = if node.outs == 1 { 132.0 } else { 150.0 };
                label(&mut self.ui, card, channels(node.outs), x, 33.0, 46.0, 30.0, "patch_detail");
                port(
                    &mut self.ui,
                    clip,
                    *p + Vec2::new(CARD[0], 48.0),
                    node.outs == 1,
                    if node.outs == 1 { AMBER } else { BLUE },
                    true,
                );
            }
            self.targets.push((card_rect, Target::Card(node.id)));
            if node.outs > 0 {
                self.targets.push((
                    Rect::new(p.x + CARD[0] - 13.0, p.y + 35.0, 28.0, 26.0),
                    Target::Output(node.id),
                ));
            }
            if let Some(value) = node.volume {
                let icon = self.ui.add(card, at(Rect::new(11.0, 63.0, 13.0, 19.0)).center());
                self.ui.icon(icon, "icon:volume", 12.0, Some("text_variant"));
                self.slider(
                    clip,
                    p.x + 33.0,
                    p.y + 73.0,
                    104.0,
                    node.id,
                    value,
                    if node.ins.max(node.outs) == 1 { AMBER } else { INK },
                );
                label(
                    &mut self.ui,
                    card,
                    &value.to_string(),
                    151.0,
                    63.0,
                    24.0,
                    20.0,
                    "patch_detail",
                );
            }
        }

        let find = |id| cards.iter().find(|(node, _)| node.id == id);
        self.wires = self
            .graph
            .links
            .iter()
            .filter_map(|&(out, input)| {
                let (a, p) = find(out)?;
                let (b, q) = find(input)?;
                let mono = a.outs == 1 || b.ins == 1;
                Some(Wire {
                    from: *p + Vec2::new(CARD[0], 48.0),
                    to: *q + Vec2::Y * 48.0,
                    out,
                    input,
                    mono,
                    color: if mono { AMBER } else { BLUE },
                })
            })
            .collect();

        let profile = self.profile().to_string();
        label(&mut self.ui, canvas, "Profile", 20.0, 32.0, 48.0, 30.0, "patch_label");
        self.dropdown(canvas, Rect::new(67.0, 32.0, 89.0, 30.0), &profile, Target::Profile);
        for (input, x, w, title) in [(0, 178.0, 200.0, "Default output"), (1, INPUT_X, DEVICE_W, "Default input")] {
            let id = self.graph.defaults[input];
            let name = id.and_then(|id| self.name(id)).unwrap_or("Unavailable").to_string();
            let field = if input == 0 { 95.0 } else { INPUT_FIELD };
            label(&mut self.ui, canvas, title, x, 32.0, field, 30.0, "patch_label");
            self.dropdown(canvas, Rect::new(x + field, 32.0, w, 30.0), &name, Target::Devices(input));
            if let Some(node) = id.and_then(|id| self.graph.nodes.iter().find(|n| n.id == id))
                && let Some(volume) = node.volume
            {
                self.slider(canvas, x + 28.0, 19.0, field + w - 56.0, node.id, volume, INK);
            }
        }
        let plus = Rect::new(ADD_X, 31.0, 32.0, 32.0);
        let outline = if self.hover == Some(Target::AddNode) {
            DEFAULT_BORDER
        } else {
            BORDER
        };
        self.ui.add(canvas, at(plus).radius(16.0).border(1.0, outline));
        // Two bars centred on the circle (a "+" glyph sits off its middle).
        let (cx, cy) = (plus.x + plus.w * 0.5, plus.y + plus.h * 0.5);
        shape(&mut self.ui, canvas, Rect::new(cx - 6.0, cy - 1.0, 12.0, 2.0), 1.0, INK);
        shape(&mut self.ui, canvas, Rect::new(cx - 1.0, cy - 6.0, 2.0, 12.0), 1.0, INK);
        self.targets.push((plus, Target::AddNode));
        if let Some(error) = self.graph.error.clone() {
            label(
                &mut self.ui,
                canvas,
                &ember_ui::shorten(&error, 95),
                20.0,
                68.0,
                870.0,
                23.0,
                "patch_label",
            );
        }
        self.build_menu(canvas);
        self.dirty = false;
        self.redraw = true;
    }

    fn build_menu(&mut self, root: Id) {
        let Some(menu) = self.menu else { return };
        let (x, y, w, rows): (f32, f32, f32, Vec<(String, Target)>) = match menu {
            Menu::Profile => {
                let mut rows: Vec<_> = self
                    .graph
                    .profiles
                    .iter()
                    .enumerate()
                    .map(|(i, name)| (name.clone(), Target::PickProfile(i)))
                    .collect();
                rows.insert(0, ("+ New profile".into(), Target::NewProfile));
                (67.0, 67.0, 162.0, rows)
            }
            Menu::Devices(kind) => {
                let target = if kind == 0 { "speaker" } else { "mic" };
                let rows = self
                    .graph
                    .nodes
                    .iter()
                    .filter(|n| n.kind == target)
                    .map(|n| (n.name.clone(), Target::PickDevice(kind, n.id)))
                    .collect();
                (if kind == 0 { 273.0 } else { 581.0 }, 67.0, 270.0, rows)
            }
            Menu::Add => {
                let rows = self
                    .graph
                    .nodes
                    .iter()
                    .filter(|n| !self.shown.contains(&n.key))
                    .map(|n| (n.name.clone(), Target::Reveal(n.id)))
                    .collect();
                (670.0, 67.0, 250.0, rows)
            }
            Menu::Wire(out, input, p) => (
                p.x.clamp(0.0, 750.0),
                p.y.clamp(0.0, 510.0),
                168.0,
                vec![("Remove connection".into(), Target::Remove(out, input))],
            ),
        };
        let entries = rows.len();
        let offset = self.menu_scroll.min(entries.saturating_sub(8));
        let height = entries.min(8).max(1) as f32 * 29.0 + 10.0;
        let box_rect = Rect::new(x, y, w, height);
        // The cards' material, thicker: a menu lies over cards and wires.
        let mut glass = self.ui.theme().glass("patch_node", 0.0);
        glass.opacity_base = 0.94;
        let outline = self.ui.color("card_border");
        let panel = self.ui.add(
            root,
            at(box_rect).glass(glass).border(1.0, outline),
        );
        self.targets
            .retain(|(r, _)| r.intersect(&box_rect).w <= 0.0 || r.intersect(&box_rect).h <= 0.0);
        if entries == 0 {
            label(
                &mut self.ui,
                panel,
                if menu == Menu::Add {
                    "No inactive nodes"
                } else {
                    "No devices available"
                },
                11.0,
                5.0,
                w - 22.0,
                29.0,
                "patch_label",
            );
        }
        for (i, (name, target)) in rows.into_iter().skip(offset).take(8).enumerate() {
            let ry = 5.0 + i as f32 * 29.0;
            if self.hover == Some(target) {
                shape(
                    &mut self.ui,
                    panel,
                    Rect::new(5.0, ry, w - 10.0, 28.0),
                    5.0,
                    Rgba::new(233, 238, 245, 22),
                );
            }
            label(
                &mut self.ui,
                panel,
                &ember_ui::shorten(&name, (w / 7.0) as usize - 2),
                11.0,
                ry,
                w - 22.0,
                29.0,
                "patch_name",
            );
            self.targets.push((Rect::new(x + 5.0, y + ry, w - 10.0, 29.0), target));
        }
    }

    fn at_point(&self, p: Vec2) -> Option<Target> {
        self.targets
            .iter()
            .rev()
            .find(|(r, _)| r.contains(p.x, p.y))
            .map(|(_, target)| *target)
    }

    fn send(next: &mut u64, out: &mut Output, name: &str, args: Value) {
        let id = CommandId(*next);
        *next += 1;
        out.commands.push(Command {
            id,
            kind: CommandKind::Host {
                name: name.into(),
                args_json: args.to_string(),
            },
        });
    }

    fn menu(&mut self, menu: Menu) {
        self.menu = (self.menu != Some(menu)).then_some(menu);
        self.menu_scroll = 0;
        self.dirty = true;
    }

    fn click(&mut self, target: Target, next: &mut u64, out: &mut Output) {
        match target {
            Target::Profile => self.menu(Menu::Profile),
            Target::Devices(kind) if self.editable() => self.menu(Menu::Devices(kind)),
            Target::AddNode => self.menu(Menu::Add),
            Target::PickProfile(i) => {
                if let Some(name) = self.graph.profiles.get(i) {
                    Self::send(next, out, "audio.profile", json!({"name":name}));
                }
                self.menu = None;
            }
            Target::NewProfile => {
                Self::send(next, out, "audio.add_profile", json!({}));
                self.menu = None;
            }
            Target::PickDevice(kind, id) => {
                Self::send(next, out, "audio.default", json!({"input":kind == 1,"id":id}));
                self.menu = None;
            }
            Target::Reveal(id) => {
                if let Some(node) = self.graph.nodes.iter().find(|n| n.id == id)
                    && self.shown.insert(node.key.clone())
                {
                    self.revealed.insert(node.key.clone());
                    if !self.order.contains(&node.key) {
                        self.order.push(node.key.clone());
                    }
                }
                self.menu = None;
            }
            Target::Remove(a, b) if self.editable() => {
                Self::send(next, out, "audio.disconnect", json!({"out":a,"in":b}));
                self.menu = None;
            }
            _ => self.menu = None,
        }
        self.dirty = true;
    }

    pub fn pointer(&mut self, hand: Hand, x: f32, y: f32, kind: PointerKind, next: &mut u64, out: &mut Output) {
        let p = Vec2::new(x, y);
        let target = self.at_point(p);
        if self.drag.is_some_and(|(owner, _, _)| hand != owner) {
            return;
        }
        match kind {
            PointerKind::Enter | PointerKind::Move => {
                if self.hover != target {
                    self.hover = target;
                    self.dirty = true;
                }
                self.cursor = Some(p);
                match self.drag.map(|(_, _, drag)| drag) {
                    Some(Drag::Card(id, offset)) => {
                        if let Some(node) = self.graph.nodes.iter().find(|n| n.id == id) {
                            let pos = (p - offset).clamp(Vec2::new(18.0, 74.0), Vec2::new(722.0, 456.0));
                            self.positions.insert(node.key.clone(), pos + Vec2::Y * self.scroll);
                            self.dirty = true;
                        }
                    }
                    Some(Drag::Volume(..)) => self.dirty = true,
                    Some(Drag::Cable(_)) => self.redraw = true,
                    None => {}
                }
            }
            PointerKind::Leave => {
                self.hover = None;
                self.cursor = None;
                self.redraw = true;
                self.dirty = true;
            }
            PointerKind::Down(button @ (Button::Primary | Button::Grip)) => {
                if self.drag.is_some() {
                    return;
                }
                self.cursor = Some(p);
                match target {
                    Some(Target::Output(id)) if self.editable() => {
                        self.drag = Some((hand, button, Drag::Cable(id)));
                        self.menu = None;
                        self.dirty = true;
                    }
                    Some(Target::Volume(id, x, width)) if self.editable() && button == Button::Primary => {
                        self.drag = Some((hand, button, Drag::Volume(id, x, width)));
                        self.menu = None;
                        self.dirty = true;
                    }
                    Some(Target::Card(id))
                        if button == Button::Grip
                            || self.targets.iter().any(|(r, t)| *t == Target::Card(id) && p.y - r.y < TITLE_H) =>
                    {
                        if let Some(r) = self.targets.iter().find_map(|(r, t)| (*t == Target::Card(id)).then_some(r)) {
                            self.drag = Some((hand, button, Drag::Card(id, p - Vec2::new(r.x, r.y))));
                        }
                    }
                    Some(target) if button == Button::Primary => self.pressed = Some((hand, button, target)),
                    None if button == Button::Primary => {
                        if let Some(wire) = self
                            .wires
                            .iter()
                            .filter_map(|w| w.hit(p).map(|d| (d, *w)))
                            .min_by(|a, b| a.0.total_cmp(&b.0))
                            .map(|(_, w)| w)
                            .filter(|_| self.editable())
                        {
                            self.menu(Menu::Wire(wire.out, wire.input, p));
                        } else {
                            self.menu = None;
                            self.dirty = true;
                        }
                    }
                    _ => {}
                }
            }
            PointerKind::Up(button @ (Button::Primary | Button::Grip)) => {
                if let Some((owner, start, _)) = self.drag
                    && (owner != hand || start != button)
                {
                    return;
                }
                if let Some((_, _, drag)) = self.drag.take() {
                    match drag {
                        Drag::Cable(source) if x >= 0.0 => {
                            let input = self.targets.iter().rev().find_map(|(r, target)| match *target {
                                Target::Card(id) if r.contains(p.x + 8.0, p.y) || r.contains(p.x, p.y) => Some(id),
                                _ => None,
                            });
                            if let Some(input) =
                                input.filter(|&id| id != source && self.graph.nodes.iter().any(|n| n.id == id && n.ins > 0))
                            {
                                Self::send(next, out, "audio.connect", json!({"out":source,"in":input}));
                            }
                        }
                        Drag::Volume(id, left, width) => {
                            if let Some(last) = (x >= 0.0).then_some(p).or(self.cursor) {
                                let volume = ((last.x - left) / width * 100.0).round().clamp(0.0, 100.0) as u16;
                                Self::send(next, out, "audio.node_volume", json!({"id":id,"volume":volume}));
                            }
                        }
                        _ => {}
                    }
                    self.dirty = true;
                } else if let Some((owner, start, down)) = self.pressed.take()
                    && (owner, start, Some(down)) == (hand, button, target)
                {
                    self.click(down, next, out);
                }
            }
            PointerKind::Scroll { dy, .. } if self.drag.is_none() => {
                if self.menu.is_some() {
                    self.menu_scroll = if dy > 0.0 {
                        (self.menu_scroll + 1).min(512)
                    } else {
                        self.menu_scroll.saturating_sub(1)
                    };
                } else {
                    self.scroll = (self.scroll + dy.signum() * 45.0).clamp(0.0, self.scroll_max);
                }
                self.dirty = true;
            }
            _ => {}
        }
    }

    pub fn output(&mut self, visible: bool, frame: &crate::model::MainFrame, out: &mut Output) {
        if !visible {
            if self.sent.take().is_some() {
                out.panels.push(PanelUpdate::Remove { id: PANEL });
                self.hidden();
            }
            return;
        }
        if self.dirty {
            self.build();
        }
        let width = frame.size.x.max(0.75);
        let scale = width / SIZE[0];
        let pose = frame.attach(
            frame.left() + 6.0 * scale,
            frame.top() - 7.0 * scale,
            Vec2::from_array(SIZE) * scale,
            -1.0,
            1.0,
        );
        let placement = Placement::Anchor(pose);
        let set = self.sent.is_none_or(|(_, w)| w != width);
        let changed = self.ui.update().is_some();
        if set || changed || self.redraw {
            let Some(mut display) = self.ui.current().cloned() else {
                return;
            };
            let mut wiring = Vec::new();
            for wire in &self.wires {
                wire.draw(&mut wiring);
            }
            if let (Some((_, _, Drag::Cable(out))), Some(to)) = (self.drag, self.cursor) {
                if let Some((r, _)) = self.targets.iter().find(|(_, t)| *t == Target::Output(out)) {
                    let mono = self.graph.nodes.iter().any(|n| n.id == out && n.outs == 1);
                    let from = Vec2::new(r.x + 13.0, r.y + 13.0);
                    Wire {
                        from,
                        to,
                        mono,
                        color: if mono { AMBER } else { BLUE },
                        out,
                        input: 0,
                    }
                    .draw(&mut wiring);
                }
            }
            wiring.append(&mut display.prims);
            wiring.extend(self.targets.iter().map(|(rect, _)| Primitive::InputRegion(*rect)));
            for wire in &self.wires {
                wiring.extend(wire.segments().map(|(a, b)| {
                    let min = a.min(b) - Vec2::splat(8.0);
                    let size = (b - a).abs() + Vec2::splat(16.0);
                    Primitive::InputRegion(Rect::new(min.x, min.y, size.x, size.y))
                }));
            }
            display.prims = wiring;
            if set {
                out.panels.push(PanelUpdate::Set {
                    id: PANEL,
                    desc: PanelDesc {
                        width_m: width,
                        placement,
                        display,
                        interactive: true,
                        accepts: Vec::new(),
                    },
                });
            } else {
                out.panels.push(PanelUpdate::Display { id: PANEL, display });
            }
            self.redraw = false;
        }
        if !set && self.sent.is_some_and(|(old, _)| old != pose) {
            out.panels.push(PanelUpdate::Place { id: PANEL, placement });
        }
        self.sent = Some((pose, width));
    }
}

fn stereo_marker(ui: &mut Ui, parent: Id, x: f32) {
    let item = ui.add(parent, at(Rect::new(x, 40.0, 12.0, 16.0)).center());
    ui.icon(item, "icon:stereo-pair", 10.0, Some("text_variant"));
}

fn channels(n: usize) -> &'static str {
    match n {
        1 => "MONO",
        2 => "L R",
        _ => "MULTI",
    }
}
fn at(r: Rect) -> Div {
    Div::new().abs(Some(r.x), Some(r.y), None, None).size(r.w, r.h)
}

fn shape(ui: &mut Ui, root: Id, r: Rect, radius: f32, color: Rgba) {
    ui.add(root, at(r).radius(radius).fill(Fill::Solid(color)));
}

fn label(ui: &mut Ui, root: Id, text: &str, x: f32, y: f32, w: f32, h: f32, style: &str) {
    let row = ui.add(root, at(Rect::new(x, y, w, h)).row().items(Align::CENTER).clip());
    ui.label(row, text, style);
}

fn port(ui: &mut Ui, root: Id, p: Vec2, mono: bool, color: Rgba, output: bool) {
    let h = if mono { 10.0 } else { 14.0 };
    let marker = at(Rect::new(p.x - 5.0, p.y - h / 2.0, 10.0, h)).radius(5.0);
    let marker = if output {
        marker.fill(Fill::Solid(color))
    } else {
        marker.fill(Fill::Solid(CARD_FILL)).border(1.0, color)
    };
    ui.add(root, marker);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(extra_active: bool) -> String {
        json!({
            "nodes": [
                {"id":1,"key":"player","name":"Player","kind":"app","active":true,"ins":0,"outs":2,"volume":80},
                {"id":2,"key":"speakers","name":"Speakers","kind":"speaker","active":true,"ins":2,"outs":0,"volume":72},
                {"id":3,"key":"new","name":"New source","kind":"app","active":extra_active,"ins":0,"outs":2,"volume":80},
                {"id":4,"key":"headset","name":"Headset","kind":"speaker","active":false,"ins":2,"outs":0,"volume":50}
            ],
            "links": [[1,2]],
            "defaults":[2,null],
            "profile":"VR","profiles":["VR","Desktop"]
        })
        .to_string()
    }

    #[test]
    fn live_sources_and_revealed_nodes_appear_in_the_graph() {
        let mut bay = Patchbay::new();
        bay.set_graph(&graph(false));
        assert_eq!(bay.cards().len(), 2);
        bay.set_graph(&graph(true));
        assert!(bay.cards().iter().any(|(n, _)| n.id == 3));
        bay.click(Target::Reveal(4), &mut 0, &mut Output::default());
        bay.set_graph(&graph(true));
        assert!(bay.cards().iter().any(|(n, _)| n.id == 4));
    }

    #[test]
    fn glass_is_limited_to_the_translucent_node_cards() {
        let mut bay = Patchbay::new();
        bay.set_graph(&graph(false));
        let frame = crate::model::MainFrame::default();
        let mut out = Output::default();
        bay.output(true, &frame, &mut out);
        let PanelUpdate::Set { desc, .. } = &out.panels[0] else {
            panic!("patch bay must set its panel")
        };
        let glass: Vec<_> = desc
            .display
            .prims
            .iter()
            .filter_map(|p| match p {
                Primitive::Glass { rect, params } => Some((rect, params)),
                _ => None,
            })
            .collect();
        assert_eq!(glass.len(), 2);
        assert!(
            glass
                .iter()
                .all(|(r, p)| [r.w, r.h] == CARD && (0.0..1.0).contains(&p.opacity_base))
        );
    }

    #[test]
    fn trigger_on_the_title_drags_a_card_and_unlinked_nodes_stay() {
        let mut bay = Patchbay::new();
        bay.set_graph(&graph(false));
        bay.build();
        let (key, start) = {
            let (id, key) = {
                let node = bay.graph.nodes.iter().find(|n| n.active).unwrap();
                (node.id, node.key.clone())
            };
            let p = bay.cards().into_iter().find(|(n, _)| n.id == id).unwrap().1;
            (key, p)
        };
        let (mut next, mut out) = (1, Output::default());
        let title = start + Vec2::new(60.0, 12.0);
        bay.pointer(Hand::Right, title.x, title.y, PointerKind::Move, &mut next, &mut out);
        bay.pointer(Hand::Right, title.x, title.y, PointerKind::Down(Button::Primary), &mut next, &mut out);
        let to = title + Vec2::new(40.0, 20.0);
        bay.pointer(Hand::Right, to.x, to.y, PointerKind::Move, &mut next, &mut out);
        bay.pointer(Hand::Right, to.x, to.y, PointerKind::Up(Button::Primary), &mut next, &mut out);
        let moved = bay.positions.get(&key).copied().expect("the card moved");
        assert!((moved - (start + Vec2::new(40.0, 20.0))).length() < 1.0, "{moved:?} from {start:?}");
        // Once shown, a node stays when it stops being active (all its links removed).
        let mut quiet: Graph = serde_json::from_str(&graph(false)).unwrap();
        for node in &mut quiet.nodes {
            node.active = false;
        }
        quiet.links.clear();
        bay.set_graph(&serde_json::to_string(&serde_json::json!({
            "nodes": quiet.nodes.iter().map(|n| serde_json::json!({"id": n.id, "key": n.key, "name": n.name, "kind": n.kind, "active": false, "ins": n.ins, "outs": n.outs, "volume": n.volume})).collect::<Vec<_>>(),
            "links": [], "defaults": quiet.defaults, "profile": "VR", "profiles": ["VR"]
        })).unwrap());
        assert!(bay.shown.contains(&key), "the node stays on screen");
    }

    #[test]
    fn drag_adds_a_connection_and_a_wire_opens_remove_menu() {
        let mut bay = Patchbay::new();
        bay.set_graph(&graph(false));
        bay.click(Target::Reveal(4), &mut 0, &mut Output::default());
        bay.build();
        let mut next = 1;
        let mut out = Output::default();
        let mut pointer = |bay: &mut Patchbay, p: Vec2, kind| bay.pointer(Hand::Right, p.x, p.y, kind, &mut next, &mut out);
        pointer(&mut bay, Vec2::new(220.0, 148.0), PointerKind::Down(Button::Primary));
        pointer(&mut bay, Vec2::new(750.0, 290.0), PointerKind::Up(Button::Primary));
        let wire = bay.wires[0].point(0.5);
        pointer(&mut bay, wire, PointerKind::Down(Button::Primary));
        assert!(matches!(bay.menu, Some(Menu::Wire(1, 2, _))));
        bay.click(Target::Remove(1, 2), &mut next, &mut out);
        let calls: Vec<_> = out
            .commands
            .into_iter()
            .filter_map(|c| match c.kind {
                CommandKind::Host { name, args_json } => Some((name, args_json)),
                _ => None,
            })
            .collect();
        assert_eq!(
            calls,
            vec![
                ("audio.connect".into(), json!({"out":1,"in":4}).to_string()),
                ("audio.disconnect".into(), json!({"out":1,"in":2}).to_string()),
            ]
        );
    }

    #[test]
    fn the_add_button_is_clear_of_the_default_input_box() {
        let mut bay = Patchbay::new();
        bay.set_graph(&graph(false));
        bay.output(true, &crate::model::MainFrame::default(), &mut Output::default());
        let rect = |t: Target| bay.targets.iter().find(|(_, x)| *x == t).unwrap().0;
        let (input, add) = (rect(Target::Devices(1)), rect(Target::AddNode));
        assert!(add.x >= input.x + input.w + 8.0 && add.x + add.w <= SIZE[0]);
    }
}
