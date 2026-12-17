//! Window placement (PLAN 3.4, 6.3): which part of the dashboard stream goes where in 3D.
//!
//! The module that owns the dashboard decides the placement (flat for one or two windows,
//! curved for three or more, popups in front of their parents, docks and detached windows) from
//! the extension's layout, and sends it whole whenever it changes. The host crops each panel's
//! `source` out of the stream into its own quad layer, hit-tests lasers against the panels,
//! maps hits back to virtual-monitor pixels for the extension's pointer calls, and builds the
//! laser occluders. The host never re-derives the placement per frame: it only resolves
//! [`Placement`] frames (the anchor moves, hands move).

use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::Placement;

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct WindowLayout {
    /// Draw order, back to front (tiles, docks, detached, then popups).
    pub panels: Vec<WindowPanel>,
    /// True when the row wraps around the user (three or more tiles).
    pub curved: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowInstance {
    Tile,
    DockedLeft,
    DockedRight,
    Detached,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct WindowPanel {
    /// The extension's window id (`win:<id>`); for a popup, the popup's own id.
    pub window: String,
    /// `Some(parent id)` for popups, menus and dialogs.
    pub popup_of: Option<String>,
    pub instance: WindowInstance,
    /// Centre of the quad; its front is +z.
    pub placement: Placement,
    /// Width and height in metres.
    pub size_m: [f32; 2],
    /// The cut-out on the virtual monitor in logical px: x, y, width, height.
    pub source: [f32; 4],
    /// Rounded-corner radius in metres.
    pub corner_radius_m: f32,
    pub opacity: f32,
    pub interactive: bool,
}
