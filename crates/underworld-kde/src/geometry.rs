//! Sizes and places, as the GNOME extension works them out (gnome-extension windowLayout.js).

use underworld_layout::predict::{DASH_MAX_PX, capture_dimension};
use serde::Deserialize;

/// Logical px in KWin's workspace.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize, serde::Serialize)]
#[serde(from = "[f64; 4]", into = "[f64; 4]")]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl From<[f64; 4]> for Rect {
    fn from([x, y, w, h]: [f64; 4]) -> Self {
        Self { x, y, w, h }
    }
}

impl From<Rect> for [f64; 4] {
    fn from(r: Rect) -> Self {
        [r.x, r.y, r.w, r.h]
    }
}

impl Rect {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    pub fn holds(&self, r: &Rect) -> bool {
        r.x >= self.x - 0.01 && r.y >= self.y - 0.01 && r.x + r.w <= self.x + self.w + 0.01 && r.y + r.h <= self.y + self.h + 0.01
    }
}

/// Logical px a window may differ from what was asked, for clients that resize in steps.
pub const TOLERANCE: f64 = 8.0;

/// Whether a window asked to be at `want` is there. Positions snap to physical px.
pub fn settled(now: &Rect, want: &Rect, resizable: bool) -> bool {
    let placed = (now.x - want.x).abs() < 1.5 && (now.y - want.y).abs() < 1.5;
    placed && (!resizable || near_size(now, want))
}

pub fn near_size(now: &Rect, want: &Rect) -> bool {
    (now.w - want.w).abs() <= TOLERANCE && (now.h - want.h).abs() <= TOLERANCE
}

fn fits((w, h): (f64, f64), area: &Rect) -> bool {
    w > 0.0 && h > 0.0 && w <= area.w && h <= area.h
}

/// Whether a window of this size is one the user could have made on that monitor.
pub fn fits_desktop(r: &Rect, area: &Rect) -> bool {
    fits((r.w, r.h), area)
}

/// Where a window goes on the desktop: its remembered place, moved with the work area `was` it
/// was in, else the middle. `natural`: its first size, for one that was never on the desktop.
pub fn desktop_rect(saved: Option<&Rect>, was: Option<&Rect>, area: &Rect, natural: Option<(f64, f64)>) -> Rect {
    let (w, h) = match (saved, natural) {
        (Some(r), _) if fits_desktop(r, area) => (r.w, r.h),
        (_, Some(n)) if fits(n, area) => {
            let factor = (area.w * 0.7 / n.0).min(area.h * 0.7 / n.1).min(1.0);
            ((n.0 * factor).round(), (n.1 * factor).round())
        }
        _ => ((area.w * 0.7).round(), (area.h * 0.7).round()),
    };
    let (x, y) = match (saved, was) {
        (Some(r), Some(old)) => (r.x + area.x - old.x, r.y + area.y - old.y),
        _ => (area.x + ((area.w - w) / 2.0).round(), area.y + ((area.h - h) / 2.0).round()),
    };
    Rect { x: x.min(area.x + area.w - w).max(area.x), y: y.min(area.y + area.h - h).max(area.y), w, h }
}

/// The dashboard monitor's size, physical px: one full-size window. When a window gets larger,
/// it grows once, to the `largest` a window can be, and stays that way.
pub fn monitor_size(now: (f64, f64), windows: &[(f64, f64)], largest: (f64, f64)) -> (f64, f64) {
    if windows.iter().all(|w| w.0 <= now.0 && w.1 <= now.1) {
        return now;
    }
    let side = |now: f64, most: f64, all: &mut dyn Iterator<Item = f64>| {
        capture_dimension(all.fold(now.max(most), f64::max).min(DASH_MAX_PX as f64) as f32) as f64
    };
    (side(now.0, largest.0, &mut windows.iter().map(|w| w.0)), side(now.1, largest.1, &mut windows.iter().map(|w| w.1)))
}

/// `[min, max]` a window can be resized to, for one axis.
pub fn limits(min: f64, max: f64, floor: f64, cap: f64) -> (f64, f64) {
    let max = if max > 0.0 { max } else { cap };
    let upper = min.max(max.min(cap));
    (upper.min(min.max(floor)), upper)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect { x: 0.0, y: 30.0, w: 1920.0, h: 1050.0 };

    #[test]
    fn a_window_returns_to_its_place_even_if_the_panel_moved() {
        let saved = Rect { x: 100.0, y: 130.0, w: 800.0, h: 500.0 };
        assert_eq!(desktop_rect(Some(&saved), Some(&AREA), &AREA, None), saved);
        let panel_below = Rect { y: 0.0, ..AREA };
        assert_eq!(desktop_rect(Some(&saved), Some(&AREA), &panel_below, None), Rect { y: 100.0, ..saved });
    }

    #[test]
    fn a_place_off_the_monitor_is_pulled_in_and_a_new_window_is_centred() {
        let off = Rect { x: 1800.0, y: 900.0, w: 800.0, h: 500.0 };
        assert_eq!(desktop_rect(Some(&off), Some(&AREA), &AREA, None), Rect { x: 1120.0, y: 580.0, w: 800.0, h: 500.0 });
        assert_eq!(desktop_rect(None, None, &AREA, Some((400.0, 300.0))), Rect { x: 760.0, y: 405.0, w: 400.0, h: 300.0 });
        let huge = Rect { x: 0.0, y: 0.0, w: 4000.0, h: 3000.0 };
        assert_eq!(desktop_rect(Some(&huge), None, &AREA, None).w, 1344.0);
    }

    #[test]
    fn the_monitor_grows_once() {
        let base = (3840.0, 2160.0);
        assert_eq!(monitor_size(base, &[(3840.0, 2160.0)], (4800.0, 3024.0)), base);
        let grown = monitor_size(base, &[(3900.0, 1000.0)], (4800.0, 3024.0));
        assert_eq!(grown, (4800.0, 3060.0));
        assert_eq!(monitor_size(grown, &[(4700.0, 3000.0)], (4800.0, 3024.0)), grown);
    }

    #[test]
    fn resize_limits_respect_the_app_and_the_dashboard() {
        assert_eq!(limits(150.0, 2147483647.0, 320.0, 1920.0), (320.0, 1920.0));
        assert_eq!(limits(500.0, 600.0, 320.0, 1920.0), (500.0, 600.0));
        assert_eq!(limits(2500.0, 0.0, 320.0, 1920.0), (2500.0, 2500.0));
    }
}
