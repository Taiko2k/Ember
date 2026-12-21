//! Swinging the whole dashboard around the head from the grab bar (concept2 window controls,
//! FEATURES 3.14): hold the trigger on the bar and point elsewhere. The primary slot
//! moves on a sphere around the head, with radius controlled by the grabbing hand's stick.
//! Elevation is limited to ±65°. Reopening the dashboard puts it straight ahead again.

use glam::{Quat, Vec3};

use ember_layout::{
    interact::{dashboard_distance_step, stick_deflection},
    spec::PIVOT_OFFSET,
};

pub const MAX_PITCH: f32 = 65.0 * std::f32::consts::PI / 180.0;

/// Yaw (about +y, 0 = −z) and pitch (up positive) of a direction.
fn yaw_pitch(d: Vec3) -> (f32, f32) {
    let d = d.normalize_or(Vec3::NEG_Z);
    ((-d.x).atan2(-d.z), d.y.clamp(-1.0, 1.0).asin())
}

fn wrap(a: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    (a + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI
}

#[derive(Clone, Copy, Debug)]
pub struct Swing {
    /// 0 left, 1 right.
    pub hand: usize,
    aim0: Vec3,
    offset0: Vec3,
    radius: f32,
    rotation_correction: Quat,
}

impl Swing {
    /// Starts a swing with the hand's aim direction and the anchor's position now.
    pub fn start(hand: usize, aim_dir: Vec3, head: Vec3, anchor: (Vec3, Quat)) -> Swing {
        let offset0 = anchor.0 + anchor.1 * PIVOT_OFFSET - head;
        let (yaw, pitch) = yaw_pitch(offset0);
        let facing = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch);
        Swing { hand, aim0: aim_dir, offset0, radius: offset0.length(), rotation_correction: facing.inverse() * anchor.1 }
    }

    /// Change the radius and return the selected distance to the anchor's depth.
    pub fn adjust_distance(&mut self, stick_y: f32, dt: f32) -> Option<f32> {
        if stick_deflection(stick_y) == 0.0 {
            return None;
        }
        let distance = dashboard_distance_step(self.radius + PIVOT_OFFSET.z, stick_y, dt);
        self.radius = distance - PIVOT_OFFSET.z;
        Some(distance)
    }

    /// The anchor for the hand's current aim direction.
    pub fn update(&self, head: Vec3, aim_dir: Vec3) -> (Vec3, Quat) {
        let (y0, p0) = yaw_pitch(self.offset0);
        let (ya, pa) = yaw_pitch(self.aim0);
        let (yb, pb) = yaw_pitch(aim_dir);
        let yaw = y0 + wrap(yb - ya);
        let pitch = (p0 + pb - pa).clamp(-MAX_PITCH, MAX_PITCH);
        let facing = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch);
        // Keep the pose at the instant of the grab, then face the dashboard centre toward
        // the viewer as soon as the hand has moved a few degrees.
        let motion = wrap(yb - ya).hypot(pb - pa);
        let correction = self.rotation_correction.slerp(Quat::IDENTITY, (motion / 0.12).clamp(0.0, 1.0));
        let rot = facing * correction;
        let centre = head + facing * Vec3::NEG_Z * self.radius;
        (centre - rot * PIVOT_OFFSET, rot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stick_changes_the_sphere_radius_while_swinging() {
        let head = Vec3::new(0.0, 1.6, 0.0);
        let anchor = crate::xr::math::place_by_yaw(head, Quat::IDENTITY, 1.2);
        let mut swing = Swing::start(1, Vec3::NEG_Z, head, anchor);
        let aim = Vec3::new(-0.5, 0.4, -1.0).normalize();
        let centre = |swing: &Swing| {
            let (pos, rot) = swing.update(head, aim);
            pos + rot * PIVOT_OFFSET - head
        };
        let initial = centre(&swing);
        assert_eq!(swing.adjust_distance(0.15, 0.05), None);
        assert!(centre(&swing).abs_diff_eq(initial, 1e-5));
        let distance = swing.adjust_distance(1.0, 0.05).unwrap();
        assert!((distance - 1.2 - 0.65 * 0.05).abs() < 1e-5);
        let farther = centre(&swing);
        assert!((farther.length() - initial.length() - 0.65 * 0.05).abs() < 1e-5);
        assert!(farther.normalize().abs_diff_eq(initial.normalize(), 1e-5));
        let distance = swing.adjust_distance(-1.0, 0.05).unwrap();
        assert!((distance - 1.2).abs() < 1e-5);
        assert!(centre(&swing).abs_diff_eq(initial, 1e-5));
    }

    #[test]
    fn follows_the_aim_at_the_same_distance_and_faces_the_head() {
        let head = Vec3::new(0.0, 1.6, 0.0);
        let original = (head + Vec3::new(0.0, 0.0, -1.2), Quat::IDENTITY);
        let s = Swing::start(1, Vec3::NEG_Z, head, original);
        let (p, r) = s.update(head, Vec3::NEG_Z);
        assert!(p.abs_diff_eq(original.0, 1e-4));
        assert!(r.abs_diff_eq(original.1, 1e-4));
        let distance = (original.0 + PIVOT_OFFSET - head).length();
        for aim in [Vec3::NEG_X, Vec3::Y] {
            let (p, r) = s.update(head, aim);
            let centre = p + r * PIVOT_OFFSET;
            assert!(((centre - head).length() - distance).abs() < 1e-4);
            assert!((r * Vec3::Z).abs_diff_eq((head - centre).normalize(), 1e-4));
            assert!((r * Vec3::X).y.abs() < 1e-4);
        }
        let (p, r) = s.update(head, Vec3::Y);
        let centre = p + r * PIVOT_OFFSET;
        let up = ((centre - head).normalize().y).asin();
        assert!((up - MAX_PITCH).abs() < 1e-3);
    }
}
