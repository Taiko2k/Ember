//! Dashboard layout logic for Ember: pure Rust, no I/O, no GPU. Builds for native and `wasm32-unknown-unknown`.
//!
//! See `README.md` for the extension/VR split.

pub mod border;
pub mod ext;
pub mod geom;
pub mod grab;
pub mod interact;
pub mod place;
pub mod predict;
pub mod spec;
pub mod state;

pub use border::{BorderStyle, outline_half, perimeter, perimeter_param};
pub use ext::*;
pub use geom::{ray_plane, Pose, Ray, Rect};
pub use interact::*;
pub use place::*;
pub use state::*;

use serde::{Deserialize, Serialize};

/// Everything VR keeps between frames, serde-able so a reloaded module can pick it up (postcard/json).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutState {
    pub anchor: Anchor,
    pub settings: LayoutSettings,
    pub pins: PinState,
    pub dashboard: DashboardState,
    pub modes: ModeSwitcher,
}

impl LayoutState {
    pub fn new(anchor: Anchor) -> Self {
        Self {
            anchor,
            settings: LayoutSettings::default(),
            pins: PinState::default(),
            dashboard: DashboardState::default(),
            modes: ModeSwitcher::default(),
        }
    }

    /// Feed one extension report: updates the mirrored state and returns the placement for this frame.
    pub fn update(&mut self, layout: &ExtLayout, wrists: &Wrists) -> Placement {
        self.dashboard.reconcile(layout);
        self.modes.on_layout(layout.window_mode);
        // Forget per-window state of windows that are no longer pinned (dock scales belong to the dock).
        self.pins.detached.retain(|id, _| layout.pinned.iter().any(|p| &p.id == id && p.mode == PinMode::Detached));
        self.pins.dock_scale.retain(|id, _| layout.pinned.iter().any(|p| &p.id == id && p.mode != PinMode::Detached));
        place(layout, &self.anchor, &self.settings, &self.pins, wrists, self.dashboard.overlay == Overlay::Visible)
    }

    /// Detach a window exactly where its tile is now (unlock button, FEATURES 4.10): remember the tile's pose.
    pub fn remember_detach_pose(&mut self, window: &str, placement: &Placement) {
        if let Some(t) = placement.tile(window) {
            self.pins.detached.insert(window.to_owned(), t.pose);
        }
    }
}
