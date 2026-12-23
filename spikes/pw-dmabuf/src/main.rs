//! pw-dmabuf: phase 0 spike. Zero-copy capture of a Mutter headless virtual
//! monitor (PipeWire DMA-BUF) into Vulkan.
//!
//! Run: `RUST_LOG=info pw-dmabuf [WIDTHxHEIGHT]` (default 2560x1440).
//! Phases: startup (first frame -> frame.png) -> idle fps -> active fps (our own
//! animated window on the virtual monitor) -> live resize -> cleanup.

mod capture;
mod gpu;
mod mutter;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use pipewire as pw;

use capture::{Shared, State, Stats};
use gpu::{Gpu, PixFmt};

const IDLE_SECS: u64 = 6;
const ACTIVE_WARMUP_SECS: u64 = 2;
const ACTIVE_SECS: u64 = 6;
const RESIZE_SECS: u64 = 4;
const RESIZE_TO: (u32, u32) = (1920, 1080);

fn spike_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

pub fn write_png(path: &Path, w: u32, h: u32, stride: usize, bgr: bool, data: &[u8]) -> Result<()> {
    let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
    for y in 0..h as usize {
        let row = &data[y * stride..y * stride + w as usize * 4];
        for px in row.as_chunks::<4>().0 {
            if bgr {
                rgb.extend_from_slice(&[px[2], px[1], px[0]]);
            } else {
                rgb.extend_from_slice(&[px[0], px[1], px[2]]);
            }
        }
    }
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&rgb)?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Startup,
    Idle,
    ActiveWarmup,
    Active,
    Resize,
    Done,
}

struct Report {
    phase: &'static str,
    secs: f64,
    stats: Stats,
}

fn summarize(r: &Report) {
    let s = &r.stats;
    let fps = s.frames as f64 / r.secs;
    let avg = |d: Duration, n: u64| if n == 0 { 0.0 } else { d.as_secs_f64() * 1e3 / n as f64 };
    let consumed = s.explicit_sync_frames + s.implicit_sync_frames;
    println!(
        "[{}] {:.1}s: frames={} ({:.1} fps) empty={} (hdr_corrupt={} size0={} chunk_corrupt={}) superseded={} process_calls={} damage_rects={} full_damage={} \
         imports={} (avg {:.3} ms) cache_hits={} sync avg {:.3} ms, gpu acquire/release avg {:.3} ms max {:.3} ms, \
         explicit={} implicit={} memfd={}",
        r.phase,
        r.secs,
        s.frames,
        fps,
        s.empty,
        s.empty_header_corrupted,
        s.empty_chunk_size0,
        s.empty_chunk_corrupted,
        s.superseded,
        s.process_calls,
        s.damage_rects,
        s.full_damage,
        s.imports,
        avg(s.import_time, s.imports),
        s.cache_hits,
        avg(s.sync_time, consumed),
        avg(s.gpu_time, consumed),
        s.max_gpu_time.as_secs_f64() * 1e3,
        s.explicit_sync_frames,
        s.implicit_sync_frames,
        s.memfd_frames,
    );
}

fn spawn_damage_window(pos: Option<(i32, i32)>, size: (u32, u32)) -> Result<Child> {
    let script = spike_dir().join("damage_window.py");
    let (x, y) = pos.unwrap_or((-1, -1));
    Command::new("python3")
        .arg(script)
        .args([x.to_string(), y.to_string(), size.0.to_string(), size.1.to_string()])
        .spawn()
        .context("spawning damage_window.py")
}

fn parse_size() -> (u32, u32) {
    std::env::args()
        .nth(1)
        .and_then(|a| {
            let (w, h) = a.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or((2560, 1440))
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let size = parse_size();

    // --- Vulkan: what can we import? ---
    let gpu = Gpu::new()?;
    let mut modifiers = HashMap::new();
    for f in PixFmt::ALL {
        let mods = gpu.importable_modifiers(f.vk(), (4096, 4096));
        log::info!(
            "{f:?}/{:?}: {} importable modifiers: {:?}",
            f.vk(),
            mods.len(),
            mods.iter().map(|m| format!("{} planes={}", gpu::modifier_name(m.modifier), m.plane_count)).collect::<Vec<_>>()
        );
        modifiers.insert(f, mods);
    }

    let before = mutter::current_connectors().unwrap_or_default();
    log::info!("connectors before: {before:?}");

    // --- Mutter virtual monitor ---
    let cursor = match std::env::var("CURSOR_MODE").as_deref() {
        Ok("hidden") => mutter::CursorMode::Hidden,
        Ok("metadata") => mutter::CursorMode::Metadata,
        _ => mutter::CursorMode::Embedded,
    };
    log::info!("cursor-mode {cursor:?}");
    let vm = mutter::VirtualMonitor::create(size.0 as i32, size.1 as i32, 1.0, cursor)?;
    let result = run_capture(&vm, gpu, modifiers, size);

    // --- Cleanup (always) ---
    if let Err(e) = vm.stop() {
        log::error!("stopping session: {e:#}");
    }
    std::thread::sleep(Duration::from_millis(500));
    let after = mutter::current_connectors().unwrap_or_default();
    log::info!("connectors after: {after:?}");
    let leaked: Vec<_> = after.iter().filter(|c| !before.contains(c)).collect();
    if leaked.is_empty() {
        println!("cleanup: OK, no virtual monitor left behind");
    } else {
        println!("cleanup: LEAKED connectors {leaked:?}");
    }
    result
}

fn run_capture(
    vm: &mutter::VirtualMonitor,
    gpu: Gpu,
    modifiers: HashMap<PixFmt, Vec<gpu::ModifierInfo>>,
    size: (u32, u32),
) -> Result<()> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;

    let state: Shared = Rc::new(RefCell::new(State::new(gpu, modifiers, size)));
    // A virtual monitor is damage-driven: an idle desktop may send exactly one
    // frame, so grab the very first one.
    state.borrow_mut().png_request = Some(spike_dir().join("frame.png"));
    let stream = pw::stream::StreamRc::new(
        core.clone(),
        "underworld-pw-dmabuf-spike",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )?;

    let (s1, s2, s3) = (state.clone(), state.clone(), state.clone());
    let _listener = stream
        .add_local_listener::<()>()
        .state_changed(|_, _, old, new| log::info!("stream state {old:?} -> {new:?}"))
        .param_changed(move |stream, _, id, param| capture::on_param_changed(stream, &s1, id, param))
        .remove_buffer(move |_, _, buf| capture::on_remove_buffer(&s2, buf))
        .process(move |stream, _| capture::on_process(stream, &s3))
        .register()?;
    capture::connect(&stream, &state, vm.node_id)?;

    // Ctrl-C -> quit the loop so cleanup runs.
    let ml = mainloop.clone();
    let _sigint = mainloop.loop_().add_signal_local(pw::loop_::Signal::INT, move || ml.quit());

    // --- Phase driver ---
    let reports: Rc<RefCell<Vec<Report>>> = Rc::default();
    let phase = Rc::new(Cell::new(Phase::Startup));
    let phase_start = Rc::new(Cell::new(Instant::now()));
    let helper: Rc<RefCell<Option<Child>>> = Rc::default();
    let resize_info: Rc<RefCell<Vec<String>>> = Rc::default();
    let t_resize_req: Rc<Cell<Option<Instant>>> = Rc::default();
    let vm_pos = vm.position();

    let timer = {
        let (state, stream, ml) = (state.clone(), stream.clone(), mainloop.clone());
        let (reports, phase, phase_start, helper) = (reports.clone(), phase.clone(), phase_start.clone(), helper.clone());
        let (resize_info, t_resize_req) = (resize_info.clone(), t_resize_req.clone());
        mainloop.loop_().add_timer(move |_| {
            let elapsed = phase_start.get().elapsed();
            let next = |p: Phase| {
                // Close the running phase's stats.
                let stats = std::mem::take(&mut state.borrow_mut().stats);
                let name = match phase.get() {
                    Phase::Idle => Some("idle"),
                    Phase::Active => Some("active"),
                    Phase::Resize => Some("after-resize"),
                    _ => None,
                };
                if let Some(name) = name {
                    let r = Report { phase: name, secs: elapsed.as_secs_f64(), stats };
                    summarize(&r);
                    reports.borrow_mut().push(r);
                }
                log::info!("phase {:?} -> {p:?}", phase.get());
                phase.set(p);
                phase_start.set(Instant::now());
            };
            match phase.get() {
                Phase::Startup => {
                    if !state.borrow().png_written.is_empty() {
                        log::info!("connectors during capture: {:?}", mutter::current_connectors().unwrap_or_default());
                        next(Phase::Idle);
                    } else if elapsed > Duration::from_secs(10) {
                        log::error!("no frame after 10 s");
                        next(Phase::Done);
                        ml.quit();
                    }
                }
                Phase::Idle if elapsed >= Duration::from_secs(IDLE_SECS) => {
                    match spawn_damage_window(vm_pos, size) {
                        Ok(c) => *helper.borrow_mut() = Some(c),
                        Err(e) => log::error!("{e:#}"),
                    }
                    next(Phase::ActiveWarmup);
                }
                Phase::ActiveWarmup if elapsed >= Duration::from_secs(ACTIVE_WARMUP_SECS) => {
                    next(Phase::Active);
                    state.borrow_mut().png_request = Some(spike_dir().join("frame_active.png"));
                }
                Phase::Active if elapsed >= Duration::from_secs(ACTIVE_SECS) => {
                    if let Some(mut c) = helper.borrow_mut().take() {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                    log::info!("requesting live resize to {}x{}", RESIZE_TO.0, RESIZE_TO.1);
                    let changes_before = state.borrow().format_changes;
                    resize_info.borrow_mut().push(format!("format_changes_before={changes_before}"));
                    t_resize_req.set(Some(Instant::now()));
                    if let Err(e) = capture::request_size(&stream, &state, RESIZE_TO) {
                        log::error!("request_size: {e:#}");
                    }
                    next(Phase::Resize);
                }
                Phase::Resize => {
                    let st = state.borrow();
                    let resized = st.format.is_some_and(|f| (f.width, f.height) == RESIZE_TO);
                    let frames = st.stats.frames;
                    let png_pending = st.png_request.is_some();
                    let have_png = st.png_written.iter().any(|p| p.ends_with("frame_resized.png"));
                    drop(st);
                    if resized && frames > 0 && !png_pending && !have_png {
                        if let Some(t) = t_resize_req.take() {
                            resize_info
                                .borrow_mut()
                                .push(format!("first frame at new size within ~{} ms of request", t.elapsed().as_millis()));
                        }
                        state.borrow_mut().png_request = Some(spike_dir().join("frame_resized.png"));
                    }
                    if elapsed >= Duration::from_secs(RESIZE_SECS) {
                        let st = state.borrow();
                        resize_info.borrow_mut().push(format!(
                            "resized={resized} format_changes_after={} connectors_now={:?}",
                            st.format_changes,
                            mutter::current_connectors().unwrap_or_default()
                        ));
                        drop(st);
                        next(Phase::Done);
                        ml.quit();
                    }
                }
                _ => {}
            }
        })
    };
    timer.update_timer(Some(Duration::from_millis(100)), Some(Duration::from_millis(100)));

    mainloop.run();

    if let Some(mut c) = helper.borrow_mut().take() {
        let _ = c.kill();
        let _ = c.wait();
    }
    let _ = stream.disconnect();
    let st = state.borrow();
    println!("--- summary ---");
    println!("device: {}", st.gpu.device_name);
    if let Some(f) = st.format {
        println!(
            "final format: {:?} (DRM {}) {}x{} modifier={}",
            f.fmt,
            f.fmt.drm_name(),
            f.width,
            f.height,
            f.modifier.map(gpu::modifier_name).unwrap_or_else(|| "none (shm)".into())
        );
    }
    println!("sync buffers param offered: {}", st.sync_offered);
    println!("pngs: {:?}", st.png_written);
    println!("resize: {:?}", resize_info.borrow());
    println!("errors: {:?}", st.errors);
    for r in reports.borrow().iter() {
        summarize(r);
    }
    drop(st);
    state.borrow_mut().clear_cache();
    Ok(())
}
