//! The photo printer as a thing in the room: a machine with a cartridge for each input, buttons, a
//! window that the picture develops in, and a slot that shoots it out. Here is where its parts are
//! and how they move; what is written on them is in [`super::look::deck`], and what they do is
//! that of any gizmo. Where models can't be drawn it is a sheet like other gizmos, with a flag for
//! the number of pictures in its queue.

use std::f32::consts::TAU;
use std::sync::OnceLock;

use glam::{Mat4, Quat, Vec2, Vec3};
use halcyon_models::photo_printer::{self as at, PhotoPrinter};
use halcyon_models::Model;
use halcyon_proto::PanelId;
use halcyon_proto::display::DisplayList;

use super::gizmo::{Doing, Gizmo, Takes};
use super::look::deck::{Bay, Deck, Window};
use super::look::{Dots, Glow, Look, Side, Stack};
use super::menu::Menu;
use super::object::{Body, DOTS_RADIUS_EM, EM, Node, Shot, State};
use super::{Files, Object, PANELS, Part, Pose, Stuff, gun};
use crate::gfx::mesh;

/// Halcyon's cyan, linear.
const ACCENT: [f32; 4] = [0.089, 0.761, 1.0, 1.0];
/// The next picture is shot out so long after one, s.
const NEXT_S: f64 = 0.8;
/// The bolt is forward so long, and back at rest after this, s.
const BOLT_S: [f64; 2] = [0.8, 1.1];
/// The machine jumps so far back, m, and is there again after about this, s.
const RECOIL: f32 = 0.014;
const RECOIL_S: f32 = 0.11;
/// A cartridge comes up, or goes down, in this time, s.
const LIFT_S: f32 = 0.18;
/// The callouts end this far left of the middle, m, and the lines from the bays run at this height,
/// above all cartridges but the one that is up.
const LEFT: f32 = -0.12;
const LINE_Y: f32 = 0.1165;
/// The most of a picture's sheet that fits into the window, m.
const ROOM: f32 = at::WINDOW.1[0] * 2.0;
/// Pictures lie over each other like cards: so many, each this far right, down and ahead of the
/// one before, m.
const CARDS: usize = 4;
const CARD: Vec3 = Vec3::new(0.026, -0.03, 0.038);
/// Half of a picture that isn't there yet, m; and the room that it needs around it.
const PICTURE: Vec3 = Vec3::new(0.068, 0.078, 0.02);
const AIR: f32 = 0.068;

/// The flag of the flat one: how far it stands above the sheet, m, its middle from the sheet's
/// upper edge, and half its size.
const RISE: f32 = 0.062;
const FLAG: (Vec3, Vec2) = (Vec3::new(0.083, 0.0375, -0.023), Vec2::new(0.0165, 0.011));

// The meshes after those of the guns, in the order of `PhotoPrinter::parts`.
const BODY: usize = 0;
const DARK: usize = 1;
const BOLT: usize = 2;
const LIGHT: usize = 3;
const FULL: usize = 4;
const RAISED: usize = 5;
const EMPTY: usize = 6;
const WANTED: usize = 7;
const RING: usize = 8;
const RING_LIT: usize = 9;
const RING_DIM: usize = 10;
const FILLED: usize = 11;
const LINE: usize = 12;

/// What the bays are for, from left to right: the input, a word, and an image.
const BAYS: [(&str, &str, &str); 4] =
    [("prompt", "Prompt", "file:prompt"), ("model", "Model", "file:gizmos"), ("picture", "Graph", "file:graph"), ("environment", "Comfy", "file:folder")];

fn shape() -> &'static PhotoPrinter {
    static SHAPE: OnceLock<PhotoPrinter> = OnceLock::new();
    SHAPE.get_or_init(|| at::photo_printer(ACCENT))
}

/// All models of the file objects for the renderer: the guns' first, then the printer's parts.
pub fn meshes() -> Vec<mesh::Mesh> {
    let vertex = |v: &halcyon_models::Vertex| mesh::Vertex { pos: v.pos, normal: v.normal, color: v.color, emissive: v.emissive };
    let of = |m: &Model| mesh::Mesh { vertices: m.vertices.iter().map(vertex).collect(), indices: m.indices.clone(), solid_indices: m.solid_indices, loaded: m.loaded.clone() };
    let mut all = gun::meshes();
    all.extend(shape().parts().map(of));
    all
}

/// What the machine is up to, for the 3D body only.
#[derive(Clone, Debug, Default)]
pub struct Machine {
    /// How far each input's cartridge is up, 0 to 1.
    lifts: Vec<f32>,
    /// The list of the queue is open.
    pub queue: bool,
    /// When pictures were shot out, or will be.
    launches: Vec<f64>,
    /// The cards that are dealt now: their number, where the first one lies, and where the machine
    /// was then.
    pile: Option<(u32, Vec3, Vec3)>,
    piles: u32,
}

impl Machine {
    /// Time since the last launch began.
    fn since(&self, now: f64) -> Option<f64> {
        self.launches.iter().map(|t| now - t).filter(|t| *t >= 0.0).reduce(f64::min)
    }

    /// Its last launch begins now.
    #[cfg(test)]
    pub(super) fn restart(&mut self, now: f64) {
        self.launches = vec![now];
    }

    fn lift(&self, i: usize) -> f32 {
        let t = self.lifts.get(i).copied().unwrap_or(0.0);
        t * t * (3.0 - 2.0 * t)
    }
}

/// What the flag or the count says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    /// It isn't set up, or has a question.
    Asks,
    /// Something went wrong, and nothing else goes on.
    Failed,
    /// So many pictures are still to come.
    Queue(usize),
}

impl Flag {
    pub(super) fn of(g: &Gizmo) -> Self {
        let left = g.bars.iter().filter(|b| b.doing != Doing::Failed).count();
        match g.bars.len() {
            _ if g.needs.is_some() => Self::Asks,
            n if n > 0 && left == 0 => Self::Failed,
            _ => Self::Queue(left),
        }
    }
}

fn printer(o: &Object) -> Option<&Gizmo> {
    match &o.stuff {
        Stuff::Gizmo(g) if g.extra.printer => Some(g),
        _ => None,
    }
}

/// One with a 3D body.
pub(super) fn deck(o: &Object) -> Option<(&Gizmo, &Machine)> {
    let g = printer(o)?;
    Some((g, g.machine.as_deref()?))
}

/// It can't work before this input is set.
fn missing(g: &Gizmo) -> Option<usize> {
    g.needs.as_ref()?.input
}

/// How far the flat one reaches above its sheet, m.
pub(super) fn rise(o: &Object) -> f32 {
    if printer(o).is_some_and(|g| g.machine.is_none()) { RISE } else { 0.0 }
}

/// The flag of the flat one, where its middle is for [`Body::place`], and half its size.
pub(super) fn flag(o: &Object) -> Option<(Flag, Vec3, Vec2)> {
    let g = printer(o).filter(|g| g.machine.is_none())?;
    Some((Flag::of(g), Vec3::Y * o.body.half.y + FLAG.0, FLAG.1))
}

/// Which input each bay is for.
fn bays(g: &Gizmo) -> [Option<usize>; 4] {
    let mut all = BAYS.map(|b| g.input(b.0));
    // Others, for a printer of another kind, where there is room.
    let mut others = (0..g.inputs.len()).filter(|i| !BAYS.iter().any(|b| b.0 == g.inputs[*i].design.id));
    all.iter_mut().filter(|b| b.is_none()).for_each(|b| *b = others.next());
    all
}

fn full(g: &Gizmo, i: usize) -> bool {
    // It may have found its folder by itself.
    missing(g).is_none() && (g.inputs[i].set() || g.inputs[i].design.takes == Takes::Folder && g.needs.is_none())
}

/// The origin of what is in a bay.
fn bay(k: usize, lift: f32) -> Vec3 {
    Vec3::new(at::BAYS[0] + at::BAYS[1] * k as f32, at::BAYS[2] + at::LIFT * lift, 0.0)
}

fn ring(g: &Gizmo, m: &Machine, k: usize, i: usize) -> Vec3 {
    let neck = if full(g, i) { at::NECK } else { at::PLATE_NECK };
    bay(k, m.lift(i)) + Vec2::from(neck).extend(0.0)
}

/// Its size, and where its nodes and buttons are.
pub(super) fn shape_body(b: &mut Body, g: &Gizmo) {
    let Some(m) = &g.machine else { return };
    b.half = at::HALF.into();
    b.gap = at::FRONT;
    b.solid = Some((0.05, 0.042));
    b.settings = None;
    let ([x, y], _) = at::MENU;
    b.dots = Vec2::new(x - b.half.x, y + b.half.y) / EM;
    let shown = g.shown();
    let open = || bays(g).into_iter().enumerate().filter_map(|(k, i)| Some((k, i?))).filter(|(_, i)| shown.contains(i));
    let mut ports: Vec<_> = open().map(|(k, i)| (Node::Input(i), ring(g, m, k, i).truncate())).collect();
    if g.design.output && g.needs.is_none() {
        ports.push((Node::Output, Vec3::from(at::OUTPUT).truncate()));
    }
    b.fields = open()
        .map(|(k, i)| {
            let (low, high) = (at::BAYS[2] - 0.001, ring(g, m, k, i).y + 0.006);
            (Node::Input(i), Vec2::new(bay(k, 0.0).x, (low + high) * 0.5), Vec2::new(at::BAYS[1] * 0.5, (high - low) * 0.5))
        })
        .collect();
    b.around = Some((Vec2::new(-b.half.x, at::LOW), Vec2::new(b.half.x, at::BAYS[2] + at::NECK[1] + 0.005)));
    b.ports = Some(ports);
}

/// Half the size of a side panel, and its middle, when it ends at the machine's left with a line at
/// this height.
fn left_of(right: f32, y: f32, half: Vec2) -> Vec3 {
    Vec3::new(right - half.x, y, at::FRONT * 0.5)
}

/// What stands beside the machine, like [`Object::beside`]: always on the left, as pictures leave
/// to the right.
pub(super) fn beside(o: &Object, menu: Option<&Menu>) -> [Option<(Side, Vec3, f64)>; 2] {
    let Some((g, m)) = deck(o) else { return [None, None] };
    let kind = o.about.kind;
    let menu_y = at::MENU.0[1];
    let put = |mut side: Side, right: f32, y: f32, since: f64| {
        side.bare = true;
        let at = left_of(right, y, side.half_m());
        (side, at, since)
    };
    let Some(menu) = menu else {
        // Why something failed is in the open list.
        let listed = |n: &super::Note| m.queue && g.bars.iter().any(|b| b.doing == Doing::Failed && b.detail == n.text);
        let note = o.note.as_ref().filter(|n| !listed(n)).map(|n| put(Side::note(&n.text, n.bad, kind), LEFT, menu_y, n.since));
        // What is missing, or the question, is there by itself.
        let asks = g.needs.as_ref().filter(|_| !m.queue).map(|n| {
            // As in "Not set up: it needs ComfyUI".
            let (title, text) = n.text.split_once(": ").filter(|(t, _)| t.chars().count() <= 24).unwrap_or(("", &n.text));
            let y = anchor(g, m, n.input).y;
            put(Side::asks(title, &sentence(text), n.actions.iter().map(|a| a.label.clone()).collect(), None, kind), LEFT, y, 0.0)
        });
        return [asks, note];
    };
    if menu.alone.is_some() {
        return [None, Side::second(menu, kind, &[], "").map(|side| put(side, LEFT, LINE_Y, menu.second_since))];
    }
    let first = put(Side::items(menu, kind), LEFT, menu_y, menu.since);
    let name = &o.about.name;
    let second = Side::second(menu, kind, &o.files, name).map(|side| {
        let half = first.0.half_m();
        put(side, first.1.x - half.x - 0.006, first.1.y - half.y + first.0.lit_height(), menu.second_since)
    });
    [Some(first), second]
}

fn sentence(text: &str) -> String {
    let mut all = text.chars();
    all.next().map_or_else(String::new, |c| c.to_uppercase().chain(all).collect())
}

/// Where the line of what is asked begins: at the bay, or at the count.
fn anchor(g: &Gizmo, m: &Machine, input: Option<usize>) -> Vec3 {
    match input.and_then(|i| Some((bays(g).iter().position(|b| *b == Some(i))?, i))) {
        Some((k, i)) => Vec3::new(ring(g, m, k, i).x, LINE_Y, 0.0),
        None => Vec3::new(at::COUNT.0[0] - at::COUNT.1[0], at::COUNT.0[1], at::FRONT - 0.004),
    }
}

/// Where the list of the queue is, if it is open.
pub(super) fn queue(o: &Object, stack: &Stack) -> Option<Vec3> {
    let (_, m) = deck(o)?;
    // The first bar is beside the count, and stays there.
    m.queue.then(|| left_of(LEFT, at::COUNT.0[1] + stack.above_first(), stack.half_m()))
}

/// The lines to what is open beside it.
fn lines(o: &Object, menu: Option<&Menu>) -> Vec<(Vec3, Vec3)> {
    let Some((g, m)) = deck(o) else { return Vec::new() };
    let to = |from: Vec3| (from, Vec3::new(LEFT, from.y, from.z));
    let from_bay = |i: usize| {
        let Some(k) = bays(g).iter().position(|b| *b == Some(i)) else { return Vec::new() };
        let top = ring(g, m, k, i) + Vec3::Y * 0.002;
        if full(g, i) && m.lift(i) > 0.9 {
            // It is up: from its edge.
            return vec![to(Vec3::new(bay(k, 0.0).x - 0.0185, LINE_Y, 0.0))];
        }
        let corner = Vec3::new(top.x, LINE_Y, 0.0);
        vec![(top, corner), to(corner)]
    };
    let menu_line = || to(Vec3::new(at::MENU.0[0] - at::MENU.1, at::MENU.0[1], at::FRONT - 0.006));
    match menu {
        Some(menu) => menu.alone.map_or_else(|| vec![menu_line()], from_bay),
        None if m.queue && !g.bars.is_empty() => vec![to(anchor(g, m, None))],
        None => {
            let mut all = g.needs.as_ref().map_or_else(Vec::new, |n| n.input.map_or_else(|| vec![to(anchor(g, m, None))], from_bay));
            all.extend(o.note.as_ref().map(|_| menu_line()));
            all
        }
    }
}

/// What of the machine a hand touches or its laser meets, but for the bays, which are nodes.
pub(super) fn part(o: &Object, hand: Pose, limit: f32, eye: Vec3, menu: bool) -> Option<(Part, f32)> {
    let (g, _) = deck(o)?;
    let mut found = Vec::new();
    if !o.body.from_behind(hand) {
        let on = |center: [f32; 2], half: Vec2| o.body.beside(hand, Vec2::from(center).extend(at::FRONT), half, eye).filter(|h| h.0 <= limit);
        let r = at::PRINT.1 + 0.003;
        found.extend(on(at::PRINT.0, Vec2::splat(r)).filter(|h| h.1.length() <= r).map(|h| (Part::Print, h.0)));
        found.extend(on(at::COUNT.0, Vec2::from(at::COUNT.1) + 0.002).map(|h| (Part::Queue, h.0)));
    }
    if !menu
        && g.needs.is_some()
        && let [Some((side, center, _)), _] = beside(o, None)
        && let Some((d, on)) = o.body.beside(hand, center, side.half_m(), eye).filter(|h| h.0 <= limit)
    {
        found.push((side.part_at(on).map_or(Part::Blank, Part::Button), d));
    }
    found.into_iter().min_by(|a, b| a.1.total_cmp(&b.1))
}

/// The middle of a button for [`Body::place`]: of what it asks, or Print and the count.
pub(super) fn button(o: &Object, i: usize) -> Option<Vec3> {
    let (g, _) = deck(o)?;
    if g.needs.is_some() {
        let [Some((side, center, _)), _] = beside(o, None) else { return None };
        return Some(center + side.center(i)?.extend(0.0));
    }
    let at = [at::PRINT.0, at::COUNT.0].get(i).copied()?;
    Some(Vec2::from(at).extend(at::FRONT))
}

/// Everything that is written on it.
pub(super) fn view(o: &Object, glow: &dyn Fn(Node) -> Glow, lit: Option<Part>, menu: Option<&Menu>, now: f64) -> Option<Deck> {
    let (g, m) = deck(o)?;
    let off = missing(g).is_some();
    let round = |open: bool, part: Part| if open { Dots::Open } else if lit == Some(part) { Dots::Lit } else { Dots::Idle };
    let bay = |(k, i): (usize, Option<usize>)| {
        let i = i?;
        let design = &g.inputs[i].design;
        let known = BAYS.iter().find(|b| b.0 == design.id);
        Some(Bay {
            label: known.map_or_else(|| design.label.split_whitespace().next().unwrap_or_default().to_owned(), |b| b.1.to_owned()),
            icon: known.map_or(match design.takes { Takes::Text => BAYS[0].2, Takes::Choice => BAYS[1].2, Takes::Folder => BAYS[3].2, _ => "file:document" }, |b| b.2),
            place: k,
            // In steps, as each is drawn anew.
            up: (m.lift(i) * 24.0).round() as u8,
            full: full(g, i),
            wanted: missing(g) == Some(i),
            dim: off || glow(Node::Input(i)) == Glow::Dim,
            lit: glow(Node::Input(i)) == Glow::Lit,
            flash: now < g.inputs[i].flash,
        })
    };
    let window = match (&g.busy, m.since(now)) {
        _ if g.needs.is_some() => Window::Asks,
        // The picture itself is there.
        (_, Some(t)) if t < Shot::OUT => Window::Empty,
        (Some((percent, text)), _) if g.unfinished() => Window::Develops { percent: *percent, text: text.clone(), picture: g.picture.clone() },
        _ => Window::Empty,
    };
    Some(Deck {
        window,
        count: Flag::of(g),
        queue: round(m.queue, Part::Queue),
        print: round(false, Part::Print),
        dots: round(menu.is_some_and(|m| m.alone.is_none()), Part::Dots),
        off,
        bays: bays(g).into_iter().enumerate().filter_map(bay).collect(),
    })
}

/// How far the machine is out of its place.
fn recoil(m: &Machine, now: f64) -> Vec3 {
    let t = m.since(now).map_or(-1.0, |t| (t - Shot::FIRE) as f32);
    if t < 0.0 { Vec3::ZERO } else { Vec3::NEG_X * RECOIL * (t / 0.03).min(1.0) * (-t / RECOIL_S).exp() }
}

/// Its three sheets, drawn anew where something has changed, and where they are.
pub(super) fn sheets(o: &mut Object, new: Deck, look: &mut Look, eye: Vec3, now: f64) -> ([Option<DisplayList>; 3], [Pose; 3]) {
    let shift = deck(o).map_or(Vec3::ZERO, |d| recoil(d.1, now));
    let rot = o.body.shown_rot(eye);
    let places = new.places().map(|p| (o.body.place(p + shift, eye), rot));
    let lists = look.deck(&new, o.deck.as_ref());
    o.deck = Some(new);
    (lists, places)
}

impl Files {
    /// The models to draw.
    pub fn models(&self) -> Vec<mesh::Instance> {
        let mut all = self.gun_models();
        for (id, o) in self.objects.iter().filter(|(_, o)| !o.menu_proxy) {
            if let Some((g, m)) = deck(o) {
                self.machine_parts(*id, o, g, m, &mut all);
            }
        }
        all
    }

    /// The panels of objects that are not in their own size.
    pub fn scales(&self) -> std::collections::HashMap<PanelId, f32> {
        let small = self.objects.iter().filter(|(_, o)| o.body.scale != 1.0);
        small.flat_map(|(id, o)| (0..super::SHEETS).map(move |k| (PanelId(id * PANELS + k), o.body.scale))).collect()
    }

    fn machine_parts(&self, id: u32, o: &Object, g: &Gizmo, m: &Machine, all: &mut Vec<mesh::Instance>) {
        let (b, now) = (&o.body, self.now);
        let size = Vec3::splat(b.presence(now).max(0.001));
        let stand = Mat4::from_scale_rotation_translation(size, b.shown_rot(self.eye), b.pos) * Mat4::from_translation(recoil(m, now));
        // All its glass comes after the sheet in the window, and before what is written on it.
        let mut part = |k: usize, loaded: bool, model: Mat4| all.push(mesh::Instance { mesh: gun::MODELS + k, loaded, picture: PanelId(id * PANELS), model: stand * model });
        let to = Mat4::from_translation;
        let off = missing(g).is_some();
        let t = m.since(now);
        let within = |from: f64, to: f64| t.is_some_and(|t| t >= from && t < to);
        part(if off { DARK } else { BODY }, within(Shot::READY, BOLT_S[0]), Mat4::IDENTITY);

        let ([rest, back, ahead], [y, z]) = at::BOLT;
        let ease = |from: f64, to: f64, t: f64| ((t - from) / (to - from)).clamp(0.0, 1.0) as f32;
        let x = match t {
            Some(t) if t < Shot::FIRE => rest + (back - rest) * ease(0.0, 0.25, t),
            Some(t) if t < BOLT_S[0] => back + (ahead - back) * ease(Shot::FIRE, Shot::FIRE + 0.07, t),
            Some(t) if t < BOLT_S[1] => ahead + (rest - ahead) * ease(BOLT_S[0], BOLT_S[1], t),
            _ => rest,
        };
        part(BOLT, within(0.0, Shot::OUT), to(Vec3::new(x, y, z)));

        // Not known how far: a short piece goes to and fro.
        let work = g.busy.as_ref().map(|(percent, _)| percent.map_or_else(
            || (0.4 + 0.4 * (now as f32 * TAU * 0.4).sin(), 0.2),
            |p| (0.0, (f32::from(p.min(100)) / 100.0).max(0.03)),
        ));
        if let Some((from, long)) = if within(0.0, Shot::FIRE) { Some((0.0, 1.0)) } else { work } {
            part(LIGHT, false, to(Vec3::from(at::TUBE.0) + Vec3::X * at::TUBE.1 * from) * Mat4::from_scale(Vec3::new(long, 1.0, 1.0)));
        }

        let mut node = |place: Mat4, node: Node, set: bool| {
            let there = b.ports.iter().flatten().any(|p| p.0 == node);
            let glow = if there { self.glow(id, node) } else { Glow::Dim };
            part(match glow { Glow::Dim => RING_DIM, Glow::Idle => RING, _ => RING_LIT }, false, place);
            if set && there {
                part(FILLED, false, place);
            }
        };
        for (k, i) in bays(g).into_iter().enumerate().filter_map(|(k, i)| Some((k, i?))) {
            node(to(ring(g, m, k, i)), Node::Input(i), g.inputs[i].from.is_some());
        }
        let front = Mat4::from_translation(at::OUTPUT.into()) * Mat4::from_quat(Quat::from_rotation_x(TAU * 0.25)) * Mat4::from_scale(Vec3::splat(1.5));
        node(front, Node::Output, g.goal != super::gizmo::Goal::Middle);
        for (k, i) in bays(g).into_iter().enumerate().filter_map(|(k, i)| Some((k, i?))) {
            let up = m.lift(i);
            let what = if missing(g) == Some(i) { WANTED } else if !full(g, i) { EMPTY } else if up > 0.3 { RAISED } else { FULL };
            part(what, false, to(bay(k, up)));
        }
        let there = b.ports.iter().flatten().any(|p| p.0 == Node::Output);
        let at = Vec3::from(at::OUTPUT);
        let arrow = [(Vec3::NEG_X * 5.0, Vec3::X * 5.0), (Vec3::new(1.2, 3.8, 0.0), Vec3::X * 5.0), (Vec3::new(1.2, -3.8, 0.0), Vec3::X * 5.0)];
        let arrow = arrow.into_iter().filter(|_| there).map(|(from, end)| (at + from * 1e-3, at + end * 1e-3));
        for (from, end) in arrow.chain(lines(o, self.menu.as_ref().filter(|m| m.0 == id).map(|m| &m.1))) {
            let turn = Quat::from_rotation_arc(Vec3::X, (end - from).normalize_or(Vec3::X));
            part(LINE, false, Mat4::from_scale_rotation_translation(Vec3::new(from.distance(end), 1.0, 1.0), turn, from));
        }
    }

    /// Once per frame: what moves on the machines.
    pub(super) fn run_machines(&mut self, dt: f32) {
        let now = self.now;
        let open = self.menu.as_ref().map(|(id, m)| (*id, m.alone));
        let mut slots = Vec::new();
        for (id, o) in &mut self.objects {
            let Stuff::Gizmo(g) = &mut o.stuff else { continue };
            let Some(m) = &mut g.machine else { continue };
            m.lifts.resize(g.inputs.len(), 0.0);
            for (i, lift) in m.lifts.iter_mut().enumerate() {
                let up = open == Some((*id, Some(i)));
                *lift = (*lift + if up { dt } else { -dt } / LIFT_S).clamp(0.0, 1.0);
            }
            // One thing at a time beside it.
            m.queue &= !g.bars.is_empty() && open.is_none_or(|(of, _)| of != *id);
            m.launches.retain(|t| now - t < 3.0);
            let shoots = m.launches.iter().any(|t| now < t + Shot::FIRE);
            shape_body(&mut o.body, g);
            if shoots {
                slots.push((*id, o.body.pos, o.body.rot));
            }
        }
        // Of cards, only the upper one says what it is of, and one that is pointed at.
        let over = self.over;
        let tops: Vec<_> = self.objects.iter().filter_map(|(id, o)| Some((o.dealt?, *id))).collect();
        for (id, o) in &mut self.objects {
            o.covered = o.dealt.is_some_and(|d| tops.iter().any(|t| t.0 == d && t.1 > *id)) && !over.contains(&Some(*id));
        }
        // The machine may be moved while one waits in it.
        for o in self.objects.values_mut() {
            if o.body.holder().is_some() {
                o.dealt = None;
            }
            let Some((id, _)) = o.dealt else { continue };
            if let Some((_, pos, rot)) = slots.iter().find(|s| s.0 == id)
                && let Some(s) = o.body.shot.as_mut().filter(|s| now < s.start + Shot::FIRE)
            {
                (s.from, s.slot, s.rot) = (*pos + *rot * inside(0.0), *pos + *rot * inside(1.0), *rot);
                s.scale = fitting(o.body.half);
            }
        }
    }

    /// Something has just been made by a machine, and leaves it. False if it isn't one.
    pub(super) fn shoot_out(&mut self, id: u32, object: u32) -> bool {
        let (now, eye) = (self.now, self.eye);
        let Some(body) = self.objects.get(&id).filter(|o| deck(o).is_some()).map(|o| o.body.clone()) else { return false };
        let (to, pile) = self.landing(id, object, &body);
        let m = self.gizmo(id).and_then(|g| g.machine.as_mut()).unwrap();
        let start = m.launches.iter().map(|t| t + NEXT_S).fold(now, f64::max);
        m.launches.push(start);
        let place = |p: Vec3| body.place(p, eye);
        // Straight out to the side first, whatever its place is.
        let side = (body.shown_rot(eye).inverse() * (to - body.pos)).x.clamp(0.2, 0.32);
        let o = self.objects.get_mut(&object).unwrap();
        (o.body.pos, o.body.rot, o.body.scale) = (place(inside(0.0)), body.rot, 0.0);
        o.body.state = State::Arriving { to };
        o.body.shot = Some(Shot { start, from: place(inside(0.0)), slot: place(inside(1.0)), out: place(Vec3::new(side, at::WINDOW.0[1], at::WINDOW.0[2])), rot: body.rot, scale: fitting(o.body.half) });
        o.dealt = Some((id, pile));
        true
    }

    /// Where the next picture of a machine goes, and to which cards. On the right of it, over the
    /// last ones; or where there is room.
    fn landing(&mut self, id: u32, new: u32, body: &Body) -> (Vec3, u32) {
        let eye = self.eye;
        // Upright, as the pictures are, even if the machine is held at an angle.
        let front = (body.shown_rot(eye) * Vec3::Z * Vec3::new(1.0, 0.0, 1.0)).normalize_or(Vec3::Z);
        let turn = Quat::from_rotation_arc(Vec3::Z, front);
        let place = |p: Vec3| body.pos + turn * p;
        let pile = self.gizmo(id).and_then(|g| g.machine.as_ref()?.pile);
        // Others that would be in the way of a box of this size around this point.
        let blocked = |p: Vec3, half: Vec3, but: &dyn Fn(&Object) -> bool| {
            self.objects.iter().any(|(of, o)| {
                let size = Vec3::new(o.body.half.x, o.body.half.y, o.body.gap);
                ![id, new].contains(of) && !o.menu_proxy && !but(o)
                    && resting_place(o).is_some_and(|q| ((turn.inverse() * (q - p)).abs() - half - size).max_element() < 0.0)
            })
        };
        if let Some((number, first, _)) = pile.filter(|p| p.2.distance(body.pos) < 0.03) {
            // Where one has been taken away, there is room again.
            let taken = |p: Vec3| self.objects.values().any(|o| o.dealt == Some((id, number)) && resting_place(o).is_some_and(|q| q.distance(p) < CARD.length() * 0.5));
            let at = (0..CARDS).map(|k| first + turn * (CARD * k as f32)).find(|p| !taken(*p) && !blocked(*p, PICTURE.with_z(0.12), &|o| o.dealt == Some((id, number))));
            if let Some(at) = at {
                return (at, number);
            }
        }
        // Room for all of its cards.
        let all = CARD * (CARDS - 1) as f32;
        let half = PICTURE + all.abs() * 0.5;
        let beside = at::HALF[0] + AIR + PICTURE.x;
        let mut places = Vec::new();
        for column in 0..3 {
            for up in [0.0, 0.3, -0.3] {
                places.push(Vec3::new(beside + column as f32 * (2.0 * half.x + AIR), up, 0.0));
            }
        }
        places.extend([Vec3::new(0.0, 0.36, 0.0), Vec3::new(-beside - all.x, 0.36, 0.0), Vec3::new(-beside - all.x, 0.0, 0.0)]);
        let free = |p: &Vec3| {
            place(*p + all).distance(eye) > 0.4 && !blocked(place(*p + all * 0.5), half, &|_| false)
        };
        let first = place(places.iter().copied().find(free).unwrap_or(places[0]));
        let m = self.gizmo(id).unwrap().machine.as_mut().unwrap();
        m.piles += 1;
        m.pile = Some((m.piles, first, body.pos));
        (first, m.piles)
    }
}

/// The middle of the picture in the machine: behind the window, and at the slot.
fn inside(t: f32) -> Vec3 {
    Vec3::from(at::WINDOW.0) + Vec3::X * 0.02 * t
}

fn fitting(half: Vec2) -> f32 {
    (ROOM * 0.5 / half.max_element().max(0.01)).min(1.0)
}

fn resting_place(o: &Object) -> Option<Vec3> {
    match o.body.state {
        State::Arriving { to } => Some(to),
        State::Vanishing { .. } => None,
        _ => Some(o.body.pos),
    }
}

/// The menu button is as large as this, em, for where a panel beside it would start.
const _: () = assert!(at::MENU.1 > DOTS_RADIUS_EM * EM);
