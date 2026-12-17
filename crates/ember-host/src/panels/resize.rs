//! Edge and corner resize drag (FEATURES 4.3, 4.4, 2.25): the state machine, the laser-to-plane
//! maths and the "keep showing the requested size until the layout catches up" memory. The
//! geometry itself (hit, clamp, tap rule) lives in `ember_layout::interact`; this file only
//! sequences it. Pure: the app feeds it button events, laser rays and the current panels.

use ember_layout::interact::{is_tap, resize_hit, resize_preview, Edges, ResizePreview};
use ember_layout::ExtLimits;
use ember_proto::windows::WindowInstance;
use glam::{Quat, Vec2, Vec3};
use serde_json::Value;

use super::placement::WinPanel;
use crate::xr::surface;

/// After release, keep the requested border this long if the layout never reports the size.
pub const PENDING_TIMEOUT_SECS: f64 = 1.0;
/// Pixel tolerance when comparing the layout's size with the requested one.
const SIZE_EPS_PX: f32 = 1.0;

/// Which control holds the drag (a release of the other one is not ours).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Trigger,
    Grip,
}

/// The window's plane as it was when the drag began; the layout may move on meanwhile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub pos: Vec3,
    pub rot: Quat,
    pub curve_radius: f32,
}

impl Frame {
    pub fn of(p: &WinPanel) -> Self {
        Self { pos: p.pos, rot: p.rot, curve_radius: p.curve_radius }
    }
    /// Laser position in the frame's plane (metres from its centre), if the ray meets it.
    pub fn laser(&self, origin: Vec3, dir: Vec3) -> Option<Vec2> {
        let inv = self.rot.inverse();
        let (_, x, y) = surface::ray_hit(inv * (origin - self.pos), inv * dir, self.curve_radius)?;
        Some(Vec2::new(x, y))
    }
}

/// A window edge a laser can grab right now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeTarget {
    pub index: usize,
    pub edges: Edges,
    pub local: Vec2,
    pub size: Vec2,
    pub limits: ExtLimits,
}

/// Limits of window `id` in the extension's layout JSON (tiles, then pinned); `None` when the
/// window is unknown or `limits` is null (not resizable).
pub fn limits_in_layout(layout: &Value, id: &str) -> Option<ExtLimits> {
    ["tiles", "pinned"]
        .iter()
        .filter_map(|k| layout.get(*k)?.as_array())
        .flatten()
        .find(|t| t["id"].as_str() == Some(id))
        .and_then(|t| serde_json::from_value(t.get("limits")?.clone()).ok())
}

/// The nearest resizable window edge under a laser that is pointing past (not at) a window.
/// `showing(key)` says whether that window's glow is already up (sticky reach). Windows whose
/// layout `limits` is null never qualify (4.4).
pub fn edge_target(panels: &[WinPanel], layout: &Value, origin: Vec3, dir: Vec3, showing: impl Fn(&str) -> bool) -> Option<EdgeTarget> {
    panels
        .iter()
        .enumerate()
        .filter(|(_, p)| p.popup_of.is_none() && matches!(p.instance, WindowInstance::Tile | WindowInstance::Detached))
        .filter_map(|(index, p)| {
            let inv = p.rot.inverse();
            let (t, x, y) = surface::ray_hit(inv * (origin - p.pos), inv * dir, p.curve_radius)?;
            let (local, size) = (Vec2::new(x, y), Vec2::new(p.size.0, p.size.1));
            let edges = resize_hit(local, size, showing(&p.key))?;
            let limits = limits_in_layout(layout, &p.window)?;
            Some((t, EdgeTarget { index, edges, local, size, limits }))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|a| a.1)
}

/// What the app should do after a button event.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Send `ResizeWindow(window, w, h)`.
    Apply { window: String, w: i32, h: i32 },
}

#[derive(Clone, Debug)]
struct Drag {
    hand: usize,
    src: Source,
    key: String,
    window: String,
    edges: Edges,
    start_px: Vec2,
    mpp: f32,
    limits: ExtLimits,
    frame: Frame,
    t0: f64,
    start_laser: Vec2,
    laser: Vec2,
    /// The control is down (false after a tap: locked until the next press).
    held: bool,
}

impl Drag {
    fn preview(&self) -> Option<ResizePreview> {
        resize_preview(self.start_px, self.mpp, self.edges, self.laser, Some(self.limits))
    }
}

/// What a finished drag asked for, shown until the layout reports it.
#[derive(Clone, Debug)]
struct Pending {
    key: String,
    start_px: Vec2,
    target_px: Vec2,
    preview: ResizePreview,
    until: f64,
}

/// What the border should draw: the panel key and the preview in the panel's own plane.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub key: String,
    pub preview: ResizePreview,
}

#[derive(Default)]
pub struct Resizer {
    drag: Option<Drag>,
    pending: Option<Pending>,
    /// Releases to swallow after a locked drag was ended by a press: [hand][trigger, grip].
    swallow: [[bool; 2]; 2],
}

fn slot(s: Source) -> usize {
    s as usize
}

impl Resizer {
    pub fn dragging_hand(&self) -> Option<usize> {
        self.drag.as_ref().map(|d| d.hand)
    }

    /// Whether this hand's trigger/grip events belong to the resize (the app must not also use them).
    pub fn consumes(&self, hand: usize) -> bool {
        self.dragging_hand() == Some(hand) || self.swallow[hand].iter().any(|s| *s)
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Begin a drag on `panel`'s `target` edge; `false` if one is already running.
    pub fn start(&mut self, now: f64, hand: usize, src: Source, panel: &WinPanel, target: &EdgeTarget) -> bool {
        if self.drag.is_some() || panel.mpp() <= 0.0 {
            return false;
        }
        self.pending = None;
        self.drag = Some(Drag {
            hand,
            src,
            key: panel.key.clone(),
            window: panel.window.clone(),
            edges: target.edges,
            start_px: Vec2::new(panel.source[2] as f32, panel.source[3] as f32),
            mpp: panel.mpp(),
            limits: target.limits,
            frame: Frame::of(panel),
            t0: now,
            start_laser: target.local,
            laser: target.local,
            held: true,
        });
        true
    }

    /// A trigger (`Select`) or firm grip event of a hand that `consumes`. Returns the action to run.
    pub fn button(&mut self, now: f64, hand: usize, src: Source, pressed: bool) -> Option<Action> {
        if !pressed && std::mem::take(&mut self.swallow[hand][slot(src)]) {
            return None;
        }
        let d = self.drag.as_mut().filter(|d| d.hand == hand)?;
        if pressed {
            if d.held {
                return None;
            }
            // Locked after a tap: the next press ends the drag and applies it.
            self.swallow[hand][slot(src)] = true;
            return self.finish(now);
        }
        if !d.held || d.src != src {
            return None;
        }
        if is_tap((now - d.t0) as f32, d.laser.distance(d.start_laser)) {
            d.held = false;
            return None;
        }
        self.finish(now)
    }

    /// New laser position for the dragging hand (`None` when the ray misses the plane: keep the last).
    pub fn laser(&mut self, laser: Option<Vec2>) {
        if let (Some(d), Some(l)) = (self.drag.as_mut(), laser) {
            d.laser = l;
        }
    }

    /// The dragging hand's ray in the window's original plane.
    pub fn laser_in_frame(&self, origin: Vec3, dir: Vec3) -> Option<Vec2> {
        self.drag.as_ref()?.frame.laser(origin, dir)
    }

    fn finish(&mut self, now: f64) -> Option<Action> {
        let d = self.drag.take()?;
        let p = d.preview()?;
        if p.size_px.distance(d.start_px) < 0.5 {
            return None;
        }
        self.pending = Some(Pending {
            key: d.key,
            start_px: d.start_px,
            target_px: p.size_px,
            preview: p,
            until: now + PENDING_TIMEOUT_SECS,
        });
        Some(Action::Apply { window: d.window, w: p.size_px.x as i32, h: p.size_px.y as i32 })
    }

    /// The requested size is shown by the layout itself now (a predicted slot): drop the pending border.
    pub fn settle(&mut self) {
        self.pending = None;
    }

    /// End without applying (overlay hidden, window gone).
    pub fn cancel(&mut self) {
        self.drag = None;
        self.pending = None;
        self.swallow = Default::default();
    }

    /// Per frame: drop a drag whose window vanished, and a pending border once the layout
    /// reports the requested size (or any other new size) or the timeout passes.
    pub fn update(&mut self, now: f64, panels: &[WinPanel]) {
        if self.drag.as_ref().is_some_and(|d| !panels.iter().any(|p| p.key == d.key)) {
            self.drag = None;
        }
        if let Some(p) = &self.pending {
            let cur = panels.iter().find(|w| w.key == p.key).map(|w| Vec2::new(w.source[2] as f32, w.source[3] as f32));
            let settled = cur.is_none_or(|c| c.abs_diff_eq(p.target_px, SIZE_EPS_PX) || !c.abs_diff_eq(p.start_px, SIZE_EPS_PX));
            if now >= p.until || settled {
                self.pending = None;
            }
        }
    }

    /// The border to draw instead of the window's own: the live preview, else the requested size.
    pub fn shown(&self) -> Option<Shown> {
        if let Some(d) = &self.drag {
            return Some(Shown { key: d.key.clone(), preview: d.preview()? });
        }
        self.pending.as_ref().map(|p| Shown { key: p.key.clone(), preview: p.preview })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::placement::WinPanel;
    use serde_json::json;

    fn panel() -> WinPanel {
        WinPanel {
            key: "k".into(),
            window: "win:1".into(),
            popup_of: None,
            instance: ember_proto::windows::WindowInstance::Tile,
            pos: Vec3::new(0.0, 1.5, -1.0),
            rot: Quat::IDENTITY,
            size: (1.0, 0.6),
            source: [0.0, 0.0, 1000.0, 600.0],
            radius_m: 0.0,
            curve_radius: 0.0,
            interactive: true,
        }
    }

    fn layout() -> Value {
        json!({"tiles": [
            {"id": "win:1", "limits": {"min": [320, 200], "max": [2000, 1200]}},
            {"id": "win:2", "limits": null}
        ], "pinned": []})
    }

    fn target(_: &WinPanel) -> EdgeTarget {
        let limits = limits_in_layout(&layout(), "win:1").unwrap();
        EdgeTarget { index: 0, edges: Edges { right: true, ..Default::default() }, local: Vec2::new(0.52, 0.0), size: Vec2::new(1.0, 0.6), limits }
    }

    #[test]
    fn limits_null_is_not_resizable() {
        assert!(limits_in_layout(&layout(), "win:1").is_some());
        assert!(limits_in_layout(&layout(), "win:2").is_none());
        assert!(limits_in_layout(&layout(), "win:9").is_none());
        let mut p = panel();
        p.window = "win:2".into();
        // Laser just past the right edge, in the panel plane (z = -1.0), pointing straight at it.
        let o = Vec3::new(0.55, 1.5, 0.0);
        assert!(edge_target(&[panel()], &layout(), o, Vec3::NEG_Z, |_| false).is_some());
        assert!(edge_target(&[p], &layout(), o, Vec3::NEG_Z, |_| false).is_none());
    }

    #[test]
    fn drag_and_release_applies() {
        let p = panel();
        let mut r = Resizer::default();
        assert!(r.start(0.0, 1, Source::Trigger, &p, &target(&p)));
        assert!(r.consumes(1) && !r.consumes(0));
        r.laser(Some(Vec2::new(0.7, 0.0))); // right edge 0.2 m further: +200 px
        assert_eq!(r.shown().unwrap().preview.size_px, Vec2::new(1200.0, 600.0));
        let a = r.button(2.0, 1, Source::Trigger, false);
        assert_eq!(a, Some(Action::Apply { window: "win:1".into(), w: 1200, h: 600 }));
        assert!(!r.is_dragging() && !r.consumes(1));
        // Border stays at the requested size until the layout reports it.
        assert!(r.shown().is_some());
        r.update(2.5, &[p.clone()]);
        assert!(r.shown().is_some());
        let mut bigger = p.clone();
        bigger.source[2] = 1200.0;
        r.update(2.6, &[bigger]);
        assert!(r.shown().is_none());
    }

    #[test]
    fn pending_times_out() {
        let p = panel();
        let mut r = Resizer::default();
        r.start(0.0, 0, Source::Grip, &p, &target(&p));
        r.laser(Some(Vec2::new(0.7, 0.0)));
        r.button(2.0, 0, Source::Grip, false);
        r.update(2.0 + PENDING_TIMEOUT_SECS + 0.01, &[p]);
        assert!(r.shown().is_none());
    }

    #[test]
    fn clamps_to_limits() {
        let p = panel();
        let mut r = Resizer::default();
        r.start(0.0, 0, Source::Trigger, &p, &target(&p));
        r.laser(Some(Vec2::new(5.0, 0.0)));
        assert_eq!(r.shown().unwrap().preview.size_px.x, 2000.0);
    }

    #[test]
    fn tap_locks_until_next_press() {
        let p = panel();
        let mut r = Resizer::default();
        r.start(0.0, 0, Source::Trigger, &p, &target(&p));
        // Released quickly without moving: locked, still dragging, no action.
        assert_eq!(r.button(0.1, 0, Source::Trigger, false), None);
        assert!(r.is_dragging());
        r.laser(Some(Vec2::new(0.6, 0.0)));
        // Next press applies; its release is swallowed.
        let a = r.button(3.0, 0, Source::Trigger, true);
        assert_eq!(a, Some(Action::Apply { window: "win:1".into(), w: 1100, h: 600 }));
        assert!(!r.is_dragging() && r.consumes(0));
        assert_eq!(r.button(3.1, 0, Source::Trigger, false), None);
        assert!(!r.consumes(0));
    }

    #[test]
    fn slow_or_far_release_is_not_a_tap() {
        let p = panel();
        let mut r = Resizer::default();
        r.start(0.0, 0, Source::Trigger, &p, &target(&p));
        r.laser(Some(Vec2::new(0.54, 0.0))); // 20 mm moved
        assert!(r.button(0.1, 0, Source::Trigger, false).is_some());
    }

    #[test]
    fn unchanged_size_sends_nothing_and_other_source_is_ignored() {
        let p = panel();
        let mut r = Resizer::default();
        r.start(0.0, 0, Source::Trigger, &p, &target(&p));
        assert_eq!(r.button(1.0, 0, Source::Grip, false), None);
        assert!(r.is_dragging());
        r.laser(Some(Vec2::new(0.5, 0.0)));
        assert_eq!(r.button(1.0, 0, Source::Trigger, false), None); // right edge back at 0.5 m: no change
        assert!(!r.is_dragging() && r.shown().is_none());
    }
}
