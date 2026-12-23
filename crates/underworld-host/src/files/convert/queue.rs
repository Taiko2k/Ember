//! The queue of all video converters: one conversion at a time, the others wait in their order. Only
//! the state; who does the work is told what to begin and what to stop.

use super::super::gizmo::{Bar, Doing};
use super::plan;
use super::program::Stop;
use super::work::Going;

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Waiting,
    /// Since when, s.
    Running { since: f64, going: Going },
    Failed(String),
}

/// `W`: what the work needs.
pub struct Job<W> {
    pub id: u64,
    /// The gizmo it is from.
    pub object: u32,
    /// The activation it is from: that may bring several.
    pub run: u64,
    pub label: String,
    pub detail: String,
    pub state: State,
    pub stop: Stop,
    pub work: W,
}

pub struct Queue<W> {
    jobs: Vec<Job<W>>,
    next: u64,
}

impl<W> Queue<W> {
    pub fn new() -> Self {
        Self { jobs: Vec::new(), next: 1 }
    }

    pub fn add(&mut self, object: u32, run: u64, label: String, detail: String, work: W) -> u64 {
        let id = self.next;
        self.next += 1;
        self.jobs.push(Job { id, object, run, label, detail, state: State::Waiting, stop: Stop::default(), work });
        id
    }

    /// The one to begin now, if none is running.
    pub fn begin(&mut self, now: f64) -> Option<&mut Job<W>> {
        if self.jobs.iter().any(|j| matches!(j.state, State::Running { .. })) {
            return None;
        }
        let job = self.jobs.iter_mut().find(|j| j.state == State::Waiting)?;
        job.state = State::Running { since: now, going: Going::On(None) };
        Some(job)
    }

    pub fn goes(&mut self, id: u64, to: Going) -> Option<u32> {
        let job = self.jobs.iter_mut().find(|j| j.id == id)?;
        if let State::Running { going, .. } = &mut job.state {
            *going = to;
        }
        Some(job.object)
    }

    /// It is over: it leaves, or stays to say why not.
    pub fn end(&mut self, id: u64, failed: Option<String>) -> Option<(u32, u64)> {
        let at = self.jobs.iter().position(|j| j.id == id)?;
        let of = (self.jobs[at].object, self.jobs[at].run);
        match failed {
            Some(why) => self.jobs[at].state = State::Failed(why),
            None => drop(self.jobs.remove(at)),
        }
        Some(of)
    }

    /// The user doesn't want it: a waiting one or a failed one goes at once; a running one is told
    /// to stop, and goes when it has. What it was of, if it went and had not ended before.
    pub fn cancel(&mut self, object: u32, id: u64) -> Option<(u32, u64)> {
        let at = self.jobs.iter().position(|j| j.id == id && j.object == object)?;
        self.jobs[at].stop.now();
        if matches!(self.jobs[at].state, State::Running { .. }) {
            return None;
        }
        let job = self.jobs.remove(at);
        (job.state == State::Waiting).then_some((job.object, job.run))
    }

    /// Its gizmo is gone.
    pub fn forget(&mut self, object: u32) {
        self.jobs.retain(|j| {
            if j.object == object {
                j.stop.now();
            }
            // The one that runs still holds the place, until it has stopped.
            j.object != object || matches!(j.state, State::Running { .. })
        });
    }

    pub fn stop_all(&mut self) {
        self.jobs.iter().for_each(|j| j.stop.now());
        self.jobs.retain(|j| matches!(j.state, State::Running { .. }));
    }

    /// Something of an activation is still to come.
    pub fn open(&self, run: u64) -> bool {
        self.jobs.iter().any(|j| j.run == run && !matches!(j.state, State::Failed(_)))
    }

    /// What a gizmo shows: the running one first, then what failed, so that this is always in view,
    /// then the others.
    pub fn bars(&self, object: u32, now: f64) -> Vec<Bar> {
        let place = |j: &&Job<W>| match j.state {
            State::Running { .. } => 0,
            State::Failed(_) => 1,
            State::Waiting => 2,
        };
        let mut of: Vec<&Job<W>> = self.jobs.iter().filter(|j| j.object == object).collect();
        of.sort_by_key(place);
        of.into_iter().map(|j| {
            let bar = |doing, status: String, detail: &str| Bar { id: j.id, label: j.label.clone(), detail: detail.into(), status, doing };
            match &j.state {
                State::Waiting => bar(Doing::Waiting, "Waiting".into(), &j.detail),
                State::Failed(why) => bar(Doing::Failed, String::new(), why),
                State::Running { .. } if j.stop.asked() => bar(Doing::Running(None), "Stopping".into(), &j.detail),
                State::Running { going: Going::Finishing, .. } => bar(Doing::Running(Some(100)), "Finishing".into(), &j.detail),
                State::Running { going: Going::On(None), .. } => bar(Doing::Running(None), "Starting".into(), &j.detail),
                State::Running { since, going: Going::On(Some(f)) } => {
                    let percent = (f.clamp(0.0, 0.99) * 100.0) as u8;
                    let left = plan::left(*f, now - since).map_or(String::new(), |l| format!("  ·  {l}"));
                    bar(Doing::Running(Some(percent)), format!("{percent}%{left}"), &j.detail)
                }
            }
        }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn three() -> (Queue<()>, [u64; 3]) {
        let mut q = Queue::new();
        let ids = ["a", "b", "c"].map(|n| q.add(1, 10, n.into(), "MP4".into(), ()));
        (q, ids)
    }

    fn shown(q: &Queue<()>, now: f64) -> Vec<String> {
        q.bars(1, now).into_iter().map(|b| format!("{} {}", b.label, b.status)).collect()
    }

    #[test]
    fn one_at_a_time_in_their_order() {
        let (mut q, [a, b, c]) = three();
        let other = q.add(2, 11, "d".into(), String::new(), ());
        assert_eq!(q.begin(0.0).unwrap().id, a);
        assert!(q.begin(0.0).is_none(), "also when another gizmo asks");
        q.goes(a, Going::On(Some(0.425)));
        assert_eq!(shown(&q, 60.0), ["a 42%  ·  85 s left", "b Waiting", "c Waiting"]);
        assert_eq!(q.end(a, None), Some((1, 10)));
        assert!(q.open(10) && q.begin(1.0).unwrap().id == b);
        q.end(b, None);
        assert_eq!(q.begin(1.0).unwrap().id, c);
        q.end(c, None);
        assert!(!q.open(10) && q.open(11) && q.begin(1.0).unwrap().id == other);
    }

    #[test]
    fn waiting_and_running_ones_can_be_cancelled() {
        let (mut q, [a, b, c]) = three();
        q.begin(0.0);
        assert_eq!(q.cancel(1, b), Some((1, 10)));
        assert_eq!(q.cancel(2, c), None, "another gizmo has no say");
        let stop = q.jobs[0].stop.clone();
        assert_eq!((q.cancel(1, a), stop.asked()), (None, true));
        assert_eq!(shown(&q, 0.0), ["a Stopping", "c Waiting"]);
        assert!(q.begin(0.0).is_none(), "it has not stopped yet");
        q.end(a, None);
        assert_eq!(q.begin(0.0).unwrap().id, c);
    }

    #[test]
    fn a_failed_one_stays_until_it_is_dismissed() {
        let (mut q, [a, b, _]) = three();
        q.begin(0.0);
        q.end(a, Some("The disk is full".into()));
        assert_eq!(q.begin(0.0).unwrap().id, b, "the others go on");
        let bars = q.bars(1, 0.0);
        assert_eq!((bars[0].label.as_str(), bars[1].label.as_str(), bars[1].detail.as_str(), bars[1].doing), ("b", "a", "The disk is full", Doing::Failed));
        assert_eq!((q.cancel(1, a), q.bars(1, 0.0).len()), (None, 2), "its run knows already");
    }

    #[test]
    fn a_gizmo_that_goes_takes_its_jobs_along() {
        let (mut q, [a, ..]) = three();
        let d = q.add(2, 11, "d".into(), String::new(), ());
        q.begin(0.0);
        let stop = q.jobs[0].stop.clone();
        q.forget(1);
        assert!(stop.asked() && q.bars(1, 0.0).len() == 1 && q.begin(0.0).is_none());
        q.end(a, None);
        assert_eq!(q.begin(0.0).unwrap().id, d);
        q.stop_all();
        assert!(q.jobs[0].stop.asked());
    }
}
