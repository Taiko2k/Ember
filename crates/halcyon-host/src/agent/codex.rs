//! The Codex backend: `codex app-server` (JSON-RPC 2.0 lines over stdio, one long-lived process)
//! mapped onto the backend-neutral [`Ev`]. The protocol comes from
//! `codex app-server generate-json-schema` (codex-cli 0.176): `initialize`, `thread/start` /
//! `thread/resume`, `turn/start`, `turn/interrupt`; notifications `item/started`,
//! `item/completed`, `turn/completed`, `error`; server requests `item/*/requestApproval`.
//!
//! [`Session`] is a pure state machine (no I/O): every input returns the JSON lines to write
//! to the child, so it is tested with a recorded stream (`testdata/codex-app-server.jsonl`).
//! The conversation is a Codex thread; after the process dies the thread is resumed.

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::Rpc;
use super::event::{Ev, clip, files, summarize_thinking};

pub const DEFAULT_MODEL: &str = "gpt-6.2-sol";
pub const DEFAULT_EFFORT: &str = "medium";

#[derive(Clone, Debug)]
pub struct CodexCfg {
    pub model: String,
    pub effort: String,
    pub cwd: PathBuf,
    /// Developer instructions (`agent/SYSTEM.md`), passed with the thread.
    pub instructions: String,
}

#[derive(Debug)]
enum Pending {
    Initialize,
    ThreadStart,
    ThreadResume,
    TurnStart,
}

#[derive(Debug)]
struct Approval {
    rpc_id: Value,
    kind: ApprovalKind,
    /// Permission requests: what was asked, granted back on Allow.
    permissions: Value,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ApprovalKind {
    Command,
    FileChange,
    Permissions,
}

pub struct Session {
    cfg: CodexCfg,
    thread_id: Option<String>,
    turn_id: Option<String>,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    ready: bool,
    queued: Vec<String>,
    approvals: HashMap<String, Approval>,
    interrupt_wanted: bool,
    last_error: Option<String>,
}

impl Session {
    pub fn new(cfg: CodexCfg) -> Self {
        Self { cfg, thread_id: None, turn_id: None, next_id: 1, pending: HashMap::new(), ready: false, queued: Vec::new(), approvals: HashMap::new(), interrupt_wanted: false, last_error: None }
    }

    pub fn set_instructions(&mut self, s: String) {
        self.cfg.instructions = s;
    }

    #[allow(dead_code)] // used by tests and kept for logging
    pub fn thread_id(&self) -> Option<&str> {
        self.thread_id.as_deref()
    }

    fn request(&mut self, method: &str, params: Value, p: Pending) -> String {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, p);
        json!({ "id": id, "method": method, "params": params }).to_string()
    }

    /// A fresh process: the handshake. The thread (if any) is resumed once `initialize` returns.
    pub fn connect(&mut self) -> Vec<String> {
        self.ready = false;
        self.pending.clear();
        self.approvals.clear();
        self.turn_id = None;
        self.interrupt_wanted = false;
        vec![self.request("initialize", json!({ "clientInfo": { "name": "halcyon-host", "title": "Halcyon", "version": env!("CARGO_PKG_VERSION") } }), Pending::Initialize)]
    }

    /// Thread settings shared by `thread/start` and `thread/resume`: workspace-write sandbox with
    /// network and the cargo directory writable; anything else asks (on-request).
    fn thread_params(&self) -> serde_json::Map<String, Value> {
        let mut p = serde_json::Map::new();
        p.insert("cwd".into(), json!(self.cfg.cwd));
        p.insert("model".into(), json!(self.cfg.model));
        p.insert("approvalPolicy".into(), json!("on-request"));
        p.insert("sandbox".into(), json!("workspace-write"));
        p.insert("developerInstructions".into(), json!(self.cfg.instructions));
        p.insert(
            "config".into(),
            json!({
                "model_reasoning_effort": self.cfg.effort,
                "sandbox_workspace_write": { "network_access": true, "writable_roots": [cargo_home()] },
            }),
        );
        p
    }

    fn thread_start(&mut self) -> String {
        let p = self.thread_params();
        self.request("thread/start", Value::Object(p), Pending::ThreadStart)
    }

    fn turn_start(&mut self, text: &str) -> String {
        let thread = self.thread_id.clone().unwrap_or_default();
        let params = json!({
            "threadId": thread,
            "input": [{ "type": "text", "text": text, "text_elements": [] }],
            "effort": self.cfg.effort,
            "summary": "concise",
        });
        self.request("turn/start", params, Pending::TurnStart)
    }

    /// One user request: a turn on the thread (queued until the handshake is done).
    pub fn send_user(&mut self, text: &str) -> Vec<String> {
        self.last_error = None;
        if self.ready {
            vec![self.turn_start(text)]
        } else {
            self.queued.push(text.to_string());
            Vec::new()
        }
    }

    pub fn interrupt(&mut self) -> Vec<String> {
        match (&self.thread_id, &self.turn_id) {
            (Some(t), Some(turn)) => {
                let params = json!({ "threadId": t, "turnId": turn });
                let id = self.next_id;
                self.next_id += 1;
                vec![json!({ "id": id, "method": "turn/interrupt", "params": params }).to_string()]
            }
            _ => {
                // The turn id is not known yet: interrupt as soon as it is.
                self.interrupt_wanted = true;
                self.queued.clear();
                Vec::new()
            }
        }
    }

    /// The user's answer to an approval bubble.
    pub fn answer(&mut self, request_id: &str, allow: bool) -> Vec<String> {
        let Some(a) = self.approvals.remove(request_id) else { return Vec::new() };
        let result = match a.kind {
            ApprovalKind::Command | ApprovalKind::FileChange => json!({ "decision": if allow { "accept" } else { "decline" } }),
            ApprovalKind::Permissions => {
                if allow {
                    json!({ "permissions": a.permissions, "scope": "turn" })
                } else {
                    json!({ "permissions": {} })
                }
            }
        };
        vec![json!({ "id": a.rpc_id, "result": result }).to_string()]
    }

    /// One line from the child: the events for the host, and lines to write back.
    pub fn on_line(&mut self, line: &str) -> (Vec<Ev>, Vec<String>) {
        let mut evs = Vec::new();
        let mut out = Vec::new();
        let Ok(v) = serde_json::from_str::<Value>(line) else { return (evs, out) };
        let method = v["method"].as_str();
        match (method, v.get("id")) {
            (Some(m), Some(id)) => self.server_request(m, id.clone(), &v["params"], &mut evs, &mut out),
            (Some(m), None) => self.notification(m, &v["params"], &mut evs),
            (None, Some(id)) => self.response(id, &v, &mut evs, &mut out),
            _ => {}
        }
        (evs, out)
    }

    fn response(&mut self, id: &Value, v: &Value, evs: &mut Vec<Ev>, out: &mut Vec<String>) {
        let Some(p) = id.as_u64().and_then(|i| self.pending.remove(&i)) else { return };
        let err = v["error"]["message"].as_str().map(str::to_string);
        match p {
            Pending::Initialize => {
                if let Some(e) = err {
                    evs.push(Ev::Result { ok: false, interrupted: false, text: format!("Codex did not start: {e}") });
                    self.queued.clear();
                    return;
                }
                out.push(json!({ "method": "initialized" }).to_string());
                match self.thread_id.clone() {
                    Some(t) => {
                        let mut p = self.thread_params();
                        p.insert("threadId".into(), json!(t));
                        p.insert("excludeTurns".into(), json!(true));
                        out.push(self.request("thread/resume", Value::Object(p), Pending::ThreadResume));
                    }
                    None => out.push(self.thread_start()),
                }
            }
            Pending::ThreadResume if err.is_some() => {
                log::warn!("[agent] thread/resume failed ({}); starting a new thread", err.unwrap_or_default());
                self.thread_id = None;
                out.push(self.thread_start());
            }
            Pending::ThreadStart | Pending::ThreadResume => {
                if let Some(e) = err {
                    evs.push(Ev::Result { ok: false, interrupted: false, text: format!("Codex could not start a conversation: {e}") });
                    self.queued.clear();
                    return;
                }
                if let Some(t) = v["result"]["thread"]["id"].as_str() {
                    self.thread_id = Some(t.to_string());
                    evs.push(Ev::Init { session_id: t.to_string() });
                }
                self.ready = true;
                for q in std::mem::take(&mut self.queued) {
                    out.push(self.turn_start(&q));
                }
            }
            Pending::TurnStart => {
                if let Some(e) = err {
                    evs.push(Ev::Result { ok: false, interrupted: false, text: e });
                } else if let Some(t) = v["result"]["turn"]["id"].as_str() {
                    self.turn_id = Some(t.to_string());
                    self.flush_interrupt(out);
                }
            }
        }
    }

    fn flush_interrupt(&mut self, out: &mut Vec<String>) {
        if std::mem::take(&mut self.interrupt_wanted) {
            out.extend(self.interrupt());
        }
    }

    fn server_request(&mut self, method: &str, id: Value, p: &Value, evs: &mut Vec<Ev>, out: &mut Vec<String>) {
        let key = match &id {
            Value::String(s) => s.clone(),
            o => o.to_string(),
        };
        let (kind, tool, summary) = match method {
            "item/commandExecution/requestApproval" => {
                let cmd = shell_command(p["command"].as_str().unwrap_or("a command"));
                let mut s = if p["networkApprovalContext"].is_null() { format!("running {}", clip(&cmd, 50)) } else { format!("using the network: {}", clip(&cmd, 40)) };
                if let Some(r) = p["reason"].as_str().filter(|r| !r.is_empty()) {
                    s = clip(&format!("{s} ({r})"), 110);
                }
                (ApprovalKind::Command, "commandExecution", s)
            }
            "item/fileChange/requestApproval" => {
                let s = match (p["reason"].as_str().filter(|r| !r.is_empty()), p["grantRoot"].as_str()) {
                    (Some(r), _) => clip(&format!("changing files ({r})"), 110),
                    (None, Some(root)) => format!("changing files under {root}"),
                    _ => "changing files".into(),
                };
                (ApprovalKind::FileChange, "fileChange", s)
            }
            "item/permissions/requestApproval" => {
                let r = p["reason"].as_str().filter(|r| !r.is_empty()).unwrap_or("more access");
                (ApprovalKind::Permissions, "permissions", clip(&format!("asking for more permissions ({r})"), 110))
            }
            other => {
                // Not supported in VR (user-input questions, MCP prompts, token refresh, ...):
                // answer so the turn does not wait for ever.
                log::warn!("[agent] unsupported server request {other}");
                out.push(json!({ "id": id, "error": { "code": -32601, "message": format!("{other} is not supported by Halcyon") } }).to_string());
                return;
            }
        };
        self.approvals.insert(key.clone(), Approval { rpc_id: id, kind, permissions: p["permissions"].clone() });
        evs.push(Ev::Approval { request_id: key, tool: tool.into(), summary, input: p.clone() });
    }

    fn notification(&mut self, method: &str, p: &Value, evs: &mut Vec<Ev>) {
        match method {
            "turn/started" => {
                if let Some(t) = p["turn"]["id"].as_str() {
                    self.turn_id = Some(t.to_string());
                }
            }
            "item/started" => {
                let item = &p["item"];
                let id = item["id"].as_str().unwrap_or("").to_string();
                if let Some((name, summary)) = tool_item(item) {
                    evs.push(Ev::Tool { id, name, summary });
                    let on = files(item["changes"].as_array().into_iter().flatten().map(|c| &c["path"]));
                    if !on.is_empty() {
                        evs.push(Ev::Touches(on));
                    }
                }
            }
            "item/completed" => {
                let item = &p["item"];
                let id = item["id"].as_str().unwrap_or("").to_string();
                match item["type"].as_str() {
                    Some("agentMessage") => {
                        let t = item["text"].as_str().unwrap_or("").trim();
                        if !t.is_empty() {
                            evs.push(Ev::Text(t.into()));
                        }
                    }
                    Some("reasoning") => {
                        let s = reasoning_summary(item);
                        if !s.is_empty() {
                            evs.push(Ev::Thinking(s));
                        }
                    }
                    Some("commandExecution") => {
                        let bad = matches!(item["status"].as_str(), Some("failed" | "declined")) || item["exitCode"].as_i64().is_some_and(|c| c != 0);
                        evs.push(Ev::ToolResult { id, error: bad });
                    }
                    Some("fileChange" | "mcpToolCall" | "dynamicToolCall") => {
                        evs.push(Ev::ToolResult { id, error: matches!(item["status"].as_str(), Some("failed" | "declined")) });
                    }
                    _ => {}
                }
            }
            "error" => {
                let msg = p["error"]["message"].as_str().unwrap_or("error").to_string();
                if !p["willRetry"].as_bool().unwrap_or(false) {
                    self.last_error = Some(msg);
                }
            }
            "turn/completed" => {
                self.turn_id = None;
                self.approvals.clear();
                let t = &p["turn"];
                match t["status"].as_str() {
                    Some("interrupted") => evs.push(Ev::Result { ok: false, interrupted: true, text: String::new() }),
                    Some("failed") => {
                        let text = t["error"]["message"].as_str().map(str::to_string).or(self.last_error.take()).unwrap_or_default();
                        evs.push(Ev::Result { ok: false, interrupted: false, text });
                    }
                    _ => evs.push(Ev::Result { ok: true, interrupted: false, text: String::new() }),
                }
                self.last_error = None;
            }
            _ => {}
        }
    }
}

impl Rpc for Session {
    fn connect(&mut self, instructions: String) -> Vec<String> {
        self.set_instructions(instructions);
        Session::connect(self)
    }

    fn send_user(&mut self, text: &str) -> Vec<String> {
        Session::send_user(self, text)
    }

    fn interrupt(&mut self) -> Vec<String> {
        Session::interrupt(self)
    }

    fn answer(&mut self, request_id: &str, allow: bool) -> Vec<String> {
        Session::answer(self, request_id, allow)
    }

    fn on_line(&mut self, line: &str) -> (Vec<Ev>, Vec<String>) {
        Session::on_line(self, line)
    }
}

/// The cargo directory the sandbox may write: `$CARGO_HOME`, else `$HOME/.cargo`.
fn cargo_home() -> String {
    std::env::var("CARGO_HOME").unwrap_or_else(|_| format!("{}/.cargo", std::env::var("HOME").unwrap_or_default()))
}

/// `/bin/bash -lc "cargo build"` -> `cargo build`.
fn shell_command(c: &str) -> String {
    for marker in ["-lc ", "-c "] {
        if let Some(i) = c.find(marker) {
            if c[..i].contains("sh ") || c[..i].ends_with("sh ") {
                let r = c[i + marker.len()..].trim();
                let r = r.strip_prefix(['"', '\'']).unwrap_or(r);
                return r.strip_suffix(['"', '\'']).unwrap_or(r).to_string();
            }
        }
    }
    c.to_string()
}

fn base(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// The tool chip for an item that starts: (tool name, one-line summary).
fn tool_item(item: &Value) -> Option<(String, String)> {
    let name = item["type"].as_str()?;
    let summary = match name {
        "commandExecution" => format!("running {}", clip(&shell_command(item["command"].as_str().unwrap_or("")), 50)),
        "fileChange" => {
            let ch = item["changes"].as_array().cloned().unwrap_or_default();
            match ch.first().and_then(|c| c["path"].as_str()) {
                Some(p) if ch.len() > 1 => format!("editing {} and {} more", base(p), ch.len() - 1),
                Some(p) => format!("editing {}", base(p)),
                None => "editing files".into(),
            }
        }
        "mcpToolCall" | "dynamicToolCall" => item["tool"].as_str().unwrap_or("tool").to_string(),
        "webSearch" => "looking something up".into(),
        "collabAgentToolCall" => "asking a sub-agent".into(),
        _ => return None,
    };
    Some((name.to_string(), summary))
}

/// First non-empty reasoning-summary line without markdown emphasis.
fn reasoning_summary(item: &Value) -> String {
    let text = item["summary"].as_array().into_iter().flatten().filter_map(|s| s.as_str()).collect::<Vec<_>>().join("\n");
    let line = text.lines().map(|l| l.trim().trim_matches(|c| c == '*' || c == '#' || c == ' ')).find(|l| !l.is_empty()).unwrap_or("");
    summarize_thinking(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        Session::new(CodexCfg { model: DEFAULT_MODEL.into(), effort: DEFAULT_EFFORT.into(), cwd: "/repo".into(), instructions: "be brief".into() })
    }

    fn feed(s: &mut Session, line: &str) -> (Vec<Ev>, Vec<Value>) {
        let (e, o) = s.on_line(line);
        (e, o.iter().map(|l| serde_json::from_str(l).unwrap()).collect())
    }

    #[test]
    fn handshake_requests() {
        let mut s = session();
        let c = s.connect();
        let init: Value = serde_json::from_str(&c[0]).unwrap();
        assert_eq!(init["method"], "initialize");
        assert!(s.send_user("hello").is_empty(), "queued until the thread exists");
        let (_, out) = feed(&mut s, r#"{"id":1,"result":{"codexHome":"/x"}}"#);
        assert_eq!(out[0]["method"], "initialized");
        assert_eq!(out[1]["method"], "thread/start");
        let p = &out[1]["params"];
        assert_eq!(p["model"], "gpt-6.2-sol");
        assert_eq!(p["approvalPolicy"], "on-request");
        assert_eq!(p["sandbox"], "workspace-write");
        assert_eq!(p["developerInstructions"], "be brief");
        assert_eq!(p["config"]["sandbox_workspace_write"]["network_access"], true);
        assert_eq!(p["config"]["sandbox_workspace_write"]["writable_roots"][0], cargo_home().as_str());
        let (evs, out) = feed(&mut s, r#"{"id":2,"result":{"thread":{"id":"T1"}}}"#);
        assert_eq!(evs, vec![Ev::Init { session_id: "T1".into() }]);
        assert_eq!(out[0]["method"], "turn/start");
        assert_eq!(out[0]["params"]["threadId"], "T1");
        assert_eq!(out[0]["params"]["input"][0]["text"], "hello");
        // After a crash the thread is resumed.
        let _ = s.connect();
        let (_, out) = feed(&mut s, r#"{"id":4,"result":{}}"#);
        assert_eq!(out[1]["method"], "thread/resume");
        assert_eq!(out[1]["params"]["threadId"], "T1");
        // A thread that cannot be resumed is replaced.
        let (_, out) = feed(&mut s, r#"{"id":5,"error":{"code":-32600,"message":"no rollout"}}"#);
        assert_eq!(out[0]["method"], "thread/start");
    }

    #[test]
    fn recorded_stream() {
        let mut s = session();
        s.connect();
        s.send_user("This is a connection test.");
        let mut evs = Vec::new();
        for l in include_str!("../../testdata/codex-app-server.jsonl").lines() {
            evs.extend(s.on_line(l).0);
        }
        assert!(matches!(evs.first(), Some(Ev::Init { .. })));
        assert!(evs.iter().any(|e| matches!(e, Ev::Text(t) if t == "Halcyon agent connected.")));
        assert!(matches!(evs.last(), Some(Ev::Result { ok: true, interrupted: false, .. })));
        assert!(s.thread_id().is_some());
    }

    fn ready() -> Session {
        let mut s = session();
        s.connect();
        feed(&mut s, r#"{"id":1,"result":{}}"#);
        feed(&mut s, r#"{"id":2,"result":{"thread":{"id":"T"}}}"#);
        s.send_user("go");
        feed(&mut s, r#"{"id":3,"result":{"turn":{"id":"U","items":[],"status":"inProgress"}}}"#);
        s
    }

    #[test]
    fn tools_and_approvals() {
        let mut s = ready();
        let (e, _) = feed(&mut s, r#"{"method":"item/started","params":{"threadId":"T","turnId":"U","item":{"type":"commandExecution","id":"c1","command":"/bin/bash -lc \"cargo build --release\"","status":"inProgress"}}}"#);
        assert_eq!(e, vec![Ev::Tool { id: "c1".into(), name: "commandExecution".into(), summary: "running cargo build --release".into() }]);
        let (e, _) = feed(&mut s, r#"{"method":"item/completed","params":{"threadId":"T","turnId":"U","item":{"type":"commandExecution","id":"c1","command":"x","status":"completed","exitCode":101}}}"#);
        assert_eq!(e, vec![Ev::ToolResult { id: "c1".into(), error: true }]);
        let (e, _) = feed(&mut s, r#"{"method":"item/started","params":{"item":{"type":"fileChange","id":"f1","changes":[{"path":"/r/a/env-params.toml","kind":{"type":"update"},"diff":""}],"status":"inProgress"}}}"#);
        assert!(matches!(&e[0], Ev::Tool { summary, .. } if summary == "editing env-params.toml"));
        let (e, _) = feed(&mut s, r#"{"method":"item/completed","params":{"item":{"type":"reasoning","id":"r1","summary":["**Planning the edit**\n\nI will change the sky colour first. Then more."],"content":[]}}}"#);
        assert_eq!(e, vec![Ev::Thinking("Planning the edit".into())]);

        let (e, _) = feed(&mut s, r#"{"id":"srv-7","method":"item/commandExecution/requestApproval","params":{"threadId":"T","turnId":"U","itemId":"c2","startedAtMs":1,"command":"halcyonctl reload","reason":"needs the session bus"}}"#);
        assert!(matches!(&e[0], Ev::Approval { request_id, summary, .. } if request_id == "srv-7" && summary == "running halcyonctl reload (needs the session bus)"));
        let out = s.answer("srv-7", true);
        let v: Value = serde_json::from_str(&out[0]).unwrap();
        assert_eq!((v["id"].as_str(), v["result"]["decision"].as_str()), (Some("srv-7"), Some("accept")));
        let (_, _) = feed(&mut s, r#"{"id":9,"method":"item/fileChange/requestApproval","params":{"itemId":"f2","threadId":"T","turnId":"U","startedAtMs":1,"grantRoot":"/etc"}}"#);
        let v: Value = serde_json::from_str(&s.answer("9", false)[0]).unwrap();
        assert_eq!((v["id"].as_i64(), v["result"]["decision"].as_str()), (Some(9), Some("decline")));
        // Unsupported requests are answered with an error.
        let (e, out) = feed(&mut s, r#"{"id":11,"method":"item/tool/requestUserInput","params":{}}"#);
        assert!(e.is_empty());
        assert_eq!(out[0]["error"]["code"], -32601);
    }

    #[test]
    fn interrupt_and_failure() {
        let mut s = ready();
        let out = s.interrupt();
        let v: Value = serde_json::from_str(&out[0]).unwrap();
        assert_eq!((v["method"].as_str(), v["params"]["turnId"].as_str()), (Some("turn/interrupt"), Some("U")));
        let (e, _) = feed(&mut s, r#"{"method":"turn/completed","params":{"threadId":"T","turn":{"id":"U","items":[],"status":"interrupted"}}}"#);
        assert_eq!(e, vec![Ev::Result { ok: false, interrupted: true, text: String::new() }]);
        // Failure: the error notification text is used when the turn has none.
        s.send_user("again");
        feed(&mut s, r#"{"method":"error","params":{"threadId":"T","turnId":"V","willRetry":false,"error":{"message":"usage limit reached"}}}"#);
        let (e, _) = feed(&mut s, r#"{"method":"turn/completed","params":{"threadId":"T","turn":{"id":"V","items":[],"status":"failed"}}}"#);
        assert_eq!(e, vec![Ev::Result { ok: false, interrupted: false, text: "usage limit reached".into() }]);
        assert!(s.on_line("not json").0.is_empty());
    }
}
