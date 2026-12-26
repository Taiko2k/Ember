//! Dev control: `org.halcyon.Dev` on the session bus (PLAN 6.6), own connection (not the
//! bridge's). Methods:
//! - `CaptureEyes(s dir) -> (as paths)`: left/right PNGs of what we composite (debug composite
//!   of this frame's layers), written into `dir`.
//! - `Screenshot() -> s path`: Halcyon's own view as a 1920x1080 PNG in `$XDG_PICTURES_DIR/Halcyon`
//!   (what holding the system button does; screenshot.rs).
//! - `ReloadModules() -> (s json)`: forced reload of every module, with per-module results.
//! - `ListModules() -> (s json)`: module status (state, generation, counters, last error).
//! - `GetStats() -> (s json)`: the last one-second stats window.
//! - `GetContext() -> (s json)`: what the lasers and the gaze point at, dashboard windows,
//!   modules, env, recent interactions, stats (context.rs; backs the agent's MCP server later).
//! - `SetAim(s target)` / `Click(s button)`: with `--fake-aim`, aim the fake right ray at
//!   `dock:X,Y`, `panel:P,X,Y`, `win:N,X,Y` or `default`, and click (`left` / `right`) with it (self-tests).
//! - `OverGame(b on)`: as if a game were in front; only with `--headless`
//! - `Pads(s name)`: the control legend shows these controllers: `index`, `touch`, `generic`, `simple`,
//!   `steamvr:TYPE` (as in SteamVR's binding files), or the real ones again with an empty name.
//! - `Voice(s action, s arg) -> s`: drive the voice / agent / orb without a headset: `dictate-start`,
//!   `dictate-stop`, `agent-start`, `agent-stop` (as the B gestures, at the current fake aim),
//!   `cancel` (A while recording), `stop` (A on the orb), `say TEXT` (send text to the agent as if
//!   spoken), `phrase TEXT` (what `--fake-voice` "recognises"), `approve ID|any` / `deny ID|any`,
//!   `state` (JSON: voice phase, agent state, bubbles, orb offset, haptic count).
//! - `SnapshotContext(s label) -> (t id)` / `GetSnapshot(t id) -> (s json)` (id 0 = latest):
//!   the context frozen at a moment (the voice gesture snapshots at the B press).
//!
//! The interface runs on zbus's executor thread; requests that need the frame thread are sent
//! there and awaited with a small oneshot future, so the executor is never blocked.

use std::future::Future;
use std::pin::Pin;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use anyhow::Result;
use zbus::fdo;

use crate::context::Recorder;
use crate::stats::Snapshot;

pub const BUS: &str = "org.halcyon.Dev";
pub const PATH: &str = "/org/halcyon/Dev";

/// A one-shot reply slot that can be awaited.
pub struct Reply<T>(Arc<Mutex<(Option<T>, Option<Waker>)>>);

pub struct ReplyTx<T>(Arc<Mutex<(Option<T>, Option<Waker>)>>);

pub fn oneshot<T>() -> (ReplyTx<T>, Reply<T>) {
    let s = Arc::new(Mutex::new((None, None)));
    (ReplyTx(s.clone()), Reply(s))
}

impl<T> ReplyTx<T> {
    pub fn send(self, v: T) {
        let mut g = self.0.lock().unwrap();
        g.0 = Some(v);
        if let Some(w) = g.1.take() {
            w.wake();
        }
    }
}

impl<T> Future for Reply<T> {
    type Output = T;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let mut g = self.0.lock().unwrap();
        match g.0.take() {
            Some(v) => Poll::Ready(v),
            None => {
                g.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

/// Requests handled by the frame thread.
pub enum Request {
    Toggle,
    CaptureEyes { dir: std::path::PathBuf, reply: ReplyTx<Result<Vec<String>, String>> },
    /// Screenshot of Halcyon's own view into the Pictures folder; answers with the file path.
    Screenshot { reply: ReplyTx<Result<String, String>> },
    ReloadModules { reply: ReplyTx<String> },
    ListModules { reply: ReplyTx<String> },
    SetAim { target: String, reply: ReplyTx<Result<(), String>> },
    Click { button: String, reply: ReplyTx<Result<(), String>> },
    /// Controllers for the control legend, as if they were on; empty: the real ones.
    Pads { name: String, reply: ReplyTx<Result<(), String>> },
    OverGame { on: bool, reply: ReplyTx<Result<(), String>> },
    /// Voice / agent self-test actions (see `halcyonctl voice`).
    Voice { action: String, arg: String, reply: ReplyTx<Result<String, String>> },
}

struct Dev {
    tx: Mutex<Sender<Request>>,
    stats: Arc<Mutex<Snapshot>>,
    context: Recorder,
}

impl Dev {
    fn send(&self, r: Request) -> fdo::Result<()> {
        self.tx.lock().unwrap().send(r).map_err(|_| fdo::Error::Failed("halcyon-host is shutting down".into()))
    }
}

#[zbus::interface(name = "org.halcyon.Dev")]
impl Dev {
    async fn capture_eyes(&self, dir: String) -> fdo::Result<Vec<String>> {
        let (tx, rx) = oneshot();
        self.send(Request::CaptureEyes { dir: dir.into(), reply: tx })?;
        rx.await.map_err(fdo::Error::Failed)
    }

    async fn screenshot(&self) -> fdo::Result<String> {
        let (tx, rx) = oneshot();
        self.send(Request::Screenshot { reply: tx })?;
        rx.await.map_err(fdo::Error::Failed)
    }

    async fn reload_modules(&self) -> fdo::Result<String> {
        let (tx, rx) = oneshot();
        self.send(Request::ReloadModules { reply: tx })?;
        Ok(rx.await)
    }

    async fn list_modules(&self) -> fdo::Result<String> {
        let (tx, rx) = oneshot();
        self.send(Request::ListModules { reply: tx })?;
        Ok(rx.await)
    }

    async fn set_aim(&self, target: String) -> fdo::Result<()> {
        let (tx, rx) = oneshot();
        self.send(Request::SetAim { target, reply: tx })?;
        rx.await.map_err(fdo::Error::Failed)
    }

    async fn toggle(&self) -> fdo::Result<()> {
        self.send(Request::Toggle)
    }

    async fn click(&self, button: String) -> fdo::Result<()> {
        let (tx, rx) = oneshot();
        self.send(Request::Click { button, reply: tx })?;
        rx.await.map_err(fdo::Error::Failed)
    }

    async fn over_game(&self, on: bool) -> fdo::Result<()> {
        let (tx, rx) = oneshot();
        self.send(Request::OverGame { on, reply: tx })?;
        rx.await.map_err(fdo::Error::Failed)
    }

    async fn pads(&self, name: String) -> fdo::Result<()> {
        let (tx, rx) = oneshot();
        self.send(Request::Pads { name, reply: tx })?;
        rx.await.map_err(fdo::Error::Failed)
    }

    async fn voice(&self, action: String, arg: String) -> fdo::Result<String> {
        let (tx, rx) = oneshot();
        self.send(Request::Voice { action, arg, reply: tx })?;
        rx.await.map_err(fdo::Error::Failed)
    }

    async fn get_stats(&self) -> fdo::Result<String> {
        let s = self.stats.lock().unwrap().clone();
        serde_json::to_string_pretty(&s).map_err(|e| fdo::Error::Failed(e.to_string()))
    }

    async fn get_context(&self) -> fdo::Result<String> {
        serde_json::to_string_pretty(&self.context.current()).map_err(|e| fdo::Error::Failed(e.to_string()))
    }

    async fn snapshot_context(&self, label: String) -> u64 {
        self.context.snapshot(&label)
    }

    async fn get_snapshot(&self, id: u64) -> fdo::Result<String> {
        let v = self.context.get_snapshot(id).ok_or_else(|| fdo::Error::Failed(format!("no snapshot {id}")))?;
        Ok(serde_json::to_string_pretty(&v).unwrap_or_default())
    }
}

/// Registers `org.halcyon.Dev`. Keep the connection alive for as long as the host runs.
pub fn serve(tx: Sender<Request>, stats: Arc<Mutex<Snapshot>>, context: Recorder) -> Result<zbus::blocking::Connection> {
    let conn = zbus::blocking::connection::Builder::session()?
        .serve_at(PATH, Dev { tx: Mutex::new(tx), stats, context })?
        .name(BUS)?
        .build()?;
    log::info!("[dev] {BUS} on {PATH} (halcyonctl capture|screenshot|reload|list|stats|context|snapshot|aim|click)");
    Ok(conn)
}
