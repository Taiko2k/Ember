//! Window staging (FEATURES 2.24, 2.25): what is on screen for each window slot while the real
//! layout and the stream catch up with a request.
//!
//! * **Prediction.** Every VR-side command that changes the layout (window mode, show or hide a
//!   window, resize, pin, close) goes through [`Stage::note_command`], which asks
//!   `underworld_layout::predict` for the layout the extension will report. Until the extension's layout
//!   matches (or corrects it), the host places the windows from the predicted layout.
//! * **Readiness.** Put each panel directly in its destination rectangle. Fade in
//!   only once there is a picture of the window at its size.

use std::collections::HashMap;

use underworld_layout::predict::{self, Change, DropPreview, DropTarget};
use underworld_layout::{ExtLayout, PinMode};
use underworld_proto::windows::WindowInstance;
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

/// A request the extension has not answered yet.
struct Pending {
    change: Change,
    /// The layout after it (and after the requests before it).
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
    /// Whether there is a picture of the panel's window now.
    pub captured: &'a dyn Fn(&WinPanel) -> bool,
    /// Whether the window's surface has an image yet.
    pub has_frame: &'a dyn Fn(&str) -> bool,
}

#[derive(Default)]
pub struct Stage {
    confirmed: Option<ExtLayout>,
    epoch: u64,
    base: Option<[f32; 2]>,
    /// In the order they were sent. Each builds on the one before.
    pending: Vec<Pending>,
    grace_until: f64,
    preview: Option<DropPreview>,
    vis: HashMap<String, f32>,
    /// Dev switch (`UNDERWORLD_DEBUG_PLACEHOLDERS=1`): no window is ever ready, to look at the placeholders.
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
        let gap = self.confirmed.as_ref().map_or(underworld_layout::predict::TILE_GAP, ExtLayout::gap);
        // `main_slot_size` is the 1x slot: tiles are drawn at the window scale on top of it.
        settings.main_slot_size(gap) * (settings.mpp() / settings.base_mpp())
    }

    pub fn main_window(&self) -> Option<&str> {
        predict::main_window(self.expected()?)
    }

    /// The layout once everything asked for has happened.
    fn expected(&self) -> Option<&ExtLayout> {
        self.pending.last().map(|p| &p.layout).or(self.confirmed.as_ref())
    }

    /// The slot `window` is in, or was carried out of (0 = main, n = the n-th side slot).
    pub fn origin(&self, window: &str) -> Option<i32> {
        let layout = self.expected()?;
        predict::slot_of(layout, window)
            .or_else(|| layout.pinned.iter().find(|p| p.id == window).and_then(|p| p.from))
    }

    /// Forgets the first `n` requests and works out the rest again from `layout`, so that a
    /// wrong prediction never carries over into the next ones.
    fn replay(&mut self, n: usize, layout: &ExtLayout, now: f64) {
        self.pending.drain(..n);
        let mut from = layout.clone();
        let base = self.base;
        self.pending.retain_mut(|p| {
            let Some(next) = base.and_then(|b| predict::predict(&from, b, &p.change)) else { return false };
            p.layout = next.layout;
            from = p.layout.clone();
            true
        });
        if self.pending.is_empty() {
            self.grace_until = now + GRACE_SECS;
        }
    }

    /// The extension's layout changed (call when its generation counter moves).
    pub fn set_layout(&mut self, epoch: u64, layout: ExtLayout, now: f64) {
        if epoch == self.epoch && self.confirmed.is_some() {
            return;
        }
        self.epoch = epoch;
        // Predictions are in logical pixels and expire with the coordinate system.
        if self.confirmed.as_ref().is_some_and(|old| old.scale() != layout.scale()) {
            self.pending.clear();
            self.preview = None;
            self.grace_until = 0.0;
        }
        if !layout.open {
            self.base = None;
            self.grace_until = 0.0;
            self.pending.clear();
            self.preview = None;
            self.vis.clear();
        } else if self.base.is_none() || layout.base_logical.is_some() {
            self.base = layout.initial_size().or(self.base);
        }
        if !self.pending.is_empty() {
            // A newly selected app can have a fixed size or client-side
            // minimum. Once its identity is confirmed the bridge knows its size.
            let switched = self.confirmed.as_ref().is_some_and(|old| !same_windows(old, &layout));
            let answered = self.pending.iter().position(|p| sizes_match(&layout, &p.layout) || (switched && same_windows(&layout, &p.layout)));
            let done = match answered {
                Some(i) => i + 1,
                // Other windows moved than predicted: that is the extension's answer.
                None if switched => 1,
                // It had time to settle: its final word.
                None => self.pending.iter().take_while(|p| now - p.at >= CORRECT_AFTER_SECS).count(),
            };
            if done > 0 {
                self.replay(done, &layout, now);
            }
        }
        self.confirmed = Some(layout);
    }

    /// A bridge command is about to be sent: predict its effect.
    /// Returns whether a layout was predicted.
    pub fn note_command(&mut self, now: f64, method: &str, args_json: &str) -> bool {
        let Some(change) = parse_change(method, args_json) else { return false };
        let Some(base) = self.base else { return false };
        let Some(next) = self.expected().and_then(|l| predict::predict(l, base, &change)) else { return false };
        log::debug!("[stage] predicted {change:?}: {} tile(s)", next.layout.tiles.len());
        self.pending.push(Pending { change, layout: next.layout, at: now });
        self.preview = None;
        true
    }

    /// Drop preview (FEATURES 2.25): the layout after dropping `window` on the main or the side
    /// slot, or none.
    pub fn set_preview(&mut self, drop: Option<(&str, DropTarget)>) {
        self.preview = match (drop, self.base, self.expected()) {
            (Some((w, target)), Some(base), Some(from)) => predict::preview_drop(from, base, w, target),
            _ => None,
        };
    }

    /// The drop preview: the panel key of the incoming slot and whether another window is there now.
    pub fn preview(&self) -> Option<(String, bool)> {
        self.preview.as_ref().map(|p| (tile_key(&p.window), p.occupied))
    }

    pub fn tick(&mut self, now: f64) {
        let late = self.pending.iter().take_while(|p| now - p.at >= PREDICTION_TIMEOUT_SECS).count();
        if late > 0 && let Some(layout) = self.confirmed.clone() {
            self.replay(late, &layout, now);
        }
    }

    /// The layout to place windows from instead of the module's, while one is predicted.
    pub fn effective(&self, now: f64) -> Option<&ExtLayout> {
        if let Some(p) = &self.preview {
            return Some(&p.layout);
        }
        if let Some(p) = self.pending.last() {
            return Some(&p.layout);
        }
        if now < self.grace_until {
            return self.confirmed.as_ref();
        }
        None
    }

    /// The extension's last layout.
    pub fn confirmed(&self) -> Option<&ExtLayout> {
        self.confirmed.as_ref()
    }

    /// Decides which windows can be seen. Input goes to the window's current place even while a
    /// different slot is predicted.
    pub fn process(&mut self, dt: f32, panels: &mut [WinPanel], ctx: &FrameCtx) -> StageOut {
        let mut out = StageOut::default();
        let held = self.preview.as_ref().map(|p| tile_key(&p.window));
        for p in panels.iter_mut() {
            let tile = p.instance == WindowInstance::Tile && p.popup_of.is_none();
            let preview = held.as_deref() == Some(&p.key);
            let mut safe = !preview;
            if let Some(layout) = &self.confirmed {
                let owner = p.popup_of.as_ref().unwrap_or(&p.window);
                safe &= !layout.blocked.contains(owner);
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
            safe &= (ctx.captured)(p);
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
        assert!(stage.pending.is_empty());
    }

    /// `main` (may be empty) and side windows, as the extension reports them.
    fn row(main: &str, sides: &[&str], pinned: Value) -> ExtLayout {
        let ids: Vec<&str> = Some(main).filter(|m| !m.is_empty()).into_iter().chain(sides.iter().copied()).collect();
        let mut l = layout(&ids, 3);
        for t in &mut l.tiles {
            t.locked = t.id != main;
        }
        l.pinned = serde_json::from_value(pinned).unwrap();
        l
    }

    fn shown(s: &Stage, now: f64) -> Vec<String> {
        s.effective(now).or(s.confirmed()).unwrap().tiles.iter().map(|t| t.id.clone()).collect()
    }

    #[test]
    fn a_wrong_prediction_ends_with_the_extensions_answer() {
        // An extension that sends the main window away where a swap is predicted.
        let mut s = Stage::default();
        s.set_layout(1, row("win:a", &["win:b"], json!([])), 0.0);
        s.note_command(1.0, "LockWindow", r#"["win:b", 0]"#);
        assert_eq!(shown(&s, 1.0), ["win:b", "win:a"]);
        s.set_layout(2, row("win:b", &[], json!([])), 1.01);
        assert_eq!(shown(&s, 1.01), ["win:b"]);
        // The next request builds on what is really there.
        s.note_command(1.1, "ActivateItem", r#"["win:a"]"#);
        assert_eq!(shown(&s, 1.1), ["win:a"]);
    }

    #[test]
    fn quick_requests_are_confirmed_one_by_one() {
        let held = |from: i32| json!([{"id": "win:b", "mode": "detached", "from": from, "x": 0, "y": 0, "width": 1888, "height": 1048}]);
        let mut s = Stage::default();
        s.set_layout(1, row("win:a", &["win:b", "win:c"], json!([])), 0.0);
        s.note_command(1.0, "SetPin", r#"["win:b", "detached"]"#);
        assert_eq!(s.origin("win:b"), Some(1));
        s.note_command(1.01, "LockWindow", r#"["win:b", 0]"#);
        assert_eq!(shown(&s, 1.01), ["win:b", "win:a", "win:c"]);
        // The answer to the first must not undo the second.
        s.set_layout(2, row("win:a", &["win:c"], held(1)), 1.02);
        assert_eq!(shown(&s, 1.02), ["win:b", "win:a", "win:c"]);
        s.set_layout(3, row("win:b", &["win:a", "win:c"], json!([])), 1.03);
        assert!(s.pending.is_empty());
        assert_eq!(shown(&s, 1.03), ["win:b", "win:a", "win:c"]);
    }

    /// Moves windows at random, as fast as a hand can and faster, with late answers: once the
    /// answers are in, exactly the extension's windows are placed, and none is ever lost.
    #[test]
    fn no_window_gets_lost_however_fast_they_are_moved() {
        let mut seed = 7u32;
        let mut random = move |n: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) % n
        };
        let start = row("win:a", &["win:b", "win:c"], json!([]));
        let mut s = Stage::default();
        s.set_layout(1, start.clone(), 0.0);
        let base = s.base().unwrap();
        // The extension's own state, and its answers on the way.
        let (mut real, mut answers, mut epoch, mut now) = (start, std::collections::VecDeque::new(), 1, 0.0_f64);
        for _ in 0..5000 {
            now += [0.01, 0.1, 0.5][random(3) as usize];
            // GNOME answers within milliseconds; here it takes up to 0.4 s.
            while answers.front().is_some_and(|(at, _)| now - at > 0.4) {
                epoch += 1;
                s.set_layout(epoch, answers.pop_front().unwrap().1, now);
            }
            s.tick(now);
            let id = ["win:a", "win:b", "win:c"][random(3) as usize];
            let (method, args) = if s.expected().unwrap().tiles.iter().any(|t| t.id == id) {
                ("SetPin", json!([id, "detached"]))
            } else {
                match random(6) {
                    0 => ("SetPin", json!([id, "detached"])), // let go in mid-air
                    // Back into its slot (without one it would replace the main window).
                    1 if s.origin(id).is_some() => ("SetPin", json!([id, ""])),
                    n => ("LockWindow", json!([id, n.max(2) as i32 - 3])),
                }
            };
            let args = args.to_string();
            s.note_command(now, method, &args);
            if let Some(p) = predict::predict(&real, base, &parse_change(method, &args).unwrap()) {
                real = p.layout;
                answers.push_back((now, real.clone()));
            }
            while random(2) == 0 && let Some((_, l)) = answers.pop_front() {
                epoch += 1;
                s.set_layout(epoch, l, now);
            }
            for w in ["win:a", "win:b", "win:c"] {
                let l = s.effective(now).or(s.confirmed()).unwrap();
                let places = l.tiles.iter().filter(|t| t.id == w).count() + l.pinned.iter().filter(|p| p.id == w).count();
                assert_eq!(places, 1, "{w} is shown exactly once after {method}({args}), {} answers to come", answers.len());
            }
            if answers.is_empty() {
                assert!(same_windows(s.expected().unwrap(), &real), "back in step with the extension");
            }
        }
    }

    #[test]
    fn matching_layout_confirms_at_once() {
        let mut s = Stage::default();
        s.set_layout(1, layout(&["a"], 3), 0.0);
        s.note_command(1.0, "ActivateItem", r#"["win:b"]"#);
        s.set_layout(2, layout(&["win:b"], 3), 1.1);
        assert!(s.pending.is_empty());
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
        assert!(stage.pending.is_empty());
    }

    #[test]
    fn a_window_without_a_picture_never_becomes_visible_on_a_timer() {
        let mut stage = Stage::default();
        let mut l = layout(&["a"], 3);
        let r = l.tiles[0].rect();
        let mut ps = vec![panel("a", [16.0, 16.0, r.w as f64, r.h as f64])];
        let without = FrameCtx { captured: &|_| false, has_frame: &|_| true };
        let with = FrameCtx { captured: &|_| true, has_frame: &|_| true };
        stage.set_layout(1, l.clone(), 0.0);
        assert_eq!(stage.process(2.0, &mut ps, &without).placeholders.len(), 1);
        assert!(stage.process(0.01, &mut ps, &with).placeholders.is_empty());
        l.blocked.push("a".into());
        stage.set_layout(2, l, 0.1);
        for _ in 0..3 {
            assert_eq!(stage.process(2.0, &mut ps, &with).alpha[&ps[0].key], 0.0);
        }
        assert!(!ps[0].interactive);
    }

    #[test]
    fn windows_wait_for_their_picture_and_size() {
        let mut s = Stage::default();
        let l = layout(&["a"], 3);
        let rect = l.tiles[0].rect();
        s.set_layout(1, l, 0.0);
        let slot = [rect.x as f64, rect.y as f64, rect.w as f64, rect.h as f64];
        let frame = |_: &str| true;
        let mut ps = vec![panel("a", slot)];
        // Its stream has not started yet: a placeholder.
        let out = s.process(0.016, &mut ps, &FrameCtx { captured: &|_| false, has_frame: &frame });
        assert_eq!(out.placeholders.len(), 1);
        assert!(!ps[0].interactive);
        // The picture is there: ready, fading in.
        ps[0].interactive = true;
        let out = s.process(0.016, &mut ps, &FrameCtx { captured: &|_| true, has_frame: &frame });
        assert!(out.placeholders.is_empty());
        assert!(out.alpha[&ps[0].key] > 0.0 && out.alpha[&ps[0].key] < 1.0);
        // A slot of another size than the window (predicted): placeholder.
        let mut ps = vec![panel("a", [0.0, 0.0, slot[2] / 2.0, slot[3]])];
        let out = s.process(0.016, &mut ps, &FrameCtx { captured: &|_| true, has_frame: &frame });
        assert_eq!(out.placeholders.len(), 1);
        // No frame yet: placeholder as well.
        let mut ps = vec![panel("a", slot)];
        let none = |_: &str| false;
        let out = s.process(0.016, &mut ps, &FrameCtx { captured: &|_| true, has_frame: &none });
        assert_eq!(out.placeholders.len(), 1);
    }

    #[test]
    fn input_goes_to_where_the_window_really_is() {
        let mut s = Stage::default();
        let l = layout(&["a"], 3);
        let r = l.tiles[0].rect();
        s.set_layout(1, l, 0.0);
        // The slot is somewhere else (predicted), same size: ready, at the real rect.
        let mut ps = vec![panel("a", [500.0, 40.0, r.w as f64, r.h as f64])];
        let frame = |_: &str| true;
        s.process(0.016, &mut ps, &FrameCtx { captured: &|_| true, has_frame: &frame });
        assert_eq!(ps[0].source, [r.x as f64, r.y as f64, r.w as f64, r.h as f64]);
    }

    #[test]
    fn preview_marks_the_incoming_slot() {
        let mut s = Stage::default();
        let mut l = layout(&["a"], 3);
        l.pinned = serde_json::from_value(json!([{"id": "d", "mode": "detached", "tile": false, "x": 16, "y": 1080, "width": 800, "height": 600}])).unwrap();
        s.set_layout(1, l, 0.0);
        s.set_preview(Some(("d", DropTarget::Side)));
        let (key, occupied) = s.preview().unwrap();
        assert_eq!(key, tile_key("d"));
        assert!(!occupied);
        let preview = s.effective(0.0).unwrap();
        assert_eq!(preview.tiles.len(), 2);
        let main = preview.tiles[0].rect();
        let mut panels = [panel("a", [main.x as f64, main.y as f64, main.w as f64, main.h as f64])];
        let slot = panels[0].size;
        let ctx = FrameCtx { captured: &|_| true, has_frame: &|_| true };
        let out = s.process(0.1, &mut panels, &ctx);
        assert!(out.placeholders.is_empty());
        assert!(panels[0].size.0 <= slot.0 && panels[0].size.1 <= slot.1);
        assert_eq!(panels[0].source[2], 1888.0);
        s.set_preview(None);
        assert!(s.effective(0.0).is_none());
    }
}
