//! One running scaffold: the child process, everything it starts, and the threads that talk to it.
//!
//! **Nothing is left behind.** When a scaffold ends, for whatever reason, so does everything it started:
//!
//! - It shares a process group with a small guard, a shell that waits for the end of its input. Only Underworld holds
//!   the other end of that pipe, so when Underworld goes away in whatever manner, the kernel closes it and the guard
//!   does what Underworld would have done: it kills the group and what `marks` finds.
//! - A child that moved to a group or session of its own, such as a server, is found by a variable with a unique
//!   value in its environment, which children inherit. That works when its parent is gone too.
//!
//! A parent-death signal would only reach the scaffold itself; it is also tied to the thread that started it,
//! and setting it means a real fork of the host, which can hold up a frame. What gets away is a program that both
//! leaves the group and is started with an environment without the variable.
//!
//! The guard leads the group, so its process id, which is the group's, stays taken until it is waited for.
//! That makes it safe to signal the group until then.

use std::io::{BufReader, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::manifest::Scaffold;
use crate::marks::{kill_marked, new_mark};
use crate::protocol::{FromScaffold, Line, MAX_LINE, read_line, tidy};

/// More lines than this in a second, and reading waits for the next one (the scaffold then waits too).
const MAX_PER_SECOND: u32 = 500;
/// How much of stderr is kept to explain a crash.
const KEPT_ERRORS: usize = 4096;

/// What the threads of a process report. The end always comes last.
pub(crate) enum Report {
    Said(FromScaffold),
    /// One line was handed to the process.
    Written,
    Ended { how: Option<ExitStatus>, errors: String },
}

pub(crate) struct Process {
    lines: Option<Sender<String>>,
    group: Arc<Group>,
}

/// What the guard runs, with the mark as `$1`. It looks more than once: a process may be starting another.
const GUARD: &str = r#"
trap '' HUP INT TERM
read -r _
for round in 1 2 3 4 5; do
    kill_list=$(grep -alF "$1" /proc/[0-9]*/environ 2>/dev/null)
    [ -n "$kill_list" ] || break
    for file in $kill_list; do
        pid=${file#/proc/}
        kill -s KILL "${pid%/environ}" 2>/dev/null
    done
done
kill -s KILL 0
"#;

struct Group {
    id: i32,
    /// `NAME=value` in the environment of everything the scaffold starts.
    mark: String,
    guard: Mutex<Option<Child>>,
}

impl Group {
    fn new() -> std::io::Result<Self> {
        let mark = new_mark();
        let guard = Command::new("/bin/sh")
            .args(["-c", GUARD, "underworld-scaffold-guard", &mark])
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        Ok(Self { id: guard.id() as i32, mark, guard: Mutex::new(Some(guard)) })
    }

    fn kill(&self) {
        let guard = self.guard.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            // SAFETY: no memory is involved. The group is ours: its leader hasn't been waited for yet.
            unsafe { libc::kill(-self.id, libc::SIGKILL) };
        }
        drop(guard);
        kill_marked(&self.mark);
    }

    /// Kills what is left and gives up the group.
    fn close(&self) {
        self.kill();
        let guard = self.guard.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut guard) = guard {
            let _ = guard.wait();
        }
    }
}

impl Process {
    /// Starts the scaffold. `report` is called from several threads.
    pub(crate) fn start(scaffold: &Scaffold, report: impl Fn(Report) + Clone + Send + 'static) -> std::io::Result<Self> {
        let group = Arc::new(Group::new()?);
        let (name, value) = group.mark.split_once('=').unwrap_or_default();
        let child = Command::new(&scaffold.run[0])
            .env(name, value)
            // Python would write its cache into the scaffold's folder, which may be Underworld's own.
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .args(&scaffold.run[1..])
            .current_dir(&scaffold.folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(group.id)
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(e) => {
                group.close();
                return Err(e);
            }
        };
        let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let (lines, to_write) = mpsc::channel();
        let errors = Arc::new(Mutex::new(String::new()));
        let process = Self { lines: Some(lines), group: group.clone() };
        let id = scaffold.id.clone();
        // Dropped by the reading threads when they are done.
        let (done, all_read) = mpsc::channel::<()>();

        let started = (|| {
            if let Some(stdin) = stdin {
                let report = report.clone();
                thread("scaffold-in", move || write(stdin, to_write, report))?;
            }
            if let Some(stdout) = stdout {
                let (id, done, report) = (id.clone(), done.clone(), report.clone());
                thread("scaffold-out", move || {
                    read(stdout, &id, report);
                    drop(done);
                })?;
            }
            if let Some(stderr) = stderr {
                let (id, errors) = (id.clone(), errors.clone());
                thread("scaffold-err", move || {
                    read_errors(stderr, &id, &errors);
                    drop(done);
                })?;
            }
            thread("scaffold-wait", move || {
                let how = child.wait().ok();
                group.close();
                // With the group gone the pipes end, unless something left the group and holds them open.
                let _ = all_read.recv_timeout(Duration::from_secs(2));
                let errors = std::mem::take(&mut *errors.lock().unwrap_or_else(|e| e.into_inner()));
                report(Report::Ended { how, errors });
            })
        })();
        if let Err(e) = started {
            process.kill();
            return Err(e);
        }
        Ok(process)
    }

    /// Hands over a line to be written; never waits.
    pub(crate) fn send(&self, line: String) {
        if let Some(lines) = &self.lines {
            let _ = lines.send(line);
        }
    }

    /// Ends its input once everything handed over is written.
    pub(crate) fn close_input(&mut self) {
        self.lines = None;
    }

    /// Kills it with everything it started.
    pub(crate) fn kill(&self) {
        self.group.kill();
    }
}

fn thread(name: &str, body: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new().name(name.into()).spawn(body).map(drop)
}

fn write(mut stdin: ChildStdin, lines: Receiver<String>, report: impl Fn(Report)) {
    for mut line in lines {
        line.push('\n');
        if stdin.write_all(line.as_bytes()).is_err() {
            return;
        }
        report(Report::Written);
    }
}

fn read(stdout: ChildStdout, id: &str, report: impl Fn(Report)) {
    let mut input = BufReader::new(stdout);
    let (mut second, mut count) = (Instant::now(), 0);
    loop {
        // Content is never logged above debug level: it may name the user's files.
        match read_line(&mut input, MAX_LINE) {
            Line::End => return,
            Line::TooLong => log::warn!("scaffold {id}: skipped a line longer than {MAX_LINE} bytes"),
            Line::Text(line) if line.trim_ascii().is_empty() => {}
            Line::Text(line) => match serde_json::from_slice(&line) {
                Ok(FromScaffold::Unknown) => log::debug!("scaffold {id}: ignored a message of an unknown type"),
                Ok(message) => report(Report::Said(message)),
                Err(e) => log::debug!("scaffold {id}: ignored a line that is not a message ({e})"),
            },
        }
        if second.elapsed() >= Duration::from_secs(1) {
            (second, count) = (Instant::now(), 0);
        }
        count += 1;
        if count >= MAX_PER_SECOND {
            std::thread::sleep(Duration::from_secs(1).saturating_sub(second.elapsed()));
        }
    }
}

fn read_errors(stderr: ChildStderr, id: &str, kept: &Mutex<String>) {
    let mut input = BufReader::new(stderr);
    loop {
        let line = match read_line(&mut input, MAX_LINE) {
            Line::End => return,
            Line::TooLong => "(a very long line)".into(),
            Line::Text(line) => tidy(&String::from_utf8_lossy(&line), 1000),
        };
        log::debug!("scaffold {id}: {line}");
        let mut kept = kept.lock().unwrap_or_else(|e| e.into_inner());
        kept.push_str(&line);
        kept.push('\n');
        if kept.len() > KEPT_ERRORS {
            let cut = kept.ceil_char_boundary(kept.len() - KEPT_ERRORS);
            kept.drain(..cut);
        }
    }
}

/// How a process ended, in words.
pub(crate) fn describe(how: Option<ExitStatus>) -> String {
    match how.map(|status| (status.code(), status.signal())) {
        Some((Some(code), _)) => format!("exit code {code}"),
        Some((None, Some(signal))) => format!("signal {signal}"),
        _ => "unknown".into(),
    }
}
