//! Phase 0 combined demo: the GNOME dashboard's virtual monitor, imported zero-copy from
//! PipeWire, resampled per window into footprint-sized quad layers of an XR_EXTX_overlay
//! session on Monado, between a projection layer (sky, floor grid) and a second, alpha-blended
//! projection layer (lasers, pointer rings) on top. Controller input drives the desktop
//! pointer through the extension (org.ember.Bridge1).
//!
//! Usage: xr-dashboard [--direct] [--show APP_ID] [--size WxH] [--scale S] [--stream-fps N]
//!                     [--distance M] [--seconds N] [--dump DIR] [--no-system-buttons-ext]
//!                     [--filter KERNEL] [--oversample X] [--corner-radius PX] [--hold-press-ms N]
//!                     [--hold-release-ms N] [--drag-deg D] [--smooth] [--one-euro MINCUT,BETA]
//!                     [--env-dir DIR] [--filter-test [--filter-png FILE] [--direct]]
//!   log: also appended to $XDG_RUNTIME_DIR/xr-dashboard.log
//!   default: org.ember.Bridge1 Hello + OpenDashboard(5120, 2880, 2.0); CloseDashboard at exit.
//!   --direct: Mutter ScreenCast RecordVirtual (2560x1440, scale 1), no extension, no input.
//!   --filter-test: offline kernel comparison, no XR session (writes captures/filter/).
//!   stdin: <Enter> toggles the overlay, "q<Enter>" quits (EOF / /dev/null is ignored).
//!   Ctrl+C / SIGTERM: clean shutdown.

mod bridge;
mod capture;
mod dmabuf;
mod filter;
mod filtertest;
#[allow(dead_code)]
mod info;
mod input;
mod logging;
mod mutter;
mod playspace;
mod pointer;
mod scene;
mod vulkan;
#[allow(dead_code)]
mod xr_util;

use std::collections::HashMap;
use std::ffi::c_void;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use ash::vk;
use glam::{Mat4, Quat, Vec3, Vec4};
use openxr as xr;
use openxr::sys;

use crate::bridge::{Bridge, InputCmd};
use crate::capture::{Capture, Event as CapEvent, Frame};
use crate::dmabuf::{DmaBufPlane, ImportedImage, Importer, PixFmt};
use crate::input::{HANDS, InputEvent};
use crate::scene::{FrameUniforms, Scene};
use ember_env::{DeviceContext, Env, EnvConfig, EnvMode};
use crate::xr_util::{XrSwapchain, acquire, end_frame, image_barrier, pick_format, release};

const NEAR: f32 = 0.05;
const FAR: f32 = 100.0;
const VIEW_TYPE: xr::ViewConfigurationType = xr::ViewConfigurationType::PRIMARY_STEREO;
/// Transparent border inside each window swapchain (px): the runtime's bilinear tap then
/// fades the window edge out instead of cutting it.
const WIN_BORDER: u32 = 2;
/// Recreate window swapchains only when the footprint scale changes by more than this.
const FOOTPRINT_HYSTERESIS: f32 = 0.15;
/// Pointer ring: 12 mm outer diameter. Colour alpha carries the outer radius in mm.
/// Popups sit this far (m) in front of the panel plane.
const POPUP_Z: f32 = 0.003;
/// The lasers layer's window occluders sit this far (m) behind the window plane, so the beam's
/// end at the hit point and the ring (RING_LIFT in front) are in front of them.
const OCCLUDER_BEHIND: f32 = 0.0005;
/// The pointer ring floats this far (m) in front of the window it is on.
const RING_LIFT: f32 = 0.001;
const RING_RADIUS_MM: f32 = 6.0;
/// #FFB86B in linear RGB.
const RING_AMBER: Vec4 = Vec4::new(1.0, 0.479, 0.147, RING_RADIUS_MM);
/// Timestamps: start, after copy+filter, after the sky/floor layer, after the overlay layer.
const TS_COUNT: u32 = 4;
const LASER_NO_HIT_M: f32 = 3.0;

static QUIT: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    QUIT.store(true, Ordering::SeqCst);
}

struct Args {
    direct: bool,
    show: Option<String>,
    size: (u32, u32),
    scale: f64,
    stream_fps: u32,
    distance: f32,
    width_m: f32,
    seconds: Option<f32>,
    dump: Option<PathBuf>,
    system_buttons_ext: bool,
    /// Self-test without controllers: a fixed right-hand aim ray towards the panel.
    fake_aim: bool,
    /// Self-test: set a play-space offset, check the head moved the right way, restore.
    selftest_playspace: bool,
    /// FEATURES 6.7 `click_freeze_time_ms`: hold after a press / after a release.
    hold_press_ms: u64,
    hold_release_ms: u64,
    /// Aim angle away from the held point that starts a drag while the button is held.
    drag_deg: f32,
    /// One Euro filter on the pointer: min cutoff (Hz), beta (Hz per m/s on the panel).
    one_euro: (f64, f64),
    /// Apply the One Euro filter (off by default: the hold covers click jitter and the ring
    /// must sit exactly at the beam's end).
    smooth: bool,
    kernel: filter::Kernel,
    /// Window swapchain px per headset px at the view centre.
    oversample: f32,
    /// Rounded window corners, logical px (0 = square).
    corner_radius: f32,
    filter_test: bool,
    filter_png: Option<PathBuf>,
    /// Directory laid out like crates/ember-env (shaders/ and env-params.toml) whose files are
    /// watched for hot reload. Default: the crate in this repo.
    env_dir: Option<PathBuf>,
}

fn parse_args() -> Result<Args> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let direct = raw.iter().any(|a| a == "--direct");
    let mut a = Args {
        direct,
        show: None,
        size: if direct { (2560, 1440) } else { (2560 * 2, 1440 * 2) },
        scale: if direct { 1.0 } else { 2.0 },
        stream_fps: 60,
        distance: 1.2,
        width_m: 1.6,
        seconds: None,
        dump: None,
        system_buttons_ext: true,
        fake_aim: false,
        selftest_playspace: false,
        hold_press_ms: 200,
        hold_release_ms: 250,
        drag_deg: 4.0,
        one_euro: (1.0, 10.0),
        smooth: false,
        kernel: filter::Kernel::Mitchell,
        oversample: 1.25,
        corner_radius: 8.0,
        filter_test: false,
        filter_png: None,
        env_dir: None,
    };
    let mut it = raw.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--direct" => {}
            "--show" => a.show = Some(it.next().context("--show APP_ID")?),
            "--size" => {
                let s = it.next().context("--size WxH")?;
                let (w, h) = s.split_once('x').context("--size WxH")?;
                a.size = (w.parse()?, h.parse()?);
            }
            "--scale" => a.scale = it.next().context("--scale S")?.parse()?,
            "--stream-fps" => a.stream_fps = it.next().context("--stream-fps N")?.parse()?,
            "--distance" => a.distance = it.next().context("--distance M")?.parse()?,
            "--width-m" => a.width_m = it.next().context("--width-m M")?.parse()?,
            "--seconds" => a.seconds = Some(it.next().context("--seconds N")?.parse()?),
            "--dump" => a.dump = Some(it.next().context("--dump DIR")?.into()),
            "--no-system-buttons-ext" => a.system_buttons_ext = false,
            "--fake-aim" => a.fake_aim = true,
            "--click-freeze-ms" | "--hold-press-ms" => a.hold_press_ms = it.next().context("--hold-press-ms N")?.parse()?,
            "--hold-release-ms" => a.hold_release_ms = it.next().context("--hold-release-ms N")?.parse()?,
            "--drag-deg" => a.drag_deg = it.next().context("--drag-deg D")?.parse()?,
            "--one-euro" => {
                let v = it.next().context("--one-euro MINCUT,BETA")?;
                let (m, b) = v.split_once(',').context("--one-euro MINCUT,BETA")?;
                a.one_euro = (m.parse()?, b.parse()?);
                a.smooth = true;
            }
            "--smooth" => a.smooth = true,
            "--filter" => a.kernel = filter::Kernel::parse(&it.next().context("--filter KERNEL")?)?,
            "--oversample" => a.oversample = it.next().context("--oversample X")?.parse()?,
            "--corner-radius" => a.corner_radius = it.next().context("--corner-radius PX")?.parse()?,
            "--env-dir" => a.env_dir = Some(it.next().context("--env-dir DIR")?.into()),
            "--filter-test" => a.filter_test = true,
            "--filter-png" => a.filter_png = Some(it.next().context("--filter-png FILE")?.into()),
            "--selftest-playspace" => a.selftest_playspace = true,
            "-h" | "--help" => {
                println!("{}", include_str!("main.rs").lines().take(19).map(|l| l.trim_start_matches("//!")).collect::<Vec<_>>().join("\n"));
                std::process::exit(0);
            }
            other => bail!("unknown argument {other}"),
        }
    }
    if a.filter_test && a.direct {
        a.size = (2560, 1440);
    } else if a.filter_test {
        a.size = (2560 * 2, 1440 * 2);
    }
    if a.direct && a.show.is_some() {
        bail!("--show needs the extension path (not --direct)");
    }
    Ok(a)
}

/// Where the virtual monitor comes from; closed in Drop so every exit path cleans up.
enum Dashboard {
    Bridge(Bridge),
    Direct(mutter::DirectMonitor),
}

impl Dashboard {
    fn close(&mut self) {
        let r = match self {
            Dashboard::Bridge(b) => b.close_dashboard(),
            Dashboard::Direct(d) => d.stop(),
        };
        if let Err(e) = r {
            log::error!("closing the dashboard: {e:#}");
        }
    }
}

struct DashboardGuard(Option<Dashboard>);
impl Drop for DashboardGuard {
    fn drop(&mut self) {
        if let Some(mut d) = self.0.take() {
            d.close();
        }
    }
}

#[derive(Default)]
struct Stats {
    frames: u32,
    hidden: u32,
    cpu_ms: Vec<f32>,
    gpu_ms: Vec<f32>,
    wait_ms: Vec<f32>,
    period_ms: f32,
    copies: u32,
    filtered: u32,
    filter_ms: Vec<f32>,
    scene_ms: Vec<f32>,
    overlay_ms: Vec<f32>,
    imports: u32,
    imports_total: u64,
    received_at_last: u64,
    superseded_at_last: u64,
    empty_at_last: u64,
}

fn summary(v: &[f32]) -> String {
    if v.is_empty() {
        return "-".into();
    }
    let max = v.iter().copied().fold(0.0, f32::max);
    let avg = v.iter().sum::<f32>() / v.len() as f32;
    format!("avg {avg:.3} max {max:.3}")
}

struct Cached {
    img: ImportedImage,
    acquire: Option<vk::Semaphore>,
    release: Option<vk::Semaphore>,
}

/// Our copy of the latest stream frame: the filter's source (kept so a footprint change can
/// refilter without waiting for a new frame).
struct StreamCopy {
    img: filter::GpuImage,
    fmt: PixFmt,
}

/// One window's quad layer: a footprint-sized swapchain. Its capacity is rounded up; the used
/// part (content + border) is the sub-image.
struct WinSurface {
    sc: XrSwapchain,
    cap: vk::Extent2D,
    /// Content size in swapchain px (without the border).
    out: (u32, u32),
    /// The window in monitor logical px.
    rect: bridge::WinRect,
    rect_src: [f32; 4],
    /// Has a released image (may be submitted).
    ready: bool,
    dirty: bool,
    acquired: Option<usize>,
}

/// What a submitted frame still has to clean up after its fence.
struct InFlightCopy {
    frame: Frame,
    temp_sem: Option<vk::Semaphore>,
}

fn main() {
    logging::init();
    if let Err(e) = real_main() {
        log::error!("FATAL: {e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let args = parse_args()?;
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
    }
    capture::MAX_FPS.store(args.stream_fps, Ordering::Relaxed);
    if args.filter_test {
        // Offline: standalone Vulkan, no OpenXR at all. The pattern is drawn at 5120x2880
        // (GNOME scale 2); --direct adds one RecordVirtual frame (2560x1440).
        let pattern = (2560 * 2, 1440 * 2);
        if args.direct {
            log::info!("--filter-test: pattern {pattern:?} + one Mutter RecordVirtual frame {:?}", args.size);
        }
        return filtertest::run(pattern, args.filter_png.as_deref(), args.direct.then_some(args.size), args.corner_radius, 2.0);
    }
    log::info!(
        "xr-dashboard: mode={} stream {}x{} scale {} maxfps {}",
        if args.direct { "--direct (Mutter RecordVirtual, no input)" } else { "extension org.ember.Bridge1" },
        args.size.0,
        args.size.1,
        args.scale,
        args.stream_fps
    );

    // ------------------------------------------------------------ D-Bus: approval first
    let conn = zbus::blocking::Connection::session().context("session bus")?;
    let bridge = if args.direct {
        None
    } else {
        let b = Bridge::new(&conn);
        b.hello()?;
        b.spawn_signal_logger();
        Some(b)
    };
    let connectors_before = mutter::current_connectors(&conn).unwrap_or_default();
    log::info!("display connectors before: {connectors_before:?}");

    let result = run(&args, &conn, bridge);

    // Cleanup check: the virtual monitor must be gone.
    std::thread::sleep(Duration::from_millis(500));
    let after = mutter::current_connectors(&conn).unwrap_or_default();
    let leaked: Vec<_> = after.iter().filter(|c| !connectors_before.contains(c)).collect();
    if leaked.is_empty() {
        log::info!("cleanup: OK, no virtual monitor left behind (connectors {after:?})");
    } else {
        log::error!("cleanup: virtual monitor still present: {leaked:?}");
    }
    if let Err(e) = &result {
        log::error!("exiting with error: {e:#}");
    }
    log::info!(
        "exit. Vulkan validation: {} errors, {} warnings",
        vulkan::VALIDATION_ERRORS.load(Ordering::Relaxed),
        vulkan::VALIDATION_WARNINGS.load(Ordering::Relaxed)
    );
    result
}

fn run(args: &Args, conn: &zbus::blocking::Connection, bridge: Option<Bridge>) -> Result<()> {
    // ------------------------------------------------------------ OpenXR instance
    let entry = unsafe { xr::Entry::load()? };
    let ext_list = info::runtime_extensions(&entry)?;
    let has_ext = |n: &str| ext_list.iter().any(|(e, _)| e == n);
    let available = entry.enumerate_extensions()?;
    if !available.khr_vulkan_enable2 || !available.extx_overlay {
        bail!("runtime lacks XR_KHR_vulkan_enable2 or XR_EXTX_overlay");
    }
    let mut required = xr::ExtensionSet::default();
    required.khr_vulkan_enable2 = true;
    required.extx_overlay = true;
    required.khr_composition_layer_depth = available.khr_composition_layer_depth;
    required.khr_generic_controller = available.khr_generic_controller;
    let system_buttons = args.system_buttons_ext && has_ext("XR_MNDX_system_buttons");
    if system_buttons {
        required.other.push(b"XR_MNDX_system_buttons\0".to_vec());
    }
    log::info!(
        "extensions: depth={} khr_generic_controller={} XR_MNDX_system_buttons={} (available: {})",
        required.khr_composition_layer_depth,
        required.khr_generic_controller,
        system_buttons,
        has_ext("XR_MNDX_system_buttons")
    );
    let use_depth = required.khr_composition_layer_depth;
    let instance = xr_util::create_instance(&entry, &required)?;
    let system = xr_util::wait_for_system(&instance)?;
    info::print_system(&instance, system)?;

    // ------------------------------------------------------------ Vulkan via OpenXR (one device)
    let mut vkc = vulkan::VkContext::new(&instance, system)?;
    let device = vkc.device.clone();
    let importer = Importer::new(&vkc);
    let mut modifiers = HashMap::new();
    for f in PixFmt::ALL {
        let m = importer.importable_modifiers(f.vk(), args.size);
        log::info!("{f:?}: {} importable modifiers {:?}", m.len(), m.iter().map(|x| format!("{:#x}/{}p", x.modifier, x.plane_count)).collect::<Vec<_>>());
        modifiers.insert(f, m);
    }

    // ------------------------------------------------------------ input actions (before session attach)
    let mut input = input::Input::new(&instance)?;

    // ------------------------------------------------------------ overlay session
    let (session, mut frame_waiter, mut frame_stream) = xr_util::create_overlay_session(&instance, system, &vkc)?;
    input.attach(&session)?;
    let spaces = session.enumerate_reference_spaces()?;
    let (space_type, offset_y) = if spaces.contains(&xr::ReferenceSpaceType::STAGE) {
        (xr::ReferenceSpaceType::STAGE, 0.0)
    } else if spaces.contains(&xr::ReferenceSpaceType::LOCAL_FLOOR) {
        (xr::ReferenceSpaceType::LOCAL_FLOOR, 0.0)
    } else {
        (xr::ReferenceSpaceType::LOCAL, -1.6)
    };
    log::info!("reference space {space_type:?}");
    let space = session.create_reference_space(
        space_type,
        xr::Posef { orientation: xr::Quaternionf::IDENTITY, position: xr::Vector3f { x: 0.0, y: offset_y, z: 0.0 } },
    )?;
    let view_space = session.create_reference_space(xr::ReferenceSpaceType::VIEW, xr::Posef::IDENTITY)?;

    // ------------------------------------------------------------ projection swapchains
    let formats = session.enumerate_swapchain_formats()?;
    let color_format = pick_format(&formats, &[vk::Format::R8G8B8A8_SRGB, vk::Format::B8G8R8A8_SRGB])
        .context("no sRGB color swapchain format")?;
    let depth_format = pick_format(&formats, &[vk::Format::D32_SFLOAT, vk::Format::D16_UNORM]).unwrap_or(vk::Format::D32_SFLOAT);
    let view_cfg = instance.enumerate_view_configuration_views(system, VIEW_TYPE)?;
    let eye_extent = vk::Extent2D {
        width: view_cfg[0].recommended_image_rect_width,
        height: view_cfg[0].recommended_image_rect_height,
    };
    log::info!("eye {}x{}, color {color_format:?}, depth {depth_format:?} (submitted: {use_depth})", eye_extent.width, eye_extent.height);
    let color_sc = XrSwapchain::new(
        &session, &device, color_format, eye_extent, 2,
        xr::SwapchainUsageFlags::COLOR_ATTACHMENT | xr::SwapchainUsageFlags::TRANSFER_SRC,
        xr::SwapchainCreateFlags::EMPTY, vk::ImageAspectFlags::COLOR,
    )?;
    let depth_sc = XrSwapchain::new(
        &session, &device, depth_format, eye_extent, 2,
        xr::SwapchainUsageFlags::DEPTH_STENCIL_ATTACHMENT,
        xr::SwapchainCreateFlags::EMPTY, vk::ImageAspectFlags::DEPTH,
    )?;
    // Second projection layer, composited after the window quads: lasers and pointer rings.
    let overlay_sc = XrSwapchain::new(
        &session, &device, color_format, eye_extent, 2,
        xr::SwapchainUsageFlags::COLOR_ATTACHMENT | xr::SwapchainUsageFlags::SAMPLED,
        xr::SwapchainCreateFlags::EMPTY, vk::ImageAspectFlags::COLOR,
    )?;
    // Depth buffer of the lasers layer (not submitted): window rectangles are drawn into it first
    // so beams and rings behind a window are hidden.
    let overlay_depth_sc = XrSwapchain::new(
        &session, &device, depth_format, eye_extent, 2,
        xr::SwapchainUsageFlags::DEPTH_STENCIL_ATTACHMENT,
        xr::SwapchainCreateFlags::EMPTY, vk::ImageAspectFlags::DEPTH,
    )?;
    // Window quads: footprint-sized, filtered by our own shader (see filter.rs).
    let win_format = pick_format(&formats, &[vk::Format::R8G8B8A8_SRGB, vk::Format::B8G8R8A8_SRGB]).context("no sRGB quad format")?;
    let px_per_tan_center = |fov: xr::Fovf| filter::px_per_tan(eye_extent.width, fov);

    // ------------------------------------------------------------ command recording
    let cmd_pool = unsafe {
        device.create_command_pool(
            &vk::CommandPoolCreateInfo::default()
                .queue_family_index(vkc.queue_family)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
            None,
        )?
    };
    let cmd = unsafe {
        device.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default().command_pool(cmd_pool).command_buffer_count(1),
        )?[0]
    };
    let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None)? };
    let query_pool = unsafe {
        device.create_query_pool(&vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::TIMESTAMP).query_count(TS_COUNT), None)?
    };
    let scene = Scene::new(&vkc, color_format, depth_format)?;
    let env_dir = args.env_dir.clone().unwrap_or_else(|| PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../crates/ember-env")));
    let mut env_cfg = EnvConfig::new(color_format, depth_format);
    env_cfg.view_count = 2;
    env_cfg.reverse_z = false;
    env_cfg.shader_dir = Some(env_dir.join("shaders"));
    env_cfg.params_path = Some(env_dir.join("env-params.toml"));
    log::info!("[env] dir {} (shaders/ and env-params.toml are watched, hot reload about once a second)", env_dir.display());
    let t_env = Instant::now();
    let mut env = Env::new(
        &DeviceContext {
            instance: vkc.instance.clone(),
            physical_device: vkc.physical_device,
            device: vkc.device.clone(),
            queue: vkc.queue,
            queue_family_index: vkc.queue_family,
        },
        env_cfg,
    )
    .map_err(|e| anyhow::anyhow!("ember-env: {e}"))?;
    log::info!("[env] ready in {:.2} s (bakes included)", t_env.elapsed().as_secs_f32());
    if let Some(e) = env.last_error() {
        log::error!("[env] override files at startup: {e} (built-in version in use)");
    }
    env.set_mode(EnvMode::Home);
    log::info!("[env] mode Home (no main-session visibility event yet: assuming Ember is alone)");
    let mut last_env_poll = Instant::now();
    let mut downsampler = filter::Downsampler::new(&vkc, win_format)?;
    log::info!(
        "[filter] kernel {:?}, oversample {:.2}, corner radius {} logical px, border {WIN_BORDER} px, footprint hysteresis {:.0} %",
        args.kernel, args.oversample, args.corner_radius, FOOTPRINT_HYSTERESIS * 100.0
    );

    // ------------------------------------------------------------ dashboard + stream
    let mut dash = DashboardGuard(None);
    let node_id = match &bridge {
        Some(b) => {
            let node = b.open_dashboard(args.size.0 as i32, args.size.1 as i32, args.scale)?;
            dash.0 = Some(Dashboard::Bridge(b.clone()));
            node
        }
        None => {
            let d = mutter::DirectMonitor::create(conn, mutter::CursorMode::Hidden)?;
            let node = d.node_id;
            dash.0 = Some(Dashboard::Direct(d));
            node
        }
    };
    let mut capture = Capture::start(node_id, args.size, modifiers, importer.opaque_fd_timeline_ok)?;
    let pointer_tx: Option<mpsc::Sender<InputCmd>> = bridge.as_ref().map(|b| b.spawn_input_worker());
    // Logical size of the dashboard monitor (input mapping); refined from GetLayout.
    let mut logical = (args.size.0 as f64 / args.scale, args.size.1 as f64 / args.scale);
    let mut layout_checked = false;

    // ------------------------------------------------------------ stdin
    let (stdin_tx, stdin_rx) = mpsc::channel::<bool>(); // true = quit
    std::thread::spawn(move || {
        let mut line = String::new();
        loop {
            line.clear();
            match std::io::stdin().read_line(&mut line) {
                Ok(0) | Err(_) => break, // EOF (/dev/null under Envision): no toggles, no exit
                Ok(_) => {
                    if stdin_tx.send(line.trim() == "q").is_err() {
                        break;
                    }
                }
            }
        }
    });

    // ------------------------------------------------------------ main loop state
    let mut cache: HashMap<u64, Cached> = HashMap::new();
    let mut stream_copy: Option<StreamCopy> = None;
    let mut surfaces: Vec<WinSurface> = Vec::new();
    let mut footprint = filter::Footprint { oversample: args.oversample, hysteresis: FOOTPRINT_HYSTERESIS, scale: None };
    let mut px_per_tan: Option<f32> = None;
    let mut has_content = false;
    let mut panel_pose: Option<(Vec3, Quat)> = None;
    let mut place_pending = true;
    // The panel keeps the monitor's aspect; 1 logical px has the same metres on every window.
    let panel_size = |logical: (f64, f64)| -> (f32, f32) { (args.width_m, args.width_m * (logical.1 / logical.0) as f32) };
    // The dashboard toggle (system button / Enter): window quads and their input only.
    let mut visible = true;
    // XR_EXTX_overlay: is another app (the main session) visible? Decides Home / OverGame.
    let mut running = false;
    let mut focused = false;
    let mut exit_requested = false;
    let mut event_buf = xr::EventDataBuffer::new();
    let start = Instant::now();
    let mut last_stats = Instant::now();
    let mut stats = Stats::default();
    let mut active_hand = 1usize;
    let mut pressed_by: Option<usize> = None;
    let mut last_motion: Option<(f64, f64)> = None;
    let mut scroll_acc = 0.0f64;
    let mut dump_panel = args.dump.clone();
    let mut dump_eyes = args.dump.clone();
    let mut first_content_at: Option<Instant> = None;
    let mut logged_first_layers = false;
    let mut implicit_warned = false;
    if let Some(d) = &args.dump {
        std::fs::create_dir_all(d)?;
    }
    let eye_dump_bytes = eye_extent.width as u64 * eye_extent.height as u64 * 4 * 2;
    let (eye_buf, eye_mem, eye_ptr) = vkc.host_buffer(eye_dump_bytes, vk::BufferUsageFlags::TRANSFER_DST)?;
    let (ov_buf, ov_mem, ov_ptr) = vkc.host_buffer(eye_dump_bytes, vk::BufferUsageFlags::TRANSFER_DST)?;
    let mut panel_dump: Option<(vk::Buffer, vk::DeviceMemory, *mut u8, vk::Extent2D)> = None;
    let mut input_events: Vec<InputEvent> = Vec::new();
    let mut last_profile_refresh = Instant::now();
    let mut last_frame_time = Instant::now();
    let mut last_win_count = -2i64;
    let mut hold = pointer::ClickHold::new(pointer::HoldCfg {
        after_press: args.hold_press_ms as f64 / 1e3,
        after_release: args.hold_release_ms as f64 / 1e3,
        drag_deg: args.drag_deg,
    });
    let mut euro = pointer::OneEuro::new(args.one_euro.0, args.one_euro.1);
    let mut euro_owner: Option<usize> = None;
    let mut last_sent: Option<pointer::Hit> = None;
    log::info!(
        "[pointer] hold {} ms after a press, {} ms after a release; drag starts beyond {:.1} deg while held; smoothing {} (One Euro min_cutoff {:.2} Hz, beta {:.1} Hz per m/s, d_cutoff 1 Hz, on the hit point in panel metres; enable with --smooth)",
        args.hold_press_ms, args.hold_release_ms, args.drag_deg, if args.smooth { "ON" } else { "off" }, args.one_euro.0, args.one_euro.1
    );
    let mut logged_first_received = false;
    let mut show = ShowState::default();
    let mut ps = playspace_init(args);
    let mut grab = GestureState::default();
    let mut selftest = SelfTest::default();

    log::info!("running. Toggle the overlay with the menu/system button or <Enter> on stdin; Ctrl+C quits.");

    'main: loop {
        // ---- quit / stdin
        let mut quit = QUIT.load(Ordering::SeqCst) || args.seconds.is_some_and(|s| start.elapsed().as_secs_f32() > s);
        let mut toggle_requests: Vec<String> = Vec::new();
        while let Ok(q) = stdin_rx.try_recv() {
            if q {
                quit = true;
            } else {
                toggle_requests.push("stdin <Enter>".into());
            }
        }
        if quit && !exit_requested {
            exit_requested = true;
            log::info!("shutting down (signal/stdin/--seconds)");
            if running {
                session.request_exit()?;
            } else {
                break 'main;
            }
        }

        // ---- stream events (nothing is in flight here: every frame waits on its fence)
        while let Ok(ev) = capture.events.try_recv() {
            match ev {
                CapEvent::Format(n) => log::info!("stream format {}x{} {:?}", n.width, n.height, n.fmt),
                CapEvent::Forget(serial) => {
                    if let Some(c) = cache.remove(&serial) {
                        drop_cached(&importer, c);
                    }
                }
                CapEvent::StreamError(e) => log::error!("stream error: {e}"),
            }
        }

        // ---- OpenXR events
        while let Some(event) = instance.poll_event(&mut event_buf)? {
            use xr::Event::*;
            match event {
                SessionStateChanged(e) => {
                    log::info!("session state -> {:?}", e.state());
                    focused = e.state() == xr::SessionState::FOCUSED;
                    match e.state() {
                        xr::SessionState::READY => {
                            session.begin(VIEW_TYPE)?;
                            running = true;
                        }
                        xr::SessionState::STOPPING => {
                            session.end()?;
                            running = false;
                        }
                        xr::SessionState::EXITING | xr::SessionState::LOSS_PENDING => break 'main,
                        _ => {}
                    }
                }
                InteractionProfileChanged(_) => {
                    log::info!("[profile] XrEventDataInteractionProfileChanged");
                    input.refresh_profiles(&session, true);
                }
                MainSessionVisibilityChangedEXTX(e) => {
                    let main_visible = e.visible();
                    let mode = if main_visible { EnvMode::OverGame } else { EnvMode::Home };
                    env.set_mode(mode);
                    log::info!(
                        "main session visible: {} (flags {:?}) -> env mode {mode:?}: {}; dashboard {}",
                        e.visible(),
                        e.flags(),
                        if main_visible { "another app is in front, sky/floor not drawn" } else { "Ember alone, sky/floor drawn" },
                        if visible { "shown" } else { "hidden" }
                    );
                }
                InstanceLossPending(_) => break 'main,
                EventsLost(e) => log::warn!("lost {} events", e.lost_event_count()),
                _ => {}
            }
        }
        if !running {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        // Some runtimes only report profiles via polling; cheap, so re-check every 2 s.
        if last_profile_refresh.elapsed() > Duration::from_secs(2) {
            last_profile_refresh = Instant::now();
            input.refresh_profiles(&session, false);
        }

        // ---- frame
        let t_wait = Instant::now();
        let fs = frame_waiter.wait()?;
        let wait_ms = t_wait.elapsed().as_secs_f32() * 1e3;
        let t_cpu = Instant::now();
        frame_stream.begin()?;
        stats.period_ms = fs.predicted_display_period.as_nanos() as f32 / 1e6;
        let dt = last_frame_time.elapsed().as_secs_f64().min(0.1);
        last_frame_time = Instant::now();

        // ---- input
        input_events.clear();
        let mut hands = if focused {
            input.sync(&session, &space, fs.predicted_display_time, &mut input_events)?
        } else {
            [input::HandState::default(); 2]
        };
        if let (true, None, Some((c, r))) = (args.fake_aim, hands[1].aim, panel_pose) {
            // From 25 cm right / 35 cm below / 60 cm in front of the panel centre's normal axis,
            // towards the point 30 % from the left and 40 % from the top of the panel.
            let (w, h) = panel_size(logical);
            let target = c + r * Vec3::new((0.3 - 0.5) * w, (0.5 - 0.4) * h, 0.0);
            let origin = c + r * Vec3::new(0.25, -0.35, 0.6);
            let rot = Quat::from_rotation_arc(Vec3::NEG_Z, (target - origin).normalize());
            hands[1].aim = Some(xr::Posef {
                orientation: xr::Quaternionf { x: rot.x, y: rot.y, z: rot.z, w: rot.w },
                position: xr::Vector3f { x: origin.x, y: origin.y, z: origin.z },
            });
        }
        for ev in &input_events {
            if let InputEvent::Menu { hand, pressed: true } = ev {
                toggle_requests.push(format!("OpenXR action 'menu' hand={} profile={}", HANDS[*hand], input.profiles[*hand]));
            }
        }
        if let Some(src) = toggle_requests.first() {
            // Whichever source arrives first toggles; several in one frame count once.
            visible = !visible;
            log::info!(
                "TOGGLE by {src} -> dashboard {} (env mode {:?}: {})",
                if visible { "SHOWN" } else { "HIDDEN" },
                env.mode(),
                match (env.mode(), visible) {
                    (EnvMode::Home, _) => "sky, floor and lasers stay",
                    (EnvMode::OverGame, true) => "dashboard and lasers over the game",
                    (EnvMode::OverGame, false) => "nothing of Ember is drawn",
                }
            );
            if toggle_requests.len() > 1 {
                log::info!("  (also fired this frame: {:?})", &toggle_requests[1..]);
            }
            if visible {
                place_pending = true;
            } else if let (Some(h), Some(tx)) = (pressed_by.take(), &pointer_tx) {
                let _ = tx.send(InputCmd::Button(1, false));
                log::info!("released left button held by {} (overlay hidden)", HANDS[h]);
            }
        }

        // ---- head pose: place the panel 1 m in front (yaw only) at start / on show
        if place_pending {
            if let Ok(loc) = view_space.locate(&space, fs.predicted_display_time) {
                let ok = xr::SpaceLocationFlags::POSITION_VALID | xr::SpaceLocationFlags::ORIENTATION_VALID;
                if loc.location_flags.contains(ok) {
                    let head = to_vec3(loc.pose.position);
                    let fwd = to_quat(loc.pose.orientation) * Vec3::NEG_Z;
                    let flat = Vec3::new(fwd.x, 0.0, fwd.z);
                    let flat = if flat.length() < 1e-3 { Vec3::NEG_Z } else { flat.normalize() };
                    let yaw = (-flat.x).atan2(-flat.z);
                    let pos = head + flat * args.distance;
                    panel_pose = Some((pos, Quat::from_rotation_y(yaw)));
                    place_pending = false;
                    log::info!("panel placed at ({:.2}, {:.2}, {:.2}) yaw {:.0} deg", pos.x, pos.y, pos.z, yaw.to_degrees());
                }
            }
        }

        // ---- lasers + pointer mapping
        let now = start.elapsed().as_secs_f64();
        let win_rects: Vec<bridge::WinRect> = bridge.as_ref().map(|b| b.state.rects.lock().unwrap().clone()).unwrap_or_default();
        if let Some(m) = bridge.as_ref().and_then(|b| *b.state.monitor.lock().unwrap()) {
            logical = m;
        }
        // Crop to the windows once the layout lists some; otherwise (empty, unknown, --direct) the whole panel.
        let crop = !win_rects.is_empty();
        let (pw_m, ph_m) = panel_size(logical);
        // Panel-local metres <-> logical px <-> world.
        let to_px = |l: (f32, f32)| (((l.0 / pw_m + 0.5) as f64) * logical.0, ((0.5 - l.1 / ph_m) as f64) * logical.1);
        let mut beams: Vec<(Mat4, Vec4)> = Vec::new();
        let mut rings: Vec<(Mat4, Vec4)> = Vec::new();
        // Raw hit per hand: (logical px, world point, panel-local metres).
        let mut raw: [Option<(pointer::Hit, (f32, f32))>; 2] = [None, None];
        let mut rays: [Option<(Vec3, Vec3)>; 2] = [None, None];
        for h in 0..2 {
            let Some(aim) = hands[h].aim else { continue };
            let origin = to_vec3(aim.position);
            let dir = to_quat(aim.orientation) * Vec3::NEG_Z;
            rays[h] = Some((origin, dir));
            let mut len = LASER_NO_HIT_M;
            if let (Some((c, r)), true) = (panel_pose, visible && has_content) {
                let n = r * Vec3::Z;
                let denom = dir.dot(n);
                if denom < -1e-4 {
                    let t = (c - origin).dot(n) / denom;
                    if t > 0.0 {
                        let p = origin + dir * t;
                        let local = r.inverse() * (p - c);
                        let lp = to_px((local.x, local.y));
                        let inside = (0.0..=logical.0).contains(&lp.0) && (0.0..=logical.1).contains(&lp.1);
                        if inside && (!crop || win_rects.iter().any(|r| r.contains(lp))) {
                            len = t; // the beam ends at the hit point
                            raw[h] = Some((pointer::Hit { px: lp, world: p }, (local.x, local.y)));
                        }
                    }
                }
            }
            let mid = origin + dir * (len * 0.5);
            let rot = Quat::from_rotation_arc(Vec3::NEG_Z, dir);
            let color = match (h, raw[h].is_some()) {
                (0, false) => Vec4::new(0.9, 0.55, 0.15, 1.0),
                (0, true) => Vec4::new(1.0, 0.8, 0.4, 1.0),
                (_, false) => Vec4::new(0.2, 0.7, 1.0, 1.0),
                (_, true) => Vec4::new(0.7, 0.95, 1.0, 1.0),
            };
            beams.push((Mat4::from_scale_rotation_translation(Vec3::new(0.0015, 0.0015, len * 0.5), rot, mid), color));
            if raw[h].is_none() {
                let end = origin + dir * len;
                beams.push((Mat4::from_scale_rotation_translation(Vec3::splat(0.005), rot, end), color));
            }
        }
        let hits: [Option<(f64, f64)>; 2] = [raw[0].map(|r| r.0.px), raw[1].map(|r| r.0.px)];

        // One pointer owns the desktop cursor: the hand holding a button, else the active hand,
        // else whichever hand points at the panel.
        let owner = pressed_by.or(grab.right_down).unwrap_or(if hits[active_hand].is_some() || hold.active() { active_hand } else { 1 - active_hand });
        if euro_owner != Some(owner) || raw[owner].is_none() {
            euro.reset();
        }
        euro_owner = raw[owner].map(|_| owner);
        // Hit of the owner: raw by default, One Euro filtered (panel metres) with --smooth.
        let smooth = |euro: &mut pointer::OneEuro, h: usize| -> Option<pointer::Hit> {
            if !args.smooth {
                // Unsmoothed: the hit the beam ends on, this frame.
                return raw[h].map(|r| r.0);
            }
            let (_, l) = raw[h]?;
            let f = euro.filter(now, [l.0 as f64, l.1 as f64]);
            let (c, r) = panel_pose?;
            let lf = (f[0] as f32, f[1] as f32);
            Some(pointer::Hit { px: to_px(lf), world: c + r * Vec3::new(lf.0, lf.1, 0.0) })
        };
        let live = smooth(&mut euro, owner);
        let send = |c: InputCmd| {
            if let Some(tx) = &pointer_tx {
                let _ = tx.send(c);
            }
        };
        let was_holding = hold.active();
        hold.update(now, rays[owner], live);

        if visible {
            for ev in &input_events {
                if let InputEvent::Select { hand, pressed } = *ev {
                    if pressed {
                        if pressed_by.is_some() || grab.right_down.is_some() {
                            continue;
                        }
                        // A press during a hold lands on the held point even if the aim jerked off.
                        let hand_live = if hand == owner { live } else { raw[hand].map(|r| r.0) };
                        if hand_live.is_none() && !(hold.active() && hand == owner) {
                            continue;
                        }
                        let Some(at) = hold.press(now, hand_live) else { continue };
                        active_hand = hand;
                        if last_motion != Some(at.px) {
                            send(InputCmd::Motion(at.px.0, at.px.1));
                            last_motion = Some(at.px);
                        }
                        last_sent = Some(at);
                        send(InputCmd::Button(1, true));
                        pressed_by = Some(hand);
                        log::info!("[pointer] left button DOWN at ({:.0}, {:.0}) by {}", at.px.0, at.px.1, HANDS[hand]);
                    } else if pressed_by == Some(hand) {
                        send(InputCmd::Button(1, false));
                        pressed_by = None;
                        hold.release(now, last_sent);
                        log::info!("[pointer] left button UP by {}", HANDS[hand]);
                    }
                }
            }
            let sent = hold.update(now, rays[owner], live);
            if was_holding && !hold.active() {
                if let Some(p) = sent {
                    log::info!("[hold] now following the aim again, sending ({:.0}, {:.0})", p.px.0, p.px.1);
                }
            }
            if let Some(pos) = sent {
                if pressed_by.is_none() && hits[owner].is_some() {
                    active_hand = owner;
                }
                if last_motion.is_none_or(|l| (l.0 - pos.px.0).abs() > 0.25 || (l.1 - pos.px.1).abs() > 0.25) {
                    send(InputCmd::Motion(pos.px.0, pos.px.1));
                    last_motion = Some(pos.px);
                }
                last_sent = Some(pos);
            }
            if hits[owner].is_some() {
                let y = hands[owner].stick.1 as f64;
                if y.abs() > 0.15 {
                    // Stick forward = scroll up (negative dy). Full deflection ~20 notches/s.
                    scroll_acc += -y * 200.0 * dt;
                    if scroll_acc.abs() >= 1.0 {
                        send(InputCmd::Scroll(0.0, scroll_acc));
                        scroll_acc = 0.0;
                    }
                } else {
                    scroll_acc = 0.0;
                }
            }
        } else if hold.active() {
            hold.cancel(now, "overlay hidden");
        }

        // Rings: the owner's ring shows the hold (amber, on the held point, easing back after);
        // the other hand's ring sits on its raw hit. The beams always follow the live aim.
        if let (Some((c, r)), true) = (panel_pose, visible) {
            let n = r * Vec3::Z;
            for h in 0..2 {
                let ring = if h == owner {
                    hold.ring(live.map(|l| l.world))
                } else {
                    raw[h].map(|(hit, _)| (hit.world, false))
                };
                if let Some((p, amber)) = ring {
                    let col = if amber { RING_AMBER } else { Vec4::new(1.0, 1.0, 1.0, RING_RADIUS_MM) };
                    let s = RING_RADIUS_MM / 1000.0;
                    let on_popup = win_rects.iter().any(|w| w.popup && { let l = r.inverse() * (p - c); w.contains(to_px((l.x, l.y))) });
                    let lift = RING_LIFT + if on_popup { POPUP_Z } else { 0.0 };
                    rings.push((Mat4::from_scale_rotation_translation(Vec3::new(s, s, 1.0), r, p + n * lift), col));
                }
            }
        }

        // ---- B / Y: right click on the panel, double-tap + hold elsewhere = play-space move
        if !focused && grab.grab_hand.is_some() {
            log::info!("[playspace] focus lost, ending the grab");
            if let Some(p) = ps.as_mut() {
                if let Some(t) = p.end_grab() {
                    p.save(t);
                }
            }
            grab.grab_hand = None;
        }
        for ev in &input_events {
            let InputEvent::Back { hand, pressed } = *ev else { continue };
            if pressed {
                let hand_live = if hand == owner { live } else { raw[hand].map(|r| r.0) };
                let on_panel = hand_live.is_some() || (hold.active() && hand == owner);
                if let (true, true, true, None) = (visible, on_panel, pointer_tx.is_some(), pressed_by) {
                    let at = hold.press(now, hand_live).expect("on the panel");
                    if last_motion != Some(at.px) {
                        send(InputCmd::Motion(at.px.0, at.px.1));
                        last_motion = Some(at.px);
                    }
                    last_sent = Some(at);
                    send(InputCmd::Button(3, true));
                    grab.right_down = Some(hand);
                    grab.first_press[hand] = false;
                    log::info!("[pointer] right button DOWN at ({:.0}, {:.0}) by {} (B/Y on the panel)", at.px.0, at.px.1, HANDS[hand]);
                } else if grab.tap_release[hand].is_some_and(|t| t.elapsed() <= DOUBLE_TAP) {
                    grab.tap_release[hand] = None;
                    grab.first_press[hand] = false;
                    match (ps.as_mut(), hands[hand].aim) {
                        (Some(p), Some(aim)) => match p.begin_grab([aim.position.x, aim.position.y, aim.position.z]) {
                            Ok(()) => {
                                grab.grab_hand = Some(hand);
                                log::info!("[playspace] GRAB by {} (double-tap + hold)", HANDS[hand]);
                            }
                            Err(e) => log::error!("[playspace] grab failed: {e:#}"),
                        },
                        (None, _) => log::error!("[playspace] double-tap seen but libmonado is unavailable (see the earlier [playspace] error)"),
                        (_, None) => log::warn!("[playspace] double-tap seen but {} has no valid aim pose", HANDS[hand]),
                    }
                } else {
                    grab.first_press[hand] = true;
                }
            } else if grab.right_down == Some(hand) {
                send(InputCmd::Button(3, false));
                hold.release(now, last_sent);
                grab.right_down = None;
                log::info!("[pointer] right button UP by {}", HANDS[hand]);
            } else if grab.grab_hand == Some(hand) {
                grab.grab_hand = None;
                if let Some(p) = ps.as_mut() {
                    if let Some(t) = p.end_grab() {
                        log::info!("[playspace] RELEASE by {}: final offset {:?}", HANDS[hand], t);
                        p.save(t);
                    }
                }
            } else if grab.first_press[hand] {
                grab.first_press[hand] = false;
                grab.tap_release[hand] = Some(Instant::now());
            }
        }
        if let (Some(h), Some(p)) = (grab.grab_hand, ps.as_mut()) {
            if let Some(aim) = hands[h].aim {
                match p.update_grab([aim.position.x, aim.position.y, aim.position.z]) {
                    Ok(t) => {
                        if grab.last_log.is_none_or(|l| l.elapsed() > Duration::from_millis(500)) {
                            grab.last_log = Some(Instant::now());
                            log::info!("[playspace] offset now {:?}", t);
                        }
                    }
                    Err(e) => {
                        log::error!("[playspace] update failed, ending the grab: {e:#}");
                        grab.grab_hand = None;
                        p.end_grab();
                    }
                }
            }
        }

        // ---- --selftest-playspace: shift the origin, check the head moved the expected way, restore
        if args.selftest_playspace {
            if let Some(p) = ps.as_mut() {
                let st = &mut selftest;
                let head = view_space.locate(&space, fs.predicted_display_time).ok().map(|l| [l.pose.position.x, l.pose.position.y, l.pose.position.z]);
                let start = *st.start.get_or_insert_with(Instant::now);
                let el = start.elapsed().as_secs_f32();
                match st.phase {
                    0 if el > 3.0 => {
                        st.orig = p.current;
                        st.base_head = head;
                        log::info!("[selftest] head before: {head:?}, offset {:?}; setting +0.100 m on y", st.orig);
                        match p.set_translation([st.orig[0], st.orig[1] + 0.1, st.orig[2]]) {
                            Ok(()) => log::info!("[selftest] readback {:?}", p.offsets().map(|o| o.iter().map(|x| x.p).collect::<Vec<_>>())),
                            Err(e) => log::error!("[selftest] set failed: {e:#}"),
                        }
                        st.phase = 1;
                    }
                    1 if el > 4.5 => {
                        if let (Some(a), Some(b)) = (st.base_head, head) {
                            log::info!("[selftest] head after: {b:?}, delta y {:+.3} m (+0.100 expected: positive offset moves devices up in the world, so the world moves down relative to you)", b[1] - a[1]);
                        }
                        match p.set_translation(st.orig) {
                            Ok(()) => log::info!("[selftest] restored {:?}; readback {:?}", st.orig, p.offsets().map(|o| o.iter().map(|x| x.p).collect::<Vec<_>>())),
                            Err(e) => log::error!("[selftest] restore failed: {e:#}"),
                        }
                        st.phase = 2;
                    }
                    _ => {}
                }
            }
        }

        // ---- empty dashboard? (no tile and no pinned window): the panel shows a placeholder
        let win_count = bridge.as_ref().map(|b| b.state.windows.load(Ordering::SeqCst)).unwrap_or(-1);
        let dash_empty = win_count == 0;
        if win_count != last_win_count {
            if win_count == 0 {
                log::info!("[panel] no windows on the dashboard: drawing the grey placeholder with a border instead of black");
            } else {
                log::info!("[panel] {win_count} window(s) on the dashboard");
            }
            last_win_count = win_count;
        }

        // ---- stream frame? (copied into our own image so a footprint change can refilter)
        let mut copy: Option<(InFlightCopy, Vec<vk::SemaphoreSubmitInfo>, Vec<vk::SemaphoreSubmitInfo>)> = None;
        if let Some(frame) = capture.take_frame() {
            if !logged_first_received {
                logged_first_received = true;
                log::info!(
                    "[stream] first frame received: {}x{} {:?} (serial {})",
                    frame.neg.width, frame.neg.height, frame.neg.fmt, frame.serial
                );
            }
            match prepare_frame(&importer, &capture, &mut cache, &frame, &mut stats, &mut implicit_warned) {
                Ok(Some((waits, signals, temp_sem))) => {
                    let fmt = frame.neg.fmt;
                    let ext = vk::Extent2D { width: frame.neg.width, height: frame.neg.height };
                    if stream_copy.as_ref().is_none_or(|c| c.fmt != fmt || c.img.extent != ext) {
                        if let Some(old) = stream_copy.take() {
                            unsafe { old.img.destroy(&device) };
                        }
                        let img = filter::GpuImage::new(&vkc, fmt.vk(), ext,
                            vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC)?;
                        downsampler.set_source(img.view, ext);
                        log::info!("[filter] stream copy {}x{} {:?}", ext.width, ext.height, fmt.vk());
                        stream_copy = Some(StreamCopy { img, fmt });
                    }
                    copy = Some((InFlightCopy { frame, temp_sem }, waits, signals));
                }
                Ok(None) => capture.release(&frame),
                Err(e) => {
                    log::error!("stream frame: {e:#}");
                    capture.release(&frame);
                }
            }
        }

        // Home: environment + lasers always, windows only while the dashboard is shown.
        // OverGame: nothing at all while the dashboard is hidden.
        let render = (visible || env.mode() == EnvMode::Home) && fs.should_render && panel_pose.is_some();
        let (views, ci, di, oi, odi) = if render {
            let (_f, views) = session.locate_views(VIEW_TYPE, fs.predicted_display_time, &space)?;
            (Some(views), Some(acquire(&color_sc.handle)?), Some(acquire(&depth_sc.handle)?), Some(acquire(&overlay_sc.handle)?), Some(acquire(&overlay_depth_sc.handle)?))
        } else {
            (None, None, None, None, None)
        };

        // ---- footprint: the swapchain scale follows the head distance (with hysteresis)
        let mut rescaled = false;
        if let (Some(v), Some((c, r)), Some(sc)) = (&views, panel_pose, &stream_copy) {
            let ppt = *px_per_tan.get_or_insert_with(|| {
                let p = px_per_tan_center(v[0].fov);
                log::info!(
                    "[filter] headset: eye {}x{}, fov l/r/u/d {:.1}/{:.1}/{:.1}/{:.1} deg -> {:.0} px per unit tangent = {:.1} px/deg at the view centre",
                    eye_extent.width, eye_extent.height, v[0].fov.angle_left.to_degrees(), v[0].fov.angle_right.to_degrees(),
                    v[0].fov.angle_up.to_degrees(), v[0].fov.angle_down.to_degrees(), p, p * std::f32::consts::PI / 180.0
                );
                p
            });
            let head = (to_vec3(v[0].pose.position) + to_vec3(v[1].pose.position)) * 0.5;
            let dist = (head - c).dot(r * Vec3::Z);
            rescaled = footprint.update(ppt, dist, sc.img.extent.width as f32 / pw_m);
        }

        // ---- window surfaces: one footprint-sized swapchain per window (or the whole monitor)
        let mut jobs: Vec<filter::Job> = Vec::new();
        let mut job_surface: Vec<usize> = Vec::new();
        if let (Some(sc), Some(scale)) = (&stream_copy, footprint.scale) {
            let full = [bridge::WinRect { x: 0.0, y: 0.0, w: logical.0, h: logical.1, popup: false }];
            let rects: &[bridge::WinRect] = if crop && !dash_empty { &win_rects } else { &full };
            let (sx, sy) = (sc.img.extent.width as f64 / logical.0, sc.img.extent.height as f64 / logical.1);
            let (sw, sh) = (sc.img.extent.width as f64, sc.img.extent.height as f64);
            surfaces.truncate(rects.len());
            for (i, r) in rects.iter().enumerate() {
                let x0 = (r.x * sx).clamp(0.0, sw);
                let y0 = (r.y * sy).clamp(0.0, sh);
                let x1 = ((r.x + r.w) * sx).clamp(0.0, sw);
                let y1 = ((r.y + r.h) * sy).clamp(0.0, sh);
                let rect_src = [x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32];
                let out = (((x1 - x0) * scale as f64).round().max(4.0) as u32, ((y1 - y0) * scale as f64).round().max(4.0) as u32);
                let need = vk::Extent2D { width: out.0 + 2 * WIN_BORDER, height: out.1 + 2 * WIN_BORDER };
                let recreate = match surfaces.get(i) {
                    None => true,
                    Some(s) => {
                        s.cap.width < need.width || s.cap.height < need.height
                            // far too big (window shrank or we moved away): give the memory back
                            || (s.cap.width as u64 * s.cap.height as u64) > 3 * (need.width as u64 * need.height as u64)
                    }
                };
                if recreate {
                    // Round up so interactive resizes don't recreate every frame.
                    let cap = vk::Extent2D { width: need.width.next_multiple_of(128), height: need.height.next_multiple_of(128) };
                    let sc = XrSwapchain::new(
                        &session, &device, win_format, cap, 1,
                        xr::SwapchainUsageFlags::COLOR_ATTACHMENT | xr::SwapchainUsageFlags::SAMPLED,
                        xr::SwapchainCreateFlags::EMPTY, vk::ImageAspectFlags::COLOR,
                    )?;
                    log::info!("[filter] window {i}: swapchain {}x{} for {}x{} content (+{WIN_BORDER} px border) from {:.0}x{:.0} stream px", cap.width, cap.height, out.0, out.1, rect_src[2], rect_src[3]);
                    let s = WinSurface { sc, cap, out, rect: *r, rect_src, ready: false, dirty: true, acquired: None };
                    if i < surfaces.len() {
                        let old = std::mem::replace(&mut surfaces[i], s);
                        unsafe { old.sc.destroy_views(&device) };
                    } else {
                        surfaces.push(s);
                    }
                }
                let s = &mut surfaces[i];
                if s.out != out || s.rect_src != rect_src || copy.is_some() || rescaled {
                    s.dirty = true;
                }
                s.out = out;
                s.rect = *r;
                s.rect_src = rect_src;
                if s.dirty && visible && (has_content || copy.is_some()) {
                    let idx = acquire(&s.sc.handle)?;
                    s.acquired = Some(idx);
                    jobs.push(filter::Job {
                        rect: rect_src,
                        out,
                        border: WIN_BORDER,
                        radius: (args.corner_radius as f64 * sx * scale as f64) as f32,
                        kernel: args.kernel,
                        phase: (0.0, 0.0),
                        target: s.sc.images[idx],
                        target_view: s.sc.views[idx],
                        target_extent: s.cap,
                    });
                    job_surface.push(i);
                }
            }
            if !jobs.is_empty() {
                downsampler.prepare(&vkc, &jobs)?;
            }
        }
        let want_eye_dump = render
            && dump_eyes.is_some()
            && first_content_at.is_some_and(|t| t.elapsed() > Duration::from_secs(3));
        let want_panel_dump = !jobs.is_empty() && dump_panel.is_some();

        let mut gpu_ms = None;
        if copy.is_some() || render || !jobs.is_empty() {
            unsafe {
                device.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
                device.cmd_reset_query_pool(cmd, query_pool, 0, TS_COUNT);
                device.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::TOP_OF_PIPE, query_pool, 0);
                if let (Some((c, _, _)), Some(sc)) = (&copy, &stream_copy) {
                    let img = &cache[&c.frame.serial].img;
                    importer.record_copy(cmd, img, sc.img.image);
                    if dash_empty {
                        record_empty_panel(&device, cmd, sc.img.view, sc.img.extent);
                    }
                    filter::copy_to_sampled(&device, cmd, sc.img.image);
                }
                if !jobs.is_empty() {
                    downsampler.record(cmd, &jobs);
                    if want_panel_dump {
                        let j = &jobs[0];
                        let ext = vk::Extent2D { width: j.out.0 + 2 * WIN_BORDER, height: j.out.1 + 2 * WIN_BORDER };
                        let (b, m, p) = vkc.host_buffer(ext.width as u64 * ext.height as u64 * 4, vk::BufferUsageFlags::TRANSFER_DST)?;
                        xr_util::record_readback_2d(&device, cmd, j.target, ext, b);
                        panel_dump = Some((b, m, p, ext));
                    }
                }
                device.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::BOTTOM_OF_PIPE, query_pool, 1);
                if let (Some(views), Some(ci), Some(di), Some(oi), Some(odi)) = (&views, ci, di, oi, odi) {
                    let mut u = FrameUniforms {
                        view_proj: Default::default(),
                        inv_view_proj: Default::default(),
                        cam_pos: Default::default(),
                        light_dir: Vec4::from((Vec3::new(0.4, 0.8, 0.3).normalize(), 0.0)),
                        params: Vec4::new(start.elapsed().as_secs_f32(), 0.0, 0.0, 0.0),
                    };
                    for (i, v) in views.iter().enumerate() {
                        let world_from_eye = scene::pose_to_mat(v.pose);
                        let vp = scene::projection(v.fov, NEAR, FAR) * world_from_eye.inverse();
                        u.view_proj[i] = vp;
                        u.inv_view_proj[i] = vp.inverse();
                        u.cam_pos[i] = world_from_eye.w_axis;
                    }
                    scene.update_uniforms(&u);
                    let barriers = [
                        image_barrier(color_sc.images[ci], vk::ImageAspectFlags::COLOR, vk::ImageLayout::UNDEFINED,
                            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE),
                        image_barrier(depth_sc.images[di], vk::ImageAspectFlags::DEPTH, vk::ImageLayout::UNDEFINED,
                            vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                            vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
                            vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE),
                        image_barrier(overlay_depth_sc.images[odi], vk::ImageAspectFlags::DEPTH, vk::ImageLayout::UNDEFINED,
                            vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                            vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
                            vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE),
                        image_barrier(overlay_sc.images[oi], vk::ImageAspectFlags::COLOR, vk::ImageLayout::UNDEFINED,
                            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE),
                    ];
                    device.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&barriers));
                    let color_att = [vk::RenderingAttachmentInfo::default()
                        .image_view(color_sc.views[ci])
                        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                        .load_op(vk::AttachmentLoadOp::CLEAR)
                        .store_op(vk::AttachmentStoreOp::STORE)
                        .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: [0.0; 4] } })];
                    let depth_att = vk::RenderingAttachmentInfo::default()
                        .image_view(depth_sc.views[di])
                        .image_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL)
                        .load_op(vk::AttachmentLoadOp::CLEAR)
                        .store_op(if use_depth { vk::AttachmentStoreOp::STORE } else { vk::AttachmentStoreOp::DONT_CARE })
                        .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 } });
                    let rendering = vk::RenderingInfo::default()
                        .render_area(vk::Rect2D { offset: vk::Offset2D::default(), extent: eye_extent })
                        .layer_count(1)
                        .view_mask(0b11)
                        .color_attachments(&color_att)
                        .depth_attachment(&depth_att);
                    device.cmd_begin_rendering(cmd, &rendering);
                    let envs: Vec<ember_env::View> = views
                        .iter()
                        .map(|v| {
                            let world_from_eye = scene::pose_to_mat(v.pose);
                            ember_env::View {
                                view_proj: scene::projection(v.fov, NEAR, FAR) * world_from_eye.inverse(),
                                eye: world_from_eye.w_axis.truncate(),
                            }
                        })
                        .collect();
                    env.record_draw(cmd, eye_extent, &envs);
                    device.cmd_end_rendering(cmd);
                    device.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::BOTTOM_OF_PIPE, query_pool, 2);
                    // Second projection layer: transparent, beams + rings, premultiplied.
                    let ov_att = [vk::RenderingAttachmentInfo::default()
                        .image_view(overlay_sc.views[oi])
                        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                        .load_op(vk::AttachmentLoadOp::CLEAR)
                        .store_op(vk::AttachmentStoreOp::STORE)
                        .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: [0.0; 4] } })];
                    let ov_depth_att = vk::RenderingAttachmentInfo::default()
                        .image_view(overlay_depth_sc.views[odi])
                        .image_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL)
                        .load_op(vk::AttachmentLoadOp::CLEAR)
                        .store_op(vk::AttachmentStoreOp::DONT_CARE)
                        .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 } });
                    let ov_rendering = vk::RenderingInfo::default()
                        .render_area(vk::Rect2D { offset: vk::Offset2D::default(), extent: eye_extent })
                        .layer_count(1)
                        .view_mask(0b11)
                        .color_attachments(&ov_att)
                        .depth_attachment(&ov_depth_att);
                    device.cmd_begin_rendering(cmd, &ov_rendering);
                    // Window rectangles (content area, same pose and size as the quad layers, rounded
                    // corners) go into the depth buffer, 0.5 mm behind the window plane.
                    let mut occluders: Vec<(Mat4, Vec4)> = Vec::new();
                    if let (Some((pos, rot)), true) = (panel_pose, has_content && visible) {
                        let (mx, my) = (pw_m as f64 / logical.0, ph_m as f64 / logical.1);
                        for s in surfaces.iter().filter(|s| s.ready) {
                            let r = s.rect;
                            let half = ((r.w * mx / 2.0) as f32, (r.h * my / 2.0) as f32);
                            let local = Vec3::new(
                                ((r.x + r.w / 2.0) / logical.0 - 0.5) as f32 * pw_m,
                                (0.5 - (r.y + r.h / 2.0) / logical.1) as f32 * ph_m,
                                if r.popup { POPUP_Z } else { 0.0 } - OCCLUDER_BEHIND,
                            );
                            occluders.push((
                                Mat4::from_scale_rotation_translation(Vec3::new(half.0, half.1, 1.0), rot, pos + rot * local),
                                Vec4::new(half.0, half.1, (args.corner_radius as f64 * mx) as f32, 0.0),
                            ));
                        }
                    }
                    scene.record_overlay(&device, cmd, eye_extent, &occluders, &beams, &rings);
                    device.cmd_end_rendering(cmd);
                    device.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::BOTTOM_OF_PIPE, query_pool, 3);
                    if want_eye_dump {
                        xr_util::record_dump_copy(&device, cmd, color_sc.images[ci], eye_extent, eye_buf);
                        xr_util::record_dump_copy(&device, cmd, overlay_sc.images[oi], eye_extent, ov_buf);
                    }
                } else {
                    device.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::BOTTOM_OF_PIPE, query_pool, 2);
                    device.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::BOTTOM_OF_PIPE, query_pool, 3);
                }
                device.end_command_buffer(cmd)?;
                let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
                let (waits, signals): (&[vk::SemaphoreSubmitInfo], &[vk::SemaphoreSubmitInfo]) = match &copy {
                    Some((_, w, s)) => (w, s),
                    None => (&[], &[]),
                };
                let submit = vk::SubmitInfo2::default()
                    .wait_semaphore_infos(waits)
                    .command_buffer_infos(&cmds)
                    .signal_semaphore_infos(signals);
                device.queue_submit2(vkc.queue, &[submit], fence)?;
            }
            // One frame in flight (as in the spikes): wait, then release images and buffers.
            unsafe {
                device.wait_for_fences(&[fence], true, u64::MAX)?;
                device.reset_fences(&[fence])?;
                let mut ts = [0u64; TS_COUNT as usize];
                device.get_query_pool_results(query_pool, 0, &mut ts, vk::QueryResultFlags::TYPE_64)?;
                let ms = |a: usize, b: usize| ts[b].wrapping_sub(ts[a]) as f32 * vkc.timestamp_period / 1e6;
                gpu_ms = Some(ms(0, 3));
                if !jobs.is_empty() || copy.is_some() {
                    stats.filter_ms.push(ms(0, 1));
                }
                if render {
                    stats.scene_ms.push(ms(1, 2));
                    stats.overlay_ms.push(ms(2, 3));
                }
            }
        }
        let cpu_ms = t_cpu.elapsed().as_secs_f32() * 1e3;

        for &i in &job_surface {
            let s = &mut surfaces[i];
            if s.acquired.take().is_some() {
                release(&s.sc.handle)?;
                s.ready = true;
                s.dirty = false;
            }
        }
        stats.filtered += jobs.len() as u32;
        if let Some((c, _, _)) = copy.take() {
            capture.release(&c.frame);
            if let Some(s) = c.temp_sem {
                importer.destroy_semaphore(s);
            }
            stats.copies += 1;
            if !has_content {
                has_content = true;
                first_content_at = Some(Instant::now());
                log::info!("first stream frame copied");
            }
        }
        if render {
            release(&color_sc.handle)?;
            release(&depth_sc.handle)?;
            release(&overlay_sc.handle)?;
            release(&overlay_depth_sc.handle)?;
        }

        // ---- dumps
        if let (Some(dir), Some((b, m, p, ext))) = (dump_panel.as_ref(), panel_dump.take()) {
            // Copy out and encode on a helper thread: PNG encoding must not stall the frame loop.
            let data = unsafe { std::slice::from_raw_parts(p, (ext.width * ext.height * 4) as usize) }.to_vec();
            unsafe {
                device.destroy_buffer(b, None);
                device.free_memory(m, None);
            }
            let path = dir.join("panel.png");
            let bgr = win_format == vk::Format::B8G8R8A8_SRGB;
            std::thread::spawn(move || match xr_util::write_png(&path, ext.width, ext.height, bgr, &data) {
                Ok(()) => log::info!("dumped the first window's filtered swapchain image to {}", path.display()),
                Err(e) => log::error!("writing {}: {e:#}", path.display()),
            });
            dump_panel = None;
        }
        if want_eye_dump {
            let dir = dump_eyes.take().unwrap();
            let data = unsafe { std::slice::from_raw_parts(eye_ptr, eye_dump_bytes as usize) }.to_vec();
            let ov = unsafe { std::slice::from_raw_parts(ov_ptr, eye_dump_bytes as usize) }.to_vec();
            let bgr = color_format == vk::Format::B8G8R8A8_SRGB;
            let (w, h) = (eye_extent.width, eye_extent.height);
            std::thread::spawn(move || {
                let half = data.len() / 2;
                let r = xr_util::write_png(&dir.join("eye_left.png"), w, h, bgr, &data[..half])
                    .and_then(|_| xr_util::write_png(&dir.join("eye_right.png"), w, h, bgr, &data[half..]))
                    .and_then(|_| xr_util::write_png(&dir.join("overlay_left.png"), w, h, bgr, &ov[..half]));
                match r {
                    Ok(()) => log::info!("dumped projection layers (both eyes + overlay left) to {}", dir.display()),
                    Err(e) => log::error!("writing eye dumps: {e:#}"),
                }
            });
        }

        // ---- layers
        let sub = |sc: &XrSwapchain, layer: u32| sys::SwapchainSubImage {
            swapchain: sc.handle.as_raw(),
            image_rect: xr::Rect2Di {
                offset: xr::Offset2Di { x: 0, y: 0 },
                extent: xr::Extent2Di { width: sc.extent.width as i32, height: sc.extent.height as i32 },
            },
            image_array_index: layer,
        };
        if let (Some(views), true) = (&views, render) {
            let depth_infos: [sys::CompositionLayerDepthInfoKHR; 2] = std::array::from_fn(|i| sys::CompositionLayerDepthInfoKHR {
                ty: sys::CompositionLayerDepthInfoKHR::TYPE,
                next: ptr::null(),
                sub_image: sub(&depth_sc, i as u32),
                min_depth: 0.0,
                max_depth: 1.0,
                near_z: NEAR,
                far_z: FAR,
            });
            let proj_views: [sys::CompositionLayerProjectionView; 2] = std::array::from_fn(|i| sys::CompositionLayerProjectionView {
                ty: sys::CompositionLayerProjectionView::TYPE,
                next: if use_depth { &depth_infos[i] as *const _ as *const c_void } else { ptr::null() },
                pose: views[i].pose,
                fov: views[i].fov,
                sub_image: sub(&color_sc, i as u32),
            });
            let projection = sys::CompositionLayerProjection {
                ty: sys::CompositionLayerProjection::TYPE,
                next: ptr::null(),
                layer_flags: xr::CompositionLayerFlags::EMPTY,
                space: space.as_raw(),
                view_count: 2,
                views: proj_views.as_ptr(),
            };
            let ov_views: [sys::CompositionLayerProjectionView; 2] = std::array::from_fn(|i| sys::CompositionLayerProjectionView {
                ty: sys::CompositionLayerProjectionView::TYPE,
                next: ptr::null(),
                pose: views[i].pose,
                fov: views[i].fov,
                sub_image: sub(&overlay_sc, i as u32),
            });
            // Premultiplied alpha: BLEND_TEXTURE_SOURCE_ALPHA without UNPREMULTIPLIED_ALPHA.
            let overlay = sys::CompositionLayerProjection {
                ty: sys::CompositionLayerProjection::TYPE,
                next: ptr::null(),
                layer_flags: xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA,
                space: space.as_raw(),
                view_count: 2,
                views: ov_views.as_ptr(),
            };
            let mut quads: Vec<sys::CompositionLayerQuad> = Vec::new();
            if let (Some((pos, rot)), true) = (panel_pose, has_content && visible) {
                // One quad per window / popup (or the whole monitor). 1 logical px keeps the
                // metres it has on the whole-monitor panel; the quad grows by the transparent
                // border so the content's size doesn't change.
                let (mx, my) = (pw_m as f64 / logical.0, ph_m as f64 / logical.1);
                for s in surfaces.iter().filter(|s| s.ready) {
                    let r = s.rect;
                    let used = (s.out.0 + 2 * WIN_BORDER, s.out.1 + 2 * WIN_BORDER);
                    let size = (
                        (r.w * mx) as f32 * used.0 as f32 / s.out.0 as f32,
                        (r.h * my) as f32 * used.1 as f32 / s.out.1 as f32,
                    );
                    let local = Vec3::new(
                        ((r.x + r.w / 2.0) / logical.0 - 0.5) as f32 * pw_m,
                        (0.5 - (r.y + r.h / 2.0) / logical.1) as f32 * ph_m,
                        if r.popup { POPUP_Z } else { 0.0 },
                    );
                    let wp = pos + rot * local;
                    quads.push(sys::CompositionLayerQuad {
                        ty: sys::CompositionLayerQuad::TYPE,
                        next: ptr::null(),
                        layer_flags: xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA,
                        space: space.as_raw(),
                        eye_visibility: xr::EyeVisibility::BOTH,
                        sub_image: sys::SwapchainSubImage {
                            swapchain: s.sc.handle.as_raw(),
                            image_rect: xr::Rect2Di {
                                offset: xr::Offset2Di { x: 0, y: 0 },
                                extent: xr::Extent2Di { width: used.0 as i32, height: used.1 as i32 },
                            },
                            image_array_index: 0,
                        },
                        pose: xr::Posef {
                            orientation: xr::Quaternionf { x: rot.x, y: rot.y, z: rot.z, w: rot.w },
                            position: xr::Vector3f { x: wp.x, y: wp.y, z: wp.z },
                        },
                        size: xr::Extent2Df { width: size.0, height: size.1 },
                    });
                }
            }
            // Back-to-front: sky/floor, windows, lasers + rings.
            let mut layers: Vec<*const sys::CompositionLayerBaseHeader> = Vec::new();
            if env.mode() == EnvMode::Home {
                layers.push(&projection as *const _ as *const _);
            }
            layers.extend(quads.iter().map(|q| q as *const _ as *const sys::CompositionLayerBaseHeader));
            layers.push(&overlay as *const _ as *const _);
            end_frame(&session, fs.predicted_display_time, &layers)?;
            if !logged_first_layers && !quads.is_empty() {
                logged_first_layers = true;
                log::info!("first frame submitted: projection (env, if Home) + {} window quad(s) + overlay projection (lasers/rings)", quads.len());
            }
        } else {
            // Hidden (or not renderable): zero layers. Nothing is closed.
            end_frame(&session, fs.predicted_display_time, &[])?;
            stats.hidden += 1;
        }

        stats.frames += 1;
        stats.wait_ms.push(wait_ms);
        stats.cpu_ms.push(cpu_ms);
        if let Some(g) = gpu_ms {
            stats.gpu_ms.push(g);
        }

        // ---- once a second
        if last_stats.elapsed() >= Duration::from_secs(1) {
            let secs = last_stats.elapsed().as_secs_f32();
            let sh = &capture.shared;
            let received = sh.frames_received.load(Ordering::Relaxed);
            let superseded = sh.superseded.load(Ordering::Relaxed);
            let empty = sh.empty_buffers.load(Ordering::Relaxed);
            log::info!(
                "1s: xr {} fps ({} hidden), period {:.2} ms | cpu {} | gpu {} [copy+filter {} ({} window passes), sky/floor {}, lasers layer {}] | xrWaitFrame {} | stream {:.1} fps copied ({} received, {} superseded, {} empty) | imports {} (total {}) | dashboard windows {} | {}",
                stats.frames,
                stats.hidden,
                stats.period_ms,
                summary(&stats.cpu_ms),
                summary(&stats.gpu_ms),
                summary(&stats.filter_ms),
                stats.filtered,
                summary(&stats.scene_ms),
                summary(&stats.overlay_ms),
                summary(&stats.wait_ms),
                stats.copies as f32 / secs,
                received - stats.received_at_last,
                superseded - stats.superseded_at_last,
                empty - stats.empty_at_last,
                stats.imports,
                stats.imports_total,
                win_count,
                if visible { "shown" } else { "HIDDEN" },
            );
            if hits.iter().any(|h| h.is_some()) {
                let f = |h: Option<(f64, f64)>| h.map(|(x, y)| format!("({x:.0}, {y:.0})")).unwrap_or_else(|| "-".into());
                log::info!("    laser hit (monitor logical px): left {} right {}", f(hits[0]), f(hits[1]));
            }
            let total = stats.imports_total;
            stats = Stats {
                imports_total: total,
                received_at_last: received,
                superseded_at_last: superseded,
                empty_at_last: empty,
                ..Default::default()
            };
            last_stats = Instant::now();

            // Hot reload of the environment's shaders / params (nothing is in flight here).
            if last_env_poll.elapsed() >= Duration::from_secs(1) {
                last_env_poll = Instant::now();
                match env.poll_reload() {
                    None => {}
                    Some(Ok(r)) => log::info!(
                        "[env] reload OK: compile {:.0} ms, sky bake {}, grid bake {}",
                        r.compile.as_secs_f32() * 1e3,
                        r.sky_bake.map_or("-".to_string(), |(d, e)| format!("{:.0} ms ({}x{})", d.as_secs_f32() * 1e3, e.width, e.height)),
                        r.grid_bake.map_or("-".to_string(), |(d, e)| format!("{:.0} ms ({}x{})", d.as_secs_f32() * 1e3, e.width, e.height)),
                    ),
                    Some(Err(e)) => log::error!("[env] reload FAILED (previous version stays in use): {e}"),
                }
            }

            if let Some(b) = &bridge {
                if !layout_checked && has_content {
                    match b.monitor_logical_size() {
                        Ok(Some((w, h))) => {
                            layout_checked = true;
                            logical = (w, h);
                            log::info!("GetLayout: dashboard monitor logical {w}x{h} (pointer mapping)");
                        }
                        Ok(None) => log::info!("GetLayout: monitor not ready yet"),
                        Err(e) => {
                            layout_checked = true;
                            log::warn!("GetLayout failed ({e:#}); mapping with stream size / scale");
                        }
                    }
                }
                if has_content {
                    if let Some(app) = args.show.as_deref() {
                        show.step(b, app);
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ teardown
    log::info!("main loop left after {:.1} s", start.elapsed().as_secs_f32());
    if let (Some(h), Some(tx)) = (pressed_by.take(), &pointer_tx) {
        let _ = tx.send(InputCmd::Button(1, false));
        log::info!("released left button held by {}", HANDS[h]);
    }
    if let (Some(h), Some(tx)) = (grab.right_down.take(), &pointer_tx) {
        let _ = tx.send(InputCmd::Button(3, false));
        log::info!("released right button held by {}", HANDS[h]);
    }
    if let Some(p) = ps.as_mut() {
        if let Some(t) = p.end_grab() {
            p.save(t);
        }
    }
    drop(ps);
    drop(pointer_tx);
    capture.stop();
    // The dashboard goes away first (CloseDashboard / Session.Stop), then the XR session.
    if let Some(mut d) = dash.0.take() {
        d.close();
    }
    unsafe {
        device.device_wait_idle()?;
        for (_, c) in cache.drain() {
            drop_cached(&importer, c);
        }
        drop(env);
        scene.destroy(&device);
        downsampler.destroy();
        color_sc.destroy_views(&device);
        depth_sc.destroy_views(&device);
        overlay_sc.destroy_views(&device);
        overlay_depth_sc.destroy_views(&device);
        for s in &surfaces {
            s.sc.destroy_views(&device);
        }
        if let Some(c) = &stream_copy {
            c.img.destroy(&device);
        }
        device.destroy_buffer(eye_buf, None);
        device.free_memory(eye_mem, None);
        device.destroy_buffer(ov_buf, None);
        device.free_memory(ov_mem, None);
        device.destroy_query_pool(query_pool, None);
        device.destroy_fence(fence, None);
        device.destroy_command_pool(cmd_pool, None);
    }
    drop((color_sc, depth_sc, overlay_sc, overlay_depth_sc, surfaces, space, view_space));
    drop(input);
    drop((frame_stream, frame_waiter, session));
    log::info!("XR session destroyed");
    unsafe { vkc.destroy() };
    drop(instance);
    Ok(())
}


// ---------------------------------------------------------------- --show retry state

#[derive(Default)]
struct ShowState {
    attempts: u32,
    last: Option<Instant>,
    ok: bool,
    gave_up: bool,
}

impl ShowState {
    /// Called about once a second once the stream delivers frames. Every failure is logged as
    /// an error; the launch is retried a few times, and verified through ListItems (`shown`).
    fn step(&mut self, b: &Bridge, app: &str) {
        if self.ok || self.gave_up {
            return;
        }
        if let Some(t) = self.last {
            if t.elapsed() < Duration::from_secs(4) {
                return;
            }
            match b.app_shown(app) {
                Ok(true) => {
                    self.ok = true;
                    log::info!("--show {app}: OK, the app has a window on the dashboard");
                    return;
                }
                Ok(false) => log::warn!("--show {app}: no window of the app on the dashboard yet (attempt {})", self.attempts),
                Err(e) => log::error!("--show {app}: cannot verify: {e:#}"),
            }
        }
        if !b.state.ready.load(Ordering::SeqCst) {
            return; // the virtual monitor is not there yet
        }
        if self.attempts >= 4 {
            self.gave_up = true;
            log::error!("--show {app}: FAILED after {} attempts, the dashboard stays empty. See the [dbus] lines above.", self.attempts);
            return;
        }
        self.attempts += 1;
        self.last = Some(Instant::now());
        if let Err(e) = b.show_app(app) {
            log::error!("--show {app}: FAILED (attempt {}): {e:#}", self.attempts);
        }
    }
}

// ---------------------------------------------------------------- play-space move

fn playspace_init(args: &Args) -> Option<playspace::PlaySpace> {
    if args.direct {
        return None;
    }
    match playspace::PlaySpace::connect() {
        Ok(mut ps) => {
            ps.apply_saved();
            Some(ps)
        }
        Err(e) => {
            log::error!("[playspace] libmonado unavailable, the play-space move is OFF (everything else works): {e:#}");
            None
        }
    }
}

const DOUBLE_TAP: Duration = Duration::from_millis(350);

/// B / Y handling per hand: on the panel = right click; elsewhere double-tap + hold = grab.
#[derive(Default)]
struct GestureState {
    first_press: [bool; 2],
    tap_release: [Option<Instant>; 2],
    right_down: Option<usize>,
    grab_hand: Option<usize>,
    last_log: Option<Instant>,
}

#[derive(Default)]
struct SelfTest {
    start: Option<Instant>,
    base_head: Option<[f32; 3]>,
    orig: [f32; 3],
    phase: u32,
}

// ---------------------------------------------------------------- empty dashboard placeholder

/// Dim grey with a visible border and a small "empty window" pictogram, drawn with render-area
/// clears into the stream copy (COLOR_ATTACHMENT_OPTIMAL after the copy; a UNORM view, so the
/// clear values are sRGB-encoded), before it is filtered like any window.
fn record_empty_panel(device: &ash::Device, cmd: vk::CommandBuffer, view: vk::ImageView, ext: vk::Extent2D) {
    let (w, h) = (ext.width as i32, ext.height as i32);
    let t = (w / 200).max(6);
    let bg = [0.112, 0.112, 0.12, 1.0];
    let fg = [0.584, 0.62, 0.68, 1.0];
    let (cx, cy) = (w / 2, h / 2);
    let (iw, ih) = (w / 8, h / 9);
    let rects: Vec<([i32; 4], [f32; 4])> = vec![
        ([0, 0, w, h], bg),
        ([0, 0, w, t], fg),
        ([0, h - t, w, t], fg),
        ([0, 0, t, h], fg),
        ([w - t, 0, t, h], fg),
        ([cx - iw, cy - ih, 2 * iw, 2 * ih], fg),
        ([cx - iw + t, cy - ih + t, 2 * iw - 2 * t, 2 * ih - 2 * t], bg),
        ([cx - iw, cy - ih + 4 * t, 2 * iw, t], fg),
    ];
    for (r, c) in rects {
        unsafe {
            let mb = [vk::MemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
                .dst_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)];
            device.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().memory_barriers(&mb));
            let att = [vk::RenderingAttachmentInfo::default()
                .image_view(view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: c } })];
            let info = vk::RenderingInfo::default()
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D { x: r[0], y: r[1] },
                    extent: vk::Extent2D { width: r[2] as u32, height: r[3] as u32 },
                })
                .layer_count(1)
                .color_attachments(&att);
            device.cmd_begin_rendering(cmd, &info);
            device.cmd_end_rendering(cmd);
        }
    }
}

fn drop_cached(importer: &Importer, c: Cached) {
    importer.destroy_image(c.img);
    if let Some(s) = c.acquire {
        importer.destroy_semaphore(s);
    }
    if let Some(s) = c.release {
        importer.destroy_semaphore(s);
    }
}

fn dup(fd: i32) -> Result<OwnedFd> {
    let d = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if d < 0 {
        bail!("dup: {}", std::io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(d) })
}

type Prepared = (Vec<vk::SemaphoreSubmitInfo<'static>>, Vec<vk::SemaphoreSubmitInfo<'static>>, Option<vk::Semaphore>);

/// Imports (once per buffer) and sets up sync for a frame. Returns None if the buffer went
/// away meanwhile. All access to buffer memory/fds happens under the `live` lock.
fn prepare_frame(
    importer: &Importer,
    capture: &Capture,
    cache: &mut HashMap<u64, Cached>,
    f: &Frame,
    stats: &mut Stats,
    implicit_warned: &mut bool,
) -> Result<Option<Prepared>> {
    let miss = !cache.contains_key(&f.serial);
    // Dup what we need while the buffer is guaranteed alive.
    let (plane_fds, sync_fds) = {
        let live = capture.shared.live.lock().unwrap();
        if live.get(&f.pwb) != Some(&f.serial) {
            return Ok(None);
        }
        let planes = f.planes.iter().map(|p| dup(p.fd)).collect::<Result<Vec<_>>>()?;
        let sync = match (&f.sync, miss) {
            (Some(s), true) => Some((dup(s.acquire_fd)?, dup(s.release_fd)?)),
            _ => None,
        };
        (planes, sync)
    };
    if miss {
        let planes: Vec<DmaBufPlane> = f
            .planes
            .iter()
            .zip(&plane_fds)
            .map(|(p, fd)| DmaBufPlane { fd: fd.as_raw_fd(), offset: p.offset, stride: p.stride })
            .collect();
        let t = Instant::now();
        let img = importer.import_dmabuf(f.neg.fmt.vk(), f.neg.width, f.neg.height, f.neg.modifier, &planes)?;
        let (acquire, release) = match &sync_fds {
            Some((a, r)) => (Some(importer.import_timeline(a.as_raw_fd())?), Some(importer.import_timeline(r.as_raw_fd())?)),
            None => (None, None),
        };
        log::info!(
            "imported buffer #{} ({}x{}, {} plane(s), disjoint={}, {} sync) in {:.3} ms",
            f.serial,
            f.neg.width,
            f.neg.height,
            planes.len(),
            img.disjoint,
            if acquire.is_some() { "explicit" } else { "implicit" },
            t.elapsed().as_secs_f64() * 1e3
        );
        cache.insert(f.serial, Cached { img, acquire, release });
        stats.imports += 1;
        stats.imports_total += 1;
    }
    let c = &cache[&f.serial];
    let mut waits = Vec::new();
    let mut signals = Vec::new();
    let mut temp = None;
    match (&f.sync, c.acquire, c.release) {
        (Some(s), Some(acq), Some(rel)) => {
            waits.push(vk::SemaphoreSubmitInfo::default().semaphore(acq).value(s.acquire_point).stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS));
            signals.push(vk::SemaphoreSubmitInfo::default().semaphore(rel).value(s.release_point).stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS));
        }
        _ => {
            if importer.sync_file_import_ok {
                match importer.implicit_wait_semaphore(plane_fds[0].as_raw_fd()) {
                    Ok(sem) => {
                        waits.push(vk::SemaphoreSubmitInfo::default().semaphore(sem).stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS));
                        temp = Some(sem);
                    }
                    Err(e) if !*implicit_warned => {
                        *implicit_warned = true;
                        log::warn!("implicit sync unavailable ({e:#}); copying without waiting");
                    }
                    Err(_) => {}
                }
            }
        }
    }
    // Promise the release point (explicit sync) under the lock, re-checking liveness.
    {
        let live = capture.shared.live.lock().unwrap();
        if live.get(&f.pwb) != Some(&f.serial) {
            if let Some(s) = temp {
                importer.destroy_semaphore(s);
            }
            return Ok(None);
        }
        if let (Some(s), Some(_)) = (&f.sync, c.release) {
            unsafe { capture::promise_release(s.timeline_meta) };
        }
    }
    Ok(Some((waits, signals, temp)))
}

fn to_vec3(v: xr::Vector3f) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

fn to_quat(q: xr::Quaternionf) -> Quat {
    Quat::from_xyzw(q.x, q.y, q.z, q.w)
}
