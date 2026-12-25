//! The photo printer as a thing in the room: a 3D body behind its controls, a hood on top with a
//! tube that fills as it works and a flag with the number of pictures in its queue, and the way
//! pictures come out of the slot. Where models can't be drawn it is a sheet like other gizmos.

use std::f32::consts::TAU;
use std::sync::OnceLock;

use glam::{Mat4, Vec2, Vec3};
use halcyon_models::{Model, PRINTER_SHEET, PhotoPrinter, photo_printer};
use halcyon_proto::PanelId;

use super::gizmo::{Doing, Gizmo};
use super::{Files, NUMBER, Object, PANELS, Stuff, gun};
use crate::gfx::mesh;

/// Halcyon's cyan, linear.
const ACCENT: [f32; 4] = [0.089, 0.761, 1.0, 1.0];
/// A picture takes this long out of the slot, s, and the next one follows after a pause.
pub(super) const RISE_S: f64 = 0.9;
pub(super) const NEXT_S: f64 = 0.45;
/// The printer dips when a picture has left it, m, and is back after about this, s.
const DIP: f32 = 0.006;
const DIP_S: f64 = 0.12;

fn shape() -> &'static PhotoPrinter {
    static SHAPE: OnceLock<PhotoPrinter> = OnceLock::new();
    SHAPE.get_or_init(|| photo_printer(ACCENT))
}

/// All models of the file objects for the renderer: the guns' first, then the printer's parts.
pub fn meshes() -> Vec<mesh::Mesh> {
    let vertex = |v: &halcyon_models::Vertex| mesh::Vertex { pos: v.pos, normal: v.normal, color: v.color, emissive: v.emissive };
    let of = |m: &Model| mesh::Mesh { vertices: m.vertices.iter().map(vertex).collect(), indices: m.indices.clone(), solid_indices: m.solid_indices, loaded: m.loaded.clone() };
    let s = shape();
    let mut all = gun::meshes();
    all.extend([&s.body, &s.hood, &s.light].map(of));
    all
}

/// What the flag says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    /// It isn't set up, or has a question.
    Asks,
    /// Something went wrong, and nothing else goes on.
    Failed,
    /// So many pictures are still to come.
    Queue(usize),
}

impl Flag {
    fn of(g: &Gizmo) -> Self {
        let left = g.bars.iter().filter(|b| b.doing != Doing::Failed).count();
        match g.bars.len() {
            _ if g.needs.is_some() => Self::Asks,
            n if n > 0 && left == 0 => Self::Failed,
            _ => Self::Queue(left),
        }
    }
}

fn printer(o: &Object) -> Option<&Gizmo> {
    match &o.stuff {
        Stuff::Gizmo(g) if g.extra.printer => Some(g),
        _ => None,
    }
}

/// How far it reaches above its sheet, m.
pub(super) fn rise(o: &Object) -> f32 {
    if printer(o).is_some() { shape().rise } else { 0.0 }
}

/// The flag, where its middle is for [`super::object::Body::place`], and half its size.
pub(super) fn flag(o: &Object) -> Option<(Flag, Vec3, Vec2)> {
    let s = &shape().hood.name_screen;
    Some((Flag::of(printer(o)?), Vec3::Y * o.body.half.y + Vec3::from(s.center), s.half.into()))
}

/// The slot that its results come out of, for [`super::object::Body::place`].
pub(super) fn slot(o: &Object) -> Option<Vec3> {
    printer(o).map(|_| Vec3::Y * o.body.half.y + Vec3::from(shape().hood.muzzle))
}

impl Files {
    /// The models to draw.
    pub fn models(&self) -> Vec<mesh::Instance> {
        let mut all = self.gun_models();
        if !self.flat_guns {
            all.extend(self.objects.iter().filter(|(_, o)| !o.menu_proxy).filter_map(|(id, o)| Some(self.parts(*id, o, printer(o)?))).flatten());
        }
        all
    }

    fn parts(&self, id: u32, o: &Object, g: &Gizmo) -> impl Iterator<Item = mesh::Instance> {
        let (b, s) = (&o.body, shape());
        let first = gun::MODELS;
        let dip = if self.now < g.printed { 0.0 } else { DIP * (-(self.now - g.printed) / DIP_S).exp() as f32 };
        let stand = Mat4::from_scale_rotation_translation(Vec3::splat(b.presence(self.now).max(0.001)), b.shown_rot(self.eye), b.pos - Vec3::Y * dip);
        let top = stand * Mat4::from_translation(Vec3::Y * b.half.y);
        // Not known how far: a short piece goes to and fro.
        let done = g.busy.as_ref().map(|(percent, _)| percent.map_or_else(
            || (0.4 + 0.4 * (self.now as f32 * TAU * 0.4).sin(), 0.2),
            |p| (0.0, (f32::from(p.min(100)) / 100.0).max(0.03)),
        ));
        let part = move |k: usize, panel: u32, loaded: bool, model: Mat4| mesh::Instance { mesh: first + k, loaded, picture: PanelId(id * PANELS + panel), model };
        let light = done.map(|(from, long)| {
            let at = Vec3::from(s.tube.0) + Vec3::X * s.tube.1 * from;
            // It has no glass, so its panel makes no difference: it is one without a model of its own.
            part(2, 1, false, top * Mat4::from_translation(at) * Mat4::from_scale(Vec3::new(long, 1.0, 1.0)))
        });
        let stretched = Vec3::new(b.half.x / PRINTER_SHEET[0], b.half.y / PRINTER_SHEET[1], 1.0);
        [part(0, 0, false, stand * Mat4::from_scale(stretched)), part(1, NUMBER, done.is_some(), top)].into_iter().chain(light)
    }
}
