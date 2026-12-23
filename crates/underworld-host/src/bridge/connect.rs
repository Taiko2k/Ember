//! Connecting to the desktop bridge (the GNOME extension, or underworld-kde-bridge on Plasma) without
//! blocking the frame loop: a worker thread checks that `org.underworld.Bridge` is on the bus (Plasma's
//! is started on request), calls `Hello` (which can wait up to 120 s for the user's consent), refreshes the items and opens the dashboard, retrying while that fails. The
//! frame loop polls [`Connector::poll`] each frame and shows [`notice`] meanwhile.
//!
//! [`Retry`] and [`notice`]/[`classify`] are plain state and text, tested without D-Bus.

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use super::Bridge;
use crate::gfx::icons::Icons;
use crate::panels::notice::Notice;

/// Pause between attempts.
pub const RETRY: Duration = Duration::from_secs(3);
/// A pending `Hello` is only announced after this long (a saved token answers at once).
pub const PENDING_SHOW_DELAY: Duration = Duration::from_millis(1000);
/// Key of the connection notice in [`crate::panels::notice::Notices`].
pub const NOTICE_KEY: &str = "gnome-extension";

/// The desktop Underworld runs on, for what differs between them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Desktop {
    Gnome,
    Kde,
}

impl Desktop {
    pub fn current() -> Self {
        let names = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        if names.split(':').any(|n| n.eq_ignore_ascii_case("kde")) { Self::Kde } else { Self::Gnome }
    }

    pub fn bridge(self) -> &'static str {
        match self {
            Self::Gnome => "GNOME extension",
            Self::Kde => "KDE bridge",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// Nothing tried yet.
    Starting,
    /// `org.underworld.Bridge` has no owner on the session bus.
    Absent,
    /// `Hello` is waiting (the consent dialog may be open).
    Pending,
    /// The user refused. Final: the extension remembers it for this bus connection.
    Denied,
    /// Another dialog is open or the screen is locked.
    Busy,
    /// Anything else, with the error's first line.
    Failed(String),
    Connected,
}

/// How one attempt ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Connected,
    Absent,
    Denied,
    Busy,
    Failed(String),
}

/// Sorts an error (text of the D-Bus error at the bottom of the chain) into an outcome.
pub fn classify(error: &str) -> Outcome {
    if error.contains("Error.AccessDenied") {
        Outcome::Denied
    } else if error.contains("Error.Busy") {
        Outcome::Busy
    } else if error.contains("ServiceUnknown") || error.contains("NameHasNoOwner") {
        Outcome::Absent
    } else {
        Outcome::Failed(error.lines().next().unwrap_or("").trim().to_string())
    }
}

/// What the headset shows for a status; `None` while connecting quietly or once connected.
/// `pending_for`: how long `Hello` has been waiting.
pub fn notice(status: &Status, pending_for: Duration, desktop: Desktop) -> Option<Notice> {
    Some(match status {
        Status::Starting | Status::Connected => return None,
        Status::Absent if desktop == Desktop::Kde => Notice::new(
            "KDE bridge not found",
            "Underworld needs its bridge to KDE Plasma. Install it with tools/install-kde.sh, then start Underworld again.",
        ),
        Status::Absent => Notice::new(
            "GNOME extension not found",
            "Underworld needs its GNOME Shell extension. Install it with tools/install-extension.sh, then log out and back in. \
             If it is installed, run: gnome-extensions enable underworld@underworld.local",
        ),
        Status::Pending if pending_for < PENDING_SHOW_DELAY => return None,
        Status::Pending if desktop == Desktop::Kde => {
            Notice::new("Approve Underworld on your desktop", "A notification is asking whether Underworld may control your windows.")
        }
        Status::Pending => Notice::new("Approve Underworld on your desktop", "A GNOME dialog is asking whether Underworld may control your windows."),
        Status::Denied => Notice::new("Underworld was not allowed", "Access was declined on the desktop. Restart Underworld and choose Allow."),
        Status::Busy => Notice::new("Another dialog is open or the screen is locked", "Close the dialog or unlock the screen. Underworld tries again every few seconds."),
        Status::Failed(first_line) => {
            let line: String = first_line.chars().take(140).collect();
            Notice::new(format!("Cannot reach the {}", desktop.bridge()), format!("Underworld tries again every few seconds. {line}"))
        }
    })
}

/// The retry schedule: when the next attempt is due and what the last one said.
#[derive(Debug)]
pub struct Retry {
    pub status: Status,
    next: Instant,
}

impl Retry {
    pub fn new(now: Instant) -> Self {
        Self { status: Status::Starting, next: now }
    }

    /// No more attempts (connected, or refused for good).
    pub fn finished(&self) -> bool {
        matches!(self.status, Status::Connected | Status::Denied)
    }

    pub fn due(&self, now: Instant) -> bool {
        !self.finished() && now >= self.next
    }

    /// `Hello` is about to be called.
    pub fn pending(&mut self) {
        self.status = Status::Pending;
    }

    /// Records the end of an attempt; the next one is due [`RETRY`] later.
    pub fn done(&mut self, outcome: Outcome, now: Instant) {
        self.status = match outcome {
            Outcome::Connected => Status::Connected,
            Outcome::Absent => Status::Absent,
            Outcome::Denied => Status::Denied,
            Outcome::Busy => Status::Busy,
            Outcome::Failed(e) => Status::Failed(e),
        };
        self.next = now + RETRY;
    }

    pub fn wait(&self, now: Instant) -> Duration {
        self.next.saturating_duration_since(now)
    }
}

enum Msg {
    Status(Status),
    Ready(Bridge, u32),
}

/// What the frame loop learns from one poll.
pub struct Polled {
    /// The notice to show (`None`: show nothing).
    pub notice: Option<Notice>,
    /// Set once: the approved bridge and the dashboard's PipeWire node.
    pub ready: Option<(Bridge, u32)>,
}

pub struct Connector {
    rx: Receiver<Msg>,
    status: Status,
    pending_since: Instant,
}

impl Connector {
    /// Starts the worker; it opens a `size` px dashboard at `scale` once approved.
    pub fn spawn(conn: &zbus::blocking::Connection, icons: Icons, size: (u32, u32), scale: f64) -> Self {
        let (tx, rx) = mpsc::channel();
        let conn = conn.clone();
        let spawned = std::thread::Builder::new().name("bridge-connect".into()).spawn(move || worker(conn, icons, size, scale, tx));
        if let Err(e) = spawned {
            log::error!("[dbus] cannot start the connection worker: {e}");
        }
        Self { rx, status: Status::Starting, pending_since: Instant::now() }
    }

    pub fn poll(&mut self, now: Instant) -> Polled {
        let mut ready = None;
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Status(s) => {
                    if s == Status::Pending && self.status != Status::Pending {
                        self.pending_since = now;
                    }
                    self.status = s;
                }
                Msg::Ready(b, node) => {
                    self.status = Status::Connected;
                    ready = Some((b, node));
                }
            }
        }
        Polled { notice: notice(&self.status, now.saturating_duration_since(self.pending_since), Desktop::current()), ready }
    }
}

fn name_has_owner(conn: &zbus::blocking::Connection) -> Result<bool, String> {
    let bus = zbus::blocking::fdo::DBusProxy::new(conn).map_err(|e| e.to_string())?;
    let name = zbus::names::BusName::try_from(super::BUS).map_err(|e| e.to_string())?;
    bus.name_has_owner(name).map_err(|e| e.to_string())
}

/// Plasma's bridge is a program that D-Bus starts when asked. Without this, a call would start it
/// too, but `Hello` should only count as pending once there is someone to answer it.
fn start(conn: &zbus::blocking::Connection) -> Result<(), Outcome> {
    let failed = |e: String| classify(&e);
    let bus = zbus::blocking::fdo::DBusProxy::new(conn).map_err(|e| failed(e.to_string()))?;
    let name = zbus::names::WellKnownName::try_from(super::BUS).map_err(|e| failed(e.to_string()))?;
    bus.start_service_by_name(name, 0).map(drop).map_err(|e| failed(e.to_string()))
}

/// One attempt: the name is on the bus, `Hello`, items, dashboard.
fn attempt(conn: &zbus::blocking::Connection, icons: &Icons, size: (u32, u32), scale: f64, retry: &mut Retry, tx: &Sender<Msg>) -> Result<(Bridge, u32), Outcome> {
    match name_has_owner(conn) {
        Ok(true) => {}
        Ok(false) if Desktop::current() == Desktop::Kde => start(conn)?,
        Ok(false) => return Err(Outcome::Absent),
        Err(e) => return Err(Outcome::Failed(e)),
    }
    let failed = |e: anyhow::Error| match e.root_cause().downcast_ref::<zbus::Error>() {
        Some(z) => classify(&z.to_string()),
        None => Outcome::Failed(format!("{e:#}").lines().next().unwrap_or("").to_string()),
    };
    let b = Bridge::new(conn, icons.clone());
    retry.pending();
    let _ = tx.send(Msg::Status(Status::Pending));
    b.hello().map_err(failed)?;
    b.spawn_signal_logger();
    if let Err(e) = b.refresh_items() {
        log::error!("[dbus] ListItems failed: {e:#}; the dock stays empty until ItemsChanged");
    }
    let node = b.open_dashboard(size.0 as i32, size.1 as i32, scale).map_err(failed)?;
    Ok((b, node))
}

fn worker(conn: zbus::blocking::Connection, icons: Icons, size: (u32, u32), scale: f64, tx: Sender<Msg>) {
    let mut retry = Retry::new(Instant::now());
    let mut last_logged: Option<Status> = None;
    loop {
        let now = Instant::now();
        if !retry.due(now) {
            std::thread::sleep(retry.wait(now).min(Duration::from_millis(250)));
            continue;
        }
        match attempt(&conn, &icons, size, scale, &mut retry, &tx) {
            Ok((b, node)) => {
                retry.done(Outcome::Connected, Instant::now());
                let _ = tx.send(Msg::Ready(b, node));
                return;
            }
            Err(o) => retry.done(o, Instant::now()),
        }
        if last_logged.as_ref() != Some(&retry.status) {
            log::warn!("[dbus] {} not connected: {:?}", Desktop::current().bridge(), retry.status);
            last_logged = Some(retry.status.clone());
        }
        if tx.send(Msg::Status(retry.status.clone())).is_err() || retry.finished() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_bridge_and_bus_errors() {
        assert_eq!(classify("org.underworld.Bridge1.Error.AccessDenied: the user refused"), Outcome::Denied);
        assert_eq!(classify("org.underworld.Bridge1.Error.Busy: another approval request"), Outcome::Busy);
        assert_eq!(classify("org.freedesktop.DBus.Error.ServiceUnknown: not provided"), Outcome::Absent);
        assert_eq!(classify("org.freedesktop.DBus.Error.NameHasNoOwner: x"), Outcome::Absent);
        assert_eq!(classify("boom\nsecond line"), Outcome::Failed("boom".into()));
    }

    #[test]
    fn texts_per_status() {
        let t = |s: &Status, d| notice(s, Duration::from_millis(d), Desktop::Gnome);
        assert_eq!(t(&Status::Starting, 0), None);
        assert_eq!(t(&Status::Connected, 0), None);
        assert_eq!(t(&Status::Absent, 0).unwrap().title, "GNOME extension not found");
        assert!(t(&Status::Absent, 0).unwrap().body.contains("gnome-extensions enable underworld@underworld.local"));
        assert_eq!(t(&Status::Pending, 100), None);
        assert_eq!(t(&Status::Pending, 1500).unwrap().title, "Approve Underworld on your desktop");
        assert_eq!(t(&Status::Denied, 0).unwrap().title, "Underworld was not allowed");
        assert!(t(&Status::Busy, 0).unwrap().title.contains("screen is locked"));
        let f = t(&Status::Failed("it broke".into()), 0).unwrap();
        assert!(f.body.contains("it broke"));
        let kde = |s: &Status| notice(s, Duration::from_secs(2), Desktop::Kde).unwrap();
        assert!(kde(&Status::Absent).body.contains("tools/install-kde.sh"));
        for s in [Status::Absent, Status::Pending, Status::Denied, Status::Busy, Status::Failed("x".into())] {
            assert!(!format!("{:?}", kde(&s)).contains("GNOME"), "{s:?}");
        }
    }

    #[test]
    fn retries_every_few_seconds_until_connected_or_denied() {
        let t0 = Instant::now();
        let mut r = Retry::new(t0);
        assert!(r.due(t0));
        r.pending();
        assert_eq!(r.status, Status::Pending);
        r.done(Outcome::Absent, t0);
        assert_eq!(r.status, Status::Absent);
        assert!(!r.due(t0 + RETRY - Duration::from_millis(1)));
        assert!(r.due(t0 + RETRY));
        let t1 = t0 + RETRY;
        r.done(Outcome::Busy, t1);
        assert!(r.due(t1 + RETRY));
        r.done(Outcome::Failed("x".into()), t1 + RETRY);
        assert_eq!(r.status, Status::Failed("x".into()));
        r.done(Outcome::Connected, t1 + RETRY);
        assert!(r.finished() && !r.due(t1 + RETRY * 10));
        let mut d = Retry::new(t0);
        d.done(Outcome::Denied, t0);
        assert!(d.finished() && !d.due(t0 + RETRY * 10));
    }
}
