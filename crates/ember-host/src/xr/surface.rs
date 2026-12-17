//! Common geometry for flat panels and the inside of an OpenXR cylinder layer.

use glam::{Quat, Vec3};

/// Matches PANEL_SEGMENTS in panel_curve.glsl.
pub fn vertex_count(half_angle: f32) -> u32 {
    if half_angle == 0.0 { 6 } else { 48 * 6 }
}

/// Curve a panel around the dashboard axis, preserving its arc distance from the centre.
pub fn bend(pos: Vec3, rot: Quat, radius: f32, offset: f32) -> (Vec3, Quat, f32) {
    let angle = pos.x / radius;
    let surface_radius = radius - offset;
    let (sin, cos) = angle.sin_cos();
    let bent = Vec3::new(surface_radius * sin, pos.y, pos.z + surface_radius * (1.0 - cos));
    (bent, Quat::from_rotation_y(-angle) * rot, surface_radius)
}

pub fn half_angle(half_width: f32, radius: f32) -> f32 {
    if radius > 0.0 { half_width / radius } else { 0.0 }
}

/// Map panel coordinates in metres (x along the arc, y vertical) onto the surface.
pub fn point(x: f32, y: f32, radius: f32) -> Vec3 {
    if radius == 0.0 {
        return Vec3::new(x, y, 0.0);
    }
    let angle = x / radius;
    let sag = (angle * 0.5).sin();
    Vec3::new(radius * angle.sin(), y, 2.0 * radius * sag * sag)
}

pub fn tangent(rot: Quat, x: f32, radius: f32) -> Quat {
    rot * Quat::from_rotation_y(-half_angle(x, radius))
}

/// Intersect a local ray with the front of a panel's surface. The returned x is arc length.
pub fn ray_hit(origin: Vec3, dir: Vec3, radius: f32) -> Option<(f32, f32, f32)> {
    if radius == 0.0 {
        if dir.z >= -1e-4 {
            return None;
        }
        let t = -origin.z / dir.z;
        let p = origin + dir * t;
        return (t > 0.0).then_some((t, p.x, p.y));
    }

    let dz = origin.z - radius;
    let a = dir.x * dir.x + dir.z * dir.z;
    let b = origin.x * dir.x + dz * dir.z;
    let c = origin.x * origin.x + origin.z * (origin.z - 2.0 * radius);
    let discriminant = b * b - a * c;
    if a <= 1e-8 || discriminant <= 0.0 {
        return None;
    }
    // The farther root hits the inner face. Use the product of the roots to avoid
    // cancellation when the origin is far from the arc on the other side of the axis.
    let root = discriminant.sqrt();
    let t = if b > 0.0 { c / (-b - root) } else { (-b + root) / a };
    let p = origin + dir * t;
    (t > 0.0).then_some((t, p.x.atan2(radius - p.z) * radius, p.y))
}
