//! Running VR games for the dashboard's games sub-dock (TODO "Running VR games in a sub-dock").
//!
//! A poller receives SteamVR scene updates or lists Monado's clients through its own libmonado
//! connection ([`MonadoClients`]), keeps the active non-overlay sessions (not Halcyon, not
//! libmonado connections), finds the process that owns each one ([`matching`]), and the Steam
//! game behind it ([`steam`]: name, icon). The result goes to modules as the `Games` bus signal:
//!
//! ```json
//! [{"id": 7, "name": "Example Game", "state": "focused", "app_id": 424242,
//!   "icon": "steam:424242", "icon_ok": true, "quit": true}]
//! ```
//!
//! `quit` is true only for a reliable match (the owning process is known and is a Steam game).
//! The `games.quit {"id": 7}` host call then sends SIGTERM to that process (never Steam itself),
//! after checking that it is still the same process. SteamVR uses the scene pid as session id.

mod source;
pub use source::{SessionSource, SourceSession};
pub mod matching;
pub mod procs;
pub mod steam;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::input::monado::{MND_CLIENT_OVERLAY, MND_CLIENT_SESSION_ACTIVE, MND_CLIENT_SESSION_FOCUSED, MND_CLIENT_SESSION_VISIBLE, MonadoClient, MonadoClients};
use matching::{Match, Proc, Session};

/// Client names that are never games: Halcyon itself and libmonado connections (ours and others').
const NOT_GAMES: [&str; 2] = ["halcyon-host", "libmonado"];
const POLL: Duration = Duration::from_secs(1);
/// Re-scan /proc this often while some session has no reliable owner.
const RESCAN: Duration = Duration::from_secs(5);
/// Reconnect delay after a failed libmonado connection (doubles up to a minute: libmonado
/// prints its own error on every failed attempt).
const RECONNECT: Duration = Duration::from_secs(5);
const RECONNECT_MAX: Duration = Duration::from_secs(60);

/// One running game, as the dashboard module gets it.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct GameSession {
    /// The Monado client id or SteamVR scene pid.
    pub id: u32,
    /// The Steam game's name, else the OpenXR application name.
    pub name: String,
    /// "focused", "visible" or "active".
    pub state: &'static str,
    pub app_id: Option<u32>,
    /// `steam:<app id>` for the host's icon resolver, or empty.
    pub icon: String,
    pub icon_ok: bool,
    /// Quit is offered (reliable match).
    pub quit: bool,
}

/// The process a reliable match points at, as recorded when it was matched.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Owner {
    pid: i32,
    start_time: u64,
}

#[derive(Default)]
struct Snapshot {
    generation: u64,
    sessions: Vec<GameSession>,
    owners: HashMap<u32, Owner>,
}

/// The game sessions of Monado's clients: active, not overlays, not Halcyon or libmonado.
pub fn game_sessions(clients: &[MonadoClient]) -> Vec<Session> {
    clients
        .iter()
        .filter(|c| c.flags & MND_CLIENT_OVERLAY == 0 && c.flags & MND_CLIENT_SESSION_ACTIVE != 0 && !NOT_GAMES.contains(&c.name.as_str()))
        .map(|c| Session { id: c.id, name: c.name.clone() })
        .collect()
}

pub fn state_of(flags: u32) -> &'static str {
    if flags & MND_CLIENT_SESSION_FOCUSED != 0 {
        "focused"
    } else if flags & MND_CLIENT_SESSION_VISIBLE != 0 {
        "visible"
    } else {
        "active"
    }
}

trait SessionState {
    fn state_for(&self, id: u32) -> Option<&'static str>;
}
impl SessionState for SourceSession {
    fn state_for(&self, id: u32) -> Option<&'static str> { (id == self.id).then_some(self.state) }
}
impl SessionState for MonadoClient {
    fn state_for(&self, id: u32) -> Option<&'static str> { (id == self.id).then(|| state_of(self.flags)) }
}

/// The module's list from sessions and their matches.
fn describe(clients: &[impl SessionState], sessions: &[Session], matches: &[Match], lib: &mut steam::Library) -> Vec<GameSession> {
    sessions
        .iter()
        .zip(matches)
        .map(|(s, m)| {
            let state = clients.iter().find_map(|c| c.state_for(s.id)).unwrap_or("active");
            let steam_name = m.app_id.and_then(|id| lib.name(id));
            let icon_ok = m.app_id.is_some_and(|id| lib.icon(id).is_some());
            GameSession {
                id: s.id,
                name: steam_name.unwrap_or_else(|| s.name.clone()),
                state,
                app_id: m.app_id,
                icon: m.app_id.map(|id| format!("steam:{id}")).unwrap_or_default(),
                icon_ok,
                quit: m.reliable && m.pid.is_some() && m.app_id.is_some(),
            }
        })
        .collect()
}

/// Processes for the matcher: names, app ids (own or a parent's), Steam names, and the runtime
/// check (only for processes that could matter: Steam processes and name candidates).
fn procs_for(sessions: &[Session], overlays: &[String], runtime_libs: &[String], lib: &mut steam::Library) -> (Vec<Proc>, HashMap<i32, u64>) {
    let raw = procs::scan();
    let mut out = Vec::new();
    let mut starts = HashMap::new();
    for p in raw.values() {
        let names = procs::names(p);
        let app_id = procs::resolve_app_id(p.pid, &raw);
        let steam_name = app_id.and_then(|id| lib.name(id));
        let wanted = app_id.is_some()
            || sessions.iter().map(|s| &s.name).chain(overlays).any(|n| names.iter().any(|pn| matching::names_match(pn, n)));
        if !wanted {
            continue;
        }
        let xr = procs::proc_maps_has(p.pid, runtime_libs);
        starts.insert(p.pid, p.start_time);
        out.push(Proc { pid: p.pid, names, app_id, steam_name, xr });
    }
    (out, starts)
}

/// Handle owned by the main loop: the poller thread and its latest result.
pub struct Games {
    shared: Arc<Mutex<Snapshot>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    sent: u64,
    last_json: String,
    known: Vec<u32>,
    began: bool,
}

impl Games {
    pub fn start() -> Self {
        Self::start_with(Box::new(source::MonadoSource::new()))
    }

    pub fn start_with(source: Box<dyn SessionSource>) -> Self {
        let shared = Arc::new(Mutex::new(Snapshot::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (sh, st) = (shared.clone(), stop.clone());
        let thread = std::thread::Builder::new().name("games".into()).spawn(move || poll_loop(&sh, &st, source)).ok();
        if thread.is_none() {
            log::error!("[games] could not start the poller thread");
        }
        Games { shared, stop, thread, sent: 0, last_json: "[]".into(), known: Vec::new(), began: false }
    }

    /// The `Games` signal body when it changed since the last call.
    pub fn poll_json(&mut self) -> Option<String> {
        let s = self.shared.lock().ok()?;
        if s.generation == self.sent {
            return None;
        }
        self.sent = s.generation;
        let ids: Vec<u32> = s.sessions.iter().map(|g| g.id).collect();
        self.began |= ids.iter().any(|id| !self.known.contains(id));
        self.known = ids;
        self.last_json = serde_json::to_string(&s.sessions).unwrap_or_else(|_| "[]".into());
        Some(self.last_json.clone())
    }

    /// Whether a game has begun since the last call, as far as [`Games::poll_json`] has heard.
    pub fn has_begun(&mut self) -> bool {
        std::mem::take(&mut self.began)
    }

    /// The last body sent (for a reloaded module).
    pub fn last_json(&self) -> &str {
        &self.last_json
    }

    /// The `games.quit` host call: `{"id": <client id>}`.
    pub fn quit(&self, args_json: &str) -> Result<String, String> {
        self.quit_checked(args_json, None)
    }

    pub fn quit_checked(&self, args_json: &str, scene: Option<u32>) -> Result<String, String> {
        let v: serde_json::Value = serde_json::from_str(args_json).map_err(|e| e.to_string())?;
        let id = v["id"].as_u64().and_then(|i| u32::try_from(i).ok()).ok_or("missing id")?;
        let (owner, name) = {
            let s = self.shared.lock().map_err(|_| "games state poisoned")?;
            let game = s.sessions.iter().find(|g| g.id == id).ok_or("no such game session")?;
            if !game.quit {
                return Err(format!("{} can't be identified reliably", game.name));
            }
            (*s.owners.get(&id).ok_or("no owner process")?, game.name.clone())
        };
        if let Some(pid) = scene {
            if pid != id || pid != owner.pid as u32 { return Err("the SteamVR scene changed".into()); }
            verify_process(owner)?;
        } else {
            verify(owner, &procs::runtime_lib_names())?;
        }
        terminate(owner.pid)?;
        log::info!("[games] sent SIGTERM to the process of '{name}' (client {id})");
        Ok(String::new())
    }
}

impl Drop for Games {
    fn drop(&mut self) {
        // Not joined: a libmonado call blocked on a hung Monado must not hold up Halcyon's exit.
        // The thread sees the flag within 100 ms and destroys its connection.
        self.stop.store(true, Ordering::SeqCst);
        self.thread.take();
    }
}

/// Both backends recheck process identity and exclude the host and runtime.
fn verify_process(o: Owner) -> Result<(), String> {
    if o.pid <= 1 || o.pid == std::process::id() as i32 {
        return Err("refusing to signal this process".into());
    }
    let dir = std::path::PathBuf::from(format!("/proc/{}", o.pid));
    let p = procs::read_proc(&dir, unsafe { libc::getuid() }).ok_or("the game's process is gone")?;
    if p.start_time != o.start_time {
        return Err("the game's process changed".into());
    }
    if source::protected(&p) {
        return Err("refusing to signal Steam or a runtime process".into());
    }
    Ok(())
}

fn verify(o: Owner, runtime_libs: &[String]) -> Result<(), String> {
    verify_process(o)?;
    if !procs::proc_maps_has(o.pid, runtime_libs) {
        return Err("the process is no longer an OpenXR client".into());
    }
    Ok(())
}

#[cfg(not(test))]
fn terminate(pid: i32) -> Result<(), String> {
    if unsafe { libc::kill(pid, libc::SIGTERM) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error().to_string()) }
}

/// Tests never signal processes.
#[cfg(test)]
fn terminate(_pid: i32) -> Result<(), String> {
    Err("quitting games is disabled in tests".into())
}

fn poll_loop(shared: &Mutex<Snapshot>, stop: &AtomicBool, mut source: Box<dyn SessionSource>) {
    let mut lib = steam::Library::from_env();
    let mut runtime_libs = None;
    // What the last /proc scan was for, and when.
    let mut scanned: Option<(Vec<Session>, Instant)> = None;
    let mut matches: Vec<Match> = Vec::new();
    let mut starts: HashMap<i32, u64> = HashMap::new();
    let mut last: Vec<GameSession> = Vec::new();
    while !stop.load(Ordering::SeqCst) {
        let now = Instant::now();
        let rows = source.poll().unwrap_or_else(|e| {
            log::warn!("[games] {e:#}");
            Vec::new()
        });
        let sessions: Vec<_> = rows.iter().map(|s| Session { id: s.id, name: s.name.clone() }).collect();
        let overlays = source.overlays();
        let owner_gone = matches.iter().filter_map(|m| m.pid).any(|pid| procs::start_time(pid) != starts.get(&pid).copied());
        let unsure = matches.iter().any(|m| !m.reliable);
        let rescan = match &scanned {
            None => true,
            Some((s, at)) => *s != sessions || owner_gone || (unsure && now.duration_since(*at) >= RESCAN),
        };
        if sessions.is_empty() {
            matches.clear();
            starts.clear();
            scanned = Some((sessions.clone(), now));
        } else if rescan {
            lib.forget_misses();
            if rows.iter().all(|s| s.pid.is_some()) {
                (matches, starts) = source::known_owners(&rows, &procs::scan());
            } else {
                let libs = runtime_libs.get_or_insert_with(procs::runtime_lib_names);
                let (ps, st) = procs_for(&sessions, overlays, libs, &mut lib);
                matches = matching::match_sessions(&sessions, overlays, &ps);
                starts = st;
            }
            scanned = Some((sessions.clone(), now));
            for (s, m) in sessions.iter().zip(&matches) {
                log::info!("[games] session {} '{}': app {:?}, {}", s.id, s.name, m.app_id, if m.reliable { "owner found" } else { "no reliable owner" });
            }
        }
        let list = describe(&rows, &sessions, &matches, &mut lib);
        if list != last {
            let owners = sessions
                .iter()
                .zip(&matches)
                .filter(|(_, m)| m.reliable)
                .filter_map(|(s, m)| {
                    let pid = m.pid?;
                    Some((s.id, Owner { pid, start_time: *starts.get(&pid)? }))
                })
                .collect();
            if let Ok(mut sh) = shared.lock() {
                sh.generation += 1;
                sh.sessions = list.clone();
                sh.owners = owners;
            }
            last = list;
        }
        let until = Instant::now() + POLL;
        while Instant::now() < until && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(id: u32, name: &str, flags: u32) -> MonadoClient {
        MonadoClient { id, name: name.into(), flags }
    }

    #[test]
    fn only_active_non_overlay_sessions_are_games() {
        let clients = [
            c(1, "halcyon-host", MND_CLIENT_OVERLAY | MND_CLIENT_SESSION_ACTIVE | MND_CLIENT_SESSION_VISIBLE),
            c(2, "libmonado", 0),
            c(3, "Example Game", MND_CLIENT_SESSION_ACTIVE | MND_CLIENT_SESSION_VISIBLE | MND_CLIENT_SESSION_FOCUSED | 1),
            c(4, "Some Overlay", MND_CLIENT_OVERLAY | MND_CLIENT_SESSION_ACTIVE),
            c(5, "Starting Up", 0),
            c(6, "Background", MND_CLIENT_SESSION_ACTIVE),
        ];
        let s = game_sessions(&clients);
        assert_eq!(s, vec![Session { id: 3, name: "Example Game".into() }, Session { id: 6, name: "Background".into() }]);
        assert_eq!(state_of(clients[2].flags), "focused");
        assert_eq!(state_of(MND_CLIENT_SESSION_ACTIVE | MND_CLIENT_SESSION_VISIBLE), "visible");
        assert_eq!(state_of(MND_CLIENT_SESSION_ACTIVE), "active");
    }

    #[test]
    fn describe_names_icons_and_quit() {
        let clients = [c(3, "ExampleGame", MND_CLIENT_SESSION_ACTIVE), c(6, "Tool", MND_CLIENT_SESSION_ACTIVE)];
        let sessions = game_sessions(&clients);
        let matches = [Match { pid: Some(10), app_id: Some(424242), reliable: true }, Match { pid: Some(11), app_id: None, reliable: false }];
        // No Steam here: names fall back to the application name, no icons.
        let mut lib = steam::Library::new(vec![]);
        let d = describe(&clients, &sessions, &matches, &mut lib);
        assert_eq!(d[0], GameSession { id: 3, name: "ExampleGame".into(), state: "active", app_id: Some(424242), icon: "steam:424242".into(), icon_ok: false, quit: true });
        assert_eq!(d[1].icon, "");
        assert!(!d[1].quit);
        let json = serde_json::to_value(&d).unwrap();
        assert_eq!(json[0]["quit"], true);
        assert!(json[0].get("pid").is_none(), "modules never see process ids");
    }

    #[test]
    fn quit_refuses_unknown_and_unreliable_sessions() {
        let g = Games { shared: Arc::new(Mutex::new(Snapshot::default())), stop: Arc::new(AtomicBool::new(true)), thread: None, sent: 0, last_json: String::new(), known: Vec::new(), began: false };
        assert!(g.quit("{}").is_err());
        assert!(g.quit(r#"{"id": 3}"#).unwrap_err().contains("no such"));
        {
            let mut s = g.shared.lock().unwrap();
            s.sessions = vec![GameSession { id: 3, name: "X".into(), state: "active", app_id: None, icon: String::new(), icon_ok: false, quit: false }];
        }
        assert!(g.quit(r#"{"id": 3}"#).unwrap_err().contains("reliably"));
        // A reliable entry pointing at this test process: refused before any signal.
        {
            let mut s = g.shared.lock().unwrap();
            s.sessions[0].quit = true;
            s.owners.insert(3, Owner { pid: std::process::id() as i32, start_time: 0 });
        }
        assert!(g.quit(r#"{"id": 3}"#).unwrap_err().contains("refusing"));
        assert_eq!(terminate(i32::MAX), Err("quitting games is disabled in tests".into()));
    }

    #[test]
    fn a_game_begins_once() {
        let mut g = Games { shared: Arc::default(), stop: Arc::new(AtomicBool::new(true)), thread: None, sent: 0, last_json: String::new(), known: Vec::new(), began: false };
        let mut now = |ids: &[u32], state: &'static str| {
            {
                let mut s = g.shared.lock().unwrap();
                s.generation += 1;
                s.sessions = ids.iter().map(|id| GameSession { id: *id, name: "Example".into(), state, app_id: None, icon: String::new(), icon_ok: false, quit: false }).collect();
            }
            g.poll_json();
            g.has_begun()
        };
        assert!(now(&[7], "active"));
        assert!(!now(&[7], "focused"), "it is the same one");
        assert!(now(&[7, 9], "focused"));
        assert!(!now(&[9], "focused") && !now(&[], "focused"));
        assert!(now(&[7], "focused"), "started again");
    }

    #[test]
    fn verify_rejects_a_changed_process() {
        // The test runner's parent (cargo) with a wrong start time: refused, nothing signalled.
        let ppid = unsafe { libc::getppid() };
        assert!(verify(Owner { pid: ppid, start_time: u64::MAX }, &["libopenxr_monado.so".into()]).is_err());
        assert!(verify(Owner { pid: 1, start_time: 0 }, &[]).is_err());
    }
}
