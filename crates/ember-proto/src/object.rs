//! Typed objects (PLAN 12.2): a small, host-defined set of things widgets can show, offer and
//! accept, so drag and drop works between any two modules, including ones written later.
//!
//! Placeholder for phase 1: the types exist so panels and nodes can already declare what they
//! offer and accept; the host does not implement dragging yet.

use alloc::string::String;
use serde::{Deserialize, Serialize};

use crate::PanelId;
use crate::scene::NodeId;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
pub enum ObjectKind {
    AudioNode,
    File,
    Window,
    /// A number, e.g. a volume.
    Number,
    Text,
    Link,
    /// A 3D model or module-made 3D object (PLAN 12.2a).
    Model3d,
    /// Later kinds, by name, until they get their own variant (needs an ABI bump).
    Other(String),
}

/// A handle to one typed object. `id` is meaningful to the host for host-backed kinds
/// (PipeWire node id, file path, `win:<id>`), or to the offering module for module-backed ones.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
pub struct ObjectRef {
    pub kind: ObjectKind,
    pub id: String,
    /// Short label for the hand-held preview.
    pub label: String,
}

/// Where something was dropped.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum DropTarget {
    /// Panel pixels.
    Panel { panel: PanelId, x: f32, y: f32 },
    Node(NodeId),
}

/// A module offers or withdraws an object it shows (so the host can let the user pick it up).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum ObjectUpdate {
    /// The object is shown at this panel rectangle (panel px) and can be picked up there.
    OfferOnPanel { panel: PanelId, rect: [f32; 4], object: ObjectRef },
    /// The object is this scene node.
    OfferNode { node: NodeId, object: ObjectRef },
    Withdraw { object: ObjectRef },
}
