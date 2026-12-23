//! Projection and pose helpers (Vulkan clip space: y down, depth 0..1).

use glam::{Mat4, Quat, Vec3, Vec4};
use openxr as xr;

pub const NEAR: f32 = 0.05;
pub const FAR: f32 = 100.0;

/// Vulkan-style projection from an asymmetric OpenXR FOV.
pub fn projection(fov: xr::Fovf, near: f32, far: f32) -> Mat4 {
    let l = fov.angle_left.tan();
    let r = fov.angle_right.tan();
    let u = fov.angle_up.tan();
    let dn = fov.angle_down.tan();
    let w = r - l;
    let h = u - dn;
    Mat4::from_cols(
        Vec4::new(2.0 / w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, -2.0 / h, 0.0, 0.0),
        Vec4::new((r + l) / w, -(u + dn) / h, far / (near - far), -1.0),
        Vec4::new(0.0, 0.0, far * near / (near - far), 0.0),
    )
}

pub fn to_vec3(v: xr::Vector3f) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

pub fn to_quat(q: xr::Quaternionf) -> Quat {
    Quat::from_xyzw(q.x, q.y, q.z, q.w)
}

pub fn pose_to_mat(p: xr::Posef) -> Mat4 {
    Mat4::from_rotation_translation(to_quat(p.orientation), to_vec3(p.position))
}

pub fn to_posef(pos: Vec3, rot: Quat) -> xr::Posef {
    xr::Posef {
        orientation: xr::Quaternionf { x: rot.x, y: rot.y, z: rot.z, w: rot.w },
        position: xr::Vector3f { x: pos.x, y: pos.y, z: pos.z },
    }
}

/// Stage -> clip for one view.
pub fn view_proj(v: &xr::View) -> Mat4 {
    projection(v.fov, NEAR, FAR) * pose_to_mat(v.pose).inverse()
}

/// Dashboard placement with the primary slot centred in front of the head: level at eye height,
/// or, when looking steeply up (lying on the back), overhead where the viewer looks.
/// `distance` is measured to the anchor's depth, before the slot's depth offset.
pub fn place_by_yaw(head: Vec3, head_rot: Quat, distance: f32) -> (Vec3, Quat) {
    let slot = underworld_layout::spec::PIVOT_OFFSET;
    let yaw = Quat::from_rotation_y(underworld_layout::Anchor::yaw_of(head_rot));
    let gaze = yaw.inverse() * (head_rot * Vec3::NEG_Z);
    let pitch = if gaze.y > underworld_layout::spec::STEEP_GAZE.sin() {
        gaze.y.atan2(-gaze.z).min(std::f32::consts::FRAC_PI_2)
    } else {
        0.0
    };
    let rot = yaw * Quat::from_rotation_x(pitch);
    let centre = head + rot * Vec3::NEG_Z * (distance - slot.z);
    (centre - rot * slot, rot)
}

/// glam pose -> underworld_proto pose.
pub fn proto_pose(pos: Vec3, rot: Quat) -> underworld_proto::Pose {
    underworld_proto::Pose { pos: pos.to_array(), rot: rot.to_array() }
}

pub fn from_proto(p: &underworld_proto::Pose) -> (Vec3, Quat) {
    (Vec3::from_array(p.pos), Quat::from_array(p.rot).normalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_is_in_front_by_yaw_only() {
        let rot = Quat::from_rotation_y(0.5) * Quat::from_rotation_x(-0.6);
        let head = Vec3::new(0.3, 1.6, -0.2);
        let (p, r) = place_by_yaw(head, rot, 1.2);
        let slot = underworld_layout::spec::PIVOT_OFFSET;
        let forward = Quat::from_rotation_y(0.5) * Vec3::NEG_Z;
        assert!((p + r * slot).abs_diff_eq(head + forward * (1.2 - slot.z), 1e-5));
        assert!((r * Vec3::NEG_Z).abs_diff_eq(forward, 1e-5));
    }

    #[test]
    fn placement_is_overhead_when_lying_on_the_back() {
        let head = Vec3::new(0.3, 0.5, -0.2);
        // Looking 50° up is still sitting; 75° up, straight up and slightly past it are lying down.
        for (gaze, want) in [(50f32, 0f32), (75.0, 75.0), (90.0, 90.0), (100.0, 90.0)] {
            let rot = Quat::from_rotation_y(0.5) * Quat::from_rotation_x(gaze.to_radians());
            let (p, r) = place_by_yaw(head, rot, 1.2);
            let expected = Quat::from_rotation_y(0.5) * Quat::from_rotation_x(want.to_radians());
            assert!(r.angle_between(expected) < 2e-3, "gaze {gaze}");
            let slot = underworld_layout::spec::PIVOT_OFFSET;
            assert!((p + r * slot).abs_diff_eq(head + expected * Vec3::NEG_Z * (1.2 - slot.z), 3e-3));
        }
    }
}
