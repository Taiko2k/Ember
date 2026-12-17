//! The module thread. Owns the live `Loaded`, runs updates, performs swaps and crash recovery.
//! The frame thread only talks to it through channels and never waits for it.

use crate::log;
use crate::proto::*;
use crate::runtime::{self, Compiled, Loaded};
use wasmtime::error::Context;
use wasmtime::{Result, bail};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wasmtime::{Engine, Module};

/// Same as the frame period: an update slower than this cannot finish inside one frame.
pub const BUDGET: Duration = Duration::from_micros(13_333);
/// After this many traps in a row (no good update between) we stop calling the module.
const MAX_CONSECUTIVE_TRAPS: u32 = 3;

pub enum Msg {
    Frame(Input),
    Load(Box<Candidate>),
    Quit,
}

/// A module that was compiled and instantiated on the reloader thread, not yet swapped in.
pub struct Candidate {
    pub loaded: Loaded,
    pub compile: Duration,
    pub instantiate: Duration,
    pub size: usize,
}

pub enum ToHost {
    /// `generation` increases on every swap/rollback; the host logs the first output of each generation.
    Output { generation: u64, out: Output },
    /// Shown in VR later; for now logged.
    Error(String),
}

#[derive(Default)]
pub struct Stats {
    /// Microseconds, split by whether the module reported a change.
    pub call_changed: Vec<u64>,
    pub call_unchanged: Vec<u64>,
    pub copy_changed: Vec<u64>,
    pub copy_unchanged: Vec<u64>,
    pub save_state: Vec<u64>,
    pub swap_ms: Vec<f32>,
    pub over_budget: u32,
    pub updates: u64,
    pub swaps: u32,
    pub swap_failures: u32,
    pub traps: u32,
    pub rollbacks: u32,
}

pub struct Worker {
    engine: Engine,
    cur: Loaded,
    /// Compiled previous module, kept so a runtime trap in the new one can roll back.
    prev: Option<Module>,
    /// State as of the last update that changed anything. Used for crash recovery, because a
    /// trapped instance cannot be asked for its state.
    last_good_state: Vec<u8>,
    generation: u64,
    traps_in_a_row: u32,
    frozen: bool,
    tx: Sender<ToHost>,
    stats: Arc<Mutex<Stats>>,
}

impl Worker {
    pub fn new(engine: Engine, cur: Loaded, tx: Sender<ToHost>, stats: Arc<Mutex<Stats>>) -> Self {
        Worker { engine, cur, prev: None, last_good_state: Vec::new(), generation: 0, traps_in_a_row: 0, frozen: false, tx, stats }
    }

    pub fn run(mut self, rx: Receiver<Msg>) {
        let mut pending: Option<Input> = None;
        loop {
            // Block for work, then fold everything queued behind it into one update.
            let first = match rx.recv() {
                Ok(m) => m,
                Err(_) => return,
            };
            let mut load: Option<Box<Candidate>> = None;
            for m in std::iter::once(first).chain(rx.try_iter().collect::<Vec<_>>()) {
                match m {
                    Msg::Quit => return,
                    Msg::Load(c) => load = Some(c),
                    Msg::Frame(i) => coalesce(&mut pending, i),
                }
            }
            if let Some(c) = load {
                self.swap(*c);
            }
            if let Some(input) = pending.take() {
                self.step(input);
            }
        }
    }

    fn send_output(&mut self, out: Output) {
        let _ = self.tx.send(ToHost::Output { generation: self.generation, out });
    }

    fn step(&mut self, input: Input) {
        if self.frozen {
            return;
        }
        let t = Instant::now();
        match self.cur.update(&input) {
            Ok((out, times)) => {
                self.traps_in_a_row = 0;
                let total = t.elapsed();
                let mut s = self.stats.lock().unwrap();
                s.updates += 1;
                let (c, k) = (times.call.as_nanos() as u64, times.copy.as_nanos() as u64);
                if out.is_some() { s.call_changed.push(c); s.copy_changed.push(k) } else { s.call_unchanged.push(c); s.copy_unchanged.push(k) }
                if total > BUDGET {
                    s.over_budget += 1;
                    log!("SLOW", "update_ms={:.2} budget_ms={:.2} frame={}", total.as_secs_f64() * 1e3, BUDGET.as_secs_f64() * 1e3, input.frame);
                }
                drop(s);
                if let Some(out) = out {
                    // Changed: refresh the recovery snapshot, then publish.
                    let ts = Instant::now();
                    match self.cur.save_state() {
                        Ok(b) => self.last_good_state = b,
                        Err(e) => log!("WARN", "snapshot failed: {e:#}"),
                    }
                    self.stats.lock().unwrap().save_state.push(ts.elapsed().as_nanos() as u64);
                    self.send_output(out);
                }
            }
            Err(e) => self.on_trap(e),
        }
    }

    /// The module trapped (panic, out of bounds, epoch timeout...). The frame loop never notices:
    /// the host keeps drawing the last output while we roll back.
    fn on_trap(&mut self, e: wasmtime::Error) {
        self.stats.lock().unwrap().traps += 1;
        self.traps_in_a_row += 1;
        let msg = format!("module trapped: {e:#}");
        log!("TRAP", "{msg} (consecutive={})", self.traps_in_a_row);
        let _ = self.tx.send(ToHost::Error(msg));
        if self.traps_in_a_row >= MAX_CONSECUTIVE_TRAPS {
            self.frozen = true;
            log!("FROZEN", "module disabled after {} consecutive traps; host keeps last state", self.traps_in_a_row);
            return;
        }
        // Prefer the previous module; if there is none, restart the same one from the snapshot.
        let (module, hash, what) = match self.prev.take() {
            Some(m) => (m, 0, "previous module"),
            None => (self.cur.module.clone(), self.cur.hash, "same module, state snapshot"),
        };
        let compiled = Compiled { module, hash, size: 0, compile: Duration::ZERO };
        match self.recover(&compiled) {
            Ok(()) => {
                self.stats.lock().unwrap().rollbacks += 1;
                log!("ROLLBACK", "to {what} generation={}", self.generation);
            }
            Err(e) => {
                self.frozen = true;
                log!("FROZEN", "rollback failed: {e:#}");
            }
        }
    }

    fn recover(&mut self, c: &Compiled) -> Result<()> {
        let (mut fresh, _) = runtime::instantiate(&self.engine, c)?;
        let snapshot = self.last_good_state.clone();
        let first = Self::bring_up(&mut fresh, &snapshot)?;
        self.cur = fresh;
        self.generation += 1;
        self.send_output(first);
        Ok(())
    }

    /// restore_state + one empty update that must produce a full display list. Anything that fails
    /// here means the candidate is not allowed to go live.
    fn bring_up(m: &mut Loaded, state: &[u8]) -> Result<Output> {
        if !state.is_empty() {
            m.restore_state(state).context("restore_state")?;
        }
        let (out, _) = m.update(&Input::default()).context("first update")?;
        match out {
            Some(o) if o.panel.is_some() => Ok(o),
            _ => bail!("new module produced no initial display list"),
        }
    }

    /// Swap in a candidate. The old instance stays untouched until everything about the new one
    /// has worked, so any failure leaves the old module running.
    fn swap(&mut self, c: Candidate) {
        let t = Instant::now();
        let mut new = c.loaded;
        let res = (|| -> Result<(Vec<u8>, Output)> {
            let state = self.cur.save_state().context("old module save_state")?;
            let first = Self::bring_up(&mut new, &state)?;
            Ok((state, first))
        })();
        let mut s = self.stats.lock().unwrap();
        match res {
            Ok((state, first)) => {
                let swap = t.elapsed();
                s.swaps += 1;
                s.swap_ms.push(swap.as_secs_f32() * 1e3);
                drop(s);
                self.prev = Some(std::mem::replace(&mut self.cur, new).module);
                self.last_good_state = state;
                self.generation += 1;
                self.traps_in_a_row = 0;
                self.frozen = false;
                log!("SWAP", "generation={} size={} compile_ms={:.1} instantiate_ms={:.1} swap_ms={:.2} state_bytes={} rss_kb={}",
                    self.generation, c.size, c.compile.as_secs_f64() * 1e3, c.instantiate.as_secs_f64() * 1e3,
                    swap.as_secs_f64() * 1e3, self.last_good_state.len(), crate::log::rss_kb());
                self.send_output(first);
            }
            Err(e) => {
                s.swap_failures += 1;
                drop(s);
                let msg = format!("reload rejected, keeping old module: {e:#}");
                log!("RELOAD_FAIL", "{msg}");
                let _ = self.tx.send(ToHost::Error(msg));
                // `new` is dropped here: instance and store are freed.
            }
        }
    }
}

/// Merge queued inputs: sum dt, keep the newest pose, keep every event in order.
fn coalesce(pending: &mut Option<Input>, i: Input) {
    match pending {
        None => *pending = Some(i),
        Some(p) => {
            p.dt_ms += i.dt_ms;
            p.frame = i.frame;
            p.controller = i.controller;
            p.events.extend(i.events);
        }
    }
}
