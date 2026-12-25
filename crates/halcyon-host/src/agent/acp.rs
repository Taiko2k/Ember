//! Agents that speak the Agent Client Protocol (<https://agentclientprotocol.com>, version 1):
//! JSON-RPC 2.0 lines over stdio, one long-lived process, mapped onto the neutral [`Ev`].
//! Used for Gemini CLI and Qwen Code (`--acp`).
//!
//! Requests: `initialize`, `session/new` / `session/load`, `session/prompt`; the prompt's response
//! ends the turn. `session/cancel` stops it. The agent streams `session/update` notifications and
//! asks with `session/request_permission`.
//!
//! [`Session`] is a pure state machine like `codex::Session`: every input returns the lines to
//! write to the child. The protocol has no system prompt, so the instructions go in front of the
//! first request of a new conversation.

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::Rpc;
use super::event::{Ev, clip, files, summarize_thinking};

const PROTOCOL: u64 = 1;

#[derive(Debug, PartialEq)]
enum Pending {
    Initialize,
    New,
    Load,
    Prompt,
}

struct Approval {
    rpc_id: Value,
    /// The one-time options; an answer never picks an "always" one.
    allow: Option<String>,
    reject: Option<String>,
}

/// Text that arrives in chunks and becomes one bubble.
#[derive(Default)]
struct Chunks {
    thinking: bool,
    message: Option<String>,
    text: String,
}

pub struct Session {
    /// The agent's name in error texts.
    name: &'static str,
    cwd: PathBuf,
    instructions: String,
    session_id: Option<String>,
    can_load: bool,
    /// The next prompt starts a conversation: it carries the instructions.
    fresh: bool,
    ready: bool,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    queued: Vec<String>,
    approvals: HashMap<String, Approval>,
    chunks: Chunks,
}

impl Session {
    pub fn new(name: &'static str, cwd: PathBuf) -> Self {
        Self { name, cwd, instructions: String::new(), session_id: None, can_load: false, fresh: true, ready: false, next_id: 1, pending: HashMap::new(), queued: Vec::new(), approvals: HashMap::new(), chunks: Chunks::default() }
    }

    fn request(&mut self, method: &str, params: Value, p: Pending) -> String {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, p);
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
    }

    fn new_session(&mut self) -> String {
        self.session_id = None;
        self.fresh = true;
        let params = json!({ "cwd": self.cwd, "mcpServers": [] });
        self.request("session/new", params, Pending::New)
    }

    fn prompt(&mut self, text: &str) -> String {
        let text = if std::mem::take(&mut self.fresh) && !self.instructions.is_empty() { format!("[Instructions for this conversation]\n{}\n\n{text}", self.instructions) } else { text.to_string() };
        let params = json!({ "sessionId": self.session_id, "prompt": [{ "type": "text", "text": text }] });
        self.request("session/prompt", params, Pending::Prompt)
    }

    fn start_queued(&mut self, out: &mut Vec<String>) {
        self.ready = true;
        for q in std::mem::take(&mut self.queued) {
            out.push(self.prompt(&q));
        }
    }

    fn fail(&mut self, text: String, evs: &mut Vec<Ev>) {
        self.queued.clear();
        evs.push(Ev::Result { ok: false, interrupted: false, text });
    }

    /// Ends the bubble being streamed.
    fn flush(&mut self, evs: &mut Vec<Ev>) {
        let c = std::mem::take(&mut self.chunks);
        let text = c.text.trim();
        if text.is_empty() {
            return;
        }
        evs.push(if c.thinking { Ev::Thinking(summarize_thinking(text.trim_matches(|c| c == '*' || c == '#' || c == ' '))) } else { Ev::Text(text.into()) });
    }

    fn chunk(&mut self, u: &Value, thinking: bool, evs: &mut Vec<Ev>) {
        let message = u["messageId"].as_str().map(str::to_string);
        if self.chunks.thinking != thinking || self.chunks.message != message {
            self.flush(evs);
            self.chunks = Chunks { thinking, message, text: String::new() };
        }
        self.chunks.text.push_str(u["content"]["text"].as_str().unwrap_or(""));
    }

    fn response(&mut self, id: &Value, v: &Value, evs: &mut Vec<Ev>, out: &mut Vec<String>) {
        let Some(p) = id.as_u64().and_then(|i| self.pending.remove(&i)) else { return };
        let err = v.get("error").filter(|e| !e.is_null()).map(error_text);
        let r = &v["result"];
        match (p, err) {
            (Pending::Load, Some(e)) => {
                log::warn!("[agent] session/load failed ({e}); starting a new conversation");
                out.push(self.new_session());
            }
            (Pending::Initialize, Some(e)) => self.fail(format!("{} did not start: {e}", self.name), evs),
            (Pending::New, Some(e)) => self.fail(format!("{} could not start a conversation: {e}", self.name), evs),
            (Pending::Prompt, Some(e)) => {
                self.flush(evs);
                self.approvals.clear();
                self.fail(e, evs);
            }
            (Pending::Initialize, None) => {
                if r["protocolVersion"].as_u64() != Some(PROTOCOL) {
                    return self.fail(format!("This version of {} is not supported (protocol {}).", self.name, r["protocolVersion"]), evs);
                }
                self.can_load = r["agentCapabilities"]["loadSession"].as_bool().unwrap_or(false);
                match self.session_id.clone().filter(|_| self.can_load) {
                    Some(s) => {
                        let params = json!({ "sessionId": s, "cwd": self.cwd, "mcpServers": [] });
                        out.push(self.request("session/load", params, Pending::Load));
                    }
                    None => out.push(self.new_session()),
                }
            }
            (Pending::New, None) => match r["sessionId"].as_str() {
                Some(s) => {
                    self.session_id = Some(s.into());
                    evs.push(Ev::Init { session_id: s.into() });
                    self.start_queued(out);
                }
                None => self.fail(format!("{} could not start a conversation.", self.name), evs),
            },
            (Pending::Load, None) => self.start_queued(out),
            (Pending::Prompt, None) => {
                self.flush(evs);
                self.approvals.clear();
                evs.push(match r["stopReason"].as_str() {
                    Some("cancelled") => Ev::Result { ok: false, interrupted: true, text: String::new() },
                    Some("refusal") => Ev::Result { ok: false, interrupted: false, text: format!("{} declined the request.", self.name) },
                    Some("max_tokens" | "max_turn_requests") => Ev::Result { ok: false, interrupted: false, text: format!("{} reached its limit before finishing.", self.name) },
                    _ => Ev::Result { ok: true, interrupted: false, text: String::new() },
                });
            }
        }
    }

    fn agent_request(&mut self, method: &str, id: Value, p: &Value, evs: &mut Vec<Ev>, out: &mut Vec<String>) {
        if method != "session/request_permission" {
            // No client capability was offered, so nothing else should be asked.
            log::warn!("[agent] unsupported request {method}");
            out.push(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("{method} is not supported by Halcyon") } }).to_string());
            return;
        }
        self.flush(evs);
        let option = |kind: &str| p["options"].as_array().into_iter().flatten().find(|o| o["kind"] == kind).and_then(|o| o["optionId"].as_str()).map(str::to_string);
        let key = match &id {
            Value::String(s) => s.clone(),
            o => o.to_string(),
        };
        self.approvals.insert(key.clone(), Approval { rpc_id: id, allow: option("allow_once"), reject: option("reject_once") });
        let call = &p["toolCall"];
        evs.push(Ev::Approval { request_id: key, tool: call["kind"].as_str().unwrap_or("other").into(), summary: describe(call, 200), input: call.clone() });
    }

    fn update(&mut self, p: &Value, evs: &mut Vec<Ev>) {
        // `session/load` replays the old conversation: its bubbles are already there.
        if self.pending.values().any(|p| *p == Pending::Load) || p["sessionId"].as_str() != self.session_id.as_deref() {
            return;
        }
        let u = &p["update"];
        let id = || u["toolCallId"].as_str().unwrap_or("").to_string();
        let kind = u["sessionUpdate"].as_str().unwrap_or("");
        match kind {
            "agent_message_chunk" => self.chunk(u, false, evs),
            "agent_thought_chunk" => self.chunk(u, true, evs),
            "tool_call" | "tool_call_update" => {
                self.flush(evs);
                if kind == "tool_call" {
                    evs.push(Ev::Tool { id: id(), name: u["kind"].as_str().unwrap_or("other").into(), summary: describe(u, 60) });
                    let on = files(u["locations"].as_array().into_iter().flatten().map(|l| &l["path"]));
                    if !on.is_empty() {
                        evs.push(Ev::Touches(on));
                    }
                }
                if let Some(s @ ("completed" | "failed")) = u["status"].as_str() {
                    evs.push(Ev::ToolResult { id: id(), error: s == "failed" });
                }
            }
            _ => {}
        }
    }
}

impl Rpc for Session {
    fn connect(&mut self, instructions: String) -> Vec<String> {
        self.instructions = instructions;
        self.ready = false;
        self.pending.clear();
        self.approvals.clear();
        self.chunks = Chunks::default();
        let params = json!({
            "protocolVersion": PROTOCOL,
            "clientCapabilities": {},
            "clientInfo": { "name": "halcyon-host", "title": "Halcyon", "version": env!("CARGO_PKG_VERSION") },
        });
        vec![self.request("initialize", params, Pending::Initialize)]
    }

    fn send_user(&mut self, text: &str) -> Vec<String> {
        if self.ready {
            vec![self.prompt(text)]
        } else {
            self.queued.push(text.to_string());
            Vec::new()
        }
    }

    fn interrupt(&mut self) -> Vec<String> {
        self.queued.clear();
        // Every open permission request must be answered when a turn is cancelled.
        let mut out: Vec<String> = self.approvals.drain().map(|(_, a)| outcome(a.rpc_id, None)).collect();
        if let (true, Some(s)) = (self.ready, &self.session_id) {
            out.insert(0, json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": s } }).to_string());
        }
        out
    }

    fn answer(&mut self, request_id: &str, allow: bool) -> Vec<String> {
        let Some(a) = self.approvals.remove(request_id) else { return Vec::new() };
        let option = if allow { a.allow } else { a.reject };
        if option.is_none() {
            log::warn!("[agent] the request has no one-time {} option: cancelled", if allow { "allow" } else { "reject" });
        }
        vec![outcome(a.rpc_id, option)]
    }

    fn on_line(&mut self, line: &str) -> (Vec<Ev>, Vec<String>) {
        let (mut evs, mut out) = (Vec::new(), Vec::new());
        let Ok(v) = serde_json::from_str::<Value>(line) else { return (evs, out) };
        match (v["method"].as_str(), v.get("id")) {
            (Some(m), Some(id)) => self.agent_request(m, id.clone(), &v["params"], &mut evs, &mut out),
            (Some("session/update"), None) => self.update(&v["params"], &mut evs),
            (None, Some(id)) => self.response(id, &v, &mut evs, &mut out),
            _ => {}
        }
        (evs, out)
    }
}

/// The answer to a permission request; no option = cancelled (the tool does not run).
fn outcome(rpc_id: Value, option: Option<String>) -> String {
    let outcome = match option {
        Some(o) => json!({ "outcome": "selected", "optionId": o }),
        None => json!({ "outcome": "cancelled" }),
    };
    json!({ "jsonrpc": "2.0", "id": rpc_id, "result": { "outcome": outcome } }).to_string()
}

fn error_text(e: &Value) -> String {
    let m = e["message"].as_str().unwrap_or("error");
    match e["data"].as_str().or(e["data"]["details"].as_str()).filter(|d| !d.is_empty() && *d != m) {
        Some(d) => clip(&format!("{m}: {d}"), 200),
        None => m.to_string(),
    }
}

/// A tool call in one line: the command or file it works on, else the agent's own title.
fn describe(call: &Value, max: usize) -> String {
    let title = call["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("using a tool");
    let file = call["locations"][0]["path"].as_str().map(|p| if max > 60 { p } else { p.rsplit('/').next().unwrap_or(p) });
    let s = match (call["kind"].as_str(), call["rawInput"]["command"].as_str(), file) {
        (_, Some(c), _) => format!("running {c}"),
        (Some("edit"), _, Some(f)) => format!("editing {f}"),
        (Some("read"), _, Some(f)) => format!("reading {f}"),
        (Some("delete"), _, Some(f)) => format!("deleting {f}"),
        _ => title.to_string(),
    };
    clip(&s, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(s: &mut Session, v: Value) -> (Vec<Ev>, Vec<Value>) {
        let (e, o) = s.on_line(&v.to_string());
        (e, o.iter().map(|l| serde_json::from_str(l).unwrap()).collect())
    }

    fn update(s: &mut Session, u: Value) -> Vec<Ev> {
        feed(s, json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "S", "update": u } })).0
    }

    fn hello(load: bool) -> Value {
        json!({ "id": 1, "result": { "protocolVersion": 1, "agentCapabilities": { "loadSession": load } } })
    }

    /// A session with its first prompt (id 3) running.
    fn running() -> Session {
        let mut s = Session::new("Qwen", "/repo".into());
        s.connect("be brief".into());
        s.send_user("go");
        feed(&mut s, hello(true));
        feed(&mut s, json!({ "id": 2, "result": { "sessionId": "S" } }));
        s
    }

    #[test]
    fn handshake_sends_the_instructions_once_and_resumes() {
        let mut s = Session::new("Qwen", "/repo".into());
        let init: Value = serde_json::from_str(&s.connect("be brief".into())[0]).unwrap();
        assert_eq!((init["method"].as_str(), init["params"]["protocolVersion"].as_u64()), (Some("initialize"), Some(1)));
        assert!(s.send_user("hello").is_empty(), "queued until the session exists");
        let (_, out) = feed(&mut s, hello(true));
        assert_eq!((out[0]["method"].as_str(), out[0]["params"]["cwd"].as_str()), (Some("session/new"), Some("/repo")));
        let (evs, out) = feed(&mut s, json!({ "id": 2, "result": { "sessionId": "S" } }));
        assert_eq!(evs, [Ev::Init { session_id: "S".into() }]);
        let text = out[0]["params"]["prompt"][0]["text"].as_str().unwrap();
        assert!(text.contains("be brief") && text.ends_with("hello"), "{text}");
        let next: Value = serde_json::from_str(&s.send_user("more")[0]).unwrap();
        assert_eq!(next["params"]["prompt"][0]["text"], "more");
        // After a crash the conversation is loaded, and its replay makes no new bubbles.
        s.connect("be brief".into());
        s.send_user("again");
        let (_, out) = feed(&mut s, json!({ "id": 5, "result": { "protocolVersion": 1, "agentCapabilities": { "loadSession": true } } }));
        assert_eq!((out[0]["method"].as_str(), out[0]["params"]["sessionId"].as_str()), (Some("session/load"), Some("S")));
        assert!(update(&mut s, json!({ "sessionUpdate": "tool_call", "toolCallId": "old", "title": "x" })).is_empty());
        let (_, out) = feed(&mut s, json!({ "id": 6, "result": null }));
        assert_eq!(out[0]["params"]["prompt"][0]["text"], "again");
    }

    #[test]
    fn a_conversation_that_cannot_be_loaded_is_replaced() {
        let mut s = running();
        s.connect("be brief".into());
        s.send_user("again");
        feed(&mut s, json!({ "id": 4, "result": { "protocolVersion": 1, "agentCapabilities": { "loadSession": true } } }));
        let (_, out) = feed(&mut s, json!({ "id": 5, "error": { "code": -32002, "message": "not found" } }));
        assert_eq!(out[0]["method"], "session/new");
        let (_, out) = feed(&mut s, json!({ "id": 6, "result": { "sessionId": "T" } }));
        assert!(out[0]["params"]["prompt"][0]["text"].as_str().unwrap().contains("be brief"));
    }

    #[test]
    fn chunks_join_into_bubbles_and_tools_report() {
        let mut s = running();
        let thought = |t: &str| json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": t } });
        let text = |t: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": t } });
        assert!(update(&mut s, thought("Looking at ")).is_empty());
        assert!(update(&mut s, thought("the sky")).is_empty());
        assert_eq!(update(&mut s, text("I will ")), [Ev::Thinking("Looking at the sky".into())]);
        assert!(update(&mut s, text("dim it.")).is_empty());
        let e = update(&mut s, json!({ "sessionUpdate": "tool_call", "toolCallId": "t", "title": "Edit", "kind": "edit", "status": "pending", "locations": [{ "path": "/repo/a/env.toml" }] }));
        assert_eq!(e, [Ev::Text("I will dim it.".into()), Ev::Tool { id: "t".into(), name: "edit".into(), summary: "editing env.toml".into() }, Ev::Touches(vec![crate::agent::event::Touched::File("/repo/a/env.toml".into())])]);
        assert!(update(&mut s, json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t", "status": "in_progress" })).is_empty());
        assert_eq!(update(&mut s, json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t", "status": "failed" })), [Ev::ToolResult { id: "t".into(), error: true }]);
        update(&mut s, text("Done."));
        let (e, _) = feed(&mut s, json!({ "id": 3, "result": { "stopReason": "end_turn" } }));
        assert_eq!(e, [Ev::Text("Done.".into()), Ev::Result { ok: true, interrupted: false, text: String::new() }]);
    }

    fn ask(s: &mut Session, id: Value, options: Value) -> Vec<Ev> {
        let call = json!({ "toolCallId": "t", "title": "Shell", "kind": "execute", "rawInput": { "command": "rm -r build" } });
        feed(s, json!({ "id": id, "method": "session/request_permission", "params": { "sessionId": "S", "toolCall": call, "options": options } })).0
    }

    #[test]
    fn approvals_use_the_one_time_options_only() {
        let mut s = running();
        let options = json!([{ "optionId": "A", "kind": "allow_always" }, { "optionId": "a", "kind": "allow_once" }, { "optionId": "r", "kind": "reject_once" }]);
        for (id, allow, want) in [(7, true, "a"), (8, false, "r")] {
            let e = ask(&mut s, json!(id), options.clone());
            assert!(matches!(&e[0], Ev::Approval { summary, .. } if summary == "running rm -r build"));
            let v: Value = serde_json::from_str(&s.answer(&id.to_string(), allow)[0]).unwrap();
            assert_eq!((v["id"].as_i64(), v["result"]["outcome"]["optionId"].as_str()), (Some(id), Some(want)));
        }
        // Only "always" on offer: one tap must not grant that.
        ask(&mut s, json!("x"), json!([{ "optionId": "A", "kind": "allow_always" }]));
        let v: Value = serde_json::from_str(&s.answer("x", true)[0]).unwrap();
        assert_eq!(v["result"]["outcome"]["outcome"], "cancelled");
        // Anything else the agent asks for is refused.
        let (_, out) = feed(&mut s, json!({ "id": 9, "method": "fs/write_text_file", "params": {} }));
        assert_eq!(out[0]["error"]["code"], -32601);
    }

    #[test]
    fn stopping_cancels_the_turn_and_open_approvals() {
        let mut s = running();
        ask(&mut s, json!(7), json!([]));
        let out: Vec<Value> = s.interrupt().iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!((out[0]["method"].as_str(), out[0].get("id")), (Some("session/cancel"), None));
        assert_eq!((out[1]["id"].as_i64(), out[1]["result"]["outcome"]["outcome"].as_str()), (Some(7), Some("cancelled")));
        let (e, _) = feed(&mut s, json!({ "id": 3, "result": { "stopReason": "cancelled" } }));
        assert_eq!(e, [Ev::Result { ok: false, interrupted: true, text: String::new() }]);
    }

    #[test]
    fn failures_are_reported() {
        let mut s = Session::new("Gemini", "/repo".into());
        s.connect(String::new());
        s.send_user("go");
        feed(&mut s, hello(false));
        let (e, _) = feed(&mut s, json!({ "id": 2, "error": { "code": -32000, "message": "Authentication required" } }));
        assert!(matches!(&e[0], Ev::Result { ok: false, text, .. } if super::super::auth_looking(text)));
        s.connect(String::new());
        let (e, out) = feed(&mut s, json!({ "id": 3, "result": { "protocolVersion": 2 } }));
        assert!(matches!(&e[0], Ev::Result { ok: false, .. }) && out.is_empty());
        assert!(s.on_line("not json").0.is_empty());
    }
}
