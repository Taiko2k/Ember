//! The module runtime (PLAN 6.3, 12.1): many wasm modules side by side, each on its own worker
//! thread, each loading, reloading, crashing and rolling back on its own.
//!
//! Threads:
//! - frame thread: [`ModuleHost::send_updates`] (never blocks) and [`ModuleHost::drain`];
//!   applies outputs to [`retained::Retained`].
//! - one worker per module (`worker.rs`): owns the live instance.
//! - one loader thread: reads, compiles and instantiates `.wasm` files (on file change or
//!   `ReloadModules`), then hands the candidate to the module's worker.
//! - wasmtime's epoch ticker (1 ms): bounds every call (CPU-time limit, default 250 ms).

pub mod retained;
pub mod runtime;
pub mod status;
pub mod worker;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use underworld_proto::{Capability, Event, ModuleId, Topic, Update};
use wasmtime::Engine;

use status::{ModuleState, ModuleStatus};
use worker::{Candidate, Msg, ToHost, Worker};

/// One module to run.
#[derive(Clone, Debug)]
pub struct ModuleSpec {
    pub name: String,
    pub path: PathBuf,
    /// Capabilities the host grants (the module's requests are intersected with these).
    pub grants: Vec<Capability>,
}

struct Slot {
    id: ModuleId,
    spec: ModuleSpec,
    tx: Sender<Msg>,
    status: Arc<Mutex<ModuleStatus>>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Events waiting for the next update of this module.
    events: Vec<Event>,
    last_update: Option<Instant>,
}

struct LoadReq {
    slot: usize,
    force: bool,
    reply: Option<Sender<std::result::Result<u64, String>>>,
}

pub struct ModuleHost {
    slots: Vec<Slot>,
    rx: Receiver<ToHost>,
    load_tx: Sender<LoadReq>,
    loader: Option<std::thread::JoinHandle<()>>,
    pub deadline_ms: u64,
}

/// Result of a forced reload of one module.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ReloadResult {
    pub name: String,
    pub ok: bool,
    pub generation: Option<u64>,
    pub error: Option<String>,
}

impl ModuleHost {
    /// Starts the workers and loads every module (off-thread; a missing or broken file leaves
    /// the module `NotLoaded` until the file changes).
    pub fn new(specs: Vec<ModuleSpec>, deadline_ms: u64) -> Result<Self> {
        let engine = runtime::make_engine().map_err(|e| anyhow::anyhow!("wasmtime engine: {e:#}"))?;
        let (to_host, rx) = mpsc::channel();
        let mut slots = Vec::new();
        for (i, spec) in specs.into_iter().enumerate() {
            let id = ModuleId(i as u32 + 1);
            let status = Arc::new(Mutex::new(ModuleStatus::new(id.0, &spec.name, &spec.path.display().to_string())));
            let (tx, wrx) = mpsc::channel();
            let w = Worker::new(id, spec.name.clone(), engine.clone(), deadline_ms, to_host.clone(), status.clone());
            let thread = std::thread::Builder::new().name(format!("mod-{}", spec.name)).spawn(move || w.run(wrx))?;
            slots.push(Slot { id, spec, tx, status, thread: Some(thread), events: Vec::new(), last_update: None });
        }
        let (load_tx, load_rx) = mpsc::channel::<LoadReq>();
        let targets: Vec<(ModuleId, ModuleSpec, Sender<Msg>, Arc<Mutex<ModuleStatus>>)> =
            slots.iter().map(|s| (s.id, s.spec.clone(), s.tx.clone(), s.status.clone())).collect();
        let errors = to_host.clone();
        let loader = std::thread::Builder::new()
            .name("mod-loader".into())
            .spawn(move || loader_thread(engine, deadline_ms, targets, load_rx, errors))?;
        let host = ModuleHost { slots, rx, load_tx, loader: Some(loader), deadline_ms };
        for i in 0..host.slots.len() {
            let _ = host.load_tx.send(LoadReq { slot: i, force: true, reply: None });
        }
        Ok(host)
    }

    pub fn ids(&self) -> Vec<(ModuleId, String)> {
        self.slots.iter().map(|s| (s.id, s.spec.name.clone())).collect()
    }

    pub fn name(&self, id: ModuleId) -> &str {
        self.slots.iter().find(|s| s.id == id).map(|s| s.spec.name.as_str()).unwrap_or("?")
    }

    pub fn granted(&self, id: ModuleId, cap: &Capability) -> bool {
        self.slots.iter().find(|s| s.id == id).is_some_and(|s| s.spec.grants.contains(cap))
    }

    fn subscribed(&self, s: &Slot, t: &Topic) -> bool {
        s.status.lock().ok().and_then(|st| st.info.as_ref().map(|i| i.subscriptions.contains(t))).unwrap_or(false)
    }

    /// Queue an event for one module if it subscribed to `topic`.
    pub fn push_subscribed(&mut self, id: ModuleId, topic: Topic, ev: Event) {
        if let Some(i) = self.slots.iter().position(|s| s.id == id) {
            if self.subscribed(&self.slots[i], &topic) {
                self.slots[i].events.push(ev);
            }
        }
    }

    /// Queue an event for one module's next update.
    pub fn push_event(&mut self, id: ModuleId, ev: Event) {
        if let Some(s) = self.slots.iter_mut().find(|s| s.id == id) {
            s.events.push(ev);
        }
    }

    /// Queue an event for every module subscribed to `topic`.
    pub fn broadcast(&mut self, topic: Topic, ev: Event) {
        let subs: Vec<usize> = (0..self.slots.len()).filter(|&i| self.subscribed(&self.slots[i], &topic)).collect();
        for i in subs {
            self.slots[i].events.push(ev.clone());
        }
    }

    /// Once per frame, never blocks. Modules get an update when they have events, or every frame
    /// with `Topic::Frames`; poses only with `Topic::Poses`.
    pub fn send_updates(&mut self, frame: u64, time_ns: u64, poses: underworld_proto::Poses) {
        let now = Instant::now();
        for i in 0..self.slots.len() {
            let every_frame = self.subscribed(&self.slots[i], &Topic::Frames);
            let wants_poses = self.subscribed(&self.slots[i], &Topic::Poses);
            let s = &mut self.slots[i];
            if s.events.is_empty() && !every_frame {
                continue;
            }
            let dt_ms = s.last_update.map(|t| (now - t).as_secs_f32() * 1e3).unwrap_or(0.0);
            s.last_update = Some(now);
            let u = Update { frame, time_ns, dt_ms, poses: wants_poses.then_some(poses), events: std::mem::take(&mut s.events) };
            let _ = s.tx.send(Msg::Update(u));
        }
    }

    pub fn drain(&self) -> Vec<ToHost> {
        self.rx.try_iter().collect()
    }

    /// A file changed on disk (from the watcher). Reloads the module whose `.wasm` it is.
    pub fn file_changed(&self, path: &Path) -> bool {
        let mut hit = false;
        for (i, s) in self.slots.iter().enumerate() {
            if same_file(&s.spec.path, path) {
                let _ = self.load_tx.send(LoadReq { slot: i, force: false, reply: None });
                hit = true;
            }
        }
        hit
    }

    pub fn watched_paths(&self) -> Vec<PathBuf> {
        self.slots.iter().map(|s| s.spec.path.clone()).collect()
    }

    /// Force a reload of every module (even if the file is unchanged) and wait for the swaps,
    /// up to `timeout` in total. Runs on a caller thread (the dev interface), never the frame
    /// thread.
    pub fn reload_all_handle(&self) -> ReloadHandle {
        let mut waits = Vec::new();
        for (i, s) in self.slots.iter().enumerate() {
            let (tx, rx) = mpsc::channel();
            let _ = self.load_tx.send(LoadReq { slot: i, force: true, reply: Some(tx) });
            waits.push((s.spec.name.clone(), rx));
        }
        ReloadHandle { waits }
    }

    pub fn list(&self) -> Vec<ModuleStatus> {
        self.slots.iter().filter_map(|s| s.status.lock().ok().map(|st| st.snapshot())).collect()
    }
}

/// Pending replies of a forced reload; wait for them off the frame thread.
pub struct ReloadHandle {
    waits: Vec<(String, Receiver<std::result::Result<u64, String>>)>,
}

impl ReloadHandle {
    pub fn wait(self, timeout: Duration) -> Vec<ReloadResult> {
        let end = Instant::now() + timeout;
        self.waits
            .into_iter()
            .map(|(name, rx)| match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(Ok(g)) => ReloadResult { name, ok: true, generation: Some(g), error: None },
                Ok(Err(e)) => ReloadResult { name, ok: false, generation: None, error: Some(e) },
                Err(_) => ReloadResult { name, ok: false, generation: None, error: Some("timed out".into()) },
            })
            .collect()
    }
}

impl Drop for ModuleHost {
    fn drop(&mut self) {
        for s in &self.slots {
            let _ = s.tx.send(Msg::Quit);
        }
        for s in &mut self.slots {
            if let Some(t) = s.thread.take() {
                // A worker stuck in a call ends at the next epoch deadline.
                let _ = t.join();
            }
        }
        // Closing the request channel ends the loader.
        let (dead_tx, _) = mpsc::channel();
        self.load_tx = dead_tx;
        if let Some(t) = self.loader.take() {
            let _ = t.join();
        }
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || (a.file_name() == b.file_name() && std::fs::canonicalize(a).ok().zip(std::fs::canonicalize(b).ok()).is_some_and(|(x, y)| x == y))
}

fn loader_thread(
    engine: Engine,
    deadline_ms: u64,
    targets: Vec<(ModuleId, ModuleSpec, Sender<Msg>, Arc<Mutex<ModuleStatus>>)>,
    rx: Receiver<LoadReq>,
    errors: Sender<ToHost>,
) {
    let mut last_hash: HashMap<usize, u64> = HashMap::new();
    while let Ok(req) = rx.recv() {
        let Some((id, spec, tx, status)) = targets.get(req.slot) else { continue };
        let fail = |msg: String, reply: Option<Sender<std::result::Result<u64, String>>>| {
            log::error!("[modules] {}: {msg}", spec.name);
            if let Ok(mut s) = status.lock() {
                s.last_error = Some(msg.clone());
                s.swap_failures += 1;
            }
            let _ = errors.send(ToHost::Error { module: *id, message: msg.clone() });
            if let Some(r) = reply {
                let _ = r.send(Err(msg));
            }
        };
        let bytes = match std::fs::read(&spec.path) {
            Ok(b) => b,
            Err(e) => {
                fail(format!("cannot read {}: {e}", spec.path.display()), req.reply);
                continue;
            }
        };
        let h = runtime::hash_bytes(&bytes);
        if !req.force && last_hash.get(&req.slot) == Some(&h) {
            log::debug!("[modules] {}: file touched but identical, no reload", spec.name);
            continue;
        }
        last_hash.insert(req.slot, h);
        let t = Instant::now();
        let c = match runtime::compile(&engine, &bytes) {
            Ok(c) => c,
            Err(e) => {
                fail(format!("reload rejected, keeping the old module: {e:#}"), req.reply);
                continue;
            }
        };
        let init = underworld_proto::Init { module: Some(*id), name: spec.name.clone(), host_version: env!("CARGO_PKG_VERSION").into() };
        match runtime::instantiate(&engine, &c, &init, deadline_ms) {
            Ok((loaded, inst)) => {
                log::info!(
                    "[modules] {}: loaded {} ({} bytes) in {:.1} ms (compile {:.1} ms), handing over to its worker",
                    spec.name,
                    spec.path.display(),
                    c.size,
                    t.elapsed().as_secs_f64() * 1e3,
                    c.compile.as_secs_f64() * 1e3
                );
                let cand = Candidate { loaded, compile: c.compile, instantiate: inst, size: c.size, reply: req.reply };
                let _ = tx.send(Msg::Load(Box::new(cand)));
            }
            Err(e) => {
                let first = status.lock().map(|s| s.state == ModuleState::NotLoaded).unwrap_or(false);
                let what = if first { "load failed" } else { "reload rejected, keeping the old module" };
                fail(format!("{what}: {e:#}"), req.reply);
            }
        }
    }
}
