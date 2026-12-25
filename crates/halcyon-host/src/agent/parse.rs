//! Claude Code's `--output-format stream-json` lines -> [`Ev`]. Pure, so it is tested with a
//! recorded stream (`testdata/fake-agent.jsonl`). Unknown lines are ignored (the format grows).

use serde_json::Value;

use super::event::files;
pub use super::event::{Ev, clip, summarize_thinking};

pub fn parse_line(line: &str) -> Vec<Ev> {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
    let mut out = Vec::new();
    match v["type"].as_str() {
        Some("system") if v["subtype"] == "init" => {
            if let Some(s) = v["session_id"].as_str() {
                out.push(Ev::Init { session_id: s.into() });
            }
        }
        Some("assistant") => {
            for b in v["message"]["content"].as_array().into_iter().flatten() {
                match b["type"].as_str() {
                    Some("text") => {
                        let t = b["text"].as_str().unwrap_or("").trim();
                        if !t.is_empty() {
                            out.push(Ev::Text(t.into()));
                        }
                    }
                    Some("thinking") => {
                        let s = summarize_thinking(b["thinking"].as_str().unwrap_or(""));
                        if !s.is_empty() {
                            out.push(Ev::Thinking(s));
                        }
                    }
                    Some("tool_use") => {
                        let name = b["name"].as_str().unwrap_or("tool");
                        out.push(Ev::Tool { id: b["id"].as_str().unwrap_or("").into(), name: name.into(), summary: tool_summary(name, &b["input"]) });
                        let on = files(["file_path", "notebook_path", "path"].map(|k| &b["input"][k]));
                        if !on.is_empty() {
                            out.push(Ev::Touches(on));
                        }
                    }
                    _ => {}
                }
            }
        }
        Some("user") => {
            for b in v["message"]["content"].as_array().into_iter().flatten() {
                if b["type"] == "tool_result" {
                    out.push(Ev::ToolResult { id: b["tool_use_id"].as_str().unwrap_or("").into(), error: b["is_error"].as_bool().unwrap_or(false) });
                }
            }
        }
        Some("result") => {
            let text = v["result"].as_str().unwrap_or("").to_string();
            let is_error = v["is_error"].as_bool().unwrap_or(false) || v["subtype"].as_str().is_some_and(|s| s != "success");
            let interrupted = text.contains("interrupted by user") || v["subtype"] == "interrupted";
            out.push(Ev::Result { ok: !is_error, interrupted, text });
        }
        Some("control_request") if v["request"]["subtype"] == "can_use_tool" => {
            let tool = v["request"]["tool_name"].as_str().unwrap_or("tool");
            let input = v["request"]["input"].clone();
            out.push(Ev::Approval {
                request_id: v["request_id"].as_str().unwrap_or("").into(),
                tool: tool.into(),
                summary: tool_summary(tool, &input),
                input,
            });
        }
        _ => {}
    }
    out
}

fn base(p: &Value) -> String {
    p.as_str().and_then(|s| s.rsplit('/').next()).unwrap_or("").to_string()
}

/// "editing env-params.toml", "running cargo build", ...
pub fn tool_summary(name: &str, input: &Value) -> String {
    match name {
        "Edit" | "MultiEdit" | "NotebookEdit" => format!("editing {}", base(&input["file_path"])),
        "Write" => format!("writing {}", base(&input["file_path"])),
        "Read" => format!("reading {}", base(&input["file_path"])),
        "Glob" => format!("finding {}", clip(input["pattern"].as_str().unwrap_or(""), 40)),
        "Grep" => format!("searching {}", clip(input["pattern"].as_str().unwrap_or(""), 40)),
        "Bash" => {
            let d = input["description"].as_str().filter(|d| !d.is_empty());
            match d {
                Some(d) => clip(d, 60),
                None => format!("running {}", clip(input["command"].as_str().unwrap_or(""), 50)),
            }
        }
        "WebFetch" | "WebSearch" => "looking something up".into(),
        "Task" | "Agent" => "asking a sub-agent".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_stream() {
        let text = include_str!("../../testdata/fake-agent.jsonl");
        let evs: Vec<Ev> = text.lines().flat_map(parse_line).collect();
        assert!(matches!(evs[0], Ev::Init { .. }));
        assert!(evs.iter().any(|e| matches!(e, Ev::Thinking(t) if t.starts_with("The user wants"))));
        assert!(evs.iter().any(|e| matches!(e, Ev::Tool { name, summary, .. } if name == "Edit" && summary == "editing env-params.toml")));
        assert!(evs.iter().any(|e| matches!(e, Ev::Approval { tool, .. } if tool == "Bash")));
        assert!(evs.iter().any(|e| matches!(e, Ev::ToolResult { error: false, .. })));
        assert!(matches!(evs.last(), Some(Ev::Result { ok: true, interrupted: false, .. })));
    }

    #[test]
    fn a_tool_says_which_file_it_works_on() {
        let evs = |input: &str| parse_line(&format!(r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"t","name":"Read","input":{input}}}]}}}}"#));
        assert_eq!(evs(r#"{"file_path":"/a/b.txt"}"#)[1..], [Ev::Touches(vec![crate::agent::event::Touched::File("/a/b.txt".into())])]);
        assert_eq!(evs(r#"{"command":"ls"}"#).len(), 1);
    }

    #[test]
    fn garbage_and_unknown_are_ignored() {
        assert!(parse_line("not json").is_empty());
        assert!(parse_line(r#"{"type":"rate_limit_event"}"#).is_empty());
        let r = parse_line(r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"[Request interrupted by user]"}"#);
        assert_eq!(r, vec![Ev::Result { ok: false, interrupted: true, text: "[Request interrupted by user]".into() }]);
    }
}
