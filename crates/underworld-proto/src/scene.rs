//! Scene nodes: 3D objects a module puts into the depth-tested projection layer (PLAN 6.3,
//! 12.2a). Phase 1 hosts accept and retain these but do not draw them yet; the shape is fixed now
//! so procedural meshes, imported glTF/GLB models and grabbable typed objects fit without an
//! interface break.
//!
//! - A node has a parent (another node of the same module, or a [`Space`] root), a local
//!   [`Transform`], an optional [`MeshRef`] and a [`Material`].
//! - Meshes come from three places: built-in primitives, assets the host loaded from a file
//!   ([`crate::CommandKind::LoadAsset`]), or mesh data the module streams itself
//!   ([`MeshUpdate`]). The host uploads mesh data off the frame thread.
//! - A node can stand for a typed object ([`crate::ObjectRef`]) so it can be grabbed and dropped.

use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::{Hand, ObjectKind, ObjectRef, PanelId, Rgba};

/// A scene node of the calling module (module-local).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

/// Mesh data streamed by the calling module (module-local).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MeshId(pub u32);

/// An asset (glTF/GLB model or image) loaded by the host on the module's request
/// (module-local id, chosen by the module in `LoadAsset`).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AssetId(pub u32);

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum NodeUpdate {
    /// Create or replace a node.
    Set { id: NodeId, node: Node },
    /// Move only (the cheap, frequent case).
    Transform { id: NodeId, transform: Transform },
    Visible { id: NodeId, visible: bool },
    /// Removes the node and its children.
    Remove { id: NodeId },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Node {
    pub parent: Parent,
    pub transform: Transform,
    pub mesh: Option<MeshRef>,
    pub material: Material,
    pub visible: bool,
    /// The typed object this node stands for, if it can be grabbed (PLAN 12.2).
    pub object: Option<ObjectRef>,
    /// Typed objects that may be dropped onto this node.
    pub accepts: Vec<ObjectKind>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum Parent {
    /// Another node of the same module.
    Node(NodeId),
    /// A root space.
    Space(Space),
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum Space {
    /// Stage space (y up, floor at 0).
    Stage,
    /// The dashboard anchor (moves with the dashboard).
    Anchor,
    /// A hand's grip pose.
    Hand(Hand),
    Head,
    /// One of the module's panels (x right, y up, origin at the panel centre, metres).
    Panel(PanelId),
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub translation: [f32; 3],
    /// Unit quaternion (x, y, z, w).
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl Default for Transform {
    fn default() -> Self {
        Self { translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum MeshRef {
    Builtin(BuiltinMesh),
    /// A whole loaded asset (all meshes of a glTF scene), or one mesh of it by index.
    Asset { asset: AssetId, mesh: Option<u32> },
    /// Mesh data the module streamed with [`MeshUpdate`].
    Inline(MeshId),
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinMesh {
    /// -1..1 cube.
    Cube,
    /// -1..1 quad in xy, facing +z.
    Quad,
    /// Unit-radius UV sphere.
    Sphere,
    /// Unit-radius, unit-height cylinder along y.
    Cylinder,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Material {
    pub base_color: Rgba,
    /// Texture from a loaded image asset (multiplied with `base_color`).
    pub texture: Option<AssetId>,
    /// Lit like the controllers (false) or flat colour (true).
    pub unlit: bool,
    /// Alpha blending instead of opaque.
    pub blend: bool,
}

impl Default for Material {
    fn default() -> Self {
        Self { base_color: Rgba([255, 255, 255, 255]), texture: None, unlit: false, blend: false }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum MeshUpdate {
    /// Define or replace a whole mesh.
    Set { id: MeshId, mesh: MeshData },
    /// Streaming for big meshes: start a mesh, append chunks, then `Finish`. The previous
    /// version (if any) stays drawn until `Finish`.
    Begin { id: MeshId, vertex_count: u32, index_count: u32 },
    Append { id: MeshId, chunk: MeshData },
    Finish { id: MeshId },
    Remove { id: MeshId },
}

/// Triangle-list mesh data. `normals` and `uvs` are either empty or one per position.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct MeshData {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    /// Debug label.
    pub label: String,
}
