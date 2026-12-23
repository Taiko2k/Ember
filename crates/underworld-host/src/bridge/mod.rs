//! Client of the desktop bridge: the GNOME extension, or underworld-kde on KDE Plasma (ported from the first prototype; own token file, since the
//! extension approves per executable path)'s `org.underworld.Bridge1` (see CONCEPT/DBUS.md).
//!
//! All calls go over ONE session-bus connection: approval (`Hello`) and dashboard ownership
//! are per bus connection. Input calls run on a worker thread so they never stall a frame.
//!
//! [`Link`] is what the frame loop talks to: the real extension, or `--fake-bridge` (fake.rs),
//! a canned app list and an emulation of the extension's tiling, for tests without GNOME.

pub mod connect;
pub mod fake;

use std::collections::HashSet;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use underworld_proto::{Event, TextFocus};
use zbus::blocking::{Connection, Proxy};

use crate::gfx::icons::Icons;

const BUS: &str = "org.underworld.Bridge";
const PATH: &str = "/org/underworld/Bridge";
const IFACE: &str = "org.underworld.Bridge1";

/// GLib uses the same Linux monotonic clock in the Shell process.
pub(crate) fn monotonic_us() -> u64 {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) } == 0 {
        time.tv_sec as u64 * 1_000_000 + time.tv_nsec as u64 / 1_000
    } else {
        0
    }
}

pub(crate) fn activation_stage(job: u64, stage: &str) {
    if job != 0 {
        let ms = monotonic_us().saturating_sub(job) as f64 / 1000.0;
        log::info!("[activation] job={job} stage={stage} +{ms:.1}ms");
    }
}

pub fn token_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("underworld").join("underworld-host-token")
}

/// What the signals and GetLayout last said about the dashboard.
pub struct DashState {
    /// Tiles + pinned windows on the dashboard; -1 until a layout was seen.
    pub windows: AtomicI64,
    pub ready: AtomicBool,
    /// The last layout JSON as the extension sent it (for GetContext).
    pub layout: Mutex<serde_json::Value>,
    /// ... and as text (forwarded to modules as `LayoutChanged`); bumped generation.
    pub layout_text: Mutex<String>,
    pub layout_gen: AtomicU64,
    /// The last `ListItems` JSON, each item with `icon_ok`; bumped generation.
    pub items: Mutex<Vec<serde_json::Value>>,
    pub items_gen: AtomicU64,
    text_focus: Mutex<Option<TextFocus>>,
    /// Keys have gone through: the windows know that there is a keyboard.
    keyboard_awake: AtomicBool,
    /// Of Underworld's drag window.
    pub pad: OnceLock<underworld_dnd::Pad>,
}

impl DashState {
    pub fn new() -> Self {
        DashState {
            windows: AtomicI64::new(-1),
            ready: AtomicBool::new(false),
            layout: Mutex::new(serde_json::Value::Null),
            layout_text: Mutex::new(String::new()),
            layout_gen: AtomicU64::new(0),
            items: Mutex::new(Vec::new()),
            items_gen: AtomicU64::new(0),
            text_focus: Mutex::new(None),
            keyboard_awake: AtomicBool::new(false),
            pad: OnceLock::new(),
        }
    }

    pub fn set_items(&self, mut items: Vec<serde_json::Value>, icons: &Icons) {
        icons.annotate(&mut items);
        *self.items.lock().unwrap() = items;
        self.items_gen.fetch_add(1, Ordering::SeqCst);
    }

    /// The items as JSON text (what modules get as `ItemsChanged`).
    pub fn items_text(&self) -> String {
        serde_json::to_string(&*self.items.lock().unwrap()).unwrap_or_else(|_| "[]".into())
    }

    /// Send changes during a frame, or the latest state to a newly loaded module.
    pub fn text_focus_update(&self, last: &mut Option<TextFocus>) -> Option<Event> {
        let focus = self.text_focus.lock().unwrap();
        if *focus == *last {
            return None;
        }
        last.clone_from(&focus);
        focus.as_ref().map(|focus| Event::BusSignal {
            name: TextFocus::SIGNAL.into(),
            body: serde_json::to_string(focus).expect("serialize text focus"),
        })
    }
}

impl Default for DashState {
    fn default() -> Self {
        Self::new()
    }
}

/// `DragSurface(true)`, and whether the window came up.
fn drag_surface(p: &Proxy) -> zbus::Result<(zbus::Message, bool)> {
    let r = p.call_method("DragSurface", &(true,))?;
    let up = r.body().deserialize::<bool>()?;
    if !up {
        log::warn!("[dbus] DragSurface: the drag window can't come up now");
    }
    Ok((r, up))
}

/// How often the drag window is asked for before a press, and the wait for the pointer each time.
const GRAB_TRIES: usize = 5;
const GRAB_WAIT: Duration = Duration::from_millis(60);
/// evdev's left Shift.
const SHIFT: u32 = 42;
/// Time for windows to take notice of a new keyboard.
const KEYBOARD_WAKES: Duration = Duration::from_millis(120);

#[derive(Clone)]
pub struct Bridge {
    conn: Connection,
    pub state: Arc<DashState>,
    icons: Icons,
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

fn missing_method(error: &zbus::Error) -> bool {
    matches!(error, zbus::Error::MethodError(name, ..)
        if name.as_str() == "org.freedesktop.DBus.Error.UnknownMethod")
}

/// Summarises a layout JSON and records the window count.
pub fn note_layout(state: &DashState, json: &str, origin: &str) {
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
    *state.layout.lock().unwrap() = v.clone();
    {
        let mut t = state.layout_text.lock().unwrap();
        if *t != json {
            *t = json.to_string();
            state.layout_gen.fetch_add(1, Ordering::SeqCst);
        }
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

fn update_capture(
    layout: &serde_json::Value,
    previous_offer: &mut Option<(u32, u32, u32)>,
    ready_jobs: &mut HashSet<u64>,
) {
    use crate::capture::stream::{self, DashboardUpdate};

    let number = |key| layout[key].as_u64().and_then(|n| u32::try_from(n).ok());
    let (Some(node), Some(w), Some(h)) =
        (number("node_id"), number("desired_width_px"), number("desired_height_px"))
    else {
        return;
    };
    if node == 0 || w == 0 || h == 0 {
        *previous_offer = None;
        ready_jobs.clear();
        return;
    }
    let offer = Some((node, w, h));
    if *previous_offer != offer {
        let job = layout["resize_activation_job"].as_u64().unwrap_or(0);
        activation_stage(job, "bridge_resize_layout_received");
        if stream::update_dashboard(node, DashboardUpdate::Resize { size: (w, h), job }) {
            *previous_offer = offer;
        }
    }
    let jobs: HashSet<_> = layout["tiles"].as_array().into_iter().flatten()
        .filter_map(|t| t["activation_job"].as_u64()).collect();
    // Use the current physical dimensions, including when the join deadline expires
    // before a requested format ever arrives.
    let monitor = &layout["monitor"];
    let dimension = |key| -> Option<u32> {
        let px = monitor[key].as_f64()? * monitor["scale"].as_f64()?;
        (px > 0.0 && px <= u32::MAX as f64).then(|| px.round() as u32)
    };
    if let (Some(width), Some(height)) = (dimension("width"), dimension("height")) {
        for &job in jobs.difference(ready_jobs) {
            activation_stage(job, "bridge_tile_layout_received");
            stream::update_dashboard(node, DashboardUpdate::TileReady { size: (width, height), job });
        }
    }
    *ready_jobs = jobs;
}

impl Bridge {
    pub fn new(conn: &Connection, icons: Icons) -> Self {
        Self { conn: conn.clone(), state: Arc::new(DashState::new()), icons }
    }

    /// `ListItems` into the state (with icon resolution); the frame loop forwards it to modules.
    pub fn refresh_items(&self) -> Result<usize> {
        let items = self.list_items()?;
        let n = items.len();
        self.state.set_items(items, &self.icons);
        Ok(n)
    }

    /// A method of `org.underworld.Bridge1` with JSON arguments, for module commands. Only the
    /// methods a dashboard needs are allowed; the host owns Hello, OpenDashboard,
    /// CloseDashboard, SetDashboardVisible and the pointer calls.
    pub fn call(&self, method: &str, args_json: &str) -> Result<String> {
        let a: Vec<serde_json::Value> = if args_json.trim().is_empty() { Vec::new() } else { serde_json::from_str(args_json).context("arguments must be a JSON array")? };
        let s = |i: usize| a.get(i).and_then(|v| v.as_str()).map(str::to_string).with_context(|| format!("{method}: argument {i} must be a string"));
        let n = |i: usize| a.get(i).and_then(|v| v.as_f64()).with_context(|| format!("{method}: argument {i} must be a number"));
        let p = self.proxy()?;
        let unit = |r: zbus::Result<zbus::Message>| r.map(|_| String::new());
        let r: zbus::Result<String> = match method {
            "ActivateItem" => {
                let id = s(0)?;
                let job = monotonic_us();
                activation_stage(job, "bridge_send");
                let r = p.call_method("ActivateItemTraced", &(id.as_str(), job));
                let r = r.or_else(|e| {
                    if missing_method(&e) { p.call_method(method, &(id.as_str(),)) } else { Err(e) }
                });
                activation_stage(job, if r.is_ok() { "bridge_reply" } else { "bridge_error" });
                unit(r)
            }
            "HideWindow" => {
                let id = s(0)?;
                let result = p.call_method(method, &(id.as_str(),));
                // Older bridges can toggle a main tile safely. A detached or locked
                // window would instead be reattached or focused by ActivateItem.
                if result.as_ref().is_err_and(missing_method) {
                    let layout: String = p.call("GetLayout", &())?;
                    let layout: serde_json::Value = serde_json::from_str(&layout)?;
                    if layout["tiles"].as_array().is_some_and(|tiles| tiles.iter()
                        .any(|t| t["id"] == id && t["locked"] != true)) {
                        return unit(p.call_method("ActivateItem", &(id.as_str(),))).context("hiding main tile");
                    }
                }
                unit(result)
            }
            "TypeText" => unit(self.type_text(&p, &s(0)?)),
            "CloseWindow" | "FocusWindow" => unit(p.call_method(method, &(s(0)?,))),
            "SetPin" => unit(p.call_method(method, &(s(0)?, s(1)?))),
            "SetDashboardScale" => {
                let scale = n(0)?;
                ensure!((1.0..=4.0).contains(&scale), "invalid dashboard scale");
                let result = unit(p.call_method(method, &(scale,)));
                if result.is_ok() && let Err(e) = crate::panels::dashboard_settings::save_ui_scale(scale) {
                    log::warn!("saving dashboard UI scale: {e:#}");
                }
                result
            }
            "ResizeWindow" => unit(p.call_method(method, &(s(0)?, n(1)? as i32, n(2)? as i32))),
            "LockWindow" => unit(p.call_method(method, &(s(0)?, n(1)? as i32))),
            "HideAll" | "PressEnter" => unit(p.call_method(method, &())),
            // The VR keyboard: evdev key code, pressed (DBUS.md; the extension checks focus).
            "KeyCode" => {
                let code = n(0)?;
                ensure!(code >= 1.0 && code <= 767.0 && code.fract() == 0.0, "KeyCode: bad key code {code}");
                let pressed = a.get(1).and_then(|v| v.as_bool()).context("KeyCode: argument 1 must be a boolean")?;
                if pressed {
                    self.wake_keyboard(&p);
                }
                let r = p.call_method(method, &(code as u32, pressed));
                // Without a window that takes keys, it went nowhere.
                if pressed && r.is_ok() && self.state.layout.lock().unwrap()["focused_id"].is_string() {
                    self.state.keyboard_awake.store(true, Ordering::Relaxed);
                }
                unit(r)
            }
            "ListItems" | "GetLayout" => p.call(method, &()),
            other => bail!("{other} is not available to modules"),
        };
        logged(&format!("{method}({args_json})"), r).with_context(|| format!("{method}"))
    }

    /// The bridge makes its keyboard for the first key. Without a real one plugged in, that is the
    /// first that windows hear of any, and they miss what is pressed before they have looked: so
    /// that is a Shift, which types nothing.
    fn wake_keyboard(&self, p: &Proxy) {
        if !self.state.keyboard_awake.load(Ordering::Relaxed) {
            for pressed in [true, false] {
                let _ = p.call_method("KeyCode", &(SHIFT, pressed));
            }
            std::thread::sleep(KEYBOARD_WAKES);
        }
    }

    /// The press goes to what the compositor has under the pointer, which may still be the window
    /// behind for a moment: so not before the drag window has felt the pointer.
    fn press_drag_surface(&self, p: &Proxy) -> zbus::Result<zbus::Message> {
        let pad = self.state.pad.get();
        for _ in 0..GRAB_TRIES {
            let before = pad.map(|p| p.felt());
            let (r, up) = drag_surface(p)?;
            if !up {
                return Ok(r);
            }
            if pad.zip(before).is_none_or(|(pad, before)| pad.feels(before, GRAB_WAIT)) {
                return p.call_method("PointerButton", &(1u32, true));
            }
            log::info!("[dbus] the drag window is not under the pointer yet");
        }
        Err(zbus::Error::Failure("the drag window did not get the pointer: no drag".into()))
    }

    fn type_text(&self, p: &Proxy, text: &str) -> zbus::Result<zbus::Message> {
        self.wake_keyboard(p);
        let r = p.call_method("TypeText", &(text,));
        if r.is_ok() {
            self.state.keyboard_awake.store(true, Ordering::Relaxed);
        }
        r
    }

    /// Subscribes to the extension's unicast signals. Call after `Hello`, before `OpenDashboard`.
    pub fn spawn_signal_logger(&self) {
        for sig in ["ItemsChanged", "LayoutChanged", TextFocus::SIGNAL] {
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
                    let mut previous_offer = None;
                    let mut ready_jobs = HashSet::new();
                    for msg in it {
                        if name == "LayoutChanged" {
                            match msg.body().deserialize::<String>() {
                                Ok(json) => {
                                    note_layout(&this.state, &json, "LayoutChanged");
                                    let layout = this.state.layout.lock().unwrap();
                                    update_capture(&layout, &mut previous_offer, &mut ready_jobs);
                                }
                                Err(e) => log::error!("[dbus] LayoutChanged body: {e}"),
                            }
                        } else if name == TextFocus::SIGNAL {
                            match msg.body().deserialize::<(bool, String, u32)>() {
                                Ok((focused, window_id, purpose)) => {
                                    *this.state.text_focus.lock().unwrap() = Some(TextFocus { focused, window_id, purpose });
                                }
                                Err(e) => log::error!("[dbus] TextFocus body: {e}"),
                            }
                        } else {
                            match this.refresh_items() {
                                Ok(n) => {
                                    let shown = this.state.items.lock().unwrap().iter().filter(|i| i["shown"] == true).count();
                                    log::info!("[dbus] ItemsChanged: {n} items, {shown} shown on the dashboard");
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

    /// `Hello(s saved_token) -> (s token)`. May block up to 120 s while the desktop
    /// asks the user for consent. Saves a new token to ~/.config/underworld/underworld-host-token (0600).
    pub fn hello(&self) -> Result<()> {
        let path = token_path();
        let saved = std::fs::read_to_string(&path).map(|s| s.trim().to_string()).unwrap_or_default();
        if saved.is_empty() {
            log::warn!(
                "no saved token at {}: the desktop will ask \"Allow VR dashboard access?\" now. \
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
            .context("org.underworld.Bridge1.Hello (AccessDenied = refused; Busy = another dialog open / screen locked)")?;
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
    /// `SetDashboardVisible(b)`: hide/show the view, keeping monitor, windows and stream.
    pub fn set_dashboard_visible(&self, visible: bool) -> Result<()> {
        let r = self.proxy()?.call_method("SetDashboardVisible", &(visible,)).map(|_| ());
        logged(&format!("SetDashboardVisible({visible})"), r).context("SetDashboardVisible")?;
        Ok(())
    }

    /// The host is exiting, so return shelf pins too.
    pub fn close_dashboard(&self) -> Result<()> {
        let proxy = self.proxy()?;
        let r = proxy.call_method("CloseDashboardForExit", &()).or_else(|e| {
            if missing_method(&e) { proxy.call_method("CloseDashboard", &()) } else { Err(e) }
        }).map(|_| ());
        logged("CloseDashboardForExit()", r).context("closing dashboard for exit")?;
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
        let (this, conn) = (self.clone(), self.conn.clone());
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
                            (Some(InputCmd::Motion(..)), InputCmd::Motion(..)) => *merged.last_mut().unwrap() = c.clone(),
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
                            InputCmd::Catch => drag_surface(&p).map(|r| r.0),
                            InputCmd::Grab => this.press_drag_surface(&p),
                            InputCmd::Cancel => {
                                if let Some(pad) = this.state.pad.get() {
                                    pad.cancel();
                                }
                                continue;
                            }
                            InputCmd::Scroll(dx, dy) => p.call_method("PointerScroll", &(dx, dy)),
                            InputCmd::Focus(ref id) => {
                                let r = p.call_method("FocusWindow", &(id.as_str(),));
                                if let Err(e) = &r {
                                    log::warn!("[dbus] FocusWindow({id}) failed: {e}");
                                }
                                r
                            }
                            InputCmd::Text(ref t) => {
                                // After a FocusWindow: let the shell finish the focus change.
                                std::thread::sleep(Duration::from_millis(80));
                                this.type_text(&p, t)
                            }
                            InputCmd::Enter => p.call_method("PressEnter", &()),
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

/// Pointer input for the dashboard monitor, in logical px relative to it, and keyboard input to
/// the focused dashboard window. Order is kept.
#[derive(Clone, Debug, PartialEq)]
pub enum InputCmd {
    /// `PointerMotion(d x, d y)`
    Motion(f64, f64),
    /// `PointerButton(u button, b pressed)`; 1 = left
    Button(u32, bool),
    /// `DragSurface(true)`: Underworld's drag window under the pointer, which stays where it is. The
    /// next motion puts it away again.
    Catch,
    /// The same, and a press on it, which starts a drag from VR. No press if it did not come up.
    Grab,
    /// Ends the drag from VR, if there is one: the release that follows drops nothing.
    Cancel,
    /// `PointerScroll(d dx, d dy)`; positive dy = down, ~10 per wheel notch
    Scroll(f64, f64),
    /// `FocusWindow(s id)` (PLAN 4: clicking a tile focuses that window first)
    Focus(String),
    /// `TypeText(s text)` (voice dictation)
    Text(String),
    /// `PressEnter()`
    #[allow(dead_code)] // PressEnter is not used by dictation yet
    Enter,
}

// ---------------------------------------------------------------- Link: real or fake

/// The extension, or `--fake-bridge`.
#[derive(Clone)]
pub enum Link {
    Real(Bridge),
    Fake(fake::FakeBridge),
}

impl Link {
    pub fn state(&self) -> &Arc<DashState> {
        match self {
            Link::Real(b) => &b.state,
            Link::Fake(f) => &f.state,
        }
    }

    pub fn call(&self, method: &str, args_json: &str) -> Result<String> {
        match self {
            Link::Real(b) => b.call(method, args_json),
            Link::Fake(f) => f.call(method, args_json),
        }
    }

    pub fn set_dashboard_visible(&self, v: bool) -> Result<()> {
        match self {
            Link::Real(b) => b.set_dashboard_visible(v),
            Link::Fake(f) => f.call("SetDashboardVisible", &format!("[{v}]")).map(|_| ()),
        }
    }

    pub fn spawn_input_worker(&self) -> mpsc::Sender<InputCmd> {
        match self {
            Link::Real(b) => b.spawn_input_worker(),
            Link::Fake(f) => f.spawn_input_worker(),
        }
    }


    /// Runs module commands off the frame thread, in order; results come back on the returned
    /// receiver as (module, command id, result).
    pub fn spawn_command_worker(&self) -> (mpsc::Sender<CommandReq>, mpsc::Receiver<CommandDone>) {
        let (tx, rx) = mpsc::channel::<CommandReq>();
        let (done_tx, done_rx) = mpsc::channel::<CommandDone>();
        let link = self.clone();
        std::thread::Builder::new()
            .name("bridge-commands".into())
            .spawn(move || {
                while let Ok(c) = rx.recv() {
                    let r = link.call(&c.method, &c.args_json).map_err(|e| format!("{e:#}"));
                    if done_tx.send(CommandDone { module: c.module, id: c.id, method: c.method, result: r }).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn bridge-commands");
        (tx, done_rx)
    }
}

pub struct CommandReq {
    pub module: underworld_proto::ModuleId,
    pub id: underworld_proto::CommandId,
    pub method: String,
    pub args_json: String,
}

pub struct CommandDone {
    pub module: underworld_proto::ModuleId,
    pub id: underworld_proto::CommandId,
    pub method: String,
    pub result: std::result::Result<String, String>,
}

// ---------------------------------------------------------------- --show retry state

#[derive(Default)]
pub struct ShowState {
    attempts: u32,
    last: Option<Instant>,
    ok: bool,
    gave_up: bool,
}

impl ShowState {
    /// Called about once a second once the stream delivers frames. Every failure is logged as
    /// an error; the launch is retried a few times, and verified through ListItems (`shown`).
    pub fn step(&mut self, b: &Bridge, app: &str) {
        if self.ok || self.gave_up {
            return;
        }
        if let Some(t) = self.last {
            if t.elapsed() < Duration::from_secs(4) {
                return;
            }
            match b.app_shown(app) {
                Ok(true) => {
                    self.ok = true;
                    log::info!("--show {app}: OK, the app has a window on the dashboard");
                    return;
                }
                Ok(false) => log::warn!("--show {app}: no window of the app on the dashboard yet (attempt {})", self.attempts),
                Err(e) => log::error!("--show {app}: cannot verify: {e:#}"),
            }
        }
        if !b.state.ready.load(Ordering::SeqCst) {
            return; // the virtual monitor is not there yet
        }
        if self.attempts >= 4 {
            self.gave_up = true;
            log::error!("--show {app}: FAILED after {} attempts, the dashboard stays empty. See the [dbus] lines above.", self.attempts);
            return;
        }
        self.attempts += 1;
        self.last = Some(Instant::now());
        if let Err(e) = b.show_app(app) {
            log::error!("--show {app}: FAILED (attempt {}): {e:#}", self.attempts);
        }
    }
}

