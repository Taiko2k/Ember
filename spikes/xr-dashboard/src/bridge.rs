//! Client of the GNOME extension's `org.ember.Bridge1` (see CONCEPT/DBUS.md).
//!
//! All calls go over ONE session-bus connection: approval (`Hello`) and dashboard ownership
//! are per bus connection. Input calls run on a worker thread so they never stall a frame.

use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use anyhow::{Context, Result};
use zbus::blocking::{Connection, Proxy};

const BUS: &str = "org.ember.Bridge";
const PATH: &str = "/org/ember/Bridge";
const IFACE: &str = "org.ember.Bridge1";

pub fn token_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("ember").join("xr-dashboard-token")
}

/// What the signals and GetLayout last said about the dashboard.
pub struct DashState {
    /// Tiles + pinned windows on the dashboard; -1 until a layout was seen.
    pub windows: AtomicI64,
    pub ready: AtomicBool,
    /// Window rectangles in logical px relative to the dashboard monitor: tiles, pinned
    /// shelf windows, then popups (drawn on top). Empty until a layout was seen.
    pub rects: Mutex<Vec<WinRect>>,
    /// Logical size of the dashboard monitor, once known.
    pub monitor: Mutex<Option<(f64, f64)>>,
}

#[derive(Clone, Copy, Debug)]
pub struct WinRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub popup: bool,
}

impl WinRect {
    pub fn contains(&self, p: (f64, f64)) -> bool {
        p.0 >= self.x && p.0 <= self.x + self.w && p.1 >= self.y && p.1 <= self.y + self.h
    }
}

#[derive(Clone)]
pub struct Bridge {
    conn: Connection,
    pub state: Arc<DashState>,
}

fn clip(s: &str) -> String {
    if s.len() > 400 { format!("{}... ({} bytes)", &s[..400], s.len()) } else { s.to_string() }
}

/// Logs the outcome of one D-Bus call (loudly on error) and passes the result on.
fn logged<T: std::fmt::Debug>(call: &str, r: zbus::Result<T>) -> zbus::Result<T> {
    match &r {
        Ok(v) => log::info!("[dbus] {call} -> ok {}", clip(&format!("{v:?}"))),
        Err(e) => log::error!("[dbus] {call} FAILED: {e}"),
    }
    r
}

/// Summarises a layout JSON and records the window count.
fn note_layout(state: &DashState, json: &str, origin: &str) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        log::error!("[dbus] {origin}: layout is not JSON: {}", clip(json));
        return;
    };
    let n = |k: &str| v[k].as_array().map(|a| a.len()).unwrap_or(0);
    let (tiles, pinned) = (n("tiles"), n("pinned"));
    // A pinned window may also be a tile; count distinct ids.
    let mut ids: Vec<&str> = v["tiles"].as_array().into_iter().flatten().filter_map(|t| t["id"].as_str()).collect();
    for p in v["pinned"].as_array().into_iter().flatten() {
        if let Some(i) = p["id"].as_str() {
            if !ids.contains(&i) {
                ids.push(i);
            }
        }
    }
    let rect = |t: &serde_json::Value, popup: bool| {
        Some(WinRect { x: t["x"].as_f64()?, y: t["y"].as_f64()?, w: t["width"].as_f64()?, h: t["height"].as_f64()?, popup })
    };
    let mut rects: Vec<WinRect> = v["tiles"].as_array().into_iter().flatten().filter_map(|t| rect(t, false)).collect();
    for p in v["pinned"].as_array().into_iter().flatten() {
        if p["tile"] != true {
            rects.extend(rect(p, false));
        }
    }
    rects.extend(v["popups"].as_array().into_iter().flatten().filter_map(|t| rect(t, true)));
    *state.rects.lock().unwrap() = rects;
    if let (Some(w), Some(h)) = (v["monitor"]["width"].as_f64(), v["monitor"]["height"].as_f64()) {
        *state.monitor.lock().unwrap() = Some((w, h));
    }
    state.windows.store(ids.len() as i64, Ordering::SeqCst);
    state.ready.store(v["ready"].as_bool().unwrap_or(false), Ordering::SeqCst);
    log::info!(
        "[dbus] {origin}: {} window(s) on the dashboard (tiles {tiles}, pinned {pinned}, popups {}), open={} view_open={} ready={} monitor={} {}",
        ids.len(),
        n("popups"),
        v["open"],
        v["view_open"],
        v["ready"],
        v["monitor"]["connector"],
        ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",")
    );
}

impl Bridge {
    pub fn new(conn: &Connection) -> Self {
        Self { conn: conn.clone(), state: Arc::new(DashState { windows: AtomicI64::new(-1), ready: AtomicBool::new(false), rects: Mutex::new(Vec::new()), monitor: Mutex::new(None) }) }
    }

    /// Subscribes to `ItemsChanged` and `LayoutChanged` (unicast to this connection) and logs
    /// each one. Call after `Hello`, before `OpenDashboard`.
    pub fn spawn_signal_logger(&self) {
        for sig in ["ItemsChanged", "LayoutChanged"] {
            let this = self.clone();
            let name = sig;
            // Subscribe here (before OpenDashboard) so no early signal is missed.
            let it = match self.proxy().and_then(|p| Ok(p.receive_signal(name)?)) {
                Ok(it) => it,
                Err(e) => {
                    log::error!("[dbus] subscribing to {name} FAILED: {e:#}");
                    continue;
                }
            };
            std::thread::Builder::new()
                .name(format!("bridge-{name}"))
                .spawn(move || {
                    log::info!("[dbus] subscribed to {name}");
                    for msg in it {
                        if name == "LayoutChanged" {
                            match msg.body().deserialize::<String>() {
                                Ok(json) => note_layout(&this.state, &json, "LayoutChanged"),
                                Err(e) => log::error!("[dbus] LayoutChanged body: {e}"),
                            }
                        } else {
                            match this.list_items() {
                                Ok(items) => {
                                    let shown = items.iter().filter(|i| i["shown"] == true).count();
                                    log::info!("[dbus] ItemsChanged: {} items, {shown} shown on the dashboard", items.len());
                                }
                                Err(e) => log::error!("[dbus] ItemsChanged: ListItems failed: {e:#}"),
                            }
                        }
                    }
                    log::warn!("[dbus] signal stream {name} ended");
                })
                .expect("spawn signal thread");
        }
    }

    pub fn list_items(&self) -> Result<Vec<serde_json::Value>> {
        let r: zbus::Result<String> = self.proxy()?.call("ListItems", &());
        let json = logged("ListItems()", r).context("ListItems")?;
        Ok(serde_json::from_str(&json)?)
    }

    fn proxy(&self) -> Result<Proxy<'static>> {
        Ok(Proxy::new(&self.conn, BUS, PATH, IFACE)?)
    }

    /// `Hello(s saved_token) -> (s token)`. May block up to 120 s while GNOME shows the
    /// consent dialog. Saves a new token to ~/.config/ember/xr-dashboard-token (0600).
    pub fn hello(&self) -> Result<()> {
        let path = token_path();
        let saved = std::fs::read_to_string(&path).map(|s| s.trim().to_string()).unwrap_or_default();
        if saved.is_empty() {
            log::warn!(
                "no saved token at {}: GNOME will show \"Allow VR dashboard access?\" on the desktop now. \
                 Take off the headset and click Allow (120 s timeout).",
                path.display()
            );
        } else {
            log::info!("Hello with the saved token from {}", path.display());
        }
        let r: zbus::Result<String> = self.proxy()?.call("Hello", &(saved.as_str(),));
        if let Err(e) = &r {
            log::error!("[dbus] Hello FAILED: {e}");
        } else {
            log::info!("[dbus] Hello -> ok");
        }
        let token: String = r
            .context("org.ember.Bridge1.Hello (AccessDenied = refused; Busy = another dialog open / screen locked)")?;
        if token.is_empty() {
            log::info!("Hello: approved (headless test shell, no token)");
        } else if token != saved {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&path)
                .with_context(|| format!("writing {}", path.display()))?;
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            f.write_all(token.as_bytes())?;
            log::info!("Hello: approved, new token saved to {} (0600)", path.display());
        } else {
            log::info!("Hello: approved with the saved token");
        }
        Ok(())
    }

    /// `OpenDashboard(i width_px, i height_px, d scale) -> (u pipewire_node_id)`.
    pub fn open_dashboard(&self, w: i32, h: i32, scale: f64) -> Result<u32> {
        let r: zbus::Result<u32> = self.proxy()?.call("OpenDashboard", &(w, h, scale));
        let node = logged(&format!("OpenDashboard({w}, {h}, {scale})"), r).context("OpenDashboard")?;
        Ok(node)
    }

    /// `CloseDashboard()`.
    pub fn close_dashboard(&self) -> Result<()> {
        let r = self.proxy()?.call_method("CloseDashboard", &()).map(|_| ());
        logged("CloseDashboard()", r).context("CloseDashboard")?;
        Ok(())
    }

    /// `GetLayout() -> (s layout_json)`: returns the dashboard monitor's logical size, if ready.
    pub fn monitor_logical_size(&self) -> Result<Option<(f64, f64)>> {
        let r: zbus::Result<String> = self.proxy()?.call("GetLayout", &());
        let json = match r {
            Ok(j) => j,
            Err(e) => {
                log::error!("[dbus] GetLayout() FAILED: {e}");
                return Err(e.into());
            }
        };
        note_layout(&self.state, &json, "GetLayout");
        let v: serde_json::Value = serde_json::from_str(&json)?;
        let m = &v["monitor"];
        Ok(match (m["width"].as_f64(), m["height"].as_f64()) {
            (Some(w), Some(h)) => Some((w, h)),
            _ => None,
        })
    }

    /// True if some window of `app` is a tile on the dashboard.
    pub fn app_shown(&self, app: &str) -> Result<bool> {
        let desktop = if app.ends_with(".desktop") { app.to_string() } else { format!("{app}.desktop") };
        Ok(self.list_items()?.iter().any(|i| {
            i["shown"] == true && i["app_id"].as_str().is_some_and(|a| a == app || a == desktop)
        }))
    }

    /// `--show <app-id>`: puts the app on the dashboard.
    /// - a window of the app that is not a tile yet: `ActivateItem(win:<id>)`;
    /// - the app is listed without windows, or is NOT listed (ListItems only has favorites and
    ///   running apps): `ActivateItem(app:<desktop-id>)` launches a new window and marks the app
    ///   pending for 30 s so its first window goes onto the dashboard. The extension resolves
    ///   the id with `Shell.AppSystem.lookup_app`, so any installed desktop id works.
    /// Returns Ok(true) if something was activated.
    pub fn show_app(&self, app: &str) -> Result<bool> {
        let items = self.list_items()?;
        let desktop = if app.ends_with(".desktop") { app.to_string() } else { format!("{app}.desktop") };
        let want = |a: &str| a == app || a == desktop;
        let matching: Vec<&serde_json::Value> =
            items.iter().filter(|i| i["app_id"].as_str().is_some_and(want)).collect();
        let (id, why) = if matching.is_empty() {
            let ids: Vec<&str> = items.iter().filter_map(|i| i["app_id"].as_str()).collect();
            log::warn!(
                "--show {app}: not in ListItems (it lists only favorites and running apps); known ids: {ids:?}. Trying to launch it as app:{desktop}"
            );
            (format!("app:{desktop}"), "launch (not listed)".to_string())
        } else if let Some(w) = matching.iter().find(|i| i["kind"] == "window" && i["shown"] == false) {
            (w["id"].as_str().unwrap_or_default().to_string(), format!("existing window {:?}", w["title"].as_str().unwrap_or("")))
        } else if let Some(a) = matching.iter().find(|i| i["kind"] == "app") {
            if a["pending"] == true {
                log::info!("--show {app}: launch already pending, waiting");
                return Ok(false);
            }
            (a["id"].as_str().unwrap_or_default().to_string(), "launch (no windows)".to_string())
        } else {
            log::info!("--show {app}: all its windows are already shown on the dashboard");
            return Ok(false);
        };
        let r = self.proxy()?.call_method("ActivateItem", &(id.as_str(),)).map(|_| ());
        let known: Vec<&str> = items.iter().filter_map(|i| i["app_id"].as_str()).collect();
        logged(&format!("ActivateItem({id})"), r)
            .with_context(|| format!("--show {app}: ActivateItem({id}) ({why}); ids that are listed: {known:?}"))?;
        log::info!("--show {app}: ActivateItem({id}) done: {why}");
        Ok(true)
    }

    /// Starts the input worker. Returns the sender for pointer commands.
    pub fn spawn_input_worker(&self) -> mpsc::Sender<InputCmd> {
        let (tx, rx) = mpsc::channel::<InputCmd>();
        let conn = self.conn.clone();
        std::thread::Builder::new()
            .name("bridge-input".into())
            .spawn(move || {
                let Ok(p) = Proxy::new(&conn, BUS, PATH, IFACE) else { return };
                let mut errors = 0u32;
                while let Ok(first) = rx.recv() {
                    // Coalesce: keep order, but merge runs of motion / scroll.
                    let mut batch = vec![first];
                    while let Ok(c) = rx.try_recv() {
                        batch.push(c);
                    }
                    let mut merged: Vec<InputCmd> = Vec::new();
                    for c in batch {
                        match (merged.last_mut(), &c) {
                            (Some(InputCmd::Motion(..)), InputCmd::Motion(..)) => *merged.last_mut().unwrap() = c,
                            (Some(InputCmd::Scroll(ax, ay)), InputCmd::Scroll(bx, by)) => {
                                *ax += bx;
                                *ay += by;
                            }
                            _ => merged.push(c),
                        }
                    }
                    for c in merged {
                        let r = match c {
                            InputCmd::Motion(x, y) => p.call_method("PointerMotion", &(x, y)),
                            InputCmd::Button(b, pressed) => {
                                let r = p.call_method("PointerButton", &(b, pressed));
                                match &r {
                                    Ok(_) => log::info!("[dbus] PointerButton({b}, {pressed}) -> ok"),
                                    Err(e) => log::error!("[dbus] PointerButton({b}, {pressed}) FAILED: {e}"),
                                }
                                r
                            }
                            InputCmd::Scroll(dx, dy) => p.call_method("PointerScroll", &(dx, dy)),
                        };
                        if let Err(e) = r {
                            errors += 1;
                            if errors <= 10 || errors % 100 == 0 {
                                log::warn!("bridge input call failed ({errors} so far): {e}");
                            }
                        }
                    }
                }
            })
            .expect("spawn bridge-input");
        tx
    }
}

/// Pointer input for the dashboard monitor, in logical px relative to it.
#[derive(Clone, Copy, Debug)]
pub enum InputCmd {
    /// `PointerMotion(d x, d y)`
    Motion(f64, f64),
    /// `PointerButton(u button, b pressed)`; 1 = left
    Button(u32, bool),
    /// `PointerScroll(d dx, d dy)`; positive dy = down, ~10 per wheel notch
    Scroll(f64, f64),
}
