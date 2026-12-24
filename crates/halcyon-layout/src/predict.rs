//! Predicted layouts (FEATURES 2.25): what the extension will report after a VR-side request,
//! worked out locally so the slots move at once. The tiling rules mirror the extension's
//! (DBUS.md, FEATURES 2.5-2.12): every tile defaults to the single-window size. The real layout
//! confirms or corrects the prediction for app-specific details such as resize limits.
//!
//! Pure: no I/O, no clock.

use crate::Rect;
use crate::ext::{CELL, ExtLayout, ExtLimits, ExtPinned, ExtTile, PinMode};

/// Logical px between tiles and around the edge (FEATURES 2.9).
pub const TILE_GAP: f32 = 16.0;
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
    /// main window, n >= 1 puts it in the place of the n-th locked window (counted without it).
    /// See [`drop_in_row`] for what happens to the window that was there.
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

/// Default size in logical px, at the supplied logical gap.
pub fn default_tile(base: [f32; 2], gap: f32) -> (f32, f32) {
    (base[0].floor() - 2.0 * gap, base[1].floor() - 2.0 * gap)
}

/// Windows side by side in rows, and their total bounds in logical px: the test picture of
/// `--fake-bridge` (the extension lays windows on top of each other).
pub fn pack_tiles(sizes: &[(f32, f32)], gap: f32, max_width: f32, default_height: f32) -> (Vec<Rect>, f32, f32) {
    let (mut x, mut y) = (gap, gap);
    let mut row_height = default_height;
    let mut width = 0.0_f32;
    let rects = sizes.iter().map(|&(w, h)| {
        if x > gap && x + w + gap > max_width {
            x = gap;
            y += row_height + gap;
            row_height = 0.0;
        }
        let rect = Rect::new(x, y, w, h);
        x += w + gap;
        width = width.max(x);
        row_height = row_height.max(h);
        rect
    }).collect();
    (rects, width, y + row_height + gap)
}

/// Align monitor dimensions for the common GNOME scales, including 250%.
pub fn capture_dimension(pixels: f32) -> f32 {
    [60.0, 10.0, 2.0].into_iter()
        .map(|step| step * (pixels / step).ceil())
        .find(|&aligned| aligned <= DASH_MAX_PX)
        .unwrap_or(DASH_MAX_PX)
}

/// The layout the extension reports once `layout`'s tiles are replaced by `slots`. The monitor's
/// size doesn't depend on the windows; the positions only keep them apart until the real layout.
fn retile(layout: &ExtLayout, base: [f32; 2], slots: &[Slot], pinned: Vec<ExtPinned>) -> Option<ExtLayout> {
    layout.monitor.as_ref()?;
    let g = layout.gap();
    let default = default_tile(base, g);
    let mut cells = (0..).map(|i| g + i as f32 * CELL);
    let tiles: Vec<_> = slots.iter().map(|slot| {
        let (width, height) = slot.custom.unwrap_or(default);
        ExtTile {
            id: slot.id.clone(), title: slot.title.clone(), x: cells.next().unwrap(), y: g,
            width, height, limits: slot.limits, locked: slot.locked, capture: None,
        }
    }).collect();
    // Pins with a tile share its place. Other pins follow the tiles.
    let pinned = pinned
        .into_iter()
        .map(|mut p| {
            if let Some(t) = tiles.iter().find(|t| t.id == p.id) {
                (p.x, p.y, p.width, p.height) = (t.x, t.y, t.width, t.height);
            } else {
                p.tile = false;
                (p.x, p.y) = (cells.next().unwrap(), g);
            }
            p
        })
        .collect();

    let mut out = layout.clone();
    out.row_height = tiles.iter().map(|t| t.height + 2.0 * g).fold(base[1].floor(), f32::max);
    out.tiles = tiles;
    out.pinned = pinned;
    // Popups follow their parent in the real layout; until it arrives none are shown.
    out.popups = Vec::new();
    Some(out)
}

/// The tiles of `layout` as slots; sizes that differ from the default are custom.
fn slots_of(layout: &ExtLayout, base: [f32; 2]) -> Vec<Slot> {
    let (width, dh) = default_tile(base, layout.gap());
    layout
        .tiles
        .iter()
        .map(|t| {
            let customised = (t.width - width).abs() > DEFAULT_EPS_PX || (t.height - dh).abs() > DEFAULT_EPS_PX;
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

/// Puts `x` into a row of an optional main window and side windows. `slot`: -1 = a new side slot
/// at the end, 0 = the main slot, n = the n-th side slot, `None` = back where it came from.
/// `from`: the slot it was taken out of (0 = main, n = the n-th side slot), `None` for a
/// floating window. No window ever leaves the row (FEATURES 2.12a): one from a slot swaps with
/// the window it is dropped on, a floating one pushes that window and those after it right.
/// The extension does the same (`dropInRow` in windowLayout.js, tested with the same cases).
pub fn drop_in_row<T>(main: Option<T>, mut sides: Vec<T>, x: T, slot: Option<i32>, from: Option<i32>) -> (Option<T>, Vec<T>) {
    // Something else took the main slot meanwhile: there is no place to swap from.
    let from = from.filter(|f| *f > 0 || main.is_none());
    // Where its own side slot was, between the other side windows.
    let gap = from.map_or(0, |f| (f.max(1) as usize - 1).min(sides.len()));
    let slot = match (slot, from) {
        (Some(slot), _) => slot,
        (None, Some(1..)) => {
            sides.insert(gap, x);
            return (main, sides);
        }
        (None, _) => 0,
    };
    if slot < 0 {
        sides.push(x);
        return (main, sides);
    }
    if slot == 0 {
        if let Some(old) = main {
            sides.insert(gap, old);
        }
        return (Some(x), sides);
    }
    let there = (slot as usize - 1).min(sides.len());
    if from.is_none() || there == sides.len() {
        sides.insert(there, x);
    } else {
        let old = std::mem::replace(&mut sides[there], x);
        if from == Some(0) {
            return (Some(old), sides);
        }
        sides.insert(gap, old);
    }
    (main, sides)
}

/// [`drop_in_row`] for slots.
fn drop_slot(slots: &mut Vec<Slot>, x: Slot, slot: Option<i32>, from: Option<i32>) {
    let main = slots.iter().position(|s| !s.locked).map(|i| slots.remove(i));
    let (main, sides) = drop_in_row(main, std::mem::take(slots), x, slot, from);
    slots.extend(main.map(|s| Slot { locked: false, ..s }));
    slots.extend(sides.into_iter().map(|s| Slot { locked: true, ..s }));
}

/// The slot of tile `id`: 0 = main, n = the n-th side slot.
pub fn slot_of(layout: &ExtLayout, id: &str) -> Option<i32> {
    let tile = layout.tiles.iter().find(|t| t.id == id)?;
    if !tile.locked {
        return Some(0);
    }
    layout.tiles.iter().filter(|t| t.locked).position(|t| t.id == id).map(|i| i as i32 + 1)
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
        Change::Toggle(id) if is_locked(&slots, id) || (is_tile(&slots, id) && layout.blocked.contains(id)) => return None,
        Change::Toggle(id) if is_tile(&slots, id) => return hide(layout, base, id, slots, pinned),
        Change::Toggle(id) | Change::Show(id) if !is_tile(&slots, id) => {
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
            evicted = make_main(&mut slots, Slot { id: id.clone(), title, limits, custom: None, locked: false });
            for e in &evicted {
                leave_row(&mut pinned, e);
            }
        }
        Change::Show(_) | Change::Toggle(_) => return None,
        Change::Lock { id, slot } => {
            let others = slots.iter().filter(|s| s.locked && &s.id != id).count() as i32;
            if !(-1..=others).contains(slot) {
                return None;
            }
            let (x, from) = if let Some(i) = slots.iter().position(|s| &s.id == id) {
                if (*slot == -1 && slots[i].locked) || (*slot == 0 && !slots[i].locked) {
                    return None;
                }
                (slots.remove(i), slot_of(layout, id))
            } else {
                let i = pinned.iter().position(|p| &p.id == id && p.mode == PinMode::Detached)?;
                let p = pinned.remove(i);
                (Slot { id: id.clone(), title: p.title, limits: p.limits, custom: None, locked: true }, p.from)
            };
            drop_slot(&mut slots, x, Some(*slot), from);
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
            if existing.is_some_and(|i| pinned[i].mode == *m && (*m != PinMode::Detached || pinned[i].from.is_none())) {
                return None;
            }
            // Detached again: it floats now, wherever it came from.
            let from = slot_of(layout, id).filter(|_| *m == PinMode::Detached);
            let tile = *m != PinMode::Detached && (was_tile || existing.is_some_and(|i| pinned[i].tile));
            match existing {
                Some(i) => {
                    pinned[i].mode = *m;
                    pinned[i].tile = tile;
                    pinned[i].from = from;
                }
                None => {
                    let t = layout.tiles.iter().find(|t| &t.id == id)?;
                    pinned.push(ExtPinned { id: id.clone(), mode: *m, tile, from, title: t.title.clone(), x: t.x, y: t.y, width: t.width, height: t.height, limits: t.limits, capture: t.capture });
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
            let slot = Slot { id: id.clone(), title: p.title, limits: p.limits, custom: None, locked: false };
            if !was_tile && p.from.is_some() {
                drop_slot(&mut slots, slot, None, p.from);
            } else if !was_tile {
                // Re-attached: it becomes the main window.
                evicted = make_main(&mut slots, slot);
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
    /// The main slot: it becomes the main window.
    Main,
    /// A new side slot at the right end of the row: it is locked there.
    Side,
    /// The n-th side slot (from 1, counted without the carried window), which is occupied.
    Occupied(i32),
    /// The side slot it was carried out of, which stays empty meanwhile.
    Home,
}

/// A layout preview for dropping a window into the row (FEATURES 2.25): the layout after the
/// drop, the window's id, and whether another window is in that slot now.
#[derive(Clone, Debug, PartialEq)]
pub struct DropPreview {
    pub layout: ExtLayout,
    pub window: String,
    pub target: DropTarget,
    pub occupied: bool,
}

/// Preview of dropping `window` (a detached window, or a tile being dragged) on `target`.
pub fn preview_drop(layout: &ExtLayout, base: [f32; 2], window: &str, target: DropTarget) -> Option<DropPreview> {
    let change = match target {
        DropTarget::Main => {
            let ours = layout.tiles.iter().any(|t| t.id == window && t.locked)
                || layout.pinned.iter().any(|p| p.id == window && p.mode == PinMode::Detached);
            if ours { Change::Lock { id: window.to_owned(), slot: 0 } } else { Change::Show(window.to_owned()) }
        }
        DropTarget::Side => Change::Lock { id: window.to_owned(), slot: -1 },
        DropTarget::Occupied(slot) => Change::Lock { id: window.to_owned(), slot },
        DropTarget::Home => Change::Pin { id: window.to_owned(), mode: None },
    };
    let p = predict(layout, base, &change)?;
    let mut next = p.layout;
    // A detached window stays where the hand holds it: keep its entry next to the new slot.
    if let Some(held) = layout.pinned.iter().find(|e| e.id == window && e.mode == PinMode::Detached) {
        next.pinned.push(held.clone());
    }
    let occupied = match target {
        DropTarget::Main => main_window(layout).is_some_and(|m| m != window),
        DropTarget::Occupied(_) => true,
        DropTarget::Side | DropTarget::Home => false,
    };
    Some(DropPreview { layout: next, window: window.to_owned(), target, occupied })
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
        let layout = ExtLayout {
            open: true,
            view_open: true,
            ready: true,
            monitor: Some(ExtMonitor { scale: 2.0, ..Default::default() }),
            ..Default::default()
        };
        let slots: Vec<_> = ids.iter().enumerate().map(|(i, id)| Slot {
            id: (*id).into(),
            title: String::new(),
            limits: Some(ExtLimits { min: [360.0, 200.0], max: [2400.0, 1512.0] }),
            custom: None,
            locked: i > 0 || !main,
        }).collect();
        retile(&layout, BASE, &slots, vec![]).unwrap()
    }

    fn ids(l: &ExtLayout) -> Vec<&str> {
        l.tiles.iter().map(|t| t.id.as_str()).collect()
    }

    #[test]
    fn default_tiles_match_the_documented_sizes() {
        let base = [1536.0, 864.0];
        let size = default_tile(base, 13.0);
        assert_eq!(size, (1510.0, 838.0));
        let (tiles, width, height) = pack_tiles(&[size; 3], 13.0, DASH_MAX_PX / 2.5, size.1);
        assert_eq!((width, height), (3059.0, 1715.0));
        assert_eq!(tiles, vec![
            Rect::new(13.0, 13.0, 1510.0, 838.0),
            Rect::new(1536.0, 13.0, 1510.0, 838.0),
            Rect::new(13.0, 864.0, 1510.0, 838.0),
        ]);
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
    fn selecting_a_blocked_main_tile_leaves_it_in_place() {
        let mut current = layout(&["main"], true);
        current.blocked.push("main".into());
        assert!(predict(&current, BASE, &Change::Toggle("main".into())).is_none());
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
        // A locked window's launcher item only focuses it; the main window's item hides it.
        assert!(predict(&two.layout, BASE, &Change::Toggle("a".into())).is_none());
        let back = predict(&two.layout, BASE, &Change::Toggle("b".into())).unwrap();
        assert_eq!(ids(&back.layout), ["a"]);
        // Locking again and showing a third.
        let both = predict(&two.layout, BASE, &Change::Lock { id: "b".into(), slot: -1 }).unwrap();
        assert_eq!(ids(&both.layout), ["a", "b"]);
        let three = predict(&both.layout, BASE, &Change::Show("c".into())).unwrap();
        assert_eq!(ids(&three.layout), ["c", "a", "b"]);
        assert_eq!(three.layout.monitor, two.layout.monitor);
        assert!(three.layout.tiles.iter().all(|tile| tile.width == 1888.0));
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
        // The other tile keeps its size, well apart from this one.
        assert_eq!(p.layout.tiles[1].width, 1888.0);
        assert!(p.layout.tiles[1].x > p.layout.tiles[0].rect().right());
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
        assert_eq!(d.layout.monitor, two.monitor);
        assert_eq!(d.layout.pinned[0].x, two.tiles[1].x);
        assert_eq!(d.layout.pinned[0].y, two.tiles[1].y);
        assert_eq!(d.layout.pinned[0].from, Some(0));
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
    fn dropping_in_the_row_swaps_or_pushes() {
        // (main, sides, slot, from) -> row; x is the dropped window. windowLayout.test.mjs has the same table.
        type Case = (&'static str, &'static str, Option<i32>, Option<i32>, &'static str);
        let cases: [Case; 18] = [
            // Floating: it goes in, the rest moves right.
            ("m", "abc", Some(0), None, "x|mabc"),
            ("", "abc", Some(0), None, "x|abc"),
            ("m", "abc", Some(1), None, "m|xabc"),
            ("m", "abc", Some(3), None, "m|abxc"),
            ("", "ab", Some(2), None, "|axb"),
            ("m", "ab", Some(-1), None, "m|abx"),
            // From the main slot.
            ("", "abc", Some(2), Some(0), "b|axc"),
            ("", "ab", Some(-1), Some(0), "|abx"),
            ("", "ab", None, Some(0), "x|ab"),
            ("n", "ab", Some(1), Some(0), "n|xab"), // another window was opened there meanwhile
            // From a side slot (the row was m|a x b c for 2).
            ("m", "abc", Some(0), Some(2), "x|ambc"),
            ("", "abc", Some(0), Some(2), "x|abc"),
            ("m", "abc", Some(1), Some(2), "m|xabc"),
            ("m", "abc", Some(2), Some(2), "m|abxc"),
            ("m", "abc", Some(3), Some(2), "m|acbx"),
            ("m", "abc", Some(-1), Some(2), "m|abcx"),
            ("m", "abc", None, Some(2), "m|axbc"),
            ("m", "a", None, Some(4), "m|ax"), // the row got shorter meanwhile
        ];
        for (main, sides, slot, from, want) in cases {
            let (m, s) = drop_in_row(main.chars().next(), sides.chars().collect(), 'x', slot, from);
            let got: String = m.into_iter().chain(['|']).chain(s).collect();
            assert_eq!(got, want, "{main}|{sides} slot {slot:?} from {from:?}");
        }
    }

    /// `layout` with `id` carried out of its slot, as during a drag.
    fn carried(l: &ExtLayout, id: &str) -> ExtLayout {
        predict(l, BASE, &Change::Pin { id: id.into(), mode: Some(PinMode::Detached) }).unwrap().layout
    }

    /// ... and let go in mid-air.
    fn floating(l: &ExtLayout, id: &str) -> ExtLayout {
        let l = carried(&carried(l, id), id);
        assert_eq!(l.pinned.last().unwrap().from, None);
        l
    }

    #[test]
    fn drop_previews() {
        let row = layout(&["m", "a", "b"], true);
        let drop = |l: &ExtLayout, id: &str, t| {
            let p = preview_drop(l, BASE, id, t).unwrap();
            assert!(p.layout.pinned.iter().any(|e| e.id == id && e.mode == PinMode::Detached), "the carried window stays detached");
            assert!(p.layout.tiles.iter().skip(1).all(|t| t.locked));
            (ids(&p.layout).join(""), p.occupied)
        };
        // From a slot: the two swap places.
        let l = carried(&row, "a");
        assert_eq!(l.pinned[0].from, Some(1));
        assert_eq!(drop(&l, "a", DropTarget::Main), ("amb".into(), true));
        assert_eq!(drop(&l, "a", DropTarget::Occupied(1)), ("mba".into(), true));
        assert_eq!(drop(&l, "a", DropTarget::Home), ("mab".into(), false));
        assert_eq!(drop(&l, "a", DropTarget::Side), ("mba".into(), false));
        let l = carried(&row, "m");
        assert_eq!(l.pinned[0].from, Some(0));
        assert_eq!(drop(&l, "m", DropTarget::Occupied(2)), ("bam".into(), true));
        assert_eq!(drop(&l, "m", DropTarget::Main), ("mab".into(), false));
        // Floating: the others move right.
        let l = floating(&row, "b");
        assert_eq!(drop(&l, "b", DropTarget::Main), ("bma".into(), true));
        assert_eq!(drop(&l, "b", DropTarget::Occupied(1)), ("mba".into(), true));
        assert!(preview_drop(&l, BASE, "b", DropTarget::Occupied(2)).is_none(), "no such slot");
        assert!(preview_drop(&l, BASE, "x", DropTarget::Occupied(1)).is_none(), "not a window VR shows");
        assert!(preview_drop(&l, BASE, "x", DropTarget::Main).is_some(), "unknown ids are shown as new windows");
        // Tiles that are still in the row.
        let two = layout(&["a", "b"], true);
        let p = preview_drop(&two, BASE, "a", DropTarget::Side).unwrap();
        assert_eq!((ids(&p.layout), locked(&p.layout)), (vec!["b", "a"], vec![true, true]));
        let p = preview_drop(&two, BASE, "b", DropTarget::Main).unwrap();
        assert_eq!((ids(&p.layout), locked(&p.layout)), (vec!["b", "a"], vec![false, true]));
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
