//! Objects that stand too close together part slowly, so that a pile spreads out by itself.
//!
//! When something has changed, [`Spacing::step`] works out once where everything would have room,
//! and then takes the objects there on a smooth curve over time. So the way is the same at any
//! frame rate, it ends exactly, and after that nothing moves until something changes again. The
//! user walking around is no change. Nothing is drawn or decided about files in here.

use glam::{Quat, Vec2, Vec3};

use super::gizmo::Gizmo;
use super::object::{Body, Node, State};
use super::wire::Fit;
use super::{Files, Object, Stuff};

/// Free space between two objects, m: more than what makes them light up as belonging together.
const GAP: f32 = 0.05;
/// So much less is still good enough, and starts nothing.
const SLACK: f32 = 0.006;
/// The fastest an object gets, m/s, and the shortest time for any way, s.
const SPEED: f32 = 0.05;
const LEAST_S: f64 = 1.4;
/// An object rests this long after a hand, a laser or a menu has left it, s.
const GRACE_S: f64 = 1.0;
/// What is this close to a held object waits for it, m.
pub(super) const NEAR_HELD: f32 = 0.2;
/// Never brought closer to the head than this, nor further away, m; nor further below or above it.
/// What the user has put beyond that stays there.
const COMFORT: f32 = 0.4;
const FAR: f32 = 1.8;
const BELOW: f32 = 0.8;
const ABOVE: f32 = 0.5;
/// It keeps this share of its distance ahead, so that nothing ends up beside or behind the user.
const AHEAD: f32 = 0.6;
/// Passes over all pairs until everything has room; without enough room it stays at the last one.
const PASSES: usize = 150;
/// Of the way that two of them need, each pass goes this share.
const SHARE: f32 = 0.6;
/// What lies exactly in one place or in one line parts as if it were this far off, m.
const SEED: f32 = 0.004;
/// After a longer break it goes on as if it had been this one, s.
const LONGEST: f32 = 0.1;
/// Smaller differences are no change: m, and of a rotation (1 - cos of half the angle).
const SAME: f32 = 1e-3;
const SAME_TURN: f32 = 1e-4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// It gives way.
    Free,
    /// Others give way to it.
    Still,
    /// Nobody minds it.
    Out,
}

/// An object as it matters here.
#[derive(Clone, Copy, Debug)]
pub struct Item {
    pub id: u32,
    pub pos: Vec3,
    pub rot: Quat,
    /// Half the size of its box with all that a laser finds on it, m, and how far that box's centre
    /// is above `pos`.
    pub half: Vec3,
    pub lift: f32,
    /// The shorter half side of its sheet, which says when two of them belong together, m.
    pub inner: f32,
    pub role: Role,
    /// Those with the same number keep their places to each other.
    pub group: u32,
}

impl Item {
    fn same(&self, o: &Item) -> bool {
        (self.id, self.role, self.group) == (o.id, o.role, o.group)
            && (self.role == Role::Out
                || self.pos.abs_diff_eq(o.pos, SAME)
                    && self.half.abs_diff_eq(o.half, SAME)
                    && (self.lift - o.lift).abs() < SAME
                    && 1.0 - self.rot.dot(o.rot).abs() < SAME_TURN)
    }

    fn center(&self, pos: Vec3) -> Vec3 {
        pos + self.rot * Vec3::Y * self.lift
    }

    /// How far its box reaches along an axis.
    fn reach(&self, axis: Vec3) -> f32 {
        (self.rot.inverse() * axis).abs().dot(self.half)
    }

    /// From its sheet to a point.
    fn gap_to(&self, pos: Vec3, p: Vec3) -> f32 {
        ((self.rot.inverse() * (p - self.center(pos))).abs() - self.half).max(Vec3::ZERO).length()
    }
}

/// The way of one object: from a place with a speed and an acceleration to rest at another place.
#[derive(Clone, Copy, Debug)]
struct Way {
    from: Vec3,
    vel: Vec3,
    acc: Vec3,
    to: Vec3,
    start: f64,
    time: f64,
}

impl Way {
    /// Place, speed and acceleration.
    fn at(&self, now: f64) -> (Vec3, Vec3, Vec3) {
        let t = self.time as f32;
        let s = ((now - self.start) / self.time) as f32;
        if s >= 1.0 {
            return (self.to, Vec3::ZERO, Vec3::ZERO);
        }
        let (d, v, a) = (self.to - self.from, self.vel * t, self.acc * t * t);
        let c3 = 10.0 * d - 6.0 * v - 1.5 * a;
        let c4 = -15.0 * d + 8.0 * v + 1.5 * a;
        let c5 = 6.0 * d - 3.0 * v - 0.5 * a;
        (
            self.from + s * (v + s * (0.5 * a + s * (c3 + s * (c4 + s * c5)))),
            (v + s * (a + s * (3.0 * c3 + s * (4.0 * c4 + s * 5.0 * c5)))) / t,
            (a + s * (6.0 * c3 + s * (12.0 * c4 + s * 20.0 * c5))) / (t * t),
        )
    }
}

/// The frame two objects are seen in, and how much room they need there.
struct Pair {
    a: usize,
    b: usize,
    right: Vec3,
    up: Vec3,
    need: Vec2,
    /// Which way they part from one place.
    seed: Vec2,
}

#[derive(Default)]
pub struct Spacing {
    /// Counts only the frames there are: while objects are hidden, no time passes.
    clock: f64,
    /// As they were in the last frame, in the same order.
    last: Vec<Item>,
    ways: Vec<(u32, Way)>,
    /// Until when an object rests, by id.
    rests: Vec<(u32, f64)>,
    /// For the next frame's items, so that they need no new memory.
    items: Vec<Item>,
}

impl Spacing {
    /// Notes who is targeted now, and says whether an object may move again.
    fn rested(&mut self, id: u32, targeted: bool) -> bool {
        let until = self.clock + GRACE_S;
        match self.rests.iter_mut().find(|r| r.0 == id) {
            Some(r) if targeted => r.1 = until,
            Some(r) => return self.clock >= r.1,
            None => self.rests.push((id, until)),
        }
        false
    }

    /// One frame: moves those that are free. `eye`: the user's head, `floor`: its height.
    pub fn step(&mut self, dt: f32, items: &mut [Item], eye: Vec3, floor: Option<f32>) {
        self.clock += f64::from(dt.min(LONGEST));
        let same = self.last.len() == items.len() && self.last.iter().zip(items.iter()).all(|(a, b)| a.same(b));
        if !same {
            self.plan(items, eye, floor);
        } else if self.ways.is_empty() {
            return;
        }
        let now = self.clock;
        for i in items.iter_mut() {
            if let Some((_, w)) = self.ways.iter().find(|w| w.0 == i.id) {
                i.pos = w.at(now).0;
            }
        }
        self.ways.retain(|(_, w)| now < w.start + w.time);
        self.last.clear();
        self.last.extend_from_slice(items);
    }

    /// Finds a place for everything, and the ways there. Who is on a way already keeps its goal, if
    /// that is still good.
    fn plan(&mut self, items: &[Item], eye: Vec3, floor: Option<f32>) {
        self.rests.retain(|r| items.iter().any(|i| i.id == r.0));
        self.ways.retain(|w| items.iter().any(|i| {
            let there = self.last.iter().find(|l| l.id == i.id).is_some_and(|l| l.pos.abs_diff_eq(i.pos, SAME));
            i.id == w.0 && i.role == Role::Free && there
        }));
        let goal = |i: &Item| self.ways.iter().find(|w| w.0 == i.id).map_or(i.pos, |w| w.1.to);
        let start: Vec<Vec3> = items.iter().map(goal).collect();
        let places = room(items, &start, eye, floor);
        let now = self.clock;
        let far = places.iter().zip(&start).zip(items).filter(|((to, old), _)| to != old).map(|((to, _), i)| to.distance(i.pos)).fold(0.0, f32::max);
        // Together, so that a pile opens evenly. The curve is 15/8 times as fast in the middle.
        let time = f64::from(far * 1.875 / SPEED).max(LEAST_S);
        for ((i, to), old) in items.iter().zip(places).zip(start) {
            if to == old {
                continue;
            }
            let before = self.ways.iter().position(|w| w.0 == i.id).map(|k| self.ways.swap_remove(k).1.at(now));
            let (_, vel, acc) = before.unwrap_or_default();
            self.ways.push((i.id, Way { from: i.pos, vel, acc, to, start: now, time }));
        }
    }
}

/// Places near `start` where everything has room, as seen from `eye`: they part sideways, up and
/// down, and keep their distance from the user.
fn room(items: &[Item], start: &[Vec3], eye: Vec3, floor: Option<f32>) -> Vec<Vec3> {
    let mut at = start.to_vec();
    let free = |k: usize| items[k].role == Role::Free;
    let mut pairs = Vec::new();
    for a in 0..items.len() {
        for b in a + 1..items.len() {
            let (x, y) = (&items[a], &items[b]);
            if x.role != Role::Out && y.role != Role::Out && x.group != y.group && (free(a) || free(b)) {
                pairs.push(pair(items, start, a, b, eye));
            }
        }
    }
    for _ in 0..PASSES {
        let mut done = true;
        for p in &pairs {
            let (x, y) = (&items[p.a], &items[p.b]);
            if !close(x, at[p.a], y, at[p.b], p) {
                continue;
            }
            done = false;
            let d = y.center(at[p.b]) - x.center(at[p.a]);
            let d = Vec2::new(d.dot(p.right), d.dot(p.up));
            // Straight apart, until there is room on one side.
            let way = d + p.seed;
            let to = way / (way.abs() / p.need).max_element().max(1e-6);
            let share = if (to - d).length() < SLACK { 1.0 } else { SHARE };
            let push = (to - d) * share;
            let push = p.right * push.x + p.up * push.y;
            // The one that can't move leaves the whole way to the other.
            let half = if free(p.a) && free(p.b) { 0.5 } else { 1.0 };
            for (k, push) in [(p.a, -push * half), (p.b, push * half)] {
                if free(k) {
                    shift(items, &mut at, items[k].group, push);
                }
            }
        }
        if done {
            break;
        }
        for k in (0..items.len()).filter(|k| free(*k)) {
            let back = within(&items[k], start[k], at[k], eye, floor) - at[k];
            if back != Vec3::ZERO {
                shift(items, &mut at, items[k].group, back);
            }
        }
    }
    at
}

fn shift(items: &[Item], at: &mut [Vec3], group: u32, by: Vec3) {
    at.iter_mut().zip(items).filter(|(_, i)| i.group == group).for_each(|(p, _)| *p += by);
}

fn pair(items: &[Item], start: &[Vec3], a: usize, b: usize, eye: Vec3) -> Pair {
    let (x, y) = (&items[a], &items[b]);
    let ahead = (start[a] + start[b]) * 0.5 - eye;
    let right = ahead.cross(Vec3::Y).normalize_or(Vec3::X);
    let up = right.cross(ahead).normalize_or(Vec3::Y);
    // Seen from the side it still needs what makes it belong to its neighbour.
    let reach = |axis| x.reach(axis).max(x.inner) + y.reach(axis).max(y.inner) + GAP;
    // A spiral by their order: every two have another direction, and the same in every frame.
    let spot = |k: usize| Vec2::from_angle(k as f32 * 2.4) * (k as f32).sqrt();
    Pair { a, b, right, up, need: Vec2::new(reach(right), reach(up)), seed: (spot(b) - spot(a)) * SEED }
}

/// They overlap, or are so close that they light up as belonging together or cover each other.
fn close(x: &Item, a: Vec3, y: &Item, b: Vec3, p: &Pair) -> bool {
    let d = y.center(b) - x.center(a);
    let least = GAP - SLACK;
    if d.dot(p.right).abs() >= p.need.x - SLACK || d.dot(p.up).abs() >= p.need.y - SLACK {
        return false;
    }
    let axes = [x.rot * Vec3::X, x.rot * Vec3::Y, x.rot * Vec3::Z, y.rot * Vec3::X, y.rot * Vec3::Y, y.rot * Vec3::Z];
    let gap = axes.into_iter().map(|n| d.dot(n).abs() - x.reach(n) - y.reach(n)).fold(f32::MIN, f32::max);
    gap < least || x.gap_to(a, b) - y.inner < least || y.gap_to(b, a) - x.inner < least
}

/// The nearest place that the user reaches comfortably, or as well as where it was.
fn within(i: &Item, was: Vec3, p: Vec3, eye: Vec3, floor: Option<f32>) -> Vec3 {
    let (old, mut d) = (was - eye, p - eye);
    let level = Vec3::new(old.x, 0.0, old.z);
    if let Some(ahead) = level.try_normalize() {
        let least = level.length() * AHEAD;
        d += ahead * (least - d.dot(ahead)).max(0.0);
    }
    let low = floor.map_or(-BELOW, |f| (f + i.half.y - i.lift - eye.y).max(-BELOW));
    d.y = d.y.clamp(low.min(old.y), ABOVE.max(old.y));
    let far = d.length();
    let kept = far.clamp(COMFORT.min(old.length()), FAR.max(old.length()));
    // Not for a rounding error.
    if (kept - far).abs() > 1e-5 {
        d *= kept / far.max(1e-6);
    }
    let to = eye + d;
    if to.abs_diff_eq(p, 1e-5) { p } else { to }
}

/// The inputs of a gizmo that something was brought to.
fn joined(g: &Gizmo) -> impl Iterator<Item = u32> + '_ {
    g.inputs.iter().filter_map(|i| i.from.filter(|f| f.1).map(|f| f.0))
}

impl Files {
    /// Once per frame, when it is known what the hands do: resting objects make room for each other.
    pub(super) fn space_out(&mut self, dt: f32, floor: Option<f32>) {
        let mut items = std::mem::take(&mut self.spacing.items);
        items.clear();
        let held = [0, 1].map(|h| self.objects.iter().find(|(_, o)| o.body.holder() == Some(h)).map(|(id, _)| *id));
        for (&id, o) in &self.objects {
            let end = o.body.end(self.eye).filter(|_| !o.busy && !o.menu_proxy);
            let targeted = end.is_none() || !matches!(o.body.state, State::Resting) || self.targeted(id, o, held);
            let role = match end {
                None => Role::Out,
                Some(_) if targeted => Role::Still,
                Some(_) => Role::Free,
            };
            let role = if self.spacing.rested(id, targeted) || role != Role::Free { role } else { Role::Still };
            let (pos, rot) = end.unwrap_or((o.body.pos, o.body.rot));
            // With the bars that it works on.
            let top = o.top();
            let (half, lift) = extent(&o.body, top);
            items.push(Item { id, pos, rot, half, lift, inner: o.body.half.min_element(), role, group: id });
        }
        self.group(&mut items);
        let free = |i: &&Item| i.role == Role::Free;
        self.spacing.step(dt, &mut items, self.eye, floor);
        for i in items.iter().filter(free) {
            self.objects.get_mut(&i.id).unwrap().body.pos = i.pos;
        }
        self.spacing.items = items;
    }

    /// What was brought together stays together, and waits for all of it.
    fn group(&self, items: &mut [Item]) {
        for (id, o) in &self.objects {
            let Stuff::Gizmo(g) = &o.stuff else { continue };
            for from in joined(g) {
                let find = |id: u32| items.iter().find(|i| i.id == id).map(|i| i.group);
                if let (Some(a), Some(b)) = (find(*id), find(from)) {
                    items.iter_mut().filter(|i| i.group == b).for_each(|i| i.group = a);
                }
            }
        }
        // So do pictures that a machine has dealt.
        for (id, o) in &self.objects {
            let Some(dealt) = o.dealt else { continue };
            let first = self.objects.iter().find(|(_, o)| o.dealt == Some(dealt)).map_or(*id, |f| *f.0);
            items.iter_mut().filter(|i| i.id == *id).for_each(|i| i.group = first);
            // And it does not make way for them.
            items.iter_mut().filter(|i| i.id == dealt.0 && i.role == Role::Free).for_each(|i| i.role = Role::Still);
        }
        for k in 0..items.len() {
            let group = items[k].group;
            if items[k].role == Role::Free && items.iter().any(|i| i.group == group && i.role != Role::Free) {
                items[k].role = Role::Still;
            }
        }
    }

    /// A hand, a laser, a wire or a menu has to do with it, or soon may.
    fn targeted(&self, id: u32, o: &Object, held: [Option<u32>; 2]) -> bool {
        let of = |a: Option<u32>| a == Some(id);
        let pointed = (0..2).any(|h| {
            of(self.over[h]) || of(self.grip[h]) || of(self.on_node[h].map(|n| n.0)) || of(self.on_tile[h].map(|t| t.0)) || of(self.on_part[h].map(|p| p.0))
                || self.caught[h].as_ref().is_some_and(|c| c.object == id)
        });
        let open = self.writing == Some(id)
            || self.menu.as_ref().is_some_and(|(m, _)| *m == id || self.objects.get(m).is_some_and(|p| p.menu_proxy && p.source.as_ref().is_some_and(|s| s.0 == id)));
        let dragged = self.node.as_ref().is_some_and(|n| n.object == id) || self.tile_drag.as_ref().is_some_and(|t| t.folder == id);
        if pointed || open || dragged {
            return true;
        }
        // Where something that is in a hand or on a laser may go.
        let brought = held.into_iter().flatten().any(|h| self.apart(h, id) <= NEAR_HELD || self.meet(h, id).is_some());
        let pulled = self.pull.as_ref().and_then(|p| p.object).is_some_and(|item| self.move_target(item, id).is_some() || self.copy_target(item, id));
        let wired = (0..2).filter_map(|h| self.wire_source(h)).any(|(from, wire)| {
            let fits = |node: Option<Node>| self.fits(from, wire, id, node) == Fit::Yes;
            from == id || fits(None) || o.body.ports().into_iter().any(|p| fits(Some(p.0)))
        });
        // What a gun points at, whether it can shoot at that or not.
        let aimed = held.into_iter().flatten().any(|h| self.gun_aims_at(h) == Some(id));
        brought || pulled || wired || aimed
    }
}

/// Half the size of an object with its nodes and buttons, and how far its centre is up. `top`: where
/// it ends above.
fn extent(b: &Body, top: f32) -> (Vec3, f32) {
    let (side, low) = b.outline();
    (Vec3::new(side, (top - low) * 0.5, b.gap), (top + low) * 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EYE: Vec3 = Vec3::new(0.0, 1.6, 0.0);
    const SPOT: Vec3 = Vec3::new(0.0, 1.3, -0.6);

    fn item(id: u32, pos: Vec3) -> Item {
        let b = Body::new(pos, super::super::object::facing(pos, EYE), Vec2::new(0.07, 0.06), State::Resting);
        let (half, lift) = extent(&b, b.half.y);
        Item { id, pos, rot: b.rot, half, lift, inner: 0.06, role: Role::Free, group: id }
    }

    fn pile(n: u32, step: Vec3) -> Vec<Item> {
        (0..n).map(|i| item(i + 1, SPOT + step * i as f32)).collect()
    }

    /// Runs until everything sleeps: the seconds that took, and the highest speed.
    fn run(s: &mut Spacing, items: &mut [Item], rate: f32) -> (f32, f32) {
        let (mut frames, mut fastest) = (0, 0.0_f32);
        loop {
            let before: Vec<Vec3> = items.iter().map(|i| i.pos).collect();
            s.step(1.0 / rate, items, EYE, Some(0.0));
            fastest = items.iter().zip(before).map(|(i, b)| i.pos.distance(b) * rate).fold(fastest, f32::max);
            if s.ways.is_empty() {
                return (frames as f32 / rate, fastest);
            }
            frames += 1;
            assert!(frames < 100_000, "it never sleeps");
        }
    }

    fn all_apart(items: &[Item]) -> bool {
        let at: Vec<Vec3> = items.iter().map(|i| i.pos).collect();
        (0..items.len()).all(|a| (a + 1..items.len()).all(|b| {
            items[a].group == items[b].group || !close(&items[a], at[a], &items[b], at[b], &pair(items, &at, a, b, EYE))
        }))
    }

    #[test]
    fn two_that_overlap_part_slowly_and_stop() {
        let mut items = vec![item(1, SPOT), item(2, SPOT + Vec3::X * 0.05)];
        let was = items.clone();
        let mut s = Spacing::default();
        let (seconds, fastest) = run(&mut s, &mut items, 90.0);
        assert!(all_apart(&items) && (2.0..8.0).contains(&seconds), "{seconds}");
        assert!(fastest <= SPEED * 1.05, "{fastest}");
        let ways = [0, 1].map(|k| items[k].pos - was[k].pos);
        assert!((ways[0] + ways[1]).length() < 1e-3 && ways[1].x > 0.05, "each half of it: {ways:?}");
        assert!(ways[0].z.abs() < 0.01 && items[0].rot == was[0].rot);
        // Asleep it is exactly still, also when the user walks around.
        let rest = items.clone();
        for k in 0..500 {
            s.step(1.0 / 90.0, &mut items, EYE + Vec3::X * k as f32 * 0.01, Some(0.0));
        }
        assert!(items.iter().zip(&rest).all(|(a, b)| a.pos == b.pos));
    }

    #[test]
    fn what_has_room_stays_where_it_is() {
        for step in [Vec3::X * 0.25, Vec3::Y * 0.25, Vec3::Z * -0.25] {
            let mut items = pile(3, step);
            let was = items.clone();
            assert_eq!(run(&mut Spacing::default(), &mut items, 90.0).0, 0.0);
            assert!(items.iter().zip(was).all(|(a, b)| a.pos == b.pos), "{step}");
        }
    }

    #[test]
    fn a_pile_of_twelve_spreads_out_within_reach() {
        for step in [Vec3::ZERO, Vec3::new(0.01, 0.004, -0.006), Vec3::X * 0.02] {
            let mut items = pile(12, step);
            let (seconds, _) = run(&mut Spacing::default(), &mut items, 90.0);
            assert!(all_apart(&items), "{step}");
            assert!(seconds < 40.0, "{step}: {seconds}");
            for i in &items {
                let d = i.pos - EYE;
                assert!((COMFORT..=FAR).contains(&d.length()) && d.z < -0.3 && d.y >= -BELOW - 1e-3 && d.y <= ABOVE + 1e-3, "{step}: {d}");
            }
        }
    }

    #[test]
    fn in_one_place_they_always_part_the_same_way() {
        let ends = [0, 1].map(|_| {
            let mut items = pile(4, Vec3::ZERO);
            run(&mut Spacing::default(), &mut items, 90.0);
            assert!(all_apart(&items));
            items.iter().map(|i| i.pos).collect::<Vec<_>>()
        });
        assert_eq!(ends[0], ends[1]);
    }

    #[test]
    fn a_still_one_stays_and_its_neighbour_goes_the_whole_way() {
        let mut items = pile(2, Vec3::X * 0.05);
        items[0].role = Role::Still;
        run(&mut Spacing::default(), &mut items, 90.0);
        assert!(items[0].pos == SPOT && all_apart(&items));
        // Nobody minds one that is held.
        let mut items = pile(2, Vec3::X * 0.05);
        items[0].role = Role::Out;
        run(&mut Spacing::default(), &mut items, 90.0);
        assert_eq!(items[1].pos, SPOT + Vec3::X * 0.05);
    }

    #[test]
    fn targeted_on_its_way_it_stops_at_once_and_the_others_go_on() {
        let mut items = pile(2, Vec3::X * 0.02);
        let mut s = Spacing::default();
        for _ in 0..90 {
            s.step(1.0 / 90.0, &mut items, EYE, None);
        }
        let at = items[0].pos;
        assert!(at.distance(SPOT) > 0.005);
        items[0].role = Role::Still;
        run(&mut s, &mut items, 90.0);
        assert!(items[0].pos == at && all_apart(&items));
    }

    #[test]
    fn a_change_elsewhere_does_not_disturb_a_way() {
        let end = |news: bool| {
            let mut items = pile(2, Vec3::X * 0.02);
            items.push(item(9, SPOT + Vec3::X * 1.0));
            let mut s = Spacing::default();
            for k in 0..900 {
                if news && k % 20 == 0 {
                    items[2].role = if items[2].role == Role::Free { Role::Still } else { Role::Free };
                }
                s.step(1.0 / 90.0, &mut items, EYE, None);
            }
            items[0].pos
        };
        assert_eq!(end(false), end(true));
    }

    #[test]
    fn a_group_keeps_its_shape() {
        let mut items = pile(4, Vec3::X * 0.04);
        items[1].group = 1;
        items[2].group = 1;
        let was = items.clone();
        run(&mut Spacing::default(), &mut items, 90.0);
        assert!(all_apart(&items));
        for k in [1, 2] {
            assert!((items[k].pos - items[0].pos).abs_diff_eq(was[k].pos - was[0].pos, 1e-5));
        }
    }

    #[test]
    fn it_is_the_same_at_any_frame_rate() {
        let at = |rate: f32, seconds: f32| {
            let mut items = pile(5, Vec3::new(0.01, 0.01, 0.0));
            let mut s = Spacing::default();
            (0..=(rate * seconds).round() as i32).for_each(|_| s.step(1.0 / rate, &mut items, EYE, None));
            items.iter().map(|i| i.pos).collect::<Vec<_>>()
        };
        for seconds in [1.0, 2.0, 20.0] {
            let slow = at(72.0, seconds);
            for rate in [90.0, 144.0] {
                assert!(at(rate, seconds).iter().zip(&slow).all(|(a, b)| a.distance(*b) < 5e-4), "{rate} Hz after {seconds} s");
            }
        }
    }

    #[test]
    fn it_stays_above_the_floor_and_out_of_the_face() {
        // On the floor, and closer to the head than is comfortable.
        for spot in [Vec3::new(0.0, 0.09, -0.9), Vec3::new(0.0, 1.5, -0.3)] {
            let mut items: Vec<Item> = (1..5).map(|k| item(k, spot)).collect();
            run(&mut Spacing::default(), &mut items, 90.0);
            assert!(all_apart(&items), "{spot}");
            let near = spot.distance(EYE).min(COMFORT);
            for i in &items {
                assert!(i.pos.distance(EYE) > near - 1e-3 && i.pos.y - i.half.y + i.lift > -1e-3, "{}", i.pos);
            }
        }
    }

    #[test]
    fn without_enough_room_it_still_comes_to_rest_within_reach() {
        let mut items = pile(12, Vec3::new(0.02, 0.01, 0.0));
        for i in &mut items {
            (i.half, i.inner) = (Vec3::new(0.27, 0.27, 0.01), 0.25);
        }
        let (seconds, _) = run(&mut Spacing::default(), &mut items, 90.0);
        assert!(seconds < 80.0);
        for i in &items {
            let d = i.pos - EYE;
            assert!((COMFORT - 0.01..=FAR + 0.01).contains(&d.length()) && d.z < -0.2, "{d}");
        }
    }
}
