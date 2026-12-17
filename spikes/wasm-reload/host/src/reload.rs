//! File watcher + compile-off-thread. Never touches the frame thread or the live instance.

use crate::log;
use crate::runtime;
use crate::worker::{Candidate, Msg, ToHost};
use wasmtime::error::Context;
use wasmtime::Result;
use notify::{RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};
use wasmtime::Engine;

/// Quiet time after the last filesystem event before we read the file. rustc/lld writes the
/// .wasm in one go, but editors and `cp` may not; this also coalesces event bursts.
const DEBOUNCE: Duration = Duration::from_millis(30);

/// Read, compile and instantiate. Returns a candidate or a descriptive error.
pub fn load(engine: &Engine, path: &Path) -> Result<Candidate> {
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let c = runtime::compile(engine, &bytes)?;
    let (loaded, instantiate) = runtime::instantiate(engine, &c)?;
    Ok(Candidate { loaded, compile: c.compile, instantiate, size: c.size })
}

pub fn spawn(engine: Engine, path: PathBuf, to_worker: Sender<Msg>, to_host: Sender<ToHost>, initial_hash: u64) -> Result<()> {
    let (ev_tx, ev_rx) = channel();
    let mut watcher = notify::recommended_watcher(ev_tx)?;
    // Watch the directory: cargo replaces the file (hard link / rename), which a file watch loses.
    let dir = path.parent().context("module path has no parent")?.to_path_buf();
    watcher.watch(&dir, RecursiveMode::NonRecursive)?;
    let name = path.file_name().unwrap().to_owned();

    std::thread::Builder::new().name("reload".into()).spawn(move || {
        let _watcher = watcher; // keep alive
        let mut last_hash = initial_hash;
        while let Ok(ev) = ev_rx.recv() {
            let relevant = |e: &notify::Result<notify::Event>| {
                e.as_ref().is_ok_and(|e| e.paths.iter().any(|p| p.file_name() == Some(&name)))
            };
            if !relevant(&ev) {
                continue;
            }
            let t_event = Instant::now();
            // Debounce.
            while let Ok(_) = ev_rx.recv_timeout(DEBOUNCE) {}

            let bytes_hash = std::fs::read(&path).map(|b| {
                use std::hash::{DefaultHasher, Hasher};
                let mut h = DefaultHasher::new();
                h.write(&b);
                h.finish()
            });
            match bytes_hash {
                Ok(h) if h == last_hash => continue, // touched but identical
                Ok(h) => last_hash = h,
                Err(e) => {
                    log!("RELOAD_FAIL", "cannot read module: {e}");
                    continue;
                }
            }
            match load(&engine, &path) {
                Ok(cand) => {
                    log!("LOADED", "detect_to_ready_ms={:.1} compile_ms={:.1} instantiate_ms={:.1}",
                        t_event.elapsed().as_secs_f64() * 1e3, cand.compile.as_secs_f64() * 1e3, cand.instantiate.as_secs_f64() * 1e3);
                    let _ = to_worker.send(Msg::Load(Box::new(cand)));
                }
                Err(e) => {
                    let msg = format!("reload rejected, keeping old module: {e:#}");
                    log!("RELOAD_FAIL", "{msg}");
                    let _ = to_host.send(ToHost::Error(msg));
                }
            }
        }
    })?;
    Ok(())
}
