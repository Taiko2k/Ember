//! Plays an audio file: [`Player`]. One at a time, on the output chosen in Underworld's settings.
//!
//! Nothing here makes the caller wait. It says what it wants and asks once per frame how things
//! are ([`Player::now`]). A thread opens and decodes the file ([`source`]) at 48 kHz stereo
//! ([`resample`]) into a store of two seconds ([`ring`]), and PipeWire takes it from there
//! ([`output`]). The threads start with the first file; without one they sleep.
//!
//! The formats: Symphonia (pure Rust) plays MP3, FLAC, Ogg Vorbis, WAV, AIFF, AAC and ALAC; Opus,
//! WMA and HE-AAC need the installed ffmpeg. MIDI files hold no sound and are refused.

pub mod ffmpeg;
mod output;
mod resample;
mod ring;
pub mod source;

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;

use resample::Resampler;
use ring::{Frame, RATE, Ring};
pub use source::Length;
use source::{Got, Source, Ticket, Trouble};

const NO_OUTPUT: &str = "There is no sound output";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// No file.
    Empty,
    /// It is being looked at. Play and seek already count.
    Opening,
    Paused,
    Playing,
    /// Play starts it again from the beginning.
    Finished,
    /// With the reason, for the user.
    Failed(&'static str),
}

/// How things are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Now {
    pub phase: Phase,
    /// Seconds from the start. Right after a seek: where it goes.
    pub position: f64,
    /// None while it is unknown. What was estimated becomes exact at the end of the file.
    pub length: Option<Length>,
}

trait Output: Send + Sync {
    /// There will be something to play.
    fn wake(&self);
    fn dead(&self) -> bool;
}

type Start = Box<dyn Fn(Arc<Ring>) -> Arc<dyn Output> + Send>;

enum Order {
    /// With `true`, the sound of a film.
    Open(u64, PathBuf, bool),
    Close,
    /// The how many-th, and to where.
    Seek(u64, f64),
    /// Playing or not has changed.
    Go,
}

/// What the thread tells of the file.
#[derive(Default)]
struct Status {
    file: u64,
    seeks: u64,
    length: Option<Length>,
    trouble: Option<Trouble>,
    finished: bool,
    /// The place in the file of a frame of the ring.
    base: (f64, u64),
}

fn lock(s: &Mutex<Status>) -> MutexGuard<'_, Status> {
    s.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Engine {
    ring: Arc<Ring>,
    status: Arc<Mutex<Status>>,
    orders: mpsc::Sender<Order>,
    output: Arc<dyn Output>,
}

impl Engine {
    fn start(output: &Start, level: f32) -> Self {
        let (ring, status) = (Ring::new(level), Arc::<Mutex<Status>>::default());
        let (orders, rx) = mpsc::channel();
        let output = output(ring.clone());
        let worker = Worker { ring: ring.clone(), status: status.clone(), _output: output.clone(), track: None };
        // Without it, orders go nowhere, and the output is found dead.
        let _ = std::thread::Builder::new().name("player".into()).spawn(move || worker.run(rx));
        Self { ring, status, orders, output }
    }
}

/// Plays one file at a time. Dropping it stops the sound.
pub struct Player {
    start: Start,
    engine: Option<Engine>,
    /// The file that is wanted; 0: none.
    file: u64,
    files: u64,
    seeks: u64,
    /// Not done yet.
    seek: Option<f64>,
    level: f32,
}

impl Default for Player {
    fn default() -> Self {
        Self::new()
    }
}

impl Player {
    /// Costs nothing until the first file.
    pub fn new() -> Self {
        Self::with(Box::new(output::start))
    }

    fn with(start: Start) -> Self {
        Self { start, engine: None, file: 0, files: 0, seeks: 0, seek: None, level: 1.0 }
    }

    /// So loud, 0 to 1. Before the first file: from its start. Later it takes 0.2 s from one end to
    /// the other.
    pub fn fade_to(&mut self, level: f32) {
        self.level = level;
        if let Some(e) = &self.engine {
            e.ring.fade_to(level);
        }
    }

    #[cfg(test)]
    pub fn level(&self) -> f32 {
        self.level
    }

    /// Puts this file in, at its start and paused. Another one stops.
    pub fn open(&mut self, path: &Path) {
        self.put_in(path, false);
    }

    /// The sound of a film, on the film's own time: silence stands for what is missing of it.
    pub fn open_film(&mut self, path: &Path) {
        self.put_in(path, true);
    }

    fn put_in(&mut self, path: &Path, film: bool) {
        // PipeWire may be back by now.
        let e = match self.engine.take().filter(|e| !e.output.dead()) {
            Some(e) => self.engine.insert(e),
            None => self.engine.insert(Engine::start(&self.start, self.level)),
        };
        self.files += 1;
        (self.file, self.seek) = (self.files, None);
        e.ring.playing.store(false, SeqCst);
        e.ring.wanted.store(self.file, SeqCst);
        let _ = e.orders.send(Order::Open(self.file, path.into(), film));
    }

    pub fn play(&mut self) {
        let again = self.now().phase == Phase::Finished;
        if again {
            self.seek(0.0);
        }
        self.set_playing(true);
    }

    pub fn pause(&mut self) {
        self.set_playing(false);
    }

    fn set_playing(&mut self, on: bool) {
        if let Some(e) = self.engine.as_ref().filter(|_| self.file != 0) {
            e.ring.playing.store(on, SeqCst);
            if on {
                e.output.wake();
            }
            let _ = e.orders.send(Order::Go);
        }
    }

    /// Goes to this second; it plays on, or stays paused. While dragging, call it as often as you
    /// like: only the last one counts.
    pub fn seek(&mut self, seconds: f64) {
        if let Some(e) = self.engine.as_ref().filter(|_| self.file != 0) {
            let to = if seconds.is_finite() { seconds.max(0.0) } else { 0.0 };
            self.seeks += 1;
            self.seek = Some(to);
            let _ = e.orders.send(Order::Seek(self.seeks, to));
        }
    }

    /// Takes the file out.
    pub fn stop(&mut self) {
        (self.file, self.seek) = (0, None);
        if let Some(e) = &self.engine {
            e.ring.playing.store(false, SeqCst);
            e.ring.wanted.store(0, SeqCst);
            let _ = e.orders.send(Order::Close);
        }
    }

    /// The position of [`Self::now`] is so far ahead of what can be heard, just after each time that
    /// PipeWire took some, s.
    pub fn delay(&self) -> f64 {
        self.engine.as_ref().map_or(0.0, |e| e.ring.delay.load(SeqCst) as f64 / RATE as f64)
    }

    /// For each frame.
    pub fn now(&mut self) -> Now {
        let empty = Now { phase: Phase::Empty, position: 0.0, length: None };
        let Some(e) = self.engine.as_ref().filter(|_| self.file != 0) else { return empty };
        let s = lock(&e.status);
        let playing = e.ring.playing.load(SeqCst);
        if s.file != self.file {
            let phase = if e.output.dead() { Phase::Failed(NO_OUTPUT) } else { Phase::Opening };
            return Now { phase, position: self.seek.unwrap_or(0.0), length: None };
        }
        if s.seeks == self.seeks {
            self.seek = None;
        }
        let played = s.base.0 + e.ring.read().saturating_sub(s.base.1) as f64 / RATE as f64;
        let mut position = self.seek.unwrap_or(played);
        if let Some(l) = s.length.filter(|l| !l.estimated) {
            position = position.min(l.seconds);
        }
        let phase = match s.trouble {
            Some(t) => Phase::Failed(t.why()),
            None if e.output.dead() => Phase::Failed(NO_OUTPUT),
            None if s.finished && self.seek.is_none() => Phase::Finished,
            None if playing => Phase::Playing,
            None => Phase::Paused,
        };
        Now { phase, position, length: s.length }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Track {
    path: PathBuf,
    ticket: Ticket,
    source: Source,
    resampler: Resampler,
    /// From the source, and for the ring.
    raw: Vec<Frame>,
    ready: Vec<Frame>,
    given: usize,
    /// The source has no more.
    over: bool,
    /// Frames for the ring since `from`, which is in seconds.
    count: u64,
    from: f64,
}

/// The thread that decodes.
struct Worker {
    ring: Arc<Ring>,
    status: Arc<Mutex<Status>>,
    /// Kept until the last sound has faded.
    _output: Arc<dyn Output>,
    track: Option<Track>,
}

impl Worker {
    fn run(mut self, orders: mpsc::Receiver<Order>) {
        loop {
            let first = if self.hungry() {
                match orders.try_recv() {
                    Ok(o) => Some(o),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(_) => break,
                }
            } else if self.track.is_some() && self.ring.playing.load(SeqCst) {
                match orders.recv_timeout(Duration::from_millis(20)) {
                    Ok(o) => Some(o),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(_) => break,
                }
            } else {
                // Nothing changes by itself.
                let Ok(o) = orders.recv() else { break };
                Some(o)
            };
            // Only the last file counts, and the last seek in it.
            let (mut file, mut seek) = (None, None);
            for o in first.into_iter().chain(orders.try_iter()) {
                match o {
                    Order::Open(..) | Order::Close => (file, seek) = (Some(o), None),
                    Order::Seek(n, to) => seek = Some((n, to)),
                    Order::Go => {}
                }
            }
            match file {
                Some(Order::Open(n, path, film)) => self.open(n, path, film),
                Some(_) => self.close(),
                None => {}
            }
            if let Some((n, to)) = seek {
                self.seek(n, to);
            }
            if self.hungry() {
                self.decode();
            }
            self.look_for_the_end();
        }
        self.close();
    }

    fn hungry(&self) -> bool {
        // Not for every few frames.
        self.track.as_ref().is_some_and(|t| (!t.over || t.given < t.ready.len()) && self.ring.free() >= 4096)
    }

    fn close(&mut self) {
        if self.track.is_some() {
            self.ring.hush();
            self.ring.clear();
            self.track = None;
        }
    }

    fn open(&mut self, n: u64, path: PathBuf, film: bool) {
        self.close();
        let ticket = Ticket { ring: self.ring.clone(), mine: n };
        if ticket.void() {
            return;
        }
        let opened = if film { Source::open_film(&path, &ticket) } else { Source::open(&path, &ticket) };
        let mut status = Status { file: n, seeks: lock(&self.status).seeks, base: (0.0, self.ring.read()), ..Status::default() };
        match opened {
            Err(Trouble::Cancelled) => return,
            Err(t) => status.trouble = Some(t),
            Ok(source) => {
                status.length = source.length();
                let resampler = Resampler::new(RATE);
                self.track = Some(Track { path, ticket, source, resampler, raw: Vec::new(), ready: Vec::new(), given: 0, over: false, count: 0, from: 0.0 });
            }
        }
        *lock(&self.status) = status;
        self.ring.loaded.store(n, SeqCst);
        self.ring.speak();
    }

    fn seek(&mut self, n: u64, to: f64) {
        let Some(t) = &mut self.track else {
            lock(&self.status).seeks = n;
            return;
        };
        self.ring.hush();
        self.ring.clear();
        t.resampler.clear();
        t.ready.clear();
        (t.given, t.over, t.count, t.from) = (0, false, 0, to);
        let mut result = t.source.seek(to);
        // A table that doesn't fit the file, or another part of it that ends earlier.
        let early = lock(&self.status).length.is_some_and(|l| !l.estimated && to < l.seconds);
        let again = matches!(result, Err(Trouble::Damaged | Trouble::Unknown)) || (early && result == Err(Trouble::PastEnd));
        if again && let Ok(other) = t.source.elsewhere(&t.path, &t.ticket) {
            t.source = other;
            result = t.source.seek(to);
        }
        let mut s = lock(&self.status);
        (s.seeks, s.finished, s.trouble) = (n, false, None);
        s.base = (to, self.ring.read());
        match result {
            Ok(()) => {}
            Err(Trouble::PastEnd) => {
                t.over = true;
                self.ring.end();
                // Beyond an estimate, nobody knows.
                s.base.0 = s.length.map_or(to, |l| to.min(l.seconds));
            }
            Err(e) => {
                drop(s);
                return self.fail(e);
            }
        }
        drop(s);
        self.ring.speak();
    }

    fn fail(&mut self, why: Trouble) {
        lock(&self.status).trouble = Some(why);
        self.ring.playing.store(false, SeqCst);
        self.close();
    }

    fn decode(&mut self) {
        let Some(t) = &mut self.track else { return };
        if t.given == t.ready.len() && !t.over {
            t.ready.clear();
            t.raw.clear();
            t.given = 0;
            let mut got = t.source.read(&mut t.raw);
            // Not one sound: a file that is cut off, perhaps, which ffmpeg is better at.
            if t.count == 0
                && matches!(got, Ok(Got::End) | Err(Trouble::Damaged | Trouble::Unknown))
                && let Ok(mut other) = t.source.elsewhere(&t.path, &t.ticket)
            {
                got = if t.from > 0.0 { other.seek(t.from).map(|()| Got::Nothing) } else { Ok(Got::Nothing) };
                t.source = other;
            }
            match got {
                Ok(Got::Sound(rate)) => {
                    if rate != t.resampler.from() {
                        t.resampler.finish(&mut t.ready);
                        t.resampler = Resampler::new(rate);
                    }
                    t.resampler.run(&t.raw, &mut t.ready);
                }
                Ok(Got::Nothing) => {}
                Err(Trouble::Cancelled) => return,
                Ok(Got::End) if t.count == 0 && t.from == 0.0 => return self.fail(Trouble::Empty),
                Err(e) if (t.count == 0 && t.from == 0.0) || e == Trouble::Disk => return self.fail(e),
                // Damaged from here on: that is its end.
                Ok(Got::End) | Err(_) => {
                    t.resampler.finish(&mut t.ready);
                    t.over = true;
                }
            }
            for f in t.ready.iter_mut() {
                *f = f.map(|s| s.clamp(-1.0, 1.0));
            }
            t.count += t.ready.len() as u64;
            if t.over {
                let seconds = t.from + t.count as f64 / RATE as f64;
                let mut s = lock(&self.status);
                // Now it is known.
                if t.count > 0 && s.length.is_none_or(|l| l.estimated || (l.seconds - seconds).abs() > 1.0) {
                    s.length = Some(Length { seconds, estimated: false });
                }
            }
        }
        t.given += self.ring.push(&t.ready[t.given..]);
        if self.ring.free() < 4096 {
            t.source.waited();
        }
        if t.over && t.given == t.ready.len() {
            self.ring.end();
        }
    }

    fn look_for_the_end(&mut self) {
        if self.track.as_ref().is_some_and(|t| t.over && t.given == t.ready.len())
            && self.ring.done()
            && self.ring.playing.load(SeqCst)
        {
            let mut s = lock(&self.status);
            if !s.finished {
                s.finished = true;
                self.ring.playing.store(false, SeqCst);
            }
        }
    }
}

/// Plays into nothing, as fast as a sound card would.
#[cfg(test)]
pub fn timed() -> Player {
    struct Nowhere(Arc<std::sync::atomic::AtomicBool>);
    impl Output for Nowhere {
        fn wake(&self) {}
        fn dead(&self) -> bool {
            false
        }
    }
    impl Drop for Nowhere {
        fn drop(&mut self) {
            self.0.store(true, SeqCst);
        }
    }
    Player::with(Box::new(|ring| {
        let over = Arc::<std::sync::atomic::AtomicBool>::default();
        let ends = over.clone();
        ring.asleep.store(false, SeqCst);
        std::thread::spawn(move || {
            let (mut feed, start, mut done) = (ring::Feed::new(ring), std::time::Instant::now(), 0);
            while !ends.load(SeqCst) {
                while done < (start.elapsed().as_secs_f64() * RATE as f64) as u64 {
                    feed.late(1024);
                    feed.fill(&mut [[0.0; 2]; 1024]);
                    done += 1024;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        Arc::new(Nowhere(over))
    }))
}

#[cfg(test)]
mod tests;
