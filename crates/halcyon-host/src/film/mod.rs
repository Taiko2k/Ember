//! The picture of a video file, frame by frame: [`Film`].
//!
//! A thread looks at the file with the installed ffprobe and has ffmpeg decode it, in the same safe
//! way as the sound ([`crate::sound::player::ffmpeg`]): the open file as standard input, no
//! network, no playlists, few containers. Both are programs of their own and end with the film.
//! ffmpeg turns the picture upright, gives its pixels the same width and height, makes it as small
//! as it is shown and evens out the frame rate. So the n-th frame belongs to second n / rate.
//!
//! The frames are read straight into a few places in memory that the graphics card can copy from
//! ([`Store`]). The frame loop only says what time it is ([`Film::pick`]) and never waits. While
//! all places are full ffmpeg waits, so a paused film costs nothing but memory.

mod clock;
mod cover;
mod hover;
mod known;
mod soft;

use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

pub use clock::{Clock, Scrub};
pub use cover::cover;
pub use hover::Hover;
use known::Known;
use soft::Soft;

use crate::sound::player::ffmpeg::{self, CONTAINERS, INPUT, Running, TURN, WAIT};
use crate::sound::player::source::{self, Trouble};

/// Frames in memory: one that is shown, one that is read, and some in advance.
pub const PLACES: usize = 8;
/// With so many in advance it can begin.
const ENOUGH: usize = 4;
/// Later than this, sound and picture are held until the decoder has caught up, s.
const LATE: f64 = 0.2;
/// A frame may come this much too early, s: less than one of the headset's.
const NEARLY: f64 = 0.008;
/// A film starts over no more often than this, s: it may be a single frame.
pub const ROUND: f64 = 1.0;
/// Longest side, px: half a metre wide and as far away, more can't be seen.
pub const LARGEST: u32 = 1280;
/// A file that claims more than this is damaged.
const SIDE: u32 = 16_384;
/// More frames per second aren't worth it.
const RATE: f64 = 60.0;
/// The decoder leaves the other cores to VR.
const THREADS: &str = "4";

/// Where frames are written to. Freed with the last reference.
pub trait Store: Send + Sync {
    /// The start of this place. Only one thread writes to one that isn't shown.
    fn place(&self, i: usize) -> *mut u8;
    /// For the graphics card, with the distance between two places.
    fn buffer(&self) -> (ash::vk::Buffer, u64) {
        Default::default()
    }
}

/// Makes a store of [`PLACES`] places of this many bytes. On the film's own thread.
pub type Stores = Arc<dyn Fn(usize) -> Option<Arc<dyn Store>> + Send + Sync>;

/// What the file is.
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    /// Of the frames, px; None if there is no moving picture in it.
    pub size: Option<(u32, u32)>,
    /// Frames per second, as a fraction.
    rate: (u64, u64),
    pub seconds: Option<f64>,
    pub sound: bool,
    /// It doesn't say in which way its colours are meant.
    colors_unknown: bool,
}

impl Facts {
    fn step(&self) -> f64 {
        self.rate.1 as f64 / self.rate.0 as f64
    }
}

/// A frame to show.
#[derive(Clone)]
pub struct Shown {
    pub store: Arc<dyn Store>,
    pub place: usize,
    pub size: (u32, u32),
    /// Another one has another number.
    pub serial: u64,
}

#[derive(Default)]
struct State {
    /// The user has put it away.
    closed: bool,
    /// The how many-th start, and from where. The thread is at `begun`.
    from: (u64, f64),
    begun: u64,
    facts: Option<Facts>,
    trouble: Option<Trouble>,
    store: Option<Arc<dyn Store>>,
    free: Vec<usize>,
    /// Decoded, with their time.
    ready: VecDeque<(f64, usize)>,
    /// Frames since the start.
    count: u64,
    ended: bool,
    shown: Option<usize>,
    serial: u64,
    dropped: u64,
    /// The program that runs now, for the tests.
    pid: Option<u32>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    news: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Dropping it ends the program that decodes.
pub struct Film {
    shared: Arc<Shared>,
}

impl Film {
    /// From its start. `largest`: of its longer side, px.
    pub fn open(path: &Path, stores: Stores, largest: u32) -> Self {
        Self::open_soft(path, stores, largest, Soft::default(), None)
    }

    /// `known`: what the file is, if it has been looked at before.
    fn open_soft(path: &Path, stores: Stores, largest: u32, soft: Soft, known: Option<Known>) -> Self {
        let shared = Arc::<Shared>::default();
        let (s, path) = (shared.clone(), path.to_path_buf());
        let spawned = std::thread::Builder::new().name("film".into()).spawn(move || {
            if let Err(e) = run(&s, path, &stores, largest, soft, known) {
                let mut state = s.lock();
                (state.trouble, state.ended) = (Some(e), true);
            }
            let mut state = s.lock();
            state.store = None;
        });
        if spawned.is_err() {
            shared.lock().trouble = Some(Trouble::Disk);
        }
        Self { shared }
    }

    /// Once they are known.
    pub fn facts(&self) -> Option<Facts> {
        self.shared.lock().facts.clone()
    }

    pub fn trouble(&self) -> Option<Trouble> {
        self.shared.lock().trouble
    }

    /// The last frame stays until there is one from this second. Each call starts ffmpeg anew.
    pub fn seek(&mut self, seconds: f64) {
        let mut s = self.shared.lock();
        s.from = (s.from.0 + 1, seconds);
        let s = &mut *s;
        s.free.extend(s.ready.drain(..).map(|r| r.1));
        (s.ended, s.count) = (false, 0);
        self.shared.news.notify_one();
    }

    /// The first frame since the last seek is there, or none will come.
    pub fn settled(&self) -> bool {
        let s = self.shared.lock();
        s.trouble.is_some() || s.begun == s.from.0 && (s.count > 0 || s.ended)
    }

    /// Enough is decoded to go on.
    pub fn gathered(&self) -> bool {
        let s = self.shared.lock();
        s.trouble.is_some() || s.begun == s.from.0 && (s.ready.len() >= ENOUGH || s.ended)
    }

    /// The decoder is too slow for this time.
    pub fn late(&self, now: f64) -> bool {
        let s = self.shared.lock();
        let next = s.from.1 + s.count as f64 * s.facts.as_ref().map_or(0.0, Facts::step);
        s.trouble.is_none() && !s.ended && s.ready.is_empty() && now - next > LATE
    }

    /// The last frame is on show.
    pub fn over(&self) -> bool {
        let s = self.shared.lock();
        s.trouble.is_some() || s.begun == s.from.0 && s.ended && s.ready.is_empty()
    }

    /// Takes the frame for this time: those that are too late are dropped, and without a new one
    /// the last one stays.
    pub fn pick(&mut self, now: f64) {
        let mut s = self.shared.lock();
        let s = &mut *s;
        let Some(half) = s.facts.as_ref().map(|f| (f.step() * 0.5).min(NEARLY)) else { return };
        let mut any = false;
        while s.ready.front().is_some_and(|r| r.0 <= now + half) {
            let place = s.ready.pop_front().unwrap().1;
            s.dropped += u64::from(any);
            s.free.extend(s.shown.replace(place));
            any = true;
        }
        if any {
            s.serial += 1;
            self.shared.news.notify_one();
        }
    }

    pub fn shown(&self) -> Option<Shown> {
        let s = self.shared.lock();
        Some(Shown { store: s.store.clone()?, place: s.shown?, size: s.facts.as_ref()?.size?, serial: s.serial })
    }

    /// Frames that were never shown.
    #[cfg(test)]
    pub fn dropped(&self) -> u64 {
        self.shared.lock().dropped
    }

    #[cfg(test)]
    fn pid(&self) -> Option<u32> {
        self.shared.lock().pid
    }
}

impl Drop for Film {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.news.notify_one();
    }
}

fn run(shared: &Shared, path: PathBuf, stores: &Stores, largest: u32, soft: Soft, known: Option<Known>) -> Result<(), Trouble> {
    let file = source::open(&path)?;
    let mut facts = match known.and_then(|k| k.of(&file)) {
        Some(facts) => facts,
        None => look(&file, &|| shared.lock().closed)?,
    };
    facts.size = facts.size.map(|s| fit(s, largest));
    let size = facts.size;
    let bytes = size.map(|(w, h)| w as usize * h as usize * 4);
    shared.lock().facts = Some(facts.clone());
    // Only sound.
    let Some(bytes) = bytes else {
        shared.lock().ended = true;
        return Ok(());
    };
    let store = stores(bytes).ok_or(Trouble::Disk)?;
    {
        let mut s = shared.lock();
        (s.store, s.free) = (Some(store.clone()), (0..PLACES).collect());
    }
    let mut running: Option<Running> = None;
    // None before the first start.
    let mut begun = None;
    // The place that is being filled, and how far.
    let mut part: Option<(usize, usize)> = None;
    loop {
        let from = {
            let mut s = shared.lock();
            loop {
                if s.closed {
                    return Ok(());
                }
                if begun != Some(s.from.0) {
                    break Some(s.from);
                }
                if running.is_some() && part.is_none() {
                    part = s.free.pop().map(|p| (p, 0));
                }
                if running.is_some() && part.is_some() {
                    break None;
                }
                s = shared.news.wait(s).unwrap_or_else(PoisonError::into_inner);
                // It was full: ffmpeg being silent then is not its fault.
                if let Some(r) = &mut running {
                    r.heard = Instant::now();
                }
            }
        };
        if let Some((n, seconds)) = from {
            // The old one ends first.
            drop(running.take());
            let new = decode(&file, &facts, seconds)?;
            let mut s = shared.lock();
            s.pid = Some(new.child.id());
            (running, begun, s.begun) = (Some(new), Some(n), n);
            s.free.extend(part.take().map(|p| p.0));
            continue;
        }
        let (Some(r), Some((place, filled))) = (&mut running, &mut part) else { continue };
        let Some(pipe) = &r.child.stdout else { return Err(Trouble::Disk) };
        let n = if !ffmpeg::ready(pipe, TURN) {
            if r.heard.elapsed() < WAIT {
                continue;
            }
            // It hangs.
            0
        } else {
            // The place belongs to this thread until it is `ready`.
            let n = unsafe { libc::read(pipe.as_raw_fd(), store.place(*place).add(*filled).cast(), bytes - *filled) };
            if n < 0 {
                match io::Error::last_os_error().kind() {
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock => continue,
                    _ => 0,
                }
            } else {
                n as usize
            }
        };
        if n == 0 {
            running = None;
            let mut s = shared.lock();
            s.pid = None;
            s.free.extend(part.take().map(|p| p.0));
            if begun == Some(s.from.0) {
                s.ended = true;
                // Not one frame from its start.
                if s.count == 0 && s.from.1 == 0.0 {
                    s.trouble = Some(Trouble::Damaged);
                }
            }
            continue;
        }
        r.heard = Instant::now();
        *filled += n;
        if *filled == bytes {
            let place = *place;
            part = None;
            let age = {
                let s = shared.lock();
                // Only the first round fades in.
                if s.from.0 == 0 { s.count as f64 * facts.step() } else { f64::INFINITY }
            };
            // Still this thread's own.
            soft.apply(unsafe { std::slice::from_raw_parts_mut(store.place(place), bytes) }, size.unwrap_or_default().0 as usize, age);
            let mut s = shared.lock();
            if begun == Some(s.from.0) {
                let time = s.from.1 + s.count as f64 * facts.step();
                s.ready.push_back((time, place));
                s.count += 1;
            } else {
                s.free.push(place);
            }
        }
    }
}

fn decode(file: &File, facts: &Facts, from: f64) -> Result<Running, Trouble> {
    let (w, h) = facts.size.ok_or(Trouble::Unknown)?;
    // Large pictures are meant in the newer way, if they don't say it.
    let colors = if facts.colors_unknown { ":in_color_matrix=bt709" } else { "" };
    let filter = format!("fps={}/{}:start_time=0,scale={w}:{h}:flags=bilinear{colors},format=rgb0", facts.rate.0, facts.rate.1);
    #[rustfmt::skip]
    let running = ffmpeg::start("ffmpeg", file, &[
        "-nostdin", "-v", "quiet", "-max_alloc", "268435456", "-threads", THREADS, "-filter_threads", "2",
        "-protocol_whitelist", "file", "-format_whitelist", CONTAINERS, "-ss", &format!("{from:.6}"), "-i", INPUT,
        "-map", "0:V:0", "-an", "-sn", "-dn", "-vf", &filter, "-f", "rawvideo", "pipe:1",
    ])?;
    if let Some(pipe) = &running.child.stdout {
        // Fewer turns for each frame. If not, then not.
        unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETPIPE_SZ, 1 << 20) };
    }
    Ok(running)
}

/// Asks ffprobe what the file is.
fn look(file: &File, void: &dyn Fn() -> bool) -> Result<Facts, Trouble> {
    let show = "stream=codec_type,codec_name,width,height,sample_aspect_ratio,r_frame_rate,avg_frame_rate,color_space:stream_disposition=attached_pic:stream_side_data=rotation:format=duration";
    #[rustfmt::skip]
    let mut probe = ffmpeg::start("ffprobe", file, &[
        "-v", "warning", "-protocol_whitelist", "file", "-format_whitelist", CONTAINERS,
        "-show_entries", show, "-of", "default", "-i", INPUT,
    ])?;
    let [said, complaints] = ffmpeg::listen(&mut probe.child, void)?;
    read(&said).ok_or(if complaints.contains("whitelist") { Trouble::Unknown } else { Trouble::Damaged })?
}

/// What ffprobe says. None: nothing at all.
fn read(said: &str) -> Option<Result<Facts, Trouble>> {
    let streams: Vec<&str> = said.split("[STREAM]").skip(1).map(|s| s.split("[/STREAM]").next().unwrap_or("")).collect();
    let value = |of: &str, name: &str| of.lines().find_map(|l| l.trim().strip_prefix(name)?.strip_prefix('=').map(str::to_owned));
    let is = |s: &&&str, kind: &str| value(s, "codec_type").as_deref() == Some(kind);
    let format = said.split("[FORMAT]").nth(1).unwrap_or("");
    let seconds = value(format, "duration").and_then(|d| d.parse().ok()).filter(|d: &f64| d.is_finite() && *d > 0.0);
    let sound = streams.iter().any(|s| is(&s, "audio"));
    let picture = streams.iter().find(|s| is(s, "video") && value(s, "DISPOSITION:attached_pic").as_deref() != Some("1"));
    let Some(p) = picture else {
        // Without either there is nothing to play.
        return if sound { Some(Ok(Facts { size: None, rate: (1, 1), seconds, sound, colors_unknown: false })) } else { (!streams.is_empty()).then_some(Err(Trouble::Unknown)) };
    };
    if value(p, "codec_name").is_none_or(|c| c == "unknown" || c == "none") {
        return Some(Err(Trouble::Unknown));
    }
    let side = |name| value(p, name).and_then(|v| v.parse::<u32>().ok()).filter(|v| (1..=SIDE).contains(v));
    let (Some(w), Some(h)) = (side("width"), side("height")) else { return Some(Err(Trouble::Damaged)) };
    let fraction = |name, by| {
        let v = value(p, name)?;
        let (a, b) = v.split_once(by)?;
        Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?)).filter(|f| f.0 > 0 && f.1 > 0)
    };
    let aspect = fraction("sample_aspect_ratio", ':').map_or(1.0, |(a, b)| a as f64 / b as f64);
    let turned = value(p, "rotation").and_then(|r| r.parse::<f64>().ok()).is_some_and(|r| (r / 90.0).round() as i64 % 2 != 0);
    let rate = steady(fraction("r_frame_rate", '/'), fraction("avg_frame_rate", '/'));
    let colors_unknown = h >= 720 && value(p, "color_space").is_none_or(|c| c == "unknown");
    Some(Ok(Facts { size: Some(shape(w, h, aspect, turned)), rate, seconds, sound, colors_unknown }))
}

/// Not larger than needed.
fn fit((w, h): (u32, u32), largest: u32) -> (u32, u32) {
    let scale = (f64::from(largest) / f64::from(w.max(h))).min(1.0);
    let even = |v: u32| ((f64::from(v) * scale / 2.0).round() as u32 * 2).clamp(2, largest);
    (even(w), even(h))
}

/// Upright, with square pixels.
fn shape(w: u32, h: u32, aspect: f64, turned: bool) -> (u32, u32) {
    let (mut w, mut h) = (f64::from(w), f64::from(h));
    // Wider pixels: a wider picture, and not a lower one.
    if aspect >= 1.0 { w *= aspect } else { h /= aspect }
    if turned {
        (w, h) = (h, w);
    }
    // A made-up aspect can't make it endless.
    (w.clamp(1.0, 1e6).round() as u32, h.clamp(1.0, 1e6).round() as u32)
}

/// The even rate that a film is shown with. `least`: that all its times fit into; `mean`: as it is.
fn steady(least: Option<(u64, u64)>, mean: Option<(u64, u64)>) -> (u64, u64) {
    let hz = |f: (u64, u64)| f.0 as f64 / f.1 as f64;
    match (least, mean) {
        (Some(l), Some(m)) if (hz(l) - hz(m)).abs() <= 0.01 * hz(l) && hz(l) >= 1.0 => {
            // Every second one, or every third, so that it stays even.
            let every = (hz(l) / (RATE + 0.5)).ceil().max(1.0) as u64;
            (l.0, l.1 * every)
        }
        // Its frames come at uneven times: with this many, each is shown close to its own.
        _ => (RATE as u64, 1),
    }
}

/// In ordinary memory.
#[cfg(test)]
pub fn in_memory() -> Stores {
    struct Heap(Vec<std::cell::UnsafeCell<u8>>, usize);
    unsafe impl Send for Heap {}
    unsafe impl Sync for Heap {}
    impl Store for Heap {
        fn place(&self, i: usize) -> *mut u8 {
            self.0[i * self.1].get()
        }
    }
    Arc::new(|bytes| Some(Arc::new(Heap((0..bytes * PLACES).map(|_| 0.into()).collect(), bytes)) as Arc<dyn Store>))
}

#[cfg(test)]
pub mod tests;
