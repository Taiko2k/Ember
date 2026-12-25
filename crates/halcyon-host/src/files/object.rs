//! How a file object moves: it flies to the hand, is held, let go or thrown, and vanishes.
//! Also where its parts are, for hands and lasers. No drawing and no files in here.

use std::collections::VecDeque;

use glam::{Quat, Vec2, Vec3};

/// One em of the design: every size of the object is a multiple of it, m.
pub const EM: f32 = 0.0085;
/// The front and back sheets are this far from the middle one, em.
pub const GAP_EM: f32 = 2.2;
/// The node's centre below the lower edge, and its radius, em.
pub const NODE_DROP_EM: f32 = 1.9;
pub const NODE_RADIUS_EM: f32 = 0.75;
/// The nodes are this far left and right of the middle, em: copy, move.
pub const NODE_SIDE_EM: f32 = 2.4;
/// The node for what is in a folder: beyond the right edge, and below the upper one.
pub const CONTENTS_EM: Vec2 = Vec2::new(1.9, 1.3);

/// The three-dot button on the right edge: its radius, and its centre above the lower edge, em.
pub const DOTS_RADIUS_EM: f32 = 1.3;
pub const DOTS_UP_EM: f32 = 3.5;

/// Where a wire starts or ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Node {
    /// Of a file: what is dragged from here is copied, or moved.
    Copy,
    Move,
    /// Of a folder: what is in it is moved, without the folder.
    Contents,
    /// Of a gizmo; its place among the inputs.
    Input(usize),
    Output,
    /// Nowhere: the drag that finds out where a shot of the sort gun goes.
    Shot,
}

/// The buttons on the right edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Round {
    Dots,
    Settings,
}

/// A hand this close to an object's surface can grip it, m.
pub const GRIP_REACH: f32 = 0.12;
/// A laser can grip an object up to this far away, m.
const LASER_REACH: f32 = 3.0;
/// How close a hand or a laser has to be to the node, m.
const NODE_REACH: f32 = 0.04;
/// A hand this close to the sheet touches it, m.
pub const TOUCH: f32 = 0.04;
const NODE_HIT: f32 = 0.022;

/// A held object moves this far for each flick of the thumbstick, m.
pub const NOTCH: f32 = 0.75;
/// Pulled all the way back it is this far in front of the hand; the furthest it can be pushed.
const IN_HAND: f32 = 0.12;
const PUSH_MAX: f32 = 6.0;
const PUSH_TAU: f32 = 0.05;
const TIP_TAU: f32 = 0.03;
/// Held further away than this, turning the hand does not throw it: only moving the hand does.
const ARM: f32 = 0.5;

/// A notch that ends this close to a surface, in front of it or behind it, stops in front of it: so
/// far, m.
const SNAP: f32 = 0.3;
const IN_FRONT: f32 = 0.06;

/// Close enough to the three-dot button, for a hand and for a laser, m.
const DOTS_REACH: f32 = 0.03;
const DOTS_HIT: f32 = 0.015;

/// Flying to the hand: the distance shrinks to a third in this time, s.
const FLY_TAU: f32 = 0.09;
/// Where a transient object floats, in the hand's aim frame: ahead and a little above.
pub const AT_HAND: Vec3 = Vec3::new(0.0, 0.05, -0.12);
/// Slower than this at release it stays where it is, m/s.
const THROW_MIN: f32 = 0.5;
/// The hand's speed is measured over this time before the release, s.
const THROW_WINDOW: f64 = 0.09;
const THROW_MAX: f32 = 8.0;
/// A hand this fast or faster makes a full throw, m/s; between [`THROW_MIN`] and this the drag and
/// the speed go from the first to the second value.
const THROW_FULL: f32 = 2.2;
/// Air drag, 1/s: a thrown object glides speed / drag metres.
const DRAG: [f32; 2] = [3.0, 0.6];
/// It leaves with the hand's speed times this.
const GAIN: [f32; 2] = [0.8, 1.3];
const STOP: f32 = 0.03;
/// Thrown further than this from the head, it is gone, m.
pub const REACH: f32 = 2.5;
pub const VANISH_S: f32 = 0.28;
/// A body turns to the user once its front points this far away (a cosine), and so fast, s.
const BACK: f32 = -0.17;
const TURN_TAU: f32 = 0.16;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    /// Part of a desktop drag that is still going on: floats at the hand, not to be gripped.
    /// With a `tip` it hangs at that point of a window, where the laser is.
    Transient { hand: usize, tip: Option<Vec3> },
    /// `pos` and `rot` are its pose in the hand's aim frame when it was gripped, so the point
    /// where it was gripped is the pivot. `push`: how far the thumbstick has sent it along the
    /// laser since, of which it has made `pushed`.
    Held { hand: usize, pos: Vec3, rot: Quat, push: f32, pushed: f32 },
    /// Real, on its last way to where the hand was.
    Arriving { to: Vec3 },
    /// Stays where it is.
    Resting,
    /// Thrown.
    /// `drag`: 1/s. `limit`: this far from the head it is gone.
    Flying { vel: Vec3, spin: Vec3, drag: f32, limit: f32 },
    Vanishing { since: f64 },
}

type Pose = (Vec3, Quat);

#[derive(Clone, Debug)]
pub struct Body {
    pub pos: Vec3,
    pub rot: Quat,
    /// Half the size of its sheets, m.
    pub half: Vec2,
    pub state: State,
    /// From the middle sheet to the front one, m.
    pub gap: f32,
    /// The nodes of a gizmo, from the centre, m. Without them it has the two of a file.
    pub ports: Option<Vec<(Node, Vec2)>>,
    /// It is a folder, with a node for what is in it.
    pub contents: bool,
    /// The settings button of a gizmo, on the right edge like the three dots: its centre above the
    /// lower edge, em.
    pub settings: Option<f32>,
    /// The three-dot button: beyond the right edge, like the one above it, and above the lower edge, em.
    pub dots: Vec2,
    /// The corners of all that floats beside it, from the centre, m.
    pub around: Option<(Vec2, Vec2)>,
    /// It vanishes at this time.
    leaves: Option<f64>,
    /// It is no pair of sheets but a body this far behind and ahead of its middle, m. Its front is
    /// where it is, and is not shown at the back as well; let go, it turns towards the user.
    pub solid: Option<(f32, f32)>,
    /// Nodes that are larger than a ring: all of this rectangle takes a press or a wire.
    pub fields: Vec<(Node, Vec2, Vec2)>,
    /// It is on its way out of a machine.
    pub shot: Option<Shot>,
    /// As large as this times its size.
    pub scale: f32,
    /// It has begun to turn towards the user.
    turning: bool,
    /// On its way to the hand that has just taken it: this far off, in the hand's frame.
    lag: Vec3,
    /// The same for how it is turned.
    turn: Quat,
    /// It stopped in front of a surface: the push it had before that.
    stopped: Option<f32>,
    /// The held object's last positions and turns, for a throw.
    trail: VecDeque<(f64, Vec3, Quat)>,
}

/// How something is shot out of a machine: it lies there, is moved to the slot, flies out to the
/// side, and goes from there to its place, where it is as large as it should be.
#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    /// Before this it can't be seen.
    pub start: f64,
    pub from: Vec3,
    pub slot: Vec3,
    pub out: Vec3,
    /// In the machine it stands like this and is this large.
    pub rot: Quat,
    pub scale: f32,
}

impl Shot {
    /// From when on it moves to the slot, is shot, has flown out, and lies at its place, s.
    pub const READY: f64 = 0.35;
    pub const FIRE: f64 = 0.45;
    pub const OUT: f64 = 0.7;
    pub const OVER: f64 = 1.0;
}

/// The gain and the drag of a throw with the hand at `speed`: a gentle one soon stops, a flick
/// flies away.
fn throw_profile(speed: f32) -> (f32, f32) {
    let t = ((speed - THROW_MIN) / (THROW_FULL - THROW_MIN)).clamp(0.0, 1.0);
    let t = t * t * (3.0 - 2.0 * t);
    let at = |[gentle, full]: [f32; 2]| gentle + (full - gentle) * t;
    (at(GAIN), at(DRAG))
}

/// An object standing upright at `pos` that faces `head`.
pub fn facing(pos: Vec3, head: Vec3) -> Quat {
    let d = head - pos;
    let level = Vec2::new(d.x, d.z).length();
    if level < 1e-3 {
        return Quat::IDENTITY;
    }
    Quat::from_rotation_y(d.x.atan2(d.z)) * Quat::from_rotation_x(-(d.y / level).atan() * 0.6)
}

impl Body {
    pub fn new(pos: Vec3, rot: Quat, half: Vec2, state: State) -> Self {
        Self { pos, rot, half, state, gap: GAP_EM * EM, ports: None, contents: false, settings: None, dots: Vec2::new(0.0, DOTS_UP_EM), around: None, leaves: None, solid: None, fields: Vec::new(), shot: None, scale: 1.0, turning: false, lag: Vec3::ZERO, turn: Quat::IDENTITY, stopped: None, trail: VecDeque::new() }
    }

    /// Can be gripped and its node dragged.
    pub fn real(&self) -> bool {
        matches!(self.state, State::Held { .. } | State::Arriving { .. } | State::Resting | State::Flying { .. })
    }

    pub fn holder(&self) -> Option<usize> {
        if let State::Held { hand, .. } = self.state { Some(hand) } else { None }
    }

    /// 1, and less while it vanishes.
    pub fn presence(&self, now: f64) -> f32 {
        match self.state {
            State::Vanishing { since } => 1.0 - ((now - since) as f32 / VANISH_S).clamp(0.0, 1.0),
            _ => 1.0,
        }
    }

    pub fn gone(&self, now: f64) -> bool {
        self.presence(now) <= 0.0
    }

    pub fn grip(&mut self, hand: usize, at: Pose) {
        let inv = at.1.inverse();
        self.state = State::Held { hand, pos: inv * (self.pos - at.0), rot: (inv * self.rot).normalize(), push: 0.0, pushed: 0.0 };
        (self.lag, self.turn, self.stopped) = (Vec3::ZERO, Quat::IDENTITY, None);
        self.trail.clear();
        (self.shot, self.scale, self.turning) = (None, 1.0, false);
    }

    /// Into the hand, to this pose in its aim frame, wherever it was gripped.
    pub fn hold(&mut self, hand: usize, at: Pose, pos: Vec3, rot: Quat) {
        self.grip(hand, at);
        if let State::Held { pos: p, rot: r, .. } = &mut self.state {
            (self.lag, self.turn) = (*p - pos, (*r * rot.inverse()).normalize());
            (*p, *r) = (pos, rot);
        }
    }

    /// One notch along the laser: away from the hand, or back until it is in the hand. It stops in
    /// front of a `surface` that is this far along the laser, if it would end close to that or pass
    /// it; the next notch back then goes where it came from.
    pub fn push(&mut self, away: bool, surface: Option<f32>) -> bool {
        let stopped = self.stopped.take();
        let State::Held { pos, push, .. } = &mut self.state else { return false };
        let ahead = -pos.z;
        let least = (IN_HAND - ahead).min(0.0);
        let half = NOTCH * 0.5;
        let step = match (away, *push) {
            (true, p) if p == 0.0 || p == half => half,
            (false, p) if p == half || p == NOTCH => -half,
            _ if away => NOTCH,
            _ => -NOTCH,
        };
        let mut to = (*push + step).clamp(least, (PUSH_MAX - ahead).max(0.0));
        let stop = surface.map(|d| d - IN_FRONT - ahead).filter(|s| *s > least);
        // The hand may have moved a little since it stopped there.
        match (away, stop) {
            (true, Some(s)) if *push <= s + SNAP * 0.5 && to > s - SNAP => {
                self.stopped = stopped.or(Some(*push));
                to = s;
            }
            (false, _) if stopped.is_some_and(|before| before < *push) => to = stopped.unwrap_or(to).max(least),
            (false, Some(s)) if *push > s + SNAP * 0.5 && to < s + SNAP => to = s,
            _ => {}
        }
        let moved = (to - *push).abs() > 1e-3;
        *push = to;
        moved
    }

    /// How far ahead of the hand it is held, m.
    pub fn ahead(&self) -> f32 {
        if let State::Held { pos, pushed, .. } = self.state { pushed - pos.z } else { 0.0 }
    }

    /// The desktop drag is over and it is real: it ends its way to the hand and stays there.
    pub fn settle(&mut self, hand: Option<Pose>) {
        self.state = hand.map_or(State::Resting, |(p, r)| State::Arriving { to: p + r * AT_HAND });
    }

    /// Lets go of a held object: it stays, or flies on with the hand's speed.
    pub fn release(&mut self, head: Option<Vec3>) {
        let limit = head.map_or(REACH, |h| REACH.max(h.distance(self.pos) + 1.0));
        let throw = self.speed().filter(|(v, _)| v.length() >= THROW_MIN);
        self.state = throw.map_or(State::Resting, |(v, spin)| {
            let (gain, drag) = throw_profile(v.length());
            State::Flying { vel: (v * gain).clamp_length_max(THROW_MAX), spin, drag, limit }
        });
        self.trail.clear();
    }

    /// Thrown, it comes to rest close by.
    pub fn stay(&mut self) {
        if let State::Flying { vel, drag, limit, .. } = &mut self.state {
            (*drag, *limit) = (DRAG[0], f32::INFINITY);
            *vel = vel.clamp_length_max(3.0);
        }
    }

    fn speed(&self) -> Option<(Vec3, Vec3)> {
        let (first, last) = (self.trail.front()?, self.trail.back()?);
        let dt = (last.0 - first.0) as f32;
        if dt < 0.01 {
            return None;
        }
        let turn = (last.2 * first.2.inverse()).normalize();
        let turn = if turn.w < 0.0 { -turn } else { turn };
        Some(((last.1 - first.1) / dt, turn.to_scaled_axis() / dt))
    }

    pub fn vanish(&mut self, now: f64) {
        if !matches!(self.state, State::Vanishing { .. }) {
            self.state = State::Vanishing { since: now };
        }
    }

    /// It vanishes a little later, such as once it has flown somewhere.
    pub fn leave(&mut self, at: f64) {
        self.leaves = Some(at);
    }

    /// One frame. `floor`: the height it can't fall below, if there is one. True: it was thrown
    /// away and is out of reach, so it begins to vanish.
    pub fn step(&mut self, now: f64, dt: f32, hands: [Option<Pose>; 2], head: Option<Vec3>, floor: Option<f32>) -> bool {
        if self.leaves.is_some_and(|t| now >= t) {
            self.vanish(now);
        }
        match self.state {
            State::Transient { tip: Some(tip), .. } => {
                let left = (-dt / TIP_TAU).exp();
                let rot = head.map_or(self.rot, |h| facing(tip, h));
                // Below and beside the point, so that what is under it stays in view.
                let to = tip + rot * Vec3::new(self.half.x + 0.012, -self.half.y - 0.012, 0.05);
                self.pos = to.lerp(self.pos, left);
                self.rot = rot.slerp(self.rot, left);
            }
            State::Transient { hand, tip: None } => {
                if let Some((p, r)) = hands[hand] {
                    let left = (-dt / FLY_TAU).exp();
                    self.pos = (p + r * AT_HAND).lerp(self.pos, left);
                    if let Some(head) = head {
                        self.rot = facing(self.pos, head).slerp(self.rot, left);
                    }
                }
            }
            State::Arriving { to } if self.shot.as_ref().is_some_and(|s| now < s.start + Shot::OVER) => {
                let s = self.shot.as_ref().unwrap();
                let t = now - s.start;
                let part = |from: f64, to: f64| ((t - from) / (to - from)).clamp(0.0, 1.0) as f32;
                if t < Shot::OUT {
                    let (slid, flown) = (part(Shot::READY, Shot::FIRE), part(Shot::FIRE, Shot::OUT));
                    let eased = 1.0 - (1.0 - flown).powi(2);
                    self.pos = s.from.lerp(s.slot, slid * slid).lerp(s.out, eased);
                    self.rot = s.rot;
                    self.scale = if t < 0.0 { 0.0 } else { s.scale + (1.0 - s.scale) * 0.5 * flown };
                } else {
                    let left = (-dt / FLY_TAU).exp();
                    self.pos = to.lerp(self.pos, left);
                    self.scale = self.scale.max(1.0 - 0.5 * (1.0 - s.scale) * (1.0 - part(Shot::OUT, Shot::OVER)));
                    if let Some(head) = head {
                        self.rot = facing(to, head).slerp(self.rot, left);
                    }
                }
            }
            State::Arriving { to } => {
                if self.shot.take().is_some() {
                    self.scale = 1.0;
                    self.rot = head.map_or(self.rot, |h| facing(to, h));
                }
                self.pos = to.lerp(self.pos, (-dt / FLY_TAU).exp());
                if self.pos.distance(to) < 0.003 {
                    self.state = State::Resting;
                }
            }
            State::Held { hand, pos, rot, push, pushed } => {
                if let Some((p, r)) = hands[hand] {
                    let pushed = push + (pushed - push) * (-dt / PUSH_TAU).exp();
                    self.state = State::Held { hand, pos, rot, push, pushed };
                    self.lag *= (-dt / FLY_TAU).exp();
                    self.turn = Quat::IDENTITY.slerp(self.turn, (-dt / FLY_TAU).exp());
                    self.pos = p + r * (pos + Vec3::NEG_Z * pushed + self.lag);
                    self.rot = (r * self.turn * rot).normalize();
                    let thrown = if self.ahead() > ARM { p } else { p + r * pos };
                    self.trail.push_back((now, thrown, self.rot));
                    while self.trail.front().is_some_and(|t| now - t.0 > THROW_WINDOW) {
                        self.trail.pop_front();
                    }
                }
            }
            State::Flying { vel, spin, drag, limit } => {
                let left = (-drag * dt).exp();
                // The exact way under this drag, so that it does not depend on the frame rate.
                self.pos += vel * ((1.0 - left) / drag);
                self.rot = (Quat::from_scaled_axis(spin * dt) * self.rot).normalize();
                let (mut vel, spin) = (vel * left, spin * left * left);
                if let Some(low) = floor.map(|f| f + self.half.y)
                    && self.pos.y < low
                {
                    self.pos.y = low;
                    vel.y = vel.y.max(0.0);
                }
                self.state = if vel.length() < STOP { State::Resting } else { State::Flying { vel, spin, drag, limit } };
                if head.is_some_and(|h| h.distance(self.pos) > limit) {
                    self.vanish(now);
                    return true;
                }
            }
            State::Resting | State::Vanishing { .. } => {}
        }
        if self.solid.is_some() && self.state == State::Resting
            && let Some(head) = head
        {
            self.turn_to(head, dt);
        }
        false
    }

    /// A body that shows its back turns around.
    fn turn_to(&mut self, head: Vec3, dt: f32) {
        let (to, front) = ((head - self.pos) * Vec3::new(1.0, 0.0, 1.0), self.rot * Vec3::Z * Vec3::new(1.0, 0.0, 1.0));
        self.turning |= to.length() > 0.05 && to.normalize().dot(front.normalize_or(Vec3::Y)) < BACK;
        if self.turning {
            let goal = facing(self.pos, head);
            self.rot = goal.slerp(self.rot, (-dt / TURN_TAU).exp()).normalize();
            self.turning = self.rot.angle_between(goal) > 0.02;
        }
    }

    /// Which way the viewer sees it: seen from behind, its content turns around, so that it can
    /// be read from both sides.
    pub fn shown_rot(&self, eye: Vec3) -> Quat {
        if self.solid.is_none() && (self.rot.inverse() * (eye - self.pos)).z < 0.0 { self.rot * Quat::from_rotation_y(std::f32::consts::PI) } else { self.rot }
    }

    /// How far it reaches to either side with its nodes and its button, and its lower end from the
    /// centre, m.
    pub fn outline(&self) -> (f32, f32) {
        let radius = NODE_RADIUS_EM * EM;
        let edge = (self.half.x + ((self.dots.x + DOTS_RADIUS_EM) * EM).max(0.0), -self.half.y);
        let sheet = self.around.map_or(edge, |(a, b)| (edge.0.max(-a.x).max(b.x), edge.1.min(a.y)));
        match &self.ports {
            Some(ports) => ports.iter().fold(sheet, |(side, low), (_, at)| (side.max(at.x.abs() + radius), low.min(at.y - radius))),
            None => (if self.contents { sheet.0.max(self.half.x + CONTENTS_EM.x * EM + radius) } else { sheet.0 }, sheet.1 - NODE_DROP_EM * EM - radius),
        }
    }

    /// Where it is, or will come to rest by itself. None: that is not for it to say, or it will
    /// be gone.
    pub fn end(&self, head: Vec3) -> Option<Pose> {
        if self.leaves.is_some() {
            return None;
        }
        match self.state {
            State::Resting => Some((self.pos, self.rot)),
            State::Arriving { to } => Some((to, self.rot)),
            State::Flying { vel, spin, drag, limit } => {
                let to = self.pos + vel / drag;
                // The spin slows down twice as fast.
                (head.distance(to) <= limit).then(|| (to, (Quat::from_scaled_axis(spin / (2.0 * drag)) * self.rot).normalize()))
            }
            State::Held { .. } | State::Transient { .. } | State::Vanishing { .. } => None,
        }
    }

    /// Its nodes, from the centre. Of a file: copy left, move right. A folder has one more, up on the
    /// right side.
    pub fn ports(&self) -> Vec<(Node, Vec2)> {
        let file = |(node, side)| (node, Vec2::new(side * EM, -self.half.y - NODE_DROP_EM * EM));
        self.ports.clone().unwrap_or_else(|| {
            let mut ports: Vec<_> = [(Node::Copy, -NODE_SIDE_EM), (Node::Move, NODE_SIDE_EM)].map(file).into();
            if self.contents {
                ports.push((Node::Contents, self.half + Vec2::new(CONTENTS_EM.x, -CONTENTS_EM.y) * EM));
            }
            ports
        })
    }

    /// Where a node is, as the viewer at `eye` sees it; its centre, if it doesn't have that one.
    pub fn node(&self, node: Node, eye: Vec3) -> Vec3 {
        let at = self.ports().into_iter().find(|p| p.0 == node).map_or(Vec2::ZERO, |p| p.1);
        self.place(at.extend(0.0), eye)
    }

    /// The centre of the three-dot button, on the right as the viewer sees it, for [`Self::place`].
    pub fn dots_at(&self) -> Vec3 {
        Vec3::new(self.half.x + self.dots.x * EM, -self.half.y + (self.dots.y * EM).min(self.half.y), self.gap)
    }

    /// The centre of the settings button, if it has one, for [`Self::place`].
    pub fn settings_at(&self) -> Option<Vec3> {
        Some(Vec3::new(self.half.x + self.dots.x * EM, -self.half.y + self.settings? * EM, self.gap))
    }

    /// A point given from the centre, x right, y up and z towards the viewer at `eye`.
    pub fn place(&self, at: Vec3, eye: Vec3) -> Vec3 {
        self.pos + self.shown_rot(eye) * at
    }

    /// Where a hand touches or its laser meets a panel beside the object, whose centre is at
    /// `center` like in [`Self::place`]: the distance, and the point from its centre in m.
    pub fn beside(&self, at: Pose, center: Vec3, half: Vec2, eye: Vec3) -> Option<(f32, Vec2)> {
        let inv = self.shown_rot(eye).inverse();
        let (o, d) = (inv * (at.0 - self.pos) - center, inv * at.1 * Vec3::NEG_Z);
        let t = if o.z.abs() <= TOUCH && (o.truncate().abs() - half).max_element() <= 0.0 { 0.0 } else { Some(-o.z / d.z).filter(|t| t.is_finite() && *t > 0.0)? };
        let on = (o + d * t).truncate();
        ((on.abs() - half).max_element() <= 0.0).then_some((t, on))
    }

    /// How far beside a panel (see [`Self::beside`]) the laser passes, m: 0 on it, and infinite if it
    /// goes the other way.
    pub fn off(&self, at: Pose, center: Vec3, half: Vec2, eye: Vec3) -> f32 {
        let inv = self.shown_rot(eye).inverse();
        let (o, d) = (inv * (at.0 - self.pos) - center, inv * at.1 * Vec3::NEG_Z);
        let t = if o.z.abs() <= TOUCH { 0.0 } else { -o.z / d.z };
        if !t.is_finite() || t < 0.0 {
            return f32::INFINITY;
        }
        ((o + d * t).truncate().abs() - half).max(Vec2::ZERO).length()
    }

    /// The button on the right edge that a press of a hand there would be on, how far away it is,
    /// and whether that is on the button itself, not only close to it.
    pub fn on_round(&self, at: Pose, limit: f32, eye: Vec3) -> Option<(Round, f32, bool)> {
        let dir = at.1 * Vec3::NEG_Z;
        if self.from_behind(at) {
            return None;
        }
        let meets = |(round, center): (Round, Vec3)| {
            let to = self.place(center, eye) - at.0;
            if to.length() <= DOTS_REACH {
                return Some((round, to.length(), to.length()));
            }
            let t = to.dot(dir);
            let off = (dir * t).distance(to);
            (t > 0.0 && t < limit && off <= DOTS_HIT * (1.0 + 0.5 * t)).then_some((round, t, off))
        };
        let all = [Some((Round::Dots, self.dots_at())), self.settings_at().map(|at| (Round::Settings, at))];
        // The room around them overlaps: the closer one counts.
        let found = all.into_iter().flatten().filter_map(meets).min_by(|a, b| a.2.total_cmp(&b.2));
        found.map(|(round, d, off)| (round, d, off <= DOTS_RADIUS_EM * EM))
    }

    /// The laser meets the back of a body, or the hand is there.
    pub fn from_behind(&self, at: Pose) -> bool {
        self.solid.is_some() && (self.rot.inverse() * at.1 * Vec3::NEG_Z).z > 0.0
    }

    /// Distance from a point to the object's box (0 inside).
    pub fn distance(&self, p: Vec3) -> f32 {
        if self.shot.is_some() {
            return f32::INFINITY;
        }
        let l = self.rot.inverse() * (p - self.pos);
        if let Some((back, front)) = self.solid {
            let near = l.clamp((-self.half).extend(-back), self.half.extend(front));
            return l.distance(near);
        }
        (l.abs() - self.half.extend(self.gap)).max(Vec3::ZERO).length()
    }

    /// The point of its middle sheet a hand touches or its laser meets, from the centre in m
    /// (x right, y up as the viewer at `eye` sees it).
    pub fn spot(&self, at: Pose, eye: Vec3) -> Option<Vec2> {
        let inv = self.shown_rot(eye).inverse();
        let (o, d) = (inv * (at.0 - self.pos), inv * at.1 * Vec3::NEG_Z);
        let on = if o.z.abs() <= TOUCH { o } else { o + d * Some(-o.z / d.z).filter(|t| t.is_finite() && *t > 0.0)? };
        (on.x.abs() <= self.half.x && on.y.abs() <= self.half.y).then_some(on.truncate())
    }

    /// A laser goes through the body before it is this far, and not only over its upper edge.
    fn before(&self, at: Pose, t: f32) -> bool {
        let dir = at.1 * Vec3::NEG_Z;
        self.solid.is_some() && self.ray(at.0, dir).is_some_and(|enters| {
            enters < t - 1e-3 && (self.rot.inverse() * (at.0 + dir * enters - self.pos)).y < self.half.y - 0.012
        })
    }

    pub(super) fn ray(&self, origin: Vec3, dir: Vec3) -> Option<f32> {
        let inv = self.rot.inverse();
        let (o, d) = (inv * (origin - self.pos), inv * dir);
        if self.shot.is_some() {
            return None;
        }
        if let Some((back, front)) = self.solid {
            // Where it goes into the box.
            let (low, high) = ((-self.half).extend(-back), self.half.extend(front));
            let (a, b) = ((low - o) / d, (high - o) / d);
            let (from, to) = (a.min(b).max_element(), a.max(b).min_element());
            return (from > 0.0 && from <= to).then_some(from);
        }
        let t = -o.z / d.z;
        let at = o + d * t;
        (t.is_finite() && t > 0.0 && at.x.abs() <= self.half.x && at.y.abs() <= self.half.y).then_some(t)
    }
}

/// The object a grip of `hand` would take: the nearest one within reach of the hand, else the
/// first one on its laser that is nearer than `limit` (what the laser hits otherwise). An object
/// in the other hand can be taken over.
pub fn grip_target<'a>(bodies: impl Iterator<Item = (u32, &'a Body)> + Clone, hand: usize, at: Pose, limit: f32) -> Option<u32> {
    let free = bodies.filter(|(_, b)| b.real() && b.holder() != Some(hand));
    let near = free.clone().map(|(id, b)| (id, b.distance(at.0), b.pos.distance(at.0))).filter(|n| n.1 <= GRIP_REACH);
    // Inside two boxes at once, the nearer centre decides.
    if let Some(n) = near.min_by(|a, b| a.1.total_cmp(&b.1).then(a.2.total_cmp(&b.2))) {
        return Some(n.0);
    }
    laser_target(free, at, limit.min(LASER_REACH)).map(|t| t.0)
}

/// The first object on a laser, nearer than `limit`, and its distance.
pub fn laser_target<'a>(bodies: impl Iterator<Item = (u32, &'a Body)>, at: Pose, limit: f32) -> Option<(u32, f32)> {
    let dir = at.1 * Vec3::NEG_Z;
    bodies.filter(|(_, b)| b.real()).filter_map(|(id, b)| Some((id, b.ray(at.0, dir)?))).filter(|h| h.1 < limit).min_by(|a, b| a.1.total_cmp(&b.1))
}

/// The node a press of `hand` would take, and its distance: one close to the hand, else one on its
/// laser. Never the node of an object in the same hand.
pub fn node_target<'a>(bodies: impl Iterator<Item = (u32, &'a Body)> + Clone, hand: usize, at: Pose, limit: f32, eye: Vec3) -> Option<((u32, Node), f32)> {
    let bodies = bodies.filter(|(_, b)| b.holder() != Some(hand));
    let near = nodes(bodies.clone(), eye).map(|(id, n)| (id, n.distance(at.0))).filter(|n| n.1 <= NODE_REACH).min_by(|a, b| a.1.total_cmp(&b.1));
    near.or_else(|| node_on_laser(bodies, at, limit, eye))
}

fn nodes<'a>(bodies: impl Iterator<Item = (u32, &'a Body)>, eye: Vec3) -> impl Iterator<Item = ((u32, Node), Vec3)> {
    bodies.filter(|(_, b)| b.real() && b.shot.is_none()).flat_map(move |(id, b)| b.ports().into_iter().map(move |(n, at)| ((id, n), b.place(at.extend(0.0), eye))))
}

/// The first node on a laser, nearer than `limit`, and its distance.
pub fn node_on_laser<'a>(bodies: impl Iterator<Item = (u32, &'a Body)> + Clone, at: Pose, limit: f32, eye: Vec3) -> Option<((u32, Node), f32)> {
    let dir = at.1 * Vec3::NEG_Z;
    let fields = bodies.clone().filter(|(_, b)| b.real()).flat_map(|(id, b)| b.fields.iter().filter_map(move |(n, center, half)| {
        let (t, _) = b.beside(at, center.extend(0.0), *half, eye).filter(|(t, _)| *t < limit && !b.before(at, *t))?;
        Some(((id, *n), t))
    }));
    if let Some(field) = fields.min_by(|a, b| a.1.total_cmp(&b.1)) {
        return Some(field);
    }
    let hidden = bodies.clone();
    nodes(bodies, eye)
        .map(|(id, n)| (id, (n - at.0).dot(dir), n))
        // A little larger further away, where aiming is harder.
        .filter(|&(_, t, n)| t > 0.0 && t < limit && (at.0 + dir * t).distance(n) <= NODE_HIT * (1.0 + 0.5 * t))
        .filter(|((id, _), t, _)| !hidden.clone().any(|(of, b)| of == *id && b.before(at, *t)))
        // Of several on one object the one the laser is closer to, else the first one.
        .min_by(|a, b| {
            let off = |n: &(_, f32, Vec3)| (at.0 + dir * n.1).distance(n.2);
            if a.0.0 == b.0.0 { off(a).total_cmp(&off(b)) } else { a.1.total_cmp(&b.1) }
        })
        .map(|(id, t, _)| (id, t))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HALF: Vec2 = Vec2::new(0.07, 0.06);
    const DT: f32 = 1.0 / 90.0;

    fn hand(x: f32, y: f32, z: f32) -> Pose {
        (Vec3::new(x, y, z), Quat::IDENTITY)
    }

    fn resting(x: f32, z: f32) -> Body {
        Body::new(Vec3::new(x, 0.0, z), Quat::IDENTITY, HALF, State::Resting)
    }

    /// Holds it for a while with the hand moving at `vel`, then lets go and flies on.
    fn throw(vel: Vec3, rate: f32, seconds: f32) -> Body {
        let mut b = resting(0.0, -0.4);
        b.grip(0, hand(0.0, 0.0, -0.3));
        let dt = 1.0 / rate;
        for i in 0..(0.3 * rate) as i32 {
            b.step((i as f32 * dt) as f64, dt, [Some((Vec3::new(0.0, 0.0, -0.3) + vel * i as f32 * dt, Quat::IDENTITY)), None], None, None);
        }
        b.release(Some(Vec3::ZERO));
        for i in 0..(seconds * rate) as i32 {
            b.step(1.0 + (i as f32 * dt) as f64, dt, [None; 2], Some(Vec3::ZERO), None);
        }
        b
    }

    #[test]
    fn it_flies_to_the_hand_and_faces_the_head() {
        let mut b = Body::new(Vec3::new(0.5, 0.2, -2.0), Quat::IDENTITY, HALF, State::Transient { hand: 1, tip: None });
        let h = hand(0.2, -0.3, -0.3);
        for i in 0..60 {
            b.step(i as f64 / 90.0, DT, [None, Some(h)], Some(Vec3::ZERO), None);
        }
        assert!(b.pos.distance(h.0 + AT_HAND) < 0.005, "{:?}", b.pos);
        assert!((b.rot * Vec3::Z).dot((Vec3::ZERO - b.pos).normalize()) > 0.9);
        assert!(grip_target([(1, &b)].into_iter(), 0, h, 9.0).is_none(), "not real yet");
    }

    #[test]
    fn held_it_keeps_its_place_in_the_hand() {
        let mut b = resting(0.0, -0.5);
        b.grip(0, hand(0.0, 0.0, -0.4));
        let turned = Quat::from_rotation_y(1.0);
        b.step(0.0, DT, [Some((Vec3::ONE, turned)), None], None, None);
        assert!(b.pos.abs_diff_eq(Vec3::ONE + turned * Vec3::new(0.0, 0.0, -0.1), 1e-5));
        assert!(b.rot.abs_diff_eq(turned, 1e-5));
    }

    #[test]
    fn a_calm_release_leaves_it_and_a_throw_glides() {
        let calm = throw(Vec3::new(0.2, 0.0, 0.0), 90.0, 1.0);
        assert_eq!(calm.state, State::Resting);
        let start = throw(Vec3::new(1.0, 0.0, 0.0), 90.0, 0.0);
        let end = throw(Vec3::new(1.0, 0.0, 0.0), 90.0, 5.0);
        assert_eq!(end.state, State::Resting, "it comes to rest within reach");
        let way = end.pos.distance(start.pos);
        assert!((0.3..0.5).contains(&way), "{way}");
        let slow_frames = throw(Vec3::new(1.0, 0.0, 0.0), 45.0, 5.0).pos.x - throw(Vec3::new(1.0, 0.0, 0.0), 45.0, 0.0).pos.x;
        assert!((way - slow_frames).abs() < 0.03, "{way} at 90 Hz, {slow_frames} at 45 Hz");
    }

    #[test]
    fn a_gentle_throw_soon_stops_and_a_flick_is_gone() {
        let way = |speed: f32, seconds| {
            let v = Vec3::new(0.0, 0.0, -speed);
            throw(v, 90.0, seconds).pos.distance(throw(v, 90.0, 0.0).pos)
        };
        assert!(way(0.7, 5.0) < 0.25);
        assert!(way(0.7, 1.0) > 0.9 * way(0.7, 5.0), "nearly there after a second");
        assert_eq!(throw(Vec3::new(0.0, 0.0, -1.3), 90.0, 6.0).state, State::Resting);
        assert!(matches!(throw(Vec3::new(0.0, 0.0, -2.0), 90.0, 1.2).state, State::Vanishing { .. }));
        // Faster always goes further.
        let glide = |speed: f32| throw_profile(speed).0 * speed / throw_profile(speed).1;
        assert!((5..80).all(|i| glide(i as f32 / 10.0 + 0.1) > glide(i as f32 / 10.0)));
    }

    #[test]
    fn a_far_throw_vanishes_but_placing_it_far_away_does_not() {
        let far = throw(Vec3::new(0.0, 0.0, -5.0), 90.0, 3.0);
        assert!(matches!(far.state, State::Vanishing { .. }) && far.gone(9.0));
        let mut placed = resting(9.0, 0.0);
        placed.step(0.0, DT, [None; 2], Some(Vec3::ZERO), None);
        assert_eq!(placed.state, State::Resting);
    }

    /// Runs frames with one hand still.
    fn hold(b: &mut Body, at: Pose, frames: i32) {
        for i in 0..frames {
            b.step(i as f64 / 90.0, DT, [Some(at), None], Some(Vec3::ZERO), None);
        }
    }

    #[test]
    fn a_notch_stops_in_front_of_a_surface_from_both_sides() {
        let held = |z: f32| {
            let mut b = resting(0.0, z);
            b.grip(0, hand(0.0, 0.0, 0.0));
            b
        };
        let push = |b: &Body| if let State::Held { push, .. } = b.state { push } else { panic!() };
        let mut b = held(-0.5);
        // Not near it yet; then it would pass it; and there it stays.
        assert!(b.push(true, Some(2.0)) && push(&b) == NOTCH * 0.5);
        assert!(b.push(true, Some(1.3)) && (push(&b) - (1.3 - IN_FRONT - 0.5)).abs() < 1e-5);
        assert!(!b.push(true, Some(1.3)));
        // The hand moved a little.
        assert!(b.push(true, Some(1.27)));
        assert!(b.push(false, Some(1.27)) && push(&b) == NOTCH * 0.5, "back to the notch before");
        // From behind it, back.
        let mut b = held(-3.0);
        assert!(b.push(false, Some(2.1)) && (push(&b) - (2.1 - IN_FRONT - 3.0)).abs() < 1e-5, "2.25 is close behind it");
    }

    #[test]
    fn notches_push_it_away_and_pull_it_into_the_hand() {
        let at = hand(0.0, 0.0, -0.45);
        let mut b = resting(0.0, -0.5);
        b.grip(0, at);
        assert!(!b.push(false, None), "it is in the hand already");
        for notches in [0.5, 1.0, 2.0] {
            assert!(b.push(true, None));
            hold(&mut b, at, 60);
            assert!((b.pos.z - (-0.5 - notches * NOTCH)).abs() < 1e-3, "{:?}", b.pos);
        }
        // Gripped with the laser: back in notches, then all the way into the hand.
        let mut b = resting(0.0, -2.0);
        b.grip(0, hand(0.0, 0.0, 0.0));
        for (moves, z) in [(true, -1.25), (true, -0.5), (true, -IN_HAND), (false, -IN_HAND)] {
            assert_eq!(b.push(false, None), moves);
            hold(&mut b, hand(0.0, 0.0, 0.0), 60);
            assert!((b.pos.z - z).abs() < 1e-3, "{:?} for {z}", b.pos);
        }
    }

    #[test]
    fn at_a_distance_it_moves_on_a_sphere_and_a_turn_does_not_throw_it() {
        let mut b = resting(0.0, -3.0);
        b.grip(0, hand(0.0, 0.0, 0.0));
        for i in 0..30 {
            let turned = (Vec3::ZERO, Quat::from_rotation_y(i as f32 * 0.03));
            b.step(i as f64 / 90.0, DT, [Some(turned), None], Some(Vec3::ZERO), None);
            assert!((b.pos.length() - 3.0).abs() < 1e-3);
        }
        assert!(b.pos.x < -1.5);
        b.release(Some(Vec3::ZERO));
        assert_eq!(b.state, State::Resting);
    }

    #[test]
    fn let_go_on_its_way_it_still_reaches_the_hand() {
        let mut b = resting(0.0, -2.0);
        let h = hand(0.2, 0.0, -0.3);
        b.settle(Some(h));
        hold(&mut b, h, 120);
        assert!(b.state == State::Resting && b.pos.distance(h.0 + AT_HAND) < 0.01);
    }

    #[test]
    fn a_spot_is_found_by_touch_by_laser_and_from_behind() {
        let b = resting(0.0, -0.5);
        let near = |p: Option<Vec2>, x: f32| assert!(p.unwrap().abs_diff_eq(Vec2::new(x, 0.02), 1e-5), "{p:?}");
        near(b.spot(hand(0.03, 0.02, -0.48), Vec3::ZERO), 0.03);
        near(b.spot(hand(0.03, 0.02, 0.0), Vec3::ZERO), 0.03);
        let behind = (Vec3::new(0.03, 0.02, -1.0), Quat::from_rotation_y(std::f32::consts::PI));
        near(b.spot(behind, Vec3::new(0.0, 0.0, -1.5)), -0.03);
        assert_eq!(b.spot(hand(0.2, 0.0, 0.0), Vec3::ZERO), None);
    }

    #[test]
    fn the_floor_stops_it() {
        let mut b = resting(0.0, -0.5);
        b.state = State::Flying { vel: Vec3::new(0.0, -4.0, 0.0), spin: Vec3::ZERO, drag: 1.2, limit: REACH };
        for i in 0..200 {
            b.step(i as f64 / 90.0, DT, [None; 2], Some(Vec3::ZERO), Some(-1.0));
        }
        assert_eq!((b.pos.y, b.state), (-1.0 + HALF.y, State::Resting));
    }

    #[test]
    fn the_nearest_object_in_reach_is_gripped_before_one_on_the_laser() {
        let (a, b, far) = (resting(-0.12, -0.5), resting(0.12, -0.5), resting(0.0, -1.5));
        let all = [(1, &a), (2, &b), (3, &far)];
        assert_eq!(grip_target(all.into_iter(), 0, hand(-0.02, 0.0, -0.5), 9.0), Some(1));
        assert_eq!(grip_target(all.into_iter(), 0, hand(0.03, 0.0, -0.5), 9.0), Some(2));
        assert_eq!(grip_target(all.into_iter(), 0, hand(0.0, 0.0, 0.0), 9.0), Some(3), "between the two, on the laser");
        assert_eq!(grip_target(all.into_iter(), 0, hand(0.0, 0.0, 0.0), 1.0), None, "a window is in front of it");
    }

    #[test]
    fn overlapping_objects_go_by_their_centres_and_the_other_hand_can_take_over() {
        let (a, mut b) = (resting(0.0, -0.5), resting(0.05, -0.5));
        assert_eq!(grip_target([(1, &a), (2, &b)].into_iter(), 0, hand(0.04, 0.0, -0.5), 9.0), Some(2));
        b.grip(0, hand(0.0, 0.0, -0.5));
        assert_eq!(grip_target([(2, &b)].into_iter(), 0, hand(0.04, 0.0, -0.5), 9.0), None);
        assert_eq!(grip_target([(2, &b)].into_iter(), 1, hand(0.04, 0.0, -0.5), 9.0), Some(2));
    }

    #[test]
    fn the_node_is_for_the_other_hand() {
        let mut b = resting(0.0, -0.5);
        b.grip(0, hand(0.0, 0.0, -0.4));
        let eye = Vec3::ZERO;
        let node_target = |bodies, hand, at, limit| node_target(bodies, hand, at, limit, eye);
        let bodies = [(7, &b)];
        for a in [Node::Copy, Node::Move] {
            let n = b.node(a, eye);
            assert_eq!(node_target(bodies.into_iter(), 1, (n + Vec3::Y * -0.02, Quat::IDENTITY), 9.0).map(|t| t.0), Some((7, a)), "touched");
            assert_eq!(node_target(bodies.into_iter(), 1, hand(n.x, n.y, 0.0), 9.0).map(|t| t.0), Some((7, a)), "pointed at");
            assert_eq!(node_target(bodies.into_iter(), 1, hand(n.x, n.y, 0.0), 0.2), None, "behind a window");
            assert_eq!(node_target(bodies.into_iter(), 0, hand(n.x, n.y, 0.0), 9.0), None, "the holding hand");
            // From far away both are in reach of the laser: the closer one counts.
            assert_eq!(node_target(bodies.into_iter(), 1, hand(n.x * 0.8, n.y, 6.0), 9.0).map(|t| t.0), Some((7, a)));
        }
        let behind = Vec3::NEG_Z * 2.0;
        assert!(b.node(Node::Copy, eye).x < 0.0 && b.node(Node::Copy, behind).x > 0.0, "left for the viewer");
    }

    #[test]
    fn it_can_be_read_from_behind() {
        let b = resting(0.0, -0.5);
        assert!((b.shown_rot(Vec3::ZERO) * Vec3::Z).z > 0.9);
        assert!((b.shown_rot(Vec3::new(0.0, 0.0, -2.0)) * Vec3::Z).z < -0.9);
    }
}
