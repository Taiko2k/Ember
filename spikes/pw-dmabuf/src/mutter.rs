//! Mutter headless virtual monitor via `org.gnome.Mutter.ScreenCast` (API version 4).
//!
//! Flow: `ScreenCast.CreateSession({})` -> `Session.RecordVirtual({cursor-mode})`
//! -> subscribe `Stream.PipeWireStreamAdded` -> `Session.Start()` -> node id.
//!
//! The *size* of a virtual monitor is not a D-Bus argument: Mutter creates the
//! monitor with whatever size the PipeWire consumer fixates during format
//! negotiation (and resizes it when the consumer renegotiates).
//!
//! Mutter ties the session to the D-Bus sender: if this process dies, the
//! connection drops and Mutter tears the session (and the monitor) down.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const SC_BUS: &str = "org.gnome.Mutter.ScreenCast";
const SC_PATH: &str = "/org/gnome/Mutter/ScreenCast";
const SC_IFACE: &str = "org.gnome.Mutter.ScreenCast";
const SESSION_IFACE: &str = "org.gnome.Mutter.ScreenCast.Session";
const STREAM_IFACE: &str = "org.gnome.Mutter.ScreenCast.Stream";

/// `cursor-mode` values of RecordVirtual / RecordMonitor.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
#[repr(u32)]
pub enum CursorMode {
    Hidden = 0,
    Embedded = 1,
    Metadata = 2,
}

/// Where the node came from (affects cleanup).
pub enum Source {
    /// We own a Mutter ScreenCast session; stopping it removes the monitor.
    Direct { session: OwnedObjectPath },
    /// The GNOME extension owns the session; `CloseDashboard` removes it.
    Extension,
}

pub struct VirtualMonitor {
    conn: Connection,
    pub node_id: u32,
    pub source: Source,
    /// `Stream.Parameters` (position / size in logical px), if available.
    pub parameters: HashMap<String, OwnedValue>,
}

impl VirtualMonitor {
    /// Try Mutter directly; on refusal, fall back to the extension bridge.
    pub fn create(width: i32, height: i32, scale: f64, cursor: CursorMode) -> Result<Self> {
        let conn = Connection::session().context("connecting to session bus")?;
        match Self::create_direct(&conn, cursor) {
            Ok(vm) => Ok(vm),
            Err(e) => {
                log::error!("Mutter ScreenCast refused direct access: {e:#}");
                Self::create_via_extension(conn, width, height, scale)
                    .context("fallback org.underworld.Bridge1.OpenDashboard also failed")
            }
        }
    }

    fn create_direct(conn: &Connection, cursor: CursorMode) -> Result<Self> {
        let sc = Proxy::new(conn, SC_BUS, SC_PATH, SC_IFACE)?;
        let version: i32 = sc.get_property("Version").unwrap_or(-1);
        log::info!("org.gnome.Mutter.ScreenCast Version = {version}");

        let props: HashMap<&str, Value> = HashMap::new();
        let session: OwnedObjectPath = sc.call("CreateSession", &(props,))?;
        log::info!("CreateSession -> {}", session.as_str());
        let sess = Proxy::new(conn, SC_BUS, session.as_str(), SESSION_IFACE)?;

        let mut rv: HashMap<&str, Value> = HashMap::new();
        rv.insert("cursor-mode", Value::U32(cursor as u32));
        let stream: OwnedObjectPath = match sess.call("RecordVirtual", &(rv,)) {
            Ok(s) => s,
            Err(e) => {
                let _ = sess.call_method("Stop", &());
                return Err(e).context("Session.RecordVirtual");
            }
        };
        log::info!("RecordVirtual -> {}", stream.as_str());

        // Subscribe *before* Start, the signal is emitted once.
        let stream_proxy = Proxy::new(conn, SC_BUS, stream.as_str(), STREAM_IFACE)?;
        let mut added = stream_proxy.receive_signal("PipeWireStreamAdded")?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            if let Some(msg) = added.next() {
                let _ = tx.send(msg.body().deserialize::<u32>());
            }
        });

        if let Err(e) = sess.call_method("Start", &()) {
            let _ = sess.call_method("Stop", &());
            return Err(e).context("Session.Start");
        }
        let node_id = rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| anyhow!("timed out waiting for PipeWireStreamAdded"))??;
        log::info!("PipeWireStreamAdded node_id = {node_id}");

        let parameters: HashMap<String, OwnedValue> =
            stream_proxy.get_property("Parameters").unwrap_or_default();
        log::info!("Stream.Parameters = {parameters:?}");

        Ok(Self { conn: conn.clone(), node_id, source: Source::Direct { session: session.clone() }, parameters })
    }

    fn create_via_extension(conn: Connection, w: i32, h: i32, scale: f64) -> Result<Self> {
        let bridge = Proxy::new(&conn, "org.underworld.Bridge", "/org/underworld/Bridge", "org.underworld.Bridge1")?;
        let node_id: u32 = bridge.call("OpenDashboard", &(w, h, scale))?;
        log::info!("OpenDashboard -> node_id {node_id}");
        Ok(Self { conn, node_id, source: Source::Extension, parameters: HashMap::new() })
    }

    /// Logical position of the virtual monitor, from `Stream.Parameters`.
    pub fn position(&self) -> Option<(i32, i32)> {
        let v = self.parameters.get("position")?;
        <(i32, i32)>::try_from(v.try_clone().ok()?).ok()
    }

    /// Stop the session: Mutter removes the virtual monitor.
    pub fn stop(&self) -> Result<()> {
        match &self.source {
            Source::Direct { session } => {
                let sess = Proxy::new(&self.conn, SC_BUS, session.as_str(), SESSION_IFACE)?;
                sess.call_method("Stop", &()).context("Session.Stop")?;
                log::info!("Session.Stop done ({})", session.as_str());
            }
            Source::Extension => {
                let bridge = Proxy::new(
                    &self.conn,
                    "org.underworld.Bridge",
                    "/org/underworld/Bridge",
                    "org.underworld.Bridge1",
                )?;
                bridge.call_method("CloseDashboard", &())?;
            }
        }
        Ok(())
    }
}

/// Connector names of all logical monitors Mutter currently knows about
/// (`DisplayConfig.GetCurrentState`). Virtual monitors show up as `Meta-N`.
pub fn current_connectors() -> Result<Vec<String>> {
    let conn = Connection::session()?;
    let dc = Proxy::new(
        &conn,
        "org.gnome.Mutter.DisplayConfig",
        "/org/gnome/Mutter/DisplayConfig",
        "org.gnome.Mutter.DisplayConfig",
    )?;
    let msg = dc.call_method("GetCurrentState", &())?;
    // (u serial, a((ssss)a(siiddada{sv})a{sv}) monitors, a(iiduba(ssss)a{sv}) logical, a{sv})
    type MonitorSpec = (String, String, String, String);
    type Mode = (String, i32, i32, f64, f64, Vec<f64>, HashMap<String, OwnedValue>);
    type Monitor = (MonitorSpec, Vec<Mode>, HashMap<String, OwnedValue>);
    type Logical = (i32, i32, f64, u32, bool, Vec<MonitorSpec>, HashMap<String, OwnedValue>);
    let (_serial, monitors, logical, _props): (
        u32,
        Vec<Monitor>,
        Vec<Logical>,
        HashMap<String, OwnedValue>,
    ) = msg.body().deserialize()?;
    // Log virtual monitors in detail: current mode and logical placement/scale.
    for (spec, modes, _) in monitors.iter().filter(|m| m.0.0.starts_with("Meta-")) {
        let current = modes.iter().find(|m| {
            m.6.get("is-current").and_then(|v| bool::try_from(v).ok()).unwrap_or(false)
        });
        let lm = logical.iter().find(|l| l.5.iter().any(|s| s.0 == spec.0));
        log::info!(
            "  virtual {}: mode={:?} logical={:?}",
            spec.0,
            current.map(|m| (&m.0, m.1, m.2, m.3)),
            lm.map(|l| (l.0, l.1, l.2))
        );
    }
    Ok(monitors.into_iter().map(|m| m.0.0).collect())
}
