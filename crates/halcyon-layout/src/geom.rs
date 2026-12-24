//! Small geometry helpers: poses, rays, logical-pixel rectangles.
//!
//! Conventions: right-handed, x right, y up, -z forward (OpenXR). A panel's
//! local frame has +x right, +y up and +z towards the viewer (its front).

use glam::{Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pose {
    pub position: Vec3,
    pub rotation: Quat,
}

impl Pose {
    pub const IDENTITY: Pose = Pose { position: Vec3::ZERO, rotation: Quat::IDENTITY };

    pub fn new(position: Vec3, rotation: Quat) -> Self {
        Self { position, rotation }
    }

    /// Local point to parent space.
    pub fn transform_point(&self, p: Vec3) -> Vec3 {
        self.position + self.rotation * p
    }

    /// Parent-space point to local space.
    pub fn inverse_transform_point(&self, p: Vec3) -> Vec3 {
        self.rotation.inverse() * (p - self.position)
    }

    /// `self * child`: the child pose (given in self's frame) in self's parent frame.
    pub fn compose(&self, child: &Pose) -> Pose {
        Pose { position: self.transform_point(child.position), rotation: (self.rotation * child.rotation).normalize() }
    }

    /// Front-facing normal (+z in local space).
    pub fn normal(&self) -> Vec3 {
        self.rotation * Vec3::Z
    }
}

impl Default for Pose {
    fn default() -> Self {
        Self::IDENTITY
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ray {
    pub origin: Vec3,
    /// Unit direction.
    pub dir: Vec3,
}

impl Ray {
    pub fn new(origin: Vec3, dir: Vec3) -> Self {
        Self { origin, dir: dir.normalize_or_zero() }
    }
    pub fn at(&self, t: f32) -> Vec3 {
        self.origin + self.dir * t
    }
}

/// Rectangle in GNOME logical pixels on the virtual monitor (origin top-left, y down).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn center(&self) -> Vec2 {
        Vec2::new(self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
    pub fn size(&self) -> Vec2 {
        Vec2::new(self.w, self.h)
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, p: Vec2) -> bool {
        p.x >= self.x && p.x <= self.right() && p.y >= self.y && p.y <= self.bottom()
    }
    /// Distance from a point to the rectangle (0 inside).
    pub fn distance_to(&self, p: Vec2) -> f32 {
        let dx = (self.x - p.x).max(0.0).max(p.x - self.right());
        let dy = (self.y - p.y).max(0.0).max(p.y - self.bottom());
        (dx * dx + dy * dy).sqrt()
    }
}

/// Intersect a ray with the plane of `pose`. Returns `(t, local_xy_in_metres)` for a front-side hit.
pub fn ray_plane(ray: &Ray, pose: &Pose) -> Option<(f32, Vec2)> {
    let n = pose.normal();
    let denom = ray.dir.dot(n);
    if denom >= -1e-6 {
        return None; // parallel or hitting the back
    }
    let t = (pose.position - ray.origin).dot(n) / denom;
    if t < 0.0 {
        return None;
    }
    let local = pose.inverse_transform_point(ray.at(t));
    Some((t, Vec2::new(local.x, local.y)))
}
