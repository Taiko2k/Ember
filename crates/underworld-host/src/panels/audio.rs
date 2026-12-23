//! Preferred audio devices for the settings page's Audio tab (FEATURES 8.3-8.6, PLAN "audio"):
//! the user may prefer one output (sink) and one input (source). While Underworld runs the preferred
//! devices are the desktop's defaults; on exit the desktop's own defaults come back.
//!
//! Everything that talks to `pactl` runs on one worker thread ("audio"), never the frame loop.
//!
//! * The preferences are `underworld_audio_output` / `underworld_audio_input` in `settings.toml` (pactl
//!   names, unset = desktop default); settings.rs stores them, this module applies them.
//! * Per direction the worker keeps a [`Slot`]: `noted` (the desktop's default before Underworld
//!   changed it) and `set` (what Underworld made the default). On exit a default is put back only if
//!   it is still the one Underworld set, so a change made elsewhere during the session stands. The
//!   same decision ([`restore_target`]) is used when the user picks "Desktop default".
//! * While a slot holds something, `$XDG_DATA_HOME/underworld/audio-session.json` records both slots.
//!   The next start restores from it first (after a crash) and deletes it. The patch bay runs
//!   that recovery ([`recover_session`]) before it notes the desktop's own defaults.
//! * A preferred device that is not connected is applied when it shows up: the worker re-reads
//!   the devices every [`MISSING_POLL`] while one is missing, and every [`WATCH_POLL`] while the
//!   Audio page is open (`audio.watch_devices {"on": bool}`); otherwise it sleeps.
//! * A default that someone else changed after Underworld set it is never fought: Underworld applies a
//!   preference once per appearance of the device (or when the user picks it).
//!
//! Out: the `AudioDevices` bus signal,
//! `{"available": bool, "outputs": [{"name","desc","connected"}], "inputs": [...],
//!   "output": name|null, "input": name|null}` (monitor sources excluded; a preferred device
//! that is not connected stays listed with `connected: false`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const SIGNAL: &str = "AudioDevices";
/// `SetSetting` keys from the dashboard module; the value is a JSON string or `null`.
pub const KEY_OUTPUT: &str = "underworld_audio_output";
pub const KEY_INPUT: &str = "underworld_audio_input";
/// `SetSetting` key: "Use desktop defaults" (clears both preferences).
pub const KEY_DEFAULTS: &str = "underworld_audio_defaults";
const WATCH_POLL: Duration = Duration::from_millis(1500);
const MISSING_POLL: Duration = Duration::from_secs(3);
const SHUTDOWN_WAIT: Duration = Duration::from_secs(4);
const FILE_NAME: &str = "audio-session.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Output,
    Input,
}

impl Kind {
    fn idx(self) -> usize {
        self as usize
    }
    fn list(self) -> &'static str {
        match self {
            Kind::Output => "sinks",
            Kind::Input => "sources",
        }
    }
    fn get_default(self) -> &'static str {
        match self {
            Kind::Output => "get-default-sink",
            Kind::Input => "get-default-source",
        }
    }
    fn set_default(self) -> &'static str {
        match self {
            Kind::Output => "set-default-sink",
            Kind::Input => "set-default-source",
        }
    }
    pub fn from_key(key: &str) -> Option<Kind> {
        match key {
            KEY_OUTPUT => Some(Kind::Output),
            KEY_INPUT => Some(Kind::Input),
            _ => None,
        }
    }
}

/// Whether `key` is one of the dashboard's audio-device `SetSetting` keys.
pub fn is_key(key: &str) -> bool {
    key == KEY_DEFAULTS || Kind::from_key(key).is_some()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Device {
    pub name: String,
    pub desc: String,
}

// ---------------------------------------------------------------- parsing pactl

/// `pactl --format=json list sinks|sources`. Monitors are dropped.
pub fn parse_json(text: &str) -> Option<Vec<Device>> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let mut out = Vec::new();
    for d in v.as_array()? {
        let name = d["name"].as_str()?;
        if is_monitor(name) || !d["monitor_of_sink"].is_null() {
            continue;
        }
        let desc = d["description"].as_str().filter(|s| !s.is_empty()).unwrap_or(name);
        out.push(Device { name: name.into(), desc: desc.into() });
    }
    Some(out)
}

/// Plain `pactl list sinks|sources` (C locale): `Name:` and `Description:` lines of each entry.
pub fn parse_plain(text: &str) -> Vec<Device> {
    let mut out: Vec<Device> = Vec::new();
    let mut cur: Option<(String, String)> = None;
    let mut flush = |cur: &mut Option<(String, String)>| {
        if let Some((n, d)) = cur.take() {
            if !n.is_empty() && !is_monitor(&n) {
                let desc = if d.is_empty() { n.clone() } else { d };
                out.push(Device { name: n, desc });
            }
        }
    };
    for line in text.lines() {
        if line.starts_with("Sink #") || line.starts_with("Source #") {
            flush(&mut cur);
            cur = Some((String::new(), String::new()));
        } else if let Some((n, d)) = cur.as_mut() {
            let t = line.trim();
            if let Some(v) = t.strip_prefix("Name:") {
                *n = v.trim().into();
            } else if let Some(v) = t.strip_prefix("Description:") {
                *d = v.trim().into();
            }
        }
    }
    flush(&mut cur);
    out
}

fn is_monitor(name: &str) -> bool {
    name.ends_with(".monitor")
}

/// `pactl get-default-sink` prints the bare name.
fn parse_default(text: &str) -> Option<String> {
    let t = text.trim();
    (!t.is_empty()).then(|| t.to_string())
}

// ---------------------------------------------------------------- the pactl runner

#[derive(Debug, PartialEq, Eq)]
pub enum RunError {
    Missing,
    Failed(String),
}

pub trait Runner {
    /// Runs `pactl args` (C locale); stdout on success.
    fn run(&mut self, args: &[&str]) -> Result<String, RunError>;
}

pub struct Pactl;

impl Runner for Pactl {
    fn run(&mut self, args: &[&str]) -> Result<String, RunError> {
        match Command::new("pactl").args(args).env("LC_ALL", "C").output() {
            Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
            Ok(o) => Err(RunError::Failed(String::from_utf8_lossy(&o.stderr).trim().to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(RunError::Missing),
            Err(e) => Err(RunError::Failed(e.to_string())),
        }
    }
}

// ---------------------------------------------------------------- slots and the restore decision

/// One direction's bookkeeping.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    /// The desktop's default before Underworld changed it.
    pub noted: Option<String>,
    /// What Underworld made the default.
    pub set: Option<String>,
}

/// What to make the default again on exit / "Desktop default": the noted device, only when
/// Underworld set the default and it is still the one Underworld set.
pub fn restore_target<'a>(slot: &'a Slot, current: Option<&str>) -> Option<&'a str> {
    let set = slot.set.as_deref()?;
    let noted = slot.noted.as_deref()?;
    (current == Some(set) && noted != set).then_some(noted)
}

/// The crash file: both slots.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionFile {
    #[serde(default)]
    pub output: Slot,
    #[serde(default)]
    pub input: Slot,
}

/// `$XDG_DATA_HOME/underworld` (default `$HOME/.local/share/underworld`).
pub fn data_dir_from(xdg: Option<std::ffi::OsString>, home: Option<std::ffi::OsString>) -> Option<PathBuf> {
    let base = xdg
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.filter(|s| !s.is_empty()).map(|h| PathBuf::from(h).join(".local").join("share")))?;
    Some(base.join("underworld"))
}

pub fn session_file_path() -> Option<PathBuf> {
    data_dir_from(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME")).map(|d| d.join(FILE_NAME))
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().ok_or_else(|| std::io::Error::other("no directory"))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{FILE_NAME}.tmp-{}", std::process::id()));
    let r = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

// ---------------------------------------------------------------- the engine

/// The logic, independent of threads (tested with a mock runner).
pub struct Engine<R: Runner> {
    run: R,
    file: Option<PathBuf>,
    pref: [Option<String>; 2],
    slot: [Slot; 2],
    devs: [Vec<Device>; 2],
    cur: [Option<String>; 2],
    available: bool,
    json_ok: bool,
}

const KINDS: [Kind; 2] = [Kind::Output, Kind::Input];

impl<R: Runner> Engine<R> {
    pub fn new(run: R, file: Option<PathBuf>, output: Option<String>, input: Option<String>) -> Self {
        Self {
            run,
            file,
            pref: [output.filter(|s| !s.is_empty()), input.filter(|s| !s.is_empty())],
            slot: Default::default(),
            devs: Default::default(),
            cur: Default::default(),
            available: true,
            json_ok: true,
        }
    }

    /// Crash recovery, then the preferences.
    pub fn startup(&mut self) {
        self.recover();
        self.refresh();
    }

    /// Puts back what a crashed session left changed and deletes its file. `None` without a
    /// file; otherwise the slots whose noted device could not be made the default again.
    /// The file stays when the current defaults cannot be read.
    fn recover(&mut self) -> Option<[Slot; 2]> {
        let p = self.file.clone()?;
        let text = std::fs::read_to_string(&p).ok()?;
        let mut failed = <[Slot; 2]>::default();
        match serde_json::from_str::<SessionFile>(&text) {
            Ok(f) => {
                log::info!("[audio] restoring the desktop defaults from an earlier session");
                self.read_defaults();
                self.slot = [f.output, f.input];
                if KINDS.iter().any(|k| self.slot[k.idx()].set.is_some() && self.cur[k.idx()].is_none()) {
                    log::warn!("[audio] cannot read the current defaults; keeping {}", p.display());
                    self.slot = Default::default();
                    return None;
                }
                for k in KINDS {
                    let slot = self.slot[k.idx()].clone();
                    if !self.restore(k) {
                        failed[k.idx()] = slot;
                    }
                }
            }
            Err(e) => log::warn!("[audio] ignoring an unreadable {}: {e}", p.display()),
        }
        let _ = std::fs::remove_file(&p);
        Some(failed)
    }

    /// Re-reads devices and defaults; applies a preferred device that has (re)appeared.
    pub fn refresh(&mut self) {
        self.read_devices();
        if !self.available {
            return;
        }
        self.read_defaults();
        for k in KINDS {
            self.apply(k, false);
        }
        self.persist();
    }

    /// The user chose a device (`None`: desktop default); the preference is already saved.
    pub fn choose(&mut self, kind: Kind, name: Option<String>) {
        self.pref[kind.idx()] = name.filter(|s| !s.is_empty());
        self.read_devices();
        if !self.available {
            return;
        }
        self.read_defaults();
        if self.pref[kind.idx()].is_some() {
            self.apply(kind, true);
        } else {
            self.restore(kind);
        }
        self.persist();
    }

    /// "Use desktop defaults": both preferences cleared (and saved by the caller).
    pub fn use_defaults(&mut self) {
        self.pref = [None, None];
        self.read_devices();
        if !self.available {
            return;
        }
        self.read_defaults();
        for k in KINDS {
            self.restore(k);
        }
        self.persist();
    }

    /// Exit: put back what Underworld changed (and still owns), drop the crash file.
    pub fn shutdown(&mut self) {
        if self.available {
            self.read_defaults();
            for k in KINDS {
                self.restore(k);
            }
        }
        self.persist();
    }

    /// A preferred device is not connected (the worker keeps polling).
    pub fn waiting(&self) -> bool {
        self.available && KINDS.iter().any(|k| self.pref[k.idx()].as_ref().is_some_and(|p| !self.devs[k.idx()].iter().any(|d| &d.name == p)))
    }

    #[cfg(test)]
    pub fn slots(&self) -> &[Slot; 2] {
        &self.slot
    }

    /// The `AudioDevices` signal body.
    pub fn snapshot(&self) -> String {
        let list = |k: Kind| -> Vec<serde_json::Value> {
            let mut v: Vec<_> = self.devs[k.idx()].iter().map(|d| serde_json::json!({"name": d.name, "desc": d.desc, "connected": true})).collect();
            if let Some(p) = &self.pref[k.idx()] {
                if !self.devs[k.idx()].iter().any(|d| &d.name == p) {
                    v.push(serde_json::json!({"name": p, "desc": p, "connected": false}));
                }
            }
            v
        };
        serde_json::json!({
            "available": self.available,
            "outputs": list(Kind::Output),
            "inputs": list(Kind::Input),
            "output": self.pref[0],
            "input": self.pref[1],
        })
        .to_string()
    }

    // -------- internals

    fn read_devices(&mut self) {
        for k in KINDS {
            let list = if self.json_ok {
                match self.run.run(&["--format=json", "list", k.list()]) {
                    Ok(t) => match parse_json(&t) {
                        Some(d) => Some(d),
                        None => {
                            self.json_ok = false;
                            None
                        }
                    },
                    Err(RunError::Missing) => {
                        self.available = false;
                        return;
                    }
                    Err(RunError::Failed(_)) => {
                        self.json_ok = false;
                        None
                    }
                }
            } else {
                None
            };
            let list = match list {
                Some(l) => l,
                None => match self.run.run(&["list", k.list()]) {
                    Ok(t) => parse_plain(&t),
                    Err(RunError::Missing) => {
                        self.available = false;
                        return;
                    }
                    Err(RunError::Failed(e)) => {
                        log::warn!("[audio] pactl list {}: {e}", k.list());
                        // Keep the old list (a failed read is not "all devices gone").
                        self.devs[k.idx()].clone()
                    }
                },
            };
            self.devs[k.idx()] = list;
        }
        self.available = true;
    }

    fn read_defaults(&mut self) {
        for k in KINDS {
            self.cur[k.idx()] = self.run.run(&[k.get_default()]).ok().and_then(|t| parse_default(&t));
        }
    }

    /// Makes the preferred device the default. Unforced: only when the device is connected and
    /// Underworld has not already done so for it (a default changed elsewhere stays).
    fn apply(&mut self, kind: Kind, force: bool) {
        let i = kind.idx();
        let Some(pref) = self.pref[i].clone() else { return };
        if !self.devs[i].iter().any(|d| d.name == pref) {
            // Gone: the desktop picked another default; a later reappearance is applied afresh.
            self.slot[i] = Slot::default();
            return;
        }
        if self.cur[i].as_deref() == Some(pref.as_str()) {
            if self.slot[i].set.as_deref() != Some(pref.as_str()) {
                self.slot[i] = Slot::default(); // already the desktop's choice: nothing to restore
            }
            return;
        }
        if !force && self.slot[i].set.as_deref() == Some(pref.as_str()) {
            return; // changed elsewhere since: not fought
        }
        if self.cur[i] != self.slot[i].set {
            self.slot[i].noted = self.cur[i].clone();
        }
        match self.run.run(&[kind.set_default(), &pref]) {
            Ok(_) => {
                self.slot[i].set = Some(pref.clone());
                self.cur[i] = Some(pref);
            }
            Err(e) => {
                log::warn!("[audio] {} {pref}: {e:?}", kind.set_default());
                if self.slot[i].set.is_none() {
                    self.slot[i] = Slot::default();
                }
            }
        }
    }

    /// Puts the noted default back when Underworld still owns the current one; forgets the slot.
    /// `false` when the device could not be made the default.
    fn restore(&mut self, kind: Kind) -> bool {
        let i = kind.idx();
        let mut ok = true;
        if let Some(t) = restore_target(&self.slot[i], self.cur[i].as_deref()).map(str::to_string) {
            match self.run.run(&[kind.set_default(), &t]) {
                Ok(_) => self.cur[i] = Some(t),
                Err(e) => {
                    log::warn!("[audio] restoring {t}: {e:?}");
                    ok = false;
                }
            }
        }
        self.slot[i] = Slot::default();
        ok
    }

    /// The crash file exists exactly while Underworld holds a changed default.
    fn persist(&mut self) {
        let Some(p) = self.file.clone() else { return };
        if self.slot.iter().all(|s| s.set.is_none()) {
            let _ = std::fs::remove_file(&p);
            return;
        }
        let f = SessionFile { output: self.slot[0].clone(), input: self.slot[1].clone() };
        if let Err(e) = write_atomic(&p, &serde_json::to_string(&f).unwrap_or_default()) {
            log::warn!("[audio] writing {}: {e}", p.display());
        }
    }
}

/// Undoes what a crashed session's preferences left changed, before anything notes the
/// desktop's defaults. See [`Engine::recover`] for the result.
pub fn recover_session<R: Runner>(run: R, file: Option<PathBuf>) -> Option<[Slot; 2]> {
    Engine::new(run, file, None, None).recover()
}

// ---------------------------------------------------------------- the worker and its handle

enum Req {
    Watch(bool),
    Choose(Kind, Option<String>),
    UseDefaults,
    Shutdown(Sender<()>),
}

pub struct Audio {
    tx: Sender<Req>,
    rx: Receiver<String>,
    last: Option<String>,
    done: bool,
}

impl Audio {
    pub fn spawn(output: Option<String>, input: Option<String>) -> Self {
        let (tx, req_rx) = mpsc::channel::<Req>();
        let (out_tx, rx) = mpsc::channel::<String>();
        let file = session_file_path();
        let spawned = std::thread::Builder::new().name("audio".into()).spawn(move || worker(Engine::new(Pactl, file, output, input), req_rx, out_tx));
        if let Err(e) = spawned {
            log::warn!("[audio] cannot start the worker ({e}); audio devices stay as they are");
        }
        Self { tx, rx, last: None, done: false }
    }

    /// `audio.watch_devices {"on": bool}`: poll while the Audio page is open.
    pub fn call(&mut self, name: &str, args_json: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            on: bool,
        }
        match name {
            "audio.watch_devices" => {
                let a: Args = serde_json::from_str(args_json).map_err(|e| format!("bad arguments: {e}"))?;
                self.tx.send(Req::Watch(a.on)).map_err(|_| "the audio worker stopped".to_string())?;
                Ok(String::new())
            }
            other => Err(format!("unknown host call {other}")),
        }
    }

    /// The user picked a device (the preference is already saved).
    pub fn choose(&self, kind: Kind, name: Option<String>) {
        let _ = self.tx.send(Req::Choose(kind, name));
    }

    pub fn use_defaults(&self) {
        let _ = self.tx.send(Req::UseDefaults);
    }

    /// Once a frame: the new signal body when the devices or preferences changed.
    pub fn tick(&mut self) -> Option<String> {
        let mut latest = None;
        while let Ok(s) = self.rx.try_recv() {
            latest = Some(s);
        }
        let s = latest.filter(|s| Some(s) != self.last.as_ref())?;
        self.last = Some(s.clone());
        Some(s)
    }

    pub fn last_json(&self) -> Option<String> {
        self.last.clone()
    }

    /// Restores the desktop defaults (waits for the worker; bounded). Idempotent.
    pub fn shutdown(&mut self) {
        if std::mem::replace(&mut self.done, true) {
            return;
        }
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.tx.send(Req::Shutdown(ack_tx)).is_ok() && ack_rx.recv_timeout(SHUTDOWN_WAIT).is_err() {
            log::warn!("[audio] the worker did not finish restoring the defaults");
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker<R: Runner>(mut e: Engine<R>, rx: Receiver<Req>, tx: Sender<String>) {
    e.startup();
    if tx.send(e.snapshot()).is_err() {
        e.shutdown();
        return;
    }
    let mut watching = false;
    loop {
        let wait = if watching { Some(WATCH_POLL) } else if e.waiting() { Some(MISSING_POLL) } else { None };
        let msg = match wait {
            Some(d) => rx.recv_timeout(d),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match msg {
            Ok(Req::Watch(on)) => {
                watching = on;
                if on {
                    e.refresh();
                }
            }
            Ok(Req::Choose(k, n)) => e.choose(k, n),
            Ok(Req::UseDefaults) => e.use_defaults(),
            Ok(Req::Shutdown(ack)) => {
                e.shutdown();
                let _ = ack.send(());
                return;
            }
            Err(RecvTimeoutError::Timeout) => e.refresh(),
            Err(RecvTimeoutError::Disconnected) => {
                e.shutdown();
                return;
            }
        }
        if tx.send(e.snapshot()).is_err() {
            e.shutdown();
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// A fake pactl: devices, defaults, and a log of every `set-default-*`.
    #[derive(Default)]
    struct Mock {
        sinks: Vec<&'static str>,
        sources: Vec<&'static str>,
        defaults: BTreeMap<&'static str, String>,
        sets: Vec<String>,
        missing: bool,
        no_json: bool,
    }

    impl Runner for std::rc::Rc<std::cell::RefCell<Mock>> {
        fn run(&mut self, args: &[&str]) -> Result<String, RunError> {
            let mut m = self.borrow_mut();
            if m.missing {
                return Err(RunError::Missing);
            }
            let dev = |n: &str, src: bool| {
                if src {
                    format!(r#"{{"name":"{n}","description":"Desc {n}","monitor_of_sink":null}}"#)
                } else {
                    format!(r#"{{"name":"{n}","description":"Desc {n}"}}"#)
                }
            };
            match args {
                ["--format=json", "list", what] if !m.no_json => {
                    let src = *what == "sources";
                    let names = if src { &m.sources } else { &m.sinks };
                    let mut items: Vec<String> = names.iter().map(|n| dev(n, src)).collect();
                    if src {
                        items.push(r#"{"name":"alsa_output.x.monitor","description":"Monitor","monitor_of_sink":"x"}"#.into());
                    }
                    Ok(format!("[{}]", items.join(",")))
                }
                ["--format=json", ..] => Err(RunError::Failed("unrecognized option".into())),
                ["list", what] => {
                    let src = *what == "sources";
                    let (names, head) = if src { (&m.sources, "Source") } else { (&m.sinks, "Sink") };
                    Ok(names.iter().enumerate().map(|(i, n)| format!("{head} #{i}\n\tState: IDLE\n\tName: {n}\n\tDescription: Desc {n}\n")).collect())
                }
                ["get-default-sink"] => Ok(format!("{}\n", m.defaults.get("sink").cloned().unwrap_or_default())),
                ["get-default-source"] => Ok(format!("{}\n", m.defaults.get("source").cloned().unwrap_or_default())),
                [cmd @ ("set-default-sink" | "set-default-source"), name] => {
                    let key = if *cmd == "set-default-sink" { "sink" } else { "source" };
                    m.defaults.insert(key, name.to_string());
                    m.sets.push(format!("{key}={name}"));
                    Ok(String::new())
                }
                other => Err(RunError::Failed(format!("unexpected {other:?}"))),
            }
        }
    }

    type M = std::rc::Rc<std::cell::RefCell<Mock>>;

    fn mock() -> M {
        let m = Mock {
            sinks: vec!["spk", "hdmi"],
            sources: vec!["mic", "cam"],
            defaults: BTreeMap::from([("sink", "spk".to_string()), ("source", "mic".to_string())]),
            ..Default::default()
        };
        std::rc::Rc::new(std::cell::RefCell::new(m))
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("underworld-audio-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d.join("underworld").join(FILE_NAME)
    }

    #[test]
    fn parses_json_and_plain() {
        let j = r#"[{"name":"a","description":"Speakers"},{"name":"b.monitor","description":"M"},{"name":"c","description":""},{"name":"d","description":"Mon","monitor_of_sink":"a"}]"#;
        let d = parse_json(j).unwrap();
        assert_eq!(d, vec![Device { name: "a".into(), desc: "Speakers".into() }, Device { name: "c".into(), desc: "c".into() }]);
        assert!(parse_json("pactl: unrecognized option").is_none());
        let plain = "Source #1\n\tState: SUSPENDED\n\tName: alsa_output.pci.monitor\n\tDescription: Monitor of X\n\nSource #2\n\tState: RUNNING\n\tName: alsa_input.usb-Mic\n\tDescription: USB Mic\n\tProperties:\n\t\tdevice.description = \"x\"\n\nSource #3\n\tName: bare\n";
        let d = parse_plain(plain);
        assert_eq!(d, vec![Device { name: "alsa_input.usb-Mic".into(), desc: "USB Mic".into() }, Device { name: "bare".into(), desc: "bare".into() }]);
        assert_eq!(parse_default("spk\n"), Some("spk".into()));
        assert_eq!(parse_default("\n"), None);
    }

    #[test]
    fn restore_decision() {
        let s = Slot { noted: Some("spk".into()), set: Some("hdmi".into()) };
        assert_eq!(restore_target(&s, Some("hdmi")), Some("spk"));
        assert_eq!(restore_target(&s, Some("other")), None, "changed elsewhere");
        assert_eq!(restore_target(&s, None), None);
        assert_eq!(restore_target(&Slot { noted: Some("spk".into()), set: None }, Some("spk")), None);
        assert_eq!(restore_target(&Slot { noted: None, set: Some("hdmi".into()) }, Some("hdmi")), None);
    }

    #[test]
    fn applies_notes_and_restores() {
        let m = mock();
        let path = tmp("apply");
        let mut e = Engine::new(m.clone(), Some(path.clone()), Some("hdmi".into()), None);
        e.startup();
        assert_eq!(m.borrow().sets, ["sink=hdmi"]);
        assert_eq!(e.slots()[0], Slot { noted: Some("spk".into()), set: Some("hdmi".into()) });
        assert!(path.exists(), "crash file while a default is changed");
        // Polling does not set it again.
        e.refresh();
        assert_eq!(m.borrow().sets.len(), 1);
        e.shutdown();
        assert_eq!(m.borrow().sets, ["sink=hdmi", "sink=spk"]);
        assert!(!path.exists());
    }

    #[test]
    fn outside_changes_are_not_fought_or_restored() {
        let m = mock();
        let path = tmp("outside");
        let mut e = Engine::new(m.clone(), Some(path), Some("hdmi".into()), Some("cam".into()));
        e.startup();
        assert_eq!(m.borrow().sets, ["sink=hdmi", "source=cam"]);
        // The user switches the speakers in GNOME.
        m.borrow_mut().defaults.insert("sink", "spk".into());
        e.refresh();
        assert_eq!(m.borrow().sets.len(), 2, "not fought");
        e.shutdown();
        // The sink stays what the user chose; only the microphone is put back.
        assert_eq!(m.borrow().sets, ["sink=hdmi", "source=cam", "source=mic"]);
    }

    #[test]
    fn late_device_is_applied_and_listed_meanwhile() {
        let m = mock();
        m.borrow_mut().sinks = vec!["spk"];
        let mut e = Engine::new(m.clone(), None, Some("usb".into()), None);
        e.startup();
        assert!(m.borrow().sets.is_empty() && e.waiting());
        let snap: serde_json::Value = serde_json::from_str(&e.snapshot()).unwrap();
        assert_eq!(snap["outputs"][1], serde_json::json!({"name":"usb","desc":"usb","connected":false}));
        assert_eq!(snap["inputs"].as_array().unwrap().len(), 2, "monitors excluded");
        m.borrow_mut().sinks.push("usb");
        e.refresh();
        assert_eq!(m.borrow().sets, ["sink=usb"]);
        assert!(!e.waiting());
        // Unplugged and plugged again: applied afresh, the noted default is the new one.
        m.borrow_mut().sinks.retain(|s| *s != "usb");
        m.borrow_mut().defaults.insert("sink", "hdmi".into());
        e.refresh();
        assert_eq!(e.slots()[0], Slot::default());
        m.borrow_mut().sinks.push("usb");
        e.refresh();
        assert_eq!(e.slots()[0], Slot { noted: Some("hdmi".into()), set: Some("usb".into()) });
    }

    #[test]
    fn choosing_and_desktop_default() {
        let m = mock();
        let mut e = Engine::new(m.clone(), None, None, None);
        e.startup();
        assert!(m.borrow().sets.is_empty());
        e.choose(Kind::Input, Some("cam".into()));
        e.choose(Kind::Input, Some("mic".into()));
        // cam -> mic: mic is the noted original, so it is simply the default again.
        assert_eq!(m.borrow().defaults["source"], "mic");
        assert_eq!(e.slots()[1].noted.as_deref(), Some("mic"));
        e.choose(Kind::Output, Some("hdmi".into()));
        e.choose(Kind::Input, None);
        assert_eq!(m.borrow().defaults["source"], "mic");
        e.use_defaults();
        assert_eq!(m.borrow().defaults["sink"], "spk");
        assert_eq!(*e.slots(), [Slot::default(), Slot::default()]);
    }

    #[test]
    fn crash_file_round_trip() {
        let m = mock();
        let path = tmp("crash");
        {
            let mut e = Engine::new(m.clone(), Some(path.clone()), Some("hdmi".into()), None);
            e.startup();
            // The process dies here: no shutdown.
        }
        assert!(path.exists());
        let f: SessionFile = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(f.output, Slot { noted: Some("spk".into()), set: Some("hdmi".into()) });
        // Next start, no preference: the file restores first, then is deleted.
        let mut e = Engine::new(m.clone(), Some(path.clone()), None, None);
        e.startup();
        assert_eq!(m.borrow().defaults["sink"], "spk");
        assert!(!path.exists());
        // A crash file whose default was changed since restores nothing.
        std::fs::write(&path, r#"{"output":{"noted":"spk","set":"hdmi"}}"#).unwrap();
        let before = m.borrow().sets.len();
        Engine::new(m.clone(), Some(path.clone()), None, None).startup();
        assert_eq!(m.borrow().sets.len(), before);
        assert!(!path.exists());
    }

    #[test]
    fn plain_fallback_and_missing_pactl() {
        let m = mock();
        m.borrow_mut().no_json = true;
        let mut e = Engine::new(m.clone(), None, None, None);
        e.startup();
        let snap: serde_json::Value = serde_json::from_str(&e.snapshot()).unwrap();
        assert_eq!(snap["outputs"][0]["desc"], "Desc spk");
        assert_eq!(snap["available"], true);
        m.borrow_mut().missing = true;
        e.refresh();
        let snap: serde_json::Value = serde_json::from_str(&e.snapshot()).unwrap();
        assert_eq!(snap["available"], false);
    }

    #[test]
    fn data_dir_follows_xdg() {
        let p = |a: Option<&str>, b: Option<&str>| data_dir_from(a.map(Into::into), b.map(Into::into));
        assert_eq!(p(Some("/x/data"), Some("/h")), Some(PathBuf::from("/x/data/underworld")));
        assert_eq!(p(Some("rel"), Some("/h")), Some(PathBuf::from("/h/.local/share/underworld")));
        assert_eq!(p(None, None), None);
    }

    #[test]
    fn host_calls_and_signal_dedupe() {
        let (tx, rx) = mpsc::channel();
        let (stx, srx) = mpsc::channel();
        let mut a = Audio { tx, rx: srx, last: None, done: true };
        assert!(a.call("audio.watch_devices", r#"{"on":true}"#).is_ok());
        assert!(matches!(rx.try_recv(), Ok(Req::Watch(true))));
        assert!(a.call("audio.watch_devices", "{}").is_err());
        assert!(a.call("audio.nope", "{}").is_err());
        stx.send("{}".into()).unwrap();
        assert_eq!(a.tick().as_deref(), Some("{}"));
        stx.send("{}".into()).unwrap();
        assert!(a.tick().is_none());
        assert!(is_key("underworld_audio_output") && is_key(KEY_DEFAULTS) && !is_key("underworld_settings"));
    }
}
