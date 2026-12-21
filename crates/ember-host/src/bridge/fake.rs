//! `--fake-bridge`: a stand-in for the GNOME extension, for tests without GNOME (or before the
//! host is approved). A canned app list (`ListItems` JSON) and an emulation of the extension's
//! window handling and tiling rules (DBUS.md "Tiling rules"): `ActivateItem` launches a fake
//! window straight onto the dashboard or toggles a window, `HideAll`, `CloseWindow`,
//! `FocusWindow`, `LockWindow` (main window and side slots, FEATURES 2.12), `SetDashboardVisible`. It produces the same `ItemsChanged` /
//! `LayoutChanged` data as the extension and simulates text focus in Text Editor. The host
//! shows a generated test texture as the stream (one coloured, numbered panel per tile).
//! Pointer and keyboard calls are logged and kept in [`FakeBridge::input_log`].

use std::sync::{Arc, Mutex, mpsc};

use anyhow::{Context, Result, bail};
use ember_layout::predict::{DASH_MAX_PX, capture_dimension, default_tile, pack_tiles};
use ember_proto::TextFocus;
use serde_json::{Value, json};

use super::{DashState, InputCmd, note_layout};
use crate::gfx::icons::Icons;

/// The canned launcher: GNOME favorites, then one running non-favorite app.
pub const CANNED_APPS: &str = r#"[
  {"app_id": "org.gnome.Nautilus.desktop", "name": "Files", "icon": "org.gnome.Nautilus", "favorite": true},
  {"app_id": "org.gnome.TextEditor.desktop", "name": "Text Editor", "icon": "org.gnome.TextEditor", "favorite": true},
  {"app_id": "org.gnome.Console.desktop", "name": "Console", "icon": "org.gnome.Console", "favorite": true},
  {"app_id": "org.gnome.Calculator.desktop", "name": "Calculator", "icon": "org.gnome.Calculator", "favorite": true},
  {"app_id": "org.gnome.Settings.desktop", "name": "Settings", "icon": "org.gnome.Settings", "favorite": true},
  {"app_id": "ember-test-app.desktop", "name": "Test App", "icon": "", "favorite": false, "windows": ["Running, not shown"]}
]"#;

const UI_SCALES: [f64; 9] = [1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 2.75, 3.0];
#[derive(Clone, Debug)]
struct App {
    app_id: String,
    name: String,
    icon: String,
    favorite: bool,
}

#[derive(Clone, Debug)]
struct Win {
    id: u32,
    app: usize,
    title: String,
}

#[derive(Debug)]
pub struct Model {
    apps: Vec<App>,
    wins: Vec<Win>,
    /// Shown window ids in row order: the main window first (unless every tile is locked),
    /// then the locked ones in the order they were locked.
    shown: Vec<u32>,
    /// Tiles locked into a side slot.
    locked: Vec<u32>,
    focused: Option<u32>,
    next_id: u32,
    view_open: bool,
    /// As opened: physical px and scale.
    opened: (u32, u32, f64),
}

/// One tile as the extension reports it (logical px on the monitor).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tile {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Monitor size (logical) and tiles for `n` windows, following DBUS.md "Tiling rules".
pub fn tile(n: usize, opened: (u32, u32, f64)) -> ((f64, f64), Vec<(f64, f64, f64, f64)>, (u32, u32)) {
    let scale = opened.2 as f32;
    let base = [opened.0 as f32 / scale, opened.1 as f32 / scale];
    let gap = (32.0 / scale).round();
    let size = default_tile(base, gap);
    let (rects, width, height) = pack_tiles(&vec![size; n], gap, DASH_MAX_PX / scale, size.1);
    let physical = (
        capture_dimension(base[0].max(width) * scale) as u32,
        capture_dimension(base[1].max(height) * scale) as u32,
    );
    let logical = (physical.0 as f64 / opened.2, physical.1 as f64 / opened.2);
    let tiles = rects.into_iter().map(|r| (r.x as f64, r.y as f64, r.w as f64, r.h as f64)).collect();
    (logical, tiles, physical)
}

impl Model {
    fn new(opened: (u32, u32, f64)) -> Result<Self> {
        let v: Vec<Value> = serde_json::from_str(CANNED_APPS)?;
        let mut m = Model { apps: vec![], wins: vec![], shown: vec![], locked: vec![], focused: None, next_id: 100, view_open: true, opened };
        for a in v {
            m.apps.push(App {
                app_id: a["app_id"].as_str().unwrap_or_default().into(),
                name: a["name"].as_str().unwrap_or_default().into(),
                icon: a["icon"].as_str().unwrap_or_default().into(),
                favorite: a["favorite"].as_bool().unwrap_or(false),
            });
            let idx = m.apps.len() - 1;
            for t in a["windows"].as_array().into_iter().flatten() {
                let id = m.next_id;
                m.next_id += 1;
                m.wins.push(Win { id, app: idx, title: t.as_str().unwrap_or_default().into() });
            }
        }
        Ok(m)
    }

    pub fn items(&self) -> Vec<Value> {
        let mut out = Vec::new();
        for (i, a) in self.apps.iter().enumerate() {
            let wins: Vec<&Win> = self.wins.iter().filter(|w| w.app == i).collect();
            let base = |id: String, kind: &str, title: &str, running: bool, shown: bool| {
                json!({"id": id, "kind": kind, "app_id": a.app_id, "name": a.name, "icon": a.icon, "favorite": a.favorite,
                       "title": title, "running": running, "shown": shown, "pending": false})
            };
            if wins.is_empty() {
                if a.favorite {
                    out.push(base(format!("app:{}", a.app_id), "app", "", false, false));
                }
            } else {
                for w in wins {
                    out.push(base(format!("win:{}", w.id), "window", &w.title, true, self.shown.contains(&w.id)));
                }
            }
        }
        out
    }

    /// (layout JSON, tiles, stream size in physical px).
    pub fn layout(&self) -> (Value, Vec<Tile>, (u32, u32)) {
        let n = if self.view_open { self.shown.len() } else { 0 };
        let ((lw, lh), rects, stream) = tile(n, self.opened);
        let title = |id: u32| self.wins.iter().find(|w| w.id == id).map(|w| w.title.clone()).unwrap_or_default();
        let tiles: Vec<Tile> = self.shown.iter().take(n).zip(rects).map(|(&id, (x, y, w, h))| Tile { id, x, y, w, h }).collect();
        let max = [(self.opened.0 as f64 * 1.25 / self.opened.2).floor(), (self.opened.1 as f64 * 1.4 / self.opened.2).floor()];
        let tj: Vec<Value> = tiles
            .iter()
            .map(|t| {
                json!({"id": format!("win:{}", t.id), "locked": self.locked.contains(&t.id), "focused": self.focused == Some(t.id), "title": title(t.id),
                       "x": t.x, "y": t.y, "width": t.w, "height": t.h, "limits": {"min": [320, 200], "max": max}})
            })
            .collect();
        let v = json!({
            "open": true, "view_open": self.view_open, "ready": true, "node_id": 0,
            "ui_scales": UI_SCALES, "tile_gap": (32.0 / self.opened.2).round(),
            "base_logical": [self.opened.0 as f64 / self.opened.2, self.opened.1 as f64 / self.opened.2],
            "monitor": {"connector": "Fake-0", "x": 0, "y": 0, "width": lw, "height": lh, "scale": self.opened.2},
            "desired_width_px": stream.0, "desired_height_px": stream.1,
            "focused_id": self.focused.map(|f| format!("win:{f}")),
            "row_height": if self.view_open { lh } else { 0.0 },
            "tiles": tj, "popups": [], "pinned": []
        });
        (v, tiles, stream)
    }

    fn win_id(id: &str) -> Result<u32> {
        id.strip_prefix("win:").and_then(|n| n.parse().ok()).with_context(|| format!("unknown window {id}"))
    }

    fn main(&self) -> Option<u32> {
        self.shown.first().copied().filter(|w| !self.locked.contains(w))
    }

    /// `w` becomes the main window; the previous one goes back to the desktop.
    fn make_main(&mut self, w: u32) {
        if let Some(old) = self.main().filter(|o| *o != w) {
            self.shown.retain(|x| *x != old);
        }
        self.locked.retain(|x| *x != w);
        self.shown.retain(|x| *x != w);
        self.shown.insert(0, w);
        self.focused = Some(w);
    }

    pub fn call(&mut self, method: &str, a: &[Value]) -> Result<String> {
        let s = |i: usize| a.get(i).and_then(|v| v.as_str()).map(str::to_string).with_context(|| format!("{method}: argument {i} must be a string"));
        match method {
            "ActivateItem" => {
                let id = s(0)?;
                if let Some(app) = id.strip_prefix("app:") {
                    let idx = self.apps.iter().position(|a| a.app_id == app).with_context(|| format!("unknown app {app}"))?;
                    let wid = self.next_id;
                    self.next_id += 1;
                    let n = self.wins.iter().filter(|w| w.app == idx).count() + 1;
                    self.wins.push(Win { id: wid, app: idx, title: format!("{} {n}", self.apps[idx].name) });
                    if self.view_open {
                        self.make_main(wid);
                    }
                } else {
                    let w = Self::win_id(&id)?;
                    if !self.wins.iter().any(|x| x.id == w) {
                        bail!("unknown window {id}");
                    }
                    if self.locked.contains(&w) {
                        self.focused = Some(w);
                    } else if self.shown.contains(&w) {
                        self.shown.retain(|x| *x != w);
                        if self.focused == Some(w) {
                            self.focused = None;
                        }
                    } else if self.view_open {
                        self.make_main(w);
                    }
                }
            }
            "HideAll" => {
                self.shown.clear();
                self.locked.clear();
                self.focused = None;
            }
            "HideWindow" | "CloseWindow" => {
                if let Ok(w) = Self::win_id(&s(0)?) {
                    if method == "CloseWindow" {
                        self.wins.retain(|x| x.id != w);
                    }
                    self.shown.retain(|x| *x != w);
                    self.locked.retain(|x| *x != w);
                }
            }
            "FocusWindow" => {
                let w = Self::win_id(&s(0)?)?;
                if !self.shown.contains(&w) {
                    bail!("org.ember.Bridge1.Error.UnknownWindow: {w}");
                }
                self.focused = Some(w);
            }
            "SetDashboardScale" => {
                let scale = a.first().and_then(Value::as_f64).context("missing dashboard scale")?;
                if !UI_SCALES.contains(&scale) {
                    bail!("unsupported dashboard scale");
                }
                self.opened.2 = scale;
            }
            "LockWindow" => {
                let w = Self::win_id(&s(0)?)?;
                let slot = a.get(1).and_then(|v| v.as_i64()).context("LockWindow: slot")?;
                if !self.shown.contains(&w) {
                    bail!("window win:{w} is not on the dashboard");
                }
                match slot {
                    -1 if !self.locked.contains(&w) => {
                        self.shown.retain(|x| *x != w);
                        self.shown.push(w);
                        self.locked.push(w);
                    }
                    0 if self.locked.contains(&w) => {
                        // Swap with the main window, which takes the side slot.
                        let i = self.shown.iter().position(|x| *x == w).unwrap();
                        self.locked.retain(|x| *x != w);
                        match self.main() {
                            Some(m) => {
                                self.shown.swap(0, i);
                                self.locked.push(m);
                            }
                            None => {
                                self.shown.remove(i);
                                self.shown.insert(0, w);
                            }
                        }
                    }
                    -1 | 0 => {}
                    1.. => {
                        // Takes the place of the n-th locked window, which goes to the desktop.
                        let old = self.shown.iter().copied().filter(|x| *x != w && self.locked.contains(x)).nth(slot as usize - 1);
                        let Some(old) = old else { bail!("no window in side slot {slot}") };
                        self.shown.retain(|x| *x != w);
                        self.locked.retain(|x| *x != w && *x != old);
                        self.locked.push(w);
                        *self.shown.iter_mut().find(|x| **x == old).unwrap() = w;
                    }
                    _ => bail!("bad slot {slot}"),
                }
            }
            "SetDashboardVisible" => self.view_open = a.first().and_then(|v| v.as_bool()).context("SetDashboardVisible: bool")?,
            "TypeText" | "PressEnter" | "KeyCode" => {
                if self.focused.is_none() {
                    bail!("org.ember.Bridge1.Error.NoFocus");
                }
            }
            "ListItems" => return Ok(serde_json::to_string(&self.items())?),
            "GetLayout" => return Ok(self.layout().0.to_string()),
            other => bail!("{other} is not available to modules"),
        }
        Ok(String::new())
    }
}

#[derive(Clone)]
pub struct FakeBridge {
    pub model: Arc<Mutex<Model>>,
    pub state: Arc<DashState>,
    icons: Icons,
    /// Every pointer / keyboard call, as text (`PointerButton(1, true)` ...).
    pub input_log: Arc<Mutex<Vec<String>>>,
    /// Tiles of the last published layout (the test texture is drawn from them).
    pub tiles: Arc<Mutex<(Vec<Tile>, (u32, u32), (f64, f64), u64)>>,
}

impl FakeBridge {
    pub fn new(size: (u32, u32), scale: f64, icons: Icons) -> Result<Self> {
        let f = FakeBridge {
            model: Arc::new(Mutex::new(Model::new((size.0, size.1, scale))?)),
            state: Arc::new(DashState::new()),
            icons,
            input_log: Arc::new(Mutex::new(Vec::new())),
            tiles: Arc::new(Mutex::new((Vec::new(), (0, 0), (0.0, 0.0), 0))),
        };
        f.publish("start");
        log::info!("[fake-bridge] canned launcher with {} items; no GNOME involved", f.state.items.lock().unwrap().len());
        Ok(f)
    }

    /// Publishes the same state as the real bridge signals.
    fn publish(&self, why: &str) {
        let m = self.model.lock().unwrap();
        let (layout, tiles, stream) = m.layout();
        let text_window = m.wins.iter().find(|w| {
            m.focused == Some(w.id)
                && m.shown.contains(&w.id)
                && m.apps[w.app].app_id == "org.gnome.TextEditor.desktop"
        });
        self.state.set_items(m.items(), &self.icons);
        let text = layout.to_string();
        note_layout(&self.state, &text, &format!("fake LayoutChanged ({why})"));
        let logical = (layout["monitor"]["width"].as_f64().unwrap_or(1.0), layout["monitor"]["height"].as_f64().unwrap_or(1.0));
        let mut t = self.tiles.lock().unwrap();
        if t.0 != tiles || t.1 != stream {
            t.3 += 1;
        }
        *t = (tiles, stream, logical, t.3);
        let mut focus = self.state.text_focus.lock().unwrap();
        if let Some(w) = text_window {
            *focus = Some(TextFocus { focused: true, window_id: format!("win:{}", w.id), purpose: 0 });
        } else if let Some(focus) = focus.as_mut() {
            focus.focused = false;
        }
    }

    pub fn call(&self, method: &str, args_json: &str) -> Result<String> {
        let a: Vec<Value> = if args_json.trim().is_empty() { vec![] } else { serde_json::from_str(args_json).context("arguments must be a JSON array")? };
        let r = self.model.lock().unwrap().call(method, &a);
        match &r {
            Ok(_) => log::info!("[fake-bridge] {method}({args_json}) -> ok"),
            Err(e) => log::warn!("[fake-bridge] {method}({args_json}) FAILED: {e:#}"),
        }
        if r.is_ok() && !matches!(method, "ListItems" | "GetLayout" | "TypeText" | "PressEnter") {
            self.publish(method);
        }
        r
    }

    pub fn spawn_input_worker(&self) -> mpsc::Sender<InputCmd> {
        let (tx, rx) = mpsc::channel::<InputCmd>();
        let this = self.clone();
        std::thread::Builder::new()
            .name("fake-input".into())
            .spawn(move || {
                while let Ok(c) = rx.recv() {
                    let line = match &c {
                        InputCmd::Motion(x, y) => format!("PointerMotion({x:.1}, {y:.1})"),
                        InputCmd::Button(b, p) => format!("PointerButton({b}, {p})"),
                        InputCmd::Scroll(dx, dy) => format!("PointerScroll({dx:.1}, {dy:.1})"),
                        InputCmd::Focus(id) => {
                            let _ = this.call("FocusWindow", &json!([id]).to_string());
                            format!("FocusWindow({id})")
                        }
                        InputCmd::Text(t) => format!("TypeText({t:?})"),
                        InputCmd::Enter => "PressEnter()".into(),
                    };
                    if !matches!(c, InputCmd::Motion(..)) {
                        log::info!("[fake-bridge] input {line}");
                    }
                    let mut l = this.input_log.lock().unwrap();
                    if l.len() > 500 {
                        l.drain(..250);
                    }
                    l.push(line);
                }
            })
            .expect("spawn fake-input");
        tx
    }
}

/// The test texture: RGBA8 (UNORM, sRGB-encoded values) of the stream size, black background,
/// one panel per tile in its own colour with a title bar, a grid and the tile number as blocks.
pub fn test_texture(tiles: &[Tile], stream: (u32, u32), logical: (f64, f64)) -> Vec<u8> {
    let (w, h) = (stream.0 as usize, stream.1 as usize);
    let mut px = vec![0u8; w * h * 4];
    for p in px.chunks_exact_mut(4) {
        p[3] = 255;
    }
    let (sx, sy) = (w as f64 / logical.0, h as f64 / logical.1);
    const COLOURS: [[u8; 3]; 6] = [[70, 110, 160], [150, 90, 60], [70, 140, 100], [130, 80, 150], [150, 140, 70], [60, 130, 140]];
    for (n, t) in tiles.iter().enumerate() {
        let c = COLOURS[t.id as usize % COLOURS.len()];
        let (x0, y0) = ((t.x * sx) as usize, (t.y * sy) as usize);
        let (x1, y1) = ((((t.x + t.w) * sx) as usize).min(w), (((t.y + t.h) * sy) as usize).min(h));
        let bar = (48.0 * sy) as usize;
        let cell = (64.0 * sx) as usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let (lx, ly) = (x - x0, y - y0);
                let mut col = if ly < bar { [c[0] / 2, c[1] / 2, c[2] / 2] } else { c };
                if ly >= bar && (lx % cell.max(1) < 2 || (ly - bar) % cell.max(1) < 2) {
                    col = [col[0].saturating_add(40), col[1].saturating_add(40), col[2].saturating_add(40)];
                }
                // Crosshair at the centre (alignment check).
                let (cx, cy) = ((x1 - x0) / 2, (y1 - y0) / 2);
                if (lx.abs_diff(cx) < 3 && ly.abs_diff(cy) < 60) || (ly.abs_diff(cy) < 3 && lx.abs_diff(cx) < 60) {
                    col = [240, 240, 240];
                }
                let i = (y * w + x) * 4;
                px[i..i + 3].copy_from_slice(&col);
            }
        }
        // The tile number as white blocks in the title bar.
        let b = (bar / 2).max(4);
        for k in 0..=n {
            let bx = x0 + bar / 2 + k * (b + b / 2);
            for y in (y0 + bar / 4)..(y0 + bar / 4 + b).min(h) {
                for x in bx..(bx + b).min(x1) {
                    let i = (y * w + x) * 4;
                    px[i..i + 3].copy_from_slice(&[235, 235, 235]);
                }
            }
        }
    }
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_focus_is_published_as_a_module_signal() {
        use ember_proto::Event;

        let bridge = FakeBridge::new((3840, 2160), 2.0, Icons::default()).unwrap();
        let mut last = None;
        assert!(bridge.state.text_focus_update(&mut last).is_none());

        bridge.call("ActivateItem", r#"["app:org.gnome.TextEditor.desktop"]"#).unwrap();
        let layout = bridge.state.layout.lock().unwrap();
        let window_id = layout["focused_id"].as_str().unwrap().to_string();
        drop(layout);
        for focused in [true, false] {
            if !focused {
                bridge.call("HideAll", "[]").unwrap();
            }
            let Some(Event::BusSignal { name, body }) = bridge.state.text_focus_update(&mut last) else {
                panic!("expected a text focus signal");
            };
            assert_eq!(name, TextFocus::SIGNAL);
            assert_eq!(
                serde_json::from_str::<TextFocus>(&body).unwrap(),
                TextFocus { focused, window_id: window_id.clone(), purpose: 0 },
            );
            assert!(bridge.state.text_focus_update(&mut last).is_none());
        }
    }

    #[test]
    fn tiling_follows_the_extension_rules() {
        let opened = (3840, 2160, 2.0);
        let (l, t, s) = tile(1, opened);
        assert_eq!(l, (1920.0, 1080.0));
        assert_eq!(t, vec![(16.0, 16.0, 1888.0, 1048.0)], "FEATURES 2.5");
        let (_, t, s2) = tile(2, opened);
        assert_eq!(s2, (7680, 2160));
        assert!(t.iter().all(|r| r.2 == 1888.0));
        let (_, t, s3) = tile(3, opened);
        assert_eq!(s3, (7680, 4320));
        assert_eq!(t[2], (16.0, 1080.0, 1888.0, 1048.0));
        assert_eq!(tile(4, opened).2, s3);
        assert_eq!(tile(2, (3841, 2161, 2.0)).2, (7680, 2220));
        let (_, t, stream) = tile(3, (5120, 2160, 2.0));
        assert_eq!(stream, (5160, 6420));
        assert!(t.iter().all(|r| r.2 == 2528.0));
        assert_eq!(s, (3840, 2160));
    }

    #[test]
    fn activate_hide_focus() {
        let mut m = Model::new((3840, 2160, 2.0)).unwrap();
        let items = m.items();
        assert_eq!(items.len(), 6);
        assert_eq!(items[5]["kind"], "window");
        assert_eq!(items[5]["shown"], false);
        // FEATURES 2.12: each launch replaces the main window unless it was locked first.
        m.call("ActivateItem", &[json!("app:org.gnome.TextEditor.desktop")]).unwrap();
        m.call("ActivateItem", &[json!("app:org.gnome.Console.desktop")]).unwrap();
        assert_eq!(m.layout().1.len(), 1, "the new window replaced the main one");
        let console = format!("win:{}", m.layout().1[0].id);
        m.call("LockWindow", &[json!(console), json!(-1)]).unwrap();
        m.call("ActivateItem", &[json!("app:org.gnome.Calculator.desktop")]).unwrap();
        m.call("ActivateItem", &[json!("app:org.gnome.TextEditor.desktop")]).unwrap();
        let (l, tiles, stream) = m.layout();
        assert_eq!(tiles.len(), 2);
        assert_eq!(stream.0, 7680);
        assert_eq!(l["tiles"][1]["locked"], true);
        assert_eq!(l["tiles"][0]["locked"], false);
        let main = format!("win:{}", tiles[0].id);
        assert_eq!(l["focused_id"], json!(main));
        // A locked window's launcher item only focuses it.
        m.call("ActivateItem", &[json!(console)]).unwrap();
        assert_eq!(m.layout().1.len(), 2);
        assert_eq!(m.layout().0["focused_id"], json!(console));
        // Unlocking swaps it with the main window.
        m.call("LockWindow", &[json!(console), json!(0)]).unwrap();
        let (l, tiles, _) = m.layout();
        assert_eq!(format!("win:{}", tiles[0].id), console);
        assert_eq!(l["tiles"][1]["locked"], true);
        m.call("LockWindow", &[json!(main), json!(0)]).unwrap();
        let first = format!("win:{}", m.layout().1[0].id);
        assert_eq!(first, main);
        m.call("FocusWindow", &[json!(first)]).unwrap();
        assert_eq!(m.layout().0["focused_id"], json!(first));
        m.call("ActivateItem", &[json!(first)]).unwrap();
        assert_eq!(m.layout().1.len(), 1, "clicking the main window hides it");
        assert!(m.items().iter().any(|i| i["id"] == json!(first) && i["shown"] == false));
        m.call("SetDashboardVisible", &[json!(false)]).unwrap();
        assert_eq!(m.layout().0["view_open"], false);
        assert!(m.layout().1.is_empty(), "hidden view reports no tiles");
        m.call("SetDashboardVisible", &[json!(true)]).unwrap();
        assert_eq!(m.layout().1.len(), 1, "windows stay on the hidden dashboard");
        m.call("HideAll", &[]).unwrap();
        assert!(m.layout().1.is_empty());
        assert!(m.call("OpenDashboard", &[]).is_err());
    }

    #[test]
    fn texture_has_panels() {
        let tiles = [Tile { id: 1, x: 16.0, y: 16.0, w: 100.0, h: 100.0 }];
        let px = test_texture(&tiles, (400, 300), (200.0, 150.0));
        let at = |x: usize, y: usize| px[(y * 400 + x) * 4];
        assert_eq!(at(5, 5), 0, "background is black");
        assert!(at(100, 150) > 0, "inside the tile");
    }
}
