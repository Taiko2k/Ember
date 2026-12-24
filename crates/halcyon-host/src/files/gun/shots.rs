//! Shots into windows. Which folder is there is found out with a drag of our own, one at a time, and
//! each takes a moment; meanwhile the user shoots on. So these wait in line, each with the laser as it
//! was. No file is sent before the line is empty: an arriving one would push the folders of a
//! window around, under a shot that still has to find its own.

use std::collections::VecDeque;
use std::path::PathBuf;

use glam::Vec3;

/// The pointer rests over the window this long, so that the app sees the drag, s.
const DWELL: f64 = 0.2;
/// Between two of them, for the window to be as it was.
const PAUSE: f64 = 0.12;
/// Longest time for one of them to be over its window, s.
const LONGEST: f64 = 4.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    pub path: PathBuf,
    pub moved: bool,
    /// The laser: where from, and its direction.
    pub ray: (Vec3, Vec3),
}

/// A file whose folder is known.
#[derive(Clone, Debug, PartialEq)]
pub struct Order {
    pub path: PathBuf,
    pub moved: bool,
    pub folder: PathBuf,
}

struct Look {
    shot: Shot,
    since: f64,
    /// Over the window since then.
    over: Option<f64>,
    let_go: bool,
}

#[derive(Default)]
pub struct Shots {
    line: VecDeque<Shot>,
    look: Option<Look>,
    /// The next one may begin.
    after: f64,
    ready: Vec<Order>,
}

impl Shots {
    pub fn add(&mut self, shot: Shot) {
        self.line.push_back(shot);
    }

    pub fn send(&mut self, order: Order) {
        self.ready.push(order);
    }

    /// The next drag is to begin.
    pub fn due(&self, now: f64) -> bool {
        self.look.is_none() && !self.line.is_empty() && now >= self.after
    }

    pub fn begin(&mut self, now: f64) {
        if self.look.is_none() {
            self.look = self.line.pop_front().map(|shot| Look { shot, since: now, over: None, let_go: false });
        }
    }

    /// Where the pointer of the drag that goes on has to be.
    pub fn ray(&self) -> Option<(Vec3, Vec3)> {
        self.look.as_ref().map(|l| l.shot.ray)
    }

    pub fn looking(&self) -> bool {
        self.look.is_some()
    }

    /// Once per frame; `over`: the button is down and the pointer over a window. True: let go now.
    pub fn lands(&mut self, now: f64, over: bool) -> bool {
        let Some(l) = self.look.as_mut().filter(|l| !l.let_go) else { return false };
        l.over = if over { l.over.or(Some(now)) } else { None };
        l.let_go = l.over.is_some_and(|t| now - t >= DWELL) || now - l.since > LONGEST;
        l.let_go
    }

    /// The drag has an answer, or none will come.
    pub fn found(&mut self, now: f64) -> Option<Shot> {
        self.after = now + PAUSE;
        self.look.take().map(|l| l.shot)
    }

    /// Files that can go now.
    pub fn ready(&mut self) -> Vec<Order> {
        if self.look.is_none() && self.line.is_empty() { std::mem::take(&mut self.ready) } else { Vec::new() }
    }

    /// The gun can shoot into no window now: those that wait for one.
    pub fn give_up(&mut self) -> Vec<Shot> {
        self.look.take().map(|l| l.shot).into_iter().chain(self.line.drain(..)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(name: &str) -> Shot {
        Shot { path: name.into(), moved: true, ray: (Vec3::ZERO, Vec3::NEG_Z) }
    }

    #[test]
    fn one_window_is_asked_at_a_time_and_files_wait_for_all() {
        let mut s = Shots::default();
        s.add(shot("a"));
        s.add(shot("b"));
        assert!(s.due(1.0));
        s.begin(1.0);
        assert!(!s.due(1.0) && s.ray().is_some());
        // It has to be over the window for a moment, without a gap.
        assert!(!s.lands(1.1, true) && !s.lands(1.2, false) && !s.lands(1.3, true) && !s.lands(1.45, true));
        assert!(s.lands(1.51, true) && !s.lands(1.6, true), "once");
        assert_eq!((s.found(2.0), s.ray()), (Some(shot("a")), None));
        s.send(Order { path: "a".into(), moved: true, folder: "/to".into() });
        assert!(s.ready().is_empty(), "b is still to look");
        assert!(!s.due(2.0) && s.due(2.2));
        s.begin(2.2);
        assert!(!s.lands(2.3, false) && s.lands(9.0, false), "never over a window");
        assert_eq!(s.found(9.0), Some(shot("b")));
        assert_eq!((s.ready().len(), s.ready().len()), (1, 0));
        s.add(shot("c"));
        s.begin(10.0);
        s.add(shot("d"));
        assert_eq!(s.give_up(), [shot("c"), shot("d")]);
        assert!(!s.looking() && !s.due(99.0));
    }
}
