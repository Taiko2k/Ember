//! Decodes with the installed ffmpeg what we can't: Opus, WMA, HE-AAC and whatever else is in the
//! containers below. It is a program of its own, so a damaged file can only end that.
//!
//! It gets the open file as its standard input and is told to read `/proc/self/fd/0`: the name of
//! the file never shows up in the process list, isn't mistaken for an address or an option, and
//! no shell is involved. It may open files only (no network), and only containers of sound, no
//! playlists, which could lead to other files. A seek starts it anew.

use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::ring::{Frame, RATE};
use super::source::{Got, Length, Ticket, Trouble};

pub const CONTAINERS: &str = "aac,aiff,asf,avi,flac,matroska,mov,mp3,mpeg,mpegts,mpegvideo,ogg,w64,wav";
pub const INPUT: &str = "file:/proc/self/fd/0";
/// It hangs, if nothing comes for this long.
pub const WAIT: Duration = Duration::from_secs(10);
/// The caller wants to look at other things meanwhile.
pub const TURN: Duration = Duration::from_millis(20);

pub struct Ffmpeg {
    file: File,
    channels: u32,
    pub length: Option<Length>,
    running: Option<Running>,
    /// The rest of a frame.
    rest: Vec<u8>,
    ticket: Ticket,
    /// The sound of a film.
    film: bool,
}

/// Ends with this.
pub struct Running {
    pub child: Child,
    pub heard: Instant,
    any: bool,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// It learns nothing of the user's environment, and its messages are not translated.
pub fn command(program: &str) -> Command {
    let mut c = Command::new(program);
    c.env_clear().envs(std::env::var_os("PATH").map(|p| ("PATH", p))).env("LC_ALL", "C");
    c
}

pub fn start(program: &str, file: &File, arguments: &[&str]) -> Result<Running, Trouble> {
    let child = command(program)
        .args(arguments)
        .stdin(file.try_clone()?)
        .stdout(Stdio::piped())
        .stderr(if program == "ffprobe" { Stdio::piped() } else { Stdio::null() })
        .spawn()
        .map_err(|e| if e.kind() == ErrorKind::NotFound { Trouble::NoFfmpeg } else { Trouble::Disk })?;
    // The frames in VR come first. Its threads take this over.
    unsafe { libc::setpriority(libc::PRIO_PROCESS, child.id(), 5) };
    Ok(Running { child, heard: Instant::now(), any: false })
}

/// Something can be read, or the other side is closed.
pub fn ready(pipe: &impl AsRawFd, wait: Duration) -> bool {
    let mut p = libc::pollfd { fd: pipe.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    unsafe { libc::poll(&mut p, 1, wait.as_millis() as i32) > 0 }
}

/// All it says on both of its pipes, up to a limit.
pub fn listen(child: &mut Child, void: &dyn Fn() -> bool) -> Result<[String; 2], Trouble> {
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else { return Err(Trouble::Disk) };
    let mut pipes: [Option<Box<dyn Pipe>>; 2] = [Some(Box::new(out)), Some(Box::new(err))];
    let (start, mut said, mut part) = (Instant::now(), [Vec::new(), Vec::new()], [0; 4096]);
    while pipes.iter().any(Option::is_some) {
        if void() {
            return Err(Trouble::Cancelled);
        }
        if start.elapsed() > WAIT {
            return Err(Trouble::Damaged);
        }
        let fd = |p: &Option<Box<dyn Pipe>>| libc::pollfd { fd: p.as_ref().map_or(-1, |p| p.as_raw_fd()), events: libc::POLLIN, revents: 0 };
        let mut polled = [fd(&pipes[0]), fd(&pipes[1])];
        unsafe { libc::poll(polled.as_mut_ptr(), 2, TURN.as_millis() as i32) };
        for ((pipe, said), polled) in pipes.iter_mut().zip(&mut said).zip(polled) {
            let Some(open) = pipe.as_mut().filter(|_| polled.revents != 0) else { continue };
            match open.read(&mut part)? {
                0 => *pipe = None,
                // A damaged file can make it complain a lot.
                n if said.len() < 60_000 => said.extend_from_slice(&part[..n]),
                _ => {}
            }
        }
    }
    Ok(said.map(|s| String::from_utf8_lossy(&s).into()))
}

trait Pipe: Read + AsRawFd {}
impl<T: Read + AsRawFd> Pipe for T {}

impl Ffmpeg {
    pub fn open(file: File, ticket: &Ticket) -> Result<Self, Trouble> {
        Self::look(file, ticket, false)
    }

    pub fn open_film(file: File, ticket: &Ticket) -> Result<Self, Trouble> {
        Self::look(file, ticket, true)
    }

    fn look(file: File, ticket: &Ticket, film: bool) -> Result<Self, Trouble> {
        let show = "stream=channels:format=duration";
        #[rustfmt::skip]
        let mut probe = start("ffprobe", &file, &[
            "-v", "warning", "-protocol_whitelist", "file", "-format_whitelist", CONTAINERS, "-select_streams", "a:0",
            "-show_entries", show, "-of", "default=noprint_wrappers=1", "-i", INPUT,
        ])?;
        let [said, complaints] = listen(&mut probe.child, &|| ticket.void())?;
        let estimated = complaints.contains("Estimating duration");
        let value = |name: &str| said.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix('='));
        // No sound in it, or not a container that we allow.
        let channels = value("channels").and_then(|c| c.parse().ok()).filter(|c| *c > 0).ok_or(Trouble::Unknown)?;
        let seconds = value("duration").and_then(|d| d.parse().ok()).filter(|d: &f64| d.is_finite() && *d > 0.0);
        let length = seconds.map(|seconds| Length { seconds, estimated });
        let mut s = Self { file, channels, length, running: None, rest: Vec::new(), ticket: ticket.clone(), film };
        s.seek(0.0)?;
        Ok(s)
    }

    pub fn seek(&mut self, seconds: f64) -> Result<(), Trouble> {
        self.running = None;
        self.rest.clear();
        if self.length.is_some_and(|l| !l.estimated && seconds >= l.seconds) {
            return Err(Trouble::PastEnd);
        }
        let (from, rate) = (format!("{seconds:.6}"), RATE.to_string());
        // It would turn one channel down for two speakers; more it mixes well, if kept from
        // getting too loud.
        let mixing = if self.channels > 2 { "aresample=ochl=stereo:rematrix_maxval=1" } else { "anull" };
        // It may begin later than the picture, or have gaps.
        let mixing = if self.film { format!("{mixing},aresample=async=1:first_pts=0") } else { mixing.into() };
        let channels = self.channels.min(2).to_string();
        #[rustfmt::skip]
        let running = start("ffmpeg", &self.file, &[
            "-nostdin", "-v", "quiet", "-max_alloc", "268435456", "-threads", "1",
            "-protocol_whitelist", "file", "-format_whitelist", CONTAINERS, "-ss", &from, "-i", INPUT,
            "-map", "0:a:0", "-af", &mixing, "-ac", &channels, "-ar", &rate, "-f", "f32le", "pipe:1",
        ])?;
        self.running = Some(running);
        Ok(())
    }

    pub fn read(&mut self, out: &mut Vec<Frame>) -> Result<Got, Trouble> {
        if self.ticket.void() {
            return Err(Trouble::Cancelled);
        }
        let Some(r) = &mut self.running else { return Ok(Got::End) };
        let Some(pipe) = &mut r.child.stdout else { return Err(Trouble::Disk) };
        if !ready(pipe, TURN) {
            return if r.heard.elapsed() > WAIT { Err(Trouble::Damaged) } else { Ok(Got::Nothing) };
        }
        let mut part = [0; 32 << 10];
        let n = match pipe.read(&mut part) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Ok(Got::Nothing),
            n => n?,
        };
        if n == 0 {
            let any = r.any;
            self.running = None;
            // Not one sound: a file that only looked like one.
            return if any { Ok(Got::End) } else { Err(Trouble::Damaged) };
        }
        (r.any, r.heard) = (true, Instant::now());
        self.rest.extend_from_slice(&part[..n]);
        let number = |b: &[u8]| b.try_into().ok().map(f32::from_le_bytes).filter(|s| s.is_finite()).unwrap_or(0.0);
        let size = 4 * self.channels.min(2) as usize;
        let frames = self.rest.chunks_exact(size);
        out.extend(frames.map(|f| [number(&f[..4]), number(&f[size - 4..])]));
        self.rest.drain(..self.rest.len() / size * size);
        Ok(Got::Sound(RATE))
    }

    /// Nobody asked it for more meanwhile.
    pub fn waited(&mut self) {
        if let Some(r) = &mut self.running {
            r.heard = Instant::now();
        }
    }
}
