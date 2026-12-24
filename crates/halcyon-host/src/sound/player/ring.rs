//! What lies between the thread that decodes and the one that plays: two seconds of sound, and
//! the fades. The playing side, [`Feed`], runs in PipeWire's realtime thread: it only reads and
//! writes numbers that are already there, never waits and never asks for memory.
//!
//! Nothing here starts or stops abruptly. The volume moves in steps of [`STEP`] per frame, and it
//! is never higher than what is left to play allows: so a pause, a seek, the end of the file and
//! a disk that is too slow all end in the same short fade.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::time::{Duration, Instant};

pub const RATE: u32 = super::super::synth::RATE;
/// Left and right.
pub type Frame = [f32; 2];

/// 2.7 s.
const CAPACITY: usize = 1 << 17;
/// From silence to full in 5 ms.
const STEP: f32 = 1.0 / 240.0;
/// The slow fade of [`Ring::level`]: from silence to full in 0.2 s.
const SLOW: f32 = 1.0 / 9600.0;
/// Out of silence it goes on only with this much in store (50 ms), or with the rest of the file.
const ENOUGH: u64 = 2400;

pub struct Ring {
    /// Two f32 each.
    frames: Box<[AtomicU64]>,
    /// Counted since the start of the thread; never go back.
    written: AtomicU64,
    read: AtomicU64,
    /// Nothing more will come.
    pub ended: AtomicBool,
    /// What the user wants.
    pub playing: AtomicBool,
    /// The file that is wanted, and the one whose sound this is. Unequal: silence.
    pub wanted: AtomicU64,
    pub loaded: AtomicU64,
    /// Odd: the decoder wants silence. The feed answers with the same number when it has faded.
    hush: AtomicU32,
    quiet: AtomicU32,
    /// Nobody is reading, so there is nothing to wait for.
    pub asleep: AtomicBool,
    /// Frames from the last one that was given out to the one that is heard at that moment.
    pub delay: AtomicU64,
    /// How loud it is to become, 0 to 1, as the bits of an f32.
    level: AtomicU32,
}

impl Ring {
    /// `level`: as loud as this from the start.
    pub fn new(level: f32) -> Arc<Self> {
        Arc::new(Self {
            frames: (0..CAPACITY).map(|_| AtomicU64::new(0)).collect(),
            written: AtomicU64::new(0),
            read: AtomicU64::new(0),
            ended: AtomicBool::new(false),
            playing: AtomicBool::new(false),
            wanted: AtomicU64::new(0),
            loaded: AtomicU64::new(0),
            hush: AtomicU32::new(0),
            quiet: AtomicU32::new(0),
            asleep: AtomicBool::new(true),
            delay: AtomicU64::new(0),
            level: AtomicU32::new(level.to_bits()),
        })
    }

    /// It becomes so loud, slowly. Upwards only while something plays, so that what begins fades in.
    pub fn fade_to(&self, level: f32) {
        self.level.store(level.to_bits(), SeqCst);
    }

    fn level(&self) -> f32 {
        f32::from_bits(self.level.load(SeqCst))
    }

    /// Frames played so far.
    pub fn read(&self) -> u64 {
        self.read.load(SeqCst)
    }

    pub fn free(&self) -> usize {
        CAPACITY - self.stored() as usize
    }

    pub fn stored(&self) -> u64 {
        self.written.load(SeqCst).saturating_sub(self.read())
    }

    /// Everything has been played.
    pub fn done(&self) -> bool {
        self.ended.load(SeqCst) && self.stored() == 0
    }

    // For the decoder.

    /// As many as fit; says how many.
    pub fn push(&self, frames: &[Frame]) -> usize {
        let at = self.written.load(SeqCst);
        let n = frames.len().min(self.free());
        for (i, [l, r]) in frames[..n].iter().enumerate() {
            let both = (l.to_bits() as u64) << 32 | r.to_bits() as u64;
            self.frames[(at as usize + i) % CAPACITY].store(both, std::sync::atomic::Ordering::Relaxed);
        }
        self.written.store(at + n as u64, SeqCst);
        n
    }

    pub fn end(&self) {
        self.ended.store(true, SeqCst);
    }

    /// Fades out and waits for that, some 20 ms; then nobody reads until [`Self::speak`].
    pub fn hush(&self) {
        let n = self.hush.load(SeqCst) | 1;
        self.hush.store(n, SeqCst);
        let start = Instant::now();
        while self.quiet.load(SeqCst) != n && !self.asleep.load(SeqCst) && start.elapsed() < Duration::from_millis(150) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Forgets what is stored. Only after [`Self::hush`].
    pub fn clear(&self) {
        self.read.store(self.written.load(SeqCst), SeqCst);
        self.ended.store(false, SeqCst);
    }

    pub fn speak(&self) {
        self.hush.store((self.hush.load(SeqCst) | 1).wrapping_add(1), SeqCst);
    }
}

/// The side that plays.
pub struct Feed {
    ring: Arc<Ring>,
    volume: f32,
    level: f32,
}

impl Feed {
    pub fn new(ring: Arc<Ring>) -> Self {
        let level = ring.level();
        Self { ring, volume: 0.0, level }
    }

    /// The last frame that is given out next is heard so many frames later.
    pub fn late(&self, frames: u64) {
        self.ring.delay.store(frames, SeqCst);
    }

    /// The next frames, or silence. Realtime.
    pub fn fill(&mut self, out: &mut [Frame]) {
        let r = &*self.ring;
        let hush = r.hush.load(SeqCst);
        let on = hush & 1 == 0 && r.playing.load(SeqCst) && r.wanted.load(SeqCst) == r.loaded.load(SeqCst);
        let read = r.read.load(SeqCst);
        // First this: more may come in between, but not after the end.
        let ended = r.ended.load(SeqCst);
        let stored = r.written.load(SeqCst).saturating_sub(read);
        let mut used = 0;
        let loud = r.level();
        if self.volume > 0.0 || (on && (ended || stored >= ENOUGH)) {
            for o in out.iter_mut() {
                let step = if on { STEP } else { -STEP };
                self.volume = (self.volume + step).clamp(0.0, 1.0).min((stored - used) as f32 * STEP);
                if self.volume <= 0.0 {
                    break;
                }
                let both = r.frames[(read + used) as usize % CAPACITY].load(std::sync::atomic::Ordering::Relaxed);
                self.level += (loud - self.level).clamp(-SLOW, SLOW);
                *o = [(both >> 32) as u32, both as u32].map(|b| f32::from_bits(b) * self.volume * self.level);
                used += 1;
            }
            // Fails if the decoder gave up waiting for us and has cleared it.
            let _ = r.read.compare_exchange(read, read + used, SeqCst, SeqCst);
        }
        out[used as usize..].fill([0.0; 2]);
        self.level = self.level.min((self.level - (out.len() as u64 - used) as f32 * SLOW).max(loud));
        if self.volume <= 0.0 && hush & 1 == 1 {
            r.quiet.store(hush, SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Never more than a fade's step between two frames of a constant sound.
    fn smooth(out: &[Frame]) {
        for w in out.windows(2) {
            assert!((w[1][0] - w[0][0]).abs() <= STEP * 1.01, "{w:?}");
        }
    }

    fn take(f: &mut Feed, n: usize) -> Vec<Frame> {
        let mut out = vec![[9.0; 2]; n];
        out.chunks_mut(256).for_each(|c| f.fill(c));
        out
    }

    #[test]
    fn everything_fades() {
        let ring = Ring::new(1.0);
        ring.asleep.store(false, SeqCst);
        let mut f = Feed::new(ring.clone());
        assert_eq!(ring.push(&vec![[1.0, -1.0]; CAPACITY + 5]), CAPACITY);
        assert_eq!(take(&mut f, 512), vec![[0.0; 2]; 512]);
        ring.playing.store(true, SeqCst);
        let mut all = take(&mut f, 1024);
        assert_eq!(all[1000], [1.0, -1.0]);
        // Pause and go on: nothing is lost but what faded.
        ring.playing.store(false, SeqCst);
        all.extend(take(&mut f, 1024));
        let at = ring.read();
        assert!(all[2047] == [0.0; 2] && (1024..1024 + 250).contains(&at));
        assert_eq!(take(&mut f, 512).len() as u64 + at, 512 + ring.read());
        ring.playing.store(true, SeqCst);
        all.extend(take(&mut f, 1024));
        // A slow disk: silence until there is enough again.
        while ring.stored() > 0 {
            all.extend(take(&mut f, 1000));
        }
        ring.push(&[[1.0, 1.0]; 100]);
        all.extend(take(&mut f, 1024));
        assert_eq!(ring.stored(), 100);
        ring.push(&[[1.0, 1.0]; 5000]);
        all.extend(take(&mut f, 1024));
        assert_eq!(*all.last().unwrap(), [1.0, 1.0]);
        // The end, however little is left.
        ring.end();
        all.extend(take(&mut f, 9000));
        assert!(ring.done());
        ring.push(&[[1.0, 1.0]; 3]);
        all.extend(take(&mut f, 256));
        assert!(ring.done());
        smooth(&all);
    }

    #[test]
    fn it_fades_in_slowly_from_where_the_sound_begins() {
        let ring = Ring::new(0.0);
        let mut f = Feed::new(ring.clone());
        ring.fade_to(1.0);
        ring.playing.store(true, SeqCst);
        // Nothing is there yet.
        take(&mut f, 20_000);
        ring.push(&[[1.0, 1.0]; 60_000]);
        let mut all = take(&mut f, 12_000);
        assert!((0.45..0.55).contains(&all[4800][0]) && all[11_000][0] > 0.99);
        ring.fade_to(0.0);
        all.extend(take(&mut f, 12_000));
        assert!((0.45..0.55).contains(&all[16_800][0]) && all[23_000][0] < 0.001);
        smooth(&all);
    }

    #[test]
    fn hushed_from_another_thread() {
        let ring = Ring::new(1.0);
        ring.asleep.store(false, SeqCst);
        ring.playing.store(true, SeqCst);
        ring.push(&[[1.0, 1.0]; 50_000]);
        let r = ring.clone();
        let seek = std::thread::spawn(move || {
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(7));
                r.hush();
                r.clear();
                r.push(&[[1.0, 1.0]; 50_000]);
                r.speak();
            }
        });
        let (mut f, mut all) = (Feed::new(ring.clone()), Vec::new());
        while !seek.is_finished() {
            all.extend(take(&mut f, 256));
            std::thread::sleep(Duration::from_millis(1));
        }
        seek.join().unwrap();
        smooth(&all);
        // Nobody reads: it doesn't wait long.
        let t = Instant::now();
        ring.hush();
        assert!(t.elapsed() < Duration::from_secs(1));
    }
}
