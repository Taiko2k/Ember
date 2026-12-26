//! The host: setup, the frame loop, teardown. One frame in flight (like the spikes): every
//! frame waits on its fence, so hot swaps between frames never race the GPU.
//!
//! Per frame: events (XR, stdin, dev control, watcher) -> input (lasers, pointer + holds,
//! B/Y gestures) -> modules (events in, outputs into the retained tree; bridge commands to a
//! worker) -> stream frame -> module panels (halcyon-ui renderer, synchronous) -> record
//! (stream copy + window filter, env, lasers, debug composite) -> submit + wait -> release ->
//! xrEndFrame with the layer list -> stats.
//!
//! Window quads: the dashboard module places them (halcyon-layout, `Output.windows`); until it
//! has, the host uses the same placement computed by halcyon-layout itself (placement.rs).

use std::collections::HashMap;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use ash::vk;
use glam::{Mat4, Quat, Vec3, Vec4};
use openxr as xr;
use halcyon_env::{Env, EnvConfig, EnvMode};
use halcyon_proto::windows::WindowLayout;
use halcyon_proto::{Button as PButton, Capability, CommandKind, CommandResult, Event, Hand, PointerKind, Poses, Topic};

use crate::agent::event::Touched;
use crate::agent::laser::Lasers;
use crate::agent::page;
use crate::agent::sight::{self, Sight};
use crate::agent::{Agent, AgentCfg, Backend, Team};
use crate::bridge::fake::{FakeBridge, test_texture};
use crate::bridge::connect::Connector;
use crate::bridge::{Bridge, CommandReq, InputCmd, Link, ShowState};
use crate::capture::dmabuf::{Importer, PixFmt};
use crate::capture::feeds::{self, Feeds, Picture};
use crate::capture::mutter;
use crate::capture::stream;
use crate::config::Args;
use crate::context::{self, PointTarget, Recorder};
use crate::dev::{self, Request};
use crate::gfx::composite::EyeCompositor;
use crate::gfx::device::VkContext;
use crate::gfx::filter::{self, Downsampler};
use crate::gfx::icons::Icons;
use crate::gfx::image::{GpuImage, HostBuffer, image_barrier, range, write_png};
use crate::gfx::ui::UiGfx;
use crate::gfx::scene::{FrameUniforms, LaserLayer, LaserScene};
use crate::gfx::shaders;
use crate::input::actions::{HANDS, HandState, InputEvent};
use crate::input::gestures::{Action, Recogniser};
use crate::input::monado::PlaySpace;
use crate::input::pointer::{ClickHold, Hit, HoldCfg, OneEuro, PageHold};
use crate::haptics::{Haptics, Kind as Haptic};
use crate::files::Surface;
use crate::files::gun::Behind;
use crate::files::name::Route;
use crate::input::voice::{Delivery, Job, Mode, Target, VoiceCtl};
use crate::panels::notice::{HOST_MODULE as NOTICE_MODULE, PANEL as NOTICE_PANEL, PROGRESS_PANEL, Notices};
use crate::orb::{GrabButton, Orbs};
use crate::modules::ModuleHost;
use crate::modules::retained::Retained;
use crate::modules::worker::ToHost;
use crate::panels::border::{self, BorderStyle, Borders};
use crate::panels::buttons::{self, ButtonHit, Buttons};
use crate::panels::module_panels::{Frames, Key, ModulePanels};
use crate::panels::placeholder::{HALCYON_ICON, IconSlot};
use crate::panels::placement::{self, WinPanel};
use crate::panels::resize::{self, Resizer, Source};
use crate::panels::stage::{FrameCtx, Stage};
use crate::panels::window_grab::{self, WindowGrab};
use crate::panels::window_controls::{Target as WindowControl, WindowControls};
use crate::panels::windows::{OCCLUDER_BEHIND, Windows};
use crate::stats::{Snapshot, Stats};
use crate::watch::{self, Change};
use crate::xr::layers::{self, Layer};
use crate::xr::math::{place_by_yaw, proto_pose, to_quat, to_vec3, view_proj};
use crate::xr::swapchain::{Chain, Factory};
use crate::runtime::{FrameInfo, RtEvent, Runtime, RuntimeKind, select};

pub static QUIT: AtomicBool = AtomicBool::new(false);

/// Hidden for so long, the window streams pause. Before that, opening shows the present picture at once.
const STREAMS_REST: Duration = Duration::from_secs(120);
/// A game has been in front for so long when the skies are freed: some only show up for a moment.
const SKY_LEAVES: Duration = Duration::from_secs(10);
/// So long per frame a sky is baked, until it is there.
const SKY_SLICE: Duration = Duration::from_millis(4);
const SKY_RETRY: Duration = Duration::from_secs(10);
/// The dimmed sky behind the dashboard: how dark, how long it takes to appear (s), its half
/// size and how far behind the main window it stands (m).
const BACKDROP_OPACITY: f32 = 0.5;
const BACKDROP_FADE_S: f32 = 0.25;
const BACKDROP_HALF: Vec3 = Vec3::new(2.6, 1.7, 1.0);
const BACKDROP_BEHIND_M: f32 = 0.4;
/// The pointer dot floats this far (m) in front of what it is on.
const RING_LIFT: f32 = 0.001;
const RING_RADIUS_MM: f32 = 6.0;
/// #FFB86B in linear RGB; alpha carries the outer radius in mm.
const RING_AMBER: Vec4 = Vec4::new(1.0, 0.479, 0.147, RING_RADIUS_MM);
const LASER_NO_HIT_M: f32 = 3.0;
/// Laser colour on both hands: the palette accent `#FFB86B`, a lighter tint while it hits something.
const LASER_AMBER: Vec4 = Vec4::new(1.0, 0.722, 0.42, 1.0);
/// A held button is looked at this long after it has moved, s: an app may be slow to start its drag.
const PEEKS: [f64; 2] = [0.08, 0.4];

/// Whether a held button in a window drags files (see `files::Files::peek`).
#[derive(Default)]
struct Peek {
    /// Where the button went down, logical px, and when it was first well away from there.
    from: (f64, f64),
    moved: Option<f64>,
    /// Looks left.
    tries: usize,
    /// The drag window is up for a look since then.
    since: Option<f64>,
}

impl Peek {
    fn due(&mut self, now: f64, px: (f64, f64)) -> bool {
        if self.tries == 0 {
            return false;
        }
        if self.moved.is_none() && (px.0 - self.from.0).hypot(px.1 - self.from.1) > 14.0 {
            self.moved = Some(now);
        }
        let due = self.moved.is_some_and(|t| now - t >= PEEKS[PEEKS.len() - self.tries]);
        if due {
            self.tries -= 1;
        }
        due
    }
}

/// The wire of a move, linear RGB.
const WIRE_RED: Vec3 = Vec3::new(1.0, 0.11, 0.09);
/// The wire from a file object is drawn in this many straight pieces.
const WIRE_PIECES: usize = 10;
/// The end of a wire that is refused.
const WIRE_CYAN: Vec3 = Vec3::new(0.09, 0.76, 1.0);
const WIRE_GREY: Vec3 = Vec3::new(0.34, 0.36, 0.4);
/// The laser of a hand that holds a file and aims at something that takes it.
/// The agents' own lasers.
const LASER_AGENT: Vec3 = Vec3::new(0.42, 0.26, 1.0);
const LASER_GREY: Vec3 = Vec3::new(0.55, 0.57, 0.6);
const LASER_AMBER_HIT: Vec4 = Vec4::new(1.0, 0.85, 0.62, 1.0);
/// The right ring while recording (linear RGB).
const RING_RED: Vec4 = Vec4::new(1.0, 0.06, 0.04, RING_RADIUS_MM);
/// Timestamps: start, after copy+filter+panels, after env, after lasers.
const TS_COUNT: u32 = 4;
const HEADLESS_EYE: vk::Extent2D = vk::Extent2D { width: 1280, height: 1280 };

/// Where the virtual monitor comes from; closed in Drop so every exit path cleans up.
enum Dashboard {
    Bridge(Bridge),
    Direct(mutter::DirectMonitor),
}

struct DashboardGuard(Option<Dashboard>);
impl Drop for DashboardGuard {
    fn drop(&mut self) {
        if let Some(d) = self.0.take() {
            let r = match &d {
                Dashboard::Bridge(b) => b.close_dashboard(),
                Dashboard::Direct(m) => m.stop(),
            };
            if let Err(e) = r {
                log::error!("closing the dashboard: {e:#}");
            }
        }
    }
}

pub fn run(args: Args) -> Result<()> {
    stream::MAX_FPS.store(args.stream_fps, Ordering::Relaxed);
    log::info!(
        "halcyon-host: {} | stream {}x{} scale {} | modules {:?} | env {}",
        if args.headless {
            "--headless (no OpenXR, no stream)"
        } else if args.direct {
            "--direct (Mutter RecordVirtual, no input)"
        } else {
            "extension org.halcyon.Bridge1"
        },
        args.size.0,
        args.size.1,
        args.scale,
        args.modules.iter().map(|m| format!("{}={}", m.name, m.path.display())).collect::<Vec<_>>(),
        args.env_dir.display()
    );

    let kind = if args.headless { None } else { Some(select::detect(args.runtime)?) };
    log::info!("runtime selection: {kind:?}");

    // ------------------------------------------------------------ dev control + modules
    let snapshot = Arc::new(Mutex::new(Snapshot::default()));
    let (dev_tx, dev_rx) = mpsc::channel::<Request>();
    let ctx = Recorder::default();
    let _dev_conn = match dev::serve(dev_tx, snapshot.clone(), ctx.clone()) {
        Ok(c) => Some(c),
        Err(e) => {
            log::error!("[dev] cannot register {} ({e:#}); dev control is off", dev::BUS);
            None
        }
    };
    let mut modules = ModuleHost::new(args.modules.clone(), args.module_deadline_ms)?;
    log::info!("[modules] {} module(s), CPU limit {} ms per call", args.modules.len(), modules.deadline_ms);

    // ------------------------------------------------------------ D-Bus: approval first
    let icons = Icons::default();
    let conn = if (args.headless && !args.headless_bridge) || args.no_stream || args.fake_bridge { None } else { Some(zbus::blocking::Connection::session().context("session bus")?) };
    let link = if args.fake_bridge { Some(Link::Fake(FakeBridge::new(args.size, args.scale, icons.clone())?)) } else { None };
    // The extension is reached after OpenXR is up (a worker thread; the headset shows a notice
    // until it answers), so a missing or unapproved extension does not hide the problem.
    let connector = match (&conn, args.fake_bridge || args.direct || (args.headless && !args.headless_bridge)) {
        (Some(c), false) => Some(Connector::spawn(c, icons.clone(), args.size, args.scale)),
        _ => None,
    };
    let connectors_before = conn.as_ref().map(|c| mutter::current_connectors(c).unwrap_or_default()).unwrap_or_default();
    let result = run_inner(&args, kind, conn.as_ref(), link, connector, icons, &mut modules, dev_rx, snapshot, ctx);
    if let Some(c) = &conn {
        std::thread::sleep(Duration::from_millis(500));
        let after = mutter::current_connectors(c).unwrap_or_default();
        let leaked: Vec<_> = after.iter().filter(|x| !connectors_before.contains(x)).collect();
        if leaked.is_empty() {
            log::info!("cleanup: OK, no virtual monitor left behind");
        } else {
            log::error!("cleanup: virtual monitor still present: {leaked:?}");
        }
    }
    drop(modules);
    result
}

#[allow(clippy::too_many_arguments)]
fn run_inner(
    args: &Args,
    kind: Option<RuntimeKind>,
    conn: Option<&zbus::blocking::Connection>,
    mut link: Option<Link>,
    mut connector: Option<Connector>,
    icons: Icons,
    modules: &mut ModuleHost,
    dev_rx: mpsc::Receiver<Request>,
    snapshot: Arc<Mutex<Snapshot>>,
    ctx: Recorder,
) -> Result<()> {
    let mut bridge: Option<Bridge> = match &link {
        Some(Link::Real(b)) => Some(b.clone()),
        _ => None,
    };
    // ------------------------------------------------------------ OpenXR + Vulkan
    let (mut vkc, mut rt) = if let Some(kind) = kind {
        let (vkc, runtime) = Runtime::new(kind, args)?;
        log::info!("runtime ready: {:?}, system button: {}", runtime.kind(), runtime.caps().system_button);
        (vkc, Some(runtime))
    } else {
        (VkContext::standalone()?, None)
    };
    let libmonado = rt.as_ref().is_some_and(|r| r.caps().libmonado) && !args.direct;
    let projection_layers = rt.as_ref().is_none_or(|r| r.caps().projection_layers);
    let steamvr = kind == Some(RuntimeKind::OpenVr);
    let device = vkc.device.clone();

    // ------------------------------------------------------------ formats, eye size
    let (color_format, depth_format, eye_extent) = match &rt {
        Some(x) => x.formats_and_eye()?,
        None => (vk::Format::R8G8B8A8_SRGB, vk::Format::D32_SFLOAT, HEADLESS_EYE),
    };
    log::info!("eye {}x{}, color {color_format:?}, depth {depth_format:?}", eye_extent.width, eye_extent.height);
    let mut env_color = Chain::new(&fact(&rt), &vkc, color_format, eye_extent, 2, true)?;
    let mut env_depth = Chain::new(&fact(&rt), &vkc, depth_format, eye_extent, 2, false)?;
    let mut laser_color = Chain::new(&fact(&rt), &vkc, color_format, eye_extent, 2, true)?;
    let mut laser_depth = Chain::new(&fact(&rt), &vkc, depth_format, eye_extent, 2, false)?;

    // ------------------------------------------------------------ pipelines (runtime GLSL)
    let (shader_set, err) = shaders::compile_startup(args.shader_dir.as_deref());
    if let Some(e) = err {
        log::error!("[shaders] overrides in {:?} do not compile, built-ins in use:\n{e}", args.shader_dir);
    }
    log::info!("[shaders] compiled in {:.0} ms (overrides: {:?})", shader_set.compile_time.as_secs_f32() * 1e3, shader_set.overridden);
    let mut lasers = LaserLayer::new(&vkc, &shader_set, color_format, depth_format)?;
    let mut meshes = crate::gfx::mesh::MeshLayer::new(&vkc, &shader_set, &lasers, color_format, depth_format, &crate::files::meshes())?;
    let mut downsampler = Downsampler::new(&vkc, &shader_set, color_format)?;
    let mut compositor = EyeCompositor::new(&vkc, &shader_set, eye_extent)?;
    let mut shaders_label = format!("ok ({} overrides)", shader_set.overridden.len());
    drop(shader_set);

    // Persistent settings (settings.toml) with the command line's session overrides.
    let mut settings = crate::panels::settings::Store::load(crate::panels::settings::default_path(), args.overrides);
    settings.given_agents = [(crate::agent::Backend::Codex, &args.codex), (crate::agent::Backend::Claude, &args.claude)].into_iter().filter(|(_, p)| p.is_some()).map(|(b, _)| b).collect();
    let mut env_cfg = EnvConfig::new(color_format, depth_format);
    // SteamVR draws a background of its own.
    env_cfg.bake_at_start = projection_layers;
    env_cfg.prepare_afterglow = projection_layers;
    env_cfg.start_afterglow = settings.effective().afterglow;
    env_cfg.view_count = 2;
    env_cfg.reverse_z = false;
    env_cfg.shader_dir = Some(args.env_dir.join("shaders"));
    env_cfg.params_path = Some(args.env_dir.join("env-params.toml"));
    let t_env = Instant::now();
    let mut env = Env::new(&vkc.env_context(), env_cfg).map_err(|e| anyhow::anyhow!("halcyon-env: {e}"))?;
    log::info!("[env] ready in {:.2} s", t_env.elapsed().as_secs_f32());
    if let Some(e) = env.last_error() {
        log::error!("[env] override files at startup: {e} (built-in version in use)");
    }
    env.set_mode(EnvMode::Home);
    settings.set_afterglow_available(env.has_afterglow());
    let mut ui = unsafe { UiGfx::new(&vkc, icons.clone())? };
    ui.select_sky(&mut env, settings.effective().afterglow);
    ui.follow_sky(&vkc, &env);
    let mut theme_file = read_theme(&args.theme);
    let mut theme_afterglow = settings.effective().afterglow;
    let mut theme_text = theme_for_sky(&theme_file, theme_afterglow);
    let can_curve = rt.as_ref().is_none_or(|x| x.caps().cylinder);
    let mut curve_radius = dashboard_curve_radius(&theme_text, can_curve);
    // Without a projection layer (SteamVR) each orb is a small panel that faces the head.
    let flat_orbs = !projection_layers || std::env::var_os("HALCYON_FLAT_ORBS").is_some();
    let mut orb_faces = crate::gfx::orb_flat::Faces::default();
    let mut orbs: Option<Orbs> = if args.orb {
        let octx = halcyon_orb::DeviceContext { instance: vkc.instance.clone(), physical_device: vkc.physical_device, device: vkc.device.clone() };
        match unsafe { Orbs::new(&octx, color_format, depth_format, &args.orb_dir, if flat_orbs { 1 } else { 2 }) } {
            Ok(o) => Some(o),
            Err(e) => {
                log::error!("[orb] disabled: {e}");
                None
            }
        }
    } else {
        None
    };

    // ------------------------------------------------------------ command recording
    let cmd_pool = unsafe {
        device.create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(vkc.queue_family).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER), None)?
    };
    let cmd = unsafe { device.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(cmd_pool).command_buffer_count(1))?[0] };
    let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None)? };
    let query_pool = unsafe { device.create_query_pool(&vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::TIMESTAMP).query_count(TS_COUNT), None)? };

    // ------------------------------------------------------------ dashboard + stream
    let mut dash = DashboardGuard(None);
    let mut stream_ctx: Option<Feeds> = None;
    // --direct: the monitor is made here. Through the extension, the stream starts when the
    // connector has an approved bridge (in the loop).
    if let (Some(_), Some(conn), None) = (&rt, conn, &connector) {
        let (importer, mods) = stream_importer(&vkc, args);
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
        stream_ctx = Some(Feeds::new(importer, mods, node_id, args.size)?);
    }
    let mut pointer_tx: Option<mpsc::Sender<InputCmd>> = link.as_ref().map(|l| l.spawn_input_worker());
    let (mut cmd_tx, mut cmd_rx) = match link.as_ref().map(|l| l.spawn_command_worker()) {
        Some((t, r)) => (Some(t), Some(r)),
        None => (None, None),
    };
    let fake = match &link {
        Some(Link::Fake(f)) => Some(f.clone()),
        _ => None,
    };
    let mut fake_stream: Option<FakeStream> = None;
    let mut logical = (args.size.0 as f64 / args.scale, args.size.1 as f64 / args.scale);
    let mut layout_checked = false;
    let mut windows = Windows::new(color_format, args.kernel, args.oversample);
    let mut mpanels = ModulePanels::new(color_format);
    mpanels.files_in_scene = projection_layers;
    let mut win_panels: Vec<WinPanel> = Vec::new();
    let mut fallback_layout: (u64, WindowLayout) = (u64::MAX, WindowLayout::default());
    let mut owner_rot = Quat::IDENTITY;
    let mut items_sent = 0u64;
    let mut layout_sent = 0u64;
    let mut text_focus_sent = None;
    let mut name_keys = crate::files::name::Keys::default();
    // The text box whose opening the keyboard was told of.
    let mut name_box = None;
    let mut aim_target: Option<String> = args.aim_at.clone();
    let mut fake_events: VecDeque<(u64, InputEvent)> = VecDeque::new();
    let mut fake_stick: Option<((f32, f32), u64)> = None;
    let mut last_clock = 0i64;
    let mut retained = Retained::default();
    let mut notices = Notices::new();
    notices.set_theme(&theme_text);
    let mut download_progress = Notices::dashboard_progress();
    download_progress.set_theme(&theme_text);
    // Files dragged into VR. Only with the bridge, which keeps their drag window in place.
    let mut files = crate::files::Files::new(icons.clone(), conn.is_some() && !args.direct);
    files.set_media_volume(settings.effective().media_volume);
    files.flat_guns = !projection_layers || std::env::var_os("HALCYON_FLAT_GUN").is_some();
    if let (Some(l), Some(pad)) = (&link, files.pad()) {
        let _ = l.state().pad.set(pad);
    }
    let films = crate::gfx::film::Films::new(&vkc);
    files.films(films.stores());
    // The held laser is off the windows: the drag window is under the pointer.
    let mut caught = false;
    let mut last_drawer = String::new();
    // The held trigger drags from an object, but the desktop knows of no button yet.
    let mut unpressed = false;
    let mut peek = Peek::default();

    // ------------------------------------------------------------ watcher, stdin
    let mut watched = modules.watched_paths();
    watched.push(args.theme.clone());
    let watcher = watch::start(args.shader_dir.clone(), args.env_dir.clone(), orbs.as_ref().map(|_| args.orb_dir.clone()), watched)
        .map_err(|e| log::error!("[watch] hot reload is off: {e:#}"))
        .ok();
    let (stdin_tx, stdin_rx) = mpsc::channel::<bool>();
    std::thread::spawn(move || {
        let mut line = String::new();
        loop {
            line.clear();
            match std::io::stdin().read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if stdin_tx.send(line.trim() == "q").is_err() {
                        break;
                    }
                }
            }
        }
    });

    // ------------------------------------------------------------ loop state
    let mut playspace = if libmonado && rt.as_ref().is_some_and(|r| r.caps().playspace) {
        match PlaySpace::connect() {
            Ok(mut p) => {
                p.apply_saved();
                Some(p)
            }
            Err(e) => {
                log::error!("[playspace] libmonado unavailable, play-space move is OFF: {e:#}");
                None
            }
        }
    } else {
        None
    };
    // Running VR games for the dashboard's games sub-dock.
    let mut games = rt.as_mut().filter(|_| !args.direct).map(Runtime::games);
    // Device batteries for the dashboard's status row (concept2), read through libmonado.
    let batteries = libmonado.then(crate::input::monado::Batteries::start);
    // Data for the dashboard's pages (apps, patch bay, system monitor, files).
    let mut pages = crate::pages::Pages::new(args.headless || args.fake_bridge, icons.clone());
    // Media players (MPRIS) for the dashboard's media bars.
    let mut media = if args.fake_bridge { crate::media::Media::fake(&icons) } else { crate::media::Media::start(icons.clone(), settings.effective().web_covers) };
    let mut audio_profile_started = false;
    // Voice models load on voice's worker thread; the agent process starts on the first request.
    // In-headset download of missing speech models (offer on a dictate press, progress, reload).
    let mut model_flow = {
        let backend = if args.voice_cpu { "cpu" } else { halcyon_voice::BACKEND };
        let setup = crate::panels::model_download::Setup {
            dir: halcyon_voice::models_dir(),
            enabled: args.voice && !args.fake_voice,
            user_main: args.voice_model.is_some(),
            want_partial: args.voice_partial_model.is_none(),
            // HALCYON_MODEL_URL points the download at a mirror or a local test server.
            base_url: std::env::var("HALCYON_MODEL_URL").ok().filter(|u| !u.is_empty()).unwrap_or_else(|| halcyon_voice::models::BASE_URL.to_string()),
        };
        crate::panels::model_download::ModelFlow::new(setup, backend, settings.voice_model_size())
    };
    let mut voice_reload = false;
    let mut host_pressed = [None; 2];
    let mut voice: Option<VoiceCtl> = make_voice(args, model_flow.size());
    let start_backend = settings.effective().agent_backend;
    if start_backend == Backend::Local {
        settings.local_model_given = args.agent_model.clone();
    }
    let mut local_models = crate::agent::local::Models::default();
    let mut listening = page::Listening::default();
    let mut local_pulls = crate::agent::pull::Pulls::default();
    let mut team = Team::default();
    team.sync(settings.effective().agents_on, start_backend, |b| make_agent(args, b, b == start_backend, settings.local_model()));
    if let Some(o) = orbs.as_mut() {
        o.sync(settings.effective().agents_on);
    }
    // The window that the local agent is to look at, and pictures of such on their way to it.
    let mut sight_want: Option<SightWant> = None;
    let mut sight_jobs: Vec<(std::thread::JoinHandle<()>, HostBuffer)> = Vec::new();
    // Kept ready while the local agent is on: making one takes most of a frame.
    let mut sight_spare: Option<HostBuffer> = None;
    // Who hears the present recording; none while dictating.
    let mut talking_to: Option<Backend> = None;
    if team.is_empty() {
        log::info!("[agent] off (settings or --no-agent)");
    }
    let mut haptics = Haptics::new(args.haptics.clone()).with_sound(crate::sound::Sound::spawn(crate::panels::settings::sound_cfg(&args.sound, &settings.effective())));
    haptics.cfg.hover_enabled = settings.effective().hover_haptics;
    // Preferred audio devices: applied now, the desktop's defaults restored on exit (worker thread).
    let mut audio = {
        let (o, i) = if pages.starts_on_desktop() || args.headless || args.fake_bridge {
            (None, None)
        } else {
            settings.audio_prefs()
        };
        crate::panels::audio::Audio::spawn(o, i)
    };
    let mut swallow_select = [false; 2];
    // A drag from a file object holds the left button for this hand; the trigger is up.
    let mut solo_drag: Option<usize> = None;
    let mut last_orb_hit: [bool; 2] = [false; 2];
    let mut last_hover_obj: [Option<(Key, String)>; 2] = [None, None];
    let mut dev_actions: Vec<(usize, Action)> = Vec::new();
    let mut press_info: [(Option<String>, String, u64); 2] = [(None, String::new(), 0), (None, String::new(), 0)];
    let mut last_voice_json = String::new();
    // The desktop keymap for the VR keyboard (FEATURES 7.5), re-sent when the layout changes.
    let keymap_rx = crate::keymap::watch();
    let mut last_keymap_json = String::new();
    let mut last_agent_rev = (u64::MAX, 0);
    let mut last_orb_sent: Vec<(Backend, Vec3)> = Vec::new();
    let mut last_agent_json = String::new();
    let mut last_orb_json = String::new();
    let mut last_held_json = String::new();
    let mut stats = Stats::new(snapshot);
    let mut hidden_since = Instant::now();
    // Seconds for both, in tests.
    let after = std::env::var("HALCYON_REST_AFTER").ok().and_then(|s| s.parse().ok()).map(Duration::from_secs);
    let (streams_after, skies_after) = (after.unwrap_or(STREAMS_REST), after.unwrap_or(SKY_LEAVES));
    let mut streams_rest = false;
    let mut placed_gen = None;
    // The desktop's layout, and which one it is.
    let mut layout_seen = (None, Arc::new(serde_json::Value::Null));
    let mut game_since: Option<Instant> = None;
    let mut sky_retry = Instant::now();
    let mut visible = !steamvr;
    let mut running = rt.is_none();
    let mut focused = rt.is_none();
    let mut exit_requested = false;
    let mut rt_events = Vec::new();
    let start = Instant::now();
    let mut frame_no: u64 = 0;
    let mut anchor: Option<(Vec3, Quat)> = None;
    let mut dashboard_distance = args.distance;
    let mut place_pending = true;
    // The grab bar's swing of the whole dashboard (`anchor.grab` / `anchor.release`).
    let mut swing: Option<crate::input::swing::Swing> = None;
    let mut px_per_tan: Option<f32> = None;
    let mut has_content = false;
    let mut active_hand = 1usize;
    let mut pressed_by: Option<usize> = None;
    let mut right_down_by: Option<usize> = None;
    let mut last_motion: Option<(f64, f64)> = None;
    let mut scroll_acc = 0.0f64;
    let mut input_events: Vec<InputEvent> = Vec::new();
    let mut last_frame_time = Instant::now();
    let mut borders = Borders::default();
    let mut buttons = Buttons::default();
    // Window staging (FEATURES 2.24, 2.25): predicted layouts, slides, placeholders.
    let mut stage = Stage::default();
    stage.debug_hold = std::env::var_os("HALCYON_DEBUG_PLACEHOLDERS").is_some();
    let mut stage_gen = u64::MAX;
    let mut last_mpp: Option<f32> = None;
    let mut resizer = Resizer::default();
    let mut window_controls = WindowControls::default();
    window_controls.set_theme(&theme_text);
    // The window whose bar each hand's laser is on (hover pulse).
    let mut last_bar_hover: [Option<String>; 2] = [None, None];
    let mut window_shadows = crate::panels::window_shadow::WindowShadows::default();
    let mut backdrop = 0.0f32;
    let debug_borders = std::env::var_os(border::DEBUG_ENV).is_some();
    let hold_cfg = HoldCfg { after_press: args.hold_press_ms as f64 / 1e3, after_release: args.hold_release_ms as f64 / 1e3, drag_deg: args.drag_deg };
    let mut hold = ClickHold::new(hold_cfg);
    let mut agent_lasers = Lasers::default();
    let mut page_holds = [0, 1].map(|_| PageHold::new(hold_cfg));
    let mut euro = OneEuro::new(args.one_euro.0, args.one_euro.1);
    let mut euro_owner: Option<usize> = None;
    let mut last_sent: Option<Hit> = None;
    let mut gestures = [Recogniser::new(0), Recogniser::new(1)];
    let mut dismiss_pressed = [false; 2];
    let mut press_target: [Target; 2] = [Target::Nothing; 2];
    let mut grab_hand: Option<usize> = None;
    let mut grab_log = Instant::now();
    let mut mod_hover: [Option<(Key, (f32, f32))>; 2] = [None, None];
    let mut mod_pressed: [Option<Key>; 2] = [None, None];
    // Module panel each hand's grip went down on (it gets the matching Up, wherever the laser is).
    let mut grip_panel: [Option<Key>; 2] = [None, None];
    // Hard-grip window gestures: detach, move, re-attach, dock (panels/window_grab.rs).
    let mut win_grab = WindowGrab::default();
    let mut show = ShowState::default();
    let mut capture_req: Option<(PathBuf, dev::ReplyTx<Result<Vec<String>, String>>)> = None;
    // Screenshot of Halcyon's own view (screenshot.rs): the system button's hold, `halcyonctl screenshot`.
    let mut sys_button = crate::screenshot::Hold::default();
    let mut shot_job: Option<crate::screenshot::Job> = None;
    // Hand and reply of the screenshot whose PNG is being written.
    let mut shot_saving: Option<(usize, Option<dev::ReplyTx<Result<String, String>>>)> = None;
    let (shot_tx, shot_rx) = mpsc::channel::<crate::screenshot::Saved>();
    let mut env_dirty = false;
    let mut next_headless = Instant::now();
    let mut last_layers;
    // Blocking the game's input while a hand is engaged with Halcyon (input/block.rs).
    let mut block_machine = crate::input::block::BlockMachine::default();
    let mut block_worker = libmonado.then(|| crate::input::block::BlockWorker::spawn(PlaySpace::connect, crate::input::block::RESCAN));
    let mut btn_down = 0u32;
    // The control legend (legend.rs), and controllers for it without a headset.
    let mut legend = crate::legend::Legend::default();
    let mut fake_pads = None;
    let mut panel_hints = crate::input::hints::PanelHints::default();
    let mut last_ids: Vec<String> = Vec::new();
    let module_names: HashMap<u32, String> = modules.ids().into_iter().map(|(id, n)| (id.0, n)).collect();
    let dashboard_module = module_names.iter().find_map(|(&id, name)| (name == "dashboard").then_some(halcyon_proto::ModuleId(id)));
    // The transcript widget of the agent module (`TRANSCRIPT` there).
    mpanels.prompt = module_names.iter().find_map(|(&id, name)| (name == "agent").then_some((halcyon_proto::ModuleId(id), halcyon_proto::PanelId(1))));
    let keyboard_panel = dashboard_module.map(|id| (id, halcyon_proto::PanelId(3)));
    log::info!(
        "[pointer] hold {} ms after a press, {} ms after a release, drag beyond {:.1} deg; smoothing {}",
        args.hold_press_ms,
        args.hold_release_ms,
        args.drag_deg,
        if args.smooth { "ON" } else { "off" }
    );
    if steamvr {
        log::info!("running. Open Halcyon with the SteamVR dashboard tab, bound toggle, halcyonctl toggle or <Enter>. q<Enter> / Ctrl+C quits.");
    } else {
        log::info!("running. Toggle with the menu/system button or <Enter> on stdin; q<Enter> / Ctrl+C quits.");
    }

    'main: loop {
        // ---- quit / stdin
        let mut quit = QUIT.load(Ordering::SeqCst) || args.seconds.is_some_and(|s| start.elapsed().as_secs_f32() > s);
        let mut toggles: Vec<String> = Vec::new();
        while let Ok(q) = stdin_rx.try_recv() {
            if q {
                quit = true;
            } else {
                toggles.push("stdin <Enter>".into());
            }
        }
        if quit && !exit_requested {
            exit_requested = true;
            log::info!("shutting down");
            match &mut rt {
                Some(x) if running => x.request_exit()?,
                _ => break 'main,
            }
        }

        // ---- GNOME extension: notice while it is not connected, then the normal startup steps
        if let Some(c) = connector.as_mut() {
            let polled = c.poll(Instant::now());
            match polled.notice {
                Some(n) => notices.set(crate::bridge::connect::NOTICE_KEY, n),
                None => notices.clear(crate::bridge::connect::NOTICE_KEY),
            }
            if let Some((b, node_id)) = polled.ready {
                connector = None;
                log::info!("[dbus] {} connected; starting the stream", crate::bridge::connect::Desktop::current().bridge());
                dash.0 = Some(Dashboard::Bridge(b.clone()));
                let (importer, mods) = stream_importer(&vkc, args);
                stream_ctx = Some(Feeds::new(importer, mods, node_id, args.size)?);
                let l = Link::Real(b.clone());
                if let Some(pad) = files.pad() {
                    let _ = l.state().pad.set(pad);
                }
                pointer_tx = Some(l.spawn_input_worker());
                let (t, r) = l.spawn_command_worker();
                cmd_tx = Some(t);
                cmd_rx = Some(r);
                bridge = Some(b);
                link = Some(l);
            }
        }
        if frame_no % 30 == 0 {
            // The dashboard module's file is missing or failed to load; clears when it loads (hot reload).
            match modules.list().iter().find_map(crate::panels::failures::dashboard_notice) {
                Some(n) => notices.set(crate::panels::failures::DASHBOARD_KEY, n),
                None => notices.clear(crate::panels::failures::DASHBOARD_KEY),
            }
        }
        // Speech model download: notice buttons, progress, and reloading the models when a file lands.
        {
            let mut fx = Vec::new();
            for (key, id) in notices.take_clicks().into_iter().chain(download_progress.take_clicks()) {
                if key == crate::panels::model_download::KEY {
                    fx.extend(model_flow.click(&id));
                }
            }
            fx.extend(model_flow.tick(Instant::now(), visible, voice.is_some(), &mut notices));
            for e in fx {
                match e {
                    crate::panels::model_download::Effect::SaveSize(size) => {
                        if let Err(e) = settings.set_voice_model_size(size) {
                            log::warn!("[settings] {e:#}");
                        }
                    }
                    crate::panels::model_download::Effect::ReloadVoice => voice_reload = true,
                }
            }
            if voice_reload && voice.as_ref().is_none_or(|v| v.can_reload()) {
                match (voice.as_mut(), voice_config(args, model_flow.size())) {
                    (_, None) => voice_reload = false,
                    (Some(v), Some(cfg)) => voice_reload = !v.reload(cfg),
                    (None, Some(cfg)) => {
                        voice = Some(VoiceCtl::new(cfg));
                        voice_reload = false;
                    }
                }
            }
        }
        notices.expire(Instant::now());
        notices.sync(&mut retained, dashboard_module);
        let progress_key = crate::panels::model_download::KEY;
        if let Some(progress) = model_flow.progress().filter(|_| visible) {
            download_progress.set(progress_key, progress);
        } else {
            download_progress.clear(progress_key);
        }
        download_progress.sync_above_status(&mut retained, dashboard_module, &notices);

        // ---- dev control (nothing is in flight here)
        while let Ok(r) = dev_rx.try_recv() {
            match r {
                Request::CaptureEyes { dir, reply } => {
                    if capture_req.is_some() {
                        reply.send(Err("a capture is already pending".into()));
                    } else {
                        capture_req = Some((dir, reply));
                    }
                }
                Request::Screenshot { reply } => {
                    if let Err(e) = start_screenshot(&mut shot_job, shot_saving.is_some(), 1, Some(reply), args.shader_dir.clone()) {
                        notices.set_for(crate::screenshot::NOTICE_KEY, crate::screenshot::failed_notice(&e), Instant::now() + crate::screenshot::NOTICE_FOR);
                    }
                }
                Request::ListModules { reply } => reply.send(serde_json::to_string_pretty(&modules.list()).unwrap_or_default()),
                Request::SetAim { target, reply } => {
                    if !args.fake_aim {
                        reply.send(Err("needs --fake-aim".into()));
                    } else if target == "default" {
                        aim_target = None;
                        reply.send(Ok(()));
                    } else {
                        match parse_aim(&target) {
                            Ok(_) => {
                                log::info!("[dev] aim at {target}");
                                aim_target = Some(target);
                                reply.send(Ok(()));
                            }
                            Err(e) => reply.send(Err(e)),
                        }
                    }
                }
                Request::Toggle => toggles.push("halcyonctl".into()),
                Request::Click { button, reply } => {
                    let pair = |press: InputEvent, release: InputEvent| vec![(frame_no + 1, press), (frame_no + 6, release)];
                    if args.fake_aim && let Some((_, y)) = button.split_once("stick:") {
                        // A flick of the thumbstick.
                        fake_stick = y.split_once(',').and_then(|(x, y)| {
                            // For a moment, or for the given number of frames.
                            let (y, frames) = y.split_once(',').unwrap_or((y, "6"));
                            Some(((x.parse().ok()?, y.parse().ok()?), frame_no + frames.parse::<u64>().ok()?))
                        });
                        reply.send(Ok(()));
                        continue;
                    }
                    let one = |e: InputEvent| Some(vec![(frame_no + 1, e)]);
                    let evs = match button.as_str() {
                        "down" => one(InputEvent::Select { hand: 1, pressed: true }),
                        "up" => one(InputEvent::Select { hand: 1, pressed: false }),
                        "grip" => one(InputEvent::Grip { hand: 1, pressed: true }),
                        "ungrip" => one(InputEvent::Grip { hand: 1, pressed: false }),
                        // Like the real button, which also clicks.
                        "a" => Some(vec![
                            (frame_no + 1, InputEvent::AButton { hand: 1, pressed: true }),
                            (frame_no + 1, InputEvent::Select { hand: 1, pressed: true }),
                            (frame_no + 6, InputEvent::AButton { hand: 1, pressed: false }),
                            (frame_no + 6, InputEvent::Select { hand: 1, pressed: false }),
                        ]),
                        "left" => Some(pair(InputEvent::Select { hand: 1, pressed: true }, InputEvent::Select { hand: 1, pressed: false })),
                        "right" => Some(pair(InputEvent::Back { hand: 1, pressed: true }, InputEvent::Back { hand: 1, pressed: false })),
                        _ => None,
                    };
                    match (args.fake_aim, evs) {
                        (false, _) => reply.send(Err("needs --fake-aim".into())),
                        (_, None) => reply.send(Err(format!("unknown button {button} (left | right | a | down | up | grip | ungrip | stick:X,Y[,FRAMES])"))),
                        (_, Some(e)) => {
                            log::info!("[dev] {button} click with the fake right ray");
                            fake_events.extend(e);
                            reply.send(Ok(()));
                        }
                    }
                }
                Request::OverGame { on, reply } => reply.send(if rt.is_none() {
                    env.set_mode(if on { EnvMode::OverGame } else { EnvMode::Home });
                    modules.broadcast(Topic::Overlay, Event::OverGame(on));
                    log::info!("[dev] over a game: {on}");
                    Ok(())
                } else {
                    Err("needs --headless".into())
                }),
                Request::Pads { name, reply } => {
                    fake_pads = crate::legend::Pad::named(&name);
                    reply.send(if fake_pads.is_some() || name.is_empty() { Ok(()) } else { Err(format!("unknown controllers {name}")) });
                }
                Request::Voice { action, arg, reply } => {
                    if action == "say" && let Some(a) = team.current() {
                        let px = match ctx.current().lasers[1] {
                            Some(PointTarget::Window { x, y, .. }) => Some((x, y)),
                            _ => None,
                        };
                        let page = link.as_ref().and_then(|l| page_at(&files, 1, px, &l.state().layout.lock().unwrap(), a.is_local()));
                        a.show(look_at(&files, 1, px, page, &mut sight_want));
                    }
                    let r = dev_voice(&action, &arg, &mut dev_actions, &mut voice, &mut team, &ctx, &haptics, orbs.as_ref());
                    reply.send(r);
                }
                Request::ReloadModules { reply } => {
                    let h = modules.reload_all_handle();
                    std::thread::spawn(move || reply.send(serde_json::to_string_pretty(&h.wait(Duration::from_secs(20))).unwrap_or_default()));
                }
            }
        }

        // ---- hot reload
        if let Some(w) = &watcher {
            while let Ok(c) = w.rx.try_recv() {
                match c {
                    Change::Shaders(Ok(set)) => {
                        let t = Instant::now();
                        let r = lasers.rebuild(&set).and(meshes.rebuild(&set)).and(downsampler.rebuild(&set)).and(compositor.rebuild(&set));
                        match r {
                            Ok(()) => {
                                shaders_label = format!("reloaded ({} overrides)", set.overridden.len());
                                log::info!("[shaders] reload OK: compile {:.0} ms (off-thread), pipelines {:.1} ms", set.compile_time.as_secs_f32() * 1e3, t.elapsed().as_secs_f32() * 1e3);
                                windows.mark_all_dirty();
                                mpanels.mark_all_dirty();
                            }
                            Err(e) => log::error!("[shaders] pipeline rebuild failed, previous pipelines stay: {e:#}"),
                        }
                    }
                    Change::Shaders(Err(e)) => {
                        shaders_label = "last reload FAILED (previous in use)".into();
                        log::error!("[shaders] reload FAILED, previous version stays in use:\n{e}");
                    }
                    Change::Env => env_dirty = true,
                    Change::Orb => {
                        if let Some(o) = orbs.as_mut() {
                            log::info!("[watch] orb theme / shaders changed, preparing off the frame thread");
                            o.changed();
                        }
                    }
                    Change::Module(p) => {
                        if p == args.theme {
                            let t = read_theme(&args.theme);
                            if t != theme_file {
                                theme_file = t;
                                theme_text = theme_for_sky(&theme_file, theme_afterglow);
                                curve_radius = dashboard_curve_radius(&theme_text, can_curve);
                                log::info!("[ui] theme {} changed; sent to the modules", args.theme.display());
                                notices.set_theme(&theme_text);
                                download_progress.set_theme(&theme_text);
                                window_controls.set_theme(&theme_text);
                                modules.broadcast(Topic::Theme, Event::Theme(theme_text.clone()));
                            }
                        } else {
                            modules.file_changed(&p);
                        }
                    }
                }
            }
        }
        if env_dirty {
            env_dirty = false;
            // halcyon-env compiles and bakes on this thread (see README: API change requested).
            match env.poll_reload() {
                None => {}
                Some(Ok(r)) => {
                    log::info!("[env] reload OK: compile {:.0} ms", r.compile.as_secs_f32() * 1e3);
                    if settings.effective().afterglow_unavailable && env.has_afterglow() {
                        settings.set_afterglow_available(true);
                        modules.broadcast(Topic::Bridge, Event::BusSignal { name: crate::panels::settings::SIGNAL.into(), body: settings.to_json() });
                    }
                    ui.forget_skies();
                    mpanels.mark_all_dirty();
                }
                Some(Err(e)) => log::error!("[env] reload FAILED (previous version stays in use): {e}"),
            }
        }

        // ---- the glass follows the sky, however the sky was changed
        let afterglow = settings.effective().afterglow;
        if afterglow != theme_afterglow {
            theme_afterglow = afterglow;
            theme_text = theme_for_sky(&theme_file, afterglow);
            notices.set_theme(&theme_text);
            download_progress.set_theme(&theme_text);
            window_controls.set_theme(&theme_text);
            modules.broadcast(Topic::Theme, Event::Theme(theme_text.clone()));
        }

        // ---- stream events
        if let Some(s) = stream_ctx.as_mut() {
            for e in s.poll(&device) {
                log::error!("[stream] error: {e}");
                notices.set_for(crate::panels::failures::CAPTURE_KEY, crate::panels::failures::capture_notice(&e), Instant::now() + NOTICE_SECS);
            }
        }

        // ---- runtime events
        if let Some(x) = rt.as_mut() {
            x.poll_events(&mut rt_events)?;
            for event in rt_events.drain(..) {
                match event {
                    RtEvent::Running(on) => running = on,
                    RtEvent::Focused(on) => focused = on,
                    RtEvent::Exit => break 'main,
                    // SteamVR's dashboard tab opens it, or brings it back to where the user is now.
                    RtEvent::Toggle(source) => if visible { place_pending = true } else { toggles.push(source) },
                    RtEvent::OverGame(over) => {
                        env.set_mode(if over { EnvMode::OverGame } else { EnvMode::Home });
                        modules.broadcast(Topic::Overlay, Event::OverGame(over));
                        log::info!("main session visible: {over} -> env mode {:?}; dashboard {}", env.mode(), if visible { "shown" } else { "hidden" });
                    }
                }
            }
            x.periodic(running);
        }
        if !running {
            files.stop_preview_film();
            if let Some((_, reply)) = capture_req.take() {
                reply.send(Err("the XR session is not running".into()));
            }
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }

        // ---- frame begin
        let t_wait = Instant::now();
        let frame = match rt.as_mut() {
            Some(x) => x.begin_frame()?,
            None => {
                next_headless += Duration::from_micros(11_111);
                let now = Instant::now();
                if next_headless > now {
                    std::thread::sleep(next_headless - now);
                } else {
                    next_headless = now;
                }
                FrameInfo { time: xr::Time::from_nanos(start.elapsed().as_nanos() as i64), should_render: true, period_ms: 11.111 }
            }
        };
        let FrameInfo { time, should_render, period_ms } = frame;
        let wait_ms = t_wait.elapsed().as_secs_f32() * 1e3;
        let t_cpu = Instant::now();
        stats.w.period_ms = period_ms;
        let dt = last_frame_time.elapsed().as_secs_f64().min(0.1);
        last_frame_time = Instant::now();
        frame_no += 1;
        let now = start.elapsed().as_secs_f64();
        let now_i = Instant::now();

        // ---- views, head, input
        let views: [xr::View; 2] = match &rt {
            Some(x) => x.views(&frame)?,
            None => headless_views(),
        };
        let head: Option<(Vec3, Quat)> = match &rt {
            Some(x) => x.head(&frame),
            None => Some((Vec3::new(0.0, 1.6, 0.0), Quat::IDENTITY)),
        };
        input_events.clear();
        let mut hands = match rt.as_mut() {
            Some(x) if focused => x.sync_input(&frame, &mut input_events)?,
            _ => [HandState::default(); 2],
        };
        while fake_events.front().is_some_and(|(f, _)| *f <= frame_no) {
            input_events.push(fake_events.pop_front().unwrap().1);
        }
        if let (true, None, Some((c, r))) = (args.fake_aim, hands[1].aim, anchor) {
            // From 25 cm right / 35 cm below / 60 cm in front of the anchor, at `--aim-at` /
            // `halcyonctl aim`, else 30 % from the left and 40 % from the top of the first window,
            // else the first module panel's centre.
            let named = aim_target.as_deref().and_then(|t| parse_aim(t).ok()).and_then(|a| match a {
                Aim::Dock(x, y) => dashboard_module.and_then(|id| mpanels.px_to_world(&(id, halcyon_proto::PanelId(1)), x, y)),
                Aim::Panel(p, x, y) => {
                    let id = dashboard_module.or_else(|| mpanels.map.keys().next().map(|k| k.0));
                    id.and_then(|id| mpanels.px_to_world(&(id, halcyon_proto::PanelId(p)), x, y))
                }
                Aim::Win(n, x, y) => win_panels.get(n).map(|p| p.px_to_world((x, y))),
                Aim::At(x, y, z) => Some(c + r * Vec3::new(x, y, z)),
                Aim::File(n, tile) => tile.map_or_else(|| files.aim_point(n, None), |t| files.aim_tile(n, t)),
                Aim::Node(n, action) => files.aim_point(n, Some(action)),
                Aim::Menu(n, second, part) => files.aim_menu(n, second, part),
                Aim::Button(n, i) => files.aim_button(n, i),
                Aim::Crop(n, x, y) => files.aim_crop(n, x, y),
                Aim::Bar(n, i) => files.aim_bar(n, i),
            });
            let first_win = win_panels.first().map(|p| p.px_to_world((p.source[0] + 0.3 * p.source[2], p.source[1] + 0.4 * p.source[3])));
            let target = named.or(first_win).or(mpanels.first_center()).unwrap_or(c);
            let origin = c + r * Vec3::new(0.25, -0.35, 0.6);
            // The laser of a gun starts beside the hand.
            let beside = files.gun_ray(1).map_or(Vec3::ZERO, |(from, way)| (from - origin).reject_from_normalized(way));
            let target = target - beside;
            hands[1].aim = Some(crate::xr::math::to_posef(origin, Quat::from_rotation_arc(Vec3::NEG_Z, (target - origin).normalize())));
        }
        fake_stick = fake_stick.filter(|s| s.1 > frame_no);
        if let Some((stick, _)) = fake_stick {
            hands[1].stick = stick;
        }
        // Controller buttons held, from the press / release events (bit = hand * 5 + button).
        if !focused {
            btn_down = 0;
        }
        for ev in &input_events {
            let (hand, bit, pressed) = match *ev {
                InputEvent::Select { hand, pressed } => (hand, 0, pressed),
                InputEvent::Menu { hand, pressed } => (hand, 1, pressed),
                InputEvent::Back { hand, pressed } => (hand, 2, pressed),
                InputEvent::AButton { hand, pressed } => (hand, 3, pressed),
                InputEvent::Grip { hand, pressed } => (hand, 4, pressed),
                InputEvent::WindowGrip { .. } => continue,
            };
            let mask = 1u32 << (hand * 5 + bit);
            if pressed {
                btn_down |= mask;
            } else {
                btn_down &= !mask;
            }
        }
        // The system / menu button: a short press toggles on release, a hold of 0.8 s takes a
        // screenshot instead (screenshot.rs). With the shortcut off it toggles on press, as before.
        if !focused {
            sys_button.cancel();
        }
        let shortcut_on = settings.effective().screenshot_shortcut;
        for ev in &input_events {
            if let InputEvent::Menu { hand, pressed } = *ev {
                let out = if pressed { sys_button.press(hand, now_i, shortcut_on) } else { sys_button.release(hand) };
                if let Some(crate::screenshot::Out::Toggle(h)) = out {
                    toggles.push(format!("menu ({})", HANDS[h]));
                }
            }
        }
        for out in sys_button.update(now_i) {
            if let crate::screenshot::Out::HoldReached(h) = out {
                haptics.custom(h, 0.15, 20);
                if let Err(e) = start_screenshot(&mut shot_job, shot_saving.is_some(), h, None, args.shader_dir.clone()) {
                    notices.set_for(crate::screenshot::NOTICE_KEY, crate::screenshot::failed_notice(&e), Instant::now() + crate::screenshot::NOTICE_FOR);
                }
            }
        }

        // ---- toggle (PLAN 3.6)
        if let Some(src) = toggles.first() {
            visible = !visible;
            log::info!(
                "TOGGLE by {src} -> dashboard {} (env {:?}: {})",
                if visible { "SHOWN" } else { "HIDDEN" },
                env.mode(),
                match (env.mode(), visible) {
                    (EnvMode::Home, _) => "sky, floor and lasers stay",
                    (EnvMode::OverGame, true) => "dashboard and lasers over the game",
                    (EnvMode::OverGame, false) => "nothing of Halcyon is drawn",
                }
            );
            modules.broadcast(Topic::Overlay, Event::OverlayVisible(visible));
            if let Some(l) = &link {
                let l = l.clone();
                std::thread::spawn(move || {
                    let _ = l.set_dashboard_visible(visible);
                });
            }
            swing = None;
            if visible {
                place_pending = true;
            } else {
                files.let_go(now);
                files.pause_all();
                (caught, last_motion, peek.since) = (false, None, None);
                if let (Some(h), Some(tx), false) = (pressed_by.take(), &pointer_tx, std::mem::take(&mut unpressed)) {
                    let _ = tx.send(InputCmd::Button(1, false));
                    log::info!("released left button held by {} (overlay hidden)", HANDS[h]);
                }
                let mut acts = Vec::new();
                for g in &mut gestures {
                    if g.right_held() {
                        g.cancel(&mut acts);
                    }
                }
                if !acts.is_empty() {
                    if let (Some(_), Some(tx)) = (right_down_by.take(), &pointer_tx) {
                        let _ = tx.send(InputCmd::Button(3, false));
                    }
                }
            }
        }
        let over_game = env.mode() == EnvMode::OverGame;

        // ---- hidden for a while: the desktop need not send pictures that nobody sees
        if visible {
            hidden_since = now_i;
        }
        let rest = now_i.duration_since(hidden_since) >= streams_after;
        if rest != std::mem::replace(&mut streams_rest, rest) && stream_ctx.is_some() {
            log::info!("[stream] {}", if rest { "hidden for a while: the window streams pause" } else { "shown again: the window streams go on" });
        }

        // ---- a sky takes much graphics memory: only the one that is seen is there, and none in a game
        if !over_game && projection_layers {
            game_since = None;
            env.free_other_sky(frame_no - 1);
            if !env.has_sky() && now_i >= sky_retry {
                match env.rebake_sky(SKY_SLICE) {
                    Ok(true) => log::info!("[env] the sky is there"),
                    Ok(false) => {}
                    Err(e) => {
                        log::error!("[env] the sky is not back yet: {e}");
                        sky_retry = now_i + SKY_RETRY;
                    }
                }
            }
            if ui.follow_sky(&vkc, &env) {
                mpanels.mark_all_dirty();
            }
        } else if over_game && !visible && now_i.duration_since(*game_since.get_or_insert(now_i)) >= skies_after && !env.is_bare() {
            env.free_skies(frame_no - 1);
            log::info!("[env] over a game: the sky leaves the graphics card");
        }
        // Every frame is waited for.
        unsafe { env.retire_completed(frame_no - 1) };

        // ---- anchor: centre the primary slot in front of the head at start / on show
        if place_pending {
            if let Some((hp, hr)) = head {
                let (p, r) = place_by_yaw(hp, hr, dashboard_distance);
                anchor = Some((p, r));
                place_pending = false;
                log::info!("anchor placed at ({:.2}, {:.2}, {:.2})", p.x, p.y, p.z);
            }
        }
        if let Some(s) = &mut swing {
            match (head, hands[s.hand].aim) {
                (Some((hp, _)), Some(a)) => {
                    if let Some(distance) = s.adjust_distance(hands[s.hand].stick.1, dt as f32) {
                        dashboard_distance = distance;
                    }
                    anchor = Some(s.update(hp, to_quat(a.orientation) * Vec3::NEG_Z));
                }
                _ => swing = None,
            }
        }

        // ---- dashboard geometry: window panels from the module's placement (or the built-in one)
        let win_count = link.as_ref().map(|l| l.state().windows.load(Ordering::SeqCst)).unwrap_or(-1);
        let frames = Frames { anchor, head, hands: [0, 1].map(|h| hands[h].aim.map(|a| (to_vec3(a.position), to_quat(a.orientation)))) };
        let module_layout = retained.windows.iter().find(|(m, _)| modules.granted(**m, &Capability::Windows));
        let layout_gen = link.as_ref().map(|l| l.state().layout_gen.load(Ordering::SeqCst)).unwrap_or(0);
        if module_layout.is_none() && fallback_layout.0 != layout_gen {
            fallback_layout = (layout_gen, built_in_layout(link.as_ref(), args, logical));
        }
        // The state of a bridge that connects anew counts from the start.
        let layout_key = link.as_ref().map(|l| (Arc::as_ptr(l.state()) as usize, layout_gen));
        let new_layout = layout_key != layout_seen.0;
        if new_layout {
            let json = link.as_ref().map(|l| l.state().layout.lock().unwrap().clone()).unwrap_or(serde_json::Value::Null);
            layout_seen = (layout_key, Arc::new(json));
        }
        let layout_json = layout_seen.1.clone();
        // ---- staging: the extension's layout feeds the predictor; while a layout change is
        // predicted (or previewed) the windows are placed from the predicted layout (FEATURES 2.25).
        if let Some(l) = &link {
            let g = l.state().layout_gen.load(Ordering::SeqCst);
            if g != stage_gen {
                stage_gen = g;
                if let Ok(ext) = serde_json::from_value::<halcyon_layout::ExtLayout>(l.state().layout.lock().unwrap().clone()) {
                    // Use the very same snapshot for monitor scaling and window
                    // places, even if another LayoutChanged arrives now.
                    if let Some(m) = &ext.monitor {
                        logical = (m.width as f64, m.height as f64);
                    }
                    window_controls.set_monitor_scale(ext.scale());
                    if let Some(s) = stream_ctx.as_mut() {
                        s.follow(&ext.capture_nodes(), &device);
                    }
                    stage.set_layout(g, ext, now);
                }
            }
        }
        stage.tick(now);
        if let Some(m) = module_layout.and_then(|(_, layout)| placement::tile_mpp(layout)) {
            last_mpp = Some(m);
        }
        let design_distance = if module_layout.is_some() { halcyon_layout::spec::ANCHOR_DISTANCE_DEFAULT } else { args.distance };
        // Nobody sees the windows over a game while hidden: they are only placed anew when the layout changes.
        let idle = !visible && over_game && placed_gen == Some(layout_gen);
        placed_gen = Some(layout_gen);
        let staged_layout = stage.effective(now).filter(|_| !idle).map(|ext| {
            let settings = placement::settings_for_mpp(stage.base(), last_mpp);
            placement::layout_with(ext, design_distance, &settings, visible)
        });
        let win_layout = match (&staged_layout, module_layout) {
            (Some(l), _) => l,
            (None, Some((_, w))) => w,
            (None, None) => &fallback_layout.1,
        };
        if staged_layout.is_none() && !idle {
            if let Some(m) = placement::tile_mpp(win_layout) {
                last_mpp = Some(m);
            }
        }
        let window_curve = if module_layout.is_none_or(|(m, _)| Some(*m) == dashboard_module) {
            placement::window_curve(win_layout, curve_radius, design_distance)
        } else {
            0.0
        };
        if !idle {
            win_panels = placement::resolve_all(win_layout, &frames, window_curve, design_distance);
            window_controls.apply_scales(&mut win_panels);
        }
        // A built-in page covers the row without changing the extension's tiled windows.
        let page_open = dashboard_module.is_some_and(|module| [6, 20, 21, crate::files::browser::PANEL.0].into_iter().any(|id| {
            retained.panels.contains_key(&(module, halcyon_proto::PanelId(id)))
        }));
        // Only draw windows there is a picture of.
        let stage_out = if idle { Default::default() } else {
            let has_frame = |k: &str| windows.has_frame(k);
            let captured = |p: &WinPanel| picture_of(p, &stage, stream_ctx.as_ref(), fake_stream.as_ref(), logical, false).is_some();
            let shown: std::collections::HashSet<String> = win_panels.iter().filter(|p| captured(p)).map(|p| p.key.clone()).collect();
            let out = stage.process(dt as f32, &mut win_panels, &FrameCtx { captured: &|p| shown.contains(&p.key), has_frame: &has_frame });
            windows.alpha.clone_from(&out.alpha);
            out
        };
        if page_open {
            win_panels.retain(|p| p.instance != halcyon_proto::windows::WindowInstance::Tile);
        }
        if !(visible && focused && has_content && (stream_ctx.is_some() || fake.is_some())) {
            win_grab.cancel();
        }
        // ---- file objects: they follow the hands; a hand that holds one has the stick for it
        if visible && focused {
            files.frame(now, dt as f32, frames.hands, head.map(|h| h.0), (!over_game).then(|| env.params().grid.floor_y));
            for h in 0..2 {
                if swing.is_none_or(|s| s.hand != h) && !win_grab.holding(h) && files.stick(h, hands[h].stick) {
                    hands[h].stick = (0.0, 0.0);
                }
            }
        } else {
            files.let_go(now);
        }
        // Give the dashboard mover first use of the grabbing hand's stick.
        for h in 0..2 {
            if swing.is_none_or(|s| s.hand != h) {
                win_grab.stick(h, hands[h].stick, dt as f32);
            }
        }
        // The drop preview's slot stands where the layout puts it, not under the laser.
        let preview_slot = stage.preview().and_then(|(k, _)| win_panels.iter().find(|p| p.key == k).cloned());
        let grab_actions = win_grab.update(window_grab::FrameIn {
            head: head.map(|h| h.0),
            rays: frames.hands.map(|a| a.map(|(p, r)| (p, r * Vec3::NEG_Z))),
            aims: frames.hands,
            anchor: anchor.filter(|_| !page_open),
            main_slot_size: stage.main_slot_size(last_mpp),
            main: stage.main_window(),
            origin: &|w| stage.origin(w),
            curve_radius: window_curve,
            panels: &mut win_panels,
        });
        window_grab_actions(grab_actions, cmd_tx.as_ref(), &mut haptics, &mut stage, now);
        if let Some(slot) = preview_slot {
            if let Some(p) = win_panels.iter_mut().find(|p| p.key == slot.key) {
                *p = slot;
            }
        }
        // Dragging a detached window over the row previews the layout; leaving it restores it.
        stage.set_preview(win_grab.drop_preview());
        // The empty side slot (FEATURES 2.12a) while a window is carried, unless the preview
        // already shows the window in it. Outlined like an insertion slot, drawn below.
        // Both hint outlines (main and side) keep the default slot's shape, whatever window is
        // carried; the one a release would use is drawn brighter, below.
        let slot_panel = |key: &str, r: halcyon_layout::grab::DropRect| {
            let mut p = win_panels.iter().find(|p| p.popup_of.is_none())?.clone();
            p.key = key.into();
            p.window = String::new();
            p.pos = r.pose.position;
            p.rot = r.pose.rotation;
            p.size = (r.half.x * 2.0, r.half.y * 2.0);
            p.curve_radius = window_curve;
            p.interactive = false;
            Some(p)
        };
        let side_panel = win_grab.side_slot().and_then(|r| slot_panel(SIDE_SLOT_KEY, r));
        let home_panel = win_grab.home_slot().and_then(|r| slot_panel(HOME_SLOT_KEY, r));
        let occupied_panel = win_grab.occupied_slot().and_then(|r| slot_panel(OCCUPIED_SLOT_KEY, r));
        let main_panel = win_grab.main_slot().and_then(|r| slot_panel(MAIN_SLOT_KEY, r));
        let win_curved = win_layout.curved || win_panels.iter().any(|p| p.curve_radius > 0.0);
        if link.is_some() && new_layout {
            // Window opens/closes for the context's recent interactions.
            let lay = &layout_json;
            let ids: Vec<String> = lay["tiles"].as_array().into_iter().chain(lay["pinned"].as_array()).flatten().filter_map(|t| t["id"].as_str().map(String::from)).collect();
            for id in ids.iter().filter(|i| !last_ids.contains(i)) {
                ctx.interaction(now, "window_opened", serde_json::json!({ "id": id }));
            }
            for id in last_ids.iter().filter(|i| !ids.contains(i)) {
                ctx.interaction(now, "window_closed", serde_json::json!({ "id": id }));
            }
            last_ids = ids;
            last_ids.dedup();
        }
        let windows_shown = visible && has_content && (stream_ctx.is_some() || fake.is_some());
        let shown_panels: &[WinPanel] = if windows_shown { &win_panels } else { &[] };

        // ---- placeholder icons while waiting for a safe capture
        windows.icon_slots.clear();
        windows.icon_time = now;
        if windows_shown {
            let items = link.as_ref().map(|l| l.state().items.lock().unwrap().clone()).unwrap_or_default();
            for (key, window) in &stage_out.placeholders {
                let Some(p) = win_panels.iter().find(|p| &p.key == key) else { continue };
                let app = items.iter().find(|i| i["id"].as_str() == Some(window)).and_then(|i| i["app_id"].as_str()).map(|a| format!("app:{a}"));
                let icon = app.filter(|a| icons.path(a).is_some()).unwrap_or_else(|| HALCYON_ICON.to_owned());
                windows.icon_slots.push(IconSlot { icon, pos: p.pos, rot: p.rot, curve_radius: p.curve_radius, size: p.size });
            }
            // The incoming slot of a drop preview (FEATURES 2.23).
            // The drop target's outline is bright: green over an empty slot, yellow over a window;
            // the other empty slots' are dim hints. The previewed window's own shape is not outlined.
            let target = win_grab.target();
            let occupied = stage.preview().is_some_and(|(_, o)| o);
            if occupied_panel.is_some() {
                borders.show(OCCUPIED_SLOT_KEY, BorderStyle::Replacement, 1.0);
            }
            for (key, shown, this) in [
                (MAIN_SLOT_KEY, main_panel.is_some(), window_grab::DropTarget::Main),
                (SIDE_SLOT_KEY, side_panel.is_some(), window_grab::DropTarget::Side),
                (HOME_SLOT_KEY, home_panel.is_some(), window_grab::DropTarget::Home),
            ] {
                if !shown {
                    continue;
                }
                if target == Some(this) {
                    borders.show(key, if occupied { BorderStyle::Replacement } else { BorderStyle::Target }, 1.0);
                } else {
                    borders.show(key, BorderStyle::Insertion, 0.35);
                }
            }
        }

        // Dev flag: show a border around each window slot.
        if debug_borders {
            for p in shown_panels.iter().filter(|p| p.popup_of.is_none()) {
                borders.show(&p.key, BorderStyle::Insertion, 1.0);
            }
        }

        // ---- the orb: pose from the anchor (or the grabbing hand), animation from voice / agent
        let rec_hand_red = voice.as_ref().is_some_and(|v| v.active());
        if let Some(all) = orbs.as_mut() {
            if !visible || !focused {
                all.end_grabs();
            }
            let level = voice.as_ref().filter(|v| v.active()).map(|v| v.level());
            let hears = talking_to.or(team.selected());
            for o in all.iter_mut() {
                if let Some(a) = o.grabbing().and_then(|h| hands[h].aim) {
                    o.update_grab((to_vec3(a.position), to_quat(a.orientation)), anchor);
                }
                o.place(anchor);
                let pulses = team.take_pulses(o.backend);
                o.drive(now, level.filter(|_| hears == Some(o.backend)), team.state(o.backend), pulses);
            }
            all.apply_ready(frame_no.saturating_sub(1));
        }

        // ---- lasers + hits
        let mut scene = LaserScene::default();
        let mut pointers = [crate::runtime::Pointer::default(); 2];
        let mut orb_hit = [None; 2];
        let mut raw: [Option<(Hit, usize)>; 2] = [None, None];
        let mut mhit: [Option<(Key, (f32, f32), Vec3, Quat)>; 2] = [None, None];
        let mut rays: [Option<(Vec3, Vec3)>; 2] = [None, None];
        let mut bhit: [Option<ButtonHit>; 2] = [None, None];
        let mut control_hit = [None; 2];
        files.open(windows_shown && layout_json["ready"].as_bool() == Some(true));
        resizer.update(now, shown_panels);
        let resize_preview = resizer.shown();
        // Which hand's laser is on a Halcyon surface (set below, after the hits are known).
        let mut halcyon_hit = [false; 2];
        // Window buttons (FEATURES 4.6) are hidden, and cannot be pointed at, during a resize or grip drag.
        let hide_buttons = resizer.is_dragging() || win_grab.holding(0) || win_grab.holding(1);
        let floor_y = env.params().grid.floor_y;
        let mut wire_ends = [None; 2];
        let mut keyboard_rays = [None; 2];
        let files_page = dashboard_module.map(|m| (m, crate::files::browser::PANEL));
        files.show_large(visible && focused);
        files.show_page(visible && focused && files_page.is_some_and(|k| retained.panels.contains_key(&k)));
        for h in 0..2 {
            let Some(aim) = hands[h].aim else { continue };
            let origin = to_vec3(aim.position);
            let dir = to_quat(aim.orientation) * Vec3::NEG_Z;
            if visible && focused
                && let Some(k) = keyboard_panel
                && let Some((_, t, _, _, _)) = mpanels.hit_panel(k, origin, dir)
            {
                keyboard_rays[h] = Some(((origin, to_quat(aim.orientation)), t));
            }
            // The gun's laser is the only one of its hand, and nothing behind hears of a shot.
            if let Some((from, way)) = files.gun_ray(h) {
                let ground = if !over_game && way.y < 0.0 && from.y >= floor_y { (from.y - floor_y) / -way.y } else { f32::INFINITY };
                let mut len = LASER_NO_HIT_M.min(ground);
                let mut behind = Behind::Nothing;
                if let Some((i, t, ..)) = placement::hit(shown_panels, from, way).filter(|hit| hit.1 < len) {
                    (len, behind) = (t, Behind::Window(&shown_panels[i].key));
                }
                if let Some((k, t, xy, p, _)) = mpanels.hit(from, way).filter(|hit| visible && hit.1 < len) {
                    (len, behind) = (t, Behind::Panel);
                    if focused && Some(k) == files_page {
                        files.on_page(h, retained.object_at(k.0, k.1, xy.0, xy.1).map(|o| o.object.id.as_str()), xy, p);
                    }
                }
                if let Some(b) = files.aim_gun(h, behind, len).filter(|_| visible) {
                    let color = wire_color(b.node);
                    pointers[h].beam = Some((from, way, b.len, color));
                    let rot = Quat::from_rotation_arc(Vec3::NEG_Z, way);
                    scene.beams.push((Mat4::from_scale_rotation_translation(Vec3::new(1.0, 1.0, b.len * 0.5), rot, from + way * (b.len * 0.5)), color.extend(if b.lands { 0.6 } else { 0.0 })));
                    if b.lands {
                        // A dot at its end, across the laser.
                        let r = RING_RADIUS_MM / 1000.0;
                        let (at, turn, color) = (from + way * (b.len - 0.008), Quat::from_rotation_arc(Vec3::Z, -way), color.extend(RING_RADIUS_MM));
                        scene.rings.push((Mat4::from_scale_rotation_translation(Vec3::new(r, r, 1.0), turn, at), color));
                        pointers[h].ring = Some((at, turn, color));
                    }
                    if let Some(key) = b.window {
                        borders.show(&key, BorderStyle::Target, 1.0);
                    }
                }
                // While a shot looks into a window, the pointer of its drag is where the laser was. It
                // moves a little, as apps only look at a drag that does.
                if let Some((from, way)) = files.shot_ray(h)
                    && let Some((i, _, px, p)) = placement::hit(shown_panels, from, way)
                {
                    let px = (px.0 + f64::from(frame_no as u32 % 4 / 2), px.1);
                    (raw[h], rays[h]) = (Some((Hit { px, world: p }, i)), Some((from, way)));
                }
                halcyon_hit[h] = true;
                continue;
            }
            // A hand that holds a file object points at nothing else.
            if let Some(ahead) = files.held_ahead(h).filter(|_| !files.solo(h)) {
                let page = files_page.and_then(|k| mpanels.hit_panel(k, origin, dir));
                let front = [
                    placement::hit(shown_panels, origin, dir).map(|hit| (hit.1, Some(Surface::Window))),
                    mpanels.hit(origin, dir).filter(|hit| Some(hit.0) != files_page).map(|hit| (hit.1, None)),
                    page.as_ref().map(|hit| (hit.1, Some(Surface::Page))),
                ];
                let front = front.into_iter().flatten().min_by(|a, b| a.0.total_cmp(&b.0));
                // Grey up to a surface that would take it; else up to the object, if that is far away.
                let takes = files.aim_held(h, (origin, to_quat(aim.orientation)), front).filter(|_| visible);
                let beam = takes.map(|d| (d, LASER_GREY)).or((ahead > 0.3).then_some((ahead, LASER_AMBER_HIT.truncate())));
                if let Some((len, color)) = beam {
                    let rot = Quat::from_rotation_arc(Vec3::NEG_Z, dir);
                    pointers[h].beam = Some((origin, dir, len, color));
                    scene.beams.push((Mat4::from_scale_rotation_translation(Vec3::new(1.0, 1.0, len * 0.5), rot, origin + dir * (len * 0.5)), color.extend(0.35)));
                }
                // Let go over the file manager, the object goes in there.
                if let Some((k, _, xy, p, _)) = page.filter(|_| matches!(front, Some((_, Some(Surface::Page)))) && !files.aims_at_object(h)) {
                    files.on_page(h, retained.object_at(k.0, k.1, xy.0, xy.1).map(|o| o.object.id.as_str()), xy, p);
                }
                halcyon_hit[h] = true;
                continue;
            }
            rays[h] = Some((origin, dir));
            let floor_distance = if !over_game && dir.y < 0.0 && origin.y >= floor_y {
                (origin.y - floor_y) / -dir.y
            } else {
                f32::INFINITY
            };
            let mut len = LASER_NO_HIT_M.min(floor_distance);
            if let Some((i, t, px, p)) = placement::hit(shown_panels, origin, dir).filter(|hit| hit.1 < floor_distance) {
                len = t;
                raw[h] = Some((Hit { px, world: p }, i));
            }
            if visible {
                let capture = mod_pressed[h].or(grip_panel[h]).filter(|k| {
                    Some(k.0) == dashboard_module && (k.1.0 == 21 || (k.1.0 == 5 && mod_pressed[h].is_some()))
                });
                let captured = capture.and_then(|key| mpanels.captured_hit(key, origin, dir));
                if let Some((k, t, xy, p, rot)) = captured.or_else(|| mpanels.hit(origin, dir)) {
                    if t < len || captured.is_some() {
                        len = t;
                        raw[h] = None;
                        mhit[h] = Some((k, xy, p, rot));
                    }
                }
            }
            // A window button beats whatever is behind it, but not what is in front of it.
            if visible && focused && windows_shown && !files.carries(h) {
                if let Some(b) = buttons::pick(shown_panels, |k| buttons.pickable(k, hide_buttons), origin, dir).filter(|b| b.t < len) {
                    len = b.t;
                    raw[h] = None;
                    mhit[h] = None;
                    bhit[h] = Some(b);
                }
            }
            if focused && windows_shown && !win_grab.holding(h) && !files.carries(h) {
                if let Some((t, target)) = window_controls.pick(shown_panels, &layout_json, resize_preview.as_ref(), origin, dir).filter(|(t, _)| *t < len) {
                    len = t;
                    raw[h] = None;
                    mhit[h] = None;
                    bhit[h] = None;
                    control_hit[h] = Some(target);
                }
            }
            if let (true, Some(o)) = (visible && anchor.is_some() && !files.carries(h), orbs.as_ref()) {
                if let Some((whose, hit)) = o.hit(origin, dir).filter(|(_, hit)| hit.distance < len) {
                    len = hit.distance;
                    raw[h] = None;
                    mhit[h] = None;
                    bhit[h] = None;
                    control_hit[h] = None;
                    orb_hit[h] = Some((whose, hit));
                }
            }
            // A window carried by its bar: the laser ends at the bar (over a slot the preview shows
            // the window there instead), and nothing else is pointed at.
            let bar_reach = win_grab.bar_held(h).map(|(_, reach)| reach);
            if let Some(reach) = bar_reach {
                if win_grab.target().is_none() {
                    len = reach.min(floor_distance);
                }
                (raw[h], mhit[h], orb_hit[h], bhit[h], control_hit[h]) = (None, None, None, None, None);
            }
            // A file object is in front of what is behind it, but not in the way of a drag.
            let dragging = files.carries(h) || pressed_by == Some(h) || right_down_by == Some(h) || mod_pressed[h].is_some() || resizer.is_dragging() || window_controls.dragging_hand() == Some(h) || win_grab.holding(h);
            let mut on_file = false;
            // Only the keyboard is moved with a grip. On another panel it means nothing, and a hand often
            // squeezes a little while it points.
            let moves_keyboard = grip_panel[h].is_some_and(|k| Some(k) == keyboard_panel);
            if visible && focused && !dragging && !moves_keyboard {
                if let Some(p) = files.point(h, (origin, to_quat(aim.orientation)), len) {
                    len = p.distance;
                    (raw[h], mhit[h], orb_hit[h], bhit[h], control_hit[h]) = (None, None, None, None, None);
                    on_file = true;
                }
            }
            if visible && focused && dragging {
                files.drag_in_folder(h, (origin, to_quat(aim.orientation)), now);
            }
            if visible && focused && pressed_by == Some(h)
                && let Some(d) = files.point_window_drop(h, (origin, to_quat(aim.orientation)), len)
            {
                len = d;
                (raw[h], mhit[h], orb_hit[h], bhit[h], control_hit[h]) = (None, None, None, None, None);
                on_file = true;
            }
            // Nodes and objects catch a wire, so that it never lets go into what is behind them.
            // What the hand has sent to a surface follows the laser over that.
            if visible && files.sent(h) {
                let on = match (mhit[h], raw[h]) {
                    (Some(m), _) => (Some(m.0) == files_page).then_some(Surface::Page),
                    (None, on) => on.map(|_| Surface::Window),
                };
                if let Some(d) = files.follow_sent(h, (origin, to_quat(aim.orientation)), len, on) {
                    len = d;
                    (raw[h], mhit[h]) = (None, None);
                    on_file = true;
                }
            } else if visible && focused && dragging && let Some(d) = files.catch_wire(h, (origin, to_quat(aim.orientation)), len) {
                len = d;
                (raw[h], mhit[h], orb_hit[h], bhit[h], control_hit[h]) = (None, None, None, None, None);
                on_file = true;
            }
            if visible && files_page.is_some_and(|p| mhit[h].is_some_and(|m| m.0 == (p.0, crate::panels::module_panels::DRAWER))) {
                files.on_drawer();
            }
            // On the file manager it stays where it is for a click, as in windows.
            let on_page = mhit[h].filter(|m| Some(m.0) == files_page);
            let live = on_page.map(|(_, xy, p, rot)| (Hit { px: (xy.0.into(), xy.1.into()), world: p }, rot));
            if let (Some((at, rot)), Some((k, ..))) = (page_holds[h].point(now, (origin, dir), live), on_page) {
                mhit[h] = Some((k, (at.px.0 as f32, at.px.1 as f32), at.world, rot));
            }
            if visible && focused && let Some((k, xy, p, _)) = mhit[h].filter(|m| Some(m.0) == files_page) {
                files.on_page(h, retained.object_at(k.0, k.1, xy.0, xy.1).map(|o| o.object.id.as_str()), xy, p);
            }
            wire_ends[h] = Some(origin + dir * len);
            let hit_any = on_file || bar_reach.is_some() || raw[h].is_some() || mhit[h].is_some() || orb_hit[h].is_some() || bhit[h].is_some() || control_hit[h].is_some();
            halcyon_hit[h] = (hit_any || files.engaged(h)) && visible;
            let mid = origin + dir * (len * 0.5);
            let rot = Quat::from_rotation_arc(Vec3::NEG_Z, dir);
            // The beam keeps some strength where it lands and fades out in the air.
            let far = if hit_any { 0.35 } else { 0.0 };
            let color = match (h, hit_any) {
                (1, _) if rec_hand_red => Vec4::new(1.0, 0.18, 0.15, 1.0),
                (_, false) => LASER_AMBER,
                (_, true) => LASER_AMBER_HIT,
            };
            if len > 0.0 {
                pointers[h].beam = Some((origin, dir, len, color.truncate()));
                scene.beams.push((Mat4::from_scale_rotation_translation(Vec3::new(1.0, 1.0, len * 0.5), rot, mid), color.truncate().extend(far)));
            }
            if let Some((_, hit)) = orb_hit[h] {
                let s = RING_RADIUS_MM / 1000.0;
                let surface_rot = Quat::from_rotation_arc(Vec3::Z, hit.normal);
                let surface_pos = hit.position + hit.normal * RING_LIFT;
                scene.rings.push((Mat4::from_scale_rotation_translation(Vec3::new(s, s, 1.0), surface_rot, surface_pos), color.truncate().extend(RING_RADIUS_MM)));
            }
        }
        files.frame_page();
        // What is connected shows faintly; then the wires in a hand.
        let mut wires = if visible { files.faint_wires() } else { Vec::new() };
        for h in 0..2 {
            let Some(w) = files.wire(h, wire_ends[h]).filter(|_| visible) else { continue };
            if let Some(d) = (w.to - w.from).try_normalize() {
                pointers[h].wire = Some((w.from, d, w.from.distance(w.to), if w.refused { WIRE_GREY } else { wire_color(w.node) }));
            }
            wires.push(w);
        }
        for w in wires {
            let way = w.to - w.from;
            let Some(d) = way.try_normalize() else { continue };
            // It hangs a little.
            let sag = Vec3::NEG_Y * (way.length() * 0.12).min(0.15);
            let at = |t: f32| w.from + way * t + sag * (4.0 * t * (1.0 - t));
            for i in 0..WIRE_PIECES {
                let (a, b) = (at(i as f32 / WIRE_PIECES as f32), at((i + 1) as f32 / WIRE_PIECES as f32));
                let rot = Quat::from_rotation_arc(Vec3::NEG_Z, (b - a).normalize_or(d));
                let color = if w.refused && i * 2 >= WIRE_PIECES { WIRE_GREY } else { wire_color(w.node) };
                scene.beams.push((Mat4::from_scale_rotation_translation(Vec3::new(1.0, 1.0, a.distance(b) * 0.5 + 0.004), rot, (a + b) * 0.5), color.extend(if w.faint { 0.25 } else { 1.0 })));
            }
        }
        if visible {
            for (from, to, node) in files.bolts() {
                let Some(d) = (to - from).try_normalize() else { continue };
                let rot = Quat::from_rotation_arc(Vec3::NEG_Z, d);
                // Not white: windows often are.
                let bright = wire_color(node) * 1.3;
                // Thicker than a laser.
                for side in [Vec3::ZERO, Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y] {
                    let middle = (from + to) * 0.5 + rot * side * 0.003;
                    scene.beams.push((Mat4::from_scale_rotation_translation(Vec3::new(1.0, 1.0, from.distance(to) * 0.5), rot, middle), bright.extend(1.0)));
                }
                // Where only pointers are shown, it takes the place of a wire.
                if let Some(p) = pointers.iter_mut().find(|p| p.wire.is_none()) {
                    p.wire = Some((from, d, from.distance(to), bright));
                }
            }
        }
        // ---- the agents' lasers: from each orb to what its agent works on, if that is in view
        if let Some(all) = orbs.as_ref() {
            let page = files_page.filter(|k| retained.panels.contains_key(k));
            let seen = |on: &Touched| {
                let on_page = match (on, page) {
                    (Touched::File(p), Some(k)) => files.on_page_as(p).iter().find_map(|id| {
                        let (_, o) = retained.object(id).filter(|(m, o)| (*m, o.panel) == k)?;
                        mpanels.outline(&k, o.rect)
                    }),
                    _ => None,
                };
                on_page.or_else(|| files.in_room(on))
            };
            let in_view = visible && anchor.is_some();
            for o in all.iter() {
                let Some(a) = team.get_mut(o.backend) else { continue };
                let (new, at_work) = (std::mem::take(&mut a.touches), a.at_tool && a.busy);
                let Some(b) = agent_lasers.frame(o.backend, now, new, at_work, |on| seen(on).filter(|_| in_view)) else { continue };
                let way = b.on.middle - o.center;
                let mut line = |from: Vec3, to: Vec3| {
                    let Some(d) = (to - from).try_normalize() else { return };
                    let rot = Quat::from_rotation_arc(Vec3::NEG_Z, d);
                    scene.beams.push((Mat4::from_scale_rotation_translation(Vec3::new(1.0, 1.0, from.distance(to) * 0.5 + 0.001), rot, (from + to) * 0.5), LASER_AGENT.extend(1.0)));
                };
                let (from, to) = (o.center + way * b.part[0], o.center + way * b.part[1]);
                b.path(o.center).windows(2).for_each(|p| line(p[0], p[1]));
                if b.landed() {
                    b.on.sides().for_each(|(from, to)| line(from, to));
                }
                // Where only pointers are shown, it takes the place of a wire. There is one.
                if let (true, Some(d)) = (pointers.iter().all(|p| p.wire.is_none()), (to - from).try_normalize()) {
                    pointers[0].wire = Some((from, d, from.distance(to), LASER_AGENT));
                }
            }
        }
        // ---- context (GetContext): what each laser and the gaze point at
        let window_target = |px: (f64, f64)| match context::window_at(&layout_json, px) {
            Some((id, title, popup)) => PointTarget::Window { id, title, x: px.0, y: px.1, popup },
            None => PointTarget::Dashboard { x: px.0, y: px.1 },
        };
        let panel_target = |k: Key, xy: (f32, f32)| PointTarget::Panel {
            module: k.0.0,
            module_name: module_names.get(&k.0.0).cloned().unwrap_or_default(),
            panel: k.1.0,
            x: xy.0,
            y: xy.1,
            widget: retained.object_at(k.0, k.1, xy.0, xy.1).map(|o| serde_json::json!({ "id": o.object.id, "kind": format!("{:?}", o.object.kind), "label": o.object.label })),
        };
        for h in 0..2 {
            let t = match (mhit[h], raw[h]) {
                (Some((k, xy, _, _)), _) => Some(panel_target(k, xy)),
                (None, Some((hit, _))) => Some(window_target(hit.px)),
                _ => None,
            };
            ctx.set_laser(h, t);
        }
        let gaze = head.and_then(|(hp, hr)| {
            let dir = hr * Vec3::NEG_Z;
            let w = placement::hit(shown_panels, hp, dir);
            let m = if visible { mpanels.hit(hp, dir) } else { None };
            match (w, m) {
                (Some(w), Some(m)) if m.1 < w.1 => Some(panel_target(m.0, m.2)),
                (Some(w), _) => Some(window_target(w.2)),
                (None, Some(m)) => Some(panel_target(m.0, m.2)),
                _ => None,
            }
        });
        ctx.set_gaze(gaze);

        // Route the corner grip and detached sliders before desktop and module pointer input.
        if !(visible && focused && windows_shown) {
            resizer.cancel();
            buttons.cancel();
            window_controls.release();
        }
        if let Some(h) = window_controls.dragging_hand() {
            window_controls.update_drag(rays[h]);
            (raw[h], mhit[h], orb_hit[h], bhit[h]) = (None, None, None, None);
        }
        if let Some(h) = resizer.dragging_hand() {
            resizer.laser(rays[h].and_then(|(origin, dir)| resizer.laser_in_frame(origin, dir)));
        }
        // The thumbstick's drags: cancelled, or to begin (again, from the other node).
        if let Some(h) = solo_drag.filter(|h| !files.solo_runs(*h)) {
            solo_drag = None;
            if let (true, Some(tx)) = (pressed_by == Some(h), &pointer_tx) {
                if !std::mem::take(&mut unpressed) {
                    let _ = tx.send(InputCmd::Cancel);
                    let _ = tx.send(InputCmd::Button(1, false));
                }
                files.released(now, false, None);
                hold.cancel(now, "file drag taken back");
                (pressed_by, caught, last_motion) = (None, false, None);
            }
        }
        // A file came from the laser into the hand: its drag, wherever it is, ends without a drop.
        // An app's is over our own window by then, which takes it.
        if let Some(h) = files.take_recall().filter(|h| pressed_by == Some(*h)) {
            if let (Some(tx), false) = (&pointer_tx, unpressed) {
                let _ = tx.send(InputCmd::Cancel);
                let _ = tx.send(InputCmd::Button(1, false));
            }
            hold.cancel(now, "file taken into the hand");
            log::info!("[pointer] left UP by {}, without a drop", HANDS[h]);
            (pressed_by, caught, last_motion, unpressed) = (None, false, None, false);
            peek = Peek::default();
        }
        // What a drag from an object carries is there now: it is a held left button from here on.
        if files.take_grab() && pressed_by.is_some() {
            if let Some(tx) = &pointer_tx {
                let _ = tx.send(InputCmd::Grab);
            }
            (caught, last_motion, unpressed) = (true, None, false);
        }
        if let Some(h) = files.solo_due(now)
            && visible
            && focused
            && pressed_by.is_none()
            && right_down_by.is_none()
            && !voice.as_ref().is_some_and(|v| v.active())
            && files.start_solo()
        {
            unpressed = true;
            hold.cancel(now, "drag from a file object");
            (pressed_by, active_hand, caught, last_motion, solo_drag) = (Some(h), h, true, None, Some(h));
            peek = Peek::default();
        }
        // A file from the hand has come to a window: from there on it is a desktop drag.
        if let Some(h) = files.sent_due()
            && visible
            && focused
            && pressed_by.is_none()
            && right_down_by.is_none()
            && !voice.as_ref().is_some_and(|v| v.active())
            && files.start_sent(h)
        {
            unpressed = true;
            hold.cancel(now, "drag of a held file");
            (pressed_by, active_hand, caught, last_motion) = (Some(h), h, true, None);
            peek = Peek::default();
        }
        // A shot into a window looks which folder is there, with a drag of its own.
        if let Some(h) = files.shot_due()
            && visible
            && focused
            && pressed_by.is_none()
            && right_down_by.is_none()
            && !voice.as_ref().is_some_and(|v| v.active())
            && files.start_shot(h)
        {
            unpressed = true;
            hold.cancel(now, "drag of the sort gun");
            (pressed_by, active_hand, caught, last_motion) = (Some(h), h, true, None);
            peek = Peek::default();
        }
        for ev in &input_events {
            let InputEvent::Select { hand, pressed } = *ev else { continue };
            let on = mhit[hand].filter(|m| Some(m.0) == files_page && !files.carries(hand));
            page_holds[hand].button(now, pressed, on.map(|(_, xy, p, rot)| (Hit { px: (xy.0.into(), xy.1.into()), world: p }, rot)));
        }
        for ev in std::mem::take(&mut input_events) {
            let (hand, src, pressed) = match ev {
                InputEvent::Select { hand, pressed } => (hand, Some(Source::Trigger), pressed),
                InputEvent::Grip { hand, pressed } => (hand, Some(Source::Grip), pressed),
                InputEvent::WindowGrip { hand } => (hand, None, true),
                _ => {
                    input_events.push(ev);
                    continue;
                }
            };
            // The trigger holds a file in the hand, like a grip.
            if files.by_trigger(hand) {
                match (src, pressed) {
                    (Some(Source::Trigger), false) => {
                        swallow_select[hand] = false;
                        if !files.sent_to_desktop(hand) {
                            files.release_behind_shoulder(hand, head);
                            files.trigger_up(hand);
                            continue;
                        }
                    }
                    (Some(Source::Grip), false) => {}
                    _ => continue,
                }
            } else if files.sent(hand) && src == Some(Source::Trigger) && pressed {
                // The grip holds it: the trigger neither clicks nor drops.
                swallow_select[hand] = true;
                continue;
            }
            if src == Some(Source::Trigger) && !pressed {
                files.release_bar(hand);
            }
            // File objects: grip takes the whole object; the trigger drags from its node
            // or a file from a folder, and presses in its menu.
            if src == Some(Source::Trigger) && !pressed {
                files.drop_handle(hand);
            }
            if src != Some(Source::Trigger) {
                let free = visible && focused && pressed_by != Some(hand) && right_down_by != Some(hand) && grip_panel[hand].is_none() && !win_grab.holding(hand) && resizer.dragging_hand() != Some(hand);
                if files.owns_grip(hand) {
                    if src.is_some() && !pressed {
                        files.release_behind_shoulder(hand, head);
                        files.grip_up(hand);
                    }
                    continue;
                }
                if files.solo(hand) {
                    continue;
                }
                if src.is_some() && pressed && free && files.grip_down(hand, frames.hands[hand]) {
                    (raw[hand], mhit[hand], orb_hit[hand], bhit[hand], control_hit[hand]) = (None, None, None, None, None);
                    continue;
                }
            } else if pressed && !voice.as_ref().is_some_and(|v| v.active()) && files.press(hand) {
                // On its menu.
                swallow_select[hand] = true;
                continue;
            } else if pressed && pressed_by.is_none() && right_down_by.is_none() && !voice.as_ref().is_some_and(|v| v.active()) && files.start_drag(hand, now) {
                // Soon it is a held left button like any other: see `take_grab`.
                unpressed = true;
                hold.cancel(now, "drag from a file object");
                (pressed_by, active_hand, caught, last_motion) = (Some(hand), hand, true, None);
                peek = Peek::default();
                continue;
            }
            if src == Some(Source::Trigger) && win_grab.bar_held(hand).is_some() {
                if !pressed {
                    window_grab_actions(win_grab.release_button(hand, Source::Trigger), cmd_tx.as_ref(), &mut haptics, &mut stage, now);
                }
                continue;
            }
            if window_controls.dragging_hand() == Some(hand) {
                if src == Some(Source::Trigger) && !pressed {
                    window_controls.release();
                }
                continue;
            }
            if resizer.consumes(hand) {
                if let Some(src) = src {
                    if let Some(resize::Action::Apply { window, w, h }) = resizer.button(now, hand, src, pressed) {
                        send_resize(cmd_tx.as_ref(), &window, w, h);
                        // The slot goes to the new size at once; the requested-size border is not needed.
                        if stage.note_command(now, "ResizeWindow", &serde_json::json!([window, w, h]).to_string()) {
                            resizer.settle();
                        }
                        haptics.pulse(hand, Haptic::Click);
                    }
                }
                continue;
            }
            // A trigger press on a window button is the button's: it sends its command, the window
            // behind gets no click and no resize starts.
            match buttons.route(&ev, bhit[hand].as_ref(), shown_panels) {
                buttons::Routed::Pass => {}
                buttons::Routed::Swallow => continue,
                buttons::Routed::Run { hand, cmds } => {
                    for c in cmds {
                        send_bridge(cmd_tx.as_ref(), &mut stage, now, c.method, &c.args_json);
                    }
                    haptics.pulse(hand, Haptic::Click);
                    continue;
                }
            }
            let can_start = pressed
                && grip_panel[hand].is_none()
                && !win_grab.holding(hand)
                && pressed_by != Some(hand)
                && mod_pressed[hand].is_none()
                && !resizer.is_dragging()
                && window_controls.dragging_hand().is_none()
                && !orbs.as_ref().is_some_and(|o| o.held(hand).is_some());
            let started = match (src, control_hit[hand]) {
                (Some(src), Some(WindowControl::Resize(target))) if can_start => {
                    resizer.start(now, hand, src, &shown_panels[target.index], &target)
                }
                (Some(Source::Trigger), Some(WindowControl::Scale { index, frame, x })) if can_start => {
                    window_controls.start(hand, &shown_panels[index], frame, x)
                }
                (Some(Source::Trigger), Some(WindowControl::Move { index, local, world })) if can_start => {
                    rays[hand].is_some_and(|(origin, _)| win_grab.begin_bar(hand, &shown_panels[index], local, world, origin))
                }
                _ => false,
            };
            if started {
                haptics.pulse(hand, Haptic::Click);
            } else {
                input_events.push(ev);
            }
        }
        if let Some(h) = resizer.dragging_hand() {
            let frame_laser = rays[h].and_then(|(o, d)| resizer.laser_in_frame(o, d));
            resizer.laser(frame_laser);
            (raw[h], mhit[h], orb_hit[h], bhit[h]) = (None, None, None, None);
        }

        // ---- grip: capture the keyboard's dragging hand until the grip is released.
        let is_keyboard = |k: Key| Some(k) == keyboard_panel;
        let was_dragging = grip_panel.map(|k| k.is_some_and(is_keyboard));
        for (hand, dragging) in was_dragging.into_iter().enumerate() {
            if dragging && (!visible || !focused) {
                input_events.push(InputEvent::Grip { hand, pressed: false });
            }
        }
        for ev in &input_events {
            match *ev {
                InputEvent::Grip { hand, pressed: true } if !was_dragging[hand] && orb_hit[hand].is_some() && orbs.as_ref().is_some_and(|o| !o.grabbing()) => {
                    if let (Some(a), Some(o)) = (hands[hand].aim, orb_hit[hand].and_then(|(b, _)| orbs.as_mut()?.get_mut(b))) {
                        o.begin_grab(hand, GrabButton::Grip, (to_vec3(a.position), to_quat(a.orientation)));
                        haptics.pulse(hand, Haptic::Click);
                        log::info!("[orb] grabbed by {}", HANDS[hand]);
                    }
                }
                // Grip on a module panel: the module decides what it means (the keyboard moves).
                InputEvent::Grip { hand, pressed: true } if visible && grip_panel[hand].is_none() => {
                    if let Some((k, xy, _, _)) = mhit[hand] {
                        if is_keyboard(k) && (anchor.is_none() || was_dragging.contains(&true) || grip_panel.contains(&Some(k))) {
                            continue;
                        }
                        let h = if hand == 0 { Hand::Left } else { Hand::Right };
                        modules.push_event(k.0, Event::Pointer { panel: k.1, hand: h, x: xy.0, y: xy.1, kind: PointerKind::Down(PButton::Grip) });
                        grip_panel[hand] = Some(k);
                    }
                }
                // A firmer squeeze on a desktop window: detach / move / dock gestures.
                InputEvent::WindowGrip { hand } if visible && grip_panel[hand].is_none() && mhit[hand].is_none() => {
                    if let (Some((hit, i)), Some((origin, _)), false) = (raw[hand], rays[hand], win_grab.holding(hand)) {
                        let (_, acts) = win_grab.begin(hand, &win_panels[i], hit.px, hit.world, origin);
                        window_grab_actions(acts, cmd_tx.as_ref(), &mut haptics, &mut stage, now);
                    }
                }
                InputEvent::Grip { hand, pressed: false } => {
                    if let Some(o) = orbs.as_mut() {
                        o.release_grab(hand, GrabButton::Grip);
                    }
                    window_grab_actions(win_grab.release_button(hand, Source::Grip), cmd_tx.as_ref(), &mut haptics, &mut stage, now);
                    if let Some(k) = grip_panel[hand].take() {
                        let h = if hand == 0 { Hand::Left } else { Hand::Right };
                        let (x, y) = mhit[hand].filter(|m| m.0 == k).map(|m| m.1).unwrap_or((-1.0, -1.0));
                        modules.push_event(k.0, Event::Pointer { panel: k.1, hand: h, x, y, kind: PointerKind::Up(PButton::Grip) });
                    }
                }
                _ => {}
            }
        }
        let dragging_keyboard: [bool; 2] = [0, 1].map(|h| was_dragging[h] || grip_panel[h].is_some_and(is_keyboard));
        let keyboard_input_blocked: [bool; 2] = [0, 1].map(|h| {
            dragging_keyboard[h] || (dragging_keyboard.contains(&true) && mhit[h].is_some_and(|m| is_keyboard(m.0)))
        });
        for h in 0..2 {
            if keyboard_input_blocked[h] {
                mhit[h] = None;
                raw[h] = None;
                orb_hit[h] = None;
            }
        }
        for ev in &input_events {
            let InputEvent::AButton { hand, pressed: true } = *ev else { continue };
            if keyboard_input_blocked[hand] {
                continue;
            }
            if voice.as_ref().is_some_and(|v| v.active()) {
                log::info!("[voice] A while recording: cancel");
                if let Some(v) = voice.as_mut() {
                    v.cancel();
                }
                swallow_select[hand] = true;
            } else if files.solo(hand) {
                // Its click drops, like the trigger's.
            } else if files.holding(hand) {
                files.press_held(hand);
                swallow_select[hand] = true;
            } else if let Some((b, _)) = orb_hit[hand] {
                log::info!("[agent] A on the orb of {}: stop", b.label());
                team.stop(b);
                haptics.pulse(hand, Haptic::Click);
                swallow_select[hand] = true;
            }
        }
        // A also fires Select. Handle A first so it can stop the agent without starting a drag.
        input_events.retain_mut(|e| {
            let InputEvent::Select { hand, pressed } = *e else { return true };
            if !pressed {
                if let Some(o) = orbs.as_mut() {
                    o.release_grab(hand, GrabButton::Trigger);
                }
                return !std::mem::take(&mut swallow_select[hand]);
            }
            if swallow_select[hand] || keyboard_input_blocked[hand] {
                return false;
            }
            // A drag that no button is held for: the press is what lets go.
            if files.solo(hand) {
                swallow_select[hand] = true;
                *e = InputEvent::Select { hand, pressed: false };
                return files.solo_runs(hand) && pressed_by == Some(hand);
            }
            // The trigger does the same as A for a held file object.
            if files.holding(hand) {
                files.press_held(hand);
                swallow_select[hand] = true;
                return false;
            }
            let Some((b, _)) = orb_hit[hand] else { return true };
            if let (Some(a), Some(all)) = (hands[hand].aim, orbs.as_mut()) {
                if let (false, Some(o)) = (all.grabbing(), all.get_mut(b)) {
                    o.begin_grab(hand, GrabButton::Trigger, (to_vec3(a.position), to_quat(a.orientation)));
                    haptics.pulse(hand, Haptic::Click);
                    log::info!("[orb] grabbed by {}", HANDS[hand]);
                }
            }
            swallow_select[hand] = true;
            false
        });
        // Only now, as the events of a hand that shoots are swallowed.
        if let Some(hand) = pressed_by.filter(|_| files.shot_lands(!caught)) {
            input_events.push(InputEvent::Select { hand, pressed: false });
        }
        if let Some(hand) = files.take_fall().filter(|h| pressed_by == Some(*h)) {
            input_events.push(InputEvent::Select { hand, pressed: false });
        }
        // Hover haptics: a new Halcyon control (dock object) or the orb under a laser.
        for h in 0..2 {
            let obj = mhit[h].filter(|m| !files.carries(h) && (Some(m.0) != files_page || files.has_page(h))).and_then(|(k, xy, _, _)| retained.object_at(k.0, k.1, xy.0, xy.1).map(|o| (k, o.object.id.clone())));
            // The dashboard pulses for its window-mode / window-scale controls itself.
            let own_haptic = obj.as_ref().is_some_and(|(_, id)| id.starts_with("window-mode-") || id == "window-scale");
            if obj.is_some() && obj != last_hover_obj[h] && !own_haptic {
                let on_files = obj.as_ref().is_some_and(|o| Some(o.0) == files_page);
                haptics.pulse(h, if on_files { Haptic::FileHover } else { Haptic::Hover });
            }
            last_hover_obj[h] = obj;
            if !win_grab.holding(h) {
                let on_bar = match control_hit[h] {
                    Some(WindowControl::Move { index, .. }) => Some(shown_panels[index].window.as_str()),
                    _ => None,
                };
                if on_bar != last_bar_hover[h].as_deref() {
                    if on_bar.is_some() {
                        haptics.pulse(h, Haptic::Hover);
                    }
                    last_bar_hover[h] = on_bar.map(str::to_owned);
                }
            }
            let on_orb = orb_hit[h].is_some();
            if on_orb && !last_orb_hit[h] {
                haptics.pulse(h, Haptic::Hover);
            }
            last_orb_hit[h] = on_orb;
        }

        // ---- desktop pointer (one owner; holds; PLAN 4)
        let hits = raw.map(|hit| hit.map(|r| r.0.px));
        let owner = pressed_by.or(right_down_by).unwrap_or(if hits[active_hand].is_some() || hold.active() { active_hand } else { 1 - active_hand });
        if dragging_keyboard[owner] && hold.active() {
            hold.cancel(now, "keyboard grabbed");
        }
        if euro_owner != Some(owner) || raw[owner].is_none() {
            euro.reset();
        }
        euro_owner = raw[owner].map(|_| owner);
        if let Some((hit, i)) = raw[owner] {
            owner_rot = win_panels[i].tangent_at_px(hit.px);
        }
        let live: Option<Hit> = if !args.smooth {
            raw[owner].map(|r| r.0)
        } else {
            raw[owner].map(|(hit, i)| {
                let f = euro.filter(now, [hit.px.0, hit.px.1]);
                let px = (f[0], f[1]);
                Hit { px, world: win_panels[i].px_to_world(px) }
            })
        };
        let send = |c: InputCmd| {
            if let Some(tx) = &pointer_tx {
                let _ = tx.send(c);
            }
        };
        let was_holding = hold.active();
        hold.update(now, rays[owner], live);
        // A held button off the windows: its drag, if it is one, goes on over Halcyon's own window.
        if let Some(h) = pressed_by.filter(|_| visible && files.enabled()) {
            // Into the hand with it: it goes over Halcyon's own window and stays there.
            let catch = files.wants_catch(h);
            if catch {
                if !caught {
                    send(InputCmd::Catch);
                }
                files.catching(!caught);
                (caught, last_motion, peek.since) = (true, None, None);
            }
            // In a window: soon after it starts to move, look whether it is a drag of files, which
            // the window's picture doesn't show.
            if let Some(at) = live.filter(|_| !catch && h == owner && raw[h].is_some()) {
                if peek.since.is_none() && !caught && !hold.active() && peek.due(now, at.px) && files.peek(h, at.world) {
                    send(InputCmd::Catch);
                    (caught, last_motion, peek.since) = (true, None, Some(now));
                } else if let Some(found) = peek.since.and_then(|t| files.peeked(now - t)) {
                    peek.since = None;
                    if found {
                        peek.tries = 0;
                    }
                }
                files.carry(h, Some(at.world));
            }
            if !catch && raw[h].is_none() && (!caught || peek.since.is_some()) && !hold.active() {
                if !caught {
                    send(InputCmd::Catch);
                }
                (caught, last_motion, peek.since) = (true, None, None);
                let from = last_sent.map(|l| l.world).or(rays[h].map(|r| r.0 + r.1)).unwrap_or_default();
                files.left_windows(h, from);
            } else if let (true, Some(at)) = (caught && !catch && peek.since.is_none(), live.filter(|_| h == owner)) {
                send(InputCmd::Motion(at.px.0, at.px.1));
                (caught, last_motion, last_sent) = (false, Some(at.px), Some(at));
            }
        }
        let pid = |k: Key| k.1;
        let hand_of = |h: usize| if h == 0 { Hand::Left } else { Hand::Right };
        if visible {
            for ev in &input_events {
                let InputEvent::Select { hand, pressed } = *ev else { continue };
                if pressed {
                    if let Some((k, xy, _, _)) = mhit[hand] {
                        if k.0 == NOTICE_MODULE {
                            // A notice with buttons (the speech model download).
                            if pressed_by.is_none() {
                                let notice = if k.1 == PROGRESS_PANEL { &mut download_progress } else { &mut notices };
                                notice.press(xy.0, xy.1);
                                host_pressed[hand] = Some(k);
                                haptics.pulse(hand, Haptic::Click);
                            }
                            continue;
                        }
                        if pressed_by.is_none() {
                            modules.push_event(k.0, Event::Pointer { panel: pid(k), hand: hand_of(hand), x: xy.0, y: xy.1, kind: PointerKind::Down(PButton::Primary) });
                            mod_pressed[hand] = Some(k);
                            if retained.object_at(k.0, k.1, xy.0, xy.1).is_some() {
                                haptics.pulse(hand, Haptic::Click);
                            }
                            ctx.interaction(now, "click", serde_json::json!({ "hand": HANDS[hand], "button": "left", "target": panel_target(k, xy) }));
                        }
                        continue;
                    }
                    if pressed_by.is_some() || right_down_by.is_some() {
                        continue;
                    }
                    let hand_live = if hand == owner { live } else { raw[hand].map(|r| r.0) };
                    if hand_live.is_none() && !(hold.active() && hand == owner) {
                        continue;
                    }
                    let Some(at) = hold.press(now, hand_live) else { continue };
                    active_hand = hand;
                    // PLAN 4: a click on a window that is not focused focuses it first.
                    let target_win = placement::panel_at_px(shown_panels, at.px).map(|i| win_panels[i].popup_of.clone().unwrap_or_else(|| win_panels[i].window.clone()));
                    if let Some(id) = target_win.filter(|id| id.starts_with("win:") && layout_json["focused_id"].as_str() != Some(id.as_str())) {
                        send(InputCmd::Focus(id));
                    }
                    if last_motion != Some(at.px) {
                        send(InputCmd::Motion(at.px.0, at.px.1));
                        last_motion = Some(at.px);
                    }
                    last_sent = Some(at);
                    send(InputCmd::Button(1, true));
                    pressed_by = Some(hand);
                    peek = Peek { from: at.px, moved: None, tries: PEEKS.len(), since: None };
                    log::info!("[pointer] left DOWN at ({:.0}, {:.0}) by {}", at.px.0, at.px.1, HANDS[hand]);
                    ctx.interaction(now, "click", serde_json::json!({ "hand": HANDS[hand], "button": "left", "target": window_target(at.px) }));
                } else if let Some(k) = host_pressed[hand].take() {
                    let notice = if k.1 == PROGRESS_PANEL { &mut download_progress } else { &mut notices };
                    notice.release(mhit[hand].filter(|m| m.0 == k).map(|m| m.1));
                } else if let Some(k) = mod_pressed[hand].take() {
                    let xy = mhit[hand].filter(|m| m.0 == k).map(|m| m.1).unwrap_or((-1.0, -1.0));
                    modules.push_event(k.0, Event::Pointer { panel: pid(k), hand: hand_of(hand), x: xy.0, y: xy.1, kind: PointerKind::Up(PButton::Primary) });
                } else if pressed_by == Some(hand) {
                    if let (Some(_), Some(at)) = (peek.since.take(), live) {
                        // Let go during the look: it is a release in the window all the same.
                        send(InputCmd::Motion(at.px.0, at.px.1));
                        (caught, last_sent) = (false, Some(at));
                    }
                    if !std::mem::take(&mut unpressed) {
                        if caught {
                            // The window behind may still be the one under the pointer.
                            send(InputCmd::Cancel);
                        }
                        send(InputCmd::Button(1, false));
                    }
                    pressed_by = None;
                    files.released(now, !caught, frames.hands[hand]);
                    if std::mem::take(&mut caught) {
                        // No pointer in a window that the hold could keep still.
                        hold.cancel(now, "released off the windows");
                        last_motion = None;
                    } else {
                        hold.release(now, last_sent);
                    }
                    log::info!("[pointer] left UP by {}", HANDS[hand]);
                }
            }
            let sent = hold.update(now, rays[owner], live);
            if was_holding && !hold.active() {
                if let Some(p) = sent {
                    log::info!("[hold] following the aim again at ({:.0}, {:.0})", p.px.0, p.px.1);
                }
            }
            if let Some(pos) = sent.filter(|_| !caught) {
                if pressed_by.is_none() && hits[owner].is_some() {
                    active_hand = owner;
                }
                if last_motion.is_none_or(|l| (l.0 - pos.px.0).abs() > 0.25 || (l.1 - pos.px.1).abs() > 0.25) {
                    send(InputCmd::Motion(pos.px.0, pos.px.1));
                    last_motion = Some(pos.px);
                }
                last_sent = Some(pos);
            }
            for h in 0..2 {
                let Some((k, xy, _, _)) = mhit[h] else { continue };
                if win_grab.holding(h) || swing.is_some_and(|s| s.hand == h) {
                    continue;
                }
                let y = hands[h].stick.1;
                if y.abs() > 0.15 {
                    // Logical px per frame, like a smooth touchpad scroll (stick forward = up).
                    let dy = -y * 900.0 * dt as f32;
                    modules.push_event(k.0, Event::Pointer { panel: pid(k), hand: hand_of(h), x: xy.0, y: xy.1, kind: PointerKind::Scroll { dx: 0.0, dy } });
                }
            }
            if swing.is_some_and(|s| s.hand == owner) {
                scroll_acc = 0.0;
            } else if hits[owner].is_some() && !win_grab.holding(owner) {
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

        // ---- notice panel hover (its buttons)
        for (panel, notice) in [(NOTICE_PANEL, &mut notices), (PROGRESS_PANEL, &mut download_progress)] {
            match (0..2).find_map(|h| mhit[h].filter(|m| m.0 == (NOTICE_MODULE, panel)).map(|m| m.1)) {
                Some(xy) => notice.pointer_move(xy.0, xy.1),
                None => notice.pointer_leave(),
            }
        }
        // ---- module panel hover (Enter / Move / Leave)
        for h in 0..2 {
            // What carries a file only shows where that goes, and two lasers do not fight over the
            // file manager.
            let cur = mhit[h].filter(|m| !files.carries(h) && (Some(m.0) != files_page || files.has_page(h))).map(|m| (m.0, m.1));
            let prev = mod_hover[h];
            match (prev, cur) {
                (Some((pk, _)), Some((ck, xy))) if pk == ck => {
                    if prev.is_some_and(|(_, p)| (p.0 - xy.0).abs() > 0.5 || (p.1 - xy.1).abs() > 0.5) {
                        modules.push_event(ck.0, Event::Pointer { panel: pid(ck), hand: hand_of(h), x: xy.0, y: xy.1, kind: PointerKind::Move });
                        mod_hover[h] = cur;
                    }
                }
                _ => {
                    if let Some((pk, p)) = prev {
                        modules.push_event(pk.0, Event::Pointer { panel: pid(pk), hand: hand_of(h), x: p.0, y: p.1, kind: PointerKind::Leave });
                    }
                    if let Some((ck, xy)) = cur {
                        modules.push_event(ck.0, Event::Pointer { panel: pid(ck), hand: hand_of(h), x: xy.0, y: xy.1, kind: PointerKind::Enter });
                    }
                    mod_hover[h] = cur;
                }
            }
        }

        for h in 0..2 {
            let Some((origin, dir)) = rays[h].filter(|_| !files.carries(h)) else { continue };
            if resizer.dragging_hand() == Some(h) || window_controls.dragging_hand() == Some(h) {
                continue;
            }
            if let Some(button) = bhit[h] {
                buttons.hover(&shown_panels[button.index].key, h, button.kind);
                continue;
            }
            if mhit[h].is_some() || orb_hit[h].is_some() || control_hit[h].is_some() {
                continue;
            }
            if let Some((i, _)) = buttons::zone_panel(shown_panels, |k| buttons.level(k) > 0.0, origin, dir) {
                if raw[h].is_none_or(|(_, ri)| ri == i) {
                    buttons.want(&shown_panels[i].key);
                    halcyon_hit[h] = true;
                }
            }
        }
        borders.update(dt as f32);
        buttons.update(dt as f32, resizer.is_dragging() || win_grab.holding(0) || win_grab.holding(1));

        // ---- game input blocking: engaged = overlay over a game and a hand on Halcyon (laser on a
        // surface, window control, orb) or holding something that began there (press, drag, grip,
        // window carry, resize, keyboard, orb, dictation).
        {
            let overlay = visible && over_game && focused;
            let holding = pressed_by.is_some()
                || right_down_by.is_some()
                || resizer.is_dragging()
                || window_controls.dragging_hand().is_some()
                || win_grab.holding(0)
                || win_grab.holding(1)
                || files.holding(0)
                || files.holding(1)
                || grip_panel.iter().any(|g| g.is_some())
                || orbs.as_ref().is_some_and(Orbs::grabbing)
                || dragging_keyboard.contains(&true)
                || voice.as_ref().is_some_and(|v| v.active());
            let engaged = overlay && (holding || halcyon_hit.contains(&true));
            let want = block_machine.update(crate::input::block::Frame { now, enabled: settings.effective().block_game_input && (block_worker.is_some() || steamvr), engaged, down: btn_down });
            if let Some(w) = block_worker.as_mut() {
                w.set(want);
            } else if let Some(r) = rt.as_mut() {
                r.set_input_block(want);
            }
        }

        // ---- rings: the owner's shows the hold (amber); module panels get a white ring
        if visible {
            if windows_shown {
                for h in 0..2 {
                    let ring = if h == owner { hold.ring(live.map(|l| l.world)).map(|(p, a)| (p, a, owner_rot)) } else { raw[h].map(|(hit, i)| (hit.world, false, win_panels[i].tangent_at_px(hit.px))) };
                    if let Some((p, amber, rot)) = ring {
                        let col = if h == 1 && rec_hand_red {
                            RING_RED
                        } else if amber {
                            RING_AMBER
                        } else {
                            Vec4::new(1.0, 1.0, 1.0, RING_RADIUS_MM)
                        };
                        let s = RING_RADIUS_MM / 1000.0;
                        pointers[h].ring = Some((p + rot * Vec3::Z * RING_LIFT, rot, col));
                        scene.rings.push((Mat4::from_scale_rotation_translation(Vec3::new(s, s, 1.0), rot, p + rot * Vec3::Z * RING_LIFT), col));
                    }
                }
            }
            for (h, m) in mhit.iter().enumerate() {
                let Some(m) = m else { continue };
                let s = RING_RADIUS_MM / 1000.0;
                let col = if h == 1 && rec_hand_red {
                    RING_RED
                } else if Some(m.0) == files_page && page_holds[h].active() {
                    RING_AMBER
                } else {
                    Vec4::new(1.0, 1.0, 1.0, RING_RADIUS_MM)
                };
                pointers[h].ring = Some((m.2 + m.3 * Vec3::Z * RING_LIFT, m.3, col));
                scene.rings.push((Mat4::from_scale_rotation_translation(Vec3::new(s, s, 1.0), m.3, m.2 + m.3 * Vec3::Z * RING_LIFT), col));
            }
        }

        // ---- B / Y gestures -> actions (PLAN 4)
        let capture_press = |hand: usize| -> (Target, Option<String>, String) {
            let hand_live = if hand == owner { live } else { raw[hand].map(|r| r.0) };
            let t = match (mhit[hand], hand_live) {
                (Some((k, xy, _, _)), _) => Target::Panel { module: k.0.0, panel: k.1.0, x: xy.0, y: xy.1 },
                (None, Some(at)) => Target::Window { x: at.px.0, y: at.px.1 },
                _ => Target::Nothing,
            };
            let (wid, label) = describe_target(t, link.as_ref(), &layout_json, shown_panels, &win_panels, &module_names, &|k, xy| {
                retained.object_at(k.0, k.1, xy.0, xy.1).map(|o| o.object.label.clone())
            });
            (t, wid, label)
        };
        let aimed_text = [0, 1].map(|h| if keyboard_input_blocked[h] { None } else { files.aimed_text(h) });
        let capture_dictation = |hand| match aimed_text[hand] {
            Some((object, editor)) => (Target::Sheet { object, editor }, None, "Text editor".to_string()),
            None => capture_press(hand),
        };
        // Dictation follows the laser through release. Focused menu inputs take precedence.
        if let Some(v) = voice.as_mut().filter(|v| v.dictating()) {
            v.text_box(files.input_box());
            let (t, wid, label) = capture_dictation(1);
            v.aim(t, wid, label);
        }
        let mut actions: Vec<(usize, Action)> = Vec::new();
        for (hand, a) in dev_actions.drain(..) {
            if matches!(a, Action::DictateStart | Action::AgentStart) {
                let (t, wid, label) = if a == Action::DictateStart { capture_dictation(hand) } else { capture_press(hand) };
                press_target[hand] = t;
                press_info[hand] = (wid, label, ctx.snapshot("halcyonctl voice"));
            }
            actions.push((hand, a));
        }
        for ev in &input_events {
            let InputEvent::Back { hand, pressed } = *ev else { continue };
            let mut out = Vec::new();
            if pressed {
                // Wait for a tap before dismissing an aimed editor so a hold can dictate into it.
                // A gripped object takes priority.
                let can_dictate = hand == 1 && (aimed_text[hand].is_some() || files.input_box().is_some()) && !files.holding(hand);
                if visible && focused && !can_dictate && !voice.as_ref().is_some_and(|v| v.active()) && files.dismiss(hand) {
                    dismiss_pressed[hand] = true;
                    gestures[hand].cancel(&mut out);
                    actions.extend(out.into_iter().map(|a| (hand, a)));
                    continue;
                }
                if keyboard_input_blocked[hand] {
                    continue;
                }
                let (t, wid, label) = if hand == 1 { capture_dictation(hand) } else { capture_press(hand) };
                press_target[hand] = t;
                let on_window = visible && pressed_by.is_none() && !matches!(press_target[hand], Target::Nothing);
                if hand == 1 {
                    // The voice gesture may follow: freeze what the user is looking/pointing at.
                    let id = ctx.snapshot("B press");
                    log::debug!("[context] snapshot {id} at the B press");
                    press_info[hand] = (wid, label, id);
                }
                gestures[hand].press(now_i, on_window, &mut out);
            } else if !std::mem::take(&mut dismiss_pressed[hand]) {
                gestures[hand].release(now_i, &mut out);
            }
            actions.extend(out.into_iter().map(|a| (hand, a)));
        }
        for (h, g) in gestures.iter_mut().enumerate() {
            let mut out = Vec::new();
            // The agent voice shortcut (double-tap and hold B) only works with the dashboard open.
            g.set_agent_enabled(visible);
            if !focused || dragging_keyboard[h] {
                g.cancel(&mut out);
            } else {
                g.update(now_i, &mut out);
            }
            actions.extend(out.into_iter().map(|a| (h, a)));
        }
        for (hand, a) in actions {
            // On an orb: who is talked to from now on. Anywhere else two taps are a right click.
            let on_orb = orb_hit[hand].map(|(b, _)| b);
            if let (Action::DoubleTap | Action::AgentStart, Some(b)) = (a, on_orb)
                && team.selected() != Some(b)
                && team.select(b)
            {
                log::info!("[agent] {} chosen", b.label());
                if let Err(e) = settings.set(&serde_json::json!({ "agent_backend": b.id() }).to_string()) {
                    log::warn!("[settings] {e:#}");
                }
            }
            let a = match a {
                Action::DoubleTap if on_orb.is_some() => {
                    haptics.pulse(hand, Haptic::Click);
                    continue;
                }
                Action::DoubleTap => Action::RightClick,
                a => a,
            };
            let target = press_target[hand];
            log::info!("[gesture] {} {a:?} at {target:?}", HANDS[hand]);
            ctx.interaction(now, "gesture", serde_json::json!({ "hand": HANDS[hand], "action": format!("{a:?}"), "target": format!("{target:?}") }));
            match a {
                // Two taps became a right click above.
                Action::DoubleTap => {}
                Action::RightDown | Action::RightUp | Action::RightClick => {
                    let down = a != Action::RightUp;
                    match target {
                        Target::Sheet { object, .. } if a == Action::RightClick && visible && focused => {
                            files.dismiss_with_back(hand, object);
                        }
                        Target::Window { x, y } if pointer_tx.is_some() => {
                            if down {
                                let win = placement::panel_at_px(shown_panels, (x, y)).map(|i| win_panels[i].popup_of.clone().unwrap_or_else(|| win_panels[i].window.clone()));
                                if let Some(id) = win.filter(|id| id.starts_with("win:") && layout_json["focused_id"].as_str() != Some(id.as_str())) {
                                    send(InputCmd::Focus(id));
                                }
                                let at = if a == Action::RightDown { hold.press(now, Some(Hit { px: (x, y), world: Vec3::ZERO })).map(|h| h.px).unwrap_or((x, y)) } else { (x, y) };
                                send(InputCmd::Motion(at.0, at.1));
                                last_motion = Some(at);
                                send(InputCmd::Button(3, true));
                                right_down_by = Some(hand);
                            }
                            if a != Action::RightDown {
                                send(InputCmd::Button(3, false));
                                right_down_by = None;
                                if a == Action::RightUp {
                                    hold.release(now, last_sent);
                                }
                            }
                        }
                        Target::Panel { module, panel, x, y } => {
                            let (m, p) = (halcyon_proto::ModuleId(module), halcyon_proto::PanelId(panel));
                            if down {
                                modules.push_event(m, Event::Pointer { panel: p, hand: hand_of(hand), x, y, kind: PointerKind::Down(PButton::Secondary) });
                            }
                            if a != Action::RightDown {
                                modules.push_event(m, Event::Pointer { panel: p, hand: hand_of(hand), x, y, kind: PointerKind::Up(PButton::Secondary) });
                            }
                        }
                        _ => {}
                    }
                }
                Action::DictateStart | Action::AgentStart => {
                    let mode = if a == Action::AgentStart { Mode::Agent } else { Mode::Dictate };
                    match voice.as_mut() {
                        Some(v) if mode == Mode::Agent && team.is_empty() => {
                            let _ = v;
                            log::warn!("[voice] no agent is on");
                        }
                        Some(v) if let Some(n) = v.no_room() => {
                            log::warn!("[voice] not started: {}", n.body);
                            notices.set_for(crate::input::voice::NOTICE_KEY, n, Instant::now() + NOTICE_SECS);
                            haptics.pulse(hand, Haptic::Hover);
                        }
                        Some(v) => {
                            model_flow.on_press(true, Instant::now());
                            let (wid, label, snap) = press_info[hand].clone();
                            talking_to = team.selected().filter(|_| mode == Mode::Agent);
                            let label = talking_to.map_or(label, |b| b.label().to_string());
                            let mut job = Job::new(mode, target, wid, snap, label);
                            job.agent = talking_to;
                            let px = if let Target::Window { x, y } = target { Some((x, y)) } else { None };
                            if talking_to.is_some() && on_orb.is_none() && !args.fake_agent {
                                job.page = page_at(&files, hand, px, &layout_json, talking_to == Some(Backend::Local));
                            }
                            // Only the local agent sees anything; the others get names, and a web page's address.
                            if talking_to == Some(Backend::Local) {
                                // The laser on its orb means the orb.
                                job.sight = if on_orb.is_some() { None } else { look_at(&files, hand, px, job.page.clone(), &mut sight_want) };
                                if let Some(a) = team.current() {
                                    a.prepare();
                                }
                            }
                            v.begin(job);
                            if mode == Mode::Dictate {
                                v.text_box(files.input_box());
                                let (t, wid, label) = capture_dictation(hand);
                                v.aim(t, wid, label);
                            }
                            haptics.pulse(hand, Haptic::Click);
                        }
                        None => {
                            log::warn!("[voice] no speech model loaded (--no-voice, or the model file is missing): nothing to record");
                            if args.voice {
                                model_flow.on_press(false, Instant::now());
                                if !model_flow.something_missing() {
                                    let model = args.voice_model.clone().unwrap_or_else(|| halcyon_voice::models::resolve_main_model(&halcyon_voice::models_dir(), model_flow.size()));
                                    notices.set_for(crate::input::voice::NO_MODEL_KEY, crate::input::voice::no_model_notice(&model), Instant::now() + NOTICE_SECS);
                                }
                                haptics.pulse(hand, Haptic::Hover);
                            }
                        }
                    }
                }
                Action::DictateStop | Action::AgentStop => {
                    if let Some(v) = voice.as_mut() {
                        v.end();
                    }
                }
                Action::GrabStart => match (playspace.as_mut(), hands[hand].aim) {
                    (Some(p), Some(aim)) => match p.begin_grab([aim.position.x, aim.position.y, aim.position.z]) {
                        Ok(()) => grab_hand = Some(hand),
                        Err(e) => log::error!("[playspace] grab failed: {e:#}"),
                    },
                    (None, _) if steamvr => log::warn!("[playspace] play-space move is not available on SteamVR"),
                    (None, _) => log::error!("[playspace] grab gesture but libmonado is unavailable"),
                    (_, None) => log::warn!("[playspace] grab gesture but {} has no aim pose", HANDS[hand]),
                },
                Action::GrabEnd => {
                    grab_hand = None;
                    if let Some(p) = playspace.as_mut() {
                        if let Some(t) = p.end_grab() {
                            log::info!("[playspace] release: final offset {t:?}");
                            p.save(t);
                        }
                    }
                }
            }
        }
        if let (Some(h), Some(p)) = (grab_hand, playspace.as_mut()) {
            if let Some(aim) = hands[h].aim {
                match p.update_grab([aim.position.x, aim.position.y, aim.position.z]) {
                    Ok(t) => {
                        if grab_log.elapsed() > Duration::from_millis(500) {
                            grab_log = Instant::now();
                            log::info!("[playspace] offset now {t:?}");
                        }
                    }
                    Err(e) => {
                        log::error!("[playspace] update failed, ending the grab: {e:#}");
                        grab_hand = None;
                        p.end_grab();
                    }
                }
            }
        }

        // ---- voice results -> typed / sent; the agent's stream -> orb pulses and bubbles
        let deliveries = voice.as_mut().map(|v| v.poll(now_i)).unwrap_or_default();
        for d in deliveries {
            let Delivery { job, text } = d;
            let note: String = match (job.mode, job.target) {
                (Mode::Agent, _) => match job.agent {
                    Some(b) => match {
                        if let Some(a) = team.get_mut(b) {
                            a.show(job.sight.clone());
                        }
                        let address = job.page.as_ref().and_then(|p| p.page()).and_then(|p| page::public_address(&p.address));
                        let mut context = ctx.compact_snapshot(job.snapshot).unwrap_or_default();
                        if let Some(address) = &address {
                            context.push_str(&format!("\nAddress of the web page pointed at: {address}"));
                        }
                        let asked = team.ask(b, &text, &context);
                        if let (Some(a), Some(address)) = (team.get_mut(b), &address) {
                            a.note_address(address);
                        }
                        asked
                    } {
                        Ok(()) => format!("Sent to {}", b.label()),
                        Err(Some(other)) => format!("{} waits until {} is done", b.label(), other.label()),
                        Err(None) => format!("{} was switched off", b.label()),
                    },
                    None => "No agent is on".into(),
                },
                (Mode::Dictate, Target::Window { .. }) => match (&job.window_id, &pointer_tx) {
                    (Some(id), Some(tx)) => {
                        if layout_json["focused_id"].as_str() != Some(id.as_str()) {
                            let _ = tx.send(InputCmd::Focus(id.clone()));
                        }
                        let _ = tx.send(InputCmd::Text(text.clone()));
                        format!("Typed into {}", job.label)
                    }
                    (None, _) => "Not typed: the laser was not on a window".into(),
                    (_, None) => "Not typed: no GNOME bridge in this mode".into(),
                },
                (Mode::Dictate, Target::Name(n)) => {
                    let note = if files.said(n, &text) { "In the text box" } else { "Not typed: the text box was closed" };
                    log::info!("[voice] for a menu input -> {note}");
                    if let Some(v) = voice.as_mut() {
                        v.note(note);
                    }
                    // What files are called is not recorded.
                    continue;
                }
                (Mode::Dictate, Target::Sheet { object, editor }) => {
                    let note = if files.said_to_sheet(object, editor, &text) { "Typed into the text editor" } else { "Not typed: the text editor was closed" };
                    log::info!("[voice] for a text editor -> {note}");
                    if let Some(v) = voice.as_mut() {
                        v.note(note);
                    }
                    continue;
                }
                // No module panel takes text.
                (Mode::Dictate, Target::Panel { .. }) => "Not typed: the laser was not on a window".into(),
                (Mode::Dictate, Target::Nothing) => "Not typed: the laser pointed at nothing".into(),
            };
            log::info!("[voice] {:?}: {text:?} -> {note}", job.mode);
            ctx.interaction(now, "voice", serde_json::json!({ "mode": format!("{:?}", job.mode), "text": text, "result": note }));
            if let Some(v) = voice.as_mut() {
                v.note(&note);
            }
        }
        if let Some(n) = voice.as_mut().and_then(|v| v.take_notice()) {
            notices.set_for(crate::input::voice::NOTICE_KEY, n, Instant::now() + NOTICE_SECS);
            haptics.pulse(1, Haptic::Hover);
        }
        if !team.is_empty() && !args.fake_agent && !args.fake_bridge && !args.headless {
            listening.begin();
        }
        // A download goes on while Halcyon is hidden.
        let pulled = local_pulls.poll();
        if pulled {
            local_models.again();
        }
        let list = if visible && !args.fake_agent && team.get(Backend::Local).is_some() { local_models.poll() } else { None };
        let offers = local_pulls.offers(list.as_deref().or(settings.local_models.as_deref()).unwrap_or_default());
        if list.is_some() && (settings.local_models != list || settings.ollama_down != local_models.down) || pulled || settings.local_models.is_some() && settings.local_offers != offers {
            settings.local_models = list.or(settings.local_models.take());
            settings.local_offers = offers;
            settings.ollama_down = local_models.down;
            modules.broadcast(Topic::Bridge, Event::BusSignal { name: crate::panels::settings::SIGNAL.into(), body: settings.to_json() });
        }
        team.poll(now_i, |_, a, p| {
            if let Some(n) = a.take_notice() {
                notices.set_for(crate::agent::NOTICE_KEY, n, Instant::now() + NOTICE_SECS);
            }
            if p.new_approval {
                haptics.pulse(1, Haptic::Attention);
            }
        });
        files.tend_agent(&mut team);
        if let Some(a) = team.get_mut(Backend::Local) {
            let mut made = Vec::new();
            for c in a.desk.calls.try_iter() {
                let done = if c.name == "keep" { files.agent_keeps().map(|p| p.display().to_string()) } else { files.agent_call(&c.name, &c.args, head) };
                if c.name == "make" && done.is_ok() {
                    made.push(files.newest());
                }
                let _ = c.reply.send(done);
            }
            a.touches.extend(made);
        }
        if let Some(j) = keymap_rx.try_iter().last() {
            name_keys.set_keymap(&j);
            last_keymap_json = j.clone();
            modules.broadcast(Topic::Bridge, Event::BusSignal { name: "Keymap".into(), body: j });
        }
        if let Some(j) = games.as_mut().and_then(|g| g.poll_json()) {
            modules.broadcast(Topic::Bridge, Event::BusSignal { name: "Games".into(), body: j });
        }
        if games.as_mut().is_some_and(|g| g.has_begun()) {
            log::info!("[games] a game has begun: models that aren't in use leave the graphics card");
            crate::vram::shared().make_way();
        }
        let drawer = files.drawer();
        if drawer != last_drawer {
            last_drawer = drawer;
            modules.broadcast(Topic::Bridge, Event::BusSignal { name: "Gizmos".into(), body: last_drawer.clone() });
        }
        for (name, body) in files.page_signals() {
            modules.broadcast(Topic::Bridge, Event::BusSignal { name: name.into(), body });
        }
        if let Some(j) = media.poll_json() {
            modules.broadcast(Topic::Bridge, Event::BusSignal { name: crate::media::SIGNAL.into(), body: j });
        }
        if let Some(j) = voice.as_mut().and_then(|v| v.widget_json()) {
            last_voice_json = j.clone();
            modules.broadcast(Topic::Bridge, Event::BusSignal { name: "Voice".into(), body: j });
        }
        if let Some(a) = team.get_mut(Backend::Local) {
            a.call(settings.local_model_used());
        }
        if team.rev() != last_agent_rev {
            last_agent_rev = team.rev();
            last_agent_json = team.to_json().to_string();
            modules.broadcast(Topic::Bridge, Event::BusSignal { name: "Agent".into(), body: last_agent_json.clone() });
        }
        if let Some(o) = orbs.as_ref()
            && (o.iter().count() != last_orb_sent.len() || o.iter().zip(&last_orb_sent).any(|(o, l)| o.backend != l.0 || o.offset.distance(l.1) > 0.0005))
        {
            last_orb_sent = o.iter().map(|o| (o.backend, o.offset)).collect();
            last_orb_json = o.poses_json();
            modules.broadcast(Topic::Bridge, Event::BusSignal { name: "OrbPose".into(), body: last_orb_json.clone() });
        }
        if let Some(held) = orbs.as_ref().map(Orbs::held_json).filter(|h| *h != last_held_json) {
            last_held_json = held;
            modules.broadcast(Topic::Bridge, Event::BusSignal { name: "OrbHeld".into(), body: last_held_json.clone() });
        }

        // ---- modules: events in, outputs into the retained tree
        let poses = Poses {
            head: head.map(|(p, r)| proto_pose(p, r)).unwrap_or_default(),
            hands: [0, 1].map(|h| hands[h].aim.map(|a| proto_pose(to_vec3(a.position), to_quat(a.orientation)))),
            anchor: anchor.map(|(p, r)| proto_pose(p, r)),
        };
        let audio_update = audio.tick();
        if !audio_profile_started && (audio_update.is_some() || now >= 2.0) {
            pages.activate_profile();
            audio_profile_started = true;
        }
        if let Some(j) = audio_update {
            modules.broadcast(Topic::Bridge, Event::BusSignal { name: crate::panels::audio::SIGNAL.into(), body: j });
        }
        // Extension state -> modules (BusSignal), the clock once a second.
        if let Some(l) = &link {
            let st = l.state();
            // An open text box has the keyboard, like a text field in a window; then the window again.
            let was = std::mem::replace(&mut name_box, files.text_box());
            let tell = |focused| Event::BusSignal {
                name: halcyon_proto::TextFocus::SIGNAL.into(),
                body: serde_json::json!({ "focused": focused, "window_id": "halcyon:name", "purpose": 0 }).to_string(),
            };
            if !args.keyboard_auto {
            } else if name_box.is_some() {
                if was.is_none() {
                    modules.broadcast(Topic::Bridge, tell(true));
                }
                text_focus_sent = None;
            } else if let Some(ev) = st.text_focus_update(&mut text_focus_sent).or_else(|| was.map(|_| tell(false))) {
                modules.broadcast(Topic::Bridge, ev);
            }
            let ig = st.items_gen.load(Ordering::SeqCst);
            if ig != items_sent {
                items_sent = ig;
                modules.broadcast(Topic::Bridge, Event::BusSignal { name: "ItemsChanged".into(), body: st.items_text() });
            }
            let lg = st.layout_gen.load(Ordering::SeqCst);
            if lg != layout_sent {
                layout_sent = lg;
                modules.broadcast(Topic::Bridge, Event::BusSignal { name: "LayoutChanged".into(), body: st.layout_text.lock().unwrap().clone() });
            }
        }
        let (unix_s, utc_offset_s) = wall_clock();
        if unix_s != last_clock {
            last_clock = unix_s;
            modules.broadcast(Topic::Clock, Event::Clock { unix_s, utc_offset_s });
        }
        if let Some(rx) = &cmd_rx {
            while let Ok(d) = rx.try_recv() {
                let result = match d.result {
                    Ok(v) => CommandResult::Ok(v),
                    Err(e) => {
                        log::warn!("[modules] {}: {} failed: {e}", modules.name(d.module), d.method);
                        CommandResult::Err(e)
                    }
                };
                modules.push_event(d.module, Event::CommandResult { id: d.id, result });
            }
        }
        modules.send_updates(frame_no, time.as_nanos().max(0) as u64, poses);
        for msg in modules.drain() {
            match msg {
                ToHost::Output { module, generation, fresh, out } => {
                    stats.w.module_outputs += 1;
                    if fresh {
                        log::info!("[modules] {} generation {generation}: fresh output, replacing its retained data", modules.name(module));
                        // A (re)loaded module gets the current state again.
                        if modules.name(module) == "dashboard" {
                            match crate::panels::dashboard_settings::load_window_scale() {
                                Ok(Some(ev)) => modules.push_event(module, ev),
                                Ok(None) => {}
                                Err(e) => log::warn!("[settings] window scale: {e:#}"),
                            }
                        }
                        modules.push_subscribed(module, Topic::Theme, Event::Theme(theme_text.clone()));
                        modules.push_subscribed(module, Topic::Overlay, Event::OverlayVisible(visible));
                        modules.push_subscribed(module, Topic::Overlay, Event::OverGame(over_game));
                        modules.push_subscribed(module, Topic::Clock, Event::Clock { unix_s, utc_offset_s });
                        modules.push_subscribed(module, Topic::Bridge, Event::BusSignal { name: crate::panels::settings::SIGNAL.into(), body: settings.to_json() });
                        if let Some(j) = audio.last_json() {
                            modules.push_subscribed(module, Topic::Bridge, Event::BusSignal { name: crate::panels::audio::SIGNAL.into(), body: j });
                        }
                        modules.push_subscribed(module, Topic::Bridge, Event::BusSignal { name: crate::media::SIGNAL.into(), body: media.json() });
                        if let Some(g) = &games {
                            modules.push_subscribed(module, Topic::Bridge, Event::BusSignal { name: "Games".into(), body: g.last_json().to_string() });
                        }
                        for (name, body) in [("Voice", &last_voice_json), ("Agent", &last_agent_json), ("OrbPose", &last_orb_json), ("OrbHeld", &last_held_json), ("Keymap", &last_keymap_json), ("Gizmos", &last_drawer)] {
                            if !body.is_empty() {
                                modules.push_subscribed(module, Topic::Bridge, Event::BusSignal { name: name.into(), body: body.clone() });
                            }
                        }
                        files.retell_page();
                        if let Some(l) = &link {
                            let st = l.state();
                            if args.keyboard_auto && let Some(ev) = st.text_focus_update(&mut None) {
                                modules.push_subscribed(module, Topic::Bridge, ev);
                            }
                            modules.push_subscribed(module, Topic::Bridge, Event::BusSignal { name: "ItemsChanged".into(), body: st.items_text() });
                            let lt = st.layout_text.lock().unwrap().clone();
                            if !lt.is_empty() {
                                modules.push_subscribed(module, Topic::Bridge, Event::BusSignal { name: "LayoutChanged".into(), body: lt });
                            }
                        }
                    }
                    if out.windows.is_some() && !modules.granted(module, &Capability::Windows) {
                        log::warn!("[modules] {}: window placement ignored (no Windows capability)", modules.name(module));
                    }
                    let (cmds, problems) = retained.apply(module, fresh, out);
                    for p in problems {
                        log::warn!("[modules] {}: {p}", modules.name(module));
                    }
                    for c in cmds {
                        let result = match &c.kind {
                            CommandKind::Notify { text } => {
                                log::info!("[modules] {} says: {text}", modules.name(module));
                                CommandResult::Ok(String::new())
                            }
                            CommandKind::Bridge { .. } if !modules.granted(module, &Capability::Bridge) => CommandResult::Denied(Capability::Bridge),
                            CommandKind::Bridge { method, .. } if method == "SetDashboardScale"
                                && (modules.name(module) != "dashboard" || !modules.granted(module, &Capability::Settings)) =>
                            {
                                CommandResult::Denied(Capability::Settings)
                            }
                            CommandKind::Bridge { method, args_json } if method == "KeyCode"
                                && match serde_json::from_str::<(u32, bool)>(args_json).map(|(code, pressed)| name_keys.key(code, pressed, files.text_box().is_some())) {
                                    Ok(Route::Box(key)) => {
                                        files.typed(&key);
                                        true
                                    }
                                    Ok(Route::Nobody) => true,
                                    Ok(Route::Desktop) | Err(_) => false,
                                } =>
                            {
                                CommandResult::Ok(String::new())
                            }
                            CommandKind::Bridge { method, args_json } => match &cmd_tx {
                                Some(tx) => {
                                    log::info!("[modules] {}: {method}({args_json})", modules.name(module));
                                    ctx.interaction(now, "command", serde_json::json!({ "module": modules.name(module), "method": method, "args": args_json }));
                                    stage.note_command(now, method, args_json);
                                    let _ = tx.send(CommandReq { module, id: c.id, method: method.clone(), args_json: args_json.clone() });
                                    continue; // the result arrives from the command worker
                                }
                                None => CommandResult::Err("no GNOME extension in this mode (--direct / --no-stream / --headless)".into()),
                            },
                            CommandKind::Haptic { hand, strength, duration_ms } => {
                                haptics.custom(matches!(hand, Hand::Right) as usize, *strength, *duration_ms);
                                if c.id.0 == 0 {
                                    continue;
                                }
                                CommandResult::Ok(String::new())
                            }
                            CommandKind::Sound { hand, cue } => {
                                haptics.sound(matches!(hand, Hand::Right) as usize, *cue);
                                if c.id.0 == 0 {
                                    continue;
                                }
                                CommandResult::Ok(String::new())
                            }
                            // A host call needs the capability named before its dot (`agent.stop`: "agent").
                            CommandKind::Host { name, .. } if !modules.granted(module, &host_capability(name)) => CommandResult::Denied(host_capability(name)),
                            CommandKind::Host { name, args_json } => {
                                let r = if crate::pages::Pages::handles(name) {
                                    pages.call(name, args_json)
                                } else if name == "audio.watch_devices" {
                                    audio.call(name, args_json)
                                } else if name == "anchor.grab" {
                                    let hand = if args_json.contains("left") { 0 } else { 1 };
                                    match (head, hands[hand].aim, anchor) {
                                        (Some((hp, _)), Some(a), Some(anchor)) => {
                                            swing = Some(crate::input::swing::Swing::start(hand, to_quat(a.orientation) * Vec3::NEG_Z, hp, anchor));
                                            Ok(String::new())
                                        }
                                        _ => Err("no head, aim or anchor".to_string()),
                                    }
                                } else if name == "anchor.release" {
                                    swing = None;
                                    Ok(String::new())
                                } else if name == "system.quit" {
                                    // The rail's Power entry, confirmed by a second press.
                                    log::info!("quit requested from the dashboard");
                                    QUIT.store(true, Ordering::SeqCst);
                                    Ok(String::new())
                                } else if name == "system.batteries" {
                                    match &batteries {
                                        Some(b) => Ok(serde_json::to_string(&b.latest()).unwrap_or_default()),
                                        // Canned values with the fake bridge, so the status row can be checked headless.
                                        None if args.fake_bridge => Ok(r#"[{"role":"head","percent":68,"charging":false},{"role":"left","percent":90,"charging":false},{"role":"right","percent":14,"charging":false},{"role":"tracker","percent":52,"charging":false}]"#.into()),
                                        None => Ok("[]".into()),
                                    }
                                } else if name == "gizmos.take" {
                                    // Out of the drawer: from where the laser is on it to the hand.
                                    #[derive(serde::Deserialize)]
                                    struct Take {
                                        id: String,
                                        hand: usize,
                                    }
                                    serde_json::from_str::<Take>(args_json).map_err(|e| e.to_string()).and_then(|t| {
                                        let hand = t.hand.min(1);
                                        let from = wire_ends[hand].or(frames.hands[hand].map(|h| h.0)).ok_or("no hand")?;
                                        files.take(&t.id, hand, from, frames.hands[hand]).map(|()| String::new())
                                    })
                                } else if name.starts_with("files.") {
                                    files.page_call(name, args_json)
                                } else if name == halcyon_proto::hints::SET_CALL {
                                    panel_hints.set(module, args_json)
                                } else if name.starts_with("media.") {
                                    media.call(name, args_json)
                                } else if name == "games.quit" {
                                    games.as_ref().zip(rt.as_ref()).ok_or_else(|| "no games watcher in this mode".to_string()).and_then(|(g, r)| r.quit_game(g, args_json))
                                } else if name == "models.download" {
                                    let v: serde_json::Value = serde_json::from_str(args_json).unwrap_or_default();
                                    v["name"].as_str().ok_or("missing name".to_string()).and_then(|n| local_pulls.start(n)).map(|()| String::new())
                                } else if name == "models.stop" {
                                    local_pulls.stop();
                                    Ok(String::new())
                                } else {
                                    host_call(name, args_json, &mut team)
                                };
                                if name != "audio.graph" && name != "files.view" && name != halcyon_proto::hints::SET_CALL {
                                    log::info!("[modules] {}: {name}({args_json}) -> {r:?}", modules.name(module));
                                }
                                if c.id.0 == 0 {
                                    continue;
                                }
                                match r {
                                    Ok(v) => CommandResult::Ok(v),
                                    Err(e) => CommandResult::Err(e),
                                }
                            }
                            CommandKind::SetSetting { .. } if !modules.granted(module, &Capability::Settings) => CommandResult::Denied(Capability::Settings),
                            CommandKind::SetSetting { key, value_json } if modules.name(module) == "dashboard" && key == crate::panels::dashboard_settings::WINDOW_SCALE_KEY => {
                                match crate::panels::dashboard_settings::save_window_scale(value_json) {
                                    Ok(()) => CommandResult::Ok(String::new()),
                                    Err(e) => CommandResult::Err(format!("{e:#}")),
                                }
                            }
                            CommandKind::SetSetting { key, value_json } if modules.name(module) == "dashboard" && crate::panels::audio::is_key(key) => {
                                // A device choice: saved to settings.toml, applied by the audio worker.
                                let r = if let Some(kind) = crate::panels::audio::Kind::from_key(key) {
                                    serde_json::from_str::<Option<String>>(value_json).map_err(|e| format!("bad device: {e}")).and_then(|dev| {
                                        audio.choose(kind, dev.clone());
                                        settings.set_audio(kind as usize, dev).map_err(|e| format!("{e:#}"))
                                    })
                                } else {
                                    audio.use_defaults();
                                    settings.clear_audio().map_err(|e| format!("{e:#}"))
                                };
                                if let Err(e) = &r {
                                    log::warn!("[audio] {e}");
                                }
                                match r {
                                    Ok(()) => CommandResult::Ok(String::new()),
                                    Err(e) => CommandResult::Err(e),
                                }
                            }
                            CommandKind::SetSetting { key, value_json } if modules.name(module) == "dashboard" && key == crate::panels::settings::SET_KEY => {
                                let was_afterglow = settings.effective().afterglow;
                                let r = settings.set(value_json);
                                if let Err(e) = &r {
                                    log::warn!("[settings] {e:#}");
                                }
                                // A failed save still changed the session (retried at shutdown).
                                let new = settings.effective();
                                if new.afterglow != was_afterglow {
                                    ui.select_sky(&mut env, new.afterglow);
                                    mpanels.mark_all_dirty();
                                }
                                media.set_web_covers(new.web_covers);
                                files.set_media_volume(new.media_volume);
                                crate::panels::settings::apply_feedback(&new, &args.sound, &mut haptics);
                                // Those that stay on keep their conversation; one that goes off ends its process.
                                if team.sync(new.agents_on, new.agent_backend, |b| make_agent(args, b, b == start_backend, settings.local_model())) {
                                    log::info!("[agent] on: {:?}, talking to {:?}", new.agents_on.iter().collect::<Vec<_>>(), team.selected());
                                }
                                if let (Some(a), Some(m)) = (team.get_mut(Backend::Local), settings.local_model()) {
                                    a.use_model(m);
                                }
                                if let Some(o) = orbs.as_mut() {
                                    o.sync(new.agents_on);
                                }
                                modules.broadcast(Topic::Bridge, Event::BusSignal { name: crate::panels::settings::SIGNAL.into(), body: settings.to_json() });
                                match r {
                                    Ok(_) => CommandResult::Ok(String::new()),
                                    Err(e) => CommandResult::Err(format!("{e:#}")),
                                }
                            }
                            other => CommandResult::Err(format!("not implemented in phase 1: {other:?}")),
                        };
                        modules.push_event(module, Event::CommandResult { id: c.id, result });
                    }
                }
                ToHost::Error { module, message } => log::error!("[modules] {}: {message}", modules.name(module)),
            }
        }

        // ---- --fake-bridge: the test texture is the stream (re-made when the tiles change)
        let mut fake_upload = false;
        if let Some(f) = &fake {
            let (tiles, stream, flogical, generation) = f.tiles.lock().unwrap().clone();
            if fake_stream.as_ref().is_none_or(|fs| fs.generation != generation) && stream.0 > 0 && stream.1 > 0 {
                let ext = vk::Extent2D { width: stream.0, height: stream.1 };
                if fake_stream.as_ref().is_none_or(|fs| fs.img.extent != ext) {
                    if let Some(old) = fake_stream.take() {
                        unsafe {
                            old.img.destroy(&device);
                            old.staging.destroy(&device);
                        }
                    }
                    let img = GpuImage::new(&vkc, vk::Format::R8G8B8A8_UNORM, ext, vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::SAMPLED)?;
                    let staging = HostBuffer::new(&vkc, ext.width as u64 * ext.height as u64 * 4, vk::BufferUsageFlags::TRANSFER_SRC)?;
                    fake_stream = Some(FakeStream { img, staging, generation });
                }
                let fs = fake_stream.as_mut().unwrap();
                fs.generation = generation;
                let px = test_texture(&tiles, stream, flogical);
                unsafe { std::ptr::copy_nonoverlapping(px.as_ptr(), fs.staging.ptr, px.len()) };
                fake_upload = true;
                log::info!("[fake-bridge] test texture {}x{} with {} tile(s)", stream.0, stream.1, tiles.len());
            }
        }

        // ---- show app (extension path)
        if let (Some(b), Some(app), true) = (&bridge, args.show.as_deref(), has_content) {
            if frame_no % 60 == 0 {
                show.step(b, app);
            }
        }

        // ---- new frames? (copied into our own images so a footprint change can refilter)
        let (copies, copy_waits, copy_signals) = match stream_ctx.as_mut() {
            Some(s) => {
                s.rest(streams_rest);
                s.take_frames(&vkc)?
            }
            None => Default::default(),
        };
        if !copies.is_empty() {
            notices.clear(crate::panels::failures::CAPTURE_KEY);
        }

        // ---- what to draw. Home: env + lasers always, windows/panels while shown.
        // OverGame: nothing at all while hidden.
        let render = (visible || !over_game) && should_render && anchor.is_some();
        let step = dt as f32 / BACKDROP_FADE_S;
        backdrop = if visible { (backdrop + step).min(1.0) } else { (backdrop - step).max(0.0) };
        let backdrop_model = anchor.filter(|_| backdrop > 0.0).map(|(pos, rot)| {
            let centre = halcyon_layout::spec::MAIN_AREA_OFFSET - Vec3::Z * BACKDROP_BEHIND_M;
            Mat4::from_scale_rotation_translation(BACKDROP_HALF, rot, pos + rot * centre)
        });
        // A screenshot waits for its shaders (compiled on a thread), then renders in this frame.
        if let Some(j) = shot_job.as_mut()
            && j.set.is_none()
            && let Ok(r) = j.shaders.try_recv()
        {
            match r {
                Ok(set) => j.set = Some(set),
                Err(e) => {
                    let j = shot_job.take().unwrap();
                    finish_shot_failed(j, &e, &mut notices);
                }
            }
        }
        if shot_job.as_ref().is_some_and(|j| j.set.is_some()) && !render {
            let j = shot_job.take().unwrap();
            finish_shot_failed(j, "Halcyon is not showing anything right now", &mut notices);
        }
        let shot_now = render && shot_job.as_ref().is_some_and(|j| j.set.is_some());
        let eyes_now = render && capture_req.is_some();
        let capture_now = eyes_now || shot_now;
        if capture_now {
            windows.mark_all_dirty();
            mpanels.mark_all_dirty();
        }

        // ---- footprint (swapchain scale follows the head distance, with hysteresis)
        // The producer may have renegotiated since hit testing at the start of this frame.
        let picture = |p: &WinPanel| picture_of(p, &stage, stream_ctx.as_ref(), fake_stream.as_ref(), logical, fake_upload);
        let mut rescaled = false;
        if let Some((main, src)) = win_panels.iter().filter(|p| p.popup_of.is_none()).find_map(|p| Some((p, picture(p)?))) {
            let ppt = *px_per_tan.get_or_insert_with(|| filter::px_per_tan(eye_extent.width, views[0].fov));
            let headc = (to_vec3(views[0].pose.position) + to_vec3(views[1].pose.position)) * 0.5;
            let dist = (headc - main.pos).dot(main.normal());
            if main.mpp() > 0.0 && main.source[2] > 0.0 {
                rescaled = windows.footprint.update(ppt, dist, src.rect[2] / main.source[2] as f32 / main.mpp());
            }
        }
        let new_pixels = !copies.is_empty() || fake_upload;
        let (jobs, job_surfaces) = windows.sync(&fact(&rt), &vkc, &win_panels, &picture, rescaled, visible && (has_content || new_pixels))?;
        if !jobs.is_empty() {
            downsampler.prepare(&vkc, &jobs)?;
        }

        // ---- module panels (the halcyon-ui renderer submits and waits on its own)
        let t_ui = Instant::now();
        let redraws_before = mpanels.redraws;
        mpanels.window_control_families = window_controls.sync(
            &mut retained, shown_panels, &layout_json, resizer.shown().as_ref(), control_hit,
            [0, 1].map(|h| win_grab.bar_held(h).map(|(window, _)| window)),
            (!projection_layers).then_some(&buttons),
        );
        mpanels.window_shadows = window_shadows.sync(&mut retained, windows.drawn(shown_panels));
        files.fade_in_front_of_keyboard(&keyboard_rays);
        // The control legend: everything that handles input says what a press would do, in the
        // order in which it gets that above. The first claim counts (input/hints.rs).
        if !files.has_legend() {
            legend.rest();
        } else if visible && focused {
            use crate::input::hints::Button;
            for (h, out) in legend.hints.iter_mut().enumerate() {
                out.clear();
                crate::screenshot::Hold::hints(shortcut_on, out);
                if keyboard_input_blocked[h] {
                    if dragging_keyboard[h] {
                        out.release(Button::Grip, "Place");
                    }
                    out.block_all();
                    continue;
                }
                let speaking = voice.as_ref().is_some_and(|v| v.active());
                if let Some(v) = voice.as_ref().filter(|_| speaking) {
                    v.hints(h, !team.is_empty(), out);
                }
                if grab_hand == Some(h) {
                    crate::input::gestures::space_hints(h, true, out);
                }
                // What the hand holds, and then what it points at.
                if swing.is_some_and(|s| s.hand == h) {
                    crate::input::swing::hints(out);
                }
                win_grab.held_hints(h, out);
                window_controls.held_hints(h, out);
                resizer.held_hints(h, out);
                if let Some(o) = orbs.as_ref().and_then(|o| o.held(h)) {
                    o.held_hints(h, team.engaged(o.backend), out);
                }
                files.hints(h, speaking, out);
                if let Some(b) = &bhit[h] {
                    crate::panels::buttons::hints(b, out);
                } else if let Some(c) = &control_hit[h] {
                    crate::panels::window_controls::hints(c, out);
                } else if let Some((b, _)) = orb_hit[h] {
                    crate::orb::hints(h, team.engaged(b), team.selected() == Some(b), out);
                } else if let Some((k, ..)) = mhit[h] {
                    panel_hints.hints(h, k, out);
                } else if let Some((_, i)) = raw[h] {
                    window_grab::WindowGrab::hints(&shown_panels[i], out);
                    crate::input::pointer::hints(h, h == owner, out);
                }
                if let Some(v) = &voice {
                    v.hints(h, !team.is_empty(), out);
                }
                if playspace.is_some() {
                    crate::input::gestures::space_hints(h, false, out);
                }
            }
            let pads = fake_pads.map_or_else(|| rt.as_ref().map_or([None; 2], |r| r.pads()), |p| [Some(p); 2]);
            // As in `btn_down`. A also clicks, which is not the trigger then.
            let held = [0, 1].map(|h| {
                let down = |bit: usize| btn_down & (1 << (h * 5 + bit)) != 0;
                let buttons = [(0, Button::Trigger), (1, Button::Menu), (2, Button::B), (3, Button::A), (4, Button::Grip)];
                buttons.into_iter().filter(|b| down(b.0) && !(b.0 == 0 && down(3))).fold(0, |all, b| all | 1 << b.1 as u8)
            });
            files.show_legend(&legend.step(pads, held, now));
        }
        mpanels.file_opacity = files.sync(&mut retained, head.map_or(Vec3::ZERO, |h| h.0), now);
        mpanels.file_scale = files.scales();
        for f in files.take_feel() {
            match f {
                crate::files::Feel::Hover(h) => haptics.pulse(h, Haptic::Hover),
                crate::files::Feel::Click(h) => haptics.pulse(h, Haptic::Click),
                crate::files::Feel::Refuse(h) => haptics.pulse(h, Haptic::Refused),
                crate::files::Feel::Dismiss { hand: Some(h), pulse: true } => haptics.pulse(h, Haptic::Dismiss),
                // Neither hand: in the middle.
                crate::files::Feel::Dismiss { hand, .. } => haptics.sound(hand.unwrap_or(2), crate::sound::Cue::Dismiss),
            }
        }
        mpanels.set_views(eye_extent, views.map(|v| v.fov));
        mpanels.dashboard_curve = dashboard_module.map(|id| (id, curve_radius));
        mpanels.sync(&fact(&rt), &vkc, &retained, &frames, &mut ui, over_game, capture_now, render && visible, now_i)?;
        let mut screens = files.take_screens();
        if let (Some(module), Some((mark, shown))) = (dashboard_module, files.preview_film()) {
            let on = (module, crate::files::browser::PREVIEW);
            screens.extend(retained.panels.get(&on).and_then(|p| mpanels.film_over(on, &p.desc.display, &mark, shown)));
        }
        mpanels.films.sync(&fact(&rt), projection_layers, &vkc, screens, capture_now)?;
        {
            let wanted: Vec<String> = windows.icon_slots.iter().map(|s| s.icon.clone()).collect();
            let format = windows.format;
            windows.icons.sync(&fact(&rt), &vkc, &mut ui, format, &wanted, capture_now)?;
        }
        if mpanels.redraws != redraws_before {
            stats.w.ui_ms.push(t_ui.elapsed().as_secs_f32() * 1e3);
        }

        // ---- haptic pulses requested this frame
        {
            let mut due = haptics.take();
            due.retain(|(hand, _, _)| !keyboard_input_blocked[*hand]);
            if let Some(x) = &mut rt {
                for (h, strength, ms) in due {
                    x.pulse(h, strength, ms);
                }
            } else if !due.is_empty() {
                log::debug!("[haptic] (headless) {due:?}");
            }
        }

        // ---- record
        let mut gpu_ms = None;
        // Hidden over a game there is mostly nothing to do, and then nothing is sent.
        let gpu_work = render || capture_now || !copies.is_empty() || fake_upload || !jobs.is_empty()
            || sight_want.is_some() || !sight_jobs.is_empty() || mpanels.films.has_new();
        if gpu_work { unsafe {
            device.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
            device.cmd_reset_query_pool(cmd, query_pool, 0, TS_COUNT);
            device.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::TOP_OF_PIPE, query_pool, 0);
            if let Some(s) = stream_ctx.as_ref() {
                s.record(&device, cmd, &copies);
            }
            if let (true, Some(fs)) = (fake_upload, fake_stream.as_ref()) {
                record_upload(&device, cmd, fs);
            }
            if team.get(Backend::Local).is_none() {
                if let Some(b) = sight_spare.take() {
                    b.destroy(&device);
                }
            } else if sight_spare.is_none() && sight_jobs.is_empty() && let Some(p) = shown_panels.iter().find_map(&picture) {
                sight_spare = sight_buffer(&vkc, &p);
            }
            let sight_shot = sight_want.take().and_then(|w| w.record(&vkc, cmd, shown_panels, &picture, &layout_json, &mut sight_spare));
            mpanels.films.record(&device, cmd);
            if !jobs.is_empty() {
                downsampler.record(cmd, &jobs);
            }
            device.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::BOTTOM_OF_PIPE, query_pool, 1);
            if render {
                env_color.acquire()?;
                env_depth.acquire()?;
                laser_color.acquire()?;
                laser_depth.acquire()?;
                let vps = [view_proj(&views[0]), view_proj(&views[1])];
                let depth_barrier = |img| {
                    image_barrier(
                        img,
                        vk::ImageAspectFlags::DEPTH,
                        vk::ImageLayout::UNDEFINED,
                        vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                        vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
                        vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
                    )
                };
                let color_barrier = |img| {
                    image_barrier(
                        img,
                        vk::ImageAspectFlags::COLOR,
                        vk::ImageLayout::UNDEFINED,
                        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
                    )
                };
                let b = [color_barrier(env_color.image()), depth_barrier(env_depth.image()), color_barrier(laser_color.image()), depth_barrier(laser_depth.image())];
                device.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&b));
                let use_depth = rt.as_ref().is_some_and(|x| x.caps().depth);
                let pass = |color: &Chain, depth: &Chain, store_depth: bool, f: &dyn Fn()| {
                    let ca = [vk::RenderingAttachmentInfo::default()
                        .image_view(color.view())
                        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                        .load_op(vk::AttachmentLoadOp::CLEAR)
                        .store_op(vk::AttachmentStoreOp::STORE)
                        .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: [0.0; 4] } })];
                    let da = vk::RenderingAttachmentInfo::default()
                        .image_view(depth.view())
                        .image_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL)
                        .load_op(vk::AttachmentLoadOp::CLEAR)
                        .store_op(if store_depth { vk::AttachmentStoreOp::STORE } else { vk::AttachmentStoreOp::DONT_CARE })
                        .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 } });
                    let ri = vk::RenderingInfo::default()
                        .render_area(vk::Rect2D { offset: vk::Offset2D::default(), extent: eye_extent })
                        .layer_count(1)
                        .view_mask(0b11)
                        .color_attachments(&ca)
                        .depth_attachment(&da);
                    device.cmd_begin_rendering(cmd, &ri);
                    f();
                    device.cmd_end_rendering(cmd);
                };
                // Projection layer 1: sky + floor (Home only; still cleared otherwise).
                pass(&env_color, &env_depth, use_depth, &|| {
                    if !over_game {
                        let ev: Vec<halcyon_env::View> =
                            views.iter().zip(vps).map(|(v, vp)| halcyon_env::View { view_proj: vp, eye: to_vec3(v.pose.position) }).collect();
                        env.record_draw(cmd, eye_extent, &ev);
                        if let Some(model) = backdrop_model {
                            lasers.record_backdrop(cmd, eye_extent, model, backdrop * BACKDROP_OPACITY);
                        }
                    }
                });
                device.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::BOTTOM_OF_PIPE, query_pool, 2);
                // Projection layer 2: lasers + rings, depth-tested against window rects.
                let mut u = FrameUniforms::default();
                for (i, v) in views.iter().enumerate() {
                    u.view_proj[i] = vps[i];
                    u.cam_pos[i] = to_vec3(v.pose.position).extend(1.0);
                }
                lasers.update_uniforms(&u);
                if visible {
                    windows.occluders(shown_panels, &mut scene.occluders);
                    borders.draw(shown_panels, &mut scene.borders);
                    for p in [&main_panel, &side_panel, &occupied_panel, &home_panel].into_iter().flatten() {
                        borders.draw(std::slice::from_ref(p), &mut scene.borders);
                    }
                    buttons.draw(shown_panels, &mut scene.buttons);
                    mpanels.occluders(&mut scene.occluders, OCCLUDER_BEHIND);
                }
                let eyes = [to_vec3(views[0].pose.position), to_vec3(views[1].pose.position)];
                let objects = if visible { mpanels.objects(layers::eye_midpoint(&views)) } else { Vec::new() };
                let models = if visible { files.models() } else { Vec::new() };
                lasers.prepare_objects(cmd, &objects);
                orb_faces.clear();
                if let (true, true, Some(o)) = (visible && flat_orbs, anchor.is_some(), orbs.as_ref()) {
                    orb_faces.record(&fact(&rt), &vkc, cmd, (color_format, depth_format), o, layers::eye_midpoint(&views))?;
                }
                pass(&laser_color, &laser_depth, false, &|| {
                    lasers.record_occluders(cmd, eye_extent, &scene);
                    if let (true, true, Some(o)) = (visible && !flat_orbs, anchor.is_some(), orbs.as_ref()) {
                        o.draw(cmd, eye_extent, &vps, eyes);
                    }
                    meshes.record_solid(cmd, eye_extent, &models);
                    lasers.record_frames(cmd, &scene);
                    if let Err(e) = lasers.record_objects(cmd, eye_extent, &objects, (&meshes, &models)) {
                        log::error!("[files] drawing the objects: {e:#}");
                    }
                    lasers.record_pointers(cmd, &scene);
                });
                lasers.finish_objects(cmd, &objects);
                device.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::BOTTOM_OF_PIPE, query_pool, 3);
                if eyes_now {
                    let ls = build_layers(over_game, &env_color, rt.as_ref().filter(|x| x.caps().depth).map(|_| &env_depth), &laser_color, &windows, shown_panels, &mpanels, &orb_faces, visible, layers::eye_midpoint(&views));
                    compositor.record(cmd, vps, &layers::for_composite(&ls))?;
                }
            } else {
                device.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::BOTTOM_OF_PIPE, query_pool, 2);
                device.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::BOTTOM_OF_PIPE, query_pool, 3);
            }
            device.end_command_buffer(cmd)?;
            let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
            let submit = vk::SubmitInfo2::default().wait_semaphore_infos(&copy_waits).command_buffer_infos(&cmds).signal_semaphore_infos(&copy_signals);
            device.queue_submit2(vkc.queue, &[submit], fence)?;
            device.wait_for_fences(&[fence], true, u64::MAX)?;
            device.reset_fences(&[fence])?;
            if let Some(s) = sight_shot {
                sight_jobs.push(s.read());
            }
            for (_, b) in sight_jobs.extract_if(.., |j| j.0.is_finished()) {
                if let Some(old) = sight_spare.replace(b) {
                    old.destroy(&device);
                }
            }
            let mut ts = [0u64; TS_COUNT as usize];
            if device.get_query_pool_results(query_pool, 0, &mut ts, vk::QueryResultFlags::TYPE_64).is_ok() {
                let ms = |a: usize, b: usize| ts[b].wrapping_sub(ts[a]) as f32 * vkc.timestamp_period / 1e6;
                gpu_ms = Some(ms(0, 3));
                stats.w.filter_ms.push(ms(0, 1));
                if render {
                    stats.w.env_ms.push(ms(1, 2));
                    stats.w.lasers_ms.push(ms(2, 3));
                }
            }
        } }
        // ---- screenshot: one more small submission after the frame's own, the PNG off-thread
        if shot_now {
            let job = shot_job.take().unwrap();
            let set = job.set.as_ref().unwrap();
            let (pos, rot) = (layers::eye_midpoint(&views), head.map(|h| h.1).unwrap_or_else(|| to_quat(views[0].pose.orientation)));
            let vp = crate::screenshot::view_proj(pos, rot);
            let go = || -> Result<Vec<u8>> {
                let mut rig = crate::screenshot::Rig::new(&vkc, set, color_format, depth_format)?;
                let ext = rig.extent;
                let res = (|| -> Result<Vec<u8>> {
                    unsafe {
                        device.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
                        let mut u = FrameUniforms::default();
                        for i in 0..2 {
                            u.view_proj[i] = vp;
                            u.cam_pos[i] = pos.extend(1.0);
                        }
                        lasers.update_uniforms(&u);
                        let objects = if visible { mpanels.objects(pos) } else { Vec::new() };
                        let models = if visible { files.models() } else { Vec::new() };
                        lasers.prepare_objects(cmd, &objects);
                        rig.record_passes(
                            &device,
                            cmd,
                            &|| {
                                if !over_game {
                                    env.record_draw(cmd, ext, &[halcyon_env::View { view_proj: vp, eye: pos }; 2]);
                                    if let Some(model) = backdrop_model {
                                        lasers.record_backdrop(cmd, ext, model, backdrop * BACKDROP_OPACITY);
                                    }
                                }
                            },
                            &|| {
                                lasers.record_occluders(cmd, ext, &scene);
                                if let (true, true, Some(o)) = (visible && !flat_orbs, anchor.is_some(), orbs.as_ref()) {
                                    o.draw(cmd, ext, &[vp, vp], [pos, pos]);
                                }
                                meshes.record_solid(cmd, ext, &models);
                                lasers.record_frames(cmd, &scene);
                                if let Err(e) = lasers.record_objects(cmd, ext, &objects, (&meshes, &models)) {
                                    log::error!("[files] drawing the objects: {e:#}");
                                }
                                lasers.record_pointers(cmd, &scene);
                            },
                        );
                        lasers.finish_objects(cmd, &objects);
                        let ls = build_layers(over_game, &rig.env_color, rt.as_ref().filter(|x| x.caps().depth).map(|_| &rig.env_depth), &rig.laser_color, &windows, shown_panels, &mpanels, &orb_faces, visible, pos);
                        rig.compositor.record(cmd, [vp, vp], &layers::for_composite(&ls))?;
                        device.end_command_buffer(cmd)?;
                        let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
                        device.queue_submit2(vkc.queue, &[vk::SubmitInfo2::default().command_buffer_infos(&cmds)], fence)?;
                        device.wait_for_fences(&[fence], true, u64::MAX)?;
                        device.reset_fences(&[fence])?;
                    }
                    Ok(rig.pixels())
                })();
                rig.destroy(&device);
                res
            };
            match go() {
                Ok(rgba) => match crate::screenshot::pictures_dir(&|k| std::env::var(k).ok()) {
                    Ok(pics) => {
                        crate::screenshot::save_async(rgba, crate::screenshot::WIDTH, crate::screenshot::HEIGHT, pics, shot_tx.clone());
                        shot_saving = Some((job.hand, job.reply));
                    }
                    Err(e) => finish_shot_failed(job, &e, &mut notices),
                },
                Err(e) => finish_shot_failed(job, &format!("{e:#}"), &mut notices),
            }
        }
        while let Ok(saved) = shot_rx.try_recv() {
            let (hand, reply) = shot_saving.take().unwrap_or((1, None));
            let until = Instant::now() + crate::screenshot::NOTICE_FOR;
            match saved.result {
                Ok(path) => {
                    log::info!("[screenshot] saved {}", path.display());
                    notices.set_for(crate::screenshot::NOTICE_KEY, crate::screenshot::saved_notice(&saved.shown), until);
                    let click = haptics.cfg.click;
                    haptics.custom(hand, click.strength, click.duration_ms);
                    haptics.sound(hand, crate::sound::Cue::Shutter);
                    if let Some(r) = reply {
                        r.send(Ok(path.display().to_string()));
                    }
                }
                Err(e) => {
                    log::warn!("[screenshot] failed: {e}");
                    notices.set_for(crate::screenshot::NOTICE_KEY, crate::screenshot::failed_notice(&e), until);
                    if let Some(r) = reply {
                        r.send(Err(e));
                    }
                }
            }
        }
        let cpu_ms = t_cpu.elapsed().as_secs_f32() * 1e3;

        // ---- release
        stats.w.filtered += jobs.len() as u32;
        windows.release(&job_surfaces)?;
        mpanels.release()?;
        if let (false, Some(s)) = (copies.is_empty(), stream_ctx.as_mut()) {
            stats.w.copies += copies.len() as u32;
            s.finish(copies);
            if !has_content {
                has_content = true;
                log::info!("first stream frame copied");
            }
        }
        if fake_upload && !has_content {
            has_content = true;
            log::info!("[fake-bridge] test texture in place of the stream");
        }
        if render {
            env_color.release()?;
            env_depth.release()?;
            laser_color.release()?;
            laser_depth.release()?;
            orb_faces.release()?;
        }

        // ---- eye capture: PNGs off the frame thread
        if eyes_now {
            let (dir, reply) = capture_req.take().unwrap();
            let data = compositor.readback.bytes()[..(eye_extent.width * eye_extent.height * 8) as usize].to_vec();
            let (w, h) = (eye_extent.width, eye_extent.height);
            std::thread::spawn(move || {
                let half = data.len() / 2;
                let l = dir.join("eye_left.png");
                let r = dir.join("eye_right.png");
                let res = std::fs::create_dir_all(&dir)
                    .map_err(anyhow::Error::from)
                    .and_then(|_| write_png(&l, w, h, false, &data[..half]))
                    .and_then(|_| write_png(&r, w, h, false, &data[half..]));
                match res {
                    Ok(()) => {
                        log::info!("[dev] CaptureEyes: {} and {}", l.display(), r.display());
                        reply.send(Ok(vec![l.display().to_string(), r.display().to_string()]));
                    }
                    Err(e) => reply.send(Err(format!("{e:#}"))),
                }
            });
        }

        // ---- layers
        if let Some(x) = &mut rt {
            if render {
                let ls = build_layers(over_game, &env_color, x.caps().depth.then_some(&env_depth), &laser_color, &windows, shown_panels, &mpanels, &orb_faces, visible, layers::eye_midpoint(&views));
                last_layers = ls.len();
                x.submit(&vkc, &frame, &views, &ls, &pointers, &scene.borders)?;
                let q = layers::quad_count(&ls);
                if q > 0 && frame_no % 900 == 1 {
                    log::info!("layers: {} (quads {q})", ls.len());
                }
            } else {
                last_layers = 0;
                x.submit(&vkc, &frame, &views, &[], &pointers, &[])?;
                stats.w.hidden += 1;
            }
        } else {
            last_layers = if render {
                build_layers(over_game, &env_color, None, &laser_color, &windows, shown_panels, &mpanels, &orb_faces, visible, layers::eye_midpoint(&views)).len()
            } else {
                stats.w.hidden += 1;
                0
            };
        }

        stats.w.frames += 1;
        stats.w.wait_ms.push(wait_ms);
        stats.w.cpu_ms.push(cpu_ms);
        if let Some(g) = gpu_ms {
            stats.w.gpu_ms.push(g);
        }

        // ---- once a second
        if stats.due() {
            let (received, superseded, imports_total) = stream_ctx.as_ref().map(Feeds::counts).unwrap_or_default();
            stats.roll(Snapshot {
                frame_sync_timeouts: rt.as_ref().and_then(Runtime::frame_timeouts),
                mode: if rt.is_none() {
                    "headless".into()
                } else if args.no_stream {
                    "xr-no-stream".into()
                } else if args.fake_bridge {
                    "fake-bridge".into()
                } else if args.direct {
                    "direct".into()
                } else {
                    "extension".into()
                },
                stream_received: received,
                stream_superseded: superseded,
                imports_total,
                windows: win_count,
                module_panels: retained.panels.len(),
                dashboard_visible: visible,
                env_mode: format!("{:?}", env.mode()),
                layers: last_layers,
                ui_redraws: mpanels.redraws,
                shaders: shaders_label.clone(),
                ..Default::default()
            });
            let stats_now = stats.shared.lock().unwrap().clone();
            let mods = modules.list();
            let panels: Vec<serde_json::Value> = retained
                .panels
                .iter()
                .map(|(k, p)| serde_json::json!({ "module": k.0.0, "panel": k.1.0, "width_m": p.desc.width_m, "interactive": p.desc.interactive, "revision": p.revision }))
                .collect();
            let env_params = format!("{:?}", env.params());
            let dock_items = link.as_ref().map(|l| serde_json::Value::Array(l.state().items.lock().unwrap().clone())).unwrap_or_default();
            let title_of = |id: &str| {
                layout_json["tiles"].as_array().into_iter().flatten().chain(layout_json["pinned"].as_array().into_iter().flatten()).find(|t| t["id"] == id).and_then(|t| t["title"].as_str().map(String::from))
            };
            let wins: Vec<serde_json::Value> = win_panels
                .iter()
                .map(|p| {
                    serde_json::json!({ "id": p.window, "title": title_of(&p.window), "focused": layout_json["focused_id"].as_str() == Some(p.window.as_str()),
                        "popup_of": p.popup_of, "size_m": [p.size.0, p.size.1], "source": p.source, "curved": win_curved, "shown": windows_shown })
                })
                .collect();
            let env_mode = format!("{:?}", env.mode());
            ctx.update(|c| {
                c.t_s = now;
                c.dashboard_visible = visible;
                c.env_mode = env_mode;
                c.env_params = env_params;
                c.layout = (*layout_json).clone();
                c.modules = mods;
                c.panels = panels;
                c.dock_items = dock_items;
                c.windows = wins;
                c.stats = stats_now;
            });
            if let (Some(b), false, true) = (&bridge, layout_checked, has_content) {
                match b.monitor_logical_size() {
                    Ok(Some((w, h))) => {
                        layout_checked = true;
                        log::info!("GetLayout: dashboard monitor logical {w}x{h}");
                    }
                    Ok(None) => {}
                    Err(e) => {
                        layout_checked = true;
                        log::warn!("GetLayout failed ({e:#}); mapping with stream size / scale");
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ teardown
    log::info!("main loop left after {:.1} s", start.elapsed().as_secs_f32());
    if let (Some(_), Some(tx), false) = (pressed_by.take(), &pointer_tx, unpressed) {
        let _ = tx.send(InputCmd::Button(1, false));
    }
    if let (Some(_), Some(tx)) = (right_down_by.take(), &pointer_tx) {
        let _ = tx.send(InputCmd::Button(3, false));
    }
    let mut acts = Vec::new();
    for g in &mut gestures {
        g.cancel(&mut acts);
    }
    if !acts.is_empty() {
        if let Some(v) = voice.as_mut() {
            v.cancel();
        }
    }
    if let Some(o) = orbs.as_mut() {
        o.end_grabs();
    }
    drop(team); // ends their processes
    drop(voice.take());
    if let Err(e) = settings.save() {
        log::warn!("[settings] {e:#}");
    }
    audio.shutdown();
    pages.shutdown(); // Restore the patch bay's startup graph and defaults last.
    if let Some(p) = playspace.as_mut() {
        if let Some(t) = p.end_grab() {
            p.save(t);
        }
    }
    if let Some(w) = block_worker.as_mut() {
        w.shutdown(); // unblocks the game
    }
    drop(playspace);
    drop(pointer_tx);
    drop(cmd_tx);
    if let Some((_, reply)) = capture_req.take() {
        reply.send(Err("shutting down".into()));
    }
    // Close the dashboard first: the extension restores windows to the desktop while the
    // virtual monitor still exists, then stops the stream; only then stop our consumer.
    drop(dash);
    // Their programs and memory first.
    drop(files);
    // The local agent has Ollama forget the conversation.
    crate::agent::local::finish(Duration::from_secs(2));
    unsafe {
        device.device_wait_idle()?;
        for (thread, b) in sight_jobs.drain(..) {
            let _ = thread.join();
            b.destroy(&device);
        }
        if let Some(b) = sight_spare.take() {
            b.destroy(&device);
        }
        // OpenVR must release all overlays before the Vulkan images they reference.
        if steamvr { drop(rt.take()); }
        if let Some(s) = stream_ctx.take() {
            s.destroy(&device);
        }
        drop(orbs.take());
        orb_faces.destroy(&device);
        drop(env);
        drop(meshes);
        drop(lasers);
        drop(downsampler);
        drop(ui);
        if let Some(fs) = fake_stream.take() {
            fs.img.destroy(&device);
            fs.staging.destroy(&device);
        }
        drop(compositor);
        windows.destroy(&device);
        mpanels.destroy(&device);
        films.close();
        for c in [env_color, env_depth, laser_color, laser_depth] {
            c.destroy(&device);
        }
        device.destroy_query_pool(query_pool, None);
        device.destroy_fence(fence, None);
        device.destroy_command_pool(cmd_pool, None);
    }
    if let Some(x) = rt.take() {
        drop(x);
        log::info!("XR session destroyed");
    }
    unsafe { vkc.destroy() };
    Ok(())
}

fn fact(x: &Option<Runtime>) -> Factory<'_> {
    match x {
        Some(x) => x.factory(),
        None => Factory::Local,
    }
}

/// Starts a screenshot: compiles the (few) shaders of its offscreen compositor on a thread, so the
/// frame thread does not stall; the render follows in the first frame after they are ready. Refused
/// (and `reply` answered) while another one is pending.
fn start_screenshot(
    job: &mut Option<crate::screenshot::Job>,
    saving: bool,
    hand: usize,
    reply: Option<dev::ReplyTx<Result<String, String>>>,
    shader_dir: Option<PathBuf>,
) -> Result<(), String> {
    if job.is_some() || saving {
        let e = "a screenshot is already in progress".to_string();
        if let Some(r) = reply {
            r.send(Err(e.clone()));
        }
        return Err(e);
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(Ok(shaders::compile_startup(shader_dir.as_deref()).0));
    });
    *job = Some(crate::screenshot::Job { hand, reply, shaders: rx, set: None });
    Ok(())
}

fn finish_shot_failed(job: crate::screenshot::Job, reason: &str, notices: &mut crate::panels::notice::Notices) {
    log::warn!("[screenshot] failed: {reason}");
    notices.set_for(crate::screenshot::NOTICE_KEY, crate::screenshot::failed_notice(reason), Instant::now() + crate::screenshot::NOTICE_FOR);
    if let Some(r) = job.reply {
        r.send(Err(reason.to_string()));
    }
}

/// Back to front: env (Home), window shadows, window quads, module panels, lasers and file objects,
/// the pop-up of a dictation.
#[allow(clippy::too_many_arguments)]
fn build_layers<'a>(
    over_game: bool,
    env_color: &'a Chain,
    env_depth: Option<&'a Chain>,
    laser_color: &'a Chain,
    windows: &'a Windows,
    win_panels: &'a [WinPanel],
    mpanels: &'a ModulePanels,
    orbs: &'a crate::gfx::orb_flat::Faces,
    visible: bool,
    head: Vec3,
) -> Vec<Layer<'a>> {
    let mut ls = Vec::new();
    if !over_game {
        ls.push(Layer::Projection { color: env_color, depth: env_depth, blend: false });
    }
    if visible {
        mpanels.shadow_layers(&mut ls);
        windows.layers(win_panels, &mut ls);
        let main_window = win_panels.iter().find(|p| p.instance == halcyon_proto::windows::WindowInstance::Tile && p.popup_of.is_none());
        mpanels.layers(&mut ls, main_window);
        orbs.layers(&mut ls);
        layers::sort_back_to_front(&mut ls, head);
    }
    ls.push(Layer::Projection { color: laser_color, depth: None, blend: true });
    if visible {
        ls.extend(mpanels.prompt_layer());
    }
    ls
}

/// `--headless`, and until a headset is first tracked: a fixed head at 1.6 m looking down -z, 64 mm
/// IPD, 90 deg FOV.
pub(crate) fn headless_views() -> [xr::View; 2] {
    let a = std::f32::consts::FRAC_PI_4;
    let fov = xr::Fovf { angle_left: -a, angle_right: a, angle_up: a, angle_down: -a };
    [-0.032f32, 0.032].map(|x| xr::View { pose: crate::xr::math::to_posef(Vec3::new(x, 1.6, 0.0), Quat::IDENTITY), fov })
}

/// The picture to draw a window panel from: its own stream, the monitor's (menus, `--direct`) or
/// the `--fake-bridge` test texture.
fn picture_of(p: &WinPanel, stage: &Stage, feeds: Option<&Feeds>, fake: Option<&FakeStream>, logical: (f64, f64), fake_fresh: bool) -> Option<Picture> {
    let layout = stage.confirmed();
    let size = (p.source[2], p.source[3]);
    let from_monitor = halcyon_layout::ExtCapture { node: feeds::MONITOR, x: p.source[0] as f32, y: p.source[1] as f32, width: logical.0 as f32, height: logical.1 as f32 };
    let capture = match layout {
        Some(l) => l.capture_of(&p.window)?,
        None => from_monitor,
    };
    if let Some(f) = fake {
        let e = f.img.extent;
        let rect = feeds::rect_in(&capture, size, (e.width as f32, e.height as f32))?;
        return Some(Picture { image: f.img.image, bgr: false, view: f.img.view, extent: e, rect, fresh: fake_fresh });
    }
    let monitor_px = layout.and_then(|l| l.monitor.as_ref()).map(|m| (m.width * m.scale, m.height * m.scale));
    let ui_scale = layout.and_then(|l| l.monitor.as_ref()).map_or(1.0, |m| m.scale);
    feeds?.source(&capture, size, monitor_px, ui_scale)
}

/// Begins to read the web page in the window at `px`, if `hand` points at no file object.
fn page_at(files: &crate::files::Files, hand: usize, px: Option<(f64, f64)>, layout: &serde_json::Value, text: bool) -> Option<page::Reading> {
    let title = context::window_at(layout, px?)?.1?;
    files.subject(hand).is_none().then(|| page::Reading::begin(&title, text))
}

/// What the local agent gets to see of what `hand` points at: a file object, or the window at
/// `px`, whose picture is taken with this frame.
fn look_at(files: &crate::files::Files, hand: usize, px: Option<(f64, f64)>, page: Option<page::Reading>, want: &mut Option<SightWant>) -> Option<Arc<Sight>> {
    let sight = Arc::new(Sight::default());
    if let Some(subject) = files.subject(hand) {
        sight::look(subject, sight.clone());
    } else {
        *want = Some(SightWant { px: px?, page, sight: sight.clone() });
    }
    Some(sight)
}

fn sight_bytes(p: &Picture) -> u64 {
    p.extent.width as u64 * p.extent.height as u64 * 4
}

fn sight_buffer(vkc: &VkContext, p: &Picture) -> Option<HostBuffer> {
    HostBuffer::new(vkc, sight_bytes(p), vk::BufferUsageFlags::TRANSFER_DST).inspect_err(|e| log::warn!("[agent] no room for a picture: {e:#}")).ok()
}

struct SightWant {
    px: (f64, f64),
    page: Option<page::Reading>,
    sight: Arc<Sight>,
}

/// A window's picture on its way from the graphics card.
struct SightShot {
    buffer: HostBuffer,
    picture: Picture,
    title: Option<String>,
    at: (f32, f32),
    page: Option<page::Reading>,
    sight: Arc<Sight>,
}

impl SightWant {
    /// Copies the picture of the window there. If there is none, the agent hears that.
    unsafe fn record(self, vkc: &VkContext, cmd: vk::CommandBuffer, panels: &[WinPanel], picture: &dyn Fn(&WinPanel) -> Option<Picture>, layout: &serde_json::Value, spare: &mut Option<HostBuffer>) -> Option<SightShot> {
        let title = context::window_at(layout, self.px).and_then(|w| w.1);
        let shot = placement::panel_at_px(panels, self.px).and_then(|i| {
            let picture = picture(&panels[i])?;
            let [x, y, w, h] = panels[i].source;
            // A spare one is never in use: every frame is waited for.
            let buffer = match spare.take() {
                Some(b) if b.size >= sight_bytes(&picture) => b,
                small => {
                    if let Some(b) = small {
                        unsafe { b.destroy(&vkc.device) };
                    }
                    sight_buffer(vkc, &picture)?
                }
            };
            Some((buffer, picture, (((self.px.0 - x) / w.max(1.0)) as f32, ((self.px.1 - y) / h.max(1.0)) as f32)))
        });
        let Some((buffer, picture, at)) = shot else {
            let (page, sight) = (self.page, self.sight);
            std::thread::spawn(move || sight.set(sight::with_page(sight::hidden(title.as_deref()), page.and_then(|p| p.wait()))));
            return None;
        };
        unsafe { crate::gfx::image::record_readback(&vkc.device, cmd, picture.image, 1, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, picture.extent, buffer.buffer) };
        Some(SightShot { buffer, picture, title, at, page: self.page, sight: self.sight })
    }
}

impl SightShot {
    /// The copy is there: a thread makes the agent's picture of it. The buffer has to stay until
    /// that thread is done.
    fn read(self) -> (std::thread::JoinHandle<()>, HostBuffer) {
        let SightShot { buffer, picture, title, at, page, sight } = self;
        let (from, length) = (buffer.ptr as usize, sight_bytes(&picture) as usize);
        let thread = std::thread::spawn(move || {
            let bytes = unsafe { std::slice::from_raw_parts(from as *const u8, length) };
            let seen = sight::window(title.as_deref(), at, &sight::Pixels { bytes, width: picture.extent.width, height: picture.extent.height, bgr: picture.bgr, rect: picture.rect });
            sight.set(sight::with_page(seen, page.and_then(|p| p.wait())));
        });
        (thread, buffer)
    }
}

/// The dmabuf importer and the modifiers it accepts per pixel format.
fn stream_importer(vkc: &VkContext, args: &Args) -> (Importer, stream::Modifiers) {
    if !vkc.dmabuf_ok {
        log::warn!("[stream] the device lacks the dmabuf import extensions; the stream will fail");
    }
    let importer = Importer::new(vkc);
    let mut mods = stream::Modifiers::new();
    for f in PixFmt::ALL {
        mods.insert(f, importer.importable_modifiers(f.vk(), args.size));
    }
    (importer, mods)
}

/// The `--fake-bridge` stream: the test texture and its upload buffer.
struct FakeStream {
    img: GpuImage,
    staging: HostBuffer,
    generation: u64,
}

/// Staging buffer -> image, left in SHADER_READ_ONLY for the window filter.
unsafe fn record_upload(d: &ash::Device, cmd: vk::CommandBuffer, fs: &FakeStream) {
    let r = range(vk::ImageAspectFlags::COLOR, 1);
    let to_dst = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .src_access_mask(vk::AccessFlags2::MEMORY_READ)
        .dst_stage_mask(vk::PipelineStageFlags2::COPY)
        .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .old_layout(vk::ImageLayout::UNDEFINED)
        .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
        .image(fs.img.image)
        .subresource_range(r)];
    let to_read = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COPY)
        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::FRAGMENT_SHADER)
        .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ)
        .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        .image(fs.img.image)
        .subresource_range(r)];
    unsafe {
        d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&to_dst));
        d.cmd_copy_buffer_to_image(
            cmd,
            fs.staging.buffer,
            fs.img.image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &[vk::BufferImageCopy {
                image_subresource: vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, base_array_layer: 0, layer_count: 1 },
                image_extent: vk::Extent3D { width: fs.img.extent.width, height: fs.img.extent.height, depth: 1 },
                ..Default::default()
            }],
        );
        d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&to_read));
    }
}

/// The window placement used while no module provides one: halcyon-layout on the extension's
/// layout, or the whole monitor in `--direct`.
fn built_in_layout(link: Option<&Link>, args: &Args, logical: (f64, f64)) -> WindowLayout {
    match link {
        Some(l) => {
            let v = l.state().layout.lock().unwrap().clone();
            match serde_json::from_value::<halcyon_layout::ExtLayout>(v) {
                Ok(ext) => placement::default_layout(&ext, args.distance, true),
                Err(_) => WindowLayout::default(),
            }
        }
        None if args.direct => placement::whole_monitor(logical, args.corner_radius),
        None => WindowLayout::default(),
    }
}

/// The theme TOML (empty = halcyon-ui's built-in theme).
fn read_theme(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| {
        log::warn!("[ui] theme {}: {e}; using the built-in theme", path.display());
        String::new()
    })
}

/// The theme with its glass for the chosen sky. A broken file is passed on as it is: the
/// modules reject it and keep the theme they have.
fn theme_for_sky(file: &str, afterglow: bool) -> String {
    halcyon_ui::theme::for_sky(file, if afterglow { "afterglow" } else { "aurora" }).unwrap_or_else(|e| {
        log::warn!("[ui] theme: {e}");
        file.to_string()
    })
}

fn dashboard_curve_radius(theme_text: &str, supported: bool) -> f32 {
    if !supported {
        return 0.0;
    }
    let theme = halcyon_ui::Theme::default().parse_over(theme_text).unwrap_or_default();
    let radius = theme.dim("dashboard.curve_radius_m");
    if radius > 0.0 { radius.clamp(2.0, 100.0) } else { 0.0 }
}

/// How long a one-shot failure notice stays up.
const NOTICE_SECS: Duration = Duration::from_secs(10);

/// Voice settings from the command line; `None` when voice is off or the model is missing.
fn make_voice(args: &Args, size: halcyon_voice::models::ModelSize) -> Option<VoiceCtl> {
    if args.fake_voice {
        log::info!("[voice] --fake-voice: scripted recogniser");
        return Some(VoiceCtl::fake("make the sky a bit dimmer please"));
    }
    if !args.voice {
        return None;
    }
    voice_config(args, size).map(VoiceCtl::new)
}

/// The speech models to load now: `--voice-model`, else the file for `size` (or another known
/// size that is installed). With no main model at all, the English live-text model alone
/// serves as the main one, so dictation can start while the main model downloads. `None`: no
/// model file to load.
fn voice_config(args: &Args, size: halcyon_voice::models::ModelSize) -> Option<halcyon_voice::VoiceConfig> {
    let dir = halcyon_voice::models_dir();
    let mut cfg = halcyon_voice::VoiceConfig::default();
    cfg.model_path = args.voice_model.clone().unwrap_or_else(|| halcyon_voice::models::resolve_main_model(&dir, size));
    match &args.voice_partial_model {
        Some(p) => cfg.partial_model = p.clone(),
        None => {
            if cfg.partial_model.as_ref().is_some_and(|p| !p.is_file()) {
                log::warn!("[voice] partial model missing; partials use the main model");
                cfg.partial_model = None;
            }
        }
    }
    if let Some(s) = &args.voice_source {
        cfg.source = Some(s.clone());
    }
    if args.voice_cpu {
        cfg.device = halcyon_voice::Device::Cpu;
    }
    cfg.language = args.voice_lang.clone();
    if let Some(secs) = args.voice_unload {
        cfg.unload_after = (secs > 0).then(|| Duration::from_secs(secs));
    }
    if !cfg.model_path.is_file() {
        match cfg.partial_model.take().filter(|p| p.is_file() && args.voice_model.is_none()) {
            Some(p) => {
                log::warn!("[voice] no main model in {}: dictation runs on {} (English only) for now", dir.display(), p.display());
                cfg.model_path = p;
            }
            None => {
                log::error!("[voice] model {} not found: voice is OFF (Halcyon offers to download it, see the README)", cfg.model_path.display());
                return None;
            }
        }
    }
    Some(cfg)
}

/// Where a voice gesture's text will go: the window id to focus (a popup's parent) and the
/// widget label ("Files — ~/Documents", "Calculator", a Halcyon element, ...).
fn describe_target(
    t: Target,
    link: Option<&Link>,
    layout: &serde_json::Value,
    panels: &[WinPanel],
    all: &[WinPanel],
    modules: &HashMap<u32, String>,
    element: &dyn Fn(Key, (f32, f32)) -> Option<String>,
) -> (Option<String>, String) {
    match t {
        Target::Window { x, y } => {
            let Some(i) = placement::panel_at_px(panels, (x, y)) else { return (None, "Nothing under the laser".into()) };
            let id = all[i].popup_of.clone().unwrap_or_else(|| all[i].window.clone());
            let item = link.and_then(|l| l.state().items.lock().unwrap().iter().find(|it| it["id"].as_str() == Some(id.as_str())).cloned());
            let name = item.as_ref().and_then(|it| it["name"].as_str()).unwrap_or("");
            let title = layout["tiles"].as_array().into_iter().flatten().chain(layout["pinned"].as_array().into_iter().flatten()).find(|w| w["id"].as_str() == Some(id.as_str())).and_then(|w| w["title"].as_str()).or_else(|| item.as_ref().and_then(|it| it["title"].as_str())).unwrap_or("");
            let label = match (name.is_empty(), title.is_empty()) {
                (false, false) if title.starts_with(name) || name == title => title.to_string(),
                (false, false) => format!("{name} — {title}"),
                (false, true) => name.to_string(),
                (true, false) => title.to_string(),
                _ => id.clone(),
            };
            (Some(id), label)
        }
        Target::Panel { module, panel, x, y } => {
            let name = modules.get(&module).cloned().unwrap_or_default();
            let label = element((halcyon_proto::ModuleId(module), halcyon_proto::PanelId(panel)), (x, y)).unwrap_or(name);
            (None, label)
        }
        Target::Name(_) | Target::Sheet { .. } | Target::Nothing => (None, "Nothing under the laser".into()),
    }
}

/// The agent (its process starts on the first request). `--agent-model` is for the one selected
/// at start (`at_start`): the others would not know the model.
fn make_agent(args: &Args, backend: Backend, at_start: bool, local_model: Option<&str>) -> Agent {
    let a = Agent::new(AgentCfg {
        fake: args.fake_agent.then(|| args.agent_script.clone()),
        backend,
        effort: args.agent_effort.clone(),
        binary: match backend { Backend::Codex => args.codex.clone(), Backend::Claude => args.claude.clone(), Backend::Gemini | Backend::Qwen | Backend::Local => None },
        cwd: args.agent_cwd.clone(),
        allowed_tools: args.agent_allow.clone(),
        model: if backend == Backend::Local { local_model.map(Into::into) } else { args.agent_model.clone().filter(|_| at_start) },
    });
    log::info!("[agent] {}", if args.fake_agent { format!("fake: replaying {}", args.agent_script.display()) } else { format!("{:?} headless on the first voice request", backend) });
    a
}

/// The capability a `CommandKind::Host` call needs: its namespace (`audio.node_volume` -> "audio").
fn host_capability(name: &str) -> Capability {
    Capability::Other(name.split('.').next().unwrap_or_default().into())
}

/// `CommandKind::Host` calls from modules.
fn host_call(name: &str, args_json: &str, team: &mut Team) -> Result<String, String> {
    let v: serde_json::Value = serde_json::from_str(args_json).map_err(|e| e.to_string())?;
    let whose: Backend = v["agent"].as_str().ok_or("missing agent")?.parse()?;
    match name {
        "agent.stop" => team.stop(whose),
        "agent.forget" => team.get_mut(whose).ok_or("the agent is off")?.forget(),
        "agent.approve" => {
            let id = v["id"].as_str().ok_or("missing id")?;
            team.get_mut(whose).ok_or("the agent is off")?.answer(id, v["allow"].as_bool().unwrap_or(false));
        }
        _ => return Err(format!("unknown host call {name}")),
    }
    Ok(String::new())
}

/// `halcyonctl voice ...` (see dev/mod.rs).
#[allow(clippy::too_many_arguments)]
fn dev_voice(
    action: &str,
    arg: &str,
    actions: &mut Vec<(usize, Action)>,
    voice: &mut Option<VoiceCtl>,
    team: &mut Team,
    ctx: &Recorder,
    haptics: &Haptics,
    orbs: Option<&Orbs>,
) -> Result<String, String> {
    match action {
        "dictate-start" => actions.push((1, Action::DictateStart)),
        "dictate-stop" => actions.push((1, Action::DictateStop)),
        "agent-start" => actions.push((1, Action::AgentStart)),
        "agent-stop" => actions.push((1, Action::AgentStop)),
        "cancel" => voice.as_mut().ok_or("voice is off")?.cancel(),
        "stop" => team.stop(team.selected().ok_or("no agent is on")?),
        "forget" => team.current().ok_or("no agent is on")?.forget(),
        "select" => {
            if !team.select(arg.parse()?) {
                return Err(format!("{arg} is off"));
            }
        }
        "phrase" => voice.as_mut().ok_or("voice is off")?.set_fake_phrase(arg),
        "say" => {
            let snap = ctx.snapshot("halcyonctl say");
            let whose = team.selected().ok_or("no agent is on")?;
            let _ = team.ask(whose, arg, &ctx.compact_snapshot(snap).unwrap_or_default());
        }
        "approve" | "deny" => {
            let a = team.current().ok_or("no agent is on")?;
            let id = if arg.is_empty() || arg == "any" {
                a.bubbles.iter().find(|b| b.kind == crate::agent::BubbleKind::Approval && b.resolved.is_none()).and_then(|b| b.request_id.clone()).ok_or("no pending approval")?
            } else {
                arg.to_string()
            };
            a.answer(&id, action == "approve");
        }
        "state" => {}
        other => return Err(format!("unknown voice action {other:?}")),
    }
    Ok(serde_json::json!({
        "voice": voice.as_ref().map(|v| serde_json::json!({ "phase": v.phase_name(), "ready": v.ready, "recording": v.active(), "fake": v.is_fake() })),
        "agents": team.to_json()["agents"],
        "talking_to": team.selected(),
        "orbs": orbs.map(|all| all.iter().map(|o| serde_json::json!({ "agent": o.backend, "offset": [o.offset.x, o.offset.y, o.offset.z], "state": o.last_state })).collect::<Vec<_>>()),
        "haptics_requested": haptics.requested,
        "sounds_requested": haptics.sound.requested,
    })
    .to_string())
}

/// Unix seconds and the local UTC offset.
fn wall_clock() -> (i64, i32) {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let tt = t as libc::time_t;
    let off = if unsafe { libc::localtime_r(&tt, &mut tm) }.is_null() { 0 } else { tm.tm_gmtoff as i32 };
    (t, off)
}

fn wire_color(node: crate::files::Node) -> Vec3 {
    match node {
        crate::files::Node::Copy => LASER_AMBER_HIT.truncate(),
        crate::files::Node::Move | crate::files::Node::Contents => WIRE_RED,
        crate::files::Node::Input(_) | crate::files::Node::Output | crate::files::Node::Shot => WIRE_CYAN,
    }
}

/// `--aim-at` / `halcyonctl aim` targets.
#[derive(Debug, PartialEq)]
enum Aim {
    Dock(f32, f32),
    /// Panel P of the dock's module (the keyboard button is 2, the keyboard 3).
    Panel(u32, f32, f32),
    Win(usize, f64, f64),
    /// From the anchor, m.
    At(f32, f32, f32),
    /// The Nth file object, or a file in view of it.
    File(usize, Option<usize>),
    Node(usize, crate::files::Node),
    /// A button on it, if it is a gizmo.
    Button(usize, usize),
    /// A place in the picture of a crop gizmo, in parts of its width and height.
    Crop(usize, f32, f32),
    /// The button of a bar in the stack above it.
    Bar(usize, usize),
    /// Its three-dot button (true: its settings button), or an item of its open menu (true: of the
    /// second panel).
    Menu(usize, bool, Option<usize>),
}

fn parse_aim(t: &str) -> Result<Aim, String> {
    let bad = || format!("bad aim target {t:?} (dock:X,Y | panel:P,X,Y | win:N,X,Y | at:X,Y,Z | file:N[,TILE] | node:N | move:N | contents:N | in:N,INPUT | out:N | button:N,BUTTON | crop:N,X,Y | bar:N,BAR | dots:N | settings:N | menu:N,ITEM | answer:N,BUTTON | default)");
    let (kind, rest) = t.split_once(':').ok_or_else(bad)?;
    let n: Vec<f64> = rest.split(',').map(|v| v.trim().parse::<f64>()).collect::<Result<_, _>>().map_err(|_| bad())?;
    match (kind, n.as_slice()) {
        ("dock", [x, y]) => Ok(Aim::Dock(*x as f32, *y as f32)),
        ("panel", [p, x, y]) if *p >= 0.0 => Ok(Aim::Panel(*p as u32, *x as f32, *y as f32)),
        ("at", [x, y, z]) => Ok(Aim::At(*x as f32, *y as f32, *z as f32)),
        ("file", [n]) if *n >= 0.0 => Ok(Aim::File(*n as usize, None)),
        ("file", [n, t]) if *n >= 0.0 && *t >= 0.0 => Ok(Aim::File(*n as usize, Some(*t as usize))),
        ("node", [n]) if *n >= 0.0 => Ok(Aim::Node(*n as usize, crate::files::Node::Copy)),
        ("move", [n]) if *n >= 0.0 => Ok(Aim::Node(*n as usize, crate::files::Node::Move)),
        ("contents", [n]) if *n >= 0.0 => Ok(Aim::Node(*n as usize, crate::files::Node::Contents)),
        ("in", [n, i]) if *n >= 0.0 && *i >= 0.0 => Ok(Aim::Node(*n as usize, crate::files::Node::Input(*i as usize))),
        ("out", [n]) if *n >= 0.0 => Ok(Aim::Node(*n as usize, crate::files::Node::Output)),
        ("button", [n, i]) if *n >= 0.0 && *i >= 0.0 => Ok(Aim::Button(*n as usize, *i as usize)),
        ("crop", [n, x, y]) if *n >= 0.0 => Ok(Aim::Crop(*n as usize, *x as f32, *y as f32)),
        ("bar", [n, i]) if *n >= 0.0 && *i >= 0.0 => Ok(Aim::Bar(*n as usize, *i as usize)),
        ("dots", [n]) if *n >= 0.0 => Ok(Aim::Menu(*n as usize, false, None)),
        ("settings", [n]) if *n >= 0.0 => Ok(Aim::Menu(*n as usize, true, None)),
        (kind @ ("menu" | "answer"), [n, i]) if *n >= 0.0 && *i >= 0.0 => Ok(Aim::Menu(*n as usize, kind == "answer", Some(*i as usize))),
        ("win", [i, x, y]) if *i >= 0.0 => Ok(Aim::Win(*i as usize, *x, *y)),
        _ => Err(bad()),
    }
}

/// `ResizeWindow(id, w, h)` on the command worker, fire and forget.
fn send_resize(cmd_tx: Option<&mpsc::Sender<CommandReq>>, window: &str, w: i32, h: i32) {
    let Some(tx) = cmd_tx else {
        log::warn!("[resize] no GNOME extension: cannot resize {window}");
        return;
    };
    let args_json = serde_json::json!([window, w, h]).to_string();
    log::info!("[resize] ResizeWindow({args_json})");
    let _ = tx.send(CommandReq { module: halcyon_proto::ModuleId(u32::MAX), id: halcyon_proto::CommandId(0), method: "ResizeWindow".into(), args_json });
}

/// A bridge command from the host itself (window buttons): predicts its layout change, then
/// sends it on the command worker (fire and forget, in order).
fn send_bridge(cmd_tx: Option<&mpsc::Sender<CommandReq>>, stage: &mut Stage, now: f64, method: &'static str, args_json: &str) {
    let Some(tx) = cmd_tx else {
        log::warn!("[buttons] no GNOME extension: cannot send {method}");
        return;
    };
    log::info!("[buttons] {method}({args_json})");
    stage.note_command(now, method, args_json);
    let _ = tx.send(CommandReq { module: halcyon_proto::ModuleId(u32::MAX), id: halcyon_proto::CommandId(0), method: method.into(), args_json: args_json.to_owned() });
}

/// Carries out what the window grip gestures ask for: `SetPin` on the extension (in order, on
/// the command worker; the result goes nowhere) and haptic cues.
/// Border key of the empty side slot shown while a window is carried (not a window's panel).
const SIDE_SLOT_KEY: &str = "side-slot|";
const OCCUPIED_SLOT_KEY: &str = "occupied-slot|";
const HOME_SLOT_KEY: &str = "home-slot|";
const MAIN_SLOT_KEY: &str = "main-slot|";

fn window_grab_actions(acts: Vec<window_grab::Action>, cmd_tx: Option<&mpsc::Sender<CommandReq>>, haptics: &mut Haptics, stage: &mut Stage, now: f64) {
    for a in acts {
        match a {
            window_grab::Action::SetPin { window, mode } => match cmd_tx {
                Some(tx) => {
                    let args_json = serde_json::json!([window, mode]).to_string();
                    log::info!("[window-grab] SetPin({args_json})");
                    stage.note_command(now, "SetPin", &args_json);
                    let _ = tx.send(CommandReq { module: halcyon_proto::ModuleId(u32::MAX), id: halcyon_proto::CommandId(0), method: "SetPin".into(), args_json });
                }
                None => log::warn!("[window-grab] no GNOME extension: cannot pin {window} ({mode:?})"),
            },
            window_grab::Action::Lock { window, slot } => {
                let args_json = serde_json::json!([window, slot]).to_string();
                send_bridge(cmd_tx, stage, now, "LockWindow", &args_json);
            }
            window_grab::Action::Hover(h) => haptics.pulse(h, Haptic::Hover),
            window_grab::Action::Click(h) => haptics.pulse(h, Haptic::Click),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aim_targets() {
        assert_eq!(parse_aim("dock:120,50"), Ok(Aim::Dock(120.0, 50.0)));
        assert_eq!(parse_aim("win:1,500.5,300"), Ok(Aim::Win(1, 500.5, 300.0)));
        assert_eq!((parse_aim("dots:0"), parse_aim("answer:0,1")), (Ok(Aim::Menu(0, false, None)), Ok(Aim::Menu(0, true, Some(1)))));
        assert!(parse_aim("win:1,2").is_err() && parse_aim("x").is_err());
    }

    #[test]
    fn clock_is_sane() {
        let (t, off) = wall_clock();
        assert!(t > 1_700_000_000 && off.abs() <= 14 * 3600);
    }
}
