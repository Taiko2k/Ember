//! Against a card that is only numbers.

use super::*;
use std::sync::atomic::AtomicU64;

const G: u64 = GIB;

struct Rig {
    vram: Vram,
    used: Arc<AtomicU64>,
    /// What each has on the card, GiB.
    has: Arc<Mutex<[u64; 3]>>,
    /// Who was told to leave.
    left: Arc<Mutex<Vec<Who>>>,
}

impl Rig {
    /// A card of 24 GiB, 2 of them used by others. Whoever is told to go is gone soon after.
    fn new() -> Self {
        let used = Arc::new(AtomicU64::new(2 * G));
        let u = used.clone();
        let vram = Vram::with(move || Some(Card { used: u.load(Ordering::SeqCst), total: 24 * G, shared: 0 }));
        let left = Arc::new(Mutex::new(Vec::new()));
        let has = Arc::new(Mutex::new([0; 3]));
        for who in ALL {
            let (used, left, v) = (used.clone(), left.clone(), vram.clone());
            let has = has.clone();
            vram.register(who, if who == Who::Speech { 2 * G } else { 0 }, move |what| {
                left.lock().unwrap().push(who);
                let (used, what, v) = (used.clone(), what.to_string(), v.clone());
                let size = std::mem::take(&mut has.lock().unwrap()[who as usize]) * G;
                std::thread::spawn(move || {
                    v.freed(who, &what);
                    // The figure only follows later.
                    std::thread::sleep(Duration::from_millis(150));
                    used.fetch_sub(size, Ordering::SeqCst);
                });
                false
            });
        }
        Self { vram, used, has, left }
    }

    fn try_load(&self, who: Who, size: u64) -> Result<Use, String> {
        let there = self.vram.held(who).is_some();
        let u = self.vram.begin(who, &format!("model {size}"), size * G, &AtomicBool::new(false))?;
        if !there {
            self.used.fetch_add(size * G, Ordering::SeqCst);
            self.has.lock().unwrap()[who as usize] = size;
        }
        self.vram.loaded(who);
        Ok(u)
    }

    fn load(&self, who: Who, size: u64) -> Use {
        self.try_load(who, size).unwrap()
    }

    fn left(&self) -> Vec<Who> {
        std::mem::take(&mut *self.left.lock().unwrap())
    }

    fn free(&self) -> u64 {
        24 - self.used.load(Ordering::SeqCst) / G
    }
}

#[test]
fn a_spoken_request_for_a_picture_goes_one_model_at_a_time() {
    let r = Rig::new();
    let speaks = r.load(Who::Speech, 2);
    // While the user speaks there is no room for the agent's model as well: this is what ended the session once.
    assert!(r.vram.spare(Who::Agent, "model 19", 19 * G).is_none());
    drop(speaks);
    let thinks = r.load(Who::Agent, 19);
    assert_eq!((r.left(), r.free()), (vec![Who::Speech], 3));
    // It starts the printer, and has yet to say so.
    r.vram.hand_on();
    std::thread::scope(|s| {
        let prints = s.spawn(|| r.load(Who::Pictures, 14));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!prints.is_finished() && r.left().is_empty(), "it waits for the agent, and is not refused");
        drop(thinks);
        drop(prints.join().unwrap());
    });
    assert_eq!((r.left(), r.free()), (vec![Who::Agent], 8));
    // Dictation has room beside it.
    r.load(Who::Speech, 2);
    assert!(r.left().is_empty());
}

#[test]
fn small_models_stay_together() {
    let r = Rig::new();
    let speaks = r.load(Who::Speech, 2);
    drop(r.vram.spare(Who::Agent, "model 7", 7 * G).unwrap());
    drop(speaks);
    r.used.fetch_add(7 * G, Ordering::SeqCst);
    r.load(Who::Agent, 7);
    r.load(Who::Pictures, 8);
    assert_eq!((r.left(), r.free()), (vec![], 5));
}

#[test]
fn what_is_in_use_stays_and_the_other_is_refused() {
    let r = Rig::new();
    let prints = r.load(Who::Pictures, 19);
    let no = r.try_load(Who::Agent, 7).err().unwrap();
    assert!(no.starts_with("Insufficient VRAM: model 7 needs about") && no.contains("The Comfy printer is using its model"), "{no}");
    assert!(r.vram.refusal(Who::Speech, SPEECH).is_some_and(|n| n.starts_with("Insufficient VRAM: Dictation")));
    // Another picture is ComfyUI's own business.
    drop(r.load(Who::Pictures, 14));
    assert!(r.left().is_empty());
    drop(prints);
    assert!(r.vram.refusal(Who::Speech, SPEECH).is_none());
    // The user prints while the agent is busy: no waiting then.
    let thinks = r.load(Who::Agent, 19);
    assert_eq!(r.left(), [Who::Pictures]);
    assert!(r.try_load(Who::Pictures, 14).is_err());
    drop(thinks);
    r.load(Who::Pictures, 14);
}

#[test]
fn nothing_leaves_in_vain() {
    let r = Rig::new();
    r.load(Who::Speech, 2);
    // A game has the rest.
    r.used.fetch_add(14 * G, Ordering::SeqCst);
    let no = r.try_load(Who::Agent, 19).err().unwrap();
    assert!(no.contains("Close something"), "{no}");
    assert!(r.left().is_empty());
    // ComfyUI makes do with what there is, and so does Ollama if the card is too small anyway.
    drop(r.load(Who::Pictures, 7));
    let r = Rig::new();
    r.load(Who::Speech, 2);
    r.try_load(Who::Agent, 30).unwrap();
    assert_eq!(r.left(), [Who::Speech]);
}

#[test]
fn what_is_being_loaded_counts_already() {
    let r = Rig::new();
    let loads = r.vram.begin(Who::Agent, "model 19", 19 * G, &AtomicBool::new(false)).unwrap();
    assert_eq!(r.free(), 22, "none of it is there yet");
    assert!(r.try_load(Who::Speech, 2).is_err());
    r.used.fetch_add(10 * G, Ordering::SeqCst);
    assert!(r.try_load(Who::Speech, 2).is_err(), "nor all of it");
    drop(loads);
}

#[test]
fn a_full_card_is_relieved_in_order() {
    let r = Rig::new();
    let mut told = false;
    r.load(Who::Speech, 2);
    let thinks = r.load(Who::Agent, 7);
    r.vram.relieve(&mut told);
    assert!(r.left().is_empty(), "there is room");
    // A game fills it.
    r.used.store(24 * G - G / 2, Ordering::SeqCst);
    let mut relieve = |n: usize| {
        for _ in 0..n {
            r.vram.state().left = None;
            r.vram.relieve(&mut told);
            std::thread::sleep(Duration::from_millis(30));
            r.used.store(24 * G - G / 2, Ordering::SeqCst);
        }
        r.left()
    };
    assert_eq!(relieve(3), [Who::Speech], "the agent is in use");
    drop(thinks);
    assert_eq!(relieve(3), [Who::Agent]);
}

#[test]
fn waiting_ends_when_it_is_cancelled() {
    let r = Rig::new();
    let _thinks = r.load(Who::Agent, 19);
    r.vram.hand_on();
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        let prints = s.spawn(|| r.vram.begin(Who::Pictures, "model 14", 14 * G, &stop).is_err());
        std::thread::sleep(Duration::from_millis(100));
        stop.store(true, Ordering::SeqCst);
        assert!(prints.join().unwrap());
    });
}

#[test]
fn a_game_sends_away_what_is_not_in_use() {
    let r = Rig::new();
    drop(r.load(Who::Speech, 2));
    drop(r.load(Who::Pictures, 6));
    let thinks = r.load(Who::Agent, 9);
    r.left();
    r.vram.clear_idle();
    // They are told on threads of their own.
    let gone = |who: Who| {
        let end = Instant::now() + Duration::from_secs(5);
        while r.vram.held(who).is_some() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    gone(Who::Speech);
    gone(Who::Pictures);
    let mut left = r.left();
    left.sort_by_key(|w| *w as usize);
    assert_eq!(left, vec![Who::Speech, Who::Pictures]);
    assert!(r.vram.held(Who::Agent).is_some(), "it is in use");
    drop(thinks);
    // Nothing is sent away twice, and there may be nothing at all.
    r.vram.clear_idle();
    r.vram.clear_idle();
    gone(Who::Agent);
    assert_eq!(r.left(), vec![Who::Agent]);
}
