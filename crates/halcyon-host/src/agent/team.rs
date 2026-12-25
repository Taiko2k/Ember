//! The agents that are switched on, each with its own process, conversation and orb, and which of
//! them the voice shortcut talks to. Nothing here blocks: an agent's process starts on its first
//! request.

use std::collections::VecDeque;
use std::time::Instant;

use serde_json::{Value, json};

use super::{Agent, AgentState, Backend, BubbleKind, Poll};

/// A set of agents, small enough to copy with the settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AgentSet(u8);

impl AgentSet {
    fn bit(b: Backend) -> u8 {
        1 << Backend::ALL.iter().position(|x| *x == b).unwrap_or_default()
    }

    pub fn has(self, b: Backend) -> bool {
        self.0 & Self::bit(b) != 0
    }

    pub fn set(&mut self, b: Backend, on: bool) {
        if on {
            self.0 |= Self::bit(b);
        } else {
            self.0 &= !Self::bit(b);
        }
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// In the order of [`Backend::ALL`].
    pub fn iter(self) -> impl Iterator<Item = Backend> {
        Backend::ALL.into_iter().filter(move |b| self.has(*b))
    }
}

impl FromIterator<Backend> for AgentSet {
    fn from_iter<I: IntoIterator<Item = Backend>>(it: I) -> Self {
        let mut s = Self::default();
        it.into_iter().for_each(|b| s.set(b, true));
        s
    }
}

/// A list of ids in JSON and TOML. Unknown names are left out, so that a file of a newer version
/// still loads.
impl serde::Serialize for AgentSet {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.iter().map(Backend::id))
    }
}

impl<'de> serde::Deserialize<'de> for AgentSet {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Vec::<String>::deserialize(d)?.iter().filter_map(|s| s.parse().ok()).collect())
    }
}

pub struct Member {
    pub backend: Backend,
    pub agent: Agent,
    /// Tool calls that its orb has yet to show.
    pub pulses: u32,
}

#[derive(Default)]
pub struct Team {
    members: Vec<Member>,
    selected: Option<Backend>,
    /// Requests (for whom, transcript, context) that wait until nobody else is at work.
    waiting: VecDeque<(Backend, String, String)>,
    /// Bumped when an agent comes, goes or is selected.
    changes: u64,
}

impl Team {
    /// Starts and ends agents so that exactly `want` are on. Those that stay keep their
    /// conversation. Returns whether anything changed.
    pub fn sync(&mut self, want: AgentSet, selected: Backend, mut make: impl FnMut(Backend) -> Agent) -> bool {
        let before = (self.members.len(), self.selected);
        let had: AgentSet = self.members.iter().map(|m| m.backend).collect();
        // Dropping an agent ends its process.
        self.members.retain(|m| want.has(m.backend));
        self.waiting.retain(|w| want.has(w.0));
        for b in want.iter().filter(|b| !had.has(*b)) {
            self.members.push(Member { backend: b, agent: make(b), pulses: 0 });
        }
        self.members.sort_by_key(|m| Backend::ALL.iter().position(|b| *b == m.backend));
        self.selected = if want.has(selected) { Some(selected) } else { self.selected.filter(|b| want.has(*b)).or_else(|| want.iter().next()) };
        let changed = had != want || before != (self.members.len(), self.selected);
        self.changes += u64::from(changed);
        changed
    }

    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    pub fn selected(&self) -> Option<Backend> {
        self.selected
    }

    /// Later requests go to `b`. False if it is off.
    pub fn select(&mut self, b: Backend) -> bool {
        if self.get(b).is_none() {
            return false;
        }
        if self.selected != Some(b) {
            self.selected = Some(b);
            self.changes += 1;
        }
        true
    }

    pub fn get(&self, b: Backend) -> Option<&Agent> {
        self.members.iter().find(|m| m.backend == b).map(|m| &m.agent)
    }

    pub fn get_mut(&mut self, b: Backend) -> Option<&mut Agent> {
        self.members.iter_mut().find(|m| m.backend == b).map(|m| &mut m.agent)
    }

    /// The one that a request without a name is for.
    pub fn current(&mut self) -> Option<&mut Agent> {
        self.selected.and_then(|b| self.get_mut(b))
    }

    pub fn state(&self, b: Backend) -> AgentState {
        self.get(b).map_or(AgentState::Idle, |a| a.state)
    }

    pub fn busy(&self, b: Backend) -> bool {
        self.get(b).is_some_and(|a| a.busy)
    }

    /// Another agent that is at work. They all edit the same repository, so only one may.
    pub fn at_work_besides(&self, b: Backend) -> Option<Backend> {
        self.members.iter().find(|m| m.backend != b && m.agent.busy && m.backend.works_on_repository() && b.works_on_repository()).map(|m| m.backend)
    }

    /// A request for `b`. While another agent is at work it waits, and that one is returned.
    pub fn ask(&mut self, b: Backend, transcript: &str, context: &str) -> Result<(), Option<Backend>> {
        let other = self.at_work_besides(b).or_else(|| self.waiting.iter().map(|w| w.0).find(|w| *w != b && b.works_on_repository()));
        let a = self.get_mut(b).ok_or(None)?;
        a.acknowledge_error();
        let Some(other) = other else {
            a.send(transcript, context);
            return Ok(());
        };
        a.push(BubbleKind::Note, format!("Waiting for {} to finish.", other.label()));
        self.waiting.push_back((b, transcript.to_string(), context.to_string()));
        Err(Some(other))
    }

    /// Ends the turn of `b` and forgets what waits for it.
    pub fn stop(&mut self, b: Backend) {
        let before = self.waiting.len();
        self.waiting.retain(|w| w.0 != b);
        let dropped = self.waiting.len() != before;
        if let Some(a) = self.get_mut(b) {
            if dropped && !a.busy {
                a.push(BubbleKind::Note, "Stopped.".into());
            }
            a.stop();
        }
    }

    /// Working, or with a request that waits: there is something to stop.
    pub fn engaged(&self, b: Backend) -> bool {
        self.busy(b) || self.waiting.iter().any(|w| w.0 == b)
    }

    /// Once per frame.
    pub fn poll(&mut self, now: Instant, mut each: impl FnMut(Backend, &mut Agent, &Poll)) {
        for m in &mut self.members {
            let p = m.agent.poll(now);
            m.pulses += p.pulses;
            each(m.backend, &mut m.agent, &p);
        }
        if let Some(&(b, ..)) = self.waiting.front()
            && self.at_work_besides(b).is_none()
            && let Some((_, transcript, context)) = self.waiting.pop_front()
            && let Some(a) = self.get_mut(b)
        {
            a.send(&transcript, &context);
        }
    }

    pub fn take_pulses(&mut self, b: Backend) -> u32 {
        self.members.iter_mut().find(|m| m.backend == b).map_or(0, |m| std::mem::take(&mut m.pulses))
    }

    /// Changes whenever [`Self::to_json`] may.
    pub fn rev(&self) -> (u64, u64) {
        (self.changes, self.members.iter().map(|m| m.agent.rev).sum())
    }

    /// For the agent module: every agent that is on, with its bubbles.
    pub fn to_json(&self) -> Value {
        let agents: Vec<Value> = self
            .members
            .iter()
            .map(|m| {
                let mut v = m.agent.to_json();
                v["id"] = json!(m.backend.id());
                v["slot"] = json!(Backend::ALL.iter().position(|b| *b == m.backend));
                v["waiting"] = json!(self.waiting.iter().any(|w| w.0 == m.backend));
                v["name"] = json!(m.backend.label());
                // It can be told to forget the conversation.
                v["forgets"] = json!(m.backend == Backend::Local && !m.agent.bubbles.is_empty());
                v["selected"] = json!(self.selected == Some(m.backend));
                v
            })
            .collect();
        json!({ "agents": agents })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::AgentCfg;
    use std::time::Duration;

    fn fake(backend: Backend) -> Agent {
        Agent::new(AgentCfg {
            backend,
            effort: None,
            fake: Some(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/fake-agent.jsonl").into()),
            binary: None,
            cwd: ".".into(),
            allowed_tools: String::new(),
            model: None,
        })
    }

    fn set(b: &[Backend]) -> AgentSet {
        b.iter().copied().collect()
    }

    #[test]
    fn a_set_is_a_list_of_names() {
        let s = set(&[Backend::Qwen, Backend::Codex]);
        assert_eq!(serde_json::to_string(&s).unwrap(), r#"["codex","qwen"]"#);
        assert_eq!(serde_json::from_str::<AgentSet>(r#"["qwen","future","codex"]"#).unwrap(), s);
        assert!(serde_json::from_str::<AgentSet>("[]").unwrap().is_empty());
    }

    #[test]
    fn switching_one_leaves_the_others_and_their_conversations_alone() {
        let mut t = Team::default();
        assert!(t.sync(set(&[Backend::Codex, Backend::Claude]), Backend::Claude, fake));
        t.get_mut(Backend::Codex).unwrap().send("hello", "{}");
        assert!(t.busy(Backend::Codex) && !t.busy(Backend::Claude));
        assert_eq!(t.at_work_besides(Backend::Claude), Some(Backend::Codex));
        assert_eq!(t.at_work_besides(Backend::Codex), None);
        assert!(t.sync(set(&[Backend::Codex, Backend::Gemini]), Backend::Claude, fake));
        assert_eq!(t.get(Backend::Codex).unwrap().bubbles.len(), 1);
        assert!(t.get(Backend::Claude).is_none());
        // The selected one was switched off: another takes over.
        assert_eq!(t.selected(), Some(Backend::Codex));
        assert!(!t.sync(set(&[Backend::Codex, Backend::Gemini]), Backend::Codex, fake));
        t.sync(AgentSet::default(), Backend::Codex, fake);
        assert!(t.is_empty() && t.selected().is_none() && t.current().is_none());
    }

    #[test]
    fn a_request_waits_while_another_agent_works() {
        let mut t = Team::default();
        t.sync(set(&[Backend::Codex, Backend::Claude]), Backend::Codex, fake);
        assert_eq!(t.ask(Backend::Codex, "one", "{}"), Ok(()));
        assert_eq!(t.ask(Backend::Claude, "two", "{}"), Err(Some(Backend::Codex)));
        assert_eq!(t.ask(Backend::Qwen, "three", "{}"), Err(None));
        assert!(!t.busy(Backend::Claude) && t.engaged(Backend::Claude));
        t.stop(Backend::Codex);
        let end = Instant::now() + Duration::from_secs(8);
        while Instant::now() < end && !t.busy(Backend::Claude) {
            t.poll(Instant::now(), |_, _, _| {});
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(t.busy(Backend::Claude) && !t.busy(Backend::Codex));
        // One that is stopped while it waits never starts.
        assert_eq!(t.ask(Backend::Codex, "four", "{}"), Err(Some(Backend::Claude)));
        t.stop(Backend::Codex);
        assert!(!t.engaged(Backend::Codex));
    }

    #[test]
    fn each_agent_reports_for_itself() {
        let mut t = Team::default();
        t.sync(set(&[Backend::Codex, Backend::Claude]), Backend::Codex, fake);
        assert!(!t.select(Backend::Qwen));
        let rev = t.rev();
        assert!(t.select(Backend::Claude));
        assert_ne!(t.rev(), rev);
        t.current().unwrap().send("make the sky dimmer", "{}");
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end && !t.get(Backend::Claude).unwrap().pending_approval() {
            t.poll(Instant::now(), |_, _, _| {});
            std::thread::sleep(Duration::from_millis(10));
        }
        let j = t.to_json();
        assert_eq!((j["agents"][0]["id"].as_str(), j["agents"][0]["pending_approval"].as_bool()), (Some("codex"), Some(false)));
        assert_eq!((j["agents"][1]["selected"].as_bool(), j["agents"][1]["pending_approval"].as_bool()), (Some(true), Some(true)));
        assert!(t.take_pulses(Backend::Claude) > 0 && t.take_pulses(Backend::Codex) == 0);
    }

    #[test]
    fn the_local_agent_waits_for_nobody_and_nobody_for_it() {
        let mut t = Team::default();
        t.sync(set(&[Backend::Codex, Backend::Claude, Backend::Local]), Backend::Codex, fake);
        assert!(t.ask(Backend::Codex, "a", "{}").is_ok());
        assert!(t.ask(Backend::Local, "b", "{}").is_ok());
        assert_eq!(t.ask(Backend::Claude, "c", "{}"), Err(Some(Backend::Codex)));
        let v = t.to_json();
        assert_eq!((v["agents"][0]["forgets"].as_bool(), v["agents"][2]["forgets"].as_bool()), (Some(false), Some(true)));
        let rev = t.rev();
        t.get_mut(Backend::Local).unwrap().call(Some("gemma4:12b"));
        assert_ne!(t.rev(), rev);
        let v = t.to_json();
        assert_eq!((v["agents"][2]["model"].as_str(), v["agents"][0]["model"].is_null()), (Some("gemma4:12b"), true));
        t.get_mut(Backend::Local).unwrap().forget();
        t.get_mut(Backend::Codex).unwrap().forget();
        assert!(t.get(Backend::Local).unwrap().bubbles.is_empty() && !t.get(Backend::Codex).unwrap().bubbles.is_empty());
    }
}
