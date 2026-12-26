//! Who may have a model on the graphics card. Dictation, the local agent and the photo printer each
//! ask here before they load one, and say when they no longer use it. What isn't in use is taken off
//! the card when another needs the room, or when the card runs full; what is in use never is, and
//! then the one that asks is refused.
//!
//! A full card is not a small matter: the desktop's own drawing fails, and the whole session ends.
//! So some of it always stays free, and what is still being loaded counts as taken already.
//!
//! The figures are those of amdgpu. Without them everything is allowed.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const GIB: u64 = 1 << 30;
/// This much stays free when something is loaded, or a tenth of a small card.
const RESERVE: u64 = GIB * 3 / 2;
/// Memory that was let go of is not free at once.
const SETTLES: Duration = Duration::from_secs(4);
/// So long something may take to leave the card before it is asked again.
const LEAVES: Duration = Duration::from_secs(8);
/// So long one may wait for room, but for a picture that the agent has asked for.
const LONGEST: Duration = Duration::from_secs(20);
const LOOKS: Duration = Duration::from_secs(1);
/// How every refusal begins.
pub const REFUSED: &str = halcyon_voice::NO_ROOM;

/// In the order in which they have to go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    Speech,
    Agent,
    Pictures,
}

const ALL: [Who; 3] = [Who::Speech, Who::Agent, Who::Pictures];

impl Who {
    fn name(self) -> &'static str {
        match self {
            Who::Speech => "Dictation",
            Who::Agent => "The local agent",
            Who::Pictures => "The Comfy printer",
        }
    }
}

/// Bytes on the card, and of the computer's own memory that the card uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Card {
    pub used: u64,
    pub total: u64,
    pub shared: u64,
}

impl Card {
    fn free(&self) -> u64 {
        self.total.saturating_sub(self.used)
    }

    fn reserve(&self) -> u64 {
        RESERVE.min(self.total / 10)
    }

    /// The largest one, if there are several.
    fn read() -> Option<Self> {
        static AT: OnceLock<Option<PathBuf>> = OnceLock::new();
        let number = |p: &Path, f: &str| std::fs::read_to_string(p.join(f)).ok()?.trim().parse::<u64>().ok();
        let find = || {
            let all = std::fs::read_dir("/sys/class/drm").ok()?.flatten().map(|e| e.path().join("device"));
            all.filter_map(|p| Some((number(&p, "mem_info_vram_total")?, p))).max().map(|c| c.1)
        };
        let at = AT.get_or_init(find).as_ref()?;
        Some(Self { used: number(at, "mem_info_vram_used")?, total: number(at, "mem_info_vram_total")?, shared: number(at, "mem_info_gtt_used").unwrap_or(0) })
    }
}

struct Held {
    what: String,
    bytes: u64,
    /// While it is being loaded: what was used when that began.
    from: Option<u64>,
}

/// Takes the model of this name off the card. True if it is gone when this returns; else
/// [`Vram::freed`] is called later.
type Free = Arc<dyn Fn(&str) -> bool + Send + Sync>;

#[derive(Default)]
struct Place {
    uses: usize,
    held: Option<Held>,
    /// It was told to go.
    leaving: Option<Instant>,
    free: Option<Free>,
    /// What it takes as a rule.
    usual: u64,
    /// It has asked for a picture, which waits until it is done.
    hands_on: bool,
}

impl Place {
    fn leaves(&self) -> bool {
        self.leaving.is_some_and(|t| t.elapsed() < LEAVES)
    }

    fn busy(&self) -> bool {
        self.uses > 0 && self.held.is_some()
    }

    fn idle(&self) -> Option<u64> {
        self.held.as_ref().filter(|_| self.uses == 0).map(|h| h.bytes)
    }
}

#[derive(Default)]
struct State {
    places: [Place; 3],
    /// Something has just left.
    left: Option<Instant>,
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Fits,
    /// This one has to go first.
    Free(Who),
    /// Something is on its way out, or done soon.
    Wait,
    /// The agent wants the picture, and is still speaking.
    AfterAgent,
    No(String),
}

impl State {
    /// What is free, less what those that are being loaded will still take.
    fn free(&self, who: Who, card: &Card) -> u64 {
        let coming = |h: &Held| h.from.map_or(0, |from| h.bytes.saturating_sub(card.used.saturating_sub(from)));
        let others = ALL.iter().filter(|w| **w != who).filter_map(|w| self.places[*w as usize].held.as_ref());
        card.free().saturating_sub(others.map(coming).sum())
    }

    fn judge(&self, who: Who, what: &str, need: u64, card: &Card) -> Verdict {
        let others = || ALL.into_iter().filter(|w| *w != who).map(|w| (w, &self.places[w as usize]));
        let want = need.saturating_add(card.reserve());
        // Another model of its own makes way by itself.
        let free = self.free(who, card) + self.places[who as usize].idle().unwrap_or(0);
        if free >= want {
            return Verdict::Fits;
        }
        if self.left.is_some_and(|t| t.elapsed() < SETTLES) {
            return Verdict::Wait;
        }
        let busy = others().find(|(_, p)| p.busy()).map(|o| o.0);
        // ComfyUI makes do with less, and so does Ollama with a model that is too large for the card.
        let modest = busy.is_none() && (who == Who::Pictures || want > card.total);
        let could = free + others().filter_map(|(_, p)| p.idle()).sum::<u64>();
        if could < want && !modest {
            let agent = &self.places[Who::Agent as usize];
            if who == Who::Pictures && agent.busy() && agent.hands_on {
                return Verdict::AfterAgent;
            }
            let gb = |b: u64| (b as f64 / GIB as f64).round();
            let why = match busy {
                Some(b) => format!("{} is using its model: try again when it is done.", b.name()),
                None => "Close something that uses the graphics card, or choose a smaller model.".into(),
            };
            return Verdict::No(format!("{REFUSED}: {what} needs about {} GB, and {} GB can be made free. {why}", gb(want), gb(could)));
        }
        match others().find(|(_, p)| p.idle().is_some()) {
            Some((_, p)) if p.leaves() => Verdict::Wait,
            Some((w, _)) => Verdict::Free(w),
            None => Verdict::Fits,
        }
    }
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    read: Box<dyn Fn() -> Option<Card> + Send + Sync>,
}

#[derive(Clone)]
pub struct Vram(Arc<Shared>);

/// While this is there, the model stays on the card.
pub struct Use {
    vram: Vram,
    who: Who,
}

impl Drop for Use {
    fn drop(&mut self) {
        let mut s = self.vram.state();
        let p = &mut s.places[self.who as usize];
        p.uses -= 1;
        if p.uses == 0 {
            p.hands_on = false;
            self.vram.is_loaded(&mut s, self.who);
        }
        self.vram.0.changed.notify_all();
    }
}

/// The one for this computer's card.
pub fn shared() -> Vram {
    static ONE: OnceLock<Vram> = OnceLock::new();
    ONE.get_or_init(|| {
        if cfg!(test) {
            return Vram::with(|| None);
        }
        let v = Vram::with(Card::read);
        let watch = v.clone();
        let _ = std::thread::Builder::new().name("vram".into()).spawn(move || watch.watch());
        v
    })
    .clone()
}

impl Vram {
    pub(crate) fn with(read: impl Fn() -> Option<Card> + Send + Sync + 'static) -> Self {
        Self(Arc::new(Shared { state: Mutex::default(), changed: Condvar::new(), read: Box::new(read) }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// How its model is taken off the card, and how much that is as a rule.
    pub fn register(&self, who: Who, usual: u64, free: impl Fn(&str) -> bool + Send + Sync + 'static) {
        let free: Free = Arc::new(free);
        let mut s = self.state();
        let p = &mut s.places[who as usize];
        (p.usual, p.free) = (usual, Some(free));
    }

    fn enter(&self, s: &mut State, who: Who, what: &str, need: u64, card: Option<Card>) -> Use {
        let p = &mut s.places[who as usize];
        p.uses += 1;
        p.leaving = None;
        if p.held.as_ref().is_none_or(|h| h.what != what) {
            // The one before may still be there: ComfyUI keeps what it has room for.
            let before = p.held.as_ref().map_or(0, |h| h.bytes);
            p.held = Some(Held { what: what.into(), bytes: need.max(before), from: card.map(|c| c.used) });
            log(&format!("{who:?} loads {what}, about {} MiB", need >> 20), card);
        }
        Use { vram: self.clone(), who }
    }

    fn has(s: &State, who: Who, what: &str) -> bool {
        let p = &s.places[who as usize];
        // ComfyUI sees to its own models while it works.
        p.held.as_ref().is_some_and(|h| h.what == what || who == Who::Pictures && p.uses > 0)
    }

    /// Asks for room for a model, and waits while others leave. Not for the frame thread.
    /// `Err` is for the user.
    pub fn begin(&self, who: Who, what: &str, need: u64, stop: &AtomicBool) -> Result<Use, String> {
        let mut end = Instant::now() + LONGEST;
        let mut s = self.state();
        loop {
            if stop.load(Ordering::SeqCst) {
                return Err("cancelled".into());
            }
            // Speech is let go of by its own worker, which is the one that asks here.
            let leaves = who != Who::Speech && s.places[who as usize].leaves();
            if !leaves {
                if Self::has(&s, who, what) {
                    return Ok(self.enter(&mut s, who, what, need, None));
                }
                let Some(card) = (self.0.read)() else { return Ok(self.enter(&mut s, who, what, need, None)) };
                match s.judge(who, what, need, &card) {
                    Verdict::Fits => return Ok(self.enter(&mut s, who, what, need, Some(card))),
                    Verdict::Free(other) => self.leave(&mut s, other, card),
                    Verdict::Wait => {}
                    Verdict::AfterAgent => end = Instant::now() + LONGEST,
                    Verdict::No(why) => {
                        log(&format!("{who:?} is refused {what}"), Some(card));
                        return Err(why);
                    }
                }
            }
            if Instant::now() > end {
                log(&format!("{who:?} gives up waiting for room for {what}"), (self.0.read)());
                return Err(format!("{REFUSED}: other models did not leave the graphics card in time. Try again."));
            }
            s = self.0.changed.wait_timeout(s, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Room to load something early, if nothing has to go for it, nor for speech.
    pub fn spare(&self, who: Who, what: &str, need: u64) -> Option<Use> {
        let mut s = self.state();
        if s.places[who as usize].leaves() {
            return None;
        }
        if Self::has(&s, who, what) {
            return Some(self.enter(&mut s, who, what, need, None));
        }
        let card = (self.0.read)();
        if let Some(c) = card {
            let speech = &s.places[Who::Speech as usize];
            let speech = if speech.held.is_some() { 0 } else { speech.usual };
            if s.free(who, &c) < need.saturating_add(speech).saturating_add(c.reserve()) {
                log(&format!("{who:?} waits with {what}: no room beside dictation"), card);
                return None;
            }
        }
        Some(self.enter(&mut s, who, what, need, card))
    }

    /// Why the usual model can't be loaded now, if so. Returns at once.
    pub fn refusal(&self, who: Who, what: &str) -> Option<String> {
        let s = self.state();
        let p = &s.places[who as usize];
        if p.held.is_some() || p.usual == 0 {
            return None;
        }
        match s.judge(who, what, p.usual, &(self.0.read)()?) {
            Verdict::No(why) => Some(why),
            _ => None,
        }
    }

    fn is_loaded(&self, s: &mut State, who: Who) {
        let alone = !ALL.iter().any(|w| *w != who && s.places[*w as usize].held.as_ref().is_some_and(|h| h.from.is_some()));
        if let Some(h) = &mut s.places[who as usize].held
            && let Some(from) = h.from.take()
            && let Some(card) = (self.0.read)().filter(|_| alone)
        {
            // It may be more than was thought.
            h.bytes = h.bytes.max(card.used.saturating_sub(from));
        }
    }

    pub fn loaded(&self, who: Who) {
        self.is_loaded(&mut self.state(), who);
    }

    /// This model is no longer on the card.
    pub fn freed(&self, who: Who, what: &str) {
        let mut s = self.state();
        let p = &mut s.places[who as usize];
        if p.held.as_ref().is_some_and(|h| h.what == what) {
            (p.held, p.leaving) = (None, None);
            s.left = Some(Instant::now());
            self.0.changed.notify_all();
        }
    }

    /// Its model is still on its way onto the card.
    pub fn loads(&self, who: Who) -> bool {
        self.state().places[who as usize].held.as_ref().is_some_and(|h| h.from.is_some())
    }

    /// What it is called, whatever it is.
    pub fn held(&self, who: Who) -> Option<String> {
        self.state().places[who as usize].held.as_ref().map(|h| h.what.clone())
    }

    /// The agent starts a gizmo: a picture that comes of it waits until the agent is done.
    pub fn hand_on(&self) {
        self.state().places[Who::Agent as usize].hands_on = true;
    }

    #[cfg(test)]
    pub fn make_leave(&self, who: Who) {
        self.leave(&mut self.state(), who, Card::default());
    }

    /// A game begins and wants the card: what isn't in use goes. Returns at once.
    pub fn make_way(&self) {
        let v = self.clone();
        let _ = std::thread::Builder::new().name("vram-game".into()).spawn(move || v.clear_idle());
    }

    fn clear_idle(&self) {
        let card = (self.0.read)().unwrap_or_default();
        let mut s = self.state();
        for w in ALL {
            let p = &s.places[w as usize];
            if p.idle().is_some() && !p.leaves() {
                self.leave(&mut s, w, card);
            }
        }
    }

    fn leave(&self, s: &mut State, who: Who, card: Card) {
        let p = &mut s.places[who as usize];
        let (Some(what), Some(free)) = (p.held.as_ref().map(|h| h.what.clone()), p.free.clone()) else { return };
        p.leaving = Some(Instant::now());
        log(&format!("{who:?} isn't in use: {what} leaves"), Some(card));
        let v = self.clone();
        let _ = std::thread::Builder::new().name("vram-free".into()).spawn(move || {
            if free(&what) {
                v.freed(who, &what);
            }
        });
    }

    /// When the card runs full, whoever is filling it: what isn't in use goes, one after the other.
    fn relieve(&self, told: &mut bool) {
        let Some(card) = (self.0.read)() else { return };
        if card.free() >= card.reserve() * 2 / 3 {
            *told = false;
            return;
        }
        let mut s = self.state();
        if s.left.is_some_and(|t| t.elapsed() < SETTLES) || s.places.iter().any(Place::leaves) {
            return;
        }
        match ALL.into_iter().find(|w| s.places[*w as usize].idle().is_some()) {
            Some(w) => self.leave(&mut s, w, card),
            None if !*told => {
                *told = true;
                log("nearly full, and nothing of Halcyon's can go", Some(card));
            }
            None => {}
        }
    }

    fn watch(&self) {
        let mut told = false;
        loop {
            std::thread::sleep(LOOKS);
            self.relieve(&mut told);
        }
    }
}

fn log(what: &str, card: Option<Card>) {
    match card {
        Some(c) => log::info!("[vram] {what} (used {} of {} MiB, and {} MiB of the computer's memory)", c.used >> 20, c.total >> 20, c.shared >> 20),
        None => log::info!("[vram] {what}"),
    }
}

/// For the worker of `halcyon-voice`.
pub struct Speech {
    vram: Vram,
    what: String,
    need: u64,
    one: Mutex<Option<Use>>,
}

/// What the user reads when there is no room for it.
pub const SPEECH: &str = "Dictation";

impl Speech {
    pub fn new(vram: Vram, need: u64) -> Self {
        Self { vram, what: SPEECH.into(), need, one: Mutex::default() }
    }

    fn put(&self, new: Option<Use>) {
        // The old one is let go of outside of the lock.
        let old = std::mem::replace(&mut *self.one.lock().unwrap_or_else(|e| e.into_inner()), new);
        drop(old);
    }
}

impl halcyon_voice::Room for Speech {
    fn begin(&self) -> Result<(), String> {
        let new = self.vram.begin(Who::Speech, &self.what, self.need, &AtomicBool::new(false))?;
        self.put(Some(new));
        Ok(())
    }

    fn loaded(&self) {
        self.vram.loaded(Who::Speech);
    }

    fn end(&self) {
        self.put(None);
    }

    fn freed(&self) {
        self.vram.freed(Who::Speech, &self.what);
    }
}

#[cfg(test)]
#[path = "vram_tests.rs"]
mod tests;
