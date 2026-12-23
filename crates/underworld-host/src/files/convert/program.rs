//! Runs ffmpeg and ffprobe: with an open file as their input, far behind everything else in line for
//! the processor and the disk, and never longer than Underworld itself.
//!
//! Each shares a process group with a guard, a shell that waits for the end of its input. Only
//! Underworld holds the other end, so when it goes away in whatever manner, the kernel closes that and
//! the guard ends the group. (A signal at the parent's death would need a real fork of the host,
//! which can hold up a frame.)

use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// It is looked at this often whether it is to stop.
const TURN: Duration = Duration::from_millis(50);
/// It hangs, if it gets no further for this long.
const STUCK: Duration = Duration::from_secs(300);
const GUARD: &str = "trap '' HUP INT TERM; read -r _; kill -s KILL 0";

/// Set once, it ends the work it was given to.
#[derive(Clone, Debug, Default)]
pub struct Stop(Arc<AtomicBool>);

impl Stop {
    pub fn now(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn asked(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    Stopped,
    /// For the user.
    Said(String),
}

impl Trouble {
    pub fn say(text: &str) -> Self {
        Self::Said(text.into())
    }
}

/// Ends with this, both of them.
struct Group {
    guard: Child,
    child: Option<Child>,
}

impl Drop for Group {
    fn drop(&mut self) {
        // The guard leads the group, so its number stays taken until it is waited for.
        unsafe { libc::kill(-(self.guard.id() as i32), libc::SIGKILL) };
        if let Some(c) = &mut self.child {
            let _ = c.wait();
        }
        let _ = self.guard.wait();
    }
}

fn trouble(e: &std::io::Error) -> Trouble {
    Trouble::say(if e.kind() == ErrorKind::NotFound { "ffmpeg isn't installed" } else { "ffmpeg can't be started" })
}

/// Before it has threads of its own, which take over what it has.
fn last_in_line(pid: u32) {
    const PROCESS: i32 = 1;
    /// Only when nobody else wants the disk.
    const IDLE: i32 = 3 << 13;
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, pid, 19);
        libc::syscall(libc::SYS_ioprio_set, PROCESS, pid as i32, IDLE);
    }
}

fn start(program: &str, args: &[String], input: Option<&File>, folder: &Path) -> Result<Group, Trouble> {
    let guard = Command::new("/bin/sh").args(["-c", GUARD]).env_clear().current_dir("/").process_group(0).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|_| Trouble::say("Nothing can be started"))?;
    let id = guard.id() as i32;
    let mut group = Group { guard, child: None };
    let input = match input {
        Some(f) => Stdio::from(f.try_clone().map_err(|_| Trouble::say("The video can't be read"))?),
        None => Stdio::null(),
    };
    let child = Command::new(program)
        .env_clear()
        .envs(std::env::var_os("PATH").map(|p| ("PATH", p)))
        .env("LC_ALL", "C")
        // It is talkative otherwise.
        .env("SVT_LOG", "1")
        .args(args)
        .current_dir(folder)
        .process_group(id)
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| trouble(&e))?;
    last_in_line(child.id());
    group.child = Some(child);
    Ok(group)
}

pub struct Said {
    pub well: bool,
    pub out: Vec<u8>,
    pub errors: String,
}

/// Runs it to its end. `heard` gets each piece of its output, and says whether it got further;
/// without one, all of that comes back, up to `most` bytes. `look`: about once a second.
pub struct Run<'a> {
    pub program: &'a str,
    pub args: &'a [String],
    pub input: Option<&'a File>,
    pub folder: &'a Path,
    pub stop: &'a Stop,
    pub limit: Option<Duration>,
    pub most: usize,
}

impl Run<'_> {
    pub fn go(&self, mut heard: Option<&mut dyn FnMut(&[u8]) -> bool>, look: &mut dyn FnMut() -> Result<(), Trouble>) -> Result<Said, Trouble> {
        if self.stop.asked() {
            return Err(Trouble::Stopped);
        }
        let mut group = start(self.program, self.args, self.input, self.folder)?;
        let child = group.child.as_mut().unwrap();
        let mut pipes: [Option<Box<dyn Pipe>>; 2] = [child.stdout.take().map(|p| Box::new(p) as _), child.stderr.take().map(|p| Box::new(p) as _)];
        let (begun, mut further, mut looked) = (Instant::now(), Instant::now(), Instant::now());
        let (mut out, mut errors, mut part) = (Vec::new(), Vec::new(), vec![0; 64 << 10]);
        while pipes.iter().any(Option::is_some) {
            if self.stop.asked() {
                return Err(Trouble::Stopped);
            }
            if further.elapsed() > STUCK || self.limit.is_some_and(|l| begun.elapsed() > l) {
                return Err(Trouble::say("It got stuck"));
            }
            if looked.elapsed() > Duration::from_secs(1) {
                looked = Instant::now();
                look()?;
            }
            let fd = |p: &Option<Box<dyn Pipe>>| libc::pollfd { fd: p.as_ref().map_or(-1, |p| p.as_raw_fd()), events: libc::POLLIN, revents: 0 };
            let mut polled = [fd(&pipes[0]), fd(&pipes[1])];
            unsafe { libc::poll(polled.as_mut_ptr(), 2, TURN.as_millis() as i32) };
            for (k, p) in polled.iter().enumerate() {
                let Some(open) = pipes[k].as_mut().filter(|_| p.revents != 0) else { continue };
                let n = match open.read(&mut part) {
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) | Ok(0) => {
                        pipes[k] = None;
                        continue;
                    }
                    Ok(n) => n,
                };
                match &mut heard {
                    // A damaged file can make it complain a lot: the last of that says why it ended.
                    _ if k == 1 => {
                        errors.extend_from_slice(&part[..n]);
                        let old = errors.len().saturating_sub(8000);
                        errors.drain(..old);
                    }
                    Some(heard) => {
                        if heard(&part[..n]) {
                            further = Instant::now();
                        }
                    }
                    None if out.len() + n > self.most => return Err(Trouble::say("The video can't be read")),
                    None => out.extend_from_slice(&part[..n]),
                }
            }
        }
        // It has closed both, so it is at its end.
        let well = child.wait().is_ok_and(|s| s.success());
        Ok(Said { well, out, errors: String::from_utf8_lossy(&errors).into() })
    }
}

trait Pipe: Read + AsRawFd {}
impl<T: Read + AsRawFd> Pipe for T {}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(script: &str, stop: &Stop, limit: Option<Duration>) -> Result<Said, Trouble> {
        let args = ["-c".to_owned(), script.to_owned()];
        Run { program: "/bin/sh", args: &args, input: None, folder: Path::new("/"), stop, limit, most: 1000 }.go(None, &mut || Ok(()))
    }

    fn alive(pid: i32) -> bool {
        // One that nobody has waited for is dead, too.
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "))
    }

    #[test]
    fn it_says_how_it_ended_and_is_last_in_line() {
        let r = run("echo out; echo bad >&2; exit 3", &Stop::default(), None).unwrap();
        assert_eq!((r.well, r.out.as_slice(), r.errors.as_str()), (false, &b"out\n"[..], "bad\n"));
        let r = run("sleep 0.1; nice", &Stop::default(), None).unwrap();
        assert_eq!((r.well, r.out.as_slice()), (true, &b"19\n"[..]));
        let none: Vec<String> = Vec::new();
        let missing = Run { program: "underworld-no-such-program", args: &none, input: None, folder: Path::new("/"), stop: &Stop::default(), limit: None, most: 1 }.go(None, &mut || Ok(()));
        assert_eq!(missing.err(), Some(Trouble::say("ffmpeg isn't installed")));
    }

    #[test]
    fn stopped_it_leaves_no_process() {
        let stop = Stop::default();
        let dir = std::env::temp_dir().join(format!("underworld-convert-stop-{}", std::process::id()));
        let pid = |n: &str| std::fs::read_to_string(dir.with_extension(n)).ok().and_then(|s| s.trim().parse::<i32>().ok());
        let script = format!("echo $$ > {0}.a; sleep 60 & echo $! > {0}.b; wait", dir.display());
        let worker = {
            let stop = stop.clone();
            std::thread::spawn(move || run(&script, &stop, None).err())
        };
        let end = Instant::now() + Duration::from_secs(5);
        while pid("b").is_none() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        let both = [pid("a").unwrap(), pid("b").unwrap()];
        assert!(both.iter().all(|p| alive(*p)));
        stop.now();
        assert_eq!(worker.join().unwrap(), Some(Trouble::Stopped));
        std::thread::sleep(Duration::from_millis(50));
        assert!(!both.iter().any(|p| alive(*p)));
        assert_eq!(run("sleep 9", &Stop::default(), Some(Duration::from_millis(80))).err(), Some(Trouble::say("It got stuck")));
        ["a", "b"].iter().for_each(|n| drop(std::fs::remove_file(dir.with_extension(n))));
    }
}
