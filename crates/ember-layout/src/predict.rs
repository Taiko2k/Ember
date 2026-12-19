//! Predicted layouts (FEATURES 2.25): what the extension will report after a VR-side request,
//! worked out locally so the slots move at once. The tiling rules mirror the extension's
//! (`_row` / `_tileRects`, DBUS.md, FEATURES 2.5-2.12): the main window first, then the locked side
//! slots in the order they were locked; 16 px gaps, the monitor widens 1.25x for
//! two tiles and 2x for three or more (capped at 8192 px), default tile = the equal share of the
//! row, custom sizes kept, tiles centred in the row. Approximate where the extension depends on
//! the apps (limits of new windows, shelf sizes); the real layout confirms or corrects it.
//!
//! Pure: no I/O, no clock.

use crate::ext::{ExtLayout, ExtLimits, ExtPinned, ExtTile, PinMode};

/// Logical px between tiles and around the edge (FEATURES 2.9).
pub const TILE_GAP: f32 = 16.0;
/// Monitor width factor for two tiles (FEATURES 2.6).
pub const WIDTH_SCALE_SPLIT: f32 = 1.25;
/// Monitor width factor for three or more tiles (FEATURES 2.7).
pub const WIDTH_SCALE_MULTIPLE: f32 = 2.0;
/// Largest stream side (physical px).
pub const DASH_MAX_PX: f32 = 8192.0;
/// A tile whose size is this close to the default is treated as not customised (px).
const DEFAULT_EPS_PX: f32 = 2.0;

/// A request from the VR side that changes the layout.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// `ActivateItem(win:..)`: hides the main window, only focuses a locked one, and makes
    /// anything else the main window (as the extension does, FEATURES 2.12).
    Toggle(String),
    /// Show a window as the main window (also what a re-attach does).
    Show(String),
    /// `LockWindow(id, slot)`: -1 locks it into a new side slot at the right end, 0 makes it the
    /// main window (a locked one swaps places with the current main window).
    Lock { id: String, slot: i32 },
    HideAll,
    Close(String),
    /// `ResizeWindow(id, w, h)`.
    Resize { id: String, w: f32, h: f32 },
    /// `SetPin(id, mode)`; `None` = unpin (back into the row).
    Pin { id: String, mode: Option<PinMode> },
}

/// A tile in the making: the window, its custom size (if any) and what the layout knew of it.
#[derive(Clone, Debug)]
struct Slot {
    id: String,
    title: String,
    limits: Option<ExtLimits>,
    custom: Option<(f32, f32)>,
    locked: bool,
}

fn width_scale(n: usize) -> f32 {
    match n {
        0 | 1 => 1.0,
        2 => WIDTH_SCALE_SPLIT,
        _ => WIDTH_SCALE_MULTIPLE,
    }
}

/// Physical px of the stream's base width for `n` tiles.
fn base_width_px(base: [f32; 2], scale: f32, n: usize) -> f32 {
    DASH_MAX_PX.min(2.0 * (base[0] * scale * width_scale(n) / 2.0).round())
}

/// Default tile size (logical px) with `n` tiles.
pub fn default_tile(base: [f32; 2], scale: f32, n: usize) -> (f32, f32) {
    tile_size(base, scale, n, TILE_GAP)
}

fn tile_size(base: [f32; 2], scale: f32, n: usize, g: f32) -> (f32, f32) {
    let w = ((base_width_px(base, scale, n) / scale - g * (n as f32 + 1.0)) / n.max(1) as f32).floor();
    (w, base[1].floor() - 2.0 * g)
}

/// The layout the extension reports once `layout`'s tiles are replaced by `slots`.
fn retile(layout: &ExtLayout, base: [f32; 2], slots: &[Slot], pinned: Vec<ExtPinned>) -> Option<ExtLayout> {
    let mon = layout.monitor.as_ref()?;
    let scale = mon.scale.max(1.0);
    let g = layout.gap();
    let n = slots.len();
    let (dw, dh) = tile_size(base, scale, n, g);
    let sizes: Vec<(f32, f32)> = slots.iter().map(|s| s.custom.unwrap_or((dw, dh))).collect();
    let row_width = sizes.iter().map(|s| s.0 + g).sum::<f32>() + g;
    // The shelf (pinned windows that are not tiles) sits under the row at its own size.
    let shelf: Vec<(f32, f32)> = pinned.iter().filter(|p| !p.tile).map(|p| (p.width.max(1.0), p.height.max(1.0))).collect();
    let shelf_width = shelf.iter().map(|s| s.0 + g).sum::<f32>() + g;
    let shelf_height = shelf.iter().map(|s| s.1).fold(0.0, f32::max) + if shelf.is_empty() { 0.0 } else { g };
    let row_height = sizes.iter().map(|s| s.1).fold(dh, f32::max) + 2.0 * g;
    let base_w_px = base_width_px(base, scale, n);
    let width_px = DASH_MAX_PX.min(base_w_px.max(2.0 * (row_width.max(shelf_width) * scale / 2.0).ceil()));
    let height_px = DASH_MAX_PX.min(2.0 * ((base[1] * scale).max((row_height + shelf_height) * scale) / 2.0).ceil());
    let (mw, mh) = (width_px / scale, height_px / scale);
    let row_area = row_height.min(mh);

    let total: f32 = sizes.iter().map(|s| s.0).sum();
    let available = mw - g * (n as f32 + 1.0);
    let factor = (available / total.max(1.0)).min(1.0);
    let mut x = ((mw - total * factor - (n as f32 - 1.0).max(0.0) * g) / 2.0).floor();
    let mut tiles = Vec::with_capacity(n);
    for (s, size) in slots.iter().zip(&sizes) {
        let w = (size.0 * factor).floor().max(1.0);
        let h = size.1.min(row_area - 2.0 * g);
        tiles.push(ExtTile { id: s.id.clone(), title: s.title.clone(), x, y: ((row_area - h) / 2.0).floor(), width: w, height: h, limits: s.limits, locked: s.locked });
        x += w + g;
    }
    // Pinned entries follow their tile; the shelf runs left to right under the row.
    let mut shelf_x = g;
    let pinned = pinned
        .into_iter()
        .map(|mut p| {
            if let Some(t) = tiles.iter().find(|t| t.id == p.id) {
                (p.x, p.y, p.width, p.height) = (t.x, t.y, t.width, t.height);
            } else {
                p.tile = false;
                (p.x, p.y) = (shelf_x, row_area);
                shelf_x += p.width.max(1.0) + g;
            }
            p
        })
        .collect();

    let mut out = layout.clone();
    if let Some(m) = out.monitor.as_mut() {
        m.width = mw;
        m.height = mh;
    }
    out.desired_width_px = Some(width_px as u32);
    out.desired_height_px = Some(height_px as u32);
    out.row_height = row_area;
    out.tiles = tiles;
    out.pinned = pinned;
    // Popups follow their parent in the real layout; until it arrives none are shown.
    out.popups = Vec::new();
    Some(out)
}

/// The tiles of `layout` as slots; sizes that differ from the default are custom.
fn slots_of(layout: &ExtLayout, base: [f32; 2]) -> Vec<Slot> {
    let scale = layout.monitor.as_ref().map_or(1.0, |m| m.scale.max(1.0));
    let (dw, dh) = tile_size(base, scale, layout.tiles.len(), layout.gap());
    layout
        .tiles
        .iter()
        .map(|t| {
            let customised = (t.width - dw).abs() > DEFAULT_EPS_PX || (t.height - dh).abs() > DEFAULT_EPS_PX;
            Slot { id: t.id.clone(), title: t.title.clone(), limits: t.limits, custom: customised.then_some((t.width, t.height)), locked: t.locked }
        })
        .collect()
}

/// Puts `slot` in the main slot (first in the row). The previous main window leaves the row;
/// returns its id (FEATURES 2.12: it goes back to the desktop).
fn make_main(slots: &mut Vec<Slot>, mut slot: Slot) -> Vec<String> {
    slot.locked = false;
    let old = slots.iter().position(|s| !s.locked && s.id != slot.id);
    let evicted = old.map(|i| slots.remove(i).id).into_iter().collect();
    slots.retain(|s| s.id != slot.id);
    slots.insert(0, slot);
    evicted
}

/// What leaving the row means for a pin entry of an evicted / hidden window: docked windows stay on
/// their wrist (on the shelf), the rest simply leave.
fn leave_row(pinned: &mut Vec<ExtPinned>, id: &str) {
    if let Some(p) = pinned.iter_mut().find(|p| p.id == id) {
        p.tile = false;
    }
}

/// The result of a change: the predicted layout and which windows left the row because another
/// took the main slot (the drop preview shows a replacement then).
#[derive(Clone, Debug, PartialEq)]
pub struct Predicted {
    pub layout: ExtLayout,
    pub evicted: Vec<String>,
}

/// Predicts `layout` after `change`. `base` is the monitor's logical size as opened (the
/// extension tiles from it); `None` when the layout is not ready or the change does nothing.
pub fn predict(layout: &ExtLayout, base: [f32; 2], change: &Change) -> Option<Predicted> {
    if !layout.open || !layout.view_open || layout.monitor.is_none() || base[0] <= 0.0 || base[1] <= 0.0 {
        return None;
    }
    let mut slots = slots_of(layout, base);
    let mut pinned = layout.pinned.clone();
    let mut evicted = Vec::new();
    let is_tile = |slots: &[Slot], id: &str| slots.iter().any(|s| s.id == id);
    let is_locked = |slots: &[Slot], id: &str| slots.iter().any(|s| s.id == id && s.locked);
    match change {
        // A locked window's launcher item only focuses it.
        Change::Toggle(id) if is_locked(&slots, id) => return None,
        Change::Toggle(id) if is_tile(&slots, id) => return hide(layout, base, id, slots, pinned),
        Change::Toggle(id) | Change::Show(id) | Change::Lock { id, slot: -1 | 0 } if !is_tile(&slots, id) => {
            let lock = matches!(change, Change::Lock { slot: -1, .. });
            if matches!(change, Change::Lock { .. }) && !pinned.iter().any(|p| &p.id == id && p.mode == PinMode::Detached) {
                return None;
            }
            // A detached window becomes a tile again; a docked one on the shelf too.
            let known = pinned.iter().position(|p| &p.id == id);
            let (title, limits) = known.map_or((String::new(), None), |i| (pinned[i].title.clone(), pinned[i].limits));
            if let Some(i) = known {
                if pinned[i].mode == PinMode::Detached {
                    pinned.remove(i);
                } else {
                    pinned[i].tile = true;
                }
            }
            let slot = Slot { id: id.clone(), title, limits, custom: None, locked: lock };
            if lock {
                slots.push(slot);
            } else {
                evicted = make_main(&mut slots, slot);
                for e in &evicted {
                    leave_row(&mut pinned, e);
                }
            }
        }
        Change::Show(_) | Change::Toggle(_) => return None,
        Change::Lock { id, slot: -1 } => {
            let i = slots.iter().position(|s| &s.id == id)?;
            if slots[i].locked {
                return None;
            }
            let mut s = slots.remove(i);
            s.locked = true;
            slots.push(s);
        }
        Change::Lock { id, slot: 0 } => {
            let i = slots.iter().position(|s| &s.id == id)?;
            if !slots[i].locked {
                return None;
            }
            // Swap places with the main window (always first), which takes the side slot.
            slots[i].locked = false;
            if slots.first().is_some_and(|s| !s.locked && &s.id != id) {
                slots[0].locked = true;
                slots.swap(0, i);
            } else {
                let s = slots.remove(i);
                slots.insert(0, s);
            }
        }
        Change::Lock { .. } => return None,
        Change::HideAll => {
            if slots.is_empty() {
                return None;
            }
            for s in &slots {
                leave_row(&mut pinned, &s.id);
            }
            slots.clear();
        }
        Change::Close(id) => {
            let known = is_tile(&slots, id) || pinned.iter().any(|p| &p.id == id);
            if !known {
                return None;
            }
            slots.retain(|s| &s.id != id);
            pinned.retain(|p| &p.id != id);
        }
        Change::Resize { id, w, h } => {
            let s = slots.iter_mut().find(|s| &s.id == id)?;
            let lim = s.limits?;
            s.custom = Some((w.clamp(lim.min[0], lim.max[0].max(lim.min[0])).round(), h.clamp(lim.min[1], lim.max[1].max(lim.min[1])).round()));
        }
        Change::Pin { id, mode: Some(m) } => {
            let was_tile = is_tile(&slots, id);
            let existing = pinned.iter().position(|p| &p.id == id);
            if !was_tile && existing.is_none() {
                return None;
            }
            let tile = *m != PinMode::Detached && (was_tile || existing.is_some_and(|i| pinned[i].tile));
            match existing {
                Some(i) => {
                    pinned[i].mode = *m;
                    pinned[i].tile = tile;
                }
                None => {
                    let t = layout.tiles.iter().find(|t| &t.id == id)?;
                    pinned.push(ExtPinned { id: id.clone(), mode: *m, tile, title: t.title.clone(), x: t.x, y: t.y, width: t.width, height: t.height, limits: t.limits });
                }
            }
            if !tile {
                slots.retain(|s| &s.id != id);
            }
        }
        Change::Pin { id, mode: None } => {
            let i = pinned.iter().position(|p| &p.id == id)?;
            let was_tile = is_tile(&slots, id);
            let p = pinned.remove(i);
            if !was_tile {
                // Re-attached: it becomes the main window.
                evicted = make_main(&mut slots, Slot { id: id.clone(), title: p.title, limits: p.limits, custom: None, locked: false });
                for e in &evicted {
                    leave_row(&mut pinned, e);
                }
            }
        }
    }
    Some(Predicted { layout: retile(layout, base, &slots, pinned)?, evicted })
}

/// Hiding a tile: back to the desktop, custom size reset; a docked window goes to the shelf.
fn hide(layout: &ExtLayout, base: [f32; 2], id: &str, mut slots: Vec<Slot>, mut pinned: Vec<ExtPinned>) -> Option<Predicted> {
    slots.retain(|s| s.id != id);
    leave_row(&mut pinned, id);
    Some(Predicted { layout: retile(layout, base, &slots, pinned)?, evicted: Vec::new() })
}

/// Whether two layouts put the same tiles in the same order (the prediction's identity).
pub fn same_tiles(a: &ExtLayout, b: &ExtLayout) -> bool {
    a.tiles.len() == b.tiles.len() && a.tiles.iter().zip(&b.tiles).all(|(x, y)| x.id == y.id && x.locked == y.locked)
}

/// Where a carried window would land in the row (FEATURES 2.12a, 4.17).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropTarget {
    /// The main slot: it becomes the main window (the current one is replaced).
    Main,
    /// A new side slot at the right end of the row: it is locked there.
    Side,
}

/// A layout preview for dropping a window into the row (FEATURES 2.25): the layout after the
/// drop, the window's id, and whether it replaces the main window or takes an empty slot.
#[derive(Clone, Debug, PartialEq)]
pub struct DropPreview {
    pub layout: ExtLayout,
    pub window: String,
    pub target: DropTarget,
    pub replaces: bool,
}

/// Preview of dropping `window` (a detached window, or a tile being dragged) on `target`.
pub fn preview_drop(layout: &ExtLayout, base: [f32; 2], window: &str, target: DropTarget) -> Option<DropPreview> {
    let change = match target {
        DropTarget::Main => {
            let locked = layout.tiles.iter().any(|t| t.id == window && t.locked);
            if locked { Change::Lock { id: window.to_owned(), slot: 0 } } else { Change::Show(window.to_owned()) }
        }
        DropTarget::Side => Change::Lock { id: window.to_owned(), slot: -1 },
    };
    let p = predict(layout, base, &change)?;
    let mut next = p.layout;
    // A detached window stays where the hand holds it: keep its entry next to the new slot.
    if let Some(held) = layout.pinned.iter().find(|e| e.id == window && e.mode == PinMode::Detached) {
        next.pinned.push(held.clone());
    }
    let replaces = !p.evicted.is_empty() || (target == DropTarget::Main && layout.tiles.iter().any(|t| t.id == window && t.locked));
    Some(DropPreview { layout: next, window: window.to_owned(), target, replaces })
}

/// The id of the main window (the first tile when it is not locked), if any.
pub fn main_window(layout: &ExtLayout) -> Option<&str> {
    layout.tiles.first().filter(|t| !t.locked).map(|t| t.id.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ext::ExtMonitor;

    const BASE: [f32; 2] = [1920.0, 1080.0];

    /// What the extension reports for `ids` at monitor scale 2 (all default sizes): the first is
    /// the main window and the rest are locked, or all are locked when `main` is false.
    fn layout(ids: &[&str], main: bool) -> ExtLayout {
        let n = ids.len();
        let (dw, dh) = default_tile(BASE, 2.0, n);
        let g = TILE_GAP;
        let width_px = DASH_MAX_PX.min(2.0 * (BASE[0] * 2.0 * width_scale(n) / 2.0).round());
        let mw = width_px / 2.0;
        let total = dw * n as f32;
        let x0 = ((mw - total - (n as f32 - 1.0).max(0.0) * g) / 2.0).floor();
        ExtLayout {
            open: true,
            view_open: true,
            ready: true,
            monitor: Some(ExtMonitor { width: mw, height: 1080.0, scale: 2.0, ..Default::default() }),
            row_height: 1080.0,
            tiles: ids
                .iter()
                .enumerate()
                .map(|(i, id)| ExtTile {
                    id: (*id).into(),
                    x: x0 + i as f32 * (dw + g),
                    y: g,
                    width: dw,
                    height: dh,
                    limits: Some(ExtLimits { min: [360.0, 200.0], max: [2400.0, 1512.0] }),
                    locked: i > 0 || !main,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    fn ids(l: &ExtLayout) -> Vec<&str> {
        l.tiles.iter().map(|t| t.id.as_str()).collect()
    }

    #[test]
    fn default_tiles_match_the_documented_sizes() {
        // FEATURES 2.5-2.7: 1888x1048, 1176x1048 (stream 4800 px = 2400 logical), ~1258 for three.
        assert_eq!(default_tile(BASE, 2.0, 1), (1888.0, 1048.0));
        assert_eq!(default_tile(BASE, 2.0, 2), (1176.0, 1048.0));
        assert_eq!(default_tile(BASE, 2.0, 3).0, 1258.0);
    }

    fn locked(l: &ExtLayout) -> Vec<bool> {
        l.tiles.iter().map(|t| t.locked).collect()
    }

    #[test]
    fn switching_only_replaces_the_main_window() {
        // FEATURES 2.12: showing another window replaces the main one, which leaves the row.
        let p = predict(&layout(&["a"], true), BASE, &Change::Toggle("b".into())).unwrap();
        assert_eq!(ids(&p.layout), ["b"]);
        assert_eq!(p.evicted, ["a"]);
        assert_eq!(p.layout.tiles[0].width, 1888.0);
        // Locked windows stay: the new main window goes in front of them.
        let p = predict(&layout(&["a", "l"], true), BASE, &Change::Show("b".into())).unwrap();
        assert_eq!(ids(&p.layout), ["b", "l"]);
        assert_eq!(locked(&p.layout), [false, true]);
        assert_eq!(p.evicted, ["a"]);
        assert_eq!(main_window(&p.layout), Some("b"));
    }

    #[test]
    fn locking_and_the_extensions_layout() {
        // Lock the main window: the row keeps it, now locked and with no main window.
        let p = predict(&layout(&["a"], true), BASE, &Change::Lock { id: "a".into(), slot: -1 }).unwrap();
        assert_eq!(ids(&p.layout), ["a"]);
        assert_eq!(locked(&p.layout), [true]);
        assert_eq!(main_window(&p.layout), None);
        // Switching then adds a main window in front: the result equals what the extension
        // reports for a main window and one locked window.
        let two = predict(&p.layout, BASE, &Change::Toggle("b".into())).unwrap();
        let want = layout(&["b", "a"], true);
        assert!(two.evicted.is_empty());
        assert_eq!(ids(&two.layout), ["b", "a"]);
        assert_eq!(two.layout.monitor, want.monitor);
        for (x, y) in two.layout.tiles.iter().zip(&want.tiles) {
            assert_eq!((x.x, x.y, x.width, x.height, x.locked), (y.x, y.y, y.width, y.height, y.locked));
        }
        assert_eq!(two.layout.desired_width_px, Some(4800));
        // A locked window's launcher item only focuses it; the main window's item hides it.
        assert!(predict(&two.layout, BASE, &Change::Toggle("a".into())).is_none());
        let back = predict(&two.layout, BASE, &Change::Toggle("b".into())).unwrap();
        assert_eq!(ids(&back.layout), ["a"]);
        // Locking again and showing a third: the row widens to twice the base.
        let both = predict(&two.layout, BASE, &Change::Lock { id: "b".into(), slot: -1 }).unwrap();
        assert_eq!(ids(&both.layout), ["a", "b"]);
        let three = predict(&both.layout, BASE, &Change::Show("c".into())).unwrap();
        assert_eq!(ids(&three.layout), ["c", "a", "b"]);
        assert_eq!(three.layout.desired_width_px, Some(7680));
        assert_eq!(three.layout.tiles[0].width, 1258.0);
        // Nothing to do: locking a locked window, unlocking the main one, unknown ids.
        assert!(predict(&three.layout, BASE, &Change::Lock { id: "a".into(), slot: -1 }).is_none());
        assert!(predict(&three.layout, BASE, &Change::Lock { id: "c".into(), slot: 0 }).is_none());
        assert!(predict(&three.layout, BASE, &Change::Lock { id: "zz".into(), slot: -1 }).is_none());
        assert!(predict(&three.layout, BASE, &Change::Lock { id: "a".into(), slot: 3 }).is_none());
    }

    #[test]
    fn unlocking_swaps_with_the_main_window() {
        let l = layout(&["m", "x", "y"], true);
        let p = predict(&l, BASE, &Change::Lock { id: "y".into(), slot: 0 }).unwrap();
        assert_eq!(ids(&p.layout), ["y", "x", "m"]);
        assert_eq!(locked(&p.layout), [false, true, true]);
        assert!(p.evicted.is_empty());
        // With no main window it simply moves to the front.
        let p = predict(&layout(&["x", "y"], false), BASE, &Change::Lock { id: "y".into(), slot: 0 }).unwrap();
        assert_eq!(ids(&p.layout), ["y", "x"]);
        assert_eq!(locked(&p.layout), [false, true]);
    }

    #[test]
    fn resize_keeps_the_size_clamped_to_the_limits() {
        let p = predict(&layout(&["a", "b"], true), BASE, &Change::Resize { id: "a".into(), w: 5000.0, h: 100.0 }).unwrap();
        assert_eq!((p.layout.tiles[0].width, p.layout.tiles[0].height), (2400.0, 200.0));
        // The other tile keeps the default size, and the row stays centred.
        assert_eq!(p.layout.tiles[1].width, 1176.0);
        let l = &p.layout;
        let m = l.monitor.as_ref().unwrap().width;
        let left = l.tiles[0].x;
        let right = m - (l.tiles[1].x + l.tiles[1].width);
        assert!((left - right).abs() <= 1.0, "{left} {right}");
        // A locked window's custom size survives switching the main window.
        let q = predict(&layout(&["a", "b"], true), BASE, &Change::Resize { id: "b".into(), w: 2400.0, h: 900.0 }).unwrap();
        let r = predict(&q.layout, BASE, &Change::Toggle("c".into())).unwrap();
        assert_eq!(ids(&r.layout), ["c", "b"]);
        assert_eq!(r.layout.tiles[1].width, 2400.0);
        let mut nolimits = layout(&["a"], true);
        nolimits.tiles[0].limits = None;
        assert!(predict(&nolimits, BASE, &Change::Resize { id: "a".into(), w: 800.0, h: 600.0 }).is_none());
    }

    #[test]
    fn detach_and_reattach() {
        let two = layout(&["a", "b"], true);
        let d = predict(&two, BASE, &Change::Pin { id: "a".into(), mode: Some(PinMode::Detached) }).unwrap();
        assert_eq!(ids(&d.layout), ["b"]);
        assert_eq!(d.layout.pinned.len(), 1);
        assert!(!d.layout.pinned[0].tile);
        // Re-attached, it becomes the main window again.
        let back = predict(&d.layout, BASE, &Change::Pin { id: "a".into(), mode: None }).unwrap();
        assert_eq!(ids(&back.layout), ["a", "b"]);
        assert_eq!(locked(&back.layout), [false, true]);
        assert!(back.layout.pinned.is_empty());
        // Docking keeps the tile.
        let docked = predict(&two, BASE, &Change::Pin { id: "a".into(), mode: Some(PinMode::Left) }).unwrap();
        assert_eq!(ids(&docked.layout), ["a", "b"]);
        assert!(docked.layout.pinned[0].tile);
    }

    #[test]
    fn drop_preview_replaces_the_main_window_or_adds_a_side_slot() {
        let mut one = layout(&["a"], true);
        one.pinned.push(ExtPinned { id: "d".into(), mode: PinMode::Detached, tile: false, title: String::new(), x: 16.0, y: 1080.0, width: 800.0, height: 600.0, limits: None });
        let p = preview_drop(&one, BASE, "d", DropTarget::Side).unwrap();
        assert_eq!(ids(&p.layout), ["a", "d"]);
        assert_eq!(locked(&p.layout), [false, true]);
        assert!(!p.replaces);
        assert!(p.layout.pinned.iter().any(|e| e.id == "d" && e.mode == PinMode::Detached), "the carried window stays detached");
        let p = preview_drop(&one, BASE, "d", DropTarget::Main).unwrap();
        assert_eq!(ids(&p.layout), ["d"]);
        assert!(p.replaces);
        // Dragging the main tile itself onto the side slot locks it.
        let p = preview_drop(&layout(&["a", "b"], true), BASE, "a", DropTarget::Side).unwrap();
        assert_eq!(ids(&p.layout), ["b", "a"]);
        assert_eq!(locked(&p.layout), [true, true]);
        // A locked tile dropped on the main window swaps with it.
        let p = preview_drop(&layout(&["a", "b"], true), BASE, "b", DropTarget::Main).unwrap();
        assert_eq!(ids(&p.layout), ["b", "a"]);
        assert!(p.replaces);
        assert!(preview_drop(&one, BASE, "x", DropTarget::Main).is_some(), "unknown ids are shown as new windows");
    }

    #[test]
    fn hide_all_and_close() {
        let two = layout(&["a", "b"], true);
        assert!(predict(&two, BASE, &Change::HideAll).unwrap().layout.tiles.is_empty());
        assert_eq!(ids(&predict(&two, BASE, &Change::Close("a".into())).unwrap().layout), ["b"]);
        assert!(predict(&two, BASE, &Change::Close("zz".into())).is_none());
        assert!(same_tiles(&two, &two));
    }

    #[test]
    fn nothing_is_predicted_without_a_ready_layout() {
        let mut l = layout(&["a"], true);
        l.monitor = None;
        assert!(predict(&l, BASE, &Change::HideAll).is_none());
        let mut l = layout(&["a"], true);
        l.view_open = false;
        assert!(predict(&l, BASE, &Change::HideAll).is_none());
    }
}
