//! The in-VR agent (PLAN "Priority track", 12.4): a headless coding agent as a child process in
//! the Halcyon repo, one conversation kept across requests (the process stays alive; after a
//! crash it is restarted and the conversation resumed). The backends map onto the same
//! [`Ev`] events: Codex (`codex app-server`, default, `codex.rs`), Claude Code (stream-json,
//! `parse.rs`), and Gemini CLI and Qwen Code (Agent Client Protocol, `acp.rs`). The user picks
//! one on the settings page. The text below describes the Claude protocol; for Codex see `codex.rs`
//! (stop = `turn/interrupt`, approvals = `item/*/requestApproval`).
//!
//! - Request: [`Agent::send`] writes one stream-json user message (transcript + compact context).
//! - Stream: [`Agent::poll`] (once per frame, never blocks) parses the child's lines into bubbles,
//!   the orb state and tool-call pulses.
//! - Stop: an `interrupt` control request ends the current turn and keeps the conversation; if
//!   the turn does not end within 3 s the process is killed and restarted with `--resume`.
//! - Permissions: `--permission-mode acceptEdits` plus an allow list; anything else arrives as a
//!   `can_use_tool` control request and becomes an approval bubble ([`Agent::answer`]).

pub mod acp;
pub mod codex;
pub mod event;
pub mod laser;
pub mod local;
pub mod page;
pub mod pull;
pub mod parse;
pub mod proc;
pub mod sight;
pub mod team;
pub mod tools;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

pub use proc::{AgentCfg, Backend};
pub use team::{AgentSet, Team};
use event::Ev;

pub const MAX_BUBBLES: usize = 60;
const STOP_GRACE: Duration = Duration::from_secs(3);
/// Below a reply of the local agent that is only words.
const NO_TOOL: &str = "No tool was used.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Idle,
    Thinking,
    Working,
    WaitingApproval,
    Done,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BubbleKind {
    User,
    Agent,
    Thinking,
    Tool,
    Approval,
    Error,
    /// Dim one-liners ("Stopped.").
    Note,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Bubble {
    pub id: u64,
    pub kind: BubbleKind,
    pub text: String,
    /// Approval: `None` while waiting, then `Some(allowed)`. Tool: `Some(false)` = failed.
    pub resolved: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// A JSON-RPC backend's protocol, without I/O: every call returns the lines to write to the child.
pub trait Rpc {
    /// A fresh process: the handshake. An earlier conversation is resumed.
    fn connect(&mut self, instructions: String) -> Vec<String>;
    fn send_user(&mut self, text: &str) -> Vec<String>;
    fn interrupt(&mut self) -> Vec<String>;
    fn answer(&mut self, request_id: &str, allow: bool) -> Vec<String>;
    /// One line from the child: the events for the host, and lines to write back.
    fn on_line(&mut self, line: &str) -> (Vec<Ev>, Vec<String>);
}

pub struct Agent {
    cfg: AgentCfg,
    proc: Option<proc::Proc>,
    /// `None`: the Claude format (also what the fake agent replays).
    rpc: Option<Box<dyn Rpc>>,
    session_id: Option<String>,
    pub bubbles: VecDeque<Bubble>,
    pub state: AgentState,
    /// A turn is running (from `send` to the result).
    pub busy: bool,
    next_id: u64,
    pulses: u32,
    /// Bumped on every change a UI would want to redraw.
    pub rev: u64,
    stop_deadline: Option<Instant>,
    done_at: Option<Instant>,
    /// Tool-use id -> bubble id, to mark failures.
    tools: Vec<(String, u64)>,
    /// request id -> the tool input to echo back when allowed.
    inputs: std::collections::HashMap<String, Value>,
    /// A failure worth a headset notice, taken by the app ([`Agent::take_notice`]).
    notice: Option<crate::panels::notice::Notice>,
    /// The bubble that grows while the reply comes in.
    growing: Option<u64>,
    /// For the local agent: what the next request points at, and what its worker has yet to take.
    sight: Option<std::sync::Arc<sight::Sight>>,
    sights: local::Sights,
    /// The model's name, for the label of the local agent.
    called: Option<String>,
    /// What its tools have begun to work on, for its laser, until the app takes it.
    pub touches: Vec<event::Touched>,
    /// A tool is at work.
    pub at_tool: bool,
    /// What the local agent asks of the objects.
    pub desk: tools::Desk,
}

/// Key of the agent's notice in [`crate::panels::notice::Notices`].
pub const NOTICE_KEY: &str = "agent";

/// Whether an error text looks like the agent is not signed in.
pub fn auth_looking(s: &str) -> bool {
    let l = s.to_lowercase();
    ["login", "log in", "logged in", "not authenticated", "unauthorized", "401", "api key", "authenticat", "credentials", "sign in"].iter().any(|k| l.contains(k))
}

/// The line of `stderr` worth showing: the last auth-looking one, else the last that looks
/// like a message (not a stack frame or a bare brace).
pub fn useful_line(stderr: &[String]) -> Option<&str> {
    let ok = |l: &&String| !l.starts_with("at ") && !l.starts_with('{') && !l.starts_with('}') && l.chars().any(|c| c.is_alphabetic());
    stderr.iter().rev().find(|l| auth_looking(l) && ok(l)).or_else(|| stderr.iter().rev().find(ok)).map(String::as_str)
}

/// The notice for an agent that exited during a turn (`stderr`: its last lines) or ended it
/// with an error (`error`: the reported text).
pub fn stopped_notice(backend: Backend, stderr: &[String], error: Option<&str>) -> crate::panels::notice::Notice {
    let login = match backend {
        Backend::Codex => "Run `codex login` in a terminal, then ask again.",
        Backend::Claude => "Run `claude` in a terminal and log in, then ask again.",
        Backend::Gemini => "Run `gemini` in a terminal and sign in, then ask again.",
        Backend::Qwen => "Run `qwen` in a terminal and sign in, then ask again.",
        Backend::Local => "",
    };
    let line = useful_line(stderr).or(error.filter(|e| !e.trim().is_empty()));
    let body = match line {
        Some(l) if auth_looking(l) => format!("{l} {login}"),
        Some(l) => l.to_string(),
        None => "It exited while working on your request. Ask again to resume.".to_string(),
    };
    crate::panels::notice::Notice::new("The agent stopped", body)
}

/// What the orb should do after a `poll`.
#[derive(Default, Debug)]
pub struct Poll {
    pub pulses: u32,
    pub new_approval: bool,
}

impl Agent {
    pub fn new(cfg: AgentCfg) -> Self {
        let rpc: Option<Box<dyn Rpc>> = match cfg.backend {
            _ if cfg.fake.is_some() => None,
            Backend::Claude => None,
            Backend::Codex => Some(Box::new(codex::Session::new(codex::CodexCfg {
                model: cfg.model.clone().unwrap_or_else(|| codex::DEFAULT_MODEL.into()),
                effort: cfg.effort.clone().unwrap_or_else(|| codex::DEFAULT_EFFORT.into()),
                cwd: cfg.cwd.clone(),
                instructions: String::new(),
            }))),
            Backend::Local => Some(Box::new(local::Session)),
            Backend::Gemini | Backend::Qwen => Some(Box::new(acp::Session::new(cfg.backend.label(), cfg.cwd.clone()))),
        };
        Self {
            cfg,
            rpc,
            proc: None,
            session_id: None,
            bubbles: VecDeque::new(),
            state: AgentState::Idle,
            busy: false,
            next_id: 1,
            pulses: 0,
            rev: 1,
            stop_deadline: None,
            done_at: None,
            tools: Vec::new(),
            inputs: std::collections::HashMap::new(),
            notice: None,
            growing: None,
            sight: None,
            sights: Default::default(),
            called: None,
            touches: Vec::new(),
            at_tool: false,
            desk: Default::default(),
        }
    }

    /// Another model answers from now on (the local agent).
    pub fn use_model(&mut self, model: &str) {
        if self.is_local() && self.cfg.model.as_deref() != Some(model) {
            self.cfg.model = Some(model.into());
            if let Some(p) = &self.proc {
                let _ = p.tx.send(local::model_line(model));
            }
            log::info!("[agent] local: {model} chosen");
        }
    }

    /// The model that answers, as its label says.
    pub fn call(&mut self, model: Option<&str>) {
        if self.called.as_deref() != model {
            self.called = model.map(Into::into);
            self.rev += 1;
        }
    }

    /// The bubble that says which address was sent.
    pub fn note_address(&mut self, address: &str) {
        self.push(BubbleKind::Note, format!("With the page {}", event::clip(address, 120)));
    }

    /// What the next request points at. Only the local agent is shown anything.
    pub fn show(&mut self, sight: Option<std::sync::Arc<sight::Sight>>) {
        self.sight = sight.filter(|_| self.is_local());
    }

    pub fn is_local(&self) -> bool {
        self.cfg.backend == Backend::Local && self.cfg.fake.is_none()
    }

    /// A request is about to come: the local model can load while the user speaks.
    pub fn prepare(&mut self) {
        if self.is_local() && !self.busy && self.ensure_proc().is_ok() {
            self.write(vec![local::prepare_line()]);
        }
    }

    /// Ends the conversation of the local agent, here and in Ollama. The cloud agents keep theirs
    /// themselves, so there it does nothing.
    pub fn forget(&mut self) {
        if self.cfg.backend != Backend::Local {
            return;
        }
        self.stop();
        self.write(vec![local::forget_line()]);
        self.bubbles.clear();
        self.growing = None;
        self.rev += 1;
    }

    /// A notice for the headset, once per failure.
    pub fn take_notice(&mut self) -> Option<crate::panels::notice::Notice> {
        self.notice.take()
    }

    #[cfg(test)]
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    fn push(&mut self, kind: BubbleKind, text: String) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        if self.bubbles.len() >= MAX_BUBBLES {
            self.bubbles.pop_front();
        }
        self.bubbles.push_back(Bubble { id, kind, text, resolved: None, request_id: None });
        self.rev += 1;
        id
    }

    fn set_state(&mut self, s: AgentState) {
        if self.state != s {
            self.state = s;
            self.rev += 1;
        }
    }

    fn write(&self, lines: Vec<String>) {
        if let Some(p) = &self.proc {
            for l in lines {
                let _ = p.tx.send(l);
            }
        }
    }

    fn ensure_proc(&mut self) -> anyhow::Result<()> {
        if self.proc.as_ref().is_some_and(|p| p.alive.load(std::sync::atomic::Ordering::SeqCst)) {
            return Ok(());
        }
        self.proc = None;
        if self.is_local() {
            self.sights = Default::default();
            self.proc = Some(proc::local(self.cfg.model.clone(), self.sights.clone(), self.desk.to.clone())?);
            return Ok(());
        }
        self.proc = Some(proc::spawn(&self.cfg, self.session_id.clone().as_deref())?);
        if let Some(rpc) = &mut self.rpc {
            // SYSTEM.md is read at every (re)start, so edits apply without a rebuild.
            let l = rpc.connect(proc::system_prompt(&self.cfg.cwd));
            self.write(l);
        }
        Ok(())
    }

    /// One voice request. `context` is the compact snapshot (names only).
    pub fn send(&mut self, transcript: &str, context: &str) {
        self.push(BubbleKind::User, transcript.to_string());
        let content = format!("[Voice request from inside the headset]\n{transcript}\n\n[Context when the button was pressed (names only)]\n{context}");
        match self.ensure_proc() {
            Ok(()) => {
                self.growing = None;
                if self.is_local() && let Ok(mut s) = self.sights.lock() {
                    s.push_back(self.sight.take());
                }
                if let Some(rpc) = &mut self.rpc {
                    let l = rpc.send_user(&content);
                    self.write(l);
                } else {
                    let line = json!({ "type": "user", "message": { "role": "user", "content": content } }).to_string();
                    let _ = self.proc.as_ref().unwrap().tx.send(line);
                }
                self.busy = true;
                self.set_state(AgentState::Thinking);
            }
            Err(e) => {
                log::error!("[agent] {e:#}");
                self.notice = Some(crate::panels::notice::Notice::new("The agent stopped", format!("{e}")));
                self.push(BubbleKind::Error, format!("Cannot start the agent: {e}"));
                self.set_state(AgentState::Error);
            }
        }
    }

    /// Interrupts the current turn (the conversation is kept).
    pub fn stop(&mut self) {
        if !self.busy {
            return;
        }
        if let Some(rpc) = &mut self.rpc {
            let l = rpc.interrupt();
            self.write(l);
        } else if let Some(p) = &self.proc {
            let _ = p.tx.send(json!({ "type": "control_request", "request_id": format!("stop_{}", self.next_id), "request": { "subtype": "interrupt" } }).to_string());
        }
        self.stop_deadline = Some(Instant::now() + STOP_GRACE);
        // Pending approvals are void.
        for b in self.bubbles.iter_mut().filter(|b| b.kind == BubbleKind::Approval && b.resolved.is_none()) {
            b.resolved = Some(false);
        }
        self.rev += 1;
    }

    /// Allow / deny an approval bubble.
    pub fn answer(&mut self, request_id: &str, allow: bool) {
        let Some(b) = self.bubbles.iter_mut().find(|b| b.request_id.as_deref() == Some(request_id) && b.resolved.is_none()) else { return };
        b.resolved = Some(allow);
        self.rev += 1;
        if let Some(rpc) = &mut self.rpc {
            let l = rpc.answer(request_id, allow);
            self.write(l);
            if !self.pending_approval() && self.busy {
                self.set_state(AgentState::Working);
            }
            return;
        }
        let body = if allow { json!({ "behavior": "allow", "updatedInput": self.take_input(request_id) }) } else { json!({ "behavior": "deny", "message": "Denied by the user in VR" }) };
        let line = json!({ "type": "control_response", "response": { "subtype": "success", "request_id": request_id, "response": body } }).to_string();
        if let Some(p) = &self.proc {
            let _ = p.tx.send(line);
        }
        if !self.bubbles.iter().any(|b| b.kind == BubbleKind::Approval && b.resolved.is_none()) && self.busy {
            self.set_state(AgentState::Working);
        }
    }

    fn take_input(&mut self, request_id: &str) -> Value {
        self.inputs.remove(request_id).unwrap_or(Value::Null)
    }

    pub fn pending_approval(&self) -> bool {
        self.bubbles.iter().any(|b| b.kind == BubbleKind::Approval && b.resolved.is_none())
    }

    /// Once per frame.
    pub fn poll(&mut self, now: Instant) -> Poll {
        let mut out = Poll::default();
        let mut lines = Vec::new();
        if let Some(p) = &self.proc {
            while let Ok(l) = p.rx.try_recv() {
                lines.push(l);
            }
        }
        for l in lines {
            let evs = if let Some(rpc) = &mut self.rpc {
                let (evs, reply) = rpc.on_line(&l);
                self.write(reply);
                evs
            } else {
                parse::parse_line(&l)
            };
            for ev in evs {
                self.handle(ev, &mut out);
            }
        }
        // Process died during a turn.
        if self.busy && self.proc.as_ref().is_some_and(|p| !p.alive.load(std::sync::atomic::Ordering::SeqCst) && p.rx.try_recv().is_err()) {
            let tail = self.proc.as_ref().map(|p| p.stderr_tail()).unwrap_or_default();
            log::error!("[agent] the process ended during a turn; stderr: {tail:?}");
            self.notice = Some(stopped_notice(self.cfg.backend, &tail, None));
            self.busy = false;
            self.push(BubbleKind::Error, "The agent stopped unexpectedly. Ask again to resume.".into());
            self.set_state(AgentState::Error);
            self.proc = None;
        }
        if let Some(d) = self.stop_deadline {
            if !self.busy {
                self.stop_deadline = None;
            } else if now >= d {
                log::warn!("[agent] stop: the turn did not end in {STOP_GRACE:?}; restarting the process with --resume");
                self.stop_deadline = None;
                if let Some(mut p) = self.proc.take() {
                    p.kill();
                }
                self.busy = false;
                self.push(BubbleKind::Note, "Stopped.".into());
                self.set_state(AgentState::Idle);
            }
        }
        if self.state == AgentState::Done && self.done_at.is_some_and(|t| now.duration_since(t) > Duration::from_millis(1500)) {
            self.done_at = None;
            self.set_state(AgentState::Idle);
        }
        out.pulses += std::mem::take(&mut self.pulses);
        out
    }

    fn handle(&mut self, ev: Ev, out: &mut Poll) {
        match &ev {
            Ev::Tool { .. } => self.at_tool = true,
            Ev::Touches(_) | Ev::Approval { .. } => {}
            _ => self.at_tool = false,
        }
        match ev {
            Ev::Touches(on) => self.touches.extend(on),
            Ev::Init { session_id } => {
                log::info!("[agent] session {session_id}");
                self.session_id = Some(session_id);
            }
            Ev::Thinking(t) => {
                self.push(BubbleKind::Thinking, t);
                self.set_state(AgentState::Thinking);
            }
            Ev::Text(t) => {
                self.push(BubbleKind::Agent, t);
            }
            Ev::Growing(t) => match self.growing.and_then(|id| self.bubbles.iter_mut().find(|b| b.id == id)) {
                Some(b) => {
                    if b.text != t {
                        b.text = t;
                        self.rev += 1;
                    }
                }
                None => {
                    self.growing = Some(self.push(BubbleKind::Agent, t));
                    self.set_state(AgentState::Working);
                }
            },
            Ev::Tool { id, summary, .. } => {
                // What is said after it is a new bubble.
                self.growing = None;
                let b = self.push(BubbleKind::Tool, summary);
                self.tools.push((id, b));
                if self.tools.len() > 40 {
                    self.tools.remove(0);
                }
                if !self.pending_approval() {
                    self.set_state(AgentState::Working);
                }
                self.pulses += 1;
            }
            Ev::ToolResult { id, error } => {
                if error {
                    if let Some((_, b)) = self.tools.iter().find(|(t, _)| *t == id) {
                        let b = *b;
                        if let Some(x) = self.bubbles.iter_mut().find(|x| x.id == b) {
                            x.resolved = Some(false);
                            self.rev += 1;
                        }
                    }
                }
                if !self.pending_approval() && self.busy {
                    self.set_state(AgentState::Thinking);
                }
            }
            Ev::Approval { request_id, summary, input, .. } => {
                let id = self.push(BubbleKind::Approval, format!("Allow: {summary}?"));
                if let Some(b) = self.bubbles.iter_mut().find(|b| b.id == id) {
                    b.request_id = Some(request_id.clone());
                }
                self.inputs.insert(request_id, input);
                self.set_state(AgentState::WaitingApproval);
                out.new_approval = true;
            }
            Ev::Result { ok, interrupted, text } => {
                self.busy = false;
                self.growing = None;
                self.stop_deadline = None;
                for b in self.bubbles.iter_mut().filter(|b| b.kind == BubbleKind::Approval && b.resolved.is_none()) {
                    b.resolved = Some(false);
                }
                if interrupted {
                    self.push(BubbleKind::Note, "Stopped.".into());
                    self.set_state(AgentState::Idle);
                } else if ok {
                    // The last text bubble already carries the reply; add it if none was streamed.
                    if !text.is_empty() && !self.bubbles.iter().rev().take_while(|b| b.kind != BubbleKind::User).any(|b| b.kind == BubbleKind::Agent) {
                        self.push(BubbleKind::Agent, text);
                    }
                    // A small model may say that it did something when it only talked.
                    if self.is_local() && !self.bubbles.iter().rev().take_while(|b| b.kind != BubbleKind::User).any(|b| b.kind == BubbleKind::Tool) {
                        self.push(BubbleKind::Note, NO_TOOL.into());
                    }
                    self.done_at = Some(Instant::now());
                    self.set_state(AgentState::Done);
                } else {
                    if auth_looking(&text) {
                        self.notice = Some(stopped_notice(self.cfg.backend, &[], Some(&text)));
                    }
                    self.push(BubbleKind::Error, if text.is_empty() { "The agent reported an error.".into() } else { text });
                    self.set_state(AgentState::Error);
                }
                self.rev += 1;
            }
        }
    }

    /// JSON for the agent module: state, busy, bubbles.
    pub fn to_json(&self) -> Value {
        json!({
            "state": self.state,
            "busy": self.busy,
            "pending_approval": self.pending_approval(),
            "model": self.called,
            "bubbles": self.bubbles.iter().collect::<Vec<_>>(),
        })
    }

    /// Clears an acknowledged error (the user looked at it / started something new).
    pub fn acknowledge_error(&mut self) {
        if self.state == AgentState::Error {
            self.set_state(AgentState::Idle);
        }
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        if let Some(p) = &mut self.proc {
            p.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopped_notice_uses_the_first_useful_stderr_line() {
        let err: Vec<String> = ["    at foo (bar.js:1)", "Error: not logged in. Please run /login", "at main"].iter().map(|s| s.to_string()).collect();
        let n = stopped_notice(Backend::Claude, &err, None);
        assert_eq!(n.title, "The agent stopped");
        assert!(n.body.starts_with("Error: not logged in"), "{}", n.body);
        assert!(n.body.contains("`claude`"));
        let n = stopped_notice(Backend::Codex, &["401 Unauthorized".to_string()], None);
        assert!(n.body.contains("`codex login`"));
    }

    #[test]
    fn stopped_notice_without_stderr_falls_back() {
        assert!(stopped_notice(Backend::Codex, &[], None).body.contains("Ask again"));
        assert_eq!(stopped_notice(Backend::Codex, &[], Some("rate limited")).body, "rate limited");
        assert!(!auth_looking("rate limited"));
    }

    fn fake_cfg() -> AgentCfg {
        AgentCfg { backend: Backend::Claude, effort: None, fake: Some(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/fake-agent.jsonl").into()), binary: None, cwd: ".".into(), allowed_tools: String::new(), model: None }
    }

    fn run_until(a: &mut Agent, f: impl Fn(&Agent) -> bool, secs: u64) {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end && !f(a) {
            a.poll(Instant::now());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(f(a), "timed out; state {:?}, bubbles {:?}", a.state, a.bubbles);
    }

    #[test]
    fn fake_conversation_with_approval() {
        let mut a = Agent::new(fake_cfg());
        a.send("make the sky dimmer", "{}");
        run_until(&mut a, |a| a.pending_approval(), 10);
        assert_eq!(a.state, AgentState::WaitingApproval);
        let rid = a.bubbles.iter().find(|b| b.kind == BubbleKind::Approval).and_then(|b| b.request_id.clone()).unwrap();
        a.answer(&rid, true);
        run_until(&mut a, |a| !a.busy, 10);
        assert!(a.session_id().is_some());
        assert!(a.bubbles.iter().any(|b| b.kind == BubbleKind::Thinking));
        assert!(a.bubbles.iter().any(|b| b.kind == BubbleKind::Tool && b.text == "editing env-params.toml"));
        assert!(a.bubbles.iter().any(|b| b.kind == BubbleKind::Agent && b.text.starts_with("Done.")));
        assert_eq!(a.state, AgentState::Done);
        // The next request keeps the same process and conversation.
        a.send("and a bit darker", "{}");
        assert!(a.busy);
    }

    #[test]
    fn the_local_agent_can_not_pass_words_off_as_deeds() {
        let mut a = Agent::new(AgentCfg { backend: Backend::Local, fake: None, ..fake_cfg() });
        let done = || Ev::Result { ok: true, interrupted: false, text: "I have made it.".into() };
        let mut turn = |evs: Vec<Ev>| {
            a.push(BubbleKind::User, "make a folder".into());
            evs.into_iter().for_each(|e| a.handle(e, &mut Poll::default()));
            a.bubbles.back().unwrap().clone()
        };
        let used = || Ev::Tool { id: "1".into(), name: "make".into(), summary: "making a folder".into() };
        assert_eq!(turn(vec![used(), done()]).kind, BubbleKind::Agent);
        // The tool of an earlier request does not count.
        let last = turn(vec![Ev::Growing("I have made it.".into()), done()]);
        assert_eq!((last.kind, last.text.as_str()), (BubbleKind::Note, NO_TOOL));
        assert_eq!(turn(vec![Ev::Result { ok: false, interrupted: false, text: "no".into() }]).kind, BubbleKind::Error);
    }

    #[test]
    fn stop_interrupts_and_keeps_conversation() {
        let mut a = Agent::new(fake_cfg());
        a.send("do something long", "{}");
        run_until(&mut a, |a| a.bubbles.iter().any(|b| b.kind == BubbleKind::Thinking), 10);
        a.stop();
        run_until(&mut a, |a| !a.busy, 5);
        assert_eq!(a.state, AgentState::Idle);
        assert!(a.bubbles.iter().any(|b| b.kind == BubbleKind::User));
    }
}
