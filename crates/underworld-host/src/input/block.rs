//! Blocking the game's controller input while the user points at Underworld (FEATURES 6.10, PLAN 3.6).
//!
//! `BlockMachine` is the pure decision: each frame it gets whether the overlay is shown over a
//! game, whether a hand is engaged with Underworld, and which controller buttons are down, and says
//! whether the game's input should be blocked. `BlockWorker` applies that on its own thread
//! (libmonado calls are IPC) only when the wish changes, re-scanning the client list every
//! `RESCAN` while blocked so a new primary app gets blocked too.

use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

/// Not engaged for this long (seconds) before the game gets its input back.
pub const UNBLOCK_DELAY: f64 = 0.15;
/// The worker re-reads the client list this often while blocking.
pub const RESCAN: Duration = Duration::from_secs(2);

/// One frame's facts.
#[derive(Clone, Copy, Debug, Default)]
pub struct Frame {
    pub now: f64,
    /// The setting is on (off: unblock at once).
    pub enabled: bool,
    /// Engaged with Underworld this frame (already false when the overlay is hidden).
    pub engaged: bool,
    /// Bit set of controller buttons held (any hand).
    pub down: u32,
}

#[derive(Debug, Default)]
pub struct BlockMachine {
    blocked: bool,
    prev_down: u32,
    /// Held buttons that began while the game had input: blocking waits for their release.
    game_held: u32,
    /// Held buttons that began while blocked: unblocking waits for their release.
    underworld_held: u32,
    /// Last time engaged (or the moment blocking began).
    last_engaged: f64,
}

impl BlockMachine {
    /// Advances one frame and returns whether input should be blocked.
    pub fn update(&mut self, f: Frame) -> bool {
        let new = f.down & !self.prev_down;
        self.prev_down = f.down;
        self.game_held &= f.down;
        self.underworld_held &= f.down;
        if !f.enabled {
            // whatever is held now is the game's: blocking waits for its release
            *self = Self { prev_down: f.down, game_held: f.down, ..Self::default() };
            return false;
        }
        if f.engaged {
            self.last_engaged = f.now;
            if !self.blocked && self.game_held == 0 {
                self.blocked = true;
            }
        } else if self.blocked && self.underworld_held == 0 && f.now - self.last_engaged >= UNBLOCK_DELAY {
            self.blocked = false;
        }
        // A press is classified by the state it begins in (after this frame's transition).
        if self.blocked {
            self.underworld_held |= new;
        } else {
            self.game_held |= new;
        }
        self.blocked
    }
}

/// What the worker drives (mocked in tests).
pub trait ClientBlocker {
    /// Blocks or unblocks the primary app's inputs; `true` also re-reads the client list.
    fn apply(&mut self, on: bool) -> anyhow::Result<()>;
}

enum Cmd {
    Set(bool),
    Quit,
}

pub struct BlockWorker {
    tx: mpsc::Sender<Cmd>,
    join: Option<JoinHandle<()>>,
    last: bool,
}

impl BlockWorker {
    /// `make` runs on the worker thread (libmonado handles stay there). If it fails, that is
    /// logged once and the worker does nothing.
    pub fn spawn<B: ClientBlocker + 'static>(make: impl FnOnce() -> anyhow::Result<B> + Send + 'static, rescan: Duration) -> Self {
        let (tx, rx) = mpsc::channel();
        let join = std::thread::Builder::new()
            .name("input-block".into())
            .spawn(move || {
                let mut b = match make() {
                    Ok(b) => b,
                    Err(e) => {
                        log::warn!("[input-block] libmonado unavailable, game input is never blocked: {e:#}");
                        while let Ok(c) = rx.recv() {
                            if matches!(c, Cmd::Quit) {
                                break;
                            }
                        }
                        return;
                    }
                };
                let (mut want, mut applied) = (false, false);
                let mut last_scan = std::time::Instant::now();
                loop {
                    match rx.recv_timeout(rescan) {
                        Ok(Cmd::Set(v)) => want = v,
                        Ok(Cmd::Quit) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                    let rescan_due = want && applied && last_scan.elapsed() >= rescan;
                    if want != applied || rescan_due {
                        last_scan = std::time::Instant::now();
                        match b.apply(want) {
                            Ok(()) => {
                                if want != applied {
                                    log::info!("[input-block] game input {}", if want { "blocked" } else { "unblocked" });
                                }
                                applied = want;
                            }
                            Err(e) => log::warn!("[input-block] {e:#}"),
                        }
                    }
                }
                if applied {
                    let _ = b.apply(false);
                }
            })
            .ok();
        Self { tx, join, last: false }
    }

    /// Tells the worker the wish; sends only on a change.
    pub fn set(&mut self, on: bool) {
        if on != self.last {
            self.last = on;
            let _ = self.tx.send(Cmd::Set(on));
        }
    }

    /// Unblocks and stops the thread.
    pub fn shutdown(&mut self) {
        let _ = self.tx.send(Cmd::Quit);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for BlockWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl ClientBlocker for super::monado::PlaySpace {
    fn apply(&mut self, on: bool) -> anyhow::Result<()> {
        self.block_game_inputs(on)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn f(now: f64, engaged: bool, down: u32) -> Frame {
        Frame { now, enabled: true, engaged, down }
    }

    #[test]
    fn blocks_while_engaged_and_unblocks_after_delay() {
        let mut m = BlockMachine::default();
        assert!(!m.update(f(0.0, false, 0)));
        assert!(m.update(f(0.1, true, 0)));
        assert!(m.update(f(0.2, false, 0)), "hysteresis holds");
        assert!(m.update(f(0.1 + UNBLOCK_DELAY - 0.01, false, 0)));
        assert!(!m.update(f(0.1 + UNBLOCK_DELAY, false, 0)));
    }

    #[test]
    fn reengaging_restarts_the_delay() {
        let mut m = BlockMachine::default();
        m.update(f(0.0, true, 0));
        m.update(f(0.1, false, 0));
        m.update(f(0.2, true, 0));
        assert!(m.update(f(0.3, false, 0)));
        assert!(m.update(f(0.34, false, 0)));
        assert!(!m.update(f(0.36, false, 0)));
    }

    #[test]
    fn press_begun_on_underworld_finishes_blocked() {
        let mut m = BlockMachine::default();
        assert!(m.update(f(0.0, true, 1)), "press and engagement in the same frame");
        // laser leaves Underworld while the trigger is still held: stay blocked past the delay
        assert!(m.update(f(1.0, false, 1)));
        assert!(m.update(f(5.0, false, 1)));
        // release; the delay counts from engagement, so it unblocks at once
        assert!(!m.update(f(5.1, false, 0)));
    }

    #[test]
    fn press_begun_on_game_is_not_interrupted() {
        let mut m = BlockMachine::default();
        assert!(!m.update(f(0.0, false, 1)));
        assert!(!m.update(f(0.5, true, 1)), "sweeping over Underworld mid-press does not block");
        assert!(!m.update(f(0.6, true, 1)));
        assert!(m.update(f(0.7, true, 0)), "blocks once released");
    }

    #[test]
    fn other_button_pressed_while_game_holds_one() {
        let mut m = BlockMachine::default();
        m.update(f(0.0, false, 0b01));
        // second button pressed while engaged: still the game's press cycle, no block
        assert!(!m.update(f(0.1, true, 0b11)));
        assert!(!m.update(f(0.2, true, 0b10)), "game_held still has the second button");
        assert!(m.update(f(0.3, true, 0)));
    }

    #[test]
    fn underworld_press_survives_other_button_release() {
        let mut m = BlockMachine::default();
        m.update(f(0.0, true, 0b01));
        m.update(f(0.1, true, 0b11));
        assert!(m.update(f(1.0, false, 0b10)), "second press began blocked");
        assert!(!m.update(f(1.1, false, 0)));
    }

    #[test]
    fn press_that_starts_after_unblock_is_the_games() {
        let mut m = BlockMachine::default();
        m.update(f(0.0, true, 0));
        assert!(!m.update(f(0.2, false, 1)), "unblocked, then a press: game side");
        assert!(!m.update(f(0.3, true, 1)));
    }

    #[test]
    fn disabling_unblocks_at_once_and_resets() {
        let mut m = BlockMachine::default();
        m.update(f(0.0, true, 1));
        assert!(!m.update(Frame { now: 0.1, enabled: false, engaged: true, down: 1 }));
        // the held button is the game's now: re-enabling mid-press waits for release
        assert!(!m.update(f(0.2, true, 1)));
        assert!(m.update(f(0.3, true, 0)));
    }

    #[test]
    fn still_held_press_after_hide_waits_for_release() {
        let mut m = BlockMachine::default();
        m.update(f(0.0, true, 1));
        // overlay hides (engaged false) but the Underworld press is still down
        assert!(m.update(f(2.0, false, 1)));
        assert!(!m.update(f(2.1, false, 0)));
    }

    struct Mock(Arc<Mutex<Vec<bool>>>);
    impl ClientBlocker for Mock {
        fn apply(&mut self, on: bool) -> anyhow::Result<()> {
            self.0.lock().unwrap().push(on);
            Ok(())
        }
    }

    fn wait_for(log: &Arc<Mutex<Vec<bool>>>, n: usize) {
        for _ in 0..200 {
            if log.lock().unwrap().len() >= n {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn worker_applies_changes_rescans_and_unblocks_on_shutdown() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let l2 = log.clone();
        let mut w = BlockWorker::spawn(move || Ok(Mock(l2)), Duration::from_millis(30));
        w.set(false);
        w.set(true);
        w.set(true);
        wait_for(&log, 3); // on, then at least one rescan
        assert!(log.lock().unwrap().iter().all(|&b| b));
        w.set(false);
        wait_for(&log, 4);
        w.shutdown();
        let v = log.lock().unwrap().clone();
        assert_eq!(v.last(), Some(&false));
        assert_eq!(v.iter().filter(|b| !**b).count(), 1, "no extra unblock calls: {v:?}");
    }

    #[test]
    fn worker_unblocks_when_dropped_while_blocking() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let l2 = log.clone();
        let mut w = BlockWorker::spawn(move || Ok(Mock(l2)), Duration::from_secs(60));
        w.set(true);
        wait_for(&log, 1);
        drop(w);
        assert_eq!(*log.lock().unwrap(), vec![true, false]);
    }

    #[test]
    fn worker_survives_missing_libmonado() {
        let mut w = BlockWorker::spawn(|| -> anyhow::Result<Mock> { anyhow::bail!("no libmonado") }, Duration::from_millis(10));
        w.set(true);
        w.set(false);
        w.shutdown();
    }
}
