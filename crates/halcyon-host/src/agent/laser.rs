//! The agents' own lasers (CONCEPT/LOCAL-AGENT.md): from an orb to the file, folder or object that its
//! agent works on, with a border round that. Only what the user can see is pointed at. A tool is
//! often done within a frame, so each shot stays for a moment, and the next one waits for it.

use std::collections::VecDeque;

use glam::{Quat, Vec2, Vec3};

use super::Backend;
use super::event::Touched;

/// On its way to what it points at, s.
const FLIGHT: f64 = 0.12;
/// A shot stays this long while others wait, s.
const SHORTEST: f64 = 0.4;
/// And after the tool is done, if none does, s.
const LINGER: f64 = 1.2;
/// More than this wait only in a flood: the oldest go.
const MOST: usize = 24;

/// Pieces of a bent laser.
const PIECES: usize = 14;

/// What a laser is on: its outline, a closed line, and its middle.
#[derive(Clone, Debug, PartialEq)]
pub struct Outline {
    pub middle: Vec3,
    pub edge: Vec<Vec3>,
    /// How far the laser bends on its way, to pass before a surface that is not flat, m.
    pub over: Vec3,
}

impl Outline {
    pub fn flat(middle: Vec3, rot: Quat, half: Vec2) -> Self {
        let at = |x: f32, y: f32| middle + rot * Vec3::new(x * half.x, y * half.y, 0.0);
        Self { middle, edge: vec![at(-1.0, 1.0), at(1.0, 1.0), at(1.0, -1.0), at(-1.0, -1.0)], over: Vec3::ZERO }
    }

    /// Its sides, from and to.
    pub fn sides(&self) -> impl Iterator<Item = (Vec3, Vec3)> {
        self.edge.iter().zip(self.edge.iter().cycle().skip(1)).map(|(a, b)| (*a, *b))
    }
}

/// This frame's laser of one agent: the part of the way from its orb that it covers.
#[derive(Clone, Debug, PartialEq)]
pub struct Beam {
    pub part: [f32; 2],
    pub on: Outline,
}

impl Beam {
    /// The part of its way from the orb at `from` that it covers, as a line.
    pub fn path(&self, from: Vec3) -> Vec<Vec3> {
        let to = self.on.middle;
        let pieces = if self.on.over == Vec3::ZERO { 1 } else { PIECES };
        (0..=pieces).map(|i| {
            let t = self.part[0] + (self.part[1] - self.part[0]) * i as f32 / pieces as f32;
            from.lerp(to, t) + self.on.over * (4.0 * t * (1.0 - t))
        }).collect()
    }

    pub fn landed(&self) -> bool {
        self.part[1] >= 1.0 && self.part[0] <= 0.0
    }
}

struct Shot {
    on: Touched,
    since: f64,
    /// Nothing holds it any longer.
    ends: Option<f64>,
}

#[derive(Default)]
struct Laser {
    waiting: VecDeque<Touched>,
    shot: Option<Shot>,
}

#[derive(Default)]
pub struct Lasers(Vec<(Backend, Laser)>);

impl Lasers {
    /// Once per frame for each agent. `new`: what its tools have begun to work on; `at_work`: the
    /// last of them is not done; `seen`: where that is, if it is in view.
    pub fn frame(&mut self, b: Backend, now: f64, new: impl IntoIterator<Item = Touched>, at_work: bool, seen: impl Fn(&Touched) -> Option<Outline>) -> Option<Beam> {
        let i = self.0.iter().position(|l| l.0 == b).unwrap_or_else(|| {
            self.0.push((b, Laser::default()));
            self.0.len() - 1
        });
        let l = &mut self.0[i].1;
        for t in new {
            // Reading on in the same file is one shot.
            if l.waiting.back().or(l.shot.as_ref().filter(|s| s.ends.is_none()).map(|s| &s.on)) != Some(&t) {
                l.waiting.push_back(t);
            }
        }
        let flood = l.waiting.len().saturating_sub(MOST);
        l.waiting.drain(..flood);
        if l.shot.as_ref().is_none_or(|s| s.ends.is_some() || now - s.since >= SHORTEST) {
            // What is not in view keeps nobody waiting. The last one may still come into view while
            // the agent is at it.
            while let Some(on) = l.waiting.pop_front() {
                let last = l.waiting.is_empty() && at_work;
                if last || seen(&on).is_some() {
                    l.shot = Some(Shot { on, since: now, ends: None });
                    break;
                }
            }
        }
        let shot = l.shot.as_mut()?;
        if shot.ends.is_none() && !at_work && now - shot.since >= LINGER {
            shot.ends = Some(now);
        }
        let part = |t: f64| ((t / FLIGHT) as f32).clamp(0.0, 1.0);
        let part = [shot.ends.map_or(0.0, |t| part(now - t)), part(now - shot.since)];
        if part[0] >= 1.0 {
            l.shot = None;
            return None;
        }
        Some(Beam { part, on: seen(&shot.on)? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: Backend = Backend::Local;

    fn file(n: &str) -> Touched {
        Touched::File(n.into())
    }

    /// All but "hidden" is in view.
    fn seen(t: &Touched) -> Option<Outline> {
        let x = match t {
            Touched::File(p) if p.ends_with("hidden") => return None,
            Touched::File(p) => p.as_os_str().len() as f32,
            Touched::Object(id) => *id as f32,
        };
        Some(Outline::flat(Vec3::X * x, Quat::IDENTITY, Vec2::ONE))
    }

    #[test]
    fn a_quick_tool_is_still_seen_and_the_next_waits_for_it() {
        let mut l = Lasers::default();
        let mut at = |t: f64, new: Vec<Touched>, work: bool| l.frame(B, t, new, work, seen).map(|b| (b.on.middle.x, b.landed()));
        assert_eq!(at(0.0, vec![], false), None);
        // All in one frame, and done by the next.
        assert_eq!(at(1.0, vec![file("a"), file("hidden"), file("bbb")], false), Some((1.0, false)));
        assert_eq!(at(1.2, vec![], false), Some((1.0, true)));
        assert_eq!(at(1.45, vec![], false).unwrap().0, 3.0, "past what is not in view");
        assert_eq!(at(2.6, vec![], false), Some((3.0, true)));
        assert!(!at(2.7, vec![], false).unwrap().1 || at(2.75, vec![], false).is_some_and(|b| !b.1), "it leaves the orb");
        assert_eq!(at(3.0, vec![], false), None);
    }

    #[test]
    fn it_stays_while_the_agent_is_at_it_and_comes_when_that_is_in_view() {
        let mut l = Lasers::default();
        assert!(l.frame(B, 0.0, [file("hidden")], true, seen).is_none());
        let now_seen = |_: &Touched| seen(&file("a"));
        assert!(l.frame(B, 9.0, [], true, now_seen).unwrap().landed());
        assert!(l.frame(B, 30.0, [file("hidden")], true, now_seen).unwrap().landed(), "the same again");
        // Another agent has its own.
        assert!(l.frame(Backend::Claude, 30.0, [], true, now_seen).is_none());
        assert!(l.frame(B, 30.1, [], false, now_seen).is_some());
        assert!(l.frame(B, 30.5, [], false, now_seen).is_none());
    }

    #[test]
    fn a_bent_laser_begins_at_the_orb_and_ends_on_the_thing() {
        let mut b = Beam { part: [0.0, 1.0], on: seen(&Touched::Object(2)).unwrap() };
        assert_eq!(b.path(Vec3::Y), [Vec3::Y, Vec3::X * 2.0], "straight");
        b.on.over = Vec3::Z * 0.2;
        let p = b.path(Vec3::Y);
        assert_eq!((p[0], p[PIECES]), (Vec3::Y, Vec3::X * 2.0));
        assert!((p[PIECES / 2].z - 0.2).abs() < 1e-6);
    }

    #[test]
    fn a_border_is_closed() {
        let o = seen(&Touched::Object(2)).unwrap();
        let s: Vec<_> = o.sides().collect();
        assert_eq!((s.len(), s[3].1), (4, s[0].0));
    }
}
