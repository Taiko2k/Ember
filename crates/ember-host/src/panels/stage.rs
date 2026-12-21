//! Window staging (FEATURES 2.24, 2.25): what is on screen for each window slot while the real
//! layout and the stream catch up with a request.
//!
//! * **Prediction.** Every VR-side command that changes the layout (window mode, show or hide a
//!   window, resize, pin, close) goes through [`Stage::note_command`], which asks
//!   `ember_layout::predict` for the layout the extension will report. Until the extension's layout
//!   matches (or corrects it), the host places the windows from the predicted layout.
//! * **Readiness.** Put each panel directly in its destination rectangle. Fade in
//!   only once a matching, unobstructed capture is available.

use std::collections::HashMap;

use ember_layout::predict::{self, Change, DropPreview, DropTarget};
use ember_layout::{ExtLayout, PinMode};
use ember_proto::windows::WindowInstance;
use serde_json::Value;

use super::placement::WinPanel;

/// Fade-in of a window that became ready.
pub const FADE_SECS: f32 = 0.08;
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
        "HideWindow" | "CloseWindow" => s(0).map(Change::Close),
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
    /// Receipt time of the stream copy, on the same monotonic clock as the bridge.
    pub received_us: u64,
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
    vis: HashMap<String, f32>,
    /// Dev switch (`EMBER_DEBUG_PLACEHOLDERS=1`): no window is ever ready, to look at the placeholders.
    pub debug_hold: bool,
}

fn tile_key(window: &str) -> String {
    format!("{window}|{:?}|", WindowInstance::Tile)
}

fn same_windows(a: &ExtLayout, b: &ExtLayout) -> bool {
    predict::same_tiles(a, b) && a.pinned.len() == b.pinned.len()
        && a.pinned.iter().zip(&b.pinned).all(|(x, y)| x.id == y.id && x.mode == y.mode && x.tile == y.tile)
}

fn sizes_match(a: &ExtLayout, b: &ExtLayout) -> bool {
    same_windows(a, b) && a.tiles.iter().zip(&b.tiles).all(|(x, y)| (x.width - y.width).abs() <= SIZE_TOL_PX && (x.height - y.height).abs() <= SIZE_TOL_PX)
}

impl Stage {
    /// The monitor size as opened (what the extension tiles from).
    pub fn base(&self) -> Option<[f32; 2]> {
        self.base
    }

    /// The default single-window slot at the current window scale (`mpp`, metres per px of the
    /// tiles; `None` for scale 1), the size a tile in the main slot has.
    pub fn main_slot_size(&self, mpp: Option<f32>) -> glam::Vec2 {
        let settings = super::placement::settings_for_mpp(self.base(), mpp);
        let gap = self.confirmed.as_ref().map_or(ember_layout::predict::TILE_GAP, ExtLayout::gap);
        // `main_slot_size` is the 1x slot: tiles are drawn at the window scale on top of it.
        settings.main_slot_size(gap) * (settings.mpp() / settings.base_mpp())
    }

    pub fn main_window(&self) -> Option<&str> {
        let layout = self.pending.as_ref().map(|p| &p.layout).or(self.confirmed.as_ref())?;
        predict::main_window(layout)
    }

    /// The extension's layout changed (call when its generation counter moves).
    pub fn set_layout(&mut self, epoch: u64, layout: ExtLayout, now: f64) {
        if epoch == self.epoch && self.confirmed.is_some() {
            return;
        }
        self.epoch = epoch;
        // Predictions are in logical pixels and expire with the coordinate system.
        if self.confirmed.as_ref().is_some_and(|old| old.scale() != layout.scale()) {
            self.pending = None;
            self.preview = None;
            self.grace_until = 0.0;
        }
        if !layout.open {
            self.base = None;
            self.grace_until = 0.0;
            self.pending = None;
            self.preview = None;
            self.vis.clear();
        } else if self.base.is_none() || layout.base_logical.is_some() {
            self.base = layout.initial_size().or(self.base);
        }
        if let Some(p) = &self.pending {
            // Matches, or the extension's final word (it had time to settle): the prediction is done.
            // A newly selected app can have a fixed size or client-side
            // minimum. Once its identity is confirmed the bridge knows its size.
            let switched = self.confirmed.as_ref().is_some_and(|old| !same_windows(old, &layout))
                && same_windows(&layout, &p.layout);
            if switched || sizes_match(&layout, &p.layout) || now - p.at >= CORRECT_AFTER_SECS {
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
    pub fn stream_ok(&self, stream: Option<(u32, u32)>) -> bool {
        let (Some((w, h)), Some(m)) = (stream, self.confirmed.as_ref().and_then(|c| c.monitor.as_ref())) else { return true };
        (w as f32 - m.width * m.scale).abs() <= SIZE_TOL_PX && (h as f32 - m.height * m.scale).abs() <= SIZE_TOL_PX
    }

    /// Use the current capture coordinates even while predicting a different slot.
    /// Never animate through a neighbour or expose a speculative monitor crop.
    pub fn process(&mut self, dt: f32, panels: &mut [WinPanel], ctx: &FrameCtx) -> StageOut {
        let mut out = StageOut::default();
        let stream_ok = self.stream_ok(ctx.stream);
        let held = self.preview.as_ref().map(|p| tile_key(&p.window));
        for p in panels.iter_mut() {
            let tile = p.instance == WindowInstance::Tile && p.popup_of.is_none();
            let preview = held.as_deref() == Some(&p.key);
            let mut safe = stream_ok && !preview;
            if let Some(layout) = &self.confirmed {
                let owner = p.popup_of.as_ref().unwrap_or(&p.window);
                safe &= !layout.blocked.contains(owner)
                    && ctx.received_us >= layout.capture_after.get(owner).copied().unwrap_or(0);
                let actual = if p.popup_of.is_some() {
                    layout.popups.iter().find(|t| t.id == p.window).map(|t| t.rect())
                } else {
                    layout.tiles.iter().find(|t| t.id == p.window).map(|t| t.rect())
                        .or_else(|| layout.pinned.iter().find(|t| t.id == p.window).map(|t| t.rect()))
                };
                if let Some(rect) = actual {
                    if tile {
                        let matched = (rect.w - p.source[2] as f32).abs() <= SIZE_TOL_PX
                            && (rect.h - p.source[3] as f32).abs() <= SIZE_TOL_PX;
                        if !matched && held.is_some() && !preview {
                            // Hovering a drop doesn't reconfigure GNOME. Fit each
                            // neighbour's live image within its proposed slot.
                            let scale = (p.size.0 / rect.w).min(p.size.1 / rect.h);
                            p.size = (rect.w * scale, rect.h * scale);
                        } else {
                            safe &= matched;
                        }
                    }
                    p.source = [rect.x as f64, rect.y as f64, rect.w as f64, rect.h as f64];
                } else {
                    safe = false;
                }
            }
            let alpha = if tile {
                let level = self.vis.entry(p.key.clone()).or_default();
                *level = if safe && !self.debug_hold && (ctx.has_frame)(&p.key) {
                    (*level + dt / FADE_SECS).min(1.0)
                } else {
                    0.0
                };
                *level
            } else if safe {
                1.0
            } else {
                0.0
            };
            if alpha <= 0.0 {
                p.interactive = false;
                if tile && !preview {
                    out.placeholders.push((p.key.clone(), p.window.clone()));
                }
            }
            out.alpha.insert(p.key.clone(), alpha);
        }
        self.vis.retain(|k, _| out.alpha.contains_key(k));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use glam::{Quat, Vec3};

    fn layout(ids: &[&str], mode: u32) -> ExtLayout {
        let n = ids.len();
        let (dw, dh) = predict::default_tile([1920.0, 1080.0], 16.0);
        let (rects, width, height) = predict::pack_tiles(&vec![(dw, dh); n], 16.0, 4096.0, dh);
        let tiles: Vec<Value> = ids
            .iter()
            .zip(rects)
            .map(|(id, r)| json!({"id": id, "x": r.x, "y": r.y, "width": r.w, "height": r.h, "limits": {"min": [320, 200], "max": [2400, 1500]}}))
            .collect();
        let _ = mode;
        serde_json::from_value(json!({"open": true, "view_open": true, "ready": true,
            "base_logical": [1920, 1080],
            "monitor": {"width": width.max(1920.0), "height": height, "scale": 2}, "row_height": height, "tiles": tiles}))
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
    fn unrelated_layout_does_not_bring_back_a_hidden_detached_window() {
        let mut stage = Stage::default();
        let mut current = layout(&["win:a"], 3);
        current.pinned = serde_json::from_value(json!([{
            "id": "win:b", "mode": "detached", "tile": false,
            "x": 1920, "y": 16, "width": 800, "height": 600
        }])).unwrap();
        stage.set_layout(1, current.clone(), 0.0);
        assert!(stage.note_command(1.0, "HideWindow", r#"["win:b"]"#));
        stage.set_layout(2, current.clone(), 1.01);
        assert!(stage.effective(1.01).unwrap().pinned.is_empty());
        current.pinned.clear();
        stage.set_layout(3, current, 1.02);
        assert!(stage.pending.is_none());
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
    fn switching_to_a_fixed_size_client_accepts_its_first_confirmed_slot() {
        let mut stage = Stage::default();
        stage.set_layout(1, layout(&["win:a"], 3), 0.0);
        stage.note_command(1.0, "ActivateItem", r#"["win:b"]"#);
        let mut fixed = layout(&["win:b"], 3);
        fixed.tiles[0].width = 700.0;
        fixed.tiles[0].limits = None;
        stage.set_layout(2, fixed, 1.01);
        assert_eq!(stage.effective(1.01).unwrap().tiles[0].width, 700.0);
        assert!(stage.pending.is_none());
    }

    #[test]
    fn a_stale_or_obstructed_crop_never_becomes_visible_on_a_timer() {
        let mut stage = Stage::default();
        let mut l = layout(&["a"], 3);
        l.capture_after.insert("a".into(), 200);
        let r = l.tiles[0].rect();
        let mut ps = vec![panel("a", [16.0, 16.0, r.w as f64, r.h as f64])];
        let mut ctx = FrameCtx { stream: Some((3840, 2160)), received_us: 199, has_frame: &|_| true };
        stage.set_layout(1, l.clone(), 0.0);
        assert_eq!(stage.process(2.0, &mut ps, &ctx).placeholders.len(), 1);
        ctx.received_us = 201;
        assert!(stage.process(0.01, &mut ps, &ctx).placeholders.is_empty());
        l.blocked.push("a".into());
        stage.set_layout(2, l, 0.1);
        for _ in 0..3 {
            assert_eq!(stage.process(2.0, &mut ps, &ctx).alpha[&ps[0].key], 0.0);
        }
        assert!(!ps[0].interactive);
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
        let out = s.process(0.016, &mut ps, &FrameCtx { received_us: 0, stream: Some((1000, 1000)), has_frame: &frame });
        assert_eq!(out.placeholders.len(), 1);
        assert!(!ps[0].interactive);
        // Stream at the monitor's size: ready, fading in.
        ps[0].interactive = true;
        let out = s.process(0.016, &mut ps, &FrameCtx { received_us: 0, stream: Some((3840, 2160)), has_frame: &frame });
        assert!(out.placeholders.is_empty());
        assert!(out.alpha[&ps[0].key] > 0.0 && out.alpha[&ps[0].key] < 1.0);
        // A slot that no window of the stream matches (predicted size): placeholder.
        let mut ps = vec![panel("a", [0.0, 0.0, slot[2] / 2.0, slot[3]])];
        let out = s.process(0.016, &mut ps, &FrameCtx { received_us: 0, stream: Some((3840, 2160)), has_frame: &frame });
        assert_eq!(out.placeholders.len(), 1);
        // No frame yet: placeholder as well.
        let mut ps = vec![panel("a", slot)];
        let none = |_: &str| false;
        let out = s.process(0.016, &mut ps, &FrameCtx { received_us: 0, stream: Some((3840, 2160)), has_frame: &none });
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
        s.process(0.016, &mut ps, &FrameCtx { received_us: 0, stream: Some((3840, 2160)), has_frame: &frame });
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
        let preview = s.effective(0.0).unwrap();
        assert_eq!(preview.tiles.len(), 2);
        let main = preview.tiles[0].rect();
        let mut panels = [panel("a", [main.x as f64, main.y as f64, main.w as f64, main.h as f64])];
        let slot = panels[0].size;
        let ctx = FrameCtx { stream: Some((3840, 2160)), received_us: 0, has_frame: &|_| true };
        let out = s.process(0.1, &mut panels, &ctx);
        assert!(out.placeholders.is_empty());
        assert!(panels[0].size.0 <= slot.0 && panels[0].size.1 <= slot.1);
        assert_eq!(panels[0].source[2], 1888.0);
        s.set_preview(None);
        assert!(s.effective(0.0).is_none());
    }
}
