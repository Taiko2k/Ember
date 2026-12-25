//! The agent's process: real (`codex app-server` or `gemini` / `qwen --acp` JSON-RPC, or `claude -p` with stream-json) or fake (replays
//! `testdata/fake-agent.jsonl`). Both look the same to the caller: lines in, lines out.
//! Nothing here blocks the frame thread: a reader thread and a writer thread own the pipes.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    #[default]
    Codex,
    Claude,
    Gemini,
    Qwen,
    /// A model on this computer, through Ollama.
    Local,
}

impl Backend {
    pub const ALL: [Backend; 5] = [Backend::Codex, Backend::Claude, Backend::Gemini, Backend::Qwen, Backend::Local];

    /// The name in settings.toml and on the command line, and of its binary.
    pub fn id(self) -> &'static str {
        match self {
            Backend::Codex => "codex",
            Backend::Claude => "claude",
            Backend::Gemini => "gemini",
            Backend::Qwen => "qwen",
            Backend::Local => "local",
        }
    }

    /// The name on the settings page.
    pub fn label(self) -> &'static str {
        match self {
            Backend::Codex => "Codex",
            Backend::Claude => "Claude",
            Backend::Gemini => "Gemini",
            Backend::Qwen => "Qwen",
            Backend::Local => "Local",
        }
    }

    /// It changes files in Halcyon's repository.
    pub fn works_on_repository(self) -> bool {
        self != Backend::Local
    }

    pub fn find(self) -> Option<PathBuf> {
        match self {
            Backend::Claude => find_binary(),
            Backend::Local => find_in_path("ollama"),
            b => find_in_path(b.id()),
        }
    }
}

impl std::str::FromStr for Backend {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        Backend::ALL.into_iter().find(|b| b.id() == s).ok_or_else(|| format!("unknown agent backend {s:?} (codex, claude, gemini, qwen or local)"))
    }
}

#[derive(Clone, Debug)]
pub struct AgentCfg {
    pub backend: Backend,
    /// Codex: reasoning effort (default medium).
    pub effort: Option<String>,
    /// Replay this recorded stream (Claude Code format, whatever the backend) instead of running an agent (`--fake-agent [FILE]`).
    pub fake: Option<PathBuf>,
    /// The agent's binary (default: PATH).
    pub binary: Option<PathBuf>,
    /// The Halcyon repo: the agent's working directory.
    pub cwd: PathBuf,
    /// Tools allowed without asking (`--allowedTools`); everything else becomes an approval bubble.
    pub allowed_tools: String,
    pub model: Option<String>,
}

pub const DEFAULT_ALLOWED: &str = "Read,Glob,Grep,Bash(cargo *),Bash(git status*),Bash(git diff*),Bash(git log*),Bash(halcyonctl *),Bash(target/host/release/halcyonctl *),Bash(ls *)";

pub const SYSTEM_PROMPT: &str = "You are the Halcyon in-VR agent. The user talks to you by voice from inside the headset; \
each message is a speech transcript plus a compact snapshot of what they pointed at and what is on the dashboard. \
Transcripts can contain recognition errors. Your replies and tool calls appear as small speech bubbles next to an orb, \
so reply in one or two short sentences and do not use markdown. You work in the Halcyon repository: edit the code, \
rebuild and let hot reload apply it.";

/// The agent's instructions: `agent/SYSTEM.md` in the repo, read each time the agent starts (so
/// edits apply from the next agent session without a rebuild); the built-in prompt if it is
/// missing or empty.
pub fn system_prompt(repo: &Path) -> String {
    let path = repo.join("agent/SYSTEM.md");
    match std::fs::read_to_string(&path) {
        Ok(s) if !s.trim().is_empty() => s,
        Ok(_) => {
            log::warn!("[agent] {} is empty; using the built-in prompt", path.display());
            SYSTEM_PROMPT.to_string()
        }
        Err(e) => {
            log::warn!("[agent] reading {}: {e}; using the built-in prompt", path.display());
            SYSTEM_PROMPT.to_string()
        }
    }
}

pub struct Proc {
    pub tx: Sender<String>,
    pub rx: Receiver<String>,
    pub alive: Arc<AtomicBool>,
    child: Option<Child>,
    /// The last lines the process printed on stderr (bounded; filled by a reader thread).
    stderr: Arc<Mutex<VecDeque<String>>>,
}

/// Most stderr lines kept, and the longest one kept (longer lines are cut).
pub const STDERR_LINES: usize = 20;
const STDERR_LINE_CHARS: usize = 400;

/// Appends `line` to a bounded tail (blank lines are skipped, long ones cut).
pub fn push_tail(tail: &mut VecDeque<String>, line: &str) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    if tail.len() >= STDERR_LINES {
        tail.pop_front();
    }
    tail.push_back(line.chars().take(STDERR_LINE_CHARS).collect());
}

/// `name` on PATH.
pub fn find_in_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|c| c.is_file())
}

/// `claude` on PATH, else the newest `~/.config/Claude/claude-code/*/*/claude`.
pub fn find_binary() -> Option<PathBuf> {
    if let Some(c) = find_in_path("claude") {
        return Some(c);
    }
    let home = std::env::var_os("HOME")?;
    let root = Path::new(&home).join(".config/Claude/claude-code");
    let mut found: Vec<(Vec<u64>, std::time::SystemTime, PathBuf)> = Vec::new();
    for v in std::fs::read_dir(&root).ok()?.flatten() {
        for h in std::fs::read_dir(v.path()).into_iter().flatten().flatten() {
            let c = h.path().join("claude");
            if c.is_file() {
                let ver = v.file_name().to_string_lossy().split('.').map(|p| p.parse().unwrap_or(0)).collect();
                let mt = c.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                found.push((ver, mt, c));
            }
        }
    }
    found.sort();
    found.pop().map(|f| f.2)
}

/// The command line for the real agent (also used by the tests).
pub fn args(cfg: &AgentCfg, resume: Option<&str>) -> Vec<String> {
    let mut a: Vec<String> = ["-p", "--output-format", "stream-json", "--input-format", "stream-json", "--verbose", "--permission-prompt-tool", "stdio", "--permission-mode", "acceptEdits"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    a.extend(["--allowedTools".into(), cfg.allowed_tools.clone(), "--append-system-prompt".into(), system_prompt(&cfg.cwd)]);
    if let Some(m) = &cfg.model {
        a.extend(["--model".into(), m.clone()]);
    }
    if let Some(s) = resume {
        a.extend(["--resume".into(), s.into()]);
    }
    a
}

/// The command line of an Agent Client Protocol agent: file edits are allowed (like the other
/// backends), commands ask, whatever the user's own default mode is.
fn acp_args(cfg: &AgentCfg, edits: &str) -> Vec<String> {
    let mut a: Vec<String> = ["--acp", "--approval-mode", edits].map(String::from).to_vec();
    if let Some(m) = &cfg.model {
        a.extend(["--model".into(), m.clone()]);
    }
    a
}

pub fn spawn(cfg: &AgentCfg, resume: Option<&str>) -> Result<Proc> {
    let (in_tx, in_rx) = mpsc::channel::<String>();
    let (out_tx, out_rx) = mpsc::channel::<String>();
    let alive = Arc::new(AtomicBool::new(true));
    if let Some(file) = &cfg.fake {
        let script = std::fs::read_to_string(file).with_context(|| format!("fake agent script {}", file.display()))?;
        let al = alive.clone();
        std::thread::Builder::new().name("fake-agent".into()).spawn(move || {
            fake_main(&script, in_rx, out_tx);
            al.store(false, Ordering::SeqCst);
        })?;
        return Ok(Proc { tx: in_tx, rx: out_rx, alive, child: None, stderr: Arc::default() });
    }
    let (bin, argv) = match cfg.backend {
        Backend::Claude => (cfg.binary.clone().or_else(find_binary).context("no `claude` binary (not on PATH, nothing under ~/.config/Claude/claude-code)")?, args(cfg, resume)),
        Backend::Codex => (cfg.binary.clone().or_else(|| find_in_path("codex")).context("no `codex` binary on PATH")?, vec!["app-server".to_string()]),
        Backend::Gemini => (cfg.binary.clone().or_else(|| find_in_path("gemini")).context("no `gemini` binary on PATH")?, acp_args(cfg, "auto_edit")),
        Backend::Qwen => (cfg.binary.clone().or_else(|| find_in_path("qwen")).context("no `qwen` binary on PATH")?, acp_args(cfg, "auto-edit")),
        Backend::Local => anyhow::bail!("the local agent has no program of its own"),
    };
    let mut child = Command::new(&bin)
        .args(argv)
        .current_dir(&cfg.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {}", bin.display()))?;
    log::info!("[agent] started {} (pid {}) in {}{}", bin.display(), child.id(), cfg.cwd.display(), resume.map(|s| format!(", resuming {s}")).unwrap_or_default());
    let mut stdin = child.stdin.take().context("no stdin")?;
    let stdout = child.stdout.take().context("no stdout")?;
    let stderr = Arc::new(Mutex::new(VecDeque::new()));
    if let Some(err) = child.stderr.take() {
        let tail = stderr.clone();
        std::thread::Builder::new().name("agent-stderr".into()).spawn(move || {
            for l in BufReader::new(err).lines().map_while(|l| l.ok()) {
                log::debug!("[agent] stderr: {l}");
                if let Ok(mut t) = tail.lock() {
                    push_tail(&mut t, &l);
                }
            }
        })?;
    }
    std::thread::Builder::new().name("agent-write".into()).spawn(move || {
        while let Ok(l) = in_rx.recv() {
            if writeln!(stdin, "{l}").and_then(|_| stdin.flush()).is_err() {
                break;
            }
        }
    })?;
    let al = alive.clone();
    // HALCYON_AGENT_RECORD=FILE appends every line the agent process prints (to record testdata).
    let mut record = std::env::var_os("HALCYON_AGENT_RECORD").and_then(|f| std::fs::OpenOptions::new().create(true).append(true).open(f).ok());
    std::thread::Builder::new().name("agent-read".into()).spawn(move || {
        for l in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
            if let Some(f) = &mut record {
                let _ = writeln!(f, "{l}");
            }
            if out_tx.send(l).is_err() {
                break;
            }
        }
        al.store(false, Ordering::SeqCst);
    })?;
    Ok(Proc { tx: in_tx, rx: out_rx, alive, child: Some(child), stderr })
}

/// The local agent: a worker thread instead of a process.
pub fn local(model: Option<String>, sights: super::local::Sights, calls: super::tools::Calls) -> Result<Proc> {
    let alive = Arc::new(AtomicBool::new(true));
    let (tx, rx) = super::local::spawn(model, sights, calls, alive.clone())?;
    Ok(Proc { tx, rx, alive, child: None, stderr: Arc::default() })
}

impl Proc {
    /// The last stderr lines (oldest first).
    pub fn stderr_tail(&self) -> Vec<String> {
        self.stderr.lock().map(|t| t.iter().cloned().collect()).unwrap_or_default()
    }

    pub fn kill(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.alive.store(false, Ordering::SeqCst);
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Replays the script for every user message. Lines: JSON events, `{"_delay_ms": N}`. After a
/// `control_request` it waits for the matching `control_response` (approval). An `interrupt`
/// request ends the replay with an interrupted result.
fn fake_main(script: &str, input: Receiver<String>, out: Sender<String>) {
    let lines: Vec<&str> = script.lines().filter(|l| !l.trim().is_empty()).collect();
    let ack = |out: &Sender<String>, v: &serde_json::Value| {
        let id = v["request_id"].as_str().unwrap_or("");
        let _ = out.send(format!(r#"{{"type":"control_response","response":{{"subtype":"success","request_id":"{id}","response":{{}}}}}}"#));
    };
    while let Ok(msg) = input.recv() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&msg) else { continue };
        match v["type"].as_str() {
            Some("user") => {}
            Some("control_request") => {
                ack(&out, &v);
                continue;
            }
            _ => continue,
        }
        let mut interrupted = false;
        'replay: for l in &lines {
            let Ok(ev) = serde_json::from_str::<serde_json::Value>(l) else { continue };
            if let Some(ms) = ev["_delay_ms"].as_u64() {
                let end = Instant::now() + Duration::from_millis(ms);
                while Instant::now() < end {
                    match input.recv_timeout(Duration::from_millis(20)) {
                        Ok(m) if m.contains("\"interrupt\"") => {
                            if let Ok(iv) = serde_json::from_str(&m) {
                                ack(&out, &iv);
                            }
                            interrupted = true;
                            break 'replay;
                        }
                        _ => {}
                    }
                }
                continue;
            }
            let _ = out.send(l.to_string());
            if ev["type"] == "control_request" {
                // Wait for the answer (or an interrupt).
                loop {
                    match input.recv() {
                        Ok(m) if m.contains("\"interrupt\"") => {
                            interrupted = true;
                            break 'replay;
                        }
                        Ok(m) if m.contains("control_response") => break,
                        Ok(_) => {}
                        Err(_) => return,
                    }
                }
            }
        }
        if interrupted {
            let _ = out.send(r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"[Request interrupted by user]"}"#.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line() {
        let cfg = AgentCfg { backend: Backend::Claude, effort: None, fake: None, binary: None, cwd: ".".into(), allowed_tools: DEFAULT_ALLOWED.into(), model: None };
        let a = args(&cfg, Some("abc"));
        assert!(a.windows(2).any(|w| w == ["--output-format", "stream-json"]));
        assert!(a.windows(2).any(|w| w == ["--input-format", "stream-json"]));
        assert!(a.windows(2).any(|w| w == ["--permission-prompt-tool", "stdio"]));
        assert!(a.windows(2).any(|w| w == ["--resume", "abc"]));
        assert!(a.contains(&"--verbose".to_string()));
    }
}

#[cfg(test)]
mod tail_tests {
    use super::*;

    #[test]
    fn tail_is_bounded_and_skips_blank_lines() {
        let mut t = VecDeque::new();
        for i in 0..50 {
            push_tail(&mut t, &format!("  line {i}  "));
            push_tail(&mut t, "   ");
        }
        assert_eq!(t.len(), STDERR_LINES);
        assert_eq!(t.front().unwrap(), "line 30");
        assert_eq!(t.back().unwrap(), "line 49");
        push_tail(&mut t, &"x".repeat(5000));
        assert_eq!(t.back().unwrap().chars().count(), STDERR_LINE_CHARS);
    }

    #[test]
    fn a_real_process_stderr_is_captured() {
        let cfg = AgentCfg { backend: Backend::Claude, effort: None, fake: None, binary: Some(PathBuf::from("/bin/sh")), cwd: PathBuf::from("."), allowed_tools: String::new(), model: None };
        // `sh -p --output-format ...` fails at once with a message on stderr.
        let p = spawn(&cfg, None).unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end && p.stderr_tail().is_empty() {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!p.stderr_tail().is_empty());
    }
}
