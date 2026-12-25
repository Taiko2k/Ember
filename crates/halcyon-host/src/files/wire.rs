//! A wire that is dragged out of a node: what it is over, whether that takes it, and how it springs
//! back. Nodes and objects catch it, so that what is dragged never lands in a window behind them.
//! Also which things fit together, by wire or by bringing them close to each other.

use glam::Vec3;

use super::gizmo::{Goal, Input, Takes};
use super::gizmos::CLOSE;
use super::object::Node;
use super::{Feel, Files, Glow, Kind, Object, Pose, State, Stuff, object};

/// The time a refused wire takes back to its node, s.
const SPRING_S: f64 = 0.22;

#[derive(Clone, Debug, PartialEq)]
pub enum Fit {
    /// Back where it comes from: letting go there cancels it.
    Home,
    Yes,
    /// Letting go does nothing, and why.
    No(String),
}

/// What a wire points at.
#[derive(Clone, Debug, PartialEq)]
pub struct Over {
    pub object: u32,
    pub node: Option<Node>,
    pub fit: Fit,
    /// Where the laser meets it.
    pub at: Vec3,
}

/// A wire on its way back.
pub struct Spring {
    object: u32,
    node: Node,
    end: Vec3,
    since: f64,
}

impl Spring {
    pub fn new(object: u32, node: Node, end: Vec3, since: f64) -> Self {
        Self { object, node, end, since }
    }
}

/// A wire to draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wire {
    pub from: Vec3,
    pub to: Vec3,
    /// Where it starts.
    pub node: Node,
    /// What it is over does not take it.
    pub refused: bool,
    /// Not in a hand: it only shows what is connected.
    pub faint: bool,
}

impl Files {
    /// The object that a hand's wire comes from.
    pub(super) fn wire_source(&self, hand: usize) -> Option<(u32, Node)> {
        // Also while one drag takes over from the other.
        let solo = self.solo.as_ref().filter(|s| s.hand == hand).map(|s| (s.object, s.node));
        // The gun's drag into a window has none.
        solo.or_else(|| self.node.as_ref().filter(|n| n.hand == hand && n.node != Node::Shot).map(|n| (n.out.unwrap_or(n.object), n.node)))
    }

    /// Any wire that is out.
    pub(super) fn wired(&self) -> Option<(u32, Node)> {
        // What comes out of a folder is in the hand itself, but where it doesn't fit is the same.
        self.wire_source(0).or_else(|| self.wire_source(1))
    }

    /// The first node or object on the laser of a hand that drags a wire, nearer than `limit`: its
    /// distance. From there on the wire is no window's.
    pub fn catch_wire(&mut self, hand: usize, at: Pose, limit: f32) -> Option<f32> {
        let (from, wire) = self.wire_source(hand)?;
        if let Some(distance) = self.bring_close(hand, at, limit) {
            return Some(distance);
        }
        let bodies = Self::bodies(&self.objects).filter(|b| b.1.holder() != Some(hand));
        let node = object::node_on_laser(bodies.clone(), at, limit, self.eye).map(|((id, n), d)| (id, Some(n), d));
        let object = object::laser_target(bodies, at, limit).map(|(id, d)| (id, None, d));
        let part = self.part(hand, at, limit).map(|((id, _), d)| (id, None, d));
        // A node lies at the edge of its object, which may be a hair nearer on a slanted laser.
        let other = |o: &(u32, Option<Node>, f32)| node.is_none_or(|n| n.0 != o.0);
        let (object, part) = (object.filter(other), part.filter(other));
        let (id, node, distance) = [node, object, part].into_iter().flatten().min_by(|a, b| a.2.total_cmp(&b.2))?;
        let home = id == from || self.node.as_ref().is_some_and(|n| n.hand == hand && n.out == Some(from) && n.object == id);
        // An input looks at the files in an open folder, and else at that folder.
        let tile = if let (Node::Input(_), None, false) = (wire, node, home) { self.tile_for(from, wire, id, at) } else { None };
        if tile.is_some() {
            self.on_tile[hand] = tile.map(|t| (id, t));
        }
        let fit = if home { Fit::Home } else if tile.is_some() { Fit::Yes } else { self.fits(from, wire, id, node) };
        // What is dragged itself, not by a wire, only shows where it goes.
        let wired = self.node.as_ref().is_none_or(|n| n.hand != hand || n.out.is_none());
        if wired && fit != Fit::Home && self.caught_before[hand].as_ref().is_none_or(|o| (o.object, o.node, &o.fit) != (id, node, &fit)) {
            self.feel.push(Feel::Hover(hand));
        }
        self.caught[hand] = Some(Over { object: id, node, fit, at: at.0 + at.1 * Vec3::NEG_Z * distance });
        Some(distance)
    }

    /// What was dragged out of the file manager or a folder, and is in the hand now, connects to the
    /// gizmo that it is close to, wherever the laser goes. Returns how far away it is.
    fn bring_close(&mut self, hand: usize, at: Pose, limit: f32) -> Option<f32> {
        let id = self.node.as_ref().filter(|n| n.hand == hand)?.out?;
        let o = self.objects.get(&id).filter(|o| matches!(o.body.state, State::Transient { tip: None, .. }))?;
        let away = at.0.distance(o.body.pos).min(limit);
        let near = self.objects.iter().filter(|(_, g)| g.body.real()).filter_map(|(to, _)| Some((*to, self.input_taking(id, *to, None)?, self.apart(id, *to))));
        let (object, i, _) = near.filter(|n| n.2 <= CLOSE).min_by(|a, b| a.2.total_cmp(&b.2))?;
        let node = Some(Node::Input(i));
        if self.caught_before[hand].as_ref().is_none_or(|o| (o.object, o.node) != (object, node)) {
            self.feel.push(Feel::Hover(hand));
        }
        let at = self.objects[&object].body.node(Node::Input(i), self.eye);
        self.caught[hand] = Some(Over { object, node, fit: Fit::Yes, at });
        Some(away)
    }

    /// The input of a gizmo that an object goes to: this one, or without a `node` the only one that
    /// takes it.
    pub(super) fn input_taking(&self, item: u32, gizmo: u32, node: Option<Node>) -> Option<usize> {
        let (a, b) = (self.objects.get(&item)?, self.objects.get(&gizmo).filter(|b| !b.busy)?);
        let i = match (node, &inputs_for(b, a)[..]) {
            (Some(Node::Input(i)), all) if all.contains(&i) => i,
            (None, [i]) => *i,
            _ => return None,
        };
        // Not connected already.
        b.input(Node::Input(i))?.from.is_none_or(|f| f.0 != item).then_some(i)
    }

    /// The file in an open folder that the laser is on, if this input takes it.
    fn tile_for(&self, gizmo: u32, wire: Node, folder: u32, at: Pose) -> Option<usize> {
        let (input, o) = (self.objects.get(&gizmo)?.input(wire)?, self.objects.get(&folder)?);
        let tile = o.page(None, &[])?.tile_at(o.body.spot(at, self.eye)?)?;
        let entry = &o.open_folder()?.files.get(tile)?.entry;
        input.design.accepts(entry.kind, &entry.path).then_some(tile)
    }

    /// Whether a wire from the node of one object goes to another one, or a node of that.
    pub(super) fn fits(&self, from: u32, wire: Node, to: u32, node: Option<Node>) -> Fit {
        let no = |why: &str| Fit::No(why.into());
        let (Some(a), Some(b)) = (self.objects.get(&from), self.objects.get(&to)) else { return no("That is gone") };
        if b.busy {
            return no("It is busy");
        }
        match (wire, &b.stuff) {
            (Node::Output, stuff) => match stuff {
                _ if node.is_some() => no("Results go into a folder"),
                Stuff::Folder(_) => Fit::Yes,
                Stuff::Files if b.is_folder() => Fit::Yes,
                _ => no("Results go into a folder"),
            },
            (Node::Input(_), _) => match a.input(wire) {
                Some(i) if (node != Some(Node::Move) || i.design.moves) && takes(i, b) => Fit::Yes,
                Some(i) => Fit::No(i.design.wants()),
                None => no("That doesn't go there"),
            },
            (Node::Contents, Stuff::Gizmo(_)) => no("Use the copy node"),
            (Node::Move, Stuff::Gizmo(g)) if node != Some(Node::Output) && !g.shown().iter().any(|i| g.inputs[*i].design.moves && node.is_none_or(|n| n == Node::Input(*i))) => no("Use the copy node"),
            (_, Stuff::Gizmo(g)) => match node {
                Some(Node::Input(i)) if takes(&g.inputs[i], a) => Fit::Yes,
                Some(Node::Input(_)) if matches!(a.stuff, Stuff::Folder(_)) => no("It has no place on the disk yet"),
                Some(Node::Input(i)) => Fit::No(g.inputs[i].design.wants()),
                Some(_) => no("Results come out here"),
                None => match &inputs_for(b, a)[..] {
                    [_] => Fit::Yes,
                    [] => g.shown().first().map_or_else(|| no("It takes no files"), |i| Fit::No(g.inputs[*i].design.wants())),
                    _ => no("Choose one of its nodes"),
                },
            },
            (_, _) if node.is_some() => no("This node only gives files"),
            (_, Stuff::Folder(_)) => match (&a.stuff, wire) {
                (Stuff::Files, Node::Copy) => Fit::Yes,
                // It would only remember them.
                (Stuff::Files, _) => no("Use the copy node"),
                _ => no("It has no place on the disk yet"),
            },
            (_, Stuff::Files) if b.is_folder() => Fit::Yes,
            (_, Stuff::Text(_)) => no("A text can't take files"),
            _ => no("A file can't take files"),
        }
    }

    /// How a node looks while a wire is out, or two things are close together.
    pub(super) fn glow(&self, id: u32, node: Node) -> Glow {
        let source = self.wired();
        if source == Some((id, node)) || self.on_node.contains(&Some((id, node))) && source.is_none() {
            return Glow::Lit;
        }
        if let Some((from, wire)) = source {
            let fits = from != id && self.fits(from, wire, id, Some(node)) == Fit::Yes;
            return if fits { Glow::Lit } else { Glow::Dim };
        }
        let meets = self.meets.iter().flatten().any(|m| m.to == id && matches!(node, Node::Input(i) if m.inputs.contains(&i)));
        let aimed = (0..2).any(|h| self.aimed_input(h).is_some_and(|(to, i)| to == id && node == Node::Input(i)));
        if meets || aimed { Glow::Lit } else { Glow::Idle }
    }

    /// The wire of a hand's drag, or one that springs back. `end`: where its laser ends.
    pub fn wire(&mut self, hand: usize, end: Option<Vec3>) -> Option<Wire> {
        self.ends[hand] = end;
        let at = |object: u32, node| Some(self.objects.get(&object)?.body.node(node, self.eye));
        // What comes out of a folder is in the hand itself.
        if let Some((object, node)) = self.wire_source(hand).filter(|_| self.node.as_ref().is_none_or(|n| n.hand != hand || n.out.is_none())) {
            let refused = matches!(self.caught[hand], Some(Over { fit: Fit::No(_), .. })) || matches!(self.page_input(hand), Some((.., Err(_))));
            return Some(Wire { from: at(object, node)?, to: end?, node, refused, faint: false });
        }
        let s = self.springs[hand].as_ref()?;
        let left = 1.0 - ((self.now - s.since) / SPRING_S) as f32;
        let from = at(s.object, s.node)?;
        (left > 0.0).then(|| Wire { from, to: from.lerp(s.end, left * left), node: s.node, refused: true, faint: false })
    }

    /// What is connected to a gizmo that is held or pointed at.
    pub fn faint_wires(&self) -> Vec<Wire> {
        let mut out = Vec::new();
        let seen = |id: &u32, o: &Object| o.body.holder().is_some() || self.over.contains(&Some(*id));
        for (id, o) in self.objects.iter().filter(|(id, o)| seen(id, o)) {
            let Stuff::Gizmo(g) = &o.stuff else { continue };
            let mut wire = |node, to: Option<Vec3>| {
                if let Some(to) = to.filter(|_| self.wired() != Some((*id, node))) {
                    out.push(Wire { from: o.body.node(node, self.eye), to, node, refused: false, faint: true });
                }
            };
            wire(Node::Output, match &g.goal {
                Goal::Point(p) => Some(*p),
                Goal::Object(id) => self.objects.get(id).map(|o| o.body.pos),
                Goal::Middle | Goal::Folder(_) => None,
            });
            // Not across the screens of a gun in use.
            if g.gun.is_some() && o.body.holder().is_some() {
                continue;
            }
            for i in g.shown() {
                wire(Node::Input(i), g.inputs[i].from.and_then(|(id, _)| Some(self.objects.get(&id)?.body.pos)));
            }
        }
        out
    }

    /// The reason beside the end of a wire that is refused, and where that is.
    pub(super) fn refusal(&self) -> Option<(&str, Vec3)> {
        self.caught.iter().flatten().find_map(|o| if let Fit::No(why) = &o.fit { Some((why.as_str(), o.at)) } else { None })
    }
}

/// An object gives an input what that takes.
pub(super) fn takes(input: &Input, from: &Object) -> bool {
    match &from.stuff {
        Stuff::Files => match &from.files[..] {
            [one] => input.design.accepts(from.about.kind, one),
            all => input.design.takes == Takes::Files && !all.is_empty() && all.iter().all(|f| input.design.accepts(super::preview::at_first(std::slice::from_ref(f), None).kind, f)),
        },
        Stuff::Text(_) => input.design.accepts_text(),
        Stuff::Folder(_) | Stuff::Gizmo(_) => false,
    }
}

/// The inputs of a gizmo that take what an object has.
pub(super) fn inputs_for(gizmo: &Object, from: &Object) -> Vec<usize> {
    let Stuff::Gizmo(g) = &gizmo.stuff else { return Vec::new() };
    g.shown().into_iter().filter(|i| takes(&g.inputs[*i], from)).collect()
}

impl Object {
    /// A folder on the disk.
    pub(super) fn is_folder(&self) -> bool {
        matches!(self.stuff, Stuff::Files) && self.about.kind == Kind::Folder && self.files.len() == 1
    }

    pub(super) fn input(&self, node: Node) -> Option<&Input> {
        match (&self.stuff, node) {
            (Stuff::Gizmo(g), Node::Input(i)) => g.inputs.get(i),
            _ => None,
        }
    }
}
