//! The dashboard on KWin: which windows are in VR, where they go, what VR may do with them. The
//! rules are those of the GNOME extension (extension.js); CONCEPT/DBUS.md describes them.
//!
//! One thread owns all state and works through [`Msg`]s: D-Bus calls, the KWin script's events
//! (kwin/underworld.js) and KWin's Wayland events.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use underworld_layout::ext::CELL;
use underworld_layout::predict::{TILE_GAP, drop_in_row};
use serde::Deserialize;
use serde_json::{Value, json};
use zbus::blocking::Connection;
use zbus::blocking::fdo::DBusProxy;
use zbus::message::{Message, Type};

use crate::access::{Approvals, exe_of, test_trust};
use crate::apps::Apps;
use crate::geometry::{Rect, desktop_rect, fits_desktop, limits, monitor_size, near_size, settled};
use crate::tray::{Choice, Tray};
use crate::wl::{self, Kwin, Output, Stream};

pub const BUS: &str = "org.underworld.Bridge";
const PATH: &str = "/org/underworld/Bridge";
const IFACE: &str = "org.underworld.Bridge1";
const SCRIPT_IFACE: &str = "org.underworld.KWin1";
const INVALID: &str = "org.freedesktop.DBus.Error.InvalidArgs";

/// The dashboard's output: KWin calls it `Virtual-` and this.
const OUTPUT: &str = "underworld-vr";
/// Empty space between the desk's monitors and the dashboard's: the mouse can't cross it.
const MONITOR_GAP: i32 = 200;
const UI_SCALES: [f64; 11] = [1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 2.75, 3.0, 3.5, 4.0];

const DASH_PX: std::ops::RangeInclusive<i32> = 640..=8192;
const CONSENT: Duration = Duration::from_secs(120);
const KEEPALIVE: Duration = Duration::from_secs(10);
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
const SCALE_TIMEOUT: Duration = Duration::from_secs(4);
/// How long to wait for the script to confirm that a window is on top.
const SYNC_TIMEOUT: Duration = Duration::from_millis(150);
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(5);
const LAYOUT_DELAY: Duration = Duration::from_millis(30);
const SETTLE: [u64; 4] = [150, 400, 900, 1600];
const FRESH: Duration = Duration::from_millis(350);
const STUCK: Duration = Duration::from_secs(2);
const STUCK_ATTEMPTS: u32 = 3;
const CORRECTIONS: u32 = 4;
const CORRECTION_WINDOW: Duration = Duration::from_secs(3);
const KEEP_DESKTOP: Duration = Duration::from_millis(2500);
const RESTORE_RETRY: Duration = Duration::from_millis(150);
const RESTORE_GIVE_UP: Duration = Duration::from_millis(600);
/// How long a stream outlives its use. PipeWire gives the number of a closed one to the next, and
/// VR would take that for the stream it still has.
const STREAM_LINGER: Duration = Duration::from_secs(1);
const TYPE_MAX: usize = 4000;
const TYPE_PENDING_MAX: usize = 4100;
const TYPE_INTERVAL: Duration = Duration::from_millis(4);
const TEXT_FOCUS_DEBOUNCE: Duration = Duration::from_millis(150);
/// The desk mouse has the pointer again once it moves this long after VR's last motion.
const VR_POINTER: Duration = Duration::from_millis(150);
/// A window that appears this soon after a click or key press in VR was opened by it.
const VR_LAUNCH: Duration = Duration::from_secs(30);
/// Focus changes this soon after something of ours or a closed window are not the user's.
const FOCUS_QUIET: Duration = Duration::from_millis(600);
/// The bridge ends when nobody has used it for this long; D-Bus starts it again.
const UNUSED: Duration = Duration::from_secs(60);

const KEY_RETURN: u32 = 0xff0d;
const KEY_TAB: u32 = 0xff09;

pub enum Msg {
    Bus(Message),
    Kwin(wl::Event),
    Tray(Choice),
    Quit,
}

/// What the script says about a window.
#[derive(Debug, Clone, Deserialize, PartialEq)]
struct Facts {
    title: String,
    pid: i64,
    app: String,
    cls: String,
    name: String,
    eligible: bool,
    /// The host's own window for drags (crates/underworld-dnd).
    #[serde(default)]
    drag: bool,
    menu: bool,
    shell: bool,
    parent: Option<String>,
    rect: Rect,
    output: String,
    min: [f64; 2],
    max: [f64; 2],
    resizable: bool,
    minimized: bool,
    fullscreen: bool,
    maximized: u32,
}

#[derive(Debug, Clone, Deserialize)]
struct Screen {
    name: String,
    rect: Rect,
    scale: f64,
    area: Rect,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ScriptEvent {
    windows: HashMap<String, Option<Facts>>,
    order: Option<Vec<String>>,
    #[serde(deserialize_with = "present")]
    active: Option<Option<String>>,
    cursor: Option<[f64; 2]>,
    screens: Option<Vec<Screen>>,
    primary: Option<String>,
    done: Option<u64>,
}

/// Tells `"active": null` from no `active` at all.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

/// Where and how a window was on the desktop.
#[derive(Debug, Clone)]
struct Place {
    output: String,
    area: Rect,
    /// Its normal size and place; `None` if only seen maximized or the like.
    rect: Option<Rect>,
    maximized: u32,
    fullscreen: bool,
    minimized: bool,
}

struct Restore {
    target: Place,
    since: Instant,
    retried: bool,
    close: bool,
}

struct WindowStream {
    id: u64,
    stream: Option<Stream>,
    node: u32,
    failed: bool,
    /// Not needed since then.
    idle: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Pin {
    Left,
    Right,
    Detached,
}

struct Dash {
    /// As opened, physical px.
    size: (f64, f64),
    scale: f64,
    owner: String,
    hidden: bool,
    view_closed: bool,
    stream: Option<Stream>,
    id: u64,
    node: u32,
    /// KWin's name of the output, once it is there.
    output: Option<String>,
    /// Set the first time the output has its scale.
    ready: bool,
    monitor: (f64, f64),
    /// The desk's own outputs, to keep as they are.
    others: Vec<Output>,
    opening: Option<Message>,
    scaling: Option<(Message, f64)>,
}

impl Dash {
    fn gap(&self) -> f64 {
        (2.0 * TILE_GAP as f64 / self.scale).round()
    }
    fn view_open(&self) -> bool {
        !self.view_closed && !self.hidden
    }
    fn largest(&self) -> (f64, f64) {
        ((1.25 * self.size.0 / self.scale).floor(), (1.4 * self.size.1 / self.scale).floor())
    }
}

/// A closed dashboard whose output stays until its windows are back on the desktop.
struct Closing {
    stream: Option<Stream>,
    others: Vec<Output>,
}

struct Correction {
    since: Instant,
    count: u32,
    level: u32,
    until: Instant,
}

struct Stuck {
    since: Instant,
    attempts: u32,
}

struct VrPointer {
    x: f64,
    y: f64,
    at: Instant,
}

struct Consent {
    notification: u32,
    exe: String,
    call: Message,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Timer {
    Layout,
    Items,
    Settle { last: bool },
    Fresh(u32),
    Stuck(u32),
    Correct,
    Restores,
    Type,
    Keepalive,
    Open(u64),
    Scale,
    Outputs,
    Streams,
    Consent(u32),
    TextFocus,
    Unused,
}

struct Fault(String, String);

type Answer<T = ()> = std::result::Result<T, Fault>;

fn fault(name: &str, text: impl Into<String>) -> Fault {
    let name = if name.contains('.') { name.into() } else { format!("{IFACE}.Error.{name}") };
    Fault(name, text.into())
}

fn failed(text: impl Into<String>) -> Fault {
    fault("Failed", text)
}

impl From<zbus::Error> for Fault {
    fn from(e: zbus::Error) -> Self {
        fault(INVALID, e.to_string())
    }
}

/// What a call answers.
enum Reply {
    Nothing,
    Text(String),
    Number(u32),
    Bool(bool),
    /// Answered later.
    Later,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Held {
    Button(u32),
    Key(u32),
    Sym(u32),
}

pub struct Bridge {
    bus: Connection,
    kwin: Kwin,
    /// KWin's own bus name: only it may speak for the script.
    kwin_name: String,
    rx: Receiver<Msg>,
    tx: std::sync::mpsc::Sender<Msg>,
    backlog: VecDeque<Msg>,
    timers: Vec<(Instant, Timer)>,
    apps: Apps,
    favourites: Vec<String>,
    approvals: Approvals,
    clients: HashMap<String, String>,
    denied: HashSet<String>,
    consent: Option<Consent>,
    tray: Option<Tray>,

    // The desktop, as the script last told it.
    ids: HashMap<String, u32>,
    next_window: u32,
    windows: BTreeMap<u32, (String, Facts)>,
    order: Vec<u32>,
    active: Option<u32>,
    cursor: (f64, f64),
    screens: Vec<Screen>,
    primary: String,
    // What of it is still to be looked at.
    created: Vec<u32>,
    changed: HashMap<u32, Facts>,
    gone: Vec<u32>,
    screens_changed: bool,
    active_changed: Option<Option<u32>>,
    cursor_changed: bool,

    // The script.
    waiting: Option<Message>,
    commands: Vec<Value>,
    sync: u64,
    synced: u64,

    dash: Option<Dash>,
    closing: Option<Closing>,
    /// In row order. The one that is not locked is the main window, always first.
    tiles: Vec<u32>,
    locked: HashSet<u32>,
    /// The slot a detached window was carried out of.
    origins: HashMap<u32, i32>,
    pins: Vec<(u32, Pin)>,
    cells: HashMap<u32, usize>,
    sizes: HashMap<u32, (f64, f64)>,
    /// Windows the script holds for VR.
    taken: HashSet<u32>,
    fresh: HashMap<u32, Instant>,
    corrections: HashMap<u32, Correction>,
    pending_corrections: HashSet<u32>,
    blocked: HashMap<u32, &'static str>,
    stuck: HashMap<u32, Stuck>,
    saved: HashMap<u32, Option<Place>>,
    desktop: HashMap<u32, (Rect, Rect, String)>,
    natural: HashMap<u32, (f64, f64)>,
    /// Where the desk's windows were before the monitor came or changed its scale: KWin resizes X11
    /// windows then. With how often each was put back.
    keep: HashMap<u32, (Place, u32)>,
    keep_until: Instant,
    restoring: HashMap<u32, Restore>,
    last_shown: Vec<u32>,
    last_locked: Vec<u32>,
    pending_apps: HashMap<String, Instant>,
    opened_from: HashMap<u32, (bool, bool)>,
    streams: HashMap<u32, WindowStream>,
    next_stream: u64,

    held: HashSet<Held>,
    typing: VecDeque<u32>,
    pointer: Option<VrPointer>,
    /// The drag window is under the pointer.
    drag_up: bool,
    pointer_waits: Option<(f64, f64)>,
    desk: Option<(f64, f64)>,
    vr_input: Option<Instant>,
    vr_press: Option<Instant>,
    desk_input: Option<Instant>,
    desk_busy: bool,
    quiet_until: Instant,
    screen_locked: bool,
    text_active: bool,
    text_sent: Option<u32>,
    last_layout: String,
    unused_since: Instant,
    quit: bool,
}

fn win(n: u32) -> String {
    format!("win:{n}")
}

/// The window's cell and the position on the monitor, from one VR sent (extension: fromCell).
fn from_cell(x: f64) -> (usize, f64) {
    let cell = ((x + CELL as f64 / 4.0) / CELL as f64).floor().max(0.0);
    (cell as usize, x - cell * CELL as f64)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Windows that ask for passwords or permissions never go to VR.
fn is_guarded(f: &Facts) -> bool {
    ["polkit", "pinentry", "ksecretd", "kwallet"].iter().any(|n| f.cls.to_lowercase().contains(n) || f.app.to_lowercase().contains(n))
}

impl Bridge {
    pub fn new(bus: Connection, kwin: Kwin, kwin_name: String, tx: std::sync::mpsc::Sender<Msg>, rx: Receiver<Msg>) -> Self {
        let now = Instant::now();
        let apps = Apps::load();
        Self {
            favourites: apps.favourites(),
            approvals: Approvals::new(&crate::access::config_dir()),
            screen_locked: property(&bus, "org.freedesktop.ScreenSaver", "/ScreenSaver", None),
            text_active: property(&bus, "org.kde.KWin", "/VirtualKeyboard", Some("active")),
            bus, kwin, kwin_name, rx, tx, apps,
            backlog: VecDeque::new(),
            timers: vec![(now + KEEPALIVE, Timer::Keepalive), (now + UNUSED, Timer::Unused)],
            clients: HashMap::new(), denied: HashSet::new(), consent: None, tray: None,
            ids: HashMap::new(), next_window: 1, windows: BTreeMap::new(), order: vec![], active: None, cursor: (0.0, 0.0),
            screens: vec![], primary: String::new(), created: vec![], changed: HashMap::new(), gone: vec![],
            screens_changed: false, active_changed: None, cursor_changed: false,
            waiting: None, commands: vec![], sync: 0, synced: 0,
            dash: None, closing: None, tiles: vec![], locked: HashSet::new(), origins: HashMap::new(), pins: vec![],
            cells: HashMap::new(), sizes: HashMap::new(), taken: HashSet::new(), fresh: HashMap::new(),
            corrections: HashMap::new(), pending_corrections: HashSet::new(), blocked: HashMap::new(), stuck: HashMap::new(),
            saved: HashMap::new(), desktop: HashMap::new(), natural: HashMap::new(), keep: HashMap::new(), keep_until: now, restoring: HashMap::new(),
            last_shown: vec![], last_locked: vec![], pending_apps: HashMap::new(), opened_from: HashMap::new(),
            streams: HashMap::new(), next_stream: 1,
            held: HashSet::new(), typing: VecDeque::new(), pointer: None, drag_up: false, pointer_waits: None, desk: None,
            vr_input: None, vr_press: None, desk_input: None, desk_busy: false, quiet_until: now,
            text_sent: None, last_layout: String::new(), unused_since: now, quit: false,
        }
    }

    /// Handles only the script until it has told what is on the desktop; callers wait.
    pub fn wait_for_script(&mut self) -> Result<()> {
        let end = Instant::now() + SCRIPT_TIMEOUT;
        while self.screens.is_empty() {
            match self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(m) if is_from_script(&m) => drop(self.handle(m)),
                Ok(m) => self.backlog.push_back(m),
                Err(_) => anyhow::bail!("KWin's script did not start"),
            }
        }
        Ok(())
    }

    pub fn run(&mut self) {
        while !(self.quit && self.dash.is_none() && self.closing.is_none()) {
            let next = self.timers.iter().map(|t| t.0).min();
            let wait = next.map_or(Duration::from_secs(1), |t| t.saturating_duration_since(Instant::now()));
            let msg = match self.backlog.pop_front() {
                Some(m) => Some(m),
                None => match self.rx.recv_timeout(wait) {
                    Ok(m) => Some(m),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
            };
            match msg {
                Some(m) => {
                    if !self.handle(m) {
                        return;
                    }
                }
                None => self.fire_timers(),
            }
            self.reconcile();
            // A stream of messages must not hold up what is due.
            if self.timers.iter().any(|t| t.0 <= Instant::now()) {
                self.fire_timers();
                self.reconcile();
            }
            self.send_commands();
        }
    }

    /// False: KWin is gone.
    fn handle(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Bus(m) => match m.message_type() {
                Type::MethodCall => self.on_call(m),
                Type::Signal => self.on_signal(&m),
                _ => {}
            },
            Msg::Kwin(wl::Event::Gone) => return false,
            Msg::Kwin(e) => self.on_kwin(e),
            Msg::Tray(Choice::Stop) => {
                if let Some(owner) = self.dash.as_ref().map(|d| d.owner.clone()) {
                    log::info!("the user stopped the dashboard and disconnected its program");
                    self.clients.remove(&owner);
                    self.denied.insert(owner);
                    self.close_dashboard(true);
                }
            }
            Msg::Tray(Choice::Forget) => {
                self.approvals.forget();
                log::info!("forgot every approved program");
            }
            Msg::Quit => {
                self.quit = true;
                self.close_dashboard(true);
            }
        }
        true
    }

    // ---- timers

    fn after(&mut self, delay: Duration, timer: Timer) {
        self.timers.push((Instant::now() + delay, timer));
    }

    /// Like `after`, but only one of its kind: the earliest stays.
    fn once(&mut self, delay: Duration, timer: Timer) {
        let at = Instant::now() + delay;
        match self.timers.iter_mut().find(|t| t.1 == timer) {
            Some(t) => t.0 = t.0.min(at),
            None => self.timers.push((at, timer)),
        }
    }

    fn cancel(&mut self, which: impl Fn(&Timer) -> bool) {
        self.timers.retain(|t| !which(&t.1));
    }

    fn fire_timers(&mut self) {
        let now = Instant::now();
        let mut due: Vec<_> = self.timers.extract_if(.., |t| t.0 <= now).collect();
        due.sort_by_key(|t| t.0);
        for (_, timer) in due {
            match timer {
                Timer::Layout => self.emit_layout(),
                Timer::Items => self.emit("ItemsChanged", &()),
                Timer::Settle { last } => self.reapply(last),
                Timer::Fresh(_) => self.queue_layout(true),
                Timer::Stuck(n) => self.on_stuck(n),
                Timer::Correct => self.correct(),
                Timer::Restores => self.advance_restores(),
                Timer::Type => self.type_next(),
                Timer::Keepalive => {
                    // KWin drops a call that waits longer than about 25 s, without telling the script.
                    if let Some(m) = self.waiting.take() {
                        self.reply(&m, &("[]",));
                    }
                    self.after(KEEPALIVE, Timer::Keepalive);
                }
                Timer::Open(id) => {
                    if self.dash.as_ref().is_some_and(|d| d.id == id && d.node == 0) {
                        self.open_failed("timed out waiting for the PipeWire stream");
                    }
                }
                Timer::Scale => {
                    if let Some((m, old)) = self.dash.as_mut().and_then(|d| d.scaling.take()) {
                        self.set_scale(old);
                        self.fail(&m, failed("the dashboard scale could not be applied"));
                    }
                }
                Timer::Outputs => self.keep_outputs(),
                Timer::Consent(id) => {
                    if self.consent.as_ref().is_some_and(|c| c.notification == id) {
                        log::info!("nobody answered the request for access; denying");
                        self.consent_answer(false);
                    }
                }
                Timer::Streams => self.close_idle_streams(),
                Timer::TextFocus => self.publish_text_focus(),
                Timer::Unused => {
                    if !self.clients.is_empty() || self.dash.is_some() || self.consent.is_some() {
                        self.unused_since = now;
                    } else if now - self.unused_since >= UNUSED {
                        log::info!("nobody uses the bridge; ending");
                        self.quit = true;
                    }
                    self.after(Duration::from_secs(5), Timer::Unused);
                }
            }
        }
    }

    // ---- D-Bus

    fn reply<B: serde::Serialize + zbus::zvariant::DynamicType>(&self, m: &Message, body: &B) {
        if m.primary_header().flags().contains(zbus::message::Flags::NoReplyExpected) {
            return;
        }
        if let Err(e) = self.bus.reply(&m.header(), body) {
            log::warn!("replying: {e}");
        }
    }

    fn fail(&self, m: &Message, Fault(name, text): Fault) {
        let r = zbus::names::ErrorName::try_from(name).map_err(zbus::Error::from).and_then(|n| self.bus.reply_error(&m.header(), n, &(text,)));
        if let Err(e) = r {
            log::warn!("replying: {e}");
        }
    }

    /// Signals go only to approved clients, not to the whole bus: layouts carry window titles.
    fn emit<B: serde::Serialize + zbus::zvariant::DynamicType>(&self, name: &str, body: &B) {
        for client in self.clients.keys() {
            if let Err(e) = self.bus.emit_signal(Some(client.as_str()), PATH, IFACE, name, body) {
                log::warn!("sending {name}: {e}");
            }
        }
    }

    fn on_signal(&mut self, m: &Message) {
        let h = m.header();
        let from = h.sender().map(|s| s.to_string()).unwrap_or_default();
        let body = m.body();
        match (h.interface().map(|i| i.as_str()), h.member().map(|i| i.as_str())) {
            (Some("org.freedesktop.DBus"), Some("NameOwnerChanged")) if from == "org.freedesktop.DBus" => {
                let Ok((name, _, new)) = body.deserialize::<(String, String, String)>() else { return };
                if !new.is_empty() {
                    return;
                }
                self.clients.remove(&name);
                self.denied.remove(&name);
                if self.dash.as_ref().is_some_and(|d| d.owner == name) {
                    log::info!("the VR app is gone; closing the dashboard");
                    self.close_dashboard(true);
                }
                if self.consent.as_ref().is_some_and(|c| sender(&c.call) == name) {
                    self.withdraw_consent();
                    self.consent = None;
                }
            }
            (Some("org.freedesktop.ScreenSaver"), Some("ActiveChanged")) if from == self.kwin_name || self.owns("org.freedesktop.ScreenSaver", &from) => {
                if let Ok(locked) = body.deserialize::<bool>() {
                    self.screen_locked = locked;
                    if locked {
                        self.cancel_typing();
                        self.release_held();
                    }
                }
            }
            (Some("org.kde.kwin.VirtualKeyboard"), Some("activeChanged")) if from == self.kwin_name => {
                self.text_active = property(&self.bus, "org.kde.KWin", "/VirtualKeyboard", Some("active"));
                self.queue_text_focus();
            }
            (Some("org.freedesktop.Notifications"), Some("ActionInvoked")) if self.owns("org.freedesktop.Notifications", &from) => {
                if let Ok((id, action)) = body.deserialize::<(u32, String)>()
                    && self.consent.as_ref().is_some_and(|c| c.notification == id)
                    && (action == "allow" || action == "deny")
                {
                    self.consent_answer(action == "allow");
                }
            }
            (Some("org.freedesktop.Notifications"), Some("NotificationClosed")) if self.owns("org.freedesktop.Notifications", &from) => {
                if let Ok((id, _)) = body.deserialize::<(u32, u32)>()
                    && self.consent.as_ref().is_some_and(|c| c.notification == id)
                {
                    self.consent_answer(false);
                }
            }
            _ => {}
        }
    }

    fn owns(&self, name: &str, unique: &str) -> bool {
        name_owner(&self.bus, name).is_some_and(|o| o == unique)
    }

    fn on_call(&mut self, m: Message) {
        let h = m.header();
        let interface = h.interface().map(|i| i.to_string()).unwrap_or_default();
        let member = h.member().map(|i| i.to_string()).unwrap_or_default();
        let from = sender(&m);
        match interface.as_str() {
            SCRIPT_IFACE => {
                if from != self.kwin_name {
                    return self.fail(&m, fault("AccessDenied", "only KWin may call this"));
                }
                self.on_script(&member, m);
            }
            "org.freedesktop.DBus.Introspectable" => self.reply(&m, &(INTROSPECTION,)),
            "org.freedesktop.DBus.Peer" => self.reply(&m, &()),
            IFACE | "" => {
                let answer = if member == "Hello" { self.hello(&m, &from) } else { self.guarded(&member, &m, &from) };
                match answer {
                    Ok(Reply::Nothing) => self.reply(&m, &()),
                    Ok(Reply::Text(t)) => self.reply(&m, &(t,)),
                    Ok(Reply::Bool(b)) => self.reply(&m, &(b,)),
                    Ok(Reply::Number(n)) => self.reply(&m, &(n,)),
                    Ok(Reply::Later) => {}
                    Err(e) => {
                        log::info!("{member}: {}", e.1);
                        self.fail(&m, e);
                    }
                }
            }
            _ => self.fail(&m, fault("org.freedesktop.DBus.Error.UnknownInterface", interface)),
        }
    }

    // ---- who may call

    fn trusted_test(&self) -> bool {
        test_trust() && !self.screens.is_empty() && self.screens.iter().all(|s| s.name.starts_with("Virtual-"))
    }

    fn hello(&mut self, m: &Message, from: &str) -> Answer<Reply> {
        let saved: String = m.body().deserialize()?;
        if self.clients.contains_key(from) {
            return Ok(Reply::Text(saved));
        }
        let denied = |t: &str| fault("AccessDenied", t);
        if self.denied.contains(from) {
            return Err(denied("the user refused this program access to the Underworld bridge"));
        }
        if self.trusted_test() {
            self.clients.insert(from.into(), "test".into());
            return Ok(Reply::Text(String::new()));
        }
        let pid = || caller_pid(&self.bus, from).map_err(|e| denied(&format!("unknown caller: {e}")));
        let first = pid()?;
        let exe = exe_of(first).map_err(|e| denied(&e.to_string()))?;
        // Still the same process: its number was not reused between the two lookups.
        if pid()? != first {
            return Err(denied("the caller changed while it was being checked"));
        }
        if self.approvals.holds(&exe, &saved) {
            log::info!("{from} presented a valid token");
            self.clients.insert(from.into(), exe);
            return Ok(Reply::Text(saved));
        }
        if self.consent.is_some() {
            return Err(fault("Busy", "another request for access is waiting for the user"));
        }
        if self.screen_locked {
            return Err(fault("Busy", "the screen is locked; try again"));
        }
        let body = format!("{} wants to control the Underworld VR dashboard. It will see your windows, show them in VR, and send \
            keyboard and mouse input to those. Only allow this if you just started Underworld.", escape(&exe));
        let hints = HashMap::from([("urgency", zbus::zvariant::Value::from(2u8)), ("resident", true.into())]);
        let shown = self.bus.call_method(Some("org.freedesktop.Notifications"), "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"), "Notify", &("Underworld", 0u32, "dialog-password", "Allow VR dashboard access?", body,
            vec!["allow", "Allow", "deny", "Deny"], hints, 0i32));
        let id = shown.and_then(|r| r.body().deserialize::<u32>()).map_err(|e| fault("Busy", format!("could not ask the user: {e}")))?;
        self.consent = Some(Consent { notification: id, exe, call: m.clone() });
        self.after(CONSENT, Timer::Consent(id));
        Ok(Reply::Later)
    }

    fn withdraw_consent(&self) {
        if let Some(c) = &self.consent {
            let _ = self.bus.call_method(Some("org.freedesktop.Notifications"), "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"), "CloseNotification", &(c.notification,));
        }
    }

    fn consent_answer(&mut self, allowed: bool) {
        self.withdraw_consent();
        let Some(c) = self.consent.take() else { return };
        let from = sender(&c.call);
        log::info!("the user {} {from}", if allowed { "allowed" } else { "denied" });
        if !allowed {
            self.denied.insert(from);
            return self.fail(&c.call, fault("AccessDenied", "the user refused this program access to the Underworld bridge"));
        }
        match self.approvals.approve(&c.exe) {
            Ok(token) => {
                self.clients.insert(from, c.exe);
                self.reply(&c.call, &(token,));
            }
            Err(e) => self.fail(&c.call, failed(format!("{e:#}"))),
        }
    }

    /// Approved clients may read. While a dashboard exists, only the one that opened it may
    /// change it or send input.
    fn guarded(&mut self, member: &str, m: &Message, from: &str) -> Answer<Reply> {
        if !self.clients.contains_key(from) {
            if !self.trusted_test() {
                return Err(fault("AccessDenied", "call Hello first"));
            }
            self.clients.insert(from.into(), "test".into());
        }
        let body = m.body();
        match member {
            "ListItems" => return Ok(Reply::Text(self.items().to_string())),
            "GetLayout" => return Ok(Reply::Text(self.layout().to_string())),
            _ => {}
        }
        if self.dash.as_ref().is_some_and(|d| d.owner != from) && !self.trusted_test() {
            return Err(fault("AccessDenied", "the VR dashboard belongs to another client"));
        }
        match member {
            "OpenDashboard" => {
                let (w, h, scale): (i32, i32, f64) = body.deserialize()?;
                if !DASH_PX.contains(&w) || !DASH_PX.contains(&h) || !(1.0..=4.0).contains(&scale) {
                    return Err(fault(INVALID, format!("dashboard must be 640-8192 px a side at scale 1-4 (got {w}x{h} @{scale})")));
                }
                return self.open_dashboard((w as f64, h as f64), scale, from, m);
            }
            "CloseDashboard" => self.close_dashboard(false),
            "CloseDashboardForExit" => self.close_dashboard(true),
            "SetDashboardVisible" => {
                let visible: bool = body.deserialize()?;
                if let Some(d) = &mut self.dash {
                    d.hidden = !visible;
                    if !visible {
                        self.cancel_typing();
                        self.release_held();
                    }
                    self.queue_layout(false);
                }
            }
            "SetDashboardScale" => {
                let scale: f64 = body.deserialize()?;
                let Some(d) = self.dash.as_mut().filter(|d| d.ready && d.scaling.is_none()) else { return Err(failed("no dashboard to scale")) };
                if !UI_SCALES.iter().any(|s| (s - scale).abs() < 1e-5) {
                    return Err(failed("scale unavailable"));
                }
                if (d.scale - scale).abs() < 1e-5 {
                    return Ok(Reply::Nothing);
                }
                d.scaling = Some((m.clone(), d.scale));
                self.set_scale(scale);
                self.after(SCALE_TIMEOUT, Timer::Scale);
                return Ok(Reply::Later);
            }
            "ActivateItem" => {
                let id: String = body.deserialize()?;
                self.activate_item(&id)?;
            }
            "ActivateItemTraced" => {
                let (id, _job): (String, u64) = body.deserialize()?;
                self.activate_item(&id)?;
            }
            "HideAll" => {
                for w in self.tiles.clone() {
                    self.hide_window(w, false);
                }
                self.retile();
            }
            "HideWindow" => {
                if let Some(w) = self.shown(&body.deserialize::<String>()?) {
                    self.return_window(w);
                }
            }
            "CloseWindow" => {
                if let Some(w) = self.shown(&body.deserialize::<String>()?) {
                    let pinned = self.unpin(w);
                    self.hide_window(w, true);
                    self.after_leaving(pinned);
                }
            }
            "LockWindow" => {
                let (id, slot): (String, i32) = body.deserialize()?;
                self.lock_window(&id, slot)?;
            }
            "SetPin" => {
                let (id, mode): (String, String) = body.deserialize()?;
                self.set_pin(&id, &mode)?;
            }
            "ResizeWindow" => {
                let (id, w, h): (String, i32, i32) = body.deserialize()?;
                if let Some(n) = self.shown(&id)
                    && self.facts(n).resizable
                    && let Some((min, max)) = self.resize_limits(n)
                {
                    self.sizes.insert(n, ((w as f64).min(max.0).max(min.0), (h as f64).min(max.1).max(min.1)));
                    if self.tiles.contains(&n) {
                        self.mark_fresh(n);
                    }
                    self.retile();
                }
            }
            "PointerMotion" => {
                let (x, y): (f64, f64) = body.deserialize()?;
                if self.input_allowed() && x.is_finite() && y.is_finite() {
                    self.pointer_waits = None;
                    self.point(x, y, false);
                }
            }
            "PointerButton" => {
                let (button, pressed): (u32, bool) = body.deserialize()?;
                self.pointer_button(button, pressed);
            }
            "DragSurface" => {
                let up: bool = body.deserialize()?;
                let caller = caller_pid(&self.bus, from).unwrap_or(0);
                return Ok(Reply::Bool(self.drag_surface(up, caller)));
            }
            "PointerScroll" => {
                let (dx, dy): (f64, f64) = body.deserialize()?;
                if self.input_allowed() && self.pointer_waits.is_none() && self.pointer.is_some() && dx.is_finite() && dy.is_finite() {
                    self.note_vr_input(false);
                    self.kwin.scroll(dx, dy);
                }
            }
            "Key" => {
                let (sym, pressed): (u32, bool) = body.deserialize()?;
                if self.may_press(Held::Sym(sym), pressed, self.focus_in_vr()) {
                    self.note_vr_input(pressed);
                    self.kwin.keysym(sym, pressed);
                }
            }
            "KeyCode" => {
                let (code, pressed): (u32, bool) = body.deserialize()?;
                if self.may_press(Held::Key(code), pressed, self.focus_in_vr()) {
                    self.note_vr_input(pressed);
                    self.kwin.key(code, pressed);
                }
            }
            "FocusWindow" => {
                let id: String = body.deserialize()?;
                let w = self.shown(&id).ok_or_else(|| fault("UnknownWindow", format!("unknown window {id}")))?;
                self.activate(w);
            }
            "TypeText" => {
                let text: String = body.deserialize()?;
                if text.chars().count() > TYPE_MAX {
                    return Err(fault(INVALID, format!("the text is longer than {TYPE_MAX} characters")));
                }
                self.enqueue(keysyms(&text))?;
            }
            "PressEnter" => self.enqueue(vec![KEY_RETURN])?,
            other => return Err(fault("org.freedesktop.DBus.Error.UnknownMethod", other)),
        }
        Ok(Reply::Nothing)
    }

    // ---- the script

    fn on_script(&mut self, member: &str, m: Message) {
        match member {
            "Next" => {
                // Only one script instance can be waiting; an older one must not get commands.
                if let Some(old) = self.waiting.replace(m) {
                    self.reply(&old, &("[]",));
                }
            }
            "Event" => {
                let event = m.body().deserialize::<String>().map_err(anyhow::Error::from)
                    .and_then(|s| serde_json::from_str::<ScriptEvent>(&s).context("script event"));
                match event {
                    Ok(e) => self.apply(e),
                    Err(e) => log::error!("{e:#}"),
                }
                self.reply(&m, &());
            }
            _ => self.fail(&m, fault("org.freedesktop.DBus.Error.UnknownMethod", member)),
        }
    }

    fn command(&mut self, what: &str, n: u32, mut more: Value) {
        if let Some((uuid, _)) = self.windows.get(&n) {
            more["do"] = what.into();
            more["id"] = uuid.clone().into();
            self.commands.push(more);
        }
    }

    fn send_commands(&mut self) {
        if !self.commands.is_empty()
            && let Some(m) = self.waiting.take()
        {
            let list = Value::Array(std::mem::take(&mut self.commands)).to_string();
            self.reply(&m, &(list,));
        }
    }

    /// Waits until the script has done everything asked of it; well under a millisecond.
    fn sync(&mut self) {
        self.sync += 1;
        let n = self.sync;
        self.commands.push(json!({"do": "sync", "n": n}));
        let end = Instant::now() + SYNC_TIMEOUT;
        while self.synced < n {
            self.send_commands();
            match self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(m) if is_from_script(&m) => drop(self.handle(m)),
                Ok(m) => self.backlog.push_back(m),
                Err(_) => return log::warn!("KWin's script did not answer in time"),
            }
        }
    }

    /// Takes in what the script says; [`Bridge::reconcile`] acts on it.
    fn apply(&mut self, e: ScriptEvent) {
        for (uuid, facts) in e.windows {
            match facts {
                Some(f) => {
                    let n = *self.ids.entry(uuid.clone()).or_insert_with(|| {
                        self.next_window += 1;
                        self.next_window - 1
                    });
                    match self.windows.insert(n, (uuid, f)) {
                        Some((_, old)) => drop(self.changed.entry(n).or_insert(old)),
                        None => {
                            // Now, before the new window takes the focus or the user moves on.
                            self.opened_from.insert(n, self.input_origin());
                            self.created.push(n);
                        }
                    }
                }
                None => {
                    if let Some(n) = self.ids.remove(&uuid) {
                        self.gone.push(n);
                        self.windows.remove(&n);
                        self.changed.remove(&n);
                        self.created.retain(|c| *c != n);
                    }
                }
            }
        }
        if let Some(order) = e.order {
            self.order = order.iter().filter_map(|u| self.ids.get(u).copied()).collect();
            self.queue_layout(false);
        }
        if let Some(active) = e.active {
            let before = self.active;
            self.active = active.and_then(|u| self.ids.get(&u).copied());
            self.active_changed.get_or_insert(before);
        }
        if let Some([x, y]) = e.cursor {
            self.cursor = (x, y);
            self.cursor_changed = true;
        }
        if let Some(p) = e.primary {
            self.primary = p;
        }
        if let Some(s) = e.screens {
            self.screens = s;
            self.screens_changed = true;
        }
        self.synced = self.synced.max(e.done.unwrap_or(0));
    }

    fn reconcile(&mut self) {
        for n in std::mem::take(&mut self.gone) {
            self.quiet_until = Instant::now() + FOCUS_QUIET;
            self.on_gone(n);
        }
        if std::mem::take(&mut self.screens_changed) {
            self.on_screens();
        }
        for (n, old) in std::mem::take(&mut self.changed) {
            self.on_changed(n, &old);
        }
        for n in std::mem::take(&mut self.created) {
            self.on_created(n);
        }
        if std::mem::take(&mut self.cursor_changed) {
            self.on_cursor();
        }
        if let Some(before) = self.active_changed.take() {
            self.on_active(before);
        }
        if !self.restoring.is_empty() || self.closing.is_some() {
            self.advance_restores();
        }
    }

    fn facts(&self, n: u32) -> &Facts {
        &self.windows[&n].1
    }

    fn output(&self) -> Option<&str> {
        self.dash.as_ref()?.output.as_deref()
    }

    fn in_vr(&self, n: u32) -> bool {
        self.tiles.contains(&n) || self.pin(n).is_some()
    }

    fn pin(&self, n: u32) -> Option<Pin> {
        self.pins.iter().find(|p| p.0 == n).map(|p| p.1)
    }

    fn unpin(&mut self, n: u32) -> bool {
        let before = self.pins.len();
        self.pins.retain(|p| p.0 != n);
        self.origins.remove(&n);
        self.pins.len() != before
    }

    fn shown(&self, id: &str) -> Option<u32> {
        let n = id.strip_prefix("win:")?.parse().ok()?;
        self.in_vr(n).then_some(n)
    }

    fn eligible(&self, n: u32) -> bool {
        self.windows.get(&n).is_some_and(|(_, f)| f.eligible && !is_guarded(f))
    }

    fn app_of(&self, f: &Facts) -> String {
        match self.apps.of_window(&f.app, &f.cls, &f.name) {
            Some(a) => a.id.clone(),
            None => [&f.app, &f.cls, &f.name].into_iter().find(|n| !n.is_empty()).cloned().unwrap_or_default(),
        }
    }

    // ---- windows come, change and go

    fn on_created(&mut self, n: u32) {
        self.queue_layout(false);
        if self.facts(n).drag {
            return self.drag_window_aside();
        }
        if !self.eligible(n) {
            return;
        }
        let f = self.facts(n).clone();
        self.natural.insert(n, (f.rect.w, f.rect.h));
        self.note_desktop(n);
        self.queue_items();
        let app = self.app_of(&f);
        let asked = self.pending_apps.remove(&app).is_some_and(|until| until > Instant::now());
        let Some(d) = &self.dash else { return };
        if asked && !d.view_closed {
            self.show_window(n, false);
            self.retile();
        } else if d.view_open() && self.opens_in_vr(n) {
            // Opened from inside VR: joins on the right, the current app stays.
            self.show_window(n, true);
            self.retile();
        } else if Some(f.output.as_str()) == self.output() {
            self.restore_window(n, false);
        }
    }

    fn on_gone(&mut self, n: u32) {
        let (tile, pinned) = (self.tiles.contains(&n), self.unpin(n));
        self.tiles.retain(|t| *t != n);
        self.locked.remove(&n);
        self.taken.remove(&n);
        self.saved.remove(&n);
        self.sizes.remove(&n);
        self.desktop.remove(&n);
        self.keep.remove(&n);
        self.natural.remove(&n);
        self.restoring.remove(&n);
        self.opened_from.remove(&n);
        self.forget_troubles(n);
        if tile || pinned {
            self.after_leaving(pinned);
        }
        self.queue_items();
        self.queue_layout(false);
    }

    fn on_changed(&mut self, n: u32, old: &Facts) {
        let Some((_, f)) = self.windows.get(&n) else { return };
        if (&f.title, &f.app, &f.cls, f.eligible) != (&old.title, &old.app, &old.cls, old.eligible) {
            self.queue_items();
        }
        let f = self.facts(n);
        if f.minimized != old.minimized {
            self.quiet_until = Instant::now() + FOCUS_QUIET;
        }
        let f = self.facts(n);
        if self.in_vr(n) {
            if f.minimized && !old.minimized && self.taken.contains(&n) {
                return self.return_window(n);
            }
            self.pending_corrections.insert(n);
            self.once(Duration::ZERO, Timer::Correct);
            self.queue_layout(true);
        } else {
            if !self.restoring.contains_key(&n) {
                self.put_back_kept(n);
            }
            self.note_desktop(n);
            self.queue_layout(false);
        }
    }

    /// Keeps a window's last normal size and place on the desktop, to put it back exactly.
    fn note_desktop(&mut self, n: u32) {
        let f = self.facts(n);
        if !f.eligible || self.saved.contains_key(&n) || self.restoring.contains_key(&n) || self.kept(n).is_some() || f.minimized || f.fullscreen || f.maximized != 0
            || Some(f.output.as_str()) == self.output()
        {
            return;
        }
        if let Some(s) = self.screens.iter().find(|s| s.name == f.output)
            && fits_desktop(&f.rect, &s.area)
        {
            self.desktop.insert(n, (f.rect, s.area, s.name.clone()));
        }
    }

    fn keep_desktop(&mut self) {
        self.keep = self.windows.keys().copied().filter(|n| self.windows[n].1.eligible && !self.in_vr(*n) && !self.restoring.contains_key(n))
            .filter_map(|n| Some((n, (self.place_now(n)?, 0))))
            .filter(|(_, (p, _))| p.rect.is_some() && p.maximized == 0 && !p.fullscreen && !p.minimized)
            .collect();
        self.keep_until = Instant::now() + KEEP_DESKTOP;
    }

    /// The window's place on the desktop while KWin may be the one that changed it.
    fn kept(&self, n: u32) -> Option<&Place> {
        self.keep.get(&n).filter(|_| Instant::now() < self.keep_until).map(|k| &k.0)
    }

    fn put_back_kept(&mut self, n: u32) {
        let Some(want) = self.kept(n).and_then(|p| p.rect) else { return };
        let moved = !settled(&self.facts(n).rect, &want, true);
        let k = self.keep.get_mut(&n).expect("kept");
        if moved && k.1 < CORRECTIONS {
            k.1 += 1;
            self.command("move", n, json!({"rect": want}));
        }
    }

    fn on_active(&mut self, before: Option<u32>) {
        self.queue_text_focus();
        self.queue_layout(false);
        // Clicking a window that is in VR in the desk's task bar brings it back to the desktop,
        // rather than focusing it on a monitor nobody sees.
        let Some(n) = self.active.filter(|n| self.in_vr(*n) && before != Some(*n)) else { return };
        let now = Instant::now();
        let at_desk = self.monitor().is_some_and(|m| !m.rect.contains(self.cursor.0, self.cursor.1));
        if at_desk && now > self.quiet_until && self.taken.contains(&n) && self.vr_input.is_none_or(|t| now - t > FOCUS_QUIET) {
            log::info!("window {n} was activated at the desk; returning it");
            self.return_window(n);
            self.activate(n);
        }
    }

    // ---- the outputs

    fn on_kwin(&mut self, e: wl::Event) {
        match e {
            wl::Event::Stream { id, node } => {
                if let Some(d) = self.dash.as_mut().filter(|d| d.id == id) {
                    d.node = node;
                    let (opening, user) = (d.opening.take(), self.clients.get(&d.owner).cloned().unwrap_or_default());
                    log::info!("dashboard stream ready: node {node}");
                    if let Some(m) = opening {
                        self.reply(&m, &(node,));
                    }
                    let user = user.rsplit('/').next().unwrap_or("").to_string();
                    self.tray = Tray::show(&user, self.tx.clone()).map_err(|e| log::info!("no tray icon: {e:#}")).ok();
                    self.queue_layout(true);
                } else if let Some(s) = self.streams.values_mut().find(|s| s.id == id) {
                    s.node = node;
                    self.queue_layout(true);
                }
            }
            wl::Event::StreamEnded { id, error } => {
                let why = error.unwrap_or_else(|| "closed".into());
                if self.dash.as_ref().is_some_and(|d| d.id == id) {
                    log::warn!("KWin ended the dashboard's stream: {why}");
                    self.open_failed(&why);
                } else if let Some((n, s)) = self.streams.iter_mut().find(|(_, s)| s.id == id) {
                    log::info!("the stream of window {n} ended: {why}");
                    (s.node, s.failed) = (0, true);
                    self.queue_layout(true);
                }
            }
            wl::Event::Outputs | wl::Event::Configured(_) => self.once(Duration::ZERO, Timer::Outputs),
            wl::Event::Input(began) => {
                let now = Instant::now();
                let pause = Duration::from_millis(wl::IDLE_MS as u64);
                if !began {
                    self.desk_input = self.desk_busy.then(|| now - pause).or(self.desk_input);
                    self.desk_busy = false;
                } else if self.vr_input.is_none_or(|t| now - t > pause / 2) {
                    (self.desk_input, self.desk_busy) = (Some(now), true);
                }
            }
            wl::Event::Gone => {}
        }
    }

    fn open_dashboard(&mut self, size: (f64, f64), scale: f64, owner: &str, m: &Message) -> Answer<Reply> {
        if let Some(d) = &mut self.dash {
            if d.node == 0 {
                return Err(fault("Busy", "the dashboard is still opening"));
            }
            d.hidden = false;
            let node = d.node;
            if std::mem::take(&mut d.view_closed) {
                self.restore_last_shown();
                self.retile();
                self.queue_items();
            }
            self.queue_layout(false);
            return Ok(Reply::Number(node));
        }
        self.finish_closing();
        self.apps = Apps::load();
        self.favourites = self.apps.favourites();
        let others = self.kwin.outputs().into_iter().filter(|o| o.enabled && !o.name.contains(OUTPUT)).collect();
        self.keep_until = Instant::now(); // look at the windows as they are now
        self.keep_desktop();
        let id = self.new_stream_id();
        let logical = |px: f64| (px / scale).round() as i32;
        let stream = self.kwin.virtual_output(id, OUTPUT, logical(size.0), logical(size.1), scale);
        self.dash = Some(Dash {
            size, scale, owner: owner.into(), hidden: false, view_closed: false, stream: Some(stream), id, node: 0, output: None,
            ready: false, monitor: size, others, opening: Some(m.clone()), scaling: None,
        });
        self.after(OPEN_TIMEOUT, Timer::Open(id));
        Ok(Reply::Later)
    }

    fn open_failed(&mut self, why: &str) {
        let opening = self.dash.as_mut().and_then(|d| d.opening.take());
        self.close_dashboard(true);
        if let Some(m) = opening {
            self.fail(&m, failed(why));
        }
    }

    fn new_stream_id(&mut self) -> u64 {
        self.next_stream += 1;
        self.next_stream
    }

    fn on_screens(&mut self) {
        let found = self.screens.iter().find(|s| s.name.contains(OUTPUT)).map(|s| s.name.clone());
        let Some(d) = &mut self.dash else { return };
        if d.output != found {
            if found.is_none() {
                log::warn!("the dashboard's monitor went away");
                return self.close_dashboard(true);
            }
            d.output = found.clone();
            self.commands.push(json!({"do": "output", "name": found}));
        }
        self.keep_outputs();
        let Some(m) = self.monitor() else { return };
        let (x, y) = (m.rect.x, m.rect.y);
        let Some(d) = &mut self.dash else { return };
        if !std::mem::replace(&mut d.ready, true) {
            log::info!("the dashboard's monitor is ready at {x},{y}, scale {}", d.scale);
            self.restore_last_shown();
        }
        if let Some((call, _)) = self.dash.as_mut().and_then(|d| d.scaling.take()) {
            self.cancel(|t| *t == Timer::Scale);
            self.reply(&call, &());
        }
        self.retile();
    }

    /// Gives the dashboard's output its scale and its place away from the others, and keeps those
    /// as they were. Once it is closed, puts them back if KWin arranged them differently.
    fn keep_outputs(&mut self) {
        let now = self.kwin.outputs();
        let differs = |want: &Output| now.iter().any(|o| {
            o.name == want.name && ((o.x, o.y, o.transform) != (want.x, want.y, want.transform) || (o.scale - want.scale).abs() > 0.01)
        });
        let Some(d) = &mut self.dash else { return };
        let Some(ours) = d.output.clone() else { return };
        if now.iter().all(|o| o.name != ours) {
            return;
        }
        let present: Vec<_> = now.iter().filter(|o| o.enabled && !o.name.contains(OUTPUT)).cloned().collect();
        let names = |l: &[Output]| l.iter().map(|o| o.name.clone()).collect::<Vec<_>>();
        // Monitors were plugged in or out, or the user rearranged them after we were done.
        if names(&present) != names(&d.others) || d.ready {
            d.others = present;
        }
        let right = d.others.iter().map(right_edge).max().unwrap_or(0);
        let mut wanted = d.others.clone();
        wanted.push(Output { name: ours, x: right + MONITOR_GAP, y: 0, scale: d.scale, enabled: true, ..Output::default() });
        if wanted.iter().any(differs) {
            self.kwin.configure(&wanted);
        }
    }

    fn set_scale(&mut self, scale: f64) {
        self.keep_until = Instant::now();
        self.keep_desktop();
        let Some(d) = &mut self.dash else { return };
        let old = std::mem::replace(&mut d.scale, scale);
        for size in self.sizes.values_mut() {
            *size = ((size.0 * old / scale).round(), (size.1 * old / scale).round());
        }
        for w in self.tiles.clone() {
            self.mark_fresh(w);
        }
        self.keep_outputs();
    }

    /// The dashboard's monitor, once it has its scale.
    fn monitor(&self) -> Option<&Screen> {
        let d = self.dash.as_ref()?;
        self.screens.iter().find(|s| Some(&s.name) == d.output.as_ref() && (s.scale - d.scale).abs() < 0.01)
    }

    /// `force`: also puts pinned windows back and ends the stream. Otherwise, with pinned
    /// windows, only the view closes and those stay in VR.
    fn close_dashboard(&mut self, force: bool) {
        let Some(d) = &self.dash else { return };
        if !force && d.view_closed && !self.pins.is_empty() {
            return;
        }
        self.cancel_typing();
        self.release_held();
        self.cancel(|t| matches!(t, Timer::Settle { .. } | Timer::Correct | Timer::Scale | Timer::Open(_)));
        if !self.dash.as_ref().is_some_and(|d| d.view_closed) {
            self.last_shown = self.tiles.clone();
            self.last_locked = self.tiles.iter().copied().filter(|w| self.locked.contains(w)).collect();
        }
        let sizes = self.sizes.clone();
        for w in self.tiles.clone() {
            self.hide_window(w, false);
        }
        self.sizes = sizes; // kept for the next time it opens
        if !force && !self.pins.is_empty() {
            self.dash.as_mut().expect("open").view_closed = true;
            self.retile();
            return self.queue_items();
        }
        for (w, _) in std::mem::take(&mut self.pins) {
            self.restore_window(w, false);
        }
        self.origins.clear();
        for s in std::mem::take(&mut self.streams).into_values() {
            if let Some(s) = s.stream {
                self.kwin.close(s);
            }
        }
        self.cells.clear();
        self.pending_apps.clear();
        self.pointer_waits = None;
        self.return_pointer();
        self.pointer = None;
        self.tray = None;
        for n in self.stuck.keys().copied().collect::<Vec<_>>() {
            self.forget_troubles(n);
        }
        let d = self.dash.take().expect("open");
        for m in [d.opening, d.scaling.map(|s| s.0)].into_iter().flatten() {
            self.fail(&m, failed("the dashboard was closed"));
        }
        self.closing = Some(Closing { stream: d.stream, others: d.others });
        self.publish_text_focus();
        self.queue_layout(true);
        self.queue_items();
        self.advance_restores();
    }

    fn finish_closing(&mut self) {
        let Some(c) = self.closing.take() else { return };
        self.commands.push(json!({"do": "output", "name": ""}));
        self.sync();
        if let Some(s) = c.stream {
            self.kwin.close(s);
        }
        log::info!("dashboard closed");
        // KWin has its own arrangement for the desk's monitors alone; it is normally this one.
        let now = self.kwin.outputs();
        let moved = c.others.iter().any(|w| now.iter().any(|o| o.name == w.name && (o.x, o.y, o.transform) != (w.x, w.y, w.transform)));
        if moved {
            self.kwin.configure(&c.others);
        }
    }

    // ---- the row

    fn main_window(&self) -> Option<u32> {
        self.tiles.iter().copied().find(|t| !self.locked.contains(t))
    }

    fn add_tile(&mut self, n: u32, lock: bool) {
        if lock {
            self.locked.insert(n);
            return self.tiles.push(n);
        }
        if let Some(old) = self.main_window().filter(|o| *o != n) {
            self.hide_window(old, false);
        }
        self.tiles.insert(0, n);
    }

    fn slot_of(&self, n: u32) -> i32 {
        self.tiles.iter().filter(|t| self.locked.contains(t)).position(|t| *t == n).map_or(0, |i| i as i32 + 1)
    }

    fn row_without(&self, n: u32) -> (Option<u32>, Vec<u32>) {
        let sides = self.tiles.iter().copied().filter(|t| *t != n && self.locked.contains(t)).collect();
        (self.main_window().filter(|m| *m != n), sides)
    }

    fn set_row(&mut self, (main, sides): (Option<u32>, Vec<u32>)) {
        self.locked = sides.iter().copied().collect();
        self.tiles = main.into_iter().chain(sides).collect();
    }

    fn lock_window(&mut self, id: &str, slot: i32) -> Answer {
        if self.dash.is_none() {
            return Err(failed("the dashboard is not open"));
        }
        let n = self.shown(id).ok_or_else(|| failed(format!("unknown window {id}")))?;
        let tile = self.tiles.contains(&n);
        if slot < -1 {
            return Err(failed(format!("bad slot {slot}")));
        }
        if !tile && self.pin(n) != Some(Pin::Detached) {
            return Err(failed(format!("window {id} is not on the dashboard")));
        }
        if tile && slot <= 0 && (slot == -1) == self.locked.contains(&n) {
            return Ok(());
        }
        let (main, sides) = self.row_without(n);
        if slot > sides.len() as i32 {
            return Err(failed(format!("no window in side slot {slot}")));
        }
        let from = if tile { Some(self.slot_of(n)) } else { self.origins.get(&n).copied() };
        self.show_window(n, true); // does nothing for a tile
        if self.tiles.contains(&n) {
            self.set_row(drop_in_row(main, sides, n, Some(slot), from));
        }
        self.retile();
        self.queue_items();
        Ok(())
    }

    fn set_pin(&mut self, id: &str, mode: &str) -> Answer {
        let Some(view_closed) = self.dash.as_ref().map(|d| d.view_closed) else { return Err(failed("the dashboard is not open")) };
        let n = self.shown(id).ok_or_else(|| failed(format!("unknown window {id}")))?;
        let mode = match mode {
            "" => None,
            "left" => Some(Pin::Left),
            "right" => Some(Pin::Right),
            "detached" => Some(Pin::Detached),
            _ => return Err(failed(format!("bad pin mode {mode}"))),
        };
        if self.pin(n) == mode {
            if self.origins.remove(&n).is_some() {
                self.queue_layout(true);
            }
            return Ok(());
        }
        let from = self.origins.remove(&n);
        if let Some(mode) = mode {
            match self.pins.iter_mut().find(|p| p.0 == n) {
                Some(p) => p.1 = mode,
                None => self.pins.push((n, mode)),
            }
            if mode == Pin::Detached && self.tiles.contains(&n) {
                self.origins.insert(n, self.slot_of(n));
                self.locked.remove(&n);
                self.tiles.retain(|t| *t != n);
                self.fresh.remove(&n);
            }
        } else {
            self.unpin(n);
            if !self.tiles.contains(&n) {
                if view_closed {
                    if !self.last_shown.contains(&n) {
                        self.last_shown.push(n);
                    }
                    self.restore_window(n, false);
                } else if from.is_some() {
                    let (main, sides) = self.row_without(n);
                    self.set_row(drop_in_row(main, sides, n, None, from));
                } else {
                    self.add_tile(n, false);
                }
            }
            if view_closed && self.pins.is_empty() {
                self.close_dashboard(true);
                return Ok(());
            }
        }
        self.retile();
        self.queue_items();
        Ok(())
    }

    fn restore_last_shown(&mut self) {
        for n in std::mem::take(&mut self.last_shown) {
            if self.eligible(n) && self.pin(n) != Some(Pin::Detached) {
                self.show_window(n, self.last_locked.contains(&n));
            }
        }
    }

    // ---- to VR and back

    fn activate(&mut self, n: u32) {
        self.quiet_until = Instant::now() + FOCUS_QUIET;
        self.command("activate", n, json!({}));
    }

    fn activate_item(&mut self, id: &str) -> Answer {
        self.note_vr_input(true);
        if let Some(app) = id.strip_prefix("app:") {
            if self.apps.get(app).is_none() {
                self.apps = Apps::load();
            }
            self.pending_apps.insert(app.into(), Instant::now() + VR_LAUNCH);
            if let Err(e) = self.apps.launch(app) {
                self.pending_apps.remove(app);
                return Err(failed(format!("{e:#}")));
            }
            self.queue_items();
            // The item is no longer pending then.
            self.after(VR_LAUNCH, Timer::Items);
            return Ok(());
        }
        let n = id.strip_prefix("win:").and_then(|n| n.parse().ok()).filter(|n| self.eligible(*n))
            .ok_or_else(|| failed(format!("unknown window {id}")))?;
        if self.locked.contains(&n) {
            self.activate(n);
        } else if self.tiles.contains(&n) {
            if self.blocked.contains_key(&n) {
                self.corrections.remove(&n);
                self.retile();
                self.activate(n);
            } else {
                self.hide_window(n, false);
                self.retile();
            }
        } else {
            self.show_window(n, false);
            self.retile();
        }
        Ok(())
    }

    fn show_window(&mut self, n: u32, lock: bool) {
        if self.dash.is_none() || self.tiles.contains(&n) || self.restoring.get(&n).is_some_and(|r| r.close) {
            return;
        }
        if self.pin(n) == Some(Pin::Detached) {
            self.unpin(n);
        }
        self.origins.remove(&n);
        if !self.saved.contains_key(&n) {
            let place = match self.restoring.remove(&n) {
                Some(r) => Some(r.target),
                None => self.place_now(n),
            };
            self.saved.insert(n, place);
        }
        self.mark_fresh(n);
        self.add_tile(n, lock);
        self.command("raise", n, json!({}));
        self.activate(n);
        self.queue_layout(true);
        self.queue_items();
    }

    /// How the window is on the desktop now; `None` for one that never was there.
    fn place_now(&self, n: u32) -> Option<Place> {
        if let Some(p) = self.kept(n) {
            return Some(p.clone());
        }
        let f = self.facts(n);
        let known = self.desktop.get(&n);
        let state = |output: String, area, rect| Place { output, area, rect, maximized: f.maximized, fullscreen: f.fullscreen, minimized: f.minimized };
        match self.screens.iter().find(|s| s.name == f.output && Some(s.name.as_str()) != self.output()) {
            Some(s) => {
                let normal = f.maximized == 0 && !f.fullscreen && !f.minimized && fits_desktop(&f.rect, &s.area);
                let rect = if normal { Some(f.rect) } else {
                    known.filter(|k| k.2 == s.name).map(|(r, area, _)| Rect { x: r.x + s.area.x - area.x, y: r.y + s.area.y - area.y, ..*r })
                };
                Some(state(s.name.clone(), s.area, rect))
            }
            None => known.map(|(r, area, name)| state(name.clone(), *area, Some(*r))),
        }
    }

    /// Takes a window out of the row. A pinned one stays in VR, any other goes to the desktop.
    fn hide_window(&mut self, n: u32, close: bool) {
        self.forget_troubles(n);
        self.locked.remove(&n);
        self.tiles.retain(|t| *t != n);
        if self.pin(n).is_none() {
            self.restore_window(n, close);
        }
        self.queue_items();
    }

    fn return_window(&mut self, n: u32) {
        let pinned = self.unpin(n);
        self.hide_window(n, false);
        self.after_leaving(pinned);
    }

    fn after_leaving(&mut self, pinned: bool) {
        if pinned && self.pins.is_empty() && self.dash.as_ref().is_some_and(|d| d.view_closed) {
            self.close_dashboard(true);
        } else {
            self.retile();
        }
    }

    /// `close`: then ask the app to close it, like its own close button.
    fn restore_window(&mut self, n: u32, close: bool) {
        if self.restoring.contains_key(&n) || !self.windows.contains_key(&n) {
            return;
        }
        if self.active == Some(n) || !self.held.is_empty() {
            self.cancel_typing();
            self.release_held();
        }
        self.sizes.remove(&n);
        let saved = self.saved.remove(&n).flatten();
        let ours = self.output().map(String::from);
        let desk = |s: &&Screen| Some(&s.name) != ours.as_ref() && !s.name.contains(OUTPUT);
        let same = self.screens.iter().filter(desk).find(|s| saved.as_ref().is_some_and(|p| p.output == s.name));
        let Some(s) = same.or_else(|| self.screens.iter().filter(desk).find(|s| s.name == self.primary)).or_else(|| self.screens.iter().find(desk)) else {
            return log::warn!("no monitor to put window {n} back on");
        };
        let was = saved.as_ref().filter(|_| same.is_some()).map(|p| p.area);
        let rect = desktop_rect(saved.as_ref().and_then(|p| p.rect.as_ref()), was.as_ref(), &s.area, self.natural.get(&n).copied());
        let target = Place {
            output: s.name.clone(), area: s.area, rect: Some(rect),
            maximized: saved.as_ref().map_or(0, |p| p.maximized),
            fullscreen: saved.as_ref().is_some_and(|p| p.fullscreen),
            minimized: saved.as_ref().is_some_and(|p| p.minimized) || self.facts(n).minimized,
        };
        self.taken.remove(&n);
        self.quiet_until = Instant::now() + FOCUS_QUIET;
        self.command("give", n, json!({"rect": rect}));
        self.restoring.insert(n, Restore { target, since: Instant::now(), retried: false, close });
        self.once(RESTORE_RETRY, Timer::Restores);
    }

    fn advance_restores(&mut self) {
        let now = Instant::now();
        let mut done = Vec::new();
        let mut again = Vec::new();
        for (n, r) in &mut self.restoring {
            let Some((_, f)) = self.windows.get(n) else { continue };
            let want = r.target.rect.expect("a target has a place");
            let there = f.output == r.target.output && settled(&f.rect, &want, f.resizable);
            if there || now - r.since >= RESTORE_GIVE_UP {
                done.push((*n, there));
            } else if !r.retried && now - r.since >= RESTORE_RETRY {
                r.retried = true;
                if !f.minimized {
                    again.push((*n, want));
                }
            }
        }
        for (n, rect) in again {
            self.command("move", n, json!({"rect": rect}));
        }
        for (n, there) in done {
            let r = self.restoring.remove(&n).expect("restoring");
            if !there {
                log::info!("window {n} did not take its place on the desktop in time");
            }
            if let (true, Some(rect)) = (there, r.target.rect) {
                self.desktop.insert(n, (rect, r.target.area, r.target.output.clone()));
            }
            if r.close {
                self.command("close", n, json!({}));
            } else {
                self.command("state", n, json!({"maximized": r.target.maximized, "fullscreen": r.target.fullscreen, "minimized": r.target.minimized}));
            }
            self.queue_layout(false);
        }
        if !self.restoring.is_empty() {
            self.once(RESTORE_RETRY, Timer::Restores);
        } else if self.closing.is_some() {
            self.finish_closing();
        }
    }

    // ---- where windows go on the monitor

    /// Windows without a slot in the row that VR still shows.
    fn shelf(&self) -> Vec<u32> {
        self.pins.iter().map(|p| p.0).filter(|n| !self.tiles.contains(n)).collect()
    }

    fn reachable(&self, n: u32, (w, h): (f64, f64)) -> (f64, f64) {
        let f = self.facts(n);
        let fit = |v: f64, min: f64, max: f64| if max > 0.0 { v.min(max) } else { v }.max(min);
        (fit(w, f.min[0], f.max[0]), fit(h, f.min[1], f.max[1]))
    }

    fn resize_limits(&self, n: u32) -> Option<((f64, f64), (f64, f64))> {
        let (f, most) = (self.facts(n), self.dash.as_ref()?.largest());
        let (x, y) = (limits(f.min[0], f.max[0], 320.0, most.0), limits(f.min[1], f.max[1], 200.0, most.1));
        Some(((x.0, y.0), (x.1, y.1)))
    }

    /// Every window's rect on the monitor (all in the same place) and the height of the row.
    fn row(&mut self) -> (Vec<(u32, Rect)>, f64) {
        let Some(d) = &self.dash else { return (vec![], 0.0) };
        let (g, scale) = (d.gap(), d.scale);
        let default = ((d.size.0 / scale).floor() - 2.0 * g, (d.size.1 / scale).floor() - 2.0 * g);
        let rects: Vec<(u32, Rect)> = self.tiles.iter().copied().chain(self.shelf()).map(|n| {
            let f = self.facts(n);
            let want = self.sizes.get(&n).copied().unwrap_or(default);
            let (w, h) = if f.resizable { self.reachable(n, want) } else { (f.rect.w, f.rect.h) };
            (n, Rect { x: g, y: g, w, h })
        }).collect();
        let height = rects.iter().take(self.tiles.len()).map(|r| r.1.h + 2.0 * g).fold(default.1 + 2.0 * g, f64::max);
        let px = |(w, h): (f64, f64)| ((w + 2.0 * g) * scale, (h + 2.0 * g) * scale);
        let sizes: Vec<_> = rects.iter().map(|r| px((r.1.w, r.1.h))).collect();
        let view_closed = d.view_closed;
        let monitor = monitor_size(d.monitor, &sizes, px(d.largest()));
        self.dash.as_mut().expect("open").monitor = monitor;
        (rects, if view_closed { 0.0 } else { height })
    }

    /// The windows that fit the monitor as it is now, with where they go in the workspace.
    fn placements(&mut self) -> Vec<(u32, Rect)> {
        let Some(m) = self.monitor().map(|m| m.rect) else { return vec![] };
        let (rects, _) = self.row();
        rects.into_iter().map(|(n, r)| (n, Rect { x: r.x + m.x, y: r.y + m.y, ..r })).filter(|(_, r)| m.holds(r)).collect()
    }

    fn at_place(&self, n: u32, want: &Rect) -> bool {
        let f = self.facts(n);
        self.taken.contains(&n) && !f.minimized && !f.fullscreen && f.maximized == 0
            && Some(f.output.as_str()) == self.output() && settled(&f.rect, want, f.resizable)
    }

    fn place(&mut self, n: u32, rect: Rect) {
        self.taken.insert(n);
        // `home`: for the script, in case the bridge crashes.
        let home = self.saved.get(&n).and_then(|p| p.as_ref()?.rect);
        self.command("place", n, json!({"rect": rect, "home": home}));
    }

    fn retile(&mut self) {
        if self.dash.as_ref().is_none_or(|d| d.scaling.is_some()) {
            return;
        }
        for (n, rect) in self.placements() {
            if !self.at_place(n, &rect) {
                self.place(n, rect);
            }
        }
        // Slow clients don't always take the first request.
        self.cancel(|t| matches!(t, Timer::Settle { .. }));
        for ms in SETTLE {
            self.after(Duration::from_millis(ms), Timer::Settle { last: ms == SETTLE[3] });
        }
        self.queue_layout(true);
    }

    fn reapply(&mut self, last: bool) {
        if self.dash.as_ref().is_none_or(|d| d.scaling.is_some()) {
            return;
        }
        for (n, rect) in self.placements() {
            if !self.at_place(n, &rect) {
                if last {
                    log::info!("window {n} is at {:?}, its tile at {rect:?}", self.facts(n).rect);
                }
                self.place(n, rect);
            }
        }
        self.queue_layout(true);
    }

    /// Puts back windows that moved or resized on their own, but doesn't fight one that insists.
    fn correct(&mut self) {
        let pending = std::mem::take(&mut self.pending_corrections);
        if self.dash.as_ref().is_none_or(|d| d.scaling.is_some()) {
            return;
        }
        let now = Instant::now();
        for (n, rect) in self.placements() {
            if !pending.contains(&n) || !self.taken.contains(&n) || self.at_place(n, &rect) || self.facts(n).minimized {
                continue;
            }
            // Still on its way there.
            if self.fresh.contains_key(&n) {
                continue;
            }
            let c = self.corrections.entry(n).or_insert(Correction { since: now, count: 0, level: 0, until: now });
            if now - c.since > CORRECTION_WINDOW && now >= c.until {
                let level = if c.count >= CORRECTIONS { (c.level + 1).min(4) } else { 0 };
                *c = Correction { since: now, count: 0, level, until: now };
            }
            if c.count < CORRECTIONS {
                c.count += 1;
                if c.count == CORRECTIONS {
                    c.until = now + CORRECTION_WINDOW * (1 << c.level);
                }
                self.place(n, rect);
            }
        }
    }

    // ---- windows VR can't show yet

    fn mark_fresh(&mut self, n: u32) {
        self.fresh.insert(n, Instant::now());
        self.cancel(|t| *t == Timer::Fresh(n));
        self.after(FRESH, Timer::Fresh(n));
    }

    fn forget_troubles(&mut self, n: u32) {
        self.fresh.remove(&n);
        self.stuck.remove(&n);
        self.corrections.remove(&n);
        self.pending_corrections.remove(&n);
        self.cancel(|t| *t == Timer::Fresh(n) || *t == Timer::Stuck(n));
    }

    fn block_reason(&mut self, n: u32, want: &Rect) -> Option<&'static str> {
        let f = self.facts(n);
        if f.minimized {
            return Some("minimised");
        }
        if Some(f.output.as_str()) != self.output() {
            return Some("on another monitor");
        }
        if f.fullscreen || f.maximized != 0 {
            return Some("maximised or fullscreen");
        }
        let sized = !f.resizable || near_size(&f.rect, want);
        if self.fresh.get(&n).is_some_and(|since| !sized && since.elapsed() < FRESH) {
            return Some("not at its tile size");
        }
        // Its stream starts only now: on the desktop it would have the wrong resolution.
        (self.stream_node(n) == 0).then_some("no stream yet")
    }

    fn on_stuck(&mut self, n: u32) {
        self.emit_layout();
        let (Some(s), Some(why)) = (self.stuck.get_mut(&n), self.blocked.get(&n)) else { return };
        if s.attempts >= STUCK_ATTEMPTS {
            return log::warn!("window {n} still can't be shown in VR ({why}); giving up");
        }
        s.attempts += 1;
        log::info!("window {n} can't be shown in VR ({why}); placing it again ({}/{STUCK_ATTEMPTS})", s.attempts);
        self.corrections.remove(&n);
        self.last_layout.clear(); // send it again, with the size asked of the monitor
        if self.streams.get(&n).is_some_and(|s| s.failed) {
            self.streams.remove(&n);
        }
        self.retile();
        self.after(STUCK, Timer::Stuck(n));
    }

    // ---- streams

    /// The window's PipeWire node; 0 while it starts or if it failed.
    fn stream_node(&mut self, n: u32) -> u32 {
        if let Some(s) = self.streams.get_mut(&n) {
            s.idle = None;
            return s.node;
        }
        let id = self.new_stream_id();
        let stream = self.windows.get(&n).map(|(uuid, _)| self.kwin.window(id, uuid));
        self.streams.insert(n, WindowStream { id, stream, node: 0, failed: false, idle: None });
        0
    }

    fn close_idle_streams(&mut self) {
        for (_, s) in self.streams.extract_if(|_, s| s.idle.is_some_and(|t| t.elapsed() >= STREAM_LINGER)) {
            if let Some(s) = s.stream {
                self.kwin.close(s);
            }
        }
    }

    // ---- what VR is told

    fn items(&self) -> Value {
        let mut windows: Vec<(String, Vec<u32>)> = Vec::new();
        for n in self.windows.keys().copied().filter(|n| self.eligible(*n)) {
            let app = self.app_of(self.facts(n));
            match windows.iter_mut().find(|w| w.0 == app) {
                Some(w) => w.1.push(n),
                None => windows.push((app, vec![n])),
            }
        }
        let mut apps: Vec<&str> = self.favourites.iter().map(String::as_str).collect();
        for app in windows.iter().map(|w| w.0.as_str()).chain(self.pending_apps.keys().map(String::as_str)) {
            if !apps.contains(&app) {
                apps.push(app);
            }
        }
        let mut items = Vec::new();
        for id in apps {
            let app = self.apps.get(id);
            let item = |item_id: String, kind: &str, title: &str, shown: bool, pending: bool| json!({
                "app_id": id, "name": app.map_or(id, |a| &a.name), "icon": app.map_or(id, |a| &a.icon),
                "favorite": self.favourites.iter().any(|f| f == id), "id": item_id, "kind": kind, "title": title,
                "running": kind == "window", "shown": shown, "pending": pending,
            });
            match windows.iter().find(|w| w.0 == id) {
                Some((_, list)) => items.extend(list.iter().map(|n| item(win(*n), "window", &self.facts(*n).title, self.tiles.contains(n), false))),
                None => {
                    let pending = self.pending_apps.get(id).is_some_and(|until| *until > Instant::now());
                    if pending || self.favourites.iter().any(|f| f == id) {
                        items.push(item(format!("app:{id}"), "app", "", false, pending));
                    }
                }
            }
        }
        Value::Array(items)
    }

    fn cell_of(&mut self, n: u32) -> usize {
        if let Some(c) = self.cells.get(&n) {
            return *c;
        }
        let free = (0..).find(|c| !self.cells.values().any(|u| u == c)).expect("a free cell");
        self.cells.insert(n, free);
        free
    }

    /// Menus, popovers and dialogs of the windows VR shows: (window, parent).
    fn popups(&self) -> Vec<(u32, u32)> {
        let Some(output) = self.output() else { return vec![] };
        let by_uuid = |uuid: &String| self.ids.get(uuid).copied();
        self.order.iter().copied().filter_map(|n| {
            let (_, f) = self.windows.get(&n)?;
            if f.eligible || f.shell || f.minimized || f.output != output || is_guarded(f) || self.in_vr(n) || self.restoring.contains_key(&n) {
                return None;
            }
            let mut parent = f.parent.as_ref().and_then(by_uuid);
            for _ in 0..16 {
                match parent {
                    Some(p) if !self.in_vr(p) => parent = self.windows.get(&p).and_then(|w| w.1.parent.as_ref()).and_then(by_uuid),
                    _ => break,
                }
            }
            // X11 menus may not name their window: the uppermost of the same process, else of all.
            let shown = || self.order.iter().rev().copied().filter(|p| self.in_vr(*p));
            let parent = parent.filter(|p| self.in_vr(*p)).or_else(|| shown().find(|p| self.facts(*p).pid == f.pid)).or_else(|| shown().next())?;
            Some((n, parent))
        }).collect()
    }

    fn layout(&mut self) -> Value {
        self.blocked.clear();
        let Some(d) = &self.dash else {
            return json!({"open": false, "view_open": false, "ready": false, "node_id": 0, "monitor": null, "focused_id": null,
                "tiles": [], "popups": [], "pinned": [], "desired_width_px": 0, "row_height": 0});
        };
        let (scale, node, gap) = (d.scale, d.node, d.gap());
        let mut out = json!({"open": true, "view_open": d.view_open(), "ready": false, "node_id": node, "monitor": null, "focused_id": null,
            "tiles": [], "popups": [], "pinned": [], "desired_width_px": 0, "row_height": 0});
        let base = [d.size.0 / scale, d.size.1 / scale];
        let Some(Screen { name, rect: mon, .. }) = self.monitor().cloned() else { return out };
        let (rects, row_height) = self.row();
        let desired = self.dash.as_ref().expect("open").monitor;
        for (key, value) in [
            ("ready", json!(true)),
            ("monitor", json!({"connector": name, "x": mon.x.round() as i32, "y": mon.y.round() as i32, "width": mon.w, "height": mon.h, "scale": scale})),
            ("ui_scales", json!(UI_SCALES)), ("tile_gap", json!(gap)), ("base_logical", json!(base)),
            ("desired_width_px", json!(desired.0.round() as u32)), ("desired_height_px", json!(desired.1.round() as u32)),
            ("row_height", json!(row_height.min(mon.h))),
        ] {
            out[key] = value;
        }

        let mut slots: HashMap<u32, Value> = HashMap::new();
        let mut blocked = Vec::new();
        for (n, slot) in rects {
            let why = self.block_reason(n, &slot);
            let cell = self.cell_of(n) as f64 * CELL as f64;
            let limits = self.resize_limits(n).filter(|_| self.facts(n).resizable);
            let f = self.facts(n);
            let focused = why.is_none() && self.active == Some(n);
            let r = if why.is_some() { slot } else { Rect { x: f.rect.x - mon.x, y: f.rect.y - mon.y, ..f.rect } };
            let node = self.streams.get(&n).map_or(0, |s| s.node);
            slots.insert(n, json!({"id": win(n), "focused": focused, "title": f.title,
                "limits": limits.map(|(min, max)| json!({"min": [min.0, min.1], "max": [max.0, max.1]})),
                "x": cell + r.x, "y": r.y, "width": r.w, "height": r.h,
                // KWin's stream of a window is its frame, without the shadow.
                "capture": why.is_none().then(|| json!({"node": node, "x": 0, "y": 0, "width": r.w, "height": r.h}))}));
            if focused {
                out["focused_id"] = win(n).into();
            }
            if let Some(why) = why {
                blocked.push(win(n));
                self.blocked.insert(n, why);
            }
        }
        out["blocked"] = json!(blocked);
        out["pinned"] = self.pins.iter().map(|(n, mode)| {
            let mut p = slots[n].clone();
            p["mode"] = match mode { Pin::Left => "left", Pin::Right => "right", Pin::Detached => "detached" }.into();
            p["tile"] = self.tiles.contains(n).into();
            p["from"] = json!(self.origins.get(n));
            p
        }).collect();
        out["tiles"] = self.tiles.iter().map(|n| {
            let mut t = slots[n].clone();
            t["locked"] = self.locked.contains(n).into();
            t
        }).collect();
        let mut popups = Vec::new();
        for (n, parent) in self.popups() {
            // Menus are always on top, many and short-lived: they come from the monitor's stream.
            // A dialog can be covered by another window, so it gets its own.
            let own = !self.facts(n).menu && !self.streams.get(&n).is_some_and(|s| s.failed);
            let node = if own { self.stream_node(n) } else { 0 };
            if own && node == 0 {
                continue;
            }
            let r = self.facts(n).rect;
            let (x, y) = (r.x - mon.x, r.y - mon.y);
            let capture = if own { json!({"node": node, "x": 0, "y": 0, "width": r.w, "height": r.h}) } else {
                json!({"node": 0, "x": x, "y": y, "width": mon.w, "height": mon.h})
            };
            popups.push(json!({"id": win(n), "parent": win(parent), "x": self.cell_of(parent) as f64 * CELL as f64 + x, "y": y,
                "width": r.w, "height": r.h, "capture": capture}));
        }
        out["popups"] = popups.into();
        out
    }

    fn queue_items(&mut self) {
        self.once(Duration::ZERO, Timer::Items);
    }

    fn queue_layout(&mut self, urgent: bool) {
        if self.dash.is_some() || !self.last_layout.is_empty() {
            self.once(if urgent { Duration::ZERO } else { LAYOUT_DELAY }, Timer::Layout);
        }
    }

    fn emit_layout(&mut self) {
        if self.dash.as_ref().is_some_and(|d| d.scaling.is_some()) {
            return;
        }
        let layout = self.layout();
        // Streams and cells of windows that left VR.
        let popups: HashSet<u32> = self.popups().iter().map(|p| p.0).collect();
        let now = Instant::now();
        for n in self.streams.keys().copied().collect::<Vec<_>>() {
            if !self.in_vr(n) && !popups.contains(&n) && self.streams[&n].idle.is_none() {
                self.streams.get_mut(&n).expect("listed").idle = Some(now);
                self.after(STREAM_LINGER, Timer::Streams);
            }
        }
        let tiles = self.tiles.clone();
        let pins: Vec<u32> = self.pins.iter().map(|p| p.0).collect();
        self.cells.retain(|n, _| tiles.contains(n) || pins.contains(n));
        // Blocked windows get placed again after a while.
        self.stuck.retain(|n, s| {
            let still = self.blocked.contains_key(n);
            if !still && s.attempts > 0 {
                log::info!("window {n} is back in VR after {} ms", s.since.elapsed().as_millis());
            }
            still
        });
        for n in self.blocked.keys().copied().collect::<Vec<_>>() {
            if let Entry::Vacant(e) = self.stuck.entry(n) {
                e.insert(Stuck { since: Instant::now(), attempts: 0 });
                self.cancel(|t| *t == Timer::Stuck(n));
                self.after(STUCK, Timer::Stuck(n));
            }
        }
        self.fresh.retain(|n, _| self.blocked.contains_key(n));
        let text = layout.to_string();
        if text != self.last_layout {
            self.emit("LayoutChanged", &(&text,));
            self.last_layout = text;
        }
    }

    // ---- input
    //
    // VR's input only reaches the windows VR shows: the pointer is kept on their monitor, clicks
    // and scrolls need it there, keys need the focus there. Nothing gets through while the screen
    // is locked or the user is asked for permission. Releases always do, so nothing sticks.

    fn input_allowed(&self) -> bool {
        !self.screen_locked && self.consent.is_none() && self.monitor().is_some()
    }

    fn focus_in_vr(&self) -> bool {
        self.input_allowed() && self.active.and_then(|n| self.windows.get(&n))
            .is_some_and(|(_, f)| Some(f.output.as_str()) == self.output() && !is_guarded(f))
    }

    fn note_vr_input(&mut self, press: bool) {
        let now = Instant::now();
        self.vr_input = Some(now);
        self.desk_busy = false;
        if press {
            self.vr_press = Some(now);
        }
    }

    /// Whether the last input came from VR, and whether it clicked or typed there recently.
    fn input_origin(&self) -> (bool, bool) {
        let vr = self.vr_input.is_some_and(|t| !self.desk_busy && self.desk_input.is_none_or(|d| t > d));
        (vr, self.vr_press.is_some_and(|t| t.elapsed() < VR_LAUNCH))
    }

    /// Whether a new window VR's launcher did not ask for belongs there: the user was working in
    /// VR when it appeared, and a click there or an app shown there opened it.
    fn opens_in_vr(&self, n: u32) -> bool {
        let (vr, pressed) = self.opened_from.get(&n).copied().unwrap_or_default();
        let f = self.facts(n);
        let app = self.app_of(f);
        vr && (pressed || self.tiles.iter().copied().chain(self.shelf()).any(|t| {
            let shown = self.facts(t);
            (f.pid > 0 && shown.pid == f.pid) || self.app_of(shown) == app
        }))
    }

    fn may_press(&mut self, what: Held, pressed: bool, allowed: bool) -> bool {
        if !pressed {
            return self.held.remove(&what);
        }
        allowed && self.held.insert(what)
    }

    fn release_held(&mut self) {
        for what in std::mem::take(&mut self.held) {
            match what {
                Held::Button(b) => self.kwin.button(b, false),
                Held::Key(k) => self.kwin.key(k, false),
                Held::Sym(s) => self.kwin.keysym(s, false),
            }
        }
    }

    /// The uppermost of the windows VR shows.
    fn top_window(&self) -> Option<u32> {
        self.order.iter().rev().copied().find(|n| self.in_vr(*n) && !self.facts(*n).minimized)
    }

    // ---- drag and drop with VR
    //
    // While a button is held and the laser is off every window, the host asks for its own window
    // to come up under the pointer, which stays where it is. A drag from an app is then over it;
    // any other use of the button goes on as if nothing had happened.

    fn drag_window(&self) -> Option<u32> {
        self.windows.iter().find(|(_, (_, f))| f.drag).map(|(n, _)| *n)
    }

    /// Below the windows VR shows, on their monitor.
    fn drag_window_aside(&mut self) {
        self.drag_up = false;
        if let (Some(n), Some(m)) = (self.drag_window(), self.monitor().map(|m| m.rect)) {
            let focus = self.order.iter().rev().find(|w| **w != n && self.in_vr(**w)).map(|w| self.windows[w].0.clone());
            let r = self.facts(n).rect;
            self.command("aside", n, json!({"rect": [m.x, m.y, r.w, r.h], "focus": focus}));
        }
    }

    fn drag_surface(&mut self, up: bool, caller: u32) -> bool {
        let ours = self.drag_window().filter(|n| self.facts(*n).pid == i64::from(caller));
        let monitor = self.monitor().map(|m| m.rect);
        // The desk's mouse may have taken the pointer back since VR last moved it.
        let middle = monitor.filter(|_| self.held.is_empty()).map(|m| (m.x + m.w / 2.0, m.y + m.h / 2.0));
        let (Some(n), Some(m), Some((x, y)), true) =
            (ours, monitor, self.pointer.as_ref().map(|p| (p.x, p.y)).or(middle), up && self.input_allowed())
        else {
            if self.drag_up {
                self.drag_window_aside();
            }
            return false;
        };
        let r = self.facts(n).rect;
        let within = |v: f64, from: f64, size: f64, room: f64| (v - size / 2.0).min(from + room - size).max(from).round();
        self.command("under", n, json!({"rect": [within(x, m.x, r.w, m.w), within(y, m.y, r.h, m.h), r.w, r.h]}));
        self.sync();
        self.drag_up = true;
        self.note_vr_input(false);
        self.pointer = Some(VrPointer { x, y, at: Instant::now() });
        // The pointer has to move for the window under it to be looked up again.
        self.kwin.motion(if x > m.x + 1.0 { x - 1.0 } else { x + 1.0 }, y);
        self.kwin.motion(x, y);
        true
    }

    /// Moves the pointer to a position from VR. The window it is on has to be on top, as all of
    /// them lie in the same place. While another one has a menu open, passing over this one must
    /// not cover the menu: the position is kept until VR clicks (`force`).
    fn point(&mut self, x: f64, y: f64, force: bool) {
        let (cell, on_monitor) = from_cell(x);
        let Some(n) = self.cells.iter().find(|(n, c)| **c == cell && self.in_vr(**n)).map(|(n, _)| *n) else { return };
        let Some(m) = self.monitor().map(|m| m.rect) else { return };
        if self.drag_up {
            self.drag_window_aside();
            self.sync();
        }
        let top = self.top_window();
        if top != Some(n) {
            if !force && self.popups().iter().any(|(p, parent)| Some(*parent) == top && self.facts(*p).menu) {
                self.pointer_waits = Some((x, y));
                return;
            }
            self.command("raise", n, json!({}));
            // Commands and input reach KWin on different ways: the click must not overtake this.
            self.sync();
        }
        self.note_vr_input(false);
        let (px, py) = (m.x + on_monitor.clamp(0.0, m.w - 1.0), m.y + y.clamp(0.0, m.h - 1.0));
        self.pointer = Some(VrPointer { x: px, y: py, at: Instant::now() });
        self.kwin.motion(px, py);
    }

    fn pointer_button(&mut self, button: u32, pressed: bool) {
        let allowed = pressed && self.input_allowed();
        if allowed && let Some((x, y)) = self.pointer_waits.take() {
            self.point(x, y, true);
        }
        if (1..=3).contains(&button) && self.may_press(Held::Button(button), pressed, allowed && self.pointer.is_some()) {
            self.note_vr_input(pressed);
            self.kwin.button(button, pressed);
        }
    }

    /// The desk's mouse gets its pointer back with its first nudge after VR had it.
    fn on_cursor(&mut self) {
        let Some(m) = self.monitor().map(|m| m.rect) else { return };
        let (x, y) = self.cursor;
        if !m.contains(x, y) {
            self.desk = Some((x, y));
            // Nobody but VR's own motion can put it back on the monitor.
            if self.pointer.as_ref().is_some_and(|p| p.at.elapsed() > VR_POINTER) {
                self.pointer = None;
            }
            return;
        }
        let nudged = self.pointer.as_ref().is_some_and(|p| p.at.elapsed() > VR_POINTER && (p.x - x).hypot(p.y - y) > 2.0);
        if nudged && self.held.is_empty() {
            self.return_pointer();
        }
    }

    fn return_pointer(&mut self) {
        let ours = self.output().map(String::from);
        let on_ours = self.screens.iter().any(|s| Some(&s.name) == ours.as_ref() && s.rect.contains(self.cursor.0, self.cursor.1));
        if !on_ours && self.pointer.is_none() {
            return;
        }
        let desk: Vec<&Screen> = self.screens.iter().filter(|s| Some(&s.name) != ours.as_ref()).collect();
        let main = desk.iter().find(|s| s.name == self.primary).or(desk.first());
        let back = self.desk.filter(|p| desk.iter().any(|s| s.rect.contains(p.0, p.1)))
            .or(main.map(|s| (s.rect.x + s.rect.w / 2.0, s.rect.y + s.rect.h / 2.0)));
        self.pointer = None;
        if let Some((x, y)) = back {
            self.kwin.motion(x, y);
        }
    }

    // ---- typing

    fn enqueue(&mut self, keys: Vec<u32>) -> Answer {
        if !self.focus_in_vr() {
            return Err(fault("NoFocus", "the focused window is not on the VR dashboard"));
        }
        if self.typing.len() + keys.len() > TYPE_PENDING_MAX {
            return Err(fault("Busy", "still typing earlier text; try again shortly"));
        }
        self.typing.extend(keys);
        self.once(TYPE_INTERVAL, Timer::Type);
        Ok(())
    }

    fn type_next(&mut self) {
        if !self.focus_in_vr() {
            return self.typing.clear();
        }
        if let Some(sym) = self.typing.pop_front() {
            self.note_vr_input(true);
            self.kwin.keysym(sym, true);
            self.kwin.keysym(sym, false);
        }
        if !self.typing.is_empty() {
            self.once(TYPE_INTERVAL, Timer::Type);
        }
    }

    fn cancel_typing(&mut self) {
        self.typing.clear();
        self.cancel(|t| *t == Timer::Type);
    }

    // ---- text fields

    fn queue_text_focus(&mut self) {
        self.cancel(|t| *t == Timer::TextFocus);
        self.after(TEXT_FOCUS_DEBOUNCE, Timer::TextFocus);
    }

    /// KWin tells that a text field has the focus, but not what kind: the purpose is always 0.
    fn publish_text_focus(&mut self) {
        let focus = self.active.filter(|_| self.text_active && self.focus_in_vr());
        if focus == self.text_sent {
            return;
        }
        let id = focus.or(self.text_sent).map(win).unwrap_or_default();
        self.text_sent = focus;
        self.emit("TextFocus", &(focus.is_some(), id, 0u32));
    }
}

fn right_edge(o: &Output) -> i32 {
    // Transforms 1, 3, 5 and 7 turn the monitor a quarter.
    let width = if o.transform & 1 == 1 { o.mode.1 } else { o.mode.0 };
    o.x + (width as f64 / o.scale.max(0.1)).ceil() as i32
}

/// ASCII and Latin-1 are their own keysyms, anything else has a Unicode one.
fn keysyms(text: &str) -> Vec<u32> {
    text.chars().filter_map(|c| match c as u32 {
        0x0a => Some(KEY_RETURN),
        0x09 => Some(KEY_TAB),
        cp @ (0x20..=0x7e | 0xa0..=0xff) => Some(cp),
        cp if cp > 0xff => Some(0x0100_0000 + cp),
        _ => None,
    }).collect()
}

fn is_from_script(m: &Msg) -> bool {
    matches!(m, Msg::Bus(m) if m.message_type() == Type::MethodCall && m.header().interface().is_some_and(|i| i.as_str() == SCRIPT_IFACE))
}

fn sender(m: &Message) -> String {
    m.header().sender().map(|s| s.to_string()).unwrap_or_default()
}

pub fn name_owner(bus: &Connection, name: &str) -> Option<String> {
    let name = zbus::names::BusName::try_from(name).ok()?;
    DBusProxy::new(bus).ok()?.get_name_owner(name).ok().map(|o| o.to_string())
}

fn caller_pid(bus: &Connection, name: &str) -> Result<u32> {
    let name = zbus::names::BusName::try_from(name)?;
    Ok(DBusProxy::new(bus)?.get_connection_unix_process_id(name)?)
}

/// A boolean of the desktop's; false if it isn't there. Without a property: the screen lock.
fn property(bus: &Connection, service: &str, path: &str, name: Option<&str>) -> bool {
    match name {
        Some(name) => bus.call_method(Some(service), path, Some("org.freedesktop.DBus.Properties"), "Get", &("org.kde.kwin.VirtualKeyboard", name))
            .ok().and_then(|r| r.body().deserialize::<zbus::zvariant::OwnedValue>().ok()).and_then(|v| bool::try_from(v).ok()),
        None => bus.call_method(Some(service), path, Some(service), "GetActive", &()).ok().and_then(|r| r.body().deserialize().ok()),
    }.unwrap_or(false)
}

const INTROSPECTION: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node><interface name="org.underworld.Bridge1">
<method name="Hello"><arg type="s" direction="in" name="saved_token"/><arg type="s" direction="out" name="token"/></method>
<method name="OpenDashboard"><arg type="i" direction="in" name="width_px"/><arg type="i" direction="in" name="height_px"/><arg type="d" direction="in" name="scale"/><arg type="u" direction="out" name="pipewire_node_id"/></method>
<method name="CloseDashboard"/><method name="CloseDashboardForExit"/>
<method name="SetDashboardVisible"><arg type="b" direction="in" name="visible"/></method>
<method name="SetDashboardScale"><arg type="d" direction="in" name="scale"/></method>
<method name="ListItems"><arg type="s" direction="out" name="items_json"/></method>
<method name="ActivateItem"><arg type="s" direction="in" name="item_id"/></method>
<method name="ActivateItemTraced"><arg type="s" direction="in" name="item_id"/><arg type="t" direction="in" name="job"/></method>
<method name="HideAll"/>
<method name="HideWindow"><arg type="s" direction="in" name="id"/></method>
<method name="CloseWindow"><arg type="s" direction="in" name="id"/></method>
<method name="LockWindow"><arg type="s" direction="in" name="id"/><arg type="i" direction="in" name="slot"/></method>
<method name="SetPin"><arg type="s" direction="in" name="id"/><arg type="s" direction="in" name="mode"/></method>
<method name="ResizeWindow"><arg type="s" direction="in" name="id"/><arg type="i" direction="in" name="width"/><arg type="i" direction="in" name="height"/></method>
<method name="GetLayout"><arg type="s" direction="out" name="layout_json"/></method>
<method name="PointerMotion"><arg type="d" direction="in" name="x"/><arg type="d" direction="in" name="y"/></method>
<method name="PointerButton"><arg type="u" direction="in" name="button"/><arg type="b" direction="in" name="pressed"/></method>
<method name="DragSurface"><arg type="b" direction="in" name="under_pointer"/><arg type="b" direction="out" name="done"/></method>
<method name="PointerScroll"><arg type="d" direction="in" name="dx"/><arg type="d" direction="in" name="dy"/></method>
<method name="Key"><arg type="u" direction="in" name="keyval"/><arg type="b" direction="in" name="pressed"/></method>
<method name="KeyCode"><arg type="u" direction="in" name="evdev_keycode"/><arg type="b" direction="in" name="pressed"/></method>
<method name="FocusWindow"><arg type="s" direction="in" name="id"/></method>
<method name="TypeText"><arg type="s" direction="in" name="text"/></method>
<method name="PressEnter"/>
<signal name="ItemsChanged"/>
<signal name="LayoutChanged"><arg type="s" name="layout_json"/></signal>
<signal name="TextFocus"><arg type="b" name="focused"/><arg type="s" name="window_id"/><arg type="u" name="purpose"/></signal>
</interface></node>"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_becomes_keysyms() {
        assert_eq!(keysyms("aé\n\t\u{7}€"), [0x61, 0xe9, KEY_RETURN, KEY_TAB, 0x0100_20ac]);
    }

    #[test]
    fn a_position_names_its_window() {
        assert_eq!(from_cell(100.0), (0, 100.0));
        assert_eq!(from_cell(2.0 * CELL as f64 + 5.0), (2, 5.0));
        // A menu may reach a little over the monitor's left edge.
        assert_eq!(from_cell(CELL as f64 - 20.0), (1, -20.0));
    }

    #[test]
    fn a_turned_monitor_is_as_wide_as_it_is_high() {
        let o = Output { x: 100, transform: 1, scale: 1.5, mode: (2560, 1440), ..Output::default() };
        assert_eq!(right_edge(&o), 100 + 960);
    }

    #[test]
    fn script_events_tell_no_focus_from_no_news() {
        let e: ScriptEvent = serde_json::from_str(r#"{"active":null}"#).unwrap();
        assert_eq!(e.active, Some(None));
        assert_eq!(serde_json::from_str::<ScriptEvent>("{}").unwrap().active, None);
    }
}
