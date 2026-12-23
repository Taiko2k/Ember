//! Media players for the dashboard's media bars, over MPRIS on the session bus.
//!
//! Threads: a listener forwards bus signals, a worker keeps the player list and makes every D-Bus
//! call, and a loader reads covers ([`cover`]). A slow player or server never holds up a frame.
//! The list goes to modules as the `Media` bus signal, in the order the players connected:
//!
//! ```json
//! [{"id": 3, "player": "Example Player", "icon": "app:org.example.Player.desktop", "track": 5,
//!   "title": "Harbour Lights", "artist": "The Example Band", "cover": "cover:12",
//!   "status": "playing", "rate": 1.0, "position_ms": 92000, "length_ms": 242000,
//!   "can_play_pause": true, "can_next": true, "can_previous": true, "can_seek": true}]
//! ```
//!
//! Host calls: `media.play_pause`, `media.next`, `media.previous` with `{"id": 3}`, and
//! `media.seek {"id": 3, "track": 5, "position_ms": 60000}`.
//!
//! Titles, artists and addresses are private: they are never logged or written to disk.

pub mod cover;
mod model;

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use zbus::blocking::{Connection, MessageIterator, connection, fdo::DBusProxy};
use zbus::zvariant::{ObjectPath, OwnedValue};

use crate::gfx::icons::Icons;
use model::{Candidate, PREFIX, Props, Status};

pub const SIGNAL: &str = "Media";

const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const CALL_TIMEOUT: Duration = Duration::from_secs(1);
/// Not every player reports a jump: the position is read again this often while one plays.
const RESYNC: Duration = Duration::from_secs(5);
/// A jump smaller than this is not passed on.
const DRIFT_MS: u64 = 1500;

/// One bar, except for its running position.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Bar {
    id: u32,
    player: String,
    /// `app:<desktop id>`, or empty when it has no icon.
    icon: String,
    /// Changes with the track, so a late seek can't land in the next one.
    track: u32,
    title: String,
    artist: String,
    /// Image id of the loaded cover, or empty.
    cover: String,
    status: Status,
    rate: f64,
    length_ms: u64,
    can_play_pause: bool,
    can_next: bool,
    can_previous: bool,
    can_seek: bool,
}

/// A bar's position when it was read: the properties and the time.
type Clock = (Props, Instant);

#[derive(Default)]
struct Shared {
    generation: u64,
    bars: Vec<(Bar, Clock)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    PlayPause,
    Next,
    Previous,
    Seek { track: u32, position_ms: u64 },
}

enum Msg {
    Owner { name: String, new: String },
    Changed { sender: String },
    Seeked { sender: String, position_us: i64 },
    Do { id: u32, action: Action },
    Cover { id: u32, ticket: u64, png: Option<Vec<u8>> },
    WebCovers,
}

/// The frame thread's side.
pub struct Media {
    shared: Arc<Mutex<Shared>>,
    sent: u64,
    /// `None` with canned players.
    tx: Option<Sender<Msg>>,
    web: Arc<AtomicBool>,
}

impl Media {
    pub fn start(icons: Icons, web_covers: bool) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let web = Arc::new(AtomicBool::new(web_covers));
        let (tx, rx) = mpsc::channel();
        let (sh, w, t) = (shared.clone(), web.clone(), tx.clone());
        // Not joined at exit: a call to a hung player must not hold it up.
        let spawned = std::thread::Builder::new().name("media".into()).spawn(move || {
            if let Err(e) = work(sh, icons, w, t, rx) {
                log::warn!("[media] no media controls: {e}");
            }
        });
        if let Err(e) = spawned {
            log::warn!("[media] no media controls: {e}");
        }
        Media { shared, sent: 0, tx: Some(tx), web }
    }

    /// Made-up players for `--fake-bridge`; their buttons work on the canned state.
    pub fn fake(icons: &Icons) -> Self {
        let now = Instant::now();
        let mut bars = Vec::new();
        let tracks = [
            ("Example Player", "Harbour Lights", "The Example Band", 92_000, 242_000, Status::Playing),
            ("Example Radio", "A live stream with a title that is much too long for its bar", "Radio Example", 0, 0, Status::Paused),
            ("Example Videos", "", "", 0, 0, Status::Stopped),
        ];
        for (i, (player, title, artist, position_ms, length_ms, status)) in tracks.into_iter().enumerate() {
            let on = !title.is_empty();
            let props = Props {
                status, rate: 1.0, title: title.into(), artist: artist.into(), position_ms, length_ms,
                can_play_pause: on, can_next: length_ms > 0, can_previous: length_ms > 0, can_seek: length_ms > 0,
                ..Default::default()
            };
            let mut cover = String::new();
            if length_ms > 0 && let Some(png) = cover::sample([83, 74, 183], [240, 153, 123]) {
                cover = icons.add_cover(png);
            }
            bars.push((bar(i as u32 + 1, player, "", 1, &cover, &props), (props, now)));
        }
        Media { shared: Arc::new(Mutex::new(Shared { generation: 1, bars })), sent: 0, tx: None, web: Arc::default() }
    }

    /// The signal's body when something changed.
    pub fn poll_json(&mut self) -> Option<String> {
        let s = self.shared.lock().ok()?;
        if s.generation == self.sent {
            return None;
        }
        self.sent = s.generation;
        Some(json(&s.bars))
    }

    /// The current state, for a module that just (re)started.
    pub fn json(&self) -> String {
        self.shared.lock().map(|s| json(&s.bars)).unwrap_or_else(|_| "[]".into())
    }

    pub fn set_web_covers(&self, on: bool) {
        if self.web.swap(on, Ordering::SeqCst) != on
            && let Some(tx) = &self.tx
        {
            let _ = tx.send(Msg::WebCovers);
        }
    }

    pub fn call(&self, name: &str, args_json: &str) -> Result<String, String> {
        let v: serde_json::Value = serde_json::from_str(args_json).map_err(|e| e.to_string())?;
        let int = |k: &str| v[k].as_u64().ok_or_else(|| format!("missing {k}"));
        let id = int("id")? as u32;
        let action = match name {
            "media.play_pause" => Action::PlayPause,
            "media.next" => Action::Next,
            "media.previous" => Action::Previous,
            "media.seek" => Action::Seek { track: int("track")? as u32, position_ms: int("position_ms")? },
            _ => return Err(format!("unknown call {name}")),
        };
        let mut s = self.shared.lock().map_err(|_| "media state poisoned")?;
        let (bar, clock) = s.bars.iter_mut().find(|(b, _)| b.id == id).ok_or("no such player")?;
        let allowed = match action {
            Action::PlayPause => bar.can_play_pause,
            Action::Next => bar.can_next,
            Action::Previous => bar.can_previous,
            Action::Seek { track, .. } => bar.can_seek && bar.track == track,
        };
        if !allowed {
            return Err("the player can't do that now".into());
        }
        match &self.tx {
            Some(tx) => tx.send(Msg::Do { id, action }).map_err(|_| "media worker stopped")?,
            None => {
                let now = Instant::now();
                clock.0.position_ms = clock.0.position(now - clock.1);
                clock.1 = now;
                match action {
                    Action::PlayPause => clock.0.status = if clock.0.status == Status::Playing { Status::Paused } else { Status::Playing },
                    Action::Seek { position_ms, .. } => clock.0.position_ms = position_ms,
                    Action::Next | Action::Previous => clock.0.position_ms = 0,
                }
                bar.status = clock.0.status;
                s.generation += 1;
            }
        }
        Ok(String::new())
    }
}

fn bar(id: u32, player: &str, icon: &str, track: u32, cover: &str, p: &Props) -> Bar {
    Bar {
        id,
        player: player.into(),
        icon: icon.into(),
        track,
        title: p.title.clone(),
        artist: p.artist.clone(),
        cover: cover.into(),
        status: p.status,
        rate: p.rate,
        length_ms: p.length_ms,
        can_play_pause: p.can_play_pause,
        can_next: p.can_next,
        can_previous: p.can_previous,
        can_seek: p.can_seek,
    }
}

fn json(bars: &[(Bar, Clock)]) -> String {
    #[derive(Serialize)]
    struct Entry<'a> {
        #[serde(flatten)]
        bar: &'a Bar,
        position_ms: u64,
    }
    let v: Vec<Entry> = bars.iter().map(|(bar, (p, at))| Entry { bar, position_ms: p.position(at.elapsed()) }).collect();
    serde_json::to_string(&v).unwrap_or_else(|_| "[]".into())
}

// ---------------------------------------------------------------- the worker

struct Player {
    id: u32,
    /// The well-known name, and the unique name behind it (signals carry that one).
    name: String,
    owner: String,
    pid: Option<u32>,
    label: String,
    icon: String,
    props: Props,
    read_at: Instant,
    track: u32,
    last_used: u64,
    /// The image shown, and the request that may replace it.
    cover: String,
    ticket: u64,
}

struct Job {
    id: u32,
    ticket: u64,
    url: String,
}

struct Worker {
    bus: Connection,
    shared: Arc<Mutex<Shared>>,
    icons: Icons,
    web: Arc<AtomicBool>,
    jobs: Sender<Job>,
    players: Vec<Player>,
    next_id: u32,
    /// Counts uses and cover requests.
    counter: u64,
}

fn session() -> zbus::Result<Connection> {
    connection::Builder::session()?.method_timeout(CALL_TIMEOUT).build()
}

fn work(shared: Arc<Mutex<Shared>>, icons: Icons, web: Arc<AtomicBool>, tx: Sender<Msg>, rx: Receiver<Msg>) -> zbus::Result<()> {
    // Signals have a connection of their own, read without pause, so none is lost during a call.
    let signals = session()?;
    let dbus = DBusProxy::new(&signals)?;
    for rule in [
        "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',arg0namespace='org.mpris.MediaPlayer2'",
        "type='signal',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',path='/org/mpris/MediaPlayer2'",
        "type='signal',interface='org.mpris.MediaPlayer2.Player',member='Seeked',path='/org/mpris/MediaPlayer2'",
    ] {
        dbus.add_match_rule(rule.try_into()?)?;
    }
    let messages = MessageIterator::from(&signals);
    let to_worker = tx.clone();
    std::thread::Builder::new().name("media-signals".into()).spawn(move || {
        for m in messages.flatten() {
            if let Some(msg) = signal(&m)
                && to_worker.send(msg).is_err()
            {
                return;
            }
        }
    })?;
    let (jobs, job_rx) = mpsc::channel::<Job>();
    let allowed = web.clone();
    std::thread::Builder::new().name("media-covers".into()).spawn(move || {
        while let Ok(first) = job_rx.recv() {
            // Skipping through tracks: only each player's last request matters.
            let mut latest = HashMap::from([(first.id, first)]);
            latest.extend(job_rx.try_iter().map(|j| (j.id, j)));
            for j in latest.into_values() {
                let png = cover::load(&j.url, allowed.load(Ordering::SeqCst));
                if tx.send(Msg::Cover { id: j.id, ticket: j.ticket, png }).is_err() {
                    return;
                }
            }
        }
    })?;

    let bus = session()?;
    let names = DBusProxy::new(&bus)?.list_names()?;
    let mut w = Worker { bus, shared, icons, web, jobs, players: Vec::new(), next_id: 1, counter: 0 };
    for n in names.iter().map(|n| n.as_str()).filter(|n| model::is_player(n)) {
        if let Ok(owner) = DBusProxy::new(&w.bus)?.get_name_owner(n.try_into()?) {
            w.owner_changed(n, owner.as_str());
        }
    }
    w.publish(false);
    w.run(&rx);
    Ok(())
}

fn signal(m: &zbus::Message) -> Option<Msg> {
    let h = m.header();
    let sender = h.sender()?.to_string();
    match h.member()?.as_str() {
        "NameOwnerChanged" if sender == "org.freedesktop.DBus" => {
            let (name, _, new) = m.body().deserialize::<(String, String, String)>().ok()?;
            model::is_player(&name).then_some(Msg::Owner { name, new })
        }
        "PropertiesChanged" if h.path()?.as_str() == PATH => Some(Msg::Changed { sender }),
        "Seeked" if h.path()?.as_str() == PATH => Some(Msg::Seeked { sender, position_us: m.body().deserialize().ok()? }),
        _ => None,
    }
}

impl Worker {
    fn run(&mut self, rx: &Receiver<Msg>) {
        loop {
            let playing = self.players.iter().any(|p| p.props.status == Status::Playing);
            let first = match rx.recv_timeout(if playing { RESYNC } else { Duration::from_secs(3600) }) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let mut dirty = BTreeSet::new();
            let mut jumped = false;
            if first.is_none() {
                dirty.extend(self.players.iter().filter(|p| p.props.status == Status::Playing).map(|p| p.owner.clone()));
            }
            // Players announce one change in several signals: read the result once.
            for m in first.into_iter().chain(rx.try_iter()) {
                match m {
                    Msg::Owner { name, new } => self.owner_changed(&name, &new),
                    Msg::Changed { sender } => {
                        dirty.insert(sender);
                    }
                    Msg::Seeked { sender, position_us } => {
                        for p in self.players.iter_mut().filter(|p| p.owner == sender) {
                            p.props.position_ms = position_us.max(0) as u64 / 1000;
                            p.read_at = Instant::now();
                            jumped = true;
                        }
                    }
                    Msg::Do { id, action } => {
                        jumped |= self.act(id, action);
                    }
                    Msg::Cover { id, ticket, png } => {
                        if let Some(p) = self.players.iter_mut().find(|p| p.id == id && p.ticket == ticket) {
                            let shown = !cover::is_web(&p.props.art_url) || self.web.load(Ordering::SeqCst);
                            let new = png.filter(|_| shown).map(|b| self.icons.add_cover(b)).unwrap_or_default();
                            self.icons.drop_cover(&std::mem::replace(&mut p.cover, new));
                        }
                    }
                    Msg::WebCovers => {
                        for i in 0..self.players.len() {
                            if cover::is_web(&self.players[i].props.art_url) {
                                self.request_cover(i);
                            }
                        }
                    }
                }
            }
            for i in 0..self.players.len() {
                if dirty.contains(&self.players[i].owner) {
                    self.refresh(i);
                }
            }
            self.publish(jumped);
        }
    }

    fn count(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    fn get_all(&self, name: &str, interface: &str) -> Option<HashMap<String, OwnedValue>> {
        let m = self.bus.call_method(Some(name), PATH, Some("org.freedesktop.DBus.Properties"), "GetAll", &(interface,)).ok()?;
        m.body().deserialize().ok()
    }

    fn owner_changed(&mut self, name: &str, new: &str) {
        if self.players.iter().any(|p| p.name == name && p.owner == new) {
            return;
        }
        for p in self.players.extract_if(.., |p| p.name == name) {
            self.icons.drop_cover(&p.cover);
        }
        if new.is_empty() {
            return;
        }
        let root = self.get_all(name, ROOT).unwrap_or_default();
        let text = |k: &str| root.get(k).and_then(|v| v.downcast_ref::<String>().ok()).filter(|s| !s.trim().is_empty());
        let short = name.trim_start_matches(PREFIX).split('.').next().unwrap_or_default();
        let entry = text("DesktopEntry").unwrap_or_else(|| short.to_string());
        let icon = format!("app:{}.desktop", entry.trim_end_matches(".desktop"));
        let pid = DBusProxy::new(&self.bus).ok().and_then(|d| d.get_connection_unix_process_id(name.try_into().ok()?).ok());
        let id = self.next_id;
        self.next_id += 1;
        let last_used = self.count();
        self.players.push(Player {
            id,
            name: name.into(),
            owner: new.into(),
            pid,
            label: text("Identity").unwrap_or_else(|| short.to_string()),
            icon: self.icons.path(&icon).map(|_| icon).unwrap_or_default(),
            props: Props { rate: 1.0, ..Default::default() },
            read_at: Instant::now(),
            track: 0,
            last_used,
            cover: String::new(),
            ticket: 0,
        });
        self.refresh(self.players.len() - 1);
    }

    /// Reads a player's properties again. One that doesn't answer keeps what it had.
    fn refresh(&mut self, i: usize) {
        let Some(map) = self.get_all(&self.players[i].name, PLAYER) else { return };
        let props = model::parse(&map);
        let p = &mut self.players[i];
        let started = props.status == Status::Playing && p.props.status != Status::Playing;
        let other = props.other_track(&p.props);
        // Titles often arrive before their cover, and some players reuse one file for every cover.
        let cover = other || props.art_url != p.props.art_url;
        p.track += other as u32;
        p.props = props;
        p.read_at = Instant::now();
        if started {
            self.players[i].last_used = self.count();
        }
        if cover {
            self.request_cover(i);
        }
    }

    /// The old cover stays until the new one is there, unless there is none to wait for.
    fn request_cover(&mut self, i: usize) {
        let ticket = self.count();
        let p = &mut self.players[i];
        p.ticket = ticket;
        let url = p.props.art_url.clone();
        if url.is_empty() || cover::is_web(&url) && !self.web.load(Ordering::SeqCst) {
            self.icons.drop_cover(&std::mem::take(&mut p.cover));
        } else {
            let _ = self.jobs.send(Job { id: p.id, ticket, url });
        }
    }

    /// Returns whether the position jumped.
    fn act(&mut self, id: u32, action: Action) -> bool {
        let used = self.count();
        let bus = self.bus.clone();
        let Some(p) = self.players.iter_mut().find(|p| p.id == id) else { return false };
        p.last_used = used;
        let call = |method: &str| bus.call_method(Some(p.name.as_str()), PATH, Some(PLAYER), method, &()).map(|_| ());
        let r = match action {
            Action::PlayPause => call(if p.props.status == Status::Playing { "Pause" } else { "Play" }),
            Action::Next => call("Next"),
            Action::Previous => call("Previous"),
            Action::Seek { track, .. } if track != p.track => return false,
            Action::Seek { position_ms, .. } => {
                let to = position_ms.min(p.props.length_ms);
                let us = to as i64 * 1000;
                let r = match p.props.track_id.as_deref().and_then(|t| ObjectPath::try_from(t).ok()) {
                    Some(t) => bus.call_method(Some(p.name.as_str()), PATH, Some(PLAYER), "SetPosition", &(t, us)),
                    None => {
                        let from = p.props.position(p.read_at.elapsed()) as i64 * 1000;
                        bus.call_method(Some(p.name.as_str()), PATH, Some(PLAYER), "Seek", &(us - from,))
                    }
                };
                if r.is_ok() {
                    p.props.position_ms = to;
                    p.read_at = Instant::now();
                }
                r.map(|_| ())
            }
        };
        if let Err(e) = &r {
            // Only the error's name: its text comes from the player and may hold a title.
            let what = if let zbus::Error::MethodError(name, ..) = e { name.to_string() } else { "no answer".into() };
            log::warn!("[media] player {id}: {} failed: {what}", match action {
                Action::PlayPause => "play/pause",
                Action::Next => "next",
                Action::Previous => "previous",
                Action::Seek { .. } => "seek",
            });
        }
        matches!(action, Action::Seek { .. })
    }

    fn publish(&self, jumped: bool) {
        let all: Vec<Candidate> = self.players.iter().map(|p| Candidate { owner: &p.owner, pid: p.pid, speaks_for: p.props.speaks_for, last_used: p.last_used }).collect();
        let bars: Vec<(Bar, Clock)> = model::choose(&all)
            .into_iter()
            .map(|i| {
                let p = &self.players[i];
                (bar(p.id, &p.label, &p.icon, p.track, &p.cover, &p.props), (p.props.clone(), p.read_at))
            })
            .collect();
        let Ok(mut s) = self.shared.lock() else { return };
        let now = Instant::now();
        let at = |c: &Clock| c.0.position(now.saturating_duration_since(c.1));
        let same = !jumped && s.bars.len() == bars.len() && s.bars.iter().zip(&bars).all(|(a, b)| a.0 == b.0 && at(&a.1).abs_diff(at(&b.1)) < DRIFT_MS);
        if !same {
            s.bars = bars;
            s.generation += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canned_players_answer_their_buttons() {
        let mut m = Media::fake(&Icons::default());
        let v: serde_json::Value = serde_json::from_str(&m.poll_json().unwrap()).unwrap();
        assert_eq!(v.as_array().unwrap().len(), model::MAX_BARS);
        assert_eq!((&v[0]["status"], v[0]["position_ms"].as_u64().unwrap() / 1000), (&serde_json::json!("playing"), 92));
        assert!(m.poll_json().is_none(), "nothing changed");
        m.call("media.play_pause", r#"{"id":1}"#).unwrap();
        m.call("media.seek", r#"{"id":1,"track":1,"position_ms":5000}"#).unwrap();
        let v: serde_json::Value = serde_json::from_str(&m.poll_json().unwrap()).unwrap();
        assert_eq!((v[0]["status"].as_str(), v[0]["position_ms"].as_u64()), (Some("paused"), Some(5000)));
    }

    #[test]
    fn bad_calls_are_refused() {
        let m = Media::fake(&Icons::default());
        for (name, args) in [
            ("media.play_pause", r#"{"id":9}"#),
            ("media.play_pause", r#"{}"#),
            ("media.play_pause", r#"{"id":3}"#),
            ("media.seek", r#"{"id":1,"track":7,"position_ms":5000}"#),
            ("media.seek", r#"{"id":2,"track":1,"position_ms":5000}"#),
            ("media.open", r#"{"id":1}"#),
        ] {
            assert!(m.call(name, args).is_err(), "{name} {args}");
        }
    }
}
