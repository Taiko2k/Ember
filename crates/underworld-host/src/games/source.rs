//! Session discovery runs on the games worker. OpenVR sends owned data from the frame thread.
use super::*;

#[derive(Debug, Clone, PartialEq)]
pub struct SourceSession {
    pub id: u32,
    pub name: String,
    pub state: &'static str,
    pub pid: Option<i32>,
}

pub trait SessionSource: Send {
    fn poll(&mut self) -> anyhow::Result<Vec<SourceSession>>;
    fn overlays(&self) -> &[String] {
        &[]
    }
}

pub struct MonadoSource {
    conn: Option<MonadoClients>,
    next_connect: Instant,
    warned: bool,
    backoff: Duration,
    overlays: Vec<String>,
}

impl MonadoSource {
    pub fn new() -> Self {
        Self {
            conn: None,
            next_connect: Instant::now(),
            warned: false,
            backoff: RECONNECT,
            overlays: vec![],
        }
    }
}
impl SessionSource for MonadoSource {
    fn overlays(&self) -> &[String] {
        &self.overlays
    }
    fn poll(&mut self) -> anyhow::Result<Vec<SourceSession>> {
        let now = Instant::now();
        if self.conn.is_none() && now >= self.next_connect {
            match MonadoClients::connect() {
                Ok(c) => {
                    log::info!("[games] watching Monado's clients");
                    self.conn = Some(c);
                    self.warned = false;
                    self.backoff = RECONNECT;
                }
                Err(e) => {
                    if !self.warned {
                        log::warn!(
                            "[games] libmonado unavailable, no games sub-dock for now: {e:#}"
                        );
                        self.warned = true;
                    }
                    self.next_connect = now + self.backoff;
                    self.backoff = (self.backoff * 2).min(RECONNECT_MAX);
                }
            }
        }
        let clients = match self.conn.as_mut().map(|c| c.list()) {
            Some(Ok(c)) => c,
            Some(Err(e)) => {
                log::warn!("[games] {e:#}; reconnecting");
                self.conn = None;
                self.next_connect = now + RECONNECT;
                Vec::new()
            }
            None => Vec::new(),
        };
        let sessions = game_sessions(&clients);
        self.overlays = clients
            .iter()
            .filter(|c| c.flags & MND_CLIENT_OVERLAY != 0)
            .map(|c| c.name.clone())
            .collect();

        Ok(sessions
            .into_iter()
            .map(|s| SourceSession {
                id: s.id,
                name: s.name,
                state: clients
                    .iter()
                    .find(|c| c.id == s.id)
                    .map_or("active", |c| state_of(c.flags)),
                pid: None,
            })
            .collect())
    }
}

pub(super) fn known_owners(
    rows: &[SourceSession],
    raw: &HashMap<i32, procs::RawProc>,
) -> (Vec<Match>, HashMap<i32, u64>) {
    let mut starts = HashMap::new();
    let matches = rows
        .iter()
        .map(|row| {
            let Some(p) = row.pid.and_then(|id| raw.get(&id)) else {
                return Match::default();
            };
            let app_id = procs::resolve_app_id(p.pid, raw);
            starts.insert(p.pid, p.start_time);
            Match {
                pid: Some(p.pid),
                app_id,
                reliable: app_id.is_some() && !protected(p),
            }
        })
        .collect();
    (matches, starts)
}

pub(super) fn protected(p: &procs::RawProc) -> bool {
    const NEVER_KILL: &[&str] = &[
        "steam",
        "vrserver",
        "vrcompositor",
        "vrmonitor",
        "vrstartup",
        "monado-service",
        "underworld-host",
    ];
    procs::names(p).iter().any(|name| {
        NEVER_KILL
            .iter()
            .any(|n| procs::stem(name).eq_ignore_ascii_case(n))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_signal_runtime_processes() {
        for name in [
            "steam",
            "vrserver",
            "vrcompositor",
            "vrmonitor",
            "vrstartup",
            "monado-service",
            "underworld-host",
        ] {
            assert!(protected(&procs::RawProc {
                comm: name.into(),
                ..Default::default()
            }));
            assert!(protected(&procs::RawProc {
                exe: Some(format!("/bin/{name}")),
                ..Default::default()
            }));
            assert!(protected(&procs::RawProc {
                argv: vec![format!("{name}.exe")],
                ..Default::default()
            }));
        }
    }
    #[test]
    fn explicit_owner_needs_a_steam_id_and_safe_process() {
        let mut procs = HashMap::from([(
            42,
            procs::RawProc {
                pid: 42,
                comm: "game".into(),
                start_time: 91,
                ..Default::default()
            },
        )]);
        let rows = [SourceSession {
            id: 42,
            pid: Some(42),
            name: "Game".into(),
            state: "visible",
        }];
        assert!(!known_owners(&rows, &procs).0[0].reliable);
        procs.get_mut(&42).unwrap().env_app_id = Some(100);
        let (matches, starts) = known_owners(&rows, &procs);
        assert!(matches[0].reliable);
        assert_eq!(matches[0].app_id, Some(100));
        assert_eq!(starts[&42], 91);
        procs.get_mut(&42).unwrap().comm = "vrserver".into();
        assert!(!known_owners(&rows, &procs).0[0].reliable);
    }
}
