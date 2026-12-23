//! Underworld host spike: simulated 75 Hz frame loop + wasm module on its own thread + hot reload.
//!
//! usage: underworld-host <module.wasm> [--stop-file PATH] [--duration SECS]

#[path = "../../module/src/proto.rs"]
mod proto;
mod log;
mod reload;
mod runtime;
mod worker;

use proto::*;
use std::collections::HashMap;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use worker::{Msg, Stats, ToHost, Worker};

const PERIOD: Duration = Duration::from_nanos(13_333_333); // 75 Hz
const CLICK_EVERY: u64 = 37; // frames, ~2 clicks/s

/// What the "renderer" has: retained panel display list and scene nodes. Drawing = reading this.
#[derive(Default)]
struct Retained {
    panel: Vec<DrawCmd>,
    nodes: HashMap<u32, NodeUpdate>,
    generation: u64,
}

fn pct(v: &mut [u64], p: f64) -> f64 {
    if v.is_empty() { return 0.0; }
    v.sort_unstable();
    v[((v.len() - 1) as f64 * p) as usize] as f64 / 1e3
}

fn summarize(name: &str, v: &mut Vec<u64>) {
    log!("STAT", "{name} n={} p50_us={:.2} p99_us={:.2} max_us={:.2}", v.len(), pct(v, 0.5), pct(v, 0.99), pct(v, 1.0));
}

fn main() -> wasmtime::Result<()> {
    let mut args = std::env::args().skip(1);
    let wasm = std::path::PathBuf::from(args.next().expect("usage: underworld-host <module.wasm>"));
    let (mut stop_file, mut duration) = (None, None);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--stop-file" => stop_file = args.next(),
            "--duration" => duration = args.next().and_then(|s| s.parse::<f64>().ok()),
            _ => wasmtime::bail!("unknown arg {a}"),
        }
    }

    // ---- startup: a broken initial module is fatal (nothing to fall back to) ----
    let engine = runtime::make_engine()?;
    let cand = reload::load(&engine, &wasm)?;
    let initial_hash = {
        use std::hash::{DefaultHasher, Hasher};
        let mut h = DefaultHasher::new();
        h.write(&std::fs::read(&wasm)?);
        h.finish()
    };
    log!("START", "module={} size={} compile_ms={:.1} instantiate_ms={:.1} rss_kb={}", wasm.display(), cand.size,
        cand.compile.as_secs_f64() * 1e3, cand.instantiate.as_secs_f64() * 1e3, log::rss_kb());

    let (to_worker, worker_rx) = channel::<Msg>();
    let (to_host, from_worker) = channel::<ToHost>();
    let stats = Arc::new(Mutex::new(Stats::default()));
    let worker = Worker::new(engine.clone(), cand.loaded, to_host.clone(), stats.clone());
    let wt = std::thread::Builder::new().name("module".into()).spawn(move || worker.run(worker_rx))?;
    reload::spawn(engine, wasm, to_worker.clone(), to_host, initial_hash)?;

    // ---- frame loop ----
    let mut ret = Retained::default();
    let t0 = Instant::now();
    let mut n: u64 = 0; // frame index; deadline of frame n = t0 + n * PERIOD
    let (mut missed, mut late_1ms, mut max_late, mut frames) = (0u64, 0u64, Duration::ZERO, 0u64);
    let mut clicks_sent = 0u64;
    let mut last_rss_log = Instant::now();
    let mut draws = 0u64;

    loop {
        let deadline = t0 + PERIOD * n as u32;
        let now = Instant::now();
        if deadline > now {
            std::thread::sleep(deadline - now);
        }
        let start = Instant::now();
        let late = start.saturating_duration_since(deadline);
        max_late = max_late.max(late);
        if late > Duration::from_millis(1) { late_1ms += 1; }

        // 1. Send input (never blocks: unbounded channel, worker coalesces).
        let t = n as f32 / 75.0;
        let mut events = Vec::new();
        if n % CLICK_EVERY == CLICK_EVERY - 1 {
            events.push(Event::Click { x: 100.0, y: 100.0 });
            clicks_sent += 1;
        }
        let _ = to_worker.send(Msg::Frame(Input {
            frame: n,
            dt_ms: PERIOD.as_secs_f32() * 1e3,
            controller: Pose { pos: [0.3 * (0.5 * t).sin(), 1.2, -0.5 + 0.3 * (0.5 * t).cos()], rot: [0.0, 0.0, 0.0, 1.0] },
            events,
        }));

        // 2. Take whatever the module has produced so far; keep drawing the old state otherwise.
        let mut changed = false;
        for m in from_worker.try_iter() {
            match m {
                ToHost::Output { generation, out } => {
                    if generation != ret.generation {
                        log!("GEN", "generation={} frame={} late_us={} rss_kb={}", generation, n, late.as_micros(), log::rss_kb());
                        ret.generation = generation;
                    }
                    if let Some(p) = out.panel {
                        ret.panel = p;
                        changed = true;
                        log!("DL", "generation={} frame={} {}", generation, n, describe(&ret.panel));
                    }
                    for nu in out.nodes {
                        ret.nodes.insert(nu.id, nu);
                        changed = true;
                    }
                }
                ToHost::Error(e) => log!("ERROR", "{e}"), // phase 1: shown in VR
            }
        }
        // 3. "Draw": real code re-renders panels only when `changed`.
        if changed {
            draws += 1;
            std::hint::black_box((&ret.panel, &ret.nodes));
        }

        // 4. Deadline accounting: if we overran, count the skipped slots as missed frames.
        frames += 1;
        let end = Instant::now();
        let mut next = n + 1;
        while t0 + PERIOD * next as u32 <= end {
            missed += 1;
            next += 1;
        }
        n = next;

        if last_rss_log.elapsed() >= Duration::from_secs(1) {
            last_rss_log = Instant::now();
            log!("MEM", "rss_kb={}", log::rss_kb());
        }
        let stop = stop_file.as_ref().is_some_and(|p| std::path::Path::new(p).exists())
            || duration.is_some_and(|d| t0.elapsed().as_secs_f64() >= d);
        if stop {
            break;
        }
    }

    let _ = to_worker.send(Msg::Quit);
    let _ = wt.join();
    let mut s = stats.lock().unwrap();
    log!("STAT", "frames={frames} missed={missed} late_over_1ms={late_1ms} max_late_us={} draws={draws} clicks_sent={clicks_sent}", max_late.as_micros());
    summarize("call_unchanged", &mut s.call_unchanged);
    summarize("call_changed", &mut s.call_changed);
    summarize("copy_unchanged", &mut s.copy_unchanged);
    summarize("copy_changed", &mut s.copy_changed);
    summarize("save_state", &mut s.save_state);
    let mut sw = s.swap_ms.clone();
    sw.sort_by(f32::total_cmp);
    log!("STAT", "swaps={} swap_failures={} traps={} rollbacks={} over_budget={} swap_ms_p50={:.2} swap_ms_max={:.2} rss_kb={}",
        s.swaps, s.swap_failures, s.traps, s.rollbacks, s.over_budget,
        sw.get(sw.len() / 2).copied().unwrap_or(0.0), sw.last().copied().unwrap_or(0.0), log::rss_kb());
    Ok(())
}

/// One-line summary of a display list for the log: accent colour (from the 2nd rect) and the
/// first text run (the click counter). The script uses these to track reloads and state.
fn describe(l: &[DrawCmd]) -> String {
    let accent = l.iter().filter_map(|c| if let DrawCmd::Rect { rgba, .. } = c { Some(*rgba) } else { None }).nth(1).unwrap_or(0);
    let text = l.iter().find_map(|c| if let DrawCmd::Text { text, .. } = c { Some(text.as_str()) } else { None }).unwrap_or("");
    format!("cmds={} accent={accent:08x} {}", l.len(), text.replace(' ', "="))
}
