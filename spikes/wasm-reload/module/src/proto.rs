//! The host <-> module interface. Compiled into both sides (the host pulls this file in with
//! `#[path]`; in phase 1 this becomes its own small crate).
//!
//! Wire format: postcard. Everything crossing the boundary is plain retained data.
//!
//! Changing anything in this file is an interface change: bump `ABI_VERSION`. The host
//! refuses modules that report a different version, and a host rebuild means a restart (PLAN 6.3).

#![allow(dead_code)] // each side uses a subset

use serde::{Deserialize, Serialize};

/// Version of the exported function set AND the message layout below.
pub const ABI_VERSION: u32 = 1;

/// Version of the module's own saved state. Owned by the module, not checked by the host.
pub const STATE_VERSION: u32 = 1;

// ---- host -> module ---------------------------------------------------------------------

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Input {
    pub frame: u64,
    /// Time since the previous update the module saw (may span several frames if it was slow).
    pub dt_ms: f32,
    pub controller: Pose,
    pub events: Vec<Event>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq)]
pub struct Pose {
    pub pos: [f32; 3],
    pub rot: [f32; 4],
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
pub enum Event {
    /// Trigger click at panel pixel coordinates.
    Click { x: f32, y: f32 },
}

// ---- module -> host ---------------------------------------------------------------------

/// Returned only when something changed; "nothing changed" is a zero-length reply with no
/// allocation or decode on the host side.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Output {
    /// Full replacement display list for the panel (retained until replaced).
    pub panel: Option<Vec<DrawCmd>>,
    /// Upserts of scene nodes (retained by id).
    pub nodes: Vec<NodeUpdate>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum DrawCmd {
    Rect { x: f32, y: f32, w: f32, h: f32, radius: f32, rgba: u32 },
    Text { x: f32, y: f32, size: f32, rgba: u32, text: String },
    Image { x: f32, y: f32, w: f32, h: f32, id: u32 },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct NodeUpdate {
    pub id: u32,
    pub pos: [f32; 3],
    pub rgba: u32,
}

// ---- saved state envelope -----------------------------------------------------------------

/// What `save_state` returns. The version lives outside the body so a newer module can read an
/// older body (migrate) and an older module can cleanly reject a newer one.
#[derive(Serialize, Deserialize)]
pub struct StateEnvelope {
    pub version: u32,
    pub body: Vec<u8>,
}

/// Module -> host log levels for the `underworld.log` import.
pub const LOG_INFO: u32 = 0;
pub const LOG_ERROR: u32 = 1;

/// Restore status codes returned by the `restore_state` export.
pub const RESTORE_OK: i32 = 0;
pub const RESTORE_BAD_BYTES: i32 = 1;
pub const RESTORE_UNSUPPORTED_VERSION: i32 = 2;
pub const RESTORE_REJECTED: i32 = 3;
