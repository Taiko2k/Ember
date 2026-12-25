//! The backend-neutral events `Agent` consumes. Each backend (Claude Code stream-json in
//! `parse.rs`, Codex app-server in `codex.rs`) maps its protocol onto these.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Ev {
    /// `system` / `init`: the session id (kept to `--resume` after a restart).
    Init { session_id: String },
    /// A short summary of the model's thinking.
    Thinking(String),
    Text(String),
    /// The whole reply as far as it is written: one bubble that grows.
    Growing(String),
    /// A tool call, with a one-line description ("editing env-params.toml").
    Tool { id: String, name: String, summary: String },
    ToolResult { id: String, error: bool },
    /// The turn ended. `interrupted`: the user stopped it.
    Result { ok: bool, interrupted: bool, text: String },
    /// A permission prompt routed to the host (`--permission-prompt-tool stdio`).
    Approval { request_id: String, tool: String, summary: String, input: Value },
}

pub fn clip(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n { s } else { format!("{}…", s.chars().take(n - 1).collect::<String>()) }
}

/// The first sentence of a thinking block, at most 90 characters.
pub fn summarize_thinking(t: &str) -> String {
    let t = t.trim();
    let end = t.char_indices().find(|(i, c)| matches!(c, '.' | '!' | '?' | '\n') && *i > 12).map(|(i, _)| i).unwrap_or(t.len());
    clip(&t[..end], 90)
}

