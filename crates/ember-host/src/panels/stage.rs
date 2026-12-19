//! Window staging (FEATURES 2.24, 2.25): what is on screen for each window slot while the real
//! layout and the stream catch up with a request.
//!
//! * **Prediction.** Every VR-side command that changes the layout (window mode, show or hide a
//!   window, resize, pin, close) goes through [`Stage::note_command`], which asks
//!   `ember_layout::predict` for the layout the extension will report. Until the extension's layout
//!   matches (or corrects it), the host places the windows from the predicted layout.
//! * **Slide.** A slot whose layout rect changed glides to its new place in
//!   [`SLIDE_SECS`], in the anchor's frame so moving the dashboard never lags.
//! * **Readiness.** A window is drawn only when a frame of the stream holds it at its slot's size
//!   (within [`SIZE_TOL_PX`]) and its image exists; otherwise the slot shows a placeholder
//!   (border + symbol) and the window fades in once it is ready, or after [`READY_TIMEOUT_SECS`]
//!   anyway.

use std::collections::HashMap;

use ember_layout::predict::{self, Change, DropPreview, DropTarget};
use ember_layout::{ExtLayout, PinMode};
use ember_proto::windows::WindowInstance;
use glam::{Quat, Vec3};
use serde_json::Value;

use super::placement::WinPanel;

/// Slide of a slot to its new place.
pub const SLIDE_SECS: f64 = 0.15;
/// Fade-in of a window that became ready.
pub const FADE_SECS: f32 = 0.15;
/// Show a window anyway after this long not ready.
pub const READY_TIMEOUT_SECS: f64 = 1.5;
/// Largest size difference (logical px) between a window and its slot that still counts as a match.
pub const SIZE_TOL_PX: f32 = 4.0;
/// A prediction nobody confirmed is dropped after this long.
pub const PREDICTION_TIMEOUT_SECS: f64 = 1.2;
/// A layout that disagrees with the prediction but arrives this long after the request is taken as
/// the extension's final word.
pub const CORRECT_AFTER_SECS: f64 = 0.6;
/// The host keeps placing from the confirmed layout this long after a prediction ends, so the
/// module's own (one frame later) placement takes over without a jump.
pub const GRACE_SECS: f64 = 0.35;

// ---------------------------------------------------------------- commands

/// The layout change a bridge command asks for, if any.
pub fn parse_change(method: &str, args_json: &str) -> Option<Change> {
    let a: Vec<Value> = serde_json::from_str(args_json).ok()?;
    let s = |i: usize| a.get(i).and_then(Value::as_str).map(str::to_owned);
    match method {
        "LockWindow" => Some(Change::Lock { id: s(0)?, slot: a.get(1)?.as_i64()? as i32 }),
        "ActivateItem" => s(0).filter(|i| i.starts_with("win:")).map(Change::Toggle),
        "HideAll" => Some(Change::HideAll),
        "CloseWindow" => s(0).map(Change::Close),
        "ResizeWindow" => Some(Change::Resize { id: s(0)?, w: a.get(1)?.as_f64()? as f32, h: a.get(2)?.as_f64()? as f32 }),
        "SetPin" => {
            let mode = match a.get(1) {
                Some(Value::String(m)) => match m.as_str() {
                    "left" => Some(PinMode::Left),
                    "right" => Some(PinMode::Right),
                    "detached" => Some(PinMode::Detached),
                    "" => None,
                    _ => return None,
                },
                _ => None,
            };
            Some(Change::Pin { id: s(0)?, mode })
        }
        _ => None,
    }
}

// ---------------------------------------------------------------- slide

/// A slot's pose in the anchor's frame.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Local {
    pos: Vec3,
    rot: Quat,
    size: (f32, f32),
}

fn ease_out(t: f64) -> f32 {
    let t = t.clamp(0.0, 1.0) as f32;
    1.0 - (1.0 - t) * (1.0 - t)
}

/// One slot's slide: the displayed pose is the target plus an offset that decays to zero.
#[derive(Clone, Debug)]
struct Slide {
    /// The layout rect the slot was last placed from; a change starts a slide.
    sig: [f64; 4],
    target: Local,
    off_pos: Vec3,
    off_rot: Quat,
    off_size: (f32, f32),
    t0: f64,
}

impl Slide {
    fn new(sig: [f64; 4], target: Local) -> Self {
        Self { sig, target, off_pos: Vec3::ZERO, off_rot: Quat::IDENTITY, off_size: (0.0, 0.0), t0: f64::NEG_INFINITY }
    }

    fn remaining(&self, now: f64) -> f32 {
        1.0 - ease_out((now - self.t0) / SLIDE_SECS)
    }

    fn displayed_at(&self, now: f64, target: &Local) -> Local {
        let k = self.remaining(now);
        Local {
            pos: target.pos + self.off_pos * k,
            rot: Quat::IDENTITY.slerp(self.off_rot, k) * target.rot,
            size: (target.size.0 + self.off_size.0 * k, target.size.1 + self.off_size.1 * k),
        }
    }

    /// The slot is now placed from `sig` / `target`; slides from where it is shown if the rect changed.
    fn set(&mut self, now: f64, sig: [f64; 4], target: Local) -> Local {
        if sig != self.sig {
            let shown = self.displayed_at(now, &self.target);
            self.off_pos = shown.pos - target.pos;
            self.off_rot = shown.rot * target.rot.inverse();
            self.off_size = (shown.size.0 - target.size.0, shown.size.1 - target.size.1);
            self.t0 = now;
            self.sig = sig;
        }
        self.target = target;
        self.displayed_at(now, &target)
    }
}

// ---------------------------------------------------------------- visibility

/// Per-window readiness: instant hide, fade in when ready, show anyway after the timeout.
#[derive(Clone, Debug, Default)]
pub struct Vis {
    alpha: f32,
    not_ready_since: Option<f64>,
    forced: bool,
}

impl Vis {
    /// Returns the window's opacity (0 = not drawn).
    pub fn step(&mut self, now: f64, dt: f32, ready: bool, may_force: bool) -> f32 {
        if ready {
            self.not_ready_since = None;
            self.forced = false;
        } else {
            let since = *self.not_ready_since.get_or_insert(now);
            if may_force && now - since >= READY_TIMEOUT_SECS {
                self.forced = true;
            }
        }
        if ready || self.forced {
            self.alpha = (self.alpha + dt / FADE_SECS).min(1.0);
        } else {
            self.alpha = 0.0;
        }
        self.alpha
    }

}

// ---------------------------------------------------------------- stage

struct Pending {
    layout: ExtLayout,
    at: f64,
}

/// What the app needs to draw this frame.
#[derive(Default)]
pub struct StageOut {
    /// Opacity of every tile window (1 when missing).
    pub alpha: HashMap<String, f32>,
    /// Slots drawn as a placeholder: (panel key, window id).
    pub placeholders: Vec<(String, String)>,
}

pub struct FrameCtx<'a> {
    /// Stream size in physical px, when there is a stream.
    pub stream: Option<(u32, u32)>,
    /// Whether the window's surface has an image yet.
    pub has_frame: &'a dyn Fn(&str) -> bool,
}

#[derive(Default)]
pub struct Stage {
    confirmed: Option<ExtLayout>,
    epoch: u64,
    base: Option<[f32; 2]>,
    pending: Option<Pending>,
    grace_until: f64,
    preview: Option<DropPreview>,
    slides: HashMap<String, Slide>,
    vis: HashMap<String, Vis>,
    /// Dev switch (`EMBER_DEBUG_PLACEHOLDERS=1`): no window is ever ready, to look at the placeholders.
    pub debug_hold: bool,
}

fn tile_key(window: &str) -> String {
    format!("{window}|{:?}|", WindowInstance::Tile)
}

fn sizes_match(a: &ExtLayout, b: &ExtLayout) -> bool {
    predict::same_tiles(a, b) && a.tiles.iter().zip(&b.tiles).all(|(x, y)| (x.width - y.width).abs() <= SIZE_TOL_PX && (x.height - y.height).abs() <= SIZE_TOL_PX)
}

impl Stage {
    /// The monitor size as opened (what the extension tiles from).
    pub fn base(&self) -> Option<[f32; 2]> {
        self.base
    }

    /// The extension's layout changed (call when its generation counter moves).
    pub fn set_layout(&mut self, epoch: u64, layout: ExtLayout, now: f64) {
        if epoch == self.epoch && self.confirmed.is_some() {
            return;
        }
        self.epoch = epoch;
        if !layout.open {
            self.base = None;
        } else if self.base.is_none() && layout.ready && layout.tiles.len() <= 1 {
            self.base = layout.monitor.as_ref().filter(|m| m.width > 0.0 && m.height > 0.0).map(|m| [m.width, m.height]);
        }
        if let Some(p) = &self.pending {
            // Matches, or the extension's final word (it had time to settle): the prediction is done.
            if sizes_match(&layout, &p.layout) || now - p.at >= CORRECT_AFTER_SECS {
                self.pending = None;
                self.grace_until = now + GRACE_SECS;
            }
        }
        self.confirmed = Some(layout);
    }

    /// A bridge command is about to be sent: predict its effect.
    /// Returns whether a layout was predicted.
    pub fn note_command(&mut self, now: f64, method: &str, args_json: &str) -> bool {
        let Some(change) = parse_change(method, args_json) else { return false };
        let Some(base) = self.base else { return false };
        let from = self.pending.as_ref().map(|p| &p.layout).or(self.confirmed.as_ref());
        let Some(next) = from.and_then(|l| predict::predict(l, base, &change)) else { return false };
        log::debug!("[stage] predicted {change:?}: {} tile(s)", next.layout.tiles.len());
        self.pending = Some(Pending { layout: next.layout, at: now });
        self.preview = None;
        true
    }

    /// Drop preview (FEATURES 2.25): the layout after dropping `window` on the main or the side
    /// slot, or none.
    pub fn set_preview(&mut self, drop: Option<(&str, DropTarget)>) {
        self.preview = match (drop, self.base, self.confirmed.as_ref()) {
            (Some((w, target)), Some(base), Some(l)) => {
                let from = self.pending.as_ref().map(|p| &p.layout).unwrap_or(l);
                predict::preview_drop(from, base, w, target)
            }
            _ => None,
        };
    }

    /// The drop preview: the panel key of the incoming slot and whether it replaces a window.
    pub fn preview(&self) -> Option<(String, bool)> {
        self.preview.as_ref().map(|p| (tile_key(&p.window), p.replaces))
    }

    pub fn tick(&mut self, now: f64) {
        if self.pending.as_ref().is_some_and(|p| now - p.at >= PREDICTION_TIMEOUT_SECS) {
            self.pending = None;
            self.grace_until = now + GRACE_SECS;
        }
    }

    /// The layout to place windows from instead of the module's, while one is predicted.
    pub fn effective(&self, now: f64) -> Option<&ExtLayout> {
        if let Some(p) = &self.preview {
            return Some(&p.layout);
        }
        if let Some(p) = &self.pending {
            return Some(&p.layout);
        }
        if now < self.grace_until {
            return self.confirmed.as_ref();
        }
        None
    }

    /// Whether the stream is at the monitor's size (not mid-renegotiation).
    fn stream_ok(&self, stream: Option<(u32, u32)>) -> bool {
        let (Some((w, h)), Some(m)) = (stream, self.confirmed.as_ref().and_then(|c| c.monitor.as_ref())) else { return true };
        (w as f32 - m.width * m.scale).abs() <= SIZE_TOL_PX && (h as f32 - m.height * m.scale).abs() <= SIZE_TOL_PX
    }

    /// Per frame, after the panels are resolved: slides tiles to their layout rects, decides which
    /// windows are ready (cropping them from where the stream really holds them) and fades them.
    pub fn process(&mut self, now: f64, dt: f32, anchor: Option<(Vec3, Quat)>, panels: &mut [WinPanel], ctx: &FrameCtx) -> StageOut {
        let mut out = StageOut::default();
        let mut keys: Vec<String> = Vec::new();
        let (apos, arot) = anchor.unwrap_or((Vec3::ZERO, Quat::IDENTITY));
        let inv = arot.inverse();
        let stream_ok = self.stream_ok(ctx.stream);
        let held = self.preview.as_ref().map(|p| tile_key(&p.window));
        for i in 0..panels.len() {
            if panels[i].instance != WindowInstance::Tile {
                continue;
            }
            // ---- slide (the layout rect is the key: anchor motion never restarts it)
            let p = &mut panels[i];
            let target = Local { pos: inv * (p.pos - apos), rot: inv * p.rot, size: p.size };
            let sig = p.source;
            let slide = self.slides.entry(p.key.clone()).or_insert_with(|| Slide::new(sig, target));
            let shown = slide.set(now, sig, target);
            p.pos = apos + arot * shown.pos;
            p.rot = arot * shown.rot;
            p.size = shown.size;
            keys.push(p.key.clone());
        }
        // ---- readiness (tiles only: popups, docks and detached windows keep their own rules)
        self.slides.retain(|k, _| keys.contains(k));
        for i in 0..panels.len() {
            let p = &mut panels[i];
            if p.instance != WindowInstance::Tile || p.popup_of.is_some() {
                continue;
            }
            let slot = p.source;
            let actual = self.actual_for(&p.window, p.instance);
            let is_held = held.as_deref() == Some(p.key.as_str());
            let matched = match (&self.confirmed, actual) {
                (None, _) => true,
                (Some(_), Some(a)) => (a[2] - slot[2]).abs() <= SIZE_TOL_PX as f64 && (a[3] - slot[3]).abs() <= SIZE_TOL_PX as f64,
                (Some(_), None) => false,
            };
            let hold = is_held || self.debug_hold;
            let ready = !hold && matched && stream_ok && (ctx.has_frame)(&p.key);
            let v = self.vis.entry(p.key.clone()).or_default();
            let alpha = v.step(now, dt, ready, !hold);
            if ready {
                // Crop the window where the stream holds it; the slot only says where it is shown.
                if let Some(a) = actual {
                    p.source = a;
                }
            }
            if alpha <= 0.0 {
                p.interactive = false;
                out.placeholders.push((p.key.clone(), p.window.clone()));
            }
            out.alpha.insert(p.key.clone(), alpha);
        }
        let keep: Vec<&str> = panels.iter().map(|p| p.key.as_str()).collect();
        self.vis.retain(|k, _| keep.contains(&k.as_str()));
        out
    }

    fn actual_for(&self, window: &str, instance: WindowInstance) -> Option<[f64; 4]> {
        let c = self.confirmed.as_ref()?;
        let r = match instance {
            WindowInstance::Tile => c.tiles.iter().find(|t| t.id == window).map(|t| t.rect()).or_else(|| c.pinned.iter().find(|t| t.id == window).map(|t| t.rect())),
            _ => c.pinned.iter().find(|t| t.id == window).map(|t| t.rect()),
        }?;
        Some([r.x as f64, r.y as f64, r.w as f64, r.h as f64])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn layout(ids: &[&str], mode: u32) -> ExtLayout {
        let n = ids.len();
        let (dw, dh) = predict::default_tile([1920.0, 1080.0], 2.0, n);
        let width = if n <= 1 { 1920.0 } else if n == 2 { 2400.0 } else { 3840.0 };
        let total = dw * n as f32 + 16.0 * (n as f32 - 1.0).max(0.0);
        let x0 = ((width - total) / 2.0).floor();
        let tiles: Vec<Value> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| json!({"id": id, "x": x0 + i as f32 * (dw + 16.0), "y": 16, "width": dw, "height": dh, "limits": {"min": [320, 200], "max": [2400, 1500]}}))
            .collect();
        let _ = mode;
        serde_json::from_value(json!({"open": true, "view_open": true, "ready": true,
            "monitor": {"width": width, "height": 1080, "scale": 2}, "row_height": 1080, "tiles": tiles}))
        .unwrap()
    }

    fn panel(window: &str, source: [f64; 4]) -> WinPanel {
        WinPanel {
            key: tile_key(window),
            window: window.into(),
            popup_of: None,
            instance: WindowInstance::Tile,
            pos: Vec3::new(source[0] as f32 * 0.001, 1.5, -1.0),
            rot: Quat::IDENTITY,
            size: (source[2] as f32 * 0.001, source[3] as f32 * 0.001),
            source,
            radius_m: 0.0,
            curve_radius: 0.0,
            interactive: true,
        }
    }

    #[test]
    fn commands_parse() {
        assert_eq!(parse_change("LockWindow", r#"["win:3", -1]"#), Some(Change::Lock { id: "win:3".into(), slot: -1 }));
        assert_eq!(parse_change("LockWindow", r#"["win:3"]"#), None);
        assert_eq!(parse_change("ActivateItem", r#"["win:3"]"#), Some(Change::Toggle("win:3".into())));
        assert_eq!(parse_change("ActivateItem", r#"["app:x.desktop"]"#), None);
        assert_eq!(parse_change("ResizeWindow", r#"["win:1", 800, 600]"#), Some(Change::Resize { id: "win:1".into(), w: 800.0, h: 600.0 }));
        assert_eq!(parse_change("SetPin", r#"["win:1", "detached"]"#), Some(Change::Pin { id: "win:1".into(), mode: Some(PinMode::Detached) }));
        assert_eq!(parse_change("SetPin", r#"["win:1", null]"#), Some(Change::Pin { id: "win:1".into(), mode: None }));
        assert_eq!(parse_change("SetPin", r#"["win:1", ""]"#), Some(Change::Pin { id: "win:1".into(), mode: None }));
        assert_eq!(parse_change("SetPin", r#"["win:1", "nope"]"#), None);
        assert_eq!(parse_change("Key", "[1, true]"), None);
    }

    #[test]
    fn prediction_lives_until_the_layout_matches() {
        let mut s = Stage::default();
        s.set_layout(1, layout(&["a"], 3), 0.0);
        assert!(s.base().is_some());
        assert!(s.effective(0.0).is_none());
        s.note_command(1.0, "ActivateItem", r#"["win:b"]"#);
        assert_eq!(s.effective(1.0).unwrap().tiles[0].id, "win:b", "b replaces the main window");
        s.set_layout(2, layout(&["a"], 3), 1.1); // an unrelated early layout: still predicting
        assert_eq!(s.effective(1.1).unwrap().tiles[0].id, "win:b");
        s.set_layout(3, layout(&["a"], 3), 1.7); // a late disagreement is the extension's word
        assert!(s.effective(1.7).is_some(), "grace keeps the host placement");
        assert!(s.effective(2.5).is_none());
        // Timeout without any layout.
        s.note_command(3.0, "HideAll", "[]");
        assert!(s.effective(3.5).is_some());
        s.tick(4.3);
        assert!(s.effective(4.3).is_some(), "grace");
        assert!(s.effective(5.0).is_none());
    }

    #[test]
    fn matching_layout_confirms_at_once() {
        let mut s = Stage::default();
        s.set_layout(1, layout(&["a"], 3), 0.0);
        s.note_command(1.0, "ActivateItem", r#"["win:b"]"#);
        s.set_layout(2, layout(&["win:b"], 3), 1.1);
        assert!(s.pending.is_none());
    }

    #[test]
    fn slides_follow_the_layout_not_the_anchor() {
        let mut slide = Slide::new([0.0; 4], Local { pos: Vec3::ZERO, rot: Quat::IDENTITY, size: (1.0, 0.5) });
        let t = |x: f32| Local { pos: Vec3::new(x, 0.0, 0.0), rot: Quat::IDENTITY, size: (1.0, 0.5) };
        // Same rect, new target (the anchor moved): follows exactly.
        assert_eq!(slide.set(0.0, [0.0; 4], t(0.3)).pos.x, 0.3);
        // A new rect: starts where it was shown and arrives after SLIDE_SECS.
        let start = slide.set(1.0, [1.0; 4], t(0.5));
        assert!((start.pos.x - 0.3).abs() < 1e-6);
        let mid = slide.set(1.0 + SLIDE_SECS / 2.0, [1.0; 4], t(0.5));
        assert!(mid.pos.x > 0.3 && mid.pos.x < 0.5);
        let end = slide.set(1.0 + SLIDE_SECS, [1.0; 4], t(0.5));
        assert!((end.pos.x - 0.5).abs() < 1e-6);
        // A retarget mid-slide continues from the shown pose (no jump).
        let a = slide.set(2.0, [2.0; 4], t(1.0));
        let b = slide.set(2.0 + SLIDE_SECS / 3.0, [3.0; 4], t(0.0));
        assert!(a.pos.x <= 0.5 + 1e-6 && b.pos.x > 0.4 && b.pos.x < 0.9, "{}", b.pos.x);
    }

    #[test]
    fn vis_hides_fades_and_times_out() {
        let mut v = Vis::default();
        assert_eq!(v.step(0.0, 0.016, false, true), 0.0);
        assert_eq!(v.step(1.0, 0.016, false, true), 0.0);
        assert!(v.step(1.5, 0.016, false, true) > 0.0, "shown anyway after the timeout");
        let mut v = Vis::default();
        let a = v.step(0.0, 0.05, true, true);
        assert!(a > 0.0 && a < 1.0);
        for i in 0..4 {
            v.step(0.1 + i as f64 * 0.05, 0.05, true, true);
        }
        assert_eq!(v.step(0.5, 0.05, true, true), 1.0);
        assert_eq!(v.step(0.55, 0.05, false, true), 0.0, "hidden at once when it stops being ready");
        // A held preview slot is never forced.
        let mut v = Vis::default();
        assert_eq!(v.step(0.0, 0.0, false, false), 0.0);
        assert_eq!(v.step(9.0, 0.0, false, false), 0.0);
    }

    #[test]
    fn windows_wait_for_the_stream_and_their_size() {
        let mut s = Stage::default();
        let l = layout(&["a"], 3);
        let rect = l.tiles[0].rect();
        s.set_layout(1, l, 0.0);
        let slot = [rect.x as f64, rect.y as f64, rect.w as f64, rect.h as f64];
        let frame = |_: &str| true;
        let mut ps = vec![panel("a", slot)];
        // Stream still at the old size (mid-renegotiation): a placeholder.
        let out = s.process(0.0, 0.016, None, &mut ps, &FrameCtx { stream: Some((1000, 1000)), has_frame: &frame });
        assert_eq!(out.placeholders.len(), 1);
        assert!(!ps[0].interactive);
        // Stream at the monitor's size: ready, fading in.
        ps[0].interactive = true;
        let out = s.process(0.1, 0.016, None, &mut ps, &FrameCtx { stream: Some((3840, 2160)), has_frame: &frame });
        assert!(out.placeholders.is_empty());
        assert!(out.alpha[&ps[0].key] > 0.0 && out.alpha[&ps[0].key] < 1.0);
        // A slot that no window of the stream matches (predicted size): placeholder.
        let mut ps = vec![panel("a", [0.0, 0.0, slot[2] / 2.0, slot[3]])];
        let out = s.process(0.2, 0.016, None, &mut ps, &FrameCtx { stream: Some((3840, 2160)), has_frame: &frame });
        assert_eq!(out.placeholders.len(), 1);
        // No frame yet: placeholder as well.
        let mut ps = vec![panel("a", slot)];
        let none = |_: &str| false;
        let out = s.process(0.3, 0.016, None, &mut ps, &FrameCtx { stream: Some((3840, 2160)), has_frame: &none });
        assert_eq!(out.placeholders.len(), 1);
    }

    #[test]
    fn ready_windows_are_cropped_where_the_stream_holds_them() {
        let mut s = Stage::default();
        let l = layout(&["a"], 3);
        let r = l.tiles[0].rect();
        s.set_layout(1, l, 0.0);
        // The slot is somewhere else (predicted), same size: ready, cropped from the real rect.
        let mut ps = vec![panel("a", [500.0, 40.0, r.w as f64, r.h as f64])];
        let frame = |_: &str| true;
        s.process(0.0, 0.016, None, &mut ps, &FrameCtx { stream: Some((3840, 2160)), has_frame: &frame });
        assert_eq!(ps[0].source, [r.x as f64, r.y as f64, r.w as f64, r.h as f64]);
    }

    #[test]
    fn preview_marks_the_incoming_slot() {
        let mut s = Stage::default();
        let mut l = layout(&["a"], 3);
        l.pinned = serde_json::from_value(json!([{"id": "d", "mode": "detached", "tile": false, "x": 16, "y": 1080, "width": 800, "height": 600}])).unwrap();
        s.set_layout(1, l, 0.0);
        s.set_preview(Some(("d", DropTarget::Side)));
        let (key, replaces) = s.preview().unwrap();
        assert_eq!(key, tile_key("d"));
        assert!(!replaces);
        assert_eq!(s.effective(0.0).unwrap().tiles.len(), 2);
        s.set_preview(None);
        assert!(s.effective(0.0).is_none());
    }
}
