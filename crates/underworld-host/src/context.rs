//! The host's queryable state for `GetContext` (PLAN 12.4, "Context for every request"; it
//! backs the agent's MCP server later). The frame thread records here once per frame; the D-Bus
//! thread reads a clone. **This is the place to record pointer / gaze / widget info**: call
//! [`Recorder::set_laser`], [`Recorder::set_gaze`] and [`Recorder::interaction`]; future
//! modules/widgets add their own fields to [`PointTarget`] or [`Context`].
//!
//! Snapshots freeze the context at a moment (the voice gesture snapshots at the B press);
//! the last [`MAX_SNAPSHOTS`] are kept and fetched by id.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::Value;

use crate::modules::status::ModuleStatus;
use crate::stats::Snapshot as FrameStats;

pub const MAX_INTERACTIONS: usize = 32;
pub const MAX_SNAPSHOTS: usize = 16;

/// What a ray (laser or gaze) points at.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PointTarget {
    /// A desktop window on the dashboard (from the extension's layout: id, title).
    Window { id: Option<String>, title: Option<String>, x: f64, y: f64, popup: bool },
    /// A dashboard area with no window (or the whole monitor in --direct).
    Dashboard { x: f64, y: f64 },
    /// A module panel; `widget` is the object the module offers under the point (a launcher
    /// item, the Underworld symbol, the clock): `{id, kind, label}`.
    Panel { module: u32, module_name: String, panel: u32, x: f32, y: f32, widget: Option<Value> },
}

#[derive(Serialize, Clone, Debug)]
pub struct Interaction {
    pub t_s: f64,
    pub what: String,
    pub detail: Value,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Context {
    pub t_s: f64,
    /// Per hand (left, right): what the laser points at; null = nothing / untracked.
    pub lasers: [Option<PointTarget>; 2],
    /// What the head's forward ray hits.
    pub gaze: Option<PointTarget>,
    pub dashboard_visible: bool,
    pub env_mode: String,
    /// underworld-env parameters (Debug text until underworld-env exposes them as data).
    pub env_params: String,
    /// The extension's last layout JSON (tiles with titles, popups, pinned, focused_id).
    pub layout: Value,
    pub modules: Vec<ModuleStatus>,
    /// Module panels: (module, panel, width_m, interactive).
    pub panels: Vec<Value>,
    /// The dock's items (the extension's `ListItems`, each with `icon_ok`).
    pub dock_items: Value,
    /// Window quads as placed: id, title, focused, popup_of, instance, size, curved.
    pub windows: Vec<Value>,
    pub recent: VecDeque<Interaction>,
    pub stats: FrameStats,
}

#[derive(Default)]
struct Inner {
    cur: Context,
    snapshots: VecDeque<(u64, String, Context)>,
    next_id: u64,
}

/// Shared between the frame thread (writes) and the dev interface (reads).
#[derive(Clone, Default)]
pub struct Recorder(Arc<Mutex<Inner>>);

impl Recorder {
    pub fn update(&self, f: impl FnOnce(&mut Context)) {
        f(&mut self.0.lock().unwrap().cur);
    }

    pub fn set_laser(&self, hand: usize, t: Option<PointTarget>) {
        self.update(|c| c.lasers[hand] = t);
    }

    pub fn set_gaze(&self, t: Option<PointTarget>) {
        self.update(|c| c.gaze = t);
    }

    /// A click, gesture, window open/close, module event...
    pub fn interaction(&self, t_s: f64, what: &str, detail: Value) {
        self.update(|c| {
            if c.recent.len() >= MAX_INTERACTIONS {
                c.recent.pop_front();
            }
            c.recent.push_back(Interaction { t_s, what: what.into(), detail });
        });
    }

    pub fn current(&self) -> Context {
        self.0.lock().unwrap().cur.clone()
    }

    /// Freezes the current context; returns its id.
    pub fn snapshot(&self, label: &str) -> u64 {
        let mut g = self.0.lock().unwrap();
        g.next_id += 1;
        let id = g.next_id;
        let c = g.cur.clone();
        if g.snapshots.len() >= MAX_SNAPSHOTS {
            g.snapshots.pop_front();
        }
        g.snapshots.push_back((id, label.into(), c));
        id
    }

    /// The compact, names-only text for an agent request (PLAN 12.4, "Context for every
    /// request"): what each laser and the gaze point at, the windows, modules, the orb, the
    /// environment and the last interactions. No images, no window contents.
    pub fn compact_snapshot(&self, id: u64) -> Option<String> {
        let g = self.0.lock().unwrap();
        let s = if id == 0 { g.snapshots.back() } else { g.snapshots.iter().find(|s| s.0 == id) }?;
        Some(compact(&s.2))
    }

    /// A snapshot by id (0 = the latest), as JSON with its label.
    pub fn get_snapshot(&self, id: u64) -> Option<Value> {
        let g = self.0.lock().unwrap();
        let s = if id == 0 { g.snapshots.back() } else { g.snapshots.iter().find(|s| s.0 == id) }?;
        Some(serde_json::json!({ "id": s.0, "label": s.1, "context": s.2 }))
    }
}

fn target_name(t: &Option<PointTarget>) -> Value {
    match t {
        None => Value::Null,
        Some(PointTarget::Window { id, title, popup, .. }) => serde_json::json!({ "window": title, "id": id, "popup": popup }),
        Some(PointTarget::Dashboard { .. }) => serde_json::json!({ "dashboard": "empty area" }),
        Some(PointTarget::Panel { module_name, widget, .. }) => {
            serde_json::json!({ "underworld_panel": module_name, "element": widget.as_ref().and_then(|w| w["label"].as_str()) })
        }
    }
}

/// See [`Recorder::compact_snapshot`].
pub fn compact(c: &Context) -> String {
    let windows: Vec<Value> = c
        .windows
        .iter()
        .filter(|w| w["popup_of"].is_null())
        .map(|w| serde_json::json!({ "id": w["id"], "title": w["title"], "focused": w["focused"] }))
        .collect();
    let modules: Vec<&str> = c.modules.iter().map(|m| m.name.as_str()).collect();
    let recent: Vec<Value> = c.recent.iter().rev().take(6).rev().map(|i| serde_json::json!({ "what": i.what, "detail": i.detail })).collect();
    let v = serde_json::json!({
        "pointing_right_hand": target_name(&c.lasers[1]),
        "pointing_left_hand": target_name(&c.lasers[0]),
        "looking_at": target_name(&c.gaze),
        "windows": windows,
        "underworld_modules": modules,
        "agent_orb": "floating above and right of the dashboard",
        "environment": { "mode": c.env_mode },
        "recent": recent,
        "fps": c.stats.fps,
    });
    serde_json::to_string(&v).unwrap_or_default()
}

/// The window of the extension's layout under logical px `p` (popups first, then pinned, tiles).
pub fn window_at(layout: &Value, p: (f64, f64)) -> Option<(Option<String>, Option<String>, bool)> {
    let inside = |w: &Value| {
        let (x, y, ww, h) = (w["x"].as_f64()?, w["y"].as_f64()?, w["width"].as_f64()?, w["height"].as_f64()?);
        (p.0 >= x && p.0 <= x + ww && p.1 >= y && p.1 <= y + h).then_some(())
    };
    for (key, popup) in [("popups", true), ("pinned", false), ("tiles", false)] {
        for w in layout[key].as_array().into_iter().flatten() {
            if inside(w).is_some() {
                let id = w["id"].as_str().map(String::from);
                // Popups carry no title; use the parent's id for orientation.
                let title = w["title"].as_str().map(String::from);
                return Some((id, title, popup));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_lookup_and_snapshots() {
        let layout = serde_json::json!({
            "tiles": [{"id": "win:1", "title": "Editor", "x": 16, "y": 16, "width": 1000, "height": 1000}],
            "popups": [{"id": "win:2", "parent": "win:1", "x": 300, "y": 120, "width": 240, "height": 300}],
        });
        assert_eq!(window_at(&layout, (50.0, 50.0)), Some((Some("win:1".into()), Some("Editor".into()), false)));
        assert_eq!(window_at(&layout, (310.0, 130.0)).map(|w| w.2), Some(true));
        assert_eq!(window_at(&layout, (5.0, 5.0)), None);
        let r = Recorder::default();
        r.set_laser(1, Some(PointTarget::Dashboard { x: 1.0, y: 2.0 }));
        let id = r.snapshot("B press");
        r.set_laser(1, None);
        let s = r.get_snapshot(id).unwrap();
        assert_eq!(s["label"], "B press");
        assert_eq!(s["context"]["lasers"][1]["kind"], "dashboard");
        assert!(r.current().lasers[1].is_none());
    }
}
