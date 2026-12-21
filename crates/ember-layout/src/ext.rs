//! The extension's layout report (`LayoutChanged` / `GetLayout`, see CONCEPT/DBUS.md), as serde types.
//!
//! Everything here is *input*: the GNOME extension already tiled the windows on the
//! virtual monitor. This crate never moves a window on the monitor; it only places the
//! reported rectangles in 3D.

use crate::geom::Rect;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtMonitor {
    #[serde(default)]
    pub connector: String,
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    pub width: f32,
    pub height: f32,
    #[serde(default = "one")]
    pub scale: f32,
}

fn one() -> f32 {
    1.0
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExtLimits {
    pub min: [f32; 2],
    pub max: [f32; 2],
}

/// Where a window's picture comes from: a PipeWire stream (0 = the virtual monitor's own), the
/// window's position in it and the area the stream shows, in logical px.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExtCapture {
    pub node: u32,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Every window has its own stretch of the x axis, this many logical px wide, because on the
/// monitor they all lie in the same place. The extension translates pointer positions back.
pub const CELL: f32 = 16384.0;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtTile {
    pub id: String,
    #[serde(default)]
    pub title: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub limits: Option<ExtLimits>,
    /// Locked into a side slot (FEATURES 2.12); the one tile that is not is the main window.
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub capture: Option<ExtCapture>,
}

impl ExtTile {
    pub fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.width, self.height)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtPopup {
    pub id: String,
    #[serde(default)]
    pub parent: Option<String>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub capture: Option<ExtCapture>,
}

impl ExtPopup {
    pub fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.width, self.height)
    }
}

/// Where a pinned window lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PinMode {
    Left,
    Right,
    Detached,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExtPinned {
    pub id: String,
    pub mode: PinMode,
    /// Also a tile in the row (docked copies stay tiles; detached windows do not).
    #[serde(default)]
    pub tile: bool,
    /// The slot a detached window was carried out of (0 = main, n = the n-th side slot), until
    /// it is dropped somewhere: over another window the two swap (FEATURES 2.12a).
    #[serde(default)]
    pub from: Option<i32>,
    #[serde(default)]
    pub title: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub limits: Option<ExtLimits>,
    #[serde(default)]
    pub capture: Option<ExtCapture>,
}

impl ExtPinned {
    pub fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.width, self.height)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExtLayout {
    #[serde(default)]
    pub open: bool,
    #[serde(default)]
    pub view_open: bool,
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub node_id: Option<u32>,
    #[serde(default)]
    pub monitor: Option<ExtMonitor>,
    /// Original dimensions, independent of any stream renegotiation.
    #[serde(default)]
    pub base_logical: Option<[f32; 2]>,
    /// Exact per-mode Mutter scale factors, in ascending order.
    #[serde(default)]
    pub ui_scales: Vec<f64>,
    #[serde(default)]
    pub tile_gap: Option<f32>,
    /// Slot geometry is known, but the window can't be shown yet.
    #[serde(default)]
    pub blocked: Vec<String>,
    #[serde(default)]
    pub desired_width_px: Option<u32>,
    #[serde(default)]
    pub desired_height_px: Option<u32>,
    #[serde(default)]
    pub row_height: f32,
    #[serde(default)]
    pub tiles: Vec<ExtTile>,
    #[serde(default)]
    pub popups: Vec<ExtPopup>,
    #[serde(default)]
    pub pinned: Vec<ExtPinned>,
}

impl Default for ExtLayout {
    fn default() -> Self {
        Self {
            open: false,
            view_open: false,
            ready: false,
            node_id: None,
            monitor: None,
            base_logical: None,
            ui_scales: Vec::new(),
            tile_gap: None,
            blocked: Vec::new(),
            desired_width_px: None,
            desired_height_px: None,
            row_height: 0.0,
            tiles: vec![],
            popups: vec![],
            pinned: vec![],
        }
    }
}

impl ExtLayout {
    pub fn gap(&self) -> f32 {
        self.tile_gap.unwrap_or(crate::predict::TILE_GAP)
    }

    pub fn initial_size(&self) -> Option<[f32; 2]> {
        if !self.ready {
            return None;
        }
        self.base_logical.or_else(|| {
            let m = self.monitor.as_ref()?;
            (self.tiles.len() <= 1).then_some([m.width, m.height])
        }).filter(|[w, h]| *w > 0.0 && *h > 0.0)
    }

    /// Limits for any window id (tile or pinned entry).
    pub fn limits_of(&self, id: &str) -> Option<ExtLimits> {
        self.tiles
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| t.limits)
            .or_else(|| self.pinned.iter().find(|p| p.id == id).and_then(|p| p.limits))
    }
    /// How to capture any window or popup. Without word from the extension (or with an older
    /// one) it is cut out of the monitor's stream at its place in the layout.
    pub fn capture_of(&self, id: &str) -> Option<ExtCapture> {
        let m = self.monitor.as_ref()?;
        let from_monitor = |r: Rect| ExtCapture { node: 0, x: r.x, y: r.y, width: m.width, height: m.height };
        self.tiles.iter().find(|t| t.id == id).map(|t| t.capture.unwrap_or(from_monitor(t.rect())))
            .or_else(|| self.pinned.iter().find(|p| p.id == id).map(|p| p.capture.unwrap_or(from_monitor(p.rect()))))
            .or_else(|| self.popups.iter().find(|p| p.id == id).map(|p| p.capture.unwrap_or(from_monitor(p.rect()))))
    }

    /// The streams the layout refers to, besides the monitor's.
    pub fn capture_nodes(&self) -> std::collections::HashSet<u32> {
        let all = self.tiles.iter().map(|t| t.capture).chain(self.pinned.iter().map(|p| p.capture)).chain(self.popups.iter().map(|p| p.capture));
        all.flatten().map(|c| c.node).filter(|n| *n != 0).collect()
    }

    /// GNOME scale of the monitor (1 if unknown).
    pub fn scale(&self) -> f32 {
        self.monitor.as_ref().map(|m| m.scale).filter(|s| *s > 0.0).unwrap_or(1.0)
    }
}
