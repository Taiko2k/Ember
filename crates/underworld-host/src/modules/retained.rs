//! What the modules told the host, retained on the frame thread until replaced: panels (drawn as
//! quad layers), window placements, scene nodes and meshes (kept, not drawn yet: PLAN 12.2a),
//! offered objects, and the commands to execute.

use std::collections::BTreeMap;

use underworld_proto::display::{DISPLAY_LIST_VERSION, DisplayList};
use underworld_proto::object::{ObjectRef, ObjectUpdate};
use underworld_proto::scene::{MeshId, MeshUpdate, Node, NodeId, NodeUpdate};
use underworld_proto::windows::WindowLayout;
use underworld_proto::{Command, ModuleId, Output, PanelDesc, PanelId, PanelUpdate};

#[derive(Clone, Debug)]
pub struct RetainedPanel {
    pub desc: PanelDesc,
    /// Bumped on every change of the display list (the panel redraws only then).
    pub revision: u64,
}

impl RetainedPanel {
    /// Logical size in panel px.
    pub fn size(&self) -> [f32; 2] {
        self.desc.display.size
    }

    pub fn height_m(&self) -> f32 {
        let [w, h] = self.size();
        if w <= 0.0 { 0.0 } else { self.desc.width_m * h / w }
    }
}

/// An object a module offers on one of its panels (a launcher item, a control).
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub panel: PanelId,
    /// Panel px: x, y, w, h.
    pub rect: [f32; 4],
    pub object: ObjectRef,
}

#[derive(Default)]
pub struct Retained {
    pub panels: BTreeMap<(ModuleId, PanelId), RetainedPanel>,
    pub nodes: BTreeMap<(ModuleId, NodeId), Node>,
    /// Mesh vertex counts (the data itself is dropped until the 3D renderer exists).
    pub meshes: BTreeMap<(ModuleId, MeshId), usize>,
    /// Offered objects by (module, object id).
    pub objects: BTreeMap<(ModuleId, String), Offer>,
    /// The latest window placement of each module that sent one (needs Capability::Windows,
    /// checked by the caller).
    pub windows: BTreeMap<ModuleId, WindowLayout>,
    revision: u64,
}

impl Retained {
    fn bump(&mut self) -> u64 {
        self.revision += 1;
        self.revision
    }

    /// Applies one output. `fresh`: the module just (re)started and re-sent everything, so its
    /// old panels/nodes are dropped first. Returns the commands to execute and the problems found.
    pub fn apply(&mut self, m: ModuleId, fresh: bool, out: Output) -> (Vec<Command>, Vec<String>) {
        let mut problems = Vec::new();
        if fresh {
            // Keep panels whose desc is re-sent below from blinking: remove only what is not re-set.
            let resent: Vec<PanelId> = out
                .panels
                .iter()
                .filter_map(|p| if let PanelUpdate::Set { id, .. } = p { Some(*id) } else { None })
                .collect();
            self.panels.retain(|(mm, id), _| *mm != m || resent.contains(id));
            self.nodes.retain(|(mm, _), _| *mm != m);
            self.meshes.retain(|(mm, _), _| *mm != m);
            self.objects.retain(|(mm, _), _| *mm != m);
            self.windows.remove(&m);
        }
        let check = |d: &DisplayList, problems: &mut Vec<String>| {
            if d.version != DISPLAY_LIST_VERSION {
                problems.push(format!("display list version {} (host speaks {DISPLAY_LIST_VERSION})", d.version));
                false
            } else {
                true
            }
        };
        for p in out.panels {
            match p {
                PanelUpdate::Set { id, desc } => {
                    if !check(&desc.display, &mut problems) {
                        continue;
                    }
                    let unchanged = self.panels.get(&(m, id)).is_some_and(|old| old.desc == desc);
                    if !unchanged {
                        let revision = self.bump();
                        self.panels.insert((m, id), RetainedPanel { desc, revision });
                    }
                }
                PanelUpdate::Display { id, display } => {
                    if !check(&display, &mut problems) {
                        continue;
                    }
                    let rev = self.bump();
                    match self.panels.get_mut(&(m, id)) {
                        Some(p) => {
                            p.desc.display = display;
                            p.revision = rev;
                        }
                        None => problems.push(format!("display list for unknown panel {id:?}")),
                    }
                }
                PanelUpdate::Place { id, placement } => match self.panels.get_mut(&(m, id)) {
                    Some(p) => p.desc.placement = placement,
                    None => problems.push(format!("placement for unknown panel {id:?}")),
                },
                PanelUpdate::Remove { id } => {
                    self.panels.remove(&(m, id));
                }
            }
        }
        for u in out.meshes {
            match u {
                MeshUpdate::Set { id, mesh } => {
                    self.meshes.insert((m, id), mesh.positions.len());
                }
                MeshUpdate::Begin { id, vertex_count, .. } => {
                    self.meshes.insert((m, id), vertex_count as usize);
                }
                MeshUpdate::Append { .. } | MeshUpdate::Finish { .. } => {}
                MeshUpdate::Remove { id } => {
                    self.meshes.remove(&(m, id));
                }
            }
        }
        for u in out.nodes {
            match u {
                NodeUpdate::Set { id, node } => {
                    self.nodes.insert((m, id), node);
                }
                NodeUpdate::Transform { id, transform } => match self.nodes.get_mut(&(m, id)) {
                    Some(n) => n.transform = transform,
                    None => problems.push(format!("transform for unknown node {id:?}")),
                },
                NodeUpdate::Visible { id, visible } => {
                    if let Some(n) = self.nodes.get_mut(&(m, id)) {
                        n.visible = visible;
                    }
                }
                NodeUpdate::Remove { id } => {
                    // The node and (transitively) its children.
                    let mut gone = vec![id];
                    while let Some(g) = gone.pop() {
                        self.nodes.remove(&(m, g));
                        let kids: Vec<NodeId> = self
                            .nodes
                            .iter()
                            .filter(|((mm, _), n)| *mm == m && n.parent == underworld_proto::scene::Parent::Node(g))
                            .map(|((_, k), _)| *k)
                            .collect();
                        gone.extend(kids);
                    }
                }
            }
        }
        for o in out.objects {
            match o {
                ObjectUpdate::OfferOnPanel { panel, rect, object } => {
                    self.objects.insert((m, object.id.clone()), Offer { panel, rect, object });
                }
                ObjectUpdate::Withdraw { object } => {
                    self.objects.remove(&(m, object.id));
                }
                // Scene-node objects: not tracked until the 3D renderer exists.
                ObjectUpdate::OfferNode { .. } => {}
            }
        }
        if let Some(w) = out.windows {
            self.windows.insert(m, w);
        }
        (out.commands, problems)
    }
}

impl Retained {
    /// The offered object under panel px `(x, y)` of a module's panel (GetContext).
    pub fn object_at(&self, m: ModuleId, panel: PanelId, x: f32, y: f32) -> Option<&Offer> {
        self.objects
            .iter()
            .filter(|((mm, _), o)| *mm == m && o.panel == panel)
            .map(|(_, o)| o)
            .find(|o| x >= o.rect[0] && y >= o.rect[1] && x < o.rect[0] + o.rect[2] && y < o.rect[1] + o.rect[3])
    }

    /// An offered object by id, from any module.
    #[cfg(test)]
    pub fn object(&self, id: &str) -> Option<(ModuleId, &Offer)> {
        self.objects.iter().find(|((_, oid), _)| oid == id).map(|((m, _), o)| (*m, o))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use underworld_proto::ObjectKind;

    #[test]
    fn objects_are_replaced_and_withdrawn() {
        let mut r = Retained::default();
        let m = ModuleId(1);
        let obj = |id: &str| ObjectRef { kind: ObjectKind::Window, id: id.into(), label: id.into() };
        let offer = |id: &str, x: f32| ObjectUpdate::OfferOnPanel { panel: PanelId(1), rect: [x, 0.0, 10.0, 10.0], object: obj(id) };
        for _ in 0..3 {
            r.apply(m, false, Output { objects: vec![offer("a", 0.0), offer("b", 20.0)], ..Default::default() });
        }
        assert_eq!(r.objects.len(), 2, "re-offers replace, not append");
        assert_eq!(r.object_at(m, PanelId(1), 25.0, 5.0).map(|o| o.object.id.as_str()), Some("b"));
        r.apply(m, false, Output { objects: vec![ObjectUpdate::Withdraw { object: obj("a") }], ..Default::default() });
        assert!(r.object("a").is_none() && r.object("b").is_some());
        r.apply(m, false, Output { windows: Some(WindowLayout::default()), ..Default::default() });
        assert!(r.windows.contains_key(&m));
        r.apply(m, true, Output::default());
        assert!(r.objects.is_empty(), "a fresh module re-offers everything");
    }
}
