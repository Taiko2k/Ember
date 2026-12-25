//! User settings that persist between runs (TODO "Settings: component toggles", FEATURES 8.7):
//! a small, versioned TOML file at `$XDG_CONFIG_HOME/halcyon/settings.toml` (default
//! `~/.config/halcyon/settings.toml`), read at start and rewritten atomically on every change.
//!
//! ```toml
//! version = 1
//! afterglow = false     # true: sunset clouds in place of Aurora, the default
//!
//! [components]
//! agents = []           # the in-VR agents that are on, each with an orb: codex (ChatGPT), claude, gemini, qwen
//! agent_backend = "codex"  # which of them the voice shortcut talks to
//!
//! [feedback]
//! sounds = true         # UI sounds (hover, click, detent, keys)
//! system_volume = 100 # percent of the UI sound master gain
//! media_volume = 80   # percent for Halcyon audio and video playback
//! key_sounds = true     # the VR keyboard's key clicks
//! hover_haptics = true  # a light pulse when the laser moves onto a control
//! ```
//!
//! `halcyon_screenshot_shortcut = true` (top level) lets a hold of the system button save a screenshot.
//! `halcyon_block_game_input = true` (top level) stops controller input reaching the game while
//! pointing at Halcyon; `--block-game-input` / `--no-block-game-input` override it for the session.
//!
//! `halcyon_web_covers = true` (top level) lets media bars load album covers behind https links;
//! `--no-web-covers` turns it off for the session.
//!
//! Two more keys hold the preferred audio devices (pactl names, unset = desktop default):
//! `halcyon_audio_output` and `halcyon_audio_input` (see panels/audio.rs).
//!
//! Missing keys take their defaults, unknown keys are ignored, a file without `version` is read
//! as version 1. A file written by a newer Halcyon is read (known keys only) but never
//! overwritten. A broken file is kept as `settings.toml.broken` on the first save.
//!
//! Command-line flags (`--no-agent`, `--agent`, `--no-sounds` / `--sounds`,
//! `--no-key-sounds`, `--no-hover-haptics`) override the file for the session; changing a value
//! in VR drops that key's override and saves the new value.
//!
//! The dashboard module sees the effective values as the `Settings` bus signal (JSON, the same
//! keys flat) and changes them with `SetSetting { key: "halcyon_settings", value_json }`, where
//! `value_json` is an object with any of those keys.

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use halcyon_l10n::{Language, Preference, system_language};
use halcyon_proto::{DEFAULT_MEDIA_VOLUME, DEFAULT_SYSTEM_VOLUME};
use serde::{Deserialize, Serialize};

use crate::agent::local::Model;
use crate::agent::{AgentSet, Backend};

pub const VERSION: u32 = 1;
/// Host -> modules: the effective values (JSON).
pub const SIGNAL: &str = "Settings";
/// Module -> host: `SetSetting` key for a change.
pub const SET_KEY: &str = "halcyon_settings";

/// The effective values (also the JSON of the `Settings` signal).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Values {
    #[serde(default)]
    pub language: Preference,
    #[serde(default)]
    pub afterglow: bool,
    /// Session-only status for the dashboard, never saved.
    #[serde(default)]
    pub afterglow_unavailable: bool,
    /// The agents that are on. (`agents` in the signal is the list to choose from.)
    #[serde(default)]
    pub agents_on: AgentSet,
    /// The one that the voice shortcut talks to.
    #[serde(default)]
    pub agent_backend: Backend,
    pub sounds: bool,
    #[serde(default = "default_system_volume")]
    pub system_volume: u8,
    #[serde(default = "default_media_volume")]
    pub media_volume: u8,
    pub key_sounds: bool,
    pub hover_haptics: bool,
    /// Stop controller input reaching the game while pointing at Halcyon (FEATURES 6.10).
    #[serde(default = "default_true")]
    pub block_game_input: bool,
    /// Hold the system button to save a screenshot (FEATURES 1.x).
    #[serde(default = "default_true")]
    pub screenshot_shortcut: bool,
    /// Load album covers from the web for the media bars.
    #[serde(default = "default_true")]
    pub web_covers: bool,
}

impl Default for Values {
    fn default() -> Self {
        Self { language: Preference::System, afterglow: default_afterglow(), afterglow_unavailable: false, agents_on: AgentSet::default(), agent_backend: Backend::Codex, sounds: true, system_volume: DEFAULT_SYSTEM_VOLUME, media_volume: DEFAULT_MEDIA_VOLUME, key_sounds: true, hover_haptics: true, block_game_input: true, screenshot_shortcut: true, web_covers: true }
    }
}

fn default_system_volume() -> u8 {
    DEFAULT_SYSTEM_VOLUME
}

fn default_media_volume() -> u8 {
    DEFAULT_MEDIA_VOLUME
}

fn default_true() -> bool {
    true
}

fn default_afterglow() -> bool {
    false
}

/// Per-key session overrides from the command line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Overrides {
    pub language: Option<Preference>,
    pub afterglow: Option<bool>,
    pub agents_on: Option<AgentSet>,
    pub agent_backend: Option<Backend>,
    pub sounds: Option<bool>,
    pub system_volume: Option<u8>,
    pub media_volume: Option<u8>,
    pub key_sounds: Option<bool>,
    pub hover_haptics: Option<bool>,
    pub block_game_input: Option<bool>,
    pub screenshot_shortcut: Option<bool>,
    pub web_covers: Option<bool>,
}

// ---------------------------------------------------------------- the file

#[derive(Serialize, Deserialize)]
struct File {
    #[serde(default)]
    language: Preference,
    #[serde(default)]
    version: u32,
    #[serde(default = "default_afterglow")]
    afterglow: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    halcyon_audio_output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    halcyon_audio_input: Option<String>,
    /// Block the game's controller input while pointing at Halcyon (default true).
    #[serde(default = "default_true")]
    halcyon_block_game_input: bool,
    /// Hold the system button to take a screenshot (default true).
    #[serde(default = "default_true")]
    halcyon_screenshot_shortcut: bool,
    /// Load album covers from the web (default true).
    #[serde(default = "default_true")]
    halcyon_web_covers: bool,
    /// Main speech model size: "large", "medium" or "small" (unset: the backend's default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    voice_model_size: Option<String>,
    #[serde(default)]
    components: Components,
    #[serde(default)]
    feedback: Feedback,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Components {
    /// From before there could be several: whether `agent_backend` was on. Still written, for
    /// older versions.
    agent: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    agents: Option<AgentSet>,
    /// A [`Backend::id`]; unknown names count as unset.
    agent_backend: String,
    /// The local agent's model, by Ollama's name (unset: the best one there is).
    #[serde(skip_serializing_if = "Option::is_none")]
    local_model: Option<String>,
}

impl Components {
    fn of(v: &Values) -> Self {
        Self { agent: !v.agents_on.is_empty(), agents: Some(v.agents_on), agent_backend: v.agent_backend.id().into(), local_model: None }
    }

    fn on(&self) -> AgentSet {
        self.agents.unwrap_or_else(|| self.agent.then(|| self.agent_backend.parse().unwrap_or_default()).into_iter().collect())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Feedback {
    sounds: bool,
    system_volume: u8,
    media_volume: u8,
    key_sounds: bool,
    hover_haptics: bool,
}

impl Default for Components {
    fn default() -> Self {
        // No list: that is how an older file is told apart.
        Self { agents: None, ..Self::of(&Values::default()) }
    }
}

impl Default for Feedback {
    fn default() -> Self {
        let v = Values::default();
        Self { sounds: v.sounds, system_volume: v.system_volume, media_volume: v.media_volume, key_sounds: v.key_sounds, hover_haptics: v.hover_haptics }
    }
}

/// Parses a settings file: the values and the file's version (0 = none given).
fn parse(text: &str) -> Result<(Values, u32)> {
    let f: File = toml::from_str(text).context("not a valid settings file")?;
    let v = Values {
        language: f.language,
        afterglow: f.afterglow,
        afterglow_unavailable: false,
        agents_on: f.components.on(),
        agent_backend: f.components.agent_backend.parse().unwrap_or_default(),
        sounds: f.feedback.sounds,
        system_volume: f.feedback.system_volume.min(100),
        media_volume: f.feedback.media_volume.min(100),
        key_sounds: f.feedback.key_sounds,
        hover_haptics: f.feedback.hover_haptics,
        block_game_input: f.halcyon_block_game_input,
        screenshot_shortcut: f.halcyon_screenshot_shortcut,
        web_covers: f.halcyon_web_covers,
    };
    Ok((v, f.version))
}

/// The preferred audio devices of a settings file (empty strings count as unset).
fn parse_audio(text: &str) -> [Option<String>; 2] {
    match toml::from_str::<File>(text) {
        Ok(f) => [f.halcyon_audio_output, f.halcyon_audio_input].map(|o| o.filter(|s| !s.is_empty())),
        Err(_) => [None, None],
    }
}

/// The saved speech model size of a settings file (unknown names count as unset).
fn parse_voice_size(text: &str) -> Option<halcyon_voice::models::ModelSize> {
    toml::from_str::<File>(text).ok()?.voice_model_size.as_deref().and_then(halcyon_voice::models::ModelSize::parse)
}

fn render(v: &Values, audio: &[Option<String>; 2], voice_size: Option<halcyon_voice::models::ModelSize>, local_model: Option<&str>) -> String {
    let f = File {
        version: VERSION,
        language: v.language,
        afterglow: v.afterglow,
        halcyon_audio_output: audio[0].clone(),
        halcyon_audio_input: audio[1].clone(),
        halcyon_block_game_input: v.block_game_input,
        halcyon_screenshot_shortcut: v.screenshot_shortcut,
        halcyon_web_covers: v.web_covers,
        voice_model_size: voice_size.map(|m| m.as_str().to_string()),
        components: Components { local_model: local_model.map(Into::into), ..Components::of(v) },
        feedback: Feedback { sounds: v.sounds, system_volume: v.system_volume, media_volume: v.media_volume, key_sounds: v.key_sounds, hover_haptics: v.hover_haptics },
    };
    let body = toml::to_string(&f).unwrap_or_default();
    format!("# Halcyon settings (written by Halcyon; edit while it is not running).\n{body}")
}

/// `$XDG_CONFIG_HOME/halcyon/settings.toml`, else `$HOME/.config/halcyon/settings.toml`.
pub fn default_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").filter(|s| !s.is_empty()).map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("halcyon").join("settings.toml"))
}

/// Write `text` to `path` atomically: a temporary file in the same directory, synced, renamed.
fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let dir = path.parent().context("settings path has no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("settings.toml");
    let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
    let r = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r.with_context(|| format!("writing {}", path.display()))
}

// ---------------------------------------------------------------- the store

/// What a change did (old and new effective values).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub old: Values,
    pub new: Values,
}

pub struct Store {
    system_language: Language,
    path: Option<PathBuf>,
    /// What the file holds (or will hold after the next save).
    saved: Values,
    /// Preferred audio devices: output, input (`None` = desktop default).
    audio: [Option<String>; 2],
    /// Chosen main speech model size (`None`: the backend's default).
    voice_size: Option<halcyon_voice::models::ModelSize>,
    overrides: Overrides,
    /// Agents whose binary was given on the command line (they need not be on PATH).
    pub given_agents: Vec<Backend>,
    local_model: Option<String>,
    /// `--agent-model` for the local agent, until another one is chosen.
    pub local_model_given: Option<String>,
    /// What Ollama has, as last heard.
    pub local_models: Option<Vec<Model>>,
    /// Others that it could load, and how far one is that it loads now.
    pub local_offers: Vec<crate::agent::pull::Offer>,
    /// It did not answer when it was asked last.
    pub ollama_down: bool,
    afterglow_unavailable: bool,
    /// The file is from a newer Halcyon: never overwritten.
    read_only: bool,
    /// The file did not parse: keep a copy before the first save.
    broken: bool,
    /// A save failed: retried at the next change and at shutdown.
    pending: bool,
}

impl Store {
    /// Loads the file (missing: defaults). Problems are logged, never fatal.
    pub fn load(path: Option<PathBuf>, overrides: Overrides) -> Self {
        let mut s = Store { system_language: system_language(), path, saved: Values::default(), audio: [None, None], voice_size: None, overrides, given_agents: Vec::new(), local_model: None, local_model_given: None, local_models: None, local_offers: Vec::new(), ollama_down: false, afterglow_unavailable: false, read_only: false, broken: false, pending: false };
        let Some(p) = s.path.clone() else {
            log::warn!("[settings] no config directory (HOME unset): settings are not saved");
            return s;
        };
        match std::fs::read_to_string(&p) {
            Ok(text) => match parse(&text) {
                Ok((v, version)) => {
                    s.saved = v;
                    s.audio = parse_audio(&text);
                    s.voice_size = parse_voice_size(&text);
                    s.local_model = toml::from_str::<File>(&text).ok().and_then(|f| f.components.local_model).filter(|m| !m.is_empty());
                    if version > VERSION {
                        s.read_only = true;
                        log::warn!("[settings] {} is version {version} (this Halcyon writes {VERSION}): read, changes are not saved", p.display());
                    } else {
                        log::info!("[settings] loaded {}", p.display());
                    }
                }
                Err(e) => {
                    s.broken = true;
                    log::warn!("[settings] {}: {e:#}; using the defaults", p.display());
                }
            },
            Err(e) if e.kind() == ErrorKind::NotFound => log::info!("[settings] no {} yet: defaults", p.display()),
            Err(e) => log::warn!("[settings] reading {}: {e}; using the defaults", p.display()),
        }
        // `--agent NAME` has to be on to be talked to, if agents are in use at all.
        if let (Some(b), None, false) = (s.overrides.agent_backend, s.overrides.agents_on, s.saved.agents_on.is_empty()) {
            let mut on = s.saved.agents_on;
            on.set(b, true);
            s.overrides.agents_on = Some(on);
        }
        s
    }

    pub fn effective(&self) -> Values {
        let (s, o) = (&self.saved, &self.overrides);
        Values {
            language: o.language.unwrap_or(s.language),
            afterglow: !self.afterglow_unavailable && o.afterglow.unwrap_or(s.afterglow),
            afterglow_unavailable: self.afterglow_unavailable,
            agents_on: o.agents_on.unwrap_or(s.agents_on),
            agent_backend: o.agent_backend.unwrap_or(s.agent_backend),
            sounds: o.sounds.unwrap_or(s.sounds),
            system_volume: o.system_volume.unwrap_or(s.system_volume),
            media_volume: o.media_volume.unwrap_or(s.media_volume),
            key_sounds: o.key_sounds.unwrap_or(s.key_sounds),
            hover_haptics: o.hover_haptics.unwrap_or(s.hover_haptics),
            block_game_input: o.block_game_input.unwrap_or(s.block_game_input),
            screenshot_shortcut: o.screenshot_shortcut.unwrap_or(s.screenshot_shortcut),
            web_covers: o.web_covers.unwrap_or(s.web_covers),
        }
    }

    /// Preserve a saved preference if the optional sky could not be allocated.
    pub fn set_afterglow_available(&mut self, available: bool) {
        self.afterglow_unavailable = !available;
    }

    /// The `Settings` signal body.
    pub fn to_json(&self) -> String {
        #[derive(Serialize)]
        struct Choice {
            id: &'static str,
            name: &'static str,
            installed: bool,
        }
        #[derive(Serialize)]
        struct Signal<'a> {
            agents: Vec<Choice>,
            #[serde(flatten)]
            values: Values,
            ui_sound_commands: bool,
            ui_language: Language,
            /// Not there before Ollama was asked.
            #[serde(skip_serializing_if = "Option::is_none")]
            local_models: Option<&'a [Model]>,
            local_offers: &'a [crate::agent::pull::Offer],
            ollama_down: bool,
            /// The one in use.
            local_model: Option<&'a str>,
        }

        let agents = Backend::ALL.map(|b| Choice { id: b.id(), name: b.label(), installed: self.given_agents.contains(&b) || b.find().is_some() }).into();
        let values = self.effective();
        let ui_language = values.language.resolve(self.system_language);
        let local_model = self.local_model_used();
        serde_json::to_string(&Signal { agents, values, ui_sound_commands: true, ui_language, local_models: self.local_models.as_deref(), local_offers: &self.local_offers, ollama_down: self.ollama_down, local_model }).unwrap_or_default()
    }

    /// Applies a module's change (a JSON object with any of the keys) and saves.
    /// The values change even when saving fails (the error is returned for the log).
    pub fn set(&mut self, patch_json: &str) -> Result<Change> {
        let mut patch: serde_json::Value = serde_json::from_str(patch_json).context("not a valid settings change")?;
        let model = patch.as_object_mut().and_then(|p| p.remove("local_model"));
        if let Some(model) = model {
            let name = model.as_str().filter(|n| !n.is_empty() && n.len() <= 300).context("not the name of a model")?;
            (self.local_model, self.local_model_given) = (Some(name.into()), None);
            if patch.as_object().is_some_and(|p| p.is_empty()) {
                let same = self.effective();
                self.pending = true;
                self.save()?;
                return Ok(Change { old: same, new: same });
            }
        }
        let patch: Overrides = serde_json::from_value(patch).context("not a valid settings change")?;
        if patch == Overrides::default() {
            bail!("settings change names no known key");
        }
        if patch.afterglow == Some(true) && self.afterglow_unavailable {
            bail!("Afterglow is unavailable on this device");
        }
        if [patch.system_volume, patch.media_volume].into_iter().flatten().any(|v| v > 100) {
            bail!("volume must be between 0 and 100 percent");
        }
        let old = self.effective();
        fn set<T>(field: Option<T>, saved: &mut T, ovr: &mut Option<T>) {
            if let Some(v) = field {
                *saved = v;
                *ovr = None;
            }
        }
        let (s, o) = (&mut self.saved, &mut self.overrides);
        set(patch.language, &mut s.language, &mut o.language);
        set(patch.afterglow, &mut s.afterglow, &mut o.afterglow);
        set(patch.agents_on, &mut s.agents_on, &mut o.agents_on);
        set(patch.agent_backend, &mut s.agent_backend, &mut o.agent_backend);
        set(patch.sounds, &mut s.sounds, &mut o.sounds);
        set(patch.system_volume, &mut s.system_volume, &mut o.system_volume);
        set(patch.media_volume, &mut s.media_volume, &mut o.media_volume);
        set(patch.key_sounds, &mut s.key_sounds, &mut o.key_sounds);
        set(patch.hover_haptics, &mut s.hover_haptics, &mut o.hover_haptics);
        set(patch.block_game_input, &mut s.block_game_input, &mut o.block_game_input);
        set(patch.screenshot_shortcut, &mut s.screenshot_shortcut, &mut o.screenshot_shortcut);
        set(patch.web_covers, &mut s.web_covers, &mut o.web_covers);
        let change = Change { old, new: self.effective() };
        self.pending = true;
        self.save()?;
        Ok(change)
    }

    /// The preferred audio devices: (output, input).
    pub fn audio_prefs(&self) -> (Option<String>, Option<String>) {
        (self.audio[0].clone(), self.audio[1].clone())
    }

    /// The model that was chosen for the local agent.
    /// The one that answers: the chosen one, or else the usual one of those that are here.
    pub fn local_model_used(&self) -> Option<&str> {
        self.local_model().or_else(|| Some(crate::agent::local::usual(self.local_models.as_deref()?)?.name.as_str()))
    }

    pub fn local_model(&self) -> Option<&str> {
        self.local_model_given.as_deref().or(self.local_model.as_deref())
    }

    /// The chosen speech model size, if one was saved.
    pub fn voice_model_size(&self) -> Option<halcyon_voice::models::ModelSize> {
        self.voice_size
    }

    /// Saves the speech model size.
    pub fn set_voice_model_size(&mut self, size: halcyon_voice::models::ModelSize) -> Result<()> {
        self.voice_size = Some(size);
        self.pending = true;
        self.save()
    }

    /// Saves the preferred output (`index` 0) or input (1); `None` = desktop default.
    pub fn set_audio(&mut self, index: usize, device: Option<String>) -> Result<()> {
        self.audio[index.min(1)] = device.filter(|s| !s.is_empty());
        self.pending = true;
        self.save()
    }

    /// "Use desktop defaults": both preferences cleared.
    pub fn clear_audio(&mut self) -> Result<()> {
        self.audio = [None, None];
        self.pending = true;
        self.save()
    }

    /// Writes the file if a change is not saved yet.
    pub fn save(&mut self) -> Result<()> {
        if !self.pending || self.read_only {
            return Ok(());
        }
        let Some(p) = self.path.clone() else { return Ok(()) };
        if self.broken {
            let keep = p.with_extension("toml.broken");
            if let Err(e) = std::fs::rename(&p, &keep) {
                if e.kind() != ErrorKind::NotFound {
                    log::warn!("[settings] keeping the broken file as {}: {e}", keep.display());
                }
            } else {
                log::info!("[settings] the unreadable file is kept as {}", keep.display());
            }
            self.broken = false;
        }
        write_atomic(&p, &render(&self.saved, &self.audio, self.voice_size, self.local_model.as_deref()))?;
        self.pending = false;
        Ok(())
    }
}

// ---------------------------------------------------------------- applying the feedback values

/// The system volume slider scales the existing master and per-cue settings.
pub fn sound_cfg(base: &crate::sound::SoundCfg, v: &Values) -> crate::sound::SoundCfg {
    crate::sound::SoundCfg {
        enabled: v.sounds,
        key_enabled: base.key_enabled && v.key_sounds,
        volume: base.volume * (f32::from(v.system_volume) / 100.0),
        ..base.clone()
    }
}

/// Applies the feedback values to the running haptics / sounds. Turning sounds on starts the
/// PipeWire output thread, turning them off stops it. `base` is the command line's sound config.
pub fn apply_feedback(v: &Values, base: &crate::sound::SoundCfg, haptics: &mut crate::haptics::Haptics) {
    haptics.cfg.hover_enabled = v.hover_haptics;
    let want = sound_cfg(base, v);
    if haptics.sound.cfg.enabled != want.enabled {
        let requested = haptics.sound.requested;
        haptics.sound = if want.enabled { crate::sound::Sound::spawn(want) } else { crate::sound::Sound::silent(want) };
        haptics.sound.requested = requested;
    } else {
        haptics.sound.cfg = want;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("halcyon-settings-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn audio_preferences_round_trip() {
        let p = dir("audio").join("settings.toml");
        let mut s = Store::load(Some(p.clone()), Overrides::default());
        assert_eq!(s.audio_prefs(), (None, None));
        s.set_audio(0, Some("alsa_output.usb-X".into())).unwrap();
        s.set_audio(1, Some("alsa_input.y".into())).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("halcyon_audio_output = \"alsa_output.usb-X\""), "{text}");
        let mut again = Store::load(Some(p.clone()), Overrides::default());
        assert_eq!(again.audio_prefs(), (Some("alsa_output.usb-X".into()), Some("alsa_input.y".into())));
        // Other saves keep them; clearing removes the keys.
        again.set(r#"{"agents_on":[]}"#).unwrap();
        assert_eq!(Store::load(Some(p.clone()), Overrides::default()).audio_prefs().0.as_deref(), Some("alsa_output.usb-X"));
        again.clear_audio().unwrap();
        assert!(!std::fs::read_to_string(&p).unwrap().contains("halcyon_audio"));
        assert_eq!(Store::load(Some(p), Overrides::default()).audio_prefs(), (None, None));
    }

    #[test]
    fn defaults_without_a_file() {
        let d = dir("defaults");
        let s = Store::load(Some(d.join("settings.toml")), Overrides::default());
        assert_eq!(s.effective(), Values::default());
        assert!(s.effective().agents_on.is_empty(), "the agent is opt-in");
        // A file without the key gets the default; a saved choice is kept.
        assert!(parse("version = 1\n").unwrap().0.agents_on.is_empty());
        assert!(!parse("version = 1\n[components]\nagent = true\n").unwrap().0.agents_on.is_empty());
        assert!(!d.join("settings.toml").exists(), "loading never writes");
    }

    #[test]
    fn language_overrides_the_session_and_round_trips() {
        let path = dir("language").join("settings.toml");
        let mut store = Store::load(Some(path.clone()), Overrides::default());
        store.system_language = Language::Ja;
        let signal = |store: &Store| serde_json::from_str::<serde_json::Value>(&store.to_json()).unwrap();
        assert_eq!(signal(&store)["ui_language"], "ja");
        store.set(r#"{"language":"en"}"#).unwrap();
        let mut store = Store::load(Some(path), Overrides::default());
        store.system_language = Language::Ja;
        assert_eq!(signal(&store)["ui_language"], "en");
        assert_eq!(signal(&store)["language"], "en");
        store.set(r#"{"language":"system"}"#).unwrap();
        assert_eq!(signal(&store)["ui_language"], "ja");
    }

    #[test]
    fn volumes_default_for_old_settings_and_persist_independently() {
        let path = dir("volume").join("settings.toml");
        std::fs::write(&path, "version = 1\n[feedback]\nkey_sounds = false\n").unwrap();
        let mut store = Store::load(Some(path.clone()), Overrides::default());
        let defaults = store.effective();
        assert_eq!((defaults.system_volume, defaults.media_volume), (100, 80));
        assert!(!defaults.key_sounds);
        assert!(store.set(r#"{"system_volume":50,"media_volume":101}"#).is_err());
        assert_eq!(store.effective(), defaults);
        store.set(r#"{"media_volume":0}"#).unwrap();
        assert_eq!(store.effective().system_volume, 100);
        store.set(r#"{"system_volume":50}"#).unwrap();
        let saved = Store::load(Some(path), Overrides::default()).effective();
        assert_eq!((saved.system_volume, saved.media_volume), (50, 0));
        let base = crate::sound::SoundCfg::default();
        assert_eq!(sound_cfg(&base, &saved).volume, base.volume * 0.5);
    }

    #[test]
    fn round_trip_and_atomic_save() {
        let d = dir("roundtrip");
        let p = d.join("halcyon").join("settings.toml");
        let mut s = Store::load(Some(p.clone()), Overrides::default());
        let c = s.set(r#"{"agents_on":["codex"],"key_sounds":false}"#).unwrap();
        assert!(c.old.agents_on.is_empty() && !c.new.agents_on.is_empty() && !c.new.key_sounds);
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("version = 1") && text.contains("[components]") && text.contains("agent = true"), "{text}");
        // No temporary files left behind.
        let names: Vec<_> = std::fs::read_dir(p.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names.len(), 1, "{names:?}");
        let again = Store::load(Some(p), Overrides::default());
        assert_eq!(again.effective(), c.new);
    }

    #[test]
    fn aurora_is_default_and_sky_choice_persists() {
        let path = dir("afterglow").join("settings.toml");
        let load = || Store::load(Some(path.clone()), Overrides::default());
        assert!(!load().effective().afterglow);
        std::fs::write(&path, "version = 1\n[feedback]\nsounds = false\n").unwrap();
        let mut s = load();
        assert!(!s.effective().afterglow && !s.effective().sounds);
        s.set(r#"{"afterglow":true}"#).unwrap();
        assert!(serde_json::from_str::<Values>(&s.to_json()).unwrap().afterglow);
        s.set_afterglow_available(false);
        assert!(!s.effective().afterglow && s.set(r#"{"afterglow":true}"#).is_err());
        assert!(s.effective().afterglow_unavailable);
        s.set_afterglow_available(true);
        assert!(s.effective().afterglow);
        load().set(r#"{"afterglow":false}"#).unwrap();
        assert!(!load().effective().afterglow);
    }

    #[test]
    fn missing_keys_and_version_migrate() {
        // Version 0 (no `version`), a partial table and an unknown key: defaults fill in.
        let (v, version) = parse("[feedback]\nsounds = false\nfuture_thing = 3\n").unwrap();
        assert_eq!(version, 0);
        assert_eq!(v, Values { sounds: false, ..Values::default() });
        let (v, _) = parse("").unwrap();
        assert_eq!(v, Values::default());
        // Saving writes the current version.
        let d = dir("migrate");
        let p = d.join("settings.toml");
        std::fs::write(&p, "[components]\nvolume_panel = false\n").unwrap();
        let mut s = Store::load(Some(p.clone()), Overrides::default());
        s.set(r#"{"hover_haptics":false}"#).unwrap();
        let (v, version) = parse(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(version, VERSION);
        assert!(!v.hover_haptics);
        assert!(!std::fs::read_to_string(&p).unwrap().contains("volume_panel"));
    }

    #[test]
    fn newer_files_are_read_not_written() {
        let d = dir("newer");
        let p = d.join("settings.toml");
        let text = "version = 99\n[components]\nagent = false\n[shiny]\nx = 1\n";
        std::fs::write(&p, text).unwrap();
        let mut s = Store::load(Some(p.clone()), Overrides::default());
        assert!(s.effective().agents_on.is_empty());
        let c = s.set(r#"{"agents_on":["codex"]}"#).unwrap();
        assert!(!c.new.agents_on.is_empty(), "the session still changes");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text, "never overwritten");
    }

    #[test]
    fn broken_files_are_kept_aside() {
        let d = dir("broken");
        let p = d.join("settings.toml");
        std::fs::write(&p, "this is = = not toml").unwrap();
        let mut s = Store::load(Some(p.clone()), Overrides::default());
        assert_eq!(s.effective(), Values::default());
        s.set(r#"{"sounds":false}"#).unwrap();
        assert!(d.join("settings.toml.broken").exists());
        assert!(!parse(&std::fs::read_to_string(&p).unwrap()).unwrap().0.sounds);
    }

    #[test]
    fn overrides_win_until_changed_in_vr() {
        let d = dir("overrides");
        let p = d.join("settings.toml");
        std::fs::write(&p, "version = 1\n[components]\nagent = true\n").unwrap();
        let mut s = Store::load(Some(p.clone()), Overrides { agents_on: Some(AgentSet::default()), sounds: Some(false), ..Default::default() });
        let e = s.effective();
        assert!(e.agents_on.is_empty() && !e.sounds && e.key_sounds);
        // A change to another key keeps the overrides and does not save them.
        s.set(r#"{"key_sounds":false}"#).unwrap();
        let (saved, _) = parse(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert!(!saved.agents_on.is_empty() && saved.sounds && !saved.key_sounds);
        assert!(s.effective().agents_on.is_empty());
        // An agent named on the command line is on for the session, beside the others.
        let named = Store::load(Some(p.clone()), Overrides { agent_backend: Some(Backend::Qwen), ..Default::default() }).effective();
        assert_eq!(named.agents_on, [Backend::Codex, Backend::Qwen].into_iter().collect());
        // Turning the agent on in VR drops its override.
        let c = s.set(r#"{"agents_on":["codex"]}"#).unwrap();
        assert!(c.old.agents_on.is_empty() && !c.new.agents_on.is_empty() && !c.new.sounds);
    }

    #[test]
    fn the_agent_choice_is_saved_and_offered() {
        let p = dir("backend").join("settings.toml");
        let load = |o| Store::load(Some(p.clone()), o);
        assert_eq!(load(Overrides::default()).effective().agent_backend, Backend::Codex);
        // The command line wins until another agent is picked in VR.
        let mut s = load(Overrides { agent_backend: Some(Backend::Qwen), ..Default::default() });
        assert_eq!(s.effective().agent_backend, Backend::Qwen);
        assert_eq!(s.set(r#"{"agent_backend":"claude"}"#).unwrap().new.agent_backend, Backend::Claude);
        assert!(s.set(r#"{"agent_backend":"nobody"}"#).is_err());
        assert_eq!(load(Overrides::default()).effective().agent_backend, Backend::Claude);
        // A name from another version does not spoil the rest of the file.
        let v = parse("version = 1\n[components]\nagent = true\nagent_backend = \"future\"\n").unwrap().0;
        assert!(!v.agents_on.is_empty() && v.agent_backend == Backend::Codex);
        // Several at once, each by itself; an older version still sees that one is on.
        s.set(r#"{"agents_on":["claude","qwen"]}"#).unwrap();
        assert_eq!(load(Overrides::default()).effective().agents_on, [Backend::Claude, Backend::Qwen].into_iter().collect());
        let mut other = load(Overrides::default());
        other.set(r#"{"agents_on":[]}"#).unwrap();
        assert!(load(Overrides::default()).effective().agents_on.is_empty(), "none is not the same as no list");
        // From before there could be several.
        let v = parse("version = 1\n[components]\nagent = true\nagent_backend = \"claude\"\n").unwrap().0;
        assert_eq!(v.agents_on, [Backend::Claude].into_iter().collect());
        s.given_agents = vec![Backend::Gemini];
        let j: serde_json::Value = serde_json::from_str(&s.to_json()).unwrap();
        assert_eq!(j["agent_backend"], "claude");
        assert_eq!((j["agents"][0]["name"].as_str(), j["agents"][2]["installed"].as_bool()), (Some("Codex"), Some(true)));
    }

    #[test]
    fn bad_changes_are_rejected() {
        let mut s = Store::load(None, Overrides::default());
        assert!(s.set("{}").is_err());
        assert!(s.set(r#"{"agents_on":"yes"}"#).is_err());
        assert!(s.set(r#"{"nope":true}"#).is_err());
        assert!(s.set("[1]").is_err());
        // No path: values change, nothing is written.
        assert!(s.set(r#"{"agents_on":[]}"#).unwrap().new.agents_on.is_empty());
    }

    #[test]
    fn feedback_applies_to_haptics_and_sounds() {
        use crate::haptics::{HapticCfg, Haptics, Kind};
        use crate::sound::{Sound, SoundCfg};
        let base = SoundCfg::default();
        let mut h = Haptics::new(HapticCfg::default()).with_sound(Sound::silent(base.clone()));
        let v = Values { sounds: false, key_sounds: false, hover_haptics: false, ..Values::default() };
        apply_feedback(&v, &base, &mut h);
        assert!(!h.cfg.hover_enabled && !h.sound.cfg.enabled && !h.sound.cfg.key_enabled);
        h.pulse(1, Kind::Hover);
        assert!(h.take().is_empty() && h.sound.requested == 0);
        // Key sounds stay off when the command line turned them off.
        let base_no_keys = SoundCfg { key_enabled: false, ..SoundCfg::default() };
        assert!(!sound_cfg(&base_no_keys, &Values::default()).key_enabled);
        assert!(sound_cfg(&base, &Values::default()).key_enabled);
    }

    #[test]
    fn voice_model_size_is_saved_and_read_back() {
        use halcyon_voice::models::ModelSize;
        let d = dir("voicesize");
        let p = d.join("settings.toml");
        let mut s = Store::load(Some(p.clone()), Overrides::default());
        assert_eq!(s.voice_model_size(), None);
        s.set_voice_model_size(ModelSize::Medium).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("voice_model_size = \"medium\""), "{text}");
        assert_eq!(Store::load(Some(p.clone()), Overrides::default()).voice_model_size(), Some(ModelSize::Medium));
        assert_eq!(parse_voice_size("voice_model_size = \"huge\"\n"), None);
    }

    #[test]
    fn screenshot_shortcut_defaults_on_and_round_trips() {
        assert!(Values::default().screenshot_shortcut);
        assert!(parse("version = 1\n").unwrap().0.screenshot_shortcut);
        assert!(!parse("halcyon_screenshot_shortcut = false\n").unwrap().0.screenshot_shortcut);
        let dir = dir("shot");
        let p = dir.join("settings.toml");
        let mut s = Store::load(Some(p.clone()), Overrides::default());
        assert!(s.effective().screenshot_shortcut);
        let c = s.set(r#"{"screenshot_shortcut":false}"#).unwrap();
        assert!(!c.new.screenshot_shortcut);
        assert!(std::fs::read_to_string(&p).unwrap().contains("halcyon_screenshot_shortcut = false"));
        assert!(s.to_json().contains("\"screenshot_shortcut\":false"));
        let s2 = Store::load(Some(p), Overrides::default());
        assert!(!s2.effective().screenshot_shortcut);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn web_covers_default_on_and_round_trip() {
        assert!(parse("version = 1\n").unwrap().0.web_covers);
        let p = dir("covers").join("settings.toml");
        let load = |o| Store::load(Some(p.clone()), o);
        assert!(!load(Overrides { web_covers: Some(false), ..Default::default() }).effective().web_covers);
        assert!(!load(Overrides::default()).set(r#"{"web_covers":false}"#).unwrap().new.web_covers);
        assert!(!load(Overrides::default()).effective().web_covers);
    }

    #[test]
    fn block_game_input_defaults_on_persists_and_overrides() {
        assert!(Values::default().block_game_input);
        assert!(parse("version = 1\n").unwrap().0.block_game_input);
        assert!(!parse("halcyon_block_game_input = false\n").unwrap().0.block_game_input);
        let d = std::env::temp_dir().join(format!("halcyon-settings-block-{}", std::process::id()));
        let p = d.join("settings.toml");
        let mut s = Store::load(Some(p.clone()), Overrides { block_game_input: Some(false), ..Default::default() });
        assert!(!s.effective().block_game_input);
        let c = s.set(r#"{"block_game_input":true}"#).unwrap();
        assert!(c.new.block_game_input);
        assert!(std::fs::read_to_string(&p).unwrap().contains("halcyon_block_game_input = true"));
        s.set(r#"{"block_game_input":false}"#).unwrap();
        assert!(!parse(&std::fs::read_to_string(&p).unwrap()).unwrap().0.block_game_input);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_local_agent_s_model_is_kept_and_told() {
        let dir = std::env::temp_dir().join(format!("halcyon-local-model-{}", std::process::id()));
        let path = dir.join("settings.toml");
        let mut s = Store::load(Some(path.clone()), Overrides::default());
        let told = |s: &Store| serde_json::from_str::<serde_json::Value>(&s.to_json()).unwrap();
        assert!(told(&s)["local_models"].is_null(), "Ollama was not asked yet");
        s.local_models = Some(vec![Model { name: "b:1".into(), sees: true, acts: true, size: 0 }, Model { name: "a:1".into(), sees: false, acts: true, size: 0 }]);
        assert_eq!((told(&s)["local_model"].as_str(), told(&s)["local_models"][1]["sees"].as_bool()), (Some("b:1"), Some(false)));
        s.local_model_given = Some("given".into());
        assert_eq!(s.local_model(), Some("given"));
        s.set(r#"{"local_model":"a:1"}"#).unwrap();
        assert!(s.set(r#"{"local_model":""}"#).is_err() && s.set(r#"{"local_model":3}"#).is_err());
        s.set(r#"{"sounds":false}"#).unwrap();
        let again = Store::load(Some(path), Overrides::default());
        assert_eq!((again.local_model(), again.effective().sounds), (Some("a:1"), false));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
