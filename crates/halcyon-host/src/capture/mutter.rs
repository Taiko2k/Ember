//! `--direct`: Mutter headless virtual monitor via `org.gnome.Mutter.ScreenCast` (API version 4),
//! copied from spikes/pw-dmabuf (extension fallback removed; that path lives in bridge.rs).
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

/// A Mutter ScreenCast session with one RecordVirtual stream, owned by this process
/// (`--direct`). Stopping it (or this process dying) removes the virtual monitor.
pub struct DirectMonitor {
    conn: Connection,
    session: OwnedObjectPath,
    pub node_id: u32,
}

impl DirectMonitor {
    pub fn create(conn: &Connection, cursor: CursorMode) -> Result<Self> {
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
        let node_id = match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(r) => r?,
            Err(_) => {
                let _ = sess.call_method("Stop", &());
                return Err(anyhow!("timed out waiting for PipeWireStreamAdded"));
            }
        };
        log::info!("PipeWireStreamAdded node_id = {node_id}");
        Ok(Self { conn: conn.clone(), session: session.clone(), node_id })
    }

    /// Stop the session: Mutter removes the virtual monitor.
    pub fn stop(&self) -> Result<()> {
        let sess = Proxy::new(&self.conn, SC_BUS, self.session.as_str(), SESSION_IFACE)?;
        sess.call_method("Stop", &()).context("Session.Stop")?;
        log::info!("Session.Stop done ({})", self.session.as_str());
        Ok(())
    }
}

/// Connector names of all logical monitors Mutter currently knows about
/// (`DisplayConfig.GetCurrentState`). Virtual monitors show up as `Meta-N`.
pub fn current_connectors(conn: &Connection) -> Result<Vec<String>> {
    let dc = Proxy::new(
        conn,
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
