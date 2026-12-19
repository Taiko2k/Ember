//! Swinging the whole dashboard around the head from the grab bar (concept2 window controls,
//! FEATURES 3.14): hold the trigger on the bar and point elsewhere. The anchor moves on a
//! sphere around the head at the same distance; panels keep facing the head, no roll.
//! Elevation is limited to ±65°. Reopening the dashboard puts it straight ahead again.

use glam::{Quat, Vec3};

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
}

impl Swing {
    /// Starts a swing with the hand's aim direction and the anchor's position now.
    pub fn start(hand: usize, aim_dir: Vec3, head: Vec3, anchor: Vec3) -> Swing {
        Swing { hand, aim0: aim_dir, offset0: anchor - head }
    }

    /// The anchor for the hand's current aim direction.
    pub fn update(&self, head: Vec3, aim_dir: Vec3) -> (Vec3, Quat) {
        let (y0, p0) = yaw_pitch(self.offset0);
        let (ya, pa) = yaw_pitch(self.aim0);
        let (yb, pb) = yaw_pitch(aim_dir);
        let yaw = y0 + wrap(yb - ya);
        let pitch = (p0 + pb - pa).clamp(-MAX_PITCH, MAX_PITCH);
        let rot = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch);
        (head + rot * Vec3::NEG_Z * self.offset0.length(), rot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_aim_at_the_same_distance_and_faces_the_head() {
        let head = Vec3::new(0.0, 1.6, 0.0);
        let s = Swing::start(1, Vec3::NEG_Z, head, head + Vec3::new(0.0, 0.0, -1.2));
        let (p, r) = s.update(head, Vec3::NEG_Z);
        assert!((p - (head + Vec3::new(0.0, 0.0, -1.2))).length() < 1e-4, "no motion, no change");
        // Point 90° left: the dashboard swings to the left.
        let (p, r2) = s.update(head, Vec3::NEG_X);
        assert!((p - (head + Vec3::new(-1.2, 0.0, 0.0))).length() < 1e-3, "{p:?}");
        assert!(((r2 * Vec3::Z) - Vec3::X).length() < 1e-3, "front faces the head");
        let _ = r;
        // Up: limited to 65°, no roll.
        let (p, r3) = s.update(head, Vec3::Y);
        let up = ((p - head).normalize().y).asin();
        assert!((up - MAX_PITCH).abs() < 1e-3);
        assert!((r3 * Vec3::X).y.abs() < 1e-4, "no roll");
        assert!(((p - head).length() - 1.2).abs() < 1e-4);
    }
}
