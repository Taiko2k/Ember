//! The Halcyon host <-> module interface (PLAN 6.3, 12).
//!
//! Modules are core WebAssembly (`wasm32-unknown-unknown`) without WASI. Everything that crosses
//! the boundary is a postcard-encoded value from this crate, written into / read from the
//! module's linear memory (see [`abi`]). The host runs **many** modules side by side; each one has
//! a host-assigned [`ModuleId`], its own state, and its own namespace of panels, scene nodes,
//! meshes and commands. The host namespaces every module-local id as `(ModuleId, local id)`, so
//! modules never collide and a module never sees another module's ids.
//!
//! Data flow, per change and not per draw call:
//! - host -> module: [`Init`] once per instance, then [`Update`] (input events, poses, frame
//!   time, results of earlier commands, D-Bus signals) whenever something happened.
//! - module -> host: [`Output`] only when something changed: retained panel updates (display
//!   lists, see [`display`]), scene node updates ([`scene`]), commands ([`Command`]) and typed
//!   object declarations ([`object`]).
//!
//! **Versioning.** [`ABI_VERSION`] covers the exported function set *and* every message type in
//! this crate; the display list additionally carries `display::DISPLAY_LIST_VERSION`. The
//! host refuses a module that reports another version with a clear error; changing anything here
//! is a host change and needs a host restart. Enums are append-only within one version is NOT
//! enough (postcard cannot skip an unknown variant), so every change bumps the version.
//!
//! **Module state** is owned by the module and opaque to the host ([`StateEnvelope`]). Invariant
//! for module authors: state may only change inside an `update` that reports a change (returns
//! an [`Output`]); the host snapshots the state after each such update for crash recovery.

extern crate alloc;

pub mod display;
pub mod hints;
pub mod object;
pub mod scene;
pub mod windows;

#[cfg(feature = "guest")]
pub mod guest;

use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

#[doc(hidden)]
pub use serde as __serde;

pub use object::{ObjectKind, ObjectRef};
pub use scene::{MeshUpdate, NodeUpdate};

/// Version of the exported function set and of every message in this crate.
/// 2: display.rs (halcyon-ui display lists) finished; old guests are rejected at load.
/// 3: theme data and clock events, window placement output (`Output::windows`), `Capability::Windows`.
pub const ABI_VERSION: u32 = 3;

/// Default levels in percent for the dashboard's Settings signal.
pub const DEFAULT_SYSTEM_VOLUME: u8 = 100;
pub const DEFAULT_MEDIA_VOLUME: u8 = 80;

/// The raw ABI: export/import names, reply packing and status codes.
pub mod abi {
    /// `abi_version() -> u32`: must equal [`crate::ABI_VERSION`]; called before anything else.
    pub const EXPORT_ABI_VERSION: &str = "abi_version";
    /// `input_buf(len: u32) -> u32`: returns a pointer to `len` writable bytes owned by the module.
    /// The host writes the argument of the next call there.
    pub const EXPORT_INPUT_BUF: &str = "input_buf";
    /// `init(len: u32) -> u64`: argument [`crate::Init`]; reply (packed) [`crate::ModuleInfo`].
    /// Starts a fresh default state.
    pub const EXPORT_INIT: &str = "init";
    /// `update(len: u32) -> u64`: argument [`crate::Update`]; reply 0 = nothing changed, else
    /// packed [`crate::Output`].
    pub const EXPORT_UPDATE: &str = "update";
    /// `save_state() -> u64`: packed [`crate::StateEnvelope`].
    pub const EXPORT_SAVE_STATE: &str = "save_state";
    /// `restore_state(len: u32) -> i32`: argument [`crate::StateEnvelope`]; one of `RESTORE_*`.
    pub const EXPORT_RESTORE_STATE: &str = "restore_state";
    /// The module's linear memory.
    pub const EXPORT_MEMORY: &str = "memory";

    /// Import module name.
    pub const IMPORT_MODULE: &str = "halcyon";
    /// `halcyon.log(level: u32, ptr: u32, len: u32)`: one UTF-8 log line.
    pub const IMPORT_LOG: &str = "log";

    pub const LOG_DEBUG: u32 = 0;
    pub const LOG_INFO: u32 = 1;
    pub const LOG_WARN: u32 = 2;
    pub const LOG_ERROR: u32 = 3;

    pub const RESTORE_OK: i32 = 0;
    pub const RESTORE_BAD_BYTES: i32 = 1;
    pub const RESTORE_UNSUPPORTED_VERSION: i32 = 2;
    pub const RESTORE_REJECTED: i32 = 3;

    /// Replies are `(ptr << 32) | len` into module memory, valid until the next call.
    pub const fn pack(ptr: u32, len: u32) -> u64 {
        ((ptr as u64) << 32) | len as u64
    }
    pub const fn unpack(v: u64) -> (u32, u32) {
        ((v >> 32) as u32, (v & 0xffff_ffff) as u32)
    }
}

// ------------------------------------------------------------------------------- ids

/// Host-assigned id of a running module. Stable for the module's name for the host's lifetime
/// (it survives reloads and rollbacks).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModuleId(pub u32);

/// A panel of the calling module (module-local).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PanelId(pub u32);

/// A command issued by the calling module (module-local, chosen by the module); results refer
/// back to it.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CommandId(pub u64);

/// sRGB colour, straight alpha (the display list's colour type, shared by the whole interface).
pub use display::Rgba;

/// A rigid pose in metres; rotation as a unit quaternion (x, y, z, w).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub pos: [f32; 3],
    pub rot: [f32; 4],
}

impl Default for Pose {
    fn default() -> Self {
        Self { pos: [0.0; 3], rot: [0.0, 0.0, 0.0, 1.0] }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hand {
    Left,
    Right,
}

// ------------------------------------------------------------------------------- host -> module

/// Argument of `init`.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Init {
    pub module: Option<ModuleId>,
    /// The name the host knows the module by (its file stem or configured name).
    pub name: String,
    /// Host version string, for diagnostics only.
    pub host_version: String,
}

/// Reply of `init`: what the module is and what it wants.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct ModuleInfo {
    /// Human-readable name.
    pub name: String,
    /// The module's own version string, for diagnostics.
    pub version: String,
    /// Version of the module's saved state layout (inside [`StateEnvelope`]).
    pub state_version: u32,
    /// What the module wants to receive beyond its own panels' input.
    pub subscriptions: Vec<Topic>,
    /// Capabilities the module asks for (PLAN 12.3). The host grants a subset; a command that
    /// needs an ungranted capability fails with [`CommandResult::Denied`].
    pub capabilities: Vec<Capability>,
}

/// Something a module can subscribe to.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum Topic {
    /// An update every frame even without events (animations). Without it a module is only
    /// called when it has events.
    Frames,
    /// Head and hand poses every update (otherwise only on the module's own pointer events).
    Poses,
    /// Overlay shown/hidden and environment mode changes.
    Overlay,
    /// Frame timing (one [`Event::FrameStats`] per second).
    FrameStats,
    /// Signals of the GNOME extension (`org.halcyon.Bridge1`), forwarded as [`Event::BusSignal`].
    /// The host sends the current state again whenever the module is (re)loaded.
    Bridge,
    /// The UI theme as TOML ([`Event::Theme`]): at (re)load and whenever the theme file changes.
    Theme,
    /// Wall-clock time ([`Event::Clock`]) once a second.
    Clock,
}

/// A permission (PLAN 12.3). Coarse for now; grants are host policy.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum Capability {
    /// Drive the GNOME extension (show/hide windows, input injection).
    Bridge,
    /// Read and write the module's own settings.
    Settings,
    /// Load 3D/image assets from the filesystem.
    Assets,
    /// Place the dashboard's desktop windows in 3D ([`Output::windows`]).
    Windows,
    /// Anything later, by name.
    Other(String),
}

/// Argument of `update`. Inputs queued while the module was busy are coalesced: `dt_ms` is the
/// sum, poses are the newest, events are all kept in order.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Update {
    pub frame: u64,
    /// Monotonic host time in nanoseconds (predicted display time of the newest frame).
    pub time_ns: u64,
    /// Time since the previous update this module saw.
    pub dt_ms: f32,
    /// Only with [`Topic::Poses`] (else `None`).
    pub poses: Option<Poses>,
    pub events: Vec<Event>,
}

/// Poses in stage space (y up, metres).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq)]
pub struct Poses {
    pub head: Pose,
    /// Aim poses, `None` while the hand is not tracked.
    pub hands: [Option<Pose>; 2],
    /// The dashboard anchor (PLAN 6.4), if placed.
    pub anchor: Option<Pose>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum Event {
    /// Pointer input on one of the module's panels, in panel pixels (origin top left).
    Pointer { panel: PanelId, hand: Hand, x: f32, y: f32, kind: PointerKind },
    /// A controller button (only for modules that own the pointer focus, later; reserved).
    Button { hand: Hand, button: Button, pressed: bool },
    /// The overlay was shown or hidden ([`Topic::Overlay`]).
    OverlayVisible(bool),
    /// Another XR app is in front (true) or Halcyon is alone ([`Topic::Overlay`]).
    OverGame(bool),
    /// Result of an earlier command of this module.
    CommandResult { id: CommandId, result: CommandResult },
    /// A D-Bus signal of the extension ([`Topic::Bridge`]). `LayoutChanged`: body is the layout
    /// JSON (DBUS.md). `ItemsChanged`: body is the current `ListItems` JSON (the host fetches it),
    /// each item with an added `"icon_ok": bool` (the host can resolve its icon).
    /// `TextFocus`: body is a JSON [`TextFocus`].
    BusSignal { name: String, body: String },
    /// The complete theme TOML to apply over the built-in defaults ([`Topic::Theme`]); empty =
    /// the built-in theme.
    Theme(String),
    /// Wall-clock time ([`Topic::Clock`]): Unix seconds and the local UTC offset in seconds.
    Clock { unix_s: i64, utc_offset_s: i32 },
    /// Once a second with [`Topic::FrameStats`].
    FrameStats(FrameStats),
    /// A typed object was dropped on one of the module's panels or nodes (PLAN 12.2).
    ObjectDropped { target: object::DropTarget, object: ObjectRef },
    /// A typed object the module offered was picked up / ended up somewhere.
    ObjectPicked { object: ObjectRef },
}

/// Debounced text input focus on the dashboard monitor.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct TextFocus {
    pub focused: bool,
    /// A `win:…` id. On focus-out, this identifies the last reported window.
    pub window_id: String,
    /// Clutter.InputContentPurpose, with 0 for normal, unknown or focus-out.
    pub purpose: u32,
}

impl TextFocus {
    pub const SIGNAL: &'static str = "TextFocus";
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum PointerKind {
    Enter,
    Move,
    Leave,
    Down(Button),
    Up(Button),
    /// Smooth scroll, positive `dy` = down.
    Scroll { dx: f32, dy: f32 },
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    /// Trigger or A / X.
    Primary,
    /// B / Y.
    Secondary,
    Grip,
    Thumbstick,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum CommandResult {
    Ok(String),
    Err(String),
    /// The module lacks the capability for this command.
    Denied(Capability),
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq)]
pub struct FrameStats {
    pub fps: f32,
    pub cpu_ms_avg: f32,
    pub cpu_ms_max: f32,
    pub gpu_ms_avg: f32,
    pub gpu_ms_max: f32,
    pub stream_fps: f32,
    pub dropped: u32,
}

// ------------------------------------------------------------------------------- module -> host

/// Reply of `update` when something changed. Everything is retained by the host until replaced
/// or removed; an empty field means "no change", never "clear".
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Output {
    pub panels: Vec<PanelUpdate>,
    pub meshes: Vec<MeshUpdate>,
    pub nodes: Vec<NodeUpdate>,
    pub commands: Vec<Command>,
    pub objects: Vec<object::ObjectUpdate>,
    /// The complete placement of the dashboard's desktop windows (replaces the previous one);
    /// `None` = unchanged. Needs [`Capability::Windows`].
    pub windows: Option<windows::WindowLayout>,
}

impl Output {
    pub fn is_empty(&self) -> bool {
        self.panels.is_empty()
            && self.meshes.is_empty()
            && self.nodes.is_empty()
            && self.commands.is_empty()
            && self.objects.is_empty()
            && self.windows.is_none()
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum PanelUpdate {
    /// Create the panel or replace it entirely.
    Set { id: PanelId, desc: PanelDesc },
    /// Replace only the display list.
    Display { id: PanelId, display: display::DisplayList },
    /// Move it.
    Place { id: PanelId, placement: Placement },
    Remove { id: PanelId },
}

/// A flat UI panel: its own quad layer and swapchain on the host (PLAN 6.3), redrawn only when
/// its display list changes. The panel's logical pixel size and supersampling scale are the
/// display list's `size` and `scale`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PanelDesc {
    /// Physical width in metres; the height follows the display list's aspect.
    pub width_m: f32,
    pub placement: Placement,
    /// What to draw ([`display`]; checked against `display::DISPLAY_LIST_VERSION`).
    pub display: display::DisplayList,
    /// Whether the panel takes pointer input (hit testing, lasers end on it).
    pub interactive: bool,
    /// Typed objects that may be dropped on this panel (PLAN 12.2).
    pub accepts: Vec<ObjectKind>,
}

/// Where a panel sits.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum Placement {
    /// Relative to the dashboard anchor (PLAN 6.4: 1.2 m in front of the head at open, yaw
    /// only): x right, y up, z towards the user, metres. Dashboard module panels use the
    /// dashboard's curved coordinates when its runtime supports cylinder layers.
    Anchor(Pose),
    /// Fixed in stage space.
    Stage(Pose),
    /// Relative to a hand's grip (wrist items).
    Hand(Hand, Pose),
    /// Relative to the head (HUDs); use sparingly.
    Head(Pose),
    /// A flat panel that moves with the anchor, such as the movable keyboard.
    AnchorFlat(Pose),
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Command {
    /// Chosen by the module; [`Event::CommandResult`] refers to it. 0 = no result wanted.
    pub id: CommandId,
    pub kind: CommandKind,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum CommandKind {
    /// Call a method of the GNOME extension (`org.halcyon.Bridge1`), owner-checked by the host.
    /// `args_json` is a JSON array of the method's arguments. Needs [`Capability::Bridge`].
    Bridge { method: String, args_json: String },
    /// Store a value under the module's own settings key space. Needs [`Capability::Settings`].
    SetSetting { key: String, value_json: String },
    /// Load a glTF/GLB or image file in the background as `asset` (PLAN 12.2a). Needs
    /// [`Capability::Assets`]. The result arrives as a command result.
    LoadAsset { asset: scene::AssetId, path: String },
    /// Show a short message in VR (errors, "building..." indicators).
    Notify { text: String },
    /// A haptic pulse on a controller (strength 0..1, duration in ms). Needs no capability;
    /// the host rate-limits it and the user can turn haptics off. Appended at the end, so the
    /// ABI version did not change: older guests never send it.
    Haptic { hand: Hand, strength: f32, duration_ms: u32 },
    /// A call into the host itself, by name, with JSON arguments (e.g. `agent.stop`,
    /// `agent.approve {"id": "...", "allow": true}`). Needs [`Capability::Other`] with the
    /// namespace before the dot (`"agent"`). Appended at the end, like [`CommandKind::Haptic`].
    Host { name: String, args_json: String },
    /// A short UI feedback sound, played by the host (panned slightly towards `hand`). Needs no
    /// capability; the host rate-limits it and the user sets its volume or turns it off.
    /// Appended at the end, like [`CommandKind::Haptic`].
    Sound { hand: Hand, cue: SoundCue },
}

/// The UI sounds a module can ask for ([`CommandKind::Sound`]); the host synthesises them.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundCue {
    /// The laser moved onto a control: the softest tick.
    Hover,
    /// A click on a control: a slightly stronger tick.
    Click,
    /// A detent (a slider snapping to a marked value): short and bright.
    Tick,
    /// An on-screen keyboard key press.
    Key,
    /// A camera shutter (the host's screenshot). Appended last: the numbering is part of the ABI.
    Shutter,
    /// An object is dismissed: something hot goes out. Appended after [`SoundCue::Shutter`].
    Dismiss,
}

/// What `save_state` returns. The version lives outside the body so a newer module can read an
/// older body (migrate) and an older module can cleanly reject a newer one.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct StateEnvelope {
    pub version: u32,
    pub body: Vec<u8>,
}

/// postcard encode (host and guest).
pub fn encode<T: Serialize>(v: &T) -> Result<Vec<u8>, postcard::Error> {
    postcard::to_allocvec(v)
}

/// postcard decode (host and guest).
pub fn decode<'a, T: Deserialize<'a>>(b: &'a [u8]) -> Result<T, postcard::Error> {
    postcard::from_bytes(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn sound_cues_keep_their_numbers() {
        use SoundCue::*;
        for (i, cue) in [Hover, Click, Tick, Key, Shutter, Dismiss].into_iter().enumerate() {
            assert_eq!(encode(&cue).unwrap(), [i as u8], "{cue:?}: older modules send the old numbers");
        }
    }

    #[test]
    fn roundtrip_output() {
        let out = Output {
            panels: vec![PanelUpdate::Set {
                id: PanelId(1),
                desc: PanelDesc {
                    width_m: 0.4,
                    placement: Placement::Anchor(Pose::default()),
                    display: display::DisplayList::new([400.0, 200.0], 2.0),
                    interactive: true,
                    accepts: vec![ObjectKind::File],
                },
            }],
            nodes: vec![NodeUpdate::Remove { id: scene::NodeId(4) }],
            ..Default::default()
        };
        let b = encode(&out).unwrap();
        let back: Output = decode(&b).unwrap();
        assert_eq!(back.panels, out.panels);
        assert_eq!(back.nodes, out.nodes);
    }

    #[test]
    fn pack_unpack() {
        assert_eq!(abi::unpack(abi::pack(0x1234, 99)), (0x1234, 99));
    }
}
