//! One worker thread per module. It owns the live instance, runs updates, swaps in reloaded
//! candidates and recovers from traps. The frame thread only talks to it through channels and
//! never waits for it: a slow or looping module only stalls its own thread (and the epoch
//! deadline ends the call).
//!
//! Swap protocol (between two updates): old.save_state -> new.restore_state -> new.update(empty)
//! -> only then replace. The old instance is untouched until the new one has worked, so any
//! failure just drops the candidate ("last good" stays).
//!
//! Crash protocol: a trapped instance cannot be asked for its state, so after every update that
//! reported a change the worker snapshots `save_state()`. On a trap: roll back to the previous
//! compiled module (or, without one, restart the same module) from the snapshot; after
//! `MAX_CONSECUTIVE_TRAPS` traps in a row the module is frozen and the host keeps drawing its
//! last output. The input that caused the trap is dropped.

use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use underworld_proto::{Init, ModuleId, Output, Update};
use wasmtime::error::Context;
use wasmtime::{Engine, Module, Result};

use super::runtime::{self, Compiled, Loaded};
use super::status::{ModuleState, ModuleStatus};

/// After this many traps in a row (no good update between) the module is frozen.
pub const MAX_CONSECUTIVE_TRAPS: u32 = 3;

pub enum Msg {
    Update(Update),
    Load(Box<Candidate>),
    Quit,
}

/// Compiled and instantiated off-thread, not yet live.
pub struct Candidate {
    pub loaded: Loaded,
    pub compile: Duration,
    pub instantiate: Duration,
    pub size: usize,
    /// Answered after the swap: Ok(generation) or the reason it was rejected.
    pub reply: Option<Sender<std::result::Result<u64, String>>>,
}

pub enum ToHost {
    /// `generation` increases on every swap or rollback. After a swap the output is complete
    /// (the module re-sent everything), so the host may replace the module's retained data.
    Output { module: ModuleId, generation: u64, fresh: bool, out: Output },
    /// A load, swap or runtime error, for the log and (later) for showing in VR.
    Error { module: ModuleId, message: String },
}

pub struct Worker {
    pub id: ModuleId,
    pub name: String,
    engine: Engine,
    cur: Option<Loaded>,
    /// The previous compiled module, kept for rollback after a trap in the new one.
    prev: Option<Module>,
    /// State as of the last update that changed something.
    last_good_state: Vec<u8>,
    generation: u64,
    traps_in_a_row: u32,
    frozen: bool,
    deadline_ms: u64,
    /// An update slower than this is logged (it cannot finish within one frame).
    pub budget: Duration,
    tx: Sender<ToHost>,
    status: Arc<Mutex<ModuleStatus>>,
}

impl Worker {
    pub fn new(id: ModuleId, name: String, engine: Engine, deadline_ms: u64, tx: Sender<ToHost>, status: Arc<Mutex<ModuleStatus>>) -> Self {
        Worker {
            id,
            name,
            engine,
            cur: None,
            prev: None,
            last_good_state: Vec::new(),
            generation: 0,
            traps_in_a_row: 0,
            frozen: false,
            deadline_ms,
            budget: Duration::from_micros(13_333),
            tx,
            status,
        }
    }

    pub fn init_args(&self) -> Init {
        Init { module: Some(self.id), name: self.name.clone(), host_version: env!("CARGO_PKG_VERSION").into() }
    }

    pub fn run(mut self, rx: Receiver<Msg>) {
        let mut pending: Option<Update> = None;
        loop {
            let first = match rx.recv() {
                Ok(m) => m,
                Err(_) => return,
            };
            // Fold everything queued behind it into one swap + one update.
            let mut loads: Vec<Box<Candidate>> = Vec::new();
            for m in std::iter::once(first).chain(rx.try_iter().collect::<Vec<_>>()) {
                match m {
                    Msg::Quit => return,
                    Msg::Load(c) => loads.push(c),
                    Msg::Update(u) => coalesce(&mut pending, u),
                }
            }
            // Only the newest candidate is swapped in; older ones are answered as superseded.
            if let Some(last) = loads.pop() {
                for old in loads {
                    if let Some(r) = old.reply {
                        let _ = r.send(Err("superseded by a newer build".into()));
                    }
                }
                self.swap(*last);
            }
            if let Some(u) = pending.take() {
                self.step(u);
            }
        }
    }

    fn set_status(&self, f: impl FnOnce(&mut ModuleStatus)) {
        if let Ok(mut s) = self.status.lock() {
            f(&mut s);
        }
    }

    fn error(&self, message: String) {
        self.set_status(|s| s.last_error = Some(message.clone()));
        let _ = self.tx.send(ToHost::Error { module: self.id, message });
    }

    fn publish(&self, out: Output, fresh: bool) {
        let _ = self.tx.send(ToHost::Output { module: self.id, generation: self.generation, fresh, out });
    }

    fn step(&mut self, input: Update) {
        if self.frozen {
            return;
        }
        let Some(cur) = self.cur.as_mut() else { return };
        let t = Instant::now();
        match cur.update(&input) {
            Ok((out, times)) => {
                self.traps_in_a_row = 0;
                let total = t.elapsed();
                if total > self.budget {
                    log::warn!(
                        "[modules] {}: slow update {:.2} ms (budget {:.2} ms, frame {})",
                        self.name,
                        total.as_secs_f64() * 1e3,
                        self.budget.as_secs_f64() * 1e3,
                        input.frame
                    );
                }
                let changed = out.is_some();
                if let Some(out) = out {
                    match cur.save_state() {
                        Ok(b) => self.last_good_state = b,
                        Err(e) => log::warn!("[modules] {}: state snapshot failed: {e:#}", self.name),
                    }
                    self.publish(out, false);
                }
                self.set_status(|s| {
                    s.updates += 1;
                    s.last_call_us = times.call.as_micros() as u64;
                    s.max_call_us = s.max_call_us.max(times.call.as_micros() as u64);
                    if changed {
                        s.outputs += 1;
                    }
                    if total > self.budget {
                        s.slow_updates += 1;
                    }
                });
            }
            Err(e) => self.on_trap(e, t.elapsed()),
        }
    }

    fn on_trap(&mut self, e: wasmtime::Error, took: Duration) {
        self.traps_in_a_row += 1;
        let epoch = runtime::is_epoch_interrupt(&e);
        let msg = if epoch {
            format!("CPU time limit: update ran {:.0} ms (> {} ms) and was interrupted", took.as_secs_f64() * 1e3, self.deadline_ms)
        } else {
            format!("module trapped: {e:#}")
        };
        log::error!("[modules] {}: {msg} (consecutive traps: {})", self.name, self.traps_in_a_row);
        self.set_status(|s| {
            s.traps += 1;
            if epoch {
                s.epoch_interrupts += 1;
            }
        });
        self.error(msg);
        if self.traps_in_a_row >= MAX_CONSECUTIVE_TRAPS {
            self.freeze(format!("{} traps in a row", self.traps_in_a_row));
            return;
        }
        let Some(cur) = self.cur.as_ref() else { return };
        let (module, hash, what) = match self.prev.take() {
            Some(m) => (m, 0, "the previous module"),
            None => (cur.module.clone(), cur.hash, "the same module from the state snapshot"),
        };
        let c = Compiled { module, hash, size: 0, compile: Duration::ZERO };
        match self.recover(&c) {
            Ok(()) => {
                log::warn!("[modules] {}: ROLLBACK to {what}, generation {}", self.name, self.generation);
                self.set_status(|s| {
                    s.rollbacks += 1;
                    s.generation = self.generation;
                });
            }
            Err(e) => self.freeze(format!("rollback failed: {e:#}")),
        }
    }

    fn freeze(&mut self, why: String) {
        self.frozen = true;
        log::error!("[modules] {}: FROZEN ({why}); the host keeps drawing its last output", self.name);
        self.set_status(|s| s.state = ModuleState::Frozen);
    }

    fn recover(&mut self, c: &Compiled) -> Result<()> {
        let (mut fresh, _) = runtime::instantiate(&self.engine, c, &self.init_args(), self.deadline_ms)?;
        let first = Self::bring_up(&mut fresh, &self.last_good_state)?;
        self.cur = Some(fresh);
        self.generation += 1;
        self.publish(first.unwrap_or_default(), true);
        Ok(())
    }

    /// restore_state + one empty update. Any failure means the candidate may not go live.
    fn bring_up(m: &mut Loaded, state: &[u8]) -> Result<Option<Output>> {
        if !state.is_empty() {
            m.restore_state(state).context("restore_state")?;
        }
        let (out, _) = m.update(&Update::default()).context("first update")?;
        Ok(out)
    }

    fn swap(&mut self, c: Candidate) {
        let t = Instant::now();
        let mut new = c.loaded;
        let res = (|| -> Result<(Vec<u8>, Option<Output>)> {
            let state = match self.cur.as_mut() {
                Some(cur) if !self.frozen => cur.save_state().context("old module save_state")?,
                // Frozen (trapped) or first load: start from the last good snapshot.
                _ => self.last_good_state.clone(),
            };
            let first = Self::bring_up(&mut new, &state)?;
            Ok((state, first))
        })();
        match res {
            Ok((state, first)) => {
                let swap_ms = t.elapsed().as_secs_f32() * 1e3;
                let info = new.info.clone();
                let hash = new.hash;
                self.prev = self.cur.replace(new).map(|old| old.module);
                self.last_good_state = state;
                self.generation += 1;
                self.traps_in_a_row = 0;
                self.frozen = false;
                log::info!(
                    "[modules] {}: SWAP generation {} ({} bytes, compile {:.1} ms, instantiate {:.1} ms, swap {:.2} ms, state {} bytes)",
                    self.name,
                    self.generation,
                    c.size,
                    c.compile.as_secs_f64() * 1e3,
                    c.instantiate.as_secs_f64() * 1e3,
                    swap_ms,
                    self.last_good_state.len()
                );
                let generation = self.generation;
                self.set_status(|s| {
                    s.state = ModuleState::Running;
                    s.generation = generation;
                    s.swaps += 1;
                    s.info = Some(info);
                    s.wasm_bytes = c.size;
                    s.hash = hash;
                    s.compile_ms = c.compile.as_secs_f32() * 1e3;
                    s.swap_ms = swap_ms;
                    s.last_error = None;
                });
                self.publish(first.unwrap_or_default(), true);
                if let Some(r) = c.reply {
                    let _ = r.send(Ok(generation));
                }
            }
            Err(e) => {
                let msg = format!("reload rejected, keeping the old module: {e:#}");
                log::error!("[modules] {}: {msg}", self.name);
                self.set_status(|s| s.swap_failures += 1);
                self.error(msg.clone());
                if let Some(r) = c.reply {
                    let _ = r.send(Err(msg));
                }
            }
        }
    }
}

/// Merge queued updates: sum dt, newest frame/time/poses, every event in order.
pub fn coalesce(pending: &mut Option<Update>, u: Update) {
    match pending {
        None => *pending = Some(u),
        Some(p) => {
            p.dt_ms += u.dt_ms;
            p.frame = u.frame;
            p.time_ns = u.time_ns;
            if u.poses.is_some() {
                p.poses = u.poses;
            }
            p.events.extend(u.events);
        }
    }
}
