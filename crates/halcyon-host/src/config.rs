//! Command line. Defaults are the spike's (PLAN 4, 6.4): 1.2 m, holds 200/250 ms, 4 deg drag,
//! no smoothing, Mitchell, oversample 1.25, corner radius 8.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use halcyon_proto::Capability;

use crate::gfx::filter::Kernel;
use crate::modules::ModuleSpec;

pub const USAGE: &str = "\
halcyon-host [options]
  --direct               Mutter ScreenCast RecordVirtual (1920x1080, scale 1); no extension, no input
  --no-stream            XR without a dashboard stream (no extension, no Mutter): env, lasers, module panels
  --runtime auto|openxr|openvr  VR backend (default auto, overrides HALCYON_RUNTIME)
  --headless             no VR runtime: standalone Vulkan, fixed head, no stream (dev control + modules only)
  --show APP_ID          ask the extension to show an app once the stream runs
  --size WxH  --scale S  --stream-fps N
  --distance M           anchor distance in front of the head (1.2)
  --width-m M            dashboard monitor width in metres (1.6)
  --seconds N            quit after N seconds
  --hold-press-ms N (200) --hold-release-ms N (250) --drag-deg D (4)
  --smooth  --one-euro MINCUT,BETA
  --filter KERNEL  --oversample X (1.25)  --corner-radius PX (8)
  --env-dir DIR          laid out like crates/halcyon-env (shaders/, env-params.toml), watched
  --shader-dir DIR       host shader overrides, watched (default: the crate's shaders/ if present)
  --headless-bridge      --headless with the desktop's bridge and its window streams (for tests in a private GNOME or KWin)
  --fake-bridge          no GNOME: canned app list, emulated tiling, a test texture as the stream
  --theme FILE           halcyon-ui theme TOML, watched (default: halcyon-ui's Halcyon Float)
  --module NAME=PATH     load a wasm module (repeatable); default: the dashboard module
                         (crates/halcyon-host/modules/dashboard, built for wasm32)
  --no-modules
  --module-deadline-ms N CPU limit per module call (250)
  --block-game-input     block the game's controller input while you point at Halcyon (default on)
  --no-block-game-input  never block the game's input (this session)
  --no-web-covers        never load album covers from the web (this session)
  --no-system-buttons-ext
  --no-voice             do not load the speech model (B hold only logs)
  --voice-unload SECS    the speech model is loaded when you dictate and freed after so long without (300);
                         0 loads it at the start and keeps it
  --voice-model FILE  --voice-partial-model FILE|none  --voice-source NAME  --voice-cpu  --voice-lang CODE
  --fake-voice           scripted recogniser (no microphone, no model); `halcyonctl voice ...` drives it
  --no-agent             no in-VR agent this session (voice dictation only); else settings.toml decides
  --fake-agent           replay testdata/fake-agent.jsonl instead of running an agent (no usage)
  --agent-script FILE    with --fake-agent: another recorded stream
  --agent NAME           codex (ChatGPT login), claude, gemini, qwen or local (a model of Ollama on this computer), the one to talk to in this session (default: settings.toml, else codex)
  --codex PATH           the `codex` binary (default: PATH)
  --agents LIST          which agents are on for this session, such as codex,claude (default: settings.toml)
  --agent-effort E       Codex reasoning effort (default medium)
  --claude PATH          the `claude` binary (default: PATH, else the newest ~/.config/Claude/claude-code/*/*/claude)
  --agent-allow LIST     claude only: tools allowed without asking (default: read/search, cargo, read-only git, halcyonctl)
  --agent-model M        for the agent selected at start (codex default gpt-6.2-sol; local: a name from `ollama list`)
  --agent-cwd DIR        (default cwd: the Halcyon repo)
  --no-orb  --orb-dir DIR   the orb (default: crates/halcyon-orb, whose theme and shaders are watched)
  --no-haptics  --no-hover-haptics  --haptic-hover S,MS  --haptic-click S,MS  --haptic-scale X
  --no-sounds | --sounds UI sounds through PipeWire (default: settings.toml; off with --headless / --fake-aim)
  --sound-volume X       master gain of the UI sounds (0.5)
  --no-hover-sound  --no-click-sound  --no-key-sounds
  --no-keyboard-auto     show the dashboard keyboard only when opened by hand
  --sound-hover G  --sound-click G  --sound-key G   per-sound gain (1, range 0..2)
                         (--no-agent, --agent, --no-sounds/--sounds, --no-key-sounds and --no-hover-haptics
                         override $XDG_CONFIG_HOME/halcyon/settings.toml for the session)
  --fake-aim             self-test: fixed right-hand ray towards the dashboard
  --aim-at TARGET        with --fake-aim: aim at `dock:X,Y` (dock panel px) or `win:N,X,Y`
                         (window panel N, monitor px); changeable with halcyonctl
";

pub struct Args {
    pub runtime: crate::runtime::select::Request,
    pub direct: bool,
    pub headless: bool,
    pub headless_bridge: bool,
    pub no_stream: bool,
    pub show: Option<String>,
    pub size: (u32, u32),
    pub scale: f64,
    pub stream_fps: u32,
    pub distance: f32,
    pub width_m: f32,
    pub seconds: Option<f32>,
    pub system_buttons_ext: bool,
    pub fake_aim: bool,
    pub hold_press_ms: u64,
    pub hold_release_ms: u64,
    pub drag_deg: f32,
    pub one_euro: (f64, f64),
    pub smooth: bool,
    pub kernel: Kernel,
    pub oversample: f32,
    pub corner_radius: f32,
    pub env_dir: PathBuf,
    pub shader_dir: Option<PathBuf>,
    pub modules: Vec<ModuleSpec>,
    pub module_deadline_ms: u64,
    pub fake_bridge: bool,
    pub theme: PathBuf,
    pub aim_at: Option<String>,
    pub voice: bool,
    pub fake_voice: bool,
    pub voice_model: Option<PathBuf>,
    pub voice_partial_model: Option<Option<PathBuf>>,
    pub voice_source: Option<String>,
    pub voice_cpu: bool,
    pub voice_unload: Option<u64>,
    pub voice_lang: Option<String>,
    pub agent: bool,
    pub fake_agent: bool,
    pub agent_script: PathBuf,
    pub claude: Option<PathBuf>,
    pub codex: Option<PathBuf>,
    pub agent_effort: Option<String>,
    pub agent_allow: String,
    pub agent_model: Option<String>,
    pub agent_cwd: PathBuf,
    pub orb: bool,
    pub orb_dir: PathBuf,
    pub haptics: crate::haptics::HapticCfg,
    pub sound: crate::sound::SoundCfg,
    /// Command-line overrides of the persistent settings (panels/settings.rs).
    pub overrides: crate::panels::settings::Overrides,
    pub keyboard_auto: bool,
}

pub fn repo_root() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

pub fn agent_wasm() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/host/wasm32-unknown-unknown/release/halcyon_mod_agent.wasm"))
}

pub fn dashboard_wasm() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/host/wasm32-unknown-unknown/release/halcyon_mod_dashboard.wasm"))
}

/// What a module may do: the dashboard module gets the bridge and window placement.
pub fn grants_for(name: &str) -> Vec<Capability> {
    // Texts for the control legend.
    let hints = Capability::Other("hints".into());
    match name {
        "dashboard" => vec![
            Capability::Bridge,
            Capability::Windows,
            Capability::Settings,
            Capability::Other("audio".into()),
            Capability::Other("games".into()),
            Capability::Other("gizmos".into()),
            Capability::Other("models".into()),
            Capability::Other("files".into()),
            Capability::Other("anchor".into()),
            Capability::Other("system".into()),
            Capability::Other("apps".into()),
            Capability::Other("media".into()),
            hints,
        ],
        "agent" => vec![Capability::Settings, Capability::Other("agent".into()), hints],
        _ => vec![Capability::Settings, hints],
    }
}

pub fn parse() -> Result<Args> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let direct = raw.iter().any(|a| a == "--direct");
    let repo_shaders = crate::gfx::shaders::repo_dir();
    let mut runtime = std::env::var("HALCYON_RUNTIME").unwrap_or_else(|_| "auto".into());
    let mut a = Args {
        runtime: crate::runtime::select::Request::Auto,
        direct,
        headless: false,
        headless_bridge: false,
        no_stream: false,
        show: None,
        // FEATURES 1.5: the GNOME scale is applied to this physical stream size.
        size: if direct { (1920, 1080) } else { (3840, 2160) },
        scale: if direct { 1.0 } else { 2.5 },
        stream_fps: 60,
        distance: 1.2,
        width_m: 1.6,
        seconds: None,
        system_buttons_ext: true,
        fake_aim: false,
        hold_press_ms: 200,
        hold_release_ms: 250,
        drag_deg: 4.0,
        one_euro: (1.0, 10.0),
        smooth: false,
        kernel: Kernel::Mitchell,
        oversample: 1.25,
        corner_radius: 8.0,
        env_dir: PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../halcyon-env")),
        shader_dir: repo_shaders.is_dir().then_some(repo_shaders),
        modules: Vec::new(),
        module_deadline_ms: 250,
        fake_bridge: false,
        theme: PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../halcyon-ui/themes/halcyon-float.toml")),
        aim_at: None,
        voice: true,
        fake_voice: false,
        voice_model: None,
        voice_partial_model: None,
        voice_source: None,
        voice_cpu: false,
        voice_unload: None,
        voice_lang: None,
        agent: true,
        fake_agent: false,
        agent_script: PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/fake-agent.jsonl")),
        claude: None,
        codex: None,
        agent_effort: None,
        agent_allow: crate::agent::proc::DEFAULT_ALLOWED.into(),
        agent_model: None,
        agent_cwd: std::fs::canonicalize(repo_root()).unwrap_or_else(|_| repo_root()),
        orb: true,
        orb_dir: PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../halcyon-orb")),
        haptics: Default::default(),
        sound: Default::default(),
        overrides: Default::default(),
        keyboard_auto: true,
    };
    let mut sounds: Option<bool> = None;
    let mut no_modules = false;
    let explicit_scale = raw.iter().any(|arg| arg == "--scale");
    let mut it = raw.into_iter();
    while let Some(arg) = it.next() {
        let mut val = |n: &str| it.next().with_context(|| format!("{arg} needs {n}"));
        match arg.as_str() {
            // SteamVR passes one empty argument when it starts an app that has none in its manifest.
            "" => {}
            "--runtime" => runtime = val("auto|openxr|openvr")?,
            "--direct" => {}
            "--headless" => a.headless = true,
            "--headless-bridge" => {
                a.headless = true;
                a.headless_bridge = true;
            }
            "--no-stream" => a.no_stream = true,
            "--show" => a.show = Some(val("APP_ID")?),
            "--size" => {
                let s = val("WxH")?;
                let (w, h) = s.split_once('x').context("--size WxH")?;
                a.size = (w.parse()?, h.parse()?);
            }
            "--scale" => a.scale = val("S")?.parse()?,
            "--stream-fps" => a.stream_fps = val("N")?.parse()?,
            "--distance" => a.distance = val("M")?.parse()?,
            "--width-m" => a.width_m = val("M")?.parse()?,
            "--seconds" => a.seconds = Some(val("N")?.parse()?),
            "--no-system-buttons-ext" => a.system_buttons_ext = false,
            "--fake-aim" => a.fake_aim = true,
            "--hold-press-ms" => a.hold_press_ms = val("N")?.parse()?,
            "--hold-release-ms" => a.hold_release_ms = val("N")?.parse()?,
            "--drag-deg" => a.drag_deg = val("D")?.parse()?,
            "--one-euro" => {
                let v = val("MINCUT,BETA")?;
                let (m, b) = v.split_once(',').context("--one-euro MINCUT,BETA")?;
                a.one_euro = (m.parse()?, b.parse()?);
                a.smooth = true;
            }
            "--smooth" => a.smooth = true,
            "--filter" => a.kernel = Kernel::parse(&val("KERNEL")?)?,
            "--oversample" => a.oversample = val("X")?.parse()?,
            "--corner-radius" => a.corner_radius = val("PX")?.parse()?,
            "--env-dir" => a.env_dir = val("DIR")?.into(),
            "--shader-dir" => a.shader_dir = Some(val("DIR")?.into()),
            "--module" => {
                let v = val("NAME=PATH")?;
                let (n, p) = v.split_once('=').context("--module NAME=PATH")?;
                a.modules.push(ModuleSpec { name: n.into(), path: p.into(), grants: grants_for(n) });
            }
            "--no-modules" => no_modules = true,
            "--module-deadline-ms" => a.module_deadline_ms = val("N")?.parse()?,
            "--block-game-input" => a.overrides.block_game_input = Some(true),
            "--no-block-game-input" => a.overrides.block_game_input = Some(false),
            "--no-web-covers" => a.overrides.web_covers = Some(false),
            "--fake-bridge" => a.fake_bridge = true,
            "--theme" => a.theme = val("FILE")?.into(),
            "--aim-at" => a.aim_at = Some(val("TARGET")?),
            "--no-voice" => a.voice = false,
            "--voice-model" => a.voice_model = Some(val("FILE")?.into()),
            "--voice-partial-model" => {
                let v = val("FILE|none")?;
                a.voice_partial_model = Some((v != "none").then(|| v.into()));
            }
            "--voice-source" => a.voice_source = Some(val("NAME")?),
            "--voice-cpu" => a.voice_cpu = true,
            "--voice-unload" => a.voice_unload = Some(val("SECS")?.parse()?),
            "--voice-lang" => a.voice_lang = Some(val("CODE")?),
            "--fake-voice" => a.fake_voice = true,
            "--no-agent" => {
                a.agent = false;
                a.overrides.agents_on = Some(Default::default());
            }
            "--fake-agent" => a.fake_agent = true,
            "--agent-script" => a.agent_script = val("FILE")?.into(),
            "--agent" => a.overrides.agent_backend = Some(val("codex|claude|gemini|qwen|local")?.parse().map_err(anyhow::Error::msg)?),
            "--codex" => a.codex = Some(val("PATH")?.into()),
            "--agents" => a.overrides.agents_on = Some(val("LIST")?.split(',').map(str::parse).collect::<Result<_, String>>().map_err(anyhow::Error::msg)?),
            "--agent-effort" => a.agent_effort = Some(val("E")?),
            "--claude" => a.claude = Some(val("PATH")?.into()),
            "--agent-allow" => a.agent_allow = val("LIST")?,
            "--agent-model" => a.agent_model = Some(val("M")?),
            "--agent-cwd" => a.agent_cwd = val("DIR")?.into(),
            "--no-orb" => a.orb = false,
            "--orb-dir" => a.orb_dir = val("DIR")?.into(),
            "--no-haptics" => a.haptics.enabled = false,
            "--no-hover-haptics" => a.overrides.hover_haptics = Some(false),
            "--haptic-hover" => a.haptics.hover = crate::haptics::parse_pulse(&val("S,MS")?).map_err(anyhow::Error::msg)?,
            "--haptic-click" => a.haptics.click = crate::haptics::parse_pulse(&val("S,MS")?).map_err(anyhow::Error::msg)?,
            "--haptic-scale" => a.haptics.scale = val("X")?.parse()?,
            "--no-sounds" => sounds = Some(false),
            "--sounds" => sounds = Some(true),
            "--sound-volume" => a.sound.volume = crate::sound::parse_gain(&val("X")?).map_err(anyhow::Error::msg)?,
            "--no-hover-sound" => a.sound.hover_enabled = false,
            "--no-click-sound" => a.sound.click_enabled = false,
            "--no-key-sounds" => a.overrides.key_sounds = Some(false),
            "--no-volume-panel" => {} // Accepted for existing launch commands.
            "--no-keyboard-auto" => a.keyboard_auto = false,
            "--sound-hover" => a.sound.hover = crate::sound::parse_gain(&val("G")?).map_err(anyhow::Error::msg)?,
            "--sound-click" => a.sound.click = crate::sound::parse_gain(&val("G")?).map_err(anyhow::Error::msg)?,
            "--sound-key" => a.sound.key = crate::sound::parse_gain(&val("G")?).map_err(anyhow::Error::msg)?,
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            other => bail!("unknown argument {other}\n{USAGE}"),
        }
    }
    a.runtime = runtime.parse()?;
    if !a.direct && !a.fake_bridge && !a.headless && !a.no_stream && !explicit_scale {
        match crate::panels::dashboard_settings::load_ui_scale() {
            Ok(Some(value)) => a.scale = value,
            Ok(None) => {}
            Err(e) => log::warn!("loading dashboard UI scale: {e:#}"),
        }
    }
    // Self-tests (no headset, or a fixed aim) stay silent unless asked.
    // The settings file decides unless a flag (or a self-test mode) does.
    a.overrides.sounds = sounds.or((a.headless || a.fake_aim).then_some(false));
    // Replaying a recorded agent stream is a test of the agent: it runs whatever the file says.
    if a.fake_agent && a.overrides.agents_on.is_none() {
        a.overrides.agents_on = Some([a.overrides.agent_backend.unwrap_or_default()].into_iter().collect());
    }
    if a.direct && a.show.is_some() {
        bail!("--show needs the extension path (not --direct)");
    }
    if a.fake_bridge && (a.direct || a.no_stream) {
        bail!("--fake-bridge replaces the extension; it does not combine with --direct / --no-stream");
    }
    if no_modules {
        a.modules.clear();
    } else if a.modules.is_empty() {
        a.modules.push(ModuleSpec { name: "dashboard".into(), path: dashboard_wasm(), grants: grants_for("dashboard") });
        if a.agent || a.fake_voice || a.voice {
            a.modules.push(ModuleSpec { name: "agent".into(), path: agent_wasm(), grants: grants_for("agent") });
        }
    }
    Ok(a)
}
