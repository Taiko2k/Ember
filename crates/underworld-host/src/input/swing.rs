//! Swinging the whole dashboard around the head from the grab bar (concept2 window controls,
//! FEATURES 3.14): hold the trigger on the bar and point elsewhere. The primary slot
//! moves on a sphere around the head, with radius controlled by the grabbing hand's stick.
//! It can go straight overhead (for use lying down) and down to 65° below eye level.
//! Reopening the dashboard puts it straight ahead again.

use crate::input::hints::{Button, Hints, Way};
use glam::{Quat, Vec3};

use underworld_layout::{
    interact::{dashboard_distance_step, stick_deflection},
    spec::PIVOT_OFFSET,
};

/// Straight up.
pub const MAX_PITCH: f32 = std::f32::consts::FRAC_PI_2;
pub const MIN_PITCH: f32 = -65.0 * std::f32::consts::PI / 180.0;

/// Up to the first elevation the dashboard turns with the hand; from the second on its heading
/// is free, because close to vertical a tiny hand movement is a large change of yaw.
const HEADING_FOLLOWS: f32 = 60.0 * std::f32::consts::PI / 180.0;
const HEADING_FREE: f32 = 80.0 * std::f32::consts::PI / 180.0;

/// Yaw (about +y, 0 = −z) and pitch (up positive) of a direction.
fn yaw_pitch(d: Vec3) -> (f32, f32) {
    let d = d.normalize_or(Vec3::NEG_Z);
    ((-d.x).atan2(-d.z), d.y.clamp(-1.0, 1.0).asin())
}

fn wrap(a: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    (a + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI
}

/// Pitch of a direction as seen when facing `heading`; past ±90° when it points behind.
fn pitch_from(heading: f32, d: Vec3) -> f32 {
    let d = Quat::from_rotation_y(-heading) * d;
    d.y.atan2(-d.z)
}

/// `heading` moved towards the yaw `aim_yaw` just enough to be within what `elevation` allows:
/// equal to it at low elevations, unchanged near the vertical, with a smooth change between.
fn follow_heading(heading: f32, aim_yaw: f32, elevation: f32) -> f32 {
    let t = ((elevation - HEADING_FOLLOWS) / (HEADING_FREE - HEADING_FOLLOWS)).clamp(0.0, 1.0);
    let slack = t * t * (3.0 - 2.0 * t) * std::f32::consts::PI;
    let behind = wrap(aim_yaw - heading);
    heading + behind - behind.clamp(-slack, slack)
}

/// While the dashboard's bar is held.
pub fn hints(out: &mut Hints) {
    out.release(Button::Trigger, "Place");
    out.add(Button::Stick, Way::UpDown, "Distance");
    out.block(Button::Stick);
}

#[derive(Clone, Copy, Debug)]
pub struct Swing {
    /// 0 left, 1 right.
    pub hand: usize,
    aim0: Vec3,
    /// The hand's heading at the grab and now.
    heading0: f32,
    heading: f32,
    /// The dashboard's yaw and pitch around the head at the grab.
    yaw0: f32,
    pitch0: f32,
    /// How much higher the dashboard was than the aim at the grab.
    lift: f32,
    radius: f32,
    /// What the anchor's direction and rotation differed from `yaw0`/`pitch0` by at the grab.
    direction_correction: Quat,
    rotation_correction: Quat,
}

impl Swing {
    /// Starts a swing with the hand's aim direction and the anchor's position now.
    pub fn start(hand: usize, aim_dir: Vec3, head: Vec3, anchor: (Vec3, Quat)) -> Swing {
        let offset = anchor.0 + anchor.1 * PIVOT_OFFSET - head;
        let direction = offset.normalize_or(Vec3::NEG_Z);
        let (offset_yaw, elevation) = yaw_pitch(direction);
        // Overhead the position says nothing about which way the dashboard is turned.
        let yaw0 = if elevation.abs() > HEADING_FOLLOWS {
            let right = anchor.1 * Vec3::X;
            (-right.z).atan2(right.x)
        } else {
            offset_yaw
        };
        let pitch0 = pitch_from(yaw0, direction).clamp(MIN_PITCH, MAX_PITCH);
        let (aim_yaw, aim_elevation) = yaw_pitch(aim_dir);
        let heading = follow_heading(yaw0, aim_yaw, elevation.abs().max(aim_elevation.abs()));
        let facing = Quat::from_rotation_y(yaw0) * Quat::from_rotation_x(pitch0);
        Swing {
            hand,
            aim0: aim_dir,
            heading0: heading,
            heading,
            yaw0,
            pitch0,
            lift: elevation - aim_elevation,
            radius: offset.length(),
            direction_correction: Quat::from_rotation_arc(facing * Vec3::NEG_Z, direction),
            rotation_correction: facing.inverse() * anchor.1,
        }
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
    pub fn update(&mut self, head: Vec3, aim_dir: Vec3) -> (Vec3, Quat) {
        let (aim_yaw, aim_elevation) = yaw_pitch(aim_dir);
        let dashboard = (aim_elevation + self.lift).clamp(MIN_PITCH, MAX_PITCH);
        self.heading = follow_heading(self.heading, aim_yaw, aim_elevation.abs().max(dashboard.abs()));
        let yaw = self.yaw0 + self.heading - self.heading0;
        let pitch = self.pitch0 + pitch_from(self.heading, aim_dir) - pitch_from(self.heading0, self.aim0);
        let facing = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch.clamp(MIN_PITCH, MAX_PITCH));
        // Keep the pose at the instant of the grab, then face the dashboard centre toward
        // the viewer as soon as the hand has moved a few degrees.
        let settled = (self.aim0.angle_between(aim_dir) / 0.12).clamp(0.0, 1.0);
        let rot = facing * self.rotation_correction.slerp(Quat::IDENTITY, settled);
        let direction = self.direction_correction.slerp(Quat::IDENTITY, settled) * (facing * Vec3::NEG_Z);
        let centre = head + direction * self.radius;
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
            let mut swing = *swing;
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
        let mut s = Swing::start(1, Vec3::NEG_Z, head, original);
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

    fn aim(yaw: f32, pitch: f32) -> Vec3 {
        Quat::from_rotation_y(yaw.to_radians()) * Quat::from_rotation_x(pitch.to_radians()) * Vec3::NEG_Z
    }

    const HEAD: Vec3 = Vec3::new(0.2, 0.5, -0.3);

    fn ahead() -> (Vec3, Quat) {
        crate::xr::math::place_by_yaw(HEAD, Quat::IDENTITY, 1.2)
    }

    #[test]
    fn goes_straight_overhead_without_spinning() {
        // The bar is below the dashboard's centre, so the hand aims lower than the dashboard is.
        let mut s = Swing::start(1, aim(0.0, -15.0), HEAD, ahead());
        let mut pose = ahead();
        for deg in -15..=75 {
            pose = s.update(HEAD, aim(0.0, deg as f32));
        }
        let up = |(p, r): (Vec3, Quat)| (p + r * PIVOT_OFFSET - HEAD).normalize();
        assert!(up(pose).abs_diff_eq(Vec3::Y, 1e-3));
        assert!((pose.1 * Vec3::Z).abs_diff_eq(Vec3::NEG_Y, 1e-3), "faces down at the viewer");
        assert!((pose.1 * Vec3::Y).abs_diff_eq(Vec3::Z, 1e-3), "its top is towards the top of the head");
        // Shaking the hand sideways, and past the vertical, leaves it there.
        for (yaw, pitch) in [(20.0, 76.0), (-20.0, 78.0), (0.0, 90.0), (180.0, 80.0), (170.0, 82.0), (-170.0, 82.0)] {
            let p = s.update(HEAD, aim(yaw, pitch));
            assert!(p.1.angle_between(pose.1) < 0.02, "aim {yaw} {pitch}");
        }
        // Back down it is where it started.
        for deg in (-15..=90).rev() {
            pose = s.update(HEAD, aim(0.0, deg as f32));
        }
        assert!(pose.0.abs_diff_eq(ahead().0, 1e-3) && pose.1.angle_between(ahead().1) < 1e-2);
    }

    #[test]
    fn turns_smoothly_on_the_way_down_the_other_side() {
        let mut s = Swing::start(1, aim(0.0, 0.0), HEAD, ahead());
        let mut last = s.update(HEAD, aim(0.0, 0.0));
        for i in 0..=1800 {
            // A little to the side of the vertical, up and over to behind the viewer.
            let d = Quat::from_rotation_z(0.02) * aim(0.0, i as f32 * 0.1);
            let p = s.update(HEAD, d);
            assert!(p.1.angle_between(last.1) < 0.06, "no jump at {i}");
            assert!((p.1 * Vec3::X).y.abs() < 1e-3, "no roll");
            last = p;
        }
        assert!((last.1 * Vec3::NEG_Z).z > 0.99, "behind, upright");
    }

    #[test]
    fn grabbing_it_overhead_does_not_move_it() {
        let rot = Quat::from_rotation_y(0.7) * Quat::from_rotation_x(MAX_PITCH);
        let anchor = (HEAD + Vec3::Y * 1.5 - rot * PIVOT_OFFSET, rot);
        // Also after the head has moved a little on the pillow.
        for head in [HEAD, HEAD + Vec3::new(0.08, 0.0, 0.05), HEAD - Vec3::new(0.08, 0.0, 0.05)] {
            for a in [aim(40.0, 70.0), aim(0.0, 90.0), aim(-140.0, 75.0), aim(40.0, 50.0)] {
                let mut s = Swing::start(0, a, head, anchor);
                let (p, r) = s.update(head, a);
                assert!(p.abs_diff_eq(anchor.0, 1e-3) && r.angle_between(rot) < 2e-3);
                let (p2, r2) = s.update(head, Quat::from_rotation_x(0.01) * a);
                assert!(p2.distance(p) < 0.08 && r2.angle_between(r) < 0.08, "no jump");
            }
        }
    }

    #[test]
    fn stops_at_the_lower_limit() {
        let mut s = Swing::start(1, Vec3::NEG_Z, HEAD, ahead());
        let (p, r) = s.update(HEAD, aim(0.0, -80.0));
        let d = (p + r * PIVOT_OFFSET - HEAD).normalize();
        assert!((d.y.asin() - MIN_PITCH).abs() < 1e-3);
    }
}
