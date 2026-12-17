//! Predicted layouts (FEATURES 2.25): what the extension will report after a VR-side request,
//! worked out locally so the slots move at once. The tiling rules mirror the extension's
//! (`_row` / `_tileRects`, DBUS.md, FEATURES 2.5-2.9): 16 px gaps, the monitor widens 1.25x for
//! two tiles and 2x for three or more (capped at 8192 px), default tile = the equal share of the
//! row, custom sizes kept, tiles centred in the row. Approximate where the extension depends on
//! the apps (limits of new windows, shelf sizes); the real layout confirms or corrects it.
//!
//! Pure: no I/O, no clock.

use crate::ext::{ExtLayout, ExtLimits, ExtPinned, ExtTile, PinMode};
use crate::interact::WindowMode;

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
    /// `SetWindowMode(m)`.
    SetMode(u32),
    /// `ActivateItem(win:..)`: hides a tile, shows anything else (as the extension does).
    Toggle(String),
    /// Show a window as the newest tile (also what a re-attach does).
    Show(String),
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
    let g = TILE_GAP;
    let w = ((base_width_px(base, scale, n) / scale - g * (n as f32 + 1.0)) / n.max(1) as f32).floor();
    (w, base[1].floor() - 2.0 * g)
}

/// The layout the extension reports once `layout`'s tiles are replaced by `slots`.
fn retile(layout: &ExtLayout, base: [f32; 2], slots: &[Slot], pinned: Vec<ExtPinned>) -> Option<ExtLayout> {
    let mon = layout.monitor.as_ref()?;
    let scale = mon.scale.max(1.0);
    let g = TILE_GAP;
    let n = slots.len();
    let (dw, dh) = default_tile(base, scale, n);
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
        tiles.push(ExtTile { id: s.id.clone(), title: s.title.clone(), x, y: ((row_area - h) / 2.0).floor(), width: w, height: h, limits: s.limits });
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
    let (dw, dh) = default_tile(base, scale, layout.tiles.len());
    layout
        .tiles
        .iter()
        .map(|t| {
            let customised = (t.width - dw).abs() > DEFAULT_EPS_PX || (t.height - dh).abs() > DEFAULT_EPS_PX;
            Slot { id: t.id.clone(), title: t.title.clone(), limits: t.limits, custom: customised.then_some((t.width, t.height)) }
        })
        .collect()
}

/// Window mode caps (Single keeps the newest, Split the first and the newest). Returns the evicted ids.
fn cap(slots: &mut Vec<Slot>, mode: u32) -> Vec<String> {
    let keep: Vec<usize> = match (WindowMode::from_u32(mode), slots.len()) {
        (Some(WindowMode::Single), n) if n > 1 => vec![n - 1],
        (Some(WindowMode::Split), n) if n > 2 => vec![0, n - 1],
        _ => return Vec::new(),
    };
    let mut evicted = Vec::new();
    let mut i = 0;
    slots.retain(|s| {
        let k = keep.contains(&i);
        i += 1;
        if !k {
            evicted.push(s.id.clone());
        }
        k
    });
    evicted
}

/// What leaving the row means for a pin entry of an evicted / hidden window: docked windows stay on
/// their wrist (on the shelf), the rest simply leave.
fn leave_row(pinned: &mut Vec<ExtPinned>, id: &str) {
    if let Some(p) = pinned.iter_mut().find(|p| p.id == id) {
        p.tile = false;
    }
}

/// The result of a change: the predicted layout and which windows left the row because of the
/// window mode (the drop preview shows a replacement then).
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
    let mode = layout.window_mode;
    let mut slots = slots_of(layout, base);
    let mut pinned = layout.pinned.clone();
    let mut evicted = Vec::new();
    let mut out_mode = mode;
    let is_tile = |slots: &[Slot], id: &str| slots.iter().any(|s| s.id == id);
    match change {
        Change::SetMode(m) => {
            WindowMode::from_u32(*m)?;
            out_mode = *m;
            evicted = cap(&mut slots, *m);
            for id in &evicted {
                leave_row(&mut pinned, id);
            }
        }
        Change::Toggle(id) if is_tile(&slots, id) => return hide(layout, base, id, slots, pinned),
        Change::Toggle(id) | Change::Show(id) => {
            if is_tile(&slots, id) {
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
            slots.push(Slot { id: id.clone(), title, limits, custom: None });
            evicted = cap(&mut slots, mode);
            for e in &evicted {
                leave_row(&mut pinned, e);
            }
        }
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
                slots.push(Slot { id: id.clone(), title: p.title, limits: p.limits, custom: None });
                evicted = cap(&mut slots, mode);
                for e in &evicted {
                    leave_row(&mut pinned, e);
                }
            }
        }
    }
    let mut next = retile(layout, base, &slots, pinned)?;
    next.window_mode = out_mode;
    Some(Predicted { layout: next, evicted })
}

/// Hiding a tile: back to the desktop, custom size reset; a docked window goes to the shelf.
fn hide(layout: &ExtLayout, base: [f32; 2], id: &str, mut slots: Vec<Slot>, mut pinned: Vec<ExtPinned>) -> Option<Predicted> {
    slots.retain(|s| s.id != id);
    leave_row(&mut pinned, id);
    Some(Predicted { layout: retile(layout, base, &slots, pinned)?, evicted: Vec::new() })
}

/// Whether two layouts put the same tiles in the same order (the prediction's identity).
pub fn same_tiles(a: &ExtLayout, b: &ExtLayout) -> bool {
    a.tiles.len() == b.tiles.len() && a.tiles.iter().zip(&b.tiles).all(|(x, y)| x.id == y.id)
}

/// A layout preview for dropping a detached window back into the row (FEATURES 2.25): the layout
/// after the re-attach, the new window's id, and whether it replaces windows (window mode cap) or
/// takes an empty slot.
#[derive(Clone, Debug, PartialEq)]
pub struct DropPreview {
    pub layout: ExtLayout,
    pub window: String,
    pub replaces: bool,
}

pub fn preview_drop(layout: &ExtLayout, base: [f32; 2], window: &str) -> Option<DropPreview> {
    let p = predict(layout, base, &Change::Show(window.to_owned()))?;
    let mut next = p.layout;
    // The window itself stays where the hand holds it: keep its detached entry next to the new slot.
    if let Some(held) = layout.pinned.iter().find(|e| e.id == window && e.mode == PinMode::Detached) {
        next.pinned.push(held.clone());
    }
    Some(DropPreview { layout: next, window: window.to_owned(), replaces: !p.evicted.is_empty() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ext::ExtMonitor;

    const BASE: [f32; 2] = [1920.0, 1080.0];

    /// What the extension reports for `ids` at monitor scale 2 (all default sizes).
    fn layout(ids: &[&str], mode: u32) -> ExtLayout {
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
            window_mode: mode,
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

    #[test]
    fn prediction_reproduces_the_extensions_layout() {
        // Show a second window: the result equals what the extension reports for two tiles.
        let p = predict(&layout(&["a"], 3), BASE, &Change::Toggle("b".into())).unwrap();
        let want = layout(&["a", "b"], 3);
        assert_eq!(ids(&p.layout), ["a", "b"]);
        assert_eq!(p.layout.monitor, want.monitor);
        for (x, y) in p.layout.tiles.iter().zip(&want.tiles) {
            assert_eq!((x.x, x.y, x.width, x.height), (y.x, y.y, y.width, y.height));
        }
        assert_eq!(p.layout.desired_width_px, Some(4800));
        // And back to one.
        let back = predict(&p.layout, BASE, &Change::Toggle("b".into())).unwrap();
        let one = layout(&["a"], 3);
        assert_eq!(back.layout.tiles[0].width, one.tiles[0].width);
        assert_eq!(back.layout.tiles[0].x, one.tiles[0].x);
        assert_eq!(back.layout.monitor, one.monitor);
    }

    #[test]
    fn three_tiles_widen_to_twice_the_base() {
        let p = predict(&layout(&["a", "b"], 3), BASE, &Change::Toggle("c".into())).unwrap();
        assert_eq!(p.layout.desired_width_px, Some(7680));
        assert_eq!(p.layout.tiles[0].width, 1258.0);
        assert_eq!(ids(&p.layout), ["a", "b", "c"]);
    }

    #[test]
    fn window_modes_cap_the_row() {
        let three = layout(&["a", "b", "c"], 3);
        let single = predict(&three, BASE, &Change::SetMode(1)).unwrap();
        assert_eq!(ids(&single.layout), ["c"]);
        assert_eq!(single.evicted, ["a", "b"]);
        assert_eq!(single.layout.tiles[0].width, 1888.0);
        let split = predict(&three, BASE, &Change::SetMode(2)).unwrap();
        assert_eq!(ids(&split.layout), ["a", "c"]);
        assert_eq!(split.layout.tiles[0].width, 1176.0);
        // Showing a window in Split keeps the first and the newest.
        let shown = predict(&layout(&["a", "b"], 2), BASE, &Change::Toggle("c".into())).unwrap();
        assert_eq!(ids(&shown.layout), ["a", "c"]);
        assert_eq!(shown.evicted, ["b"]);
        assert!(predict(&three, BASE, &Change::SetMode(9)).is_none());
    }

    #[test]
    fn resize_keeps_the_size_clamped_to_the_limits() {
        let p = predict(&layout(&["a", "b"], 3), BASE, &Change::Resize { id: "a".into(), w: 5000.0, h: 100.0 }).unwrap();
        assert_eq!((p.layout.tiles[0].width, p.layout.tiles[0].height), (2400.0, 200.0));
        // The other tile keeps the default size, and the row stays centred.
        assert_eq!(p.layout.tiles[1].width, 1176.0);
        let l = &p.layout;
        let m = l.monitor.as_ref().unwrap().width;
        let left = l.tiles[0].x;
        let right = m - (l.tiles[1].x + l.tiles[1].width);
        assert!((left - right).abs() <= 1.0, "{left} {right}");
        // A custom size survives a later change.
        let q = predict(&p.layout, BASE, &Change::Toggle("c".into())).unwrap();
        // (the row no longer fits in 8192 px, so it is squeezed like the extension does)
        assert!(q.layout.tiles[0].width > 1900.0 && q.layout.tiles[0].width > q.layout.tiles[1].width);
        let mut nolimits = layout(&["a"], 3);
        nolimits.tiles[0].limits = None;
        assert!(predict(&nolimits, BASE, &Change::Resize { id: "a".into(), w: 800.0, h: 600.0 }).is_none());
    }

    #[test]
    fn detach_and_reattach() {
        let two = layout(&["a", "b"], 3);
        let d = predict(&two, BASE, &Change::Pin { id: "a".into(), mode: Some(PinMode::Detached) }).unwrap();
        assert_eq!(ids(&d.layout), ["b"]);
        assert_eq!(d.layout.pinned.len(), 1);
        assert!(!d.layout.pinned[0].tile);
        let back = predict(&d.layout, BASE, &Change::Pin { id: "a".into(), mode: None }).unwrap();
        assert_eq!(ids(&back.layout), ["b", "a"]);
        assert!(back.layout.pinned.is_empty());
        // Docking keeps the tile.
        let docked = predict(&two, BASE, &Change::Pin { id: "a".into(), mode: Some(PinMode::Left) }).unwrap();
        assert_eq!(ids(&docked.layout), ["a", "b"]);
        assert!(docked.layout.pinned[0].tile);
    }

    #[test]
    fn drop_preview_inserts_or_replaces() {
        let mut one = layout(&["a"], 3);
        one.pinned.push(ExtPinned { id: "d".into(), mode: PinMode::Detached, tile: false, title: String::new(), x: 16.0, y: 1080.0, width: 800.0, height: 600.0, limits: None });
        let p = preview_drop(&one, BASE, "d").unwrap();
        assert_eq!(ids(&p.layout), ["a", "d"]);
        assert!(!p.replaces);
        assert!(p.layout.pinned.iter().any(|e| e.id == "d" && e.mode == PinMode::Detached), "the carried window stays detached");
        one.window_mode = 1;
        let p = preview_drop(&one, BASE, "d").unwrap();
        assert_eq!(ids(&p.layout), ["d"]);
        assert!(p.replaces);
        assert!(preview_drop(&one, BASE, "x").is_some(), "unknown ids are shown as new windows");
    }

    #[test]
    fn hide_all_and_close() {
        let two = layout(&["a", "b"], 3);
        assert!(predict(&two, BASE, &Change::HideAll).unwrap().layout.tiles.is_empty());
        assert_eq!(ids(&predict(&two, BASE, &Change::Close("a".into())).unwrap().layout), ["b"]);
        assert!(predict(&two, BASE, &Change::Close("zz".into())).is_none());
        assert!(same_tiles(&two, &two));
    }

    #[test]
    fn nothing_is_predicted_without_a_ready_layout() {
        let mut l = layout(&["a"], 3);
        l.monitor = None;
        assert!(predict(&l, BASE, &Change::HideAll).is_none());
        let mut l = layout(&["a"], 3);
        l.view_open = false;
        assert!(predict(&l, BASE, &Change::HideAll).is_none());
    }
}
