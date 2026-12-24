//! Hard-grip window gestures: pull a tile out of the row to detach it, carry a detached window
//! on the laser, drop it back over the row to re-attach it, or drop it on the other wrist to
//! dock it there. Pure geometry and thresholds; the host owns the grab state and sends the
//! `SetPin` calls (DBUS.md).
//!
//! A grabbed window behaves like a grabbed object: the point where it was gripped stays on the
//! laser at the distance it had when the grip closed, and the window turns to face the head.

use crate::geom::{ray_plane, Pose, Ray};
use crate::place::{facing_head_pose, Wrist, WristFrame, Wrists};
use crate::spec::MAIN_AREA_OFFSET;
use glam::{Quat, Vec2, Vec3};

/// ASSUMED: how far (metres, towards the user along the tile's normal) the gripped point must
/// be pulled out of the row before the tile detaches. Released earlier, nothing happens.
pub const DETACH_PULL: f32 = 0.09;
/// ASSUMED: a gripped window docks when the laser or the gripped point passes this close
/// (metres) to the other hand's wrist.
pub const WRIST_DOCK_RADIUS: f32 = 0.12;
/// ASSUMED: the row's drop zone reaches this far (metres) past the tiles' edges.
pub const ROW_DROP_MARGIN: f32 = 0.08;
/// ASSUMED: a gripped point this close to the row surface (metres along the laser, or behind
/// it) counts as pushed back into the row, even before the laser has left the row once.
pub const ROW_DROP_DEPTH: f32 = 0.06;
/// ASSUMED: where the watch plane sits in each hand's *aim* frame (the docked copies stack on
/// it, FEATURES 5.1): on the outer side of the wrist, about 13 cm behind the aim origin, facing
/// away from the body. Tune on a headset.
pub const WRIST_IN_AIM: Vec3 = Vec3::new(0.035, 0.0, 0.13);

/// The watch frame of `wrist` in that hand's aim frame (+x along the forearm, +y up the
/// controller, +z out of the outer side of the wrist).
pub fn wrist_in_aim(wrist: Wrist) -> Pose {
    let s = wrist.outer_sign();
    Pose::new(Vec3::new(s * WRIST_IN_AIM.x, WRIST_IN_AIM.y, WRIST_IN_AIM.z), Quat::from_rotation_y(s * core::f32::consts::FRAC_PI_2))
}

/// Wrist frames for `place` when docked panels are placed relative to each hand's aim pose
/// (`Placement::Hand`): the frames are aim-local and fully opaque (no watch fade yet).
pub fn aim_local_wrists() -> Wrists {
    let f = |w| Some(WristFrame { pose: wrist_in_aim(w), opacity: 1.0 });
    Wrists { left: f(Wrist::Left), right: f(Wrist::Right) }
}

/// The point at `reach` metres along the laser.
pub fn laser_point(origin: Vec3, dir: Vec3, reach: f32) -> Vec3 {
    origin + dir.normalize_or_zero() * reach
}

/// How far the gripped point has moved out of the row, along the tile's front normal.
pub fn pull_distance(start: Vec3, now: Vec3, normal: Vec3) -> f32 {
    (now - start).dot(normal.normalize_or_zero())
}

pub fn pulled_out(start: Vec3, now: Vec3, normal: Vec3) -> bool {
    pull_distance(start, now, normal) >= DETACH_PULL
}

/// The grip point as a fraction of the window, centre-relative: x right, y up, each -0.5..0.5.
/// `px` and `source` are monitor logical px (`source` = x, y, w, h).
pub fn grip_fraction(px: (f64, f64), source: [f64; 4]) -> Vec2 {
    let [x, y, w, h] = source;
    if w <= 0.0 || h <= 0.0 {
        return Vec2::ZERO;
    }
    Vec2::new(((px.0 - x) / w - 0.5) as f32, (0.5 - (px.1 - y) / h) as f32).clamp(Vec2::splat(-0.5), Vec2::splat(0.5))
}

/// Pose of a dragged window: its point `grip_local` (metres from the centre in its own plane)
/// sits on `grabbed`, and it faces the head with no roll.
pub fn drag_pose(head: Vec3, grabbed: Vec3, grip_local: Vec2) -> Pose {
    drag_pose_tilted(head, grabbed, grip_local, 0.0)
}

/// Thumbstick dead zone while tilting (matches the other stick uses, a little wider).
pub const TILT_DEADZONE: f32 = 0.2;
/// ASSUMED: tilt rate at full deflection, radians per second (60 deg/s).
pub const TILT_RATE: f32 = core::f32::consts::FRAC_PI_3;
/// Tilt limit either way, radians (60 deg).
pub const TILT_MAX: f32 = core::f32::consts::FRAC_PI_3;

/// The tilt (radians; positive = top edge towards the viewer) after `dt` seconds of thumbstick
/// deflection `x` (-1..1, right = positive). The dead zone is rescaled so the rate rises from 0.
pub fn tilt_step(tilt: f32, x: f32, dt: f32) -> f32 {
    let a = x.abs();
    if a <= TILT_DEADZONE || dt <= 0.0 {
        return tilt.clamp(-TILT_MAX, TILT_MAX);
    }
    let rate = (a - TILT_DEADZONE) / (1.0 - TILT_DEADZONE).max(1e-3) * x.signum() * TILT_RATE;
    (tilt + rate * dt).clamp(-TILT_MAX, TILT_MAX)
}

/// Carried-window distance along the laser (metres from the aim origin), FEATURES 4.12's range.
pub const REACH_MIN: f32 = 0.35;
pub const REACH_MAX: f32 = 4.0;
/// Push/pull speed at full thumbstick deflection, metres per second (4.12).
pub const REACH_RATE: f32 = 0.9;

/// The carried window's distance along the laser after `dt` seconds of thumbstick `y`
/// (-1..1, forward = positive = further away). Same dead zone and rescaling as [`tilt_step`].
pub fn reach_step(reach: f32, y: f32, dt: f32) -> f32 {
    let a = y.abs();
    if a <= TILT_DEADZONE || dt <= 0.0 {
        return reach;
    }
    let rate = (a - TILT_DEADZONE) / (1.0 - TILT_DEADZONE).max(1e-3) * y.signum() * REACH_RATE;
    (reach + rate * dt).clamp(REACH_MIN.min(reach), REACH_MAX.max(reach))
}

/// Which stick axis drives a carried window this frame: only the dominant one, so pushing
/// forward doesn't also tilt and tilting doesn't also push. Returns (tilt x, reach y).
pub fn carry_axes(x: f32, y: f32) -> (f32, f32) {
    if x.abs() >= y.abs() { (x, 0.0) } else { (0.0, y) }
}

/// [`drag_pose`] pitched by `tilt` radians about the window's own horizontal axis through the
/// gripped point (the point stays where it is; the rest of the window swings around it).
pub fn drag_pose_tilted(head: Vec3, grabbed: Vec3, grip_local: Vec2, tilt: f32) -> Pose {
    let local = grip_local.extend(0.0);
    let pitch = Quat::from_rotation_x(tilt);
    let mut centre = grabbed;
    let mut rot = pitch;
    for _ in 0..3 {
        let d = centre - head;
        let dist = d.length();
        if dist < 1e-3 {
            break;
        }
        rot = facing_head_pose(head, d / dist, dist).rotation * pitch;
        centre = grabbed - rot * local;
    }
    Pose::new(centre, rot)
}

/// Distance from `p` to the laser segment from `origin` to `max_t` metres along `dir`.
pub fn segment_distance(origin: Vec3, dir: Vec3, max_t: f32, p: Vec3) -> f32 {
    let d = dir.normalize_or_zero();
    let t = (p - origin).dot(d).clamp(0.0, max_t.max(0.0));
    (origin + d * t).distance(p)
}

/// The wrist to dock on: the nearest of `wrists` (stage-space watch centres) within
/// [`WRIST_DOCK_RADIUS`] of either the gripped point or the laser up to (a little past) it.
/// Pass only the *other* hand's wrist: the gripping hand's own wrist is behind its laser.
pub fn wrist_target(origin: Vec3, dir: Vec3, grabbed: Vec3, wrists: &[(Wrist, Vec3)]) -> Option<Wrist> {
    let reach = grabbed.distance(origin) + WRIST_DOCK_RADIUS;
    wrists
        .iter()
        .map(|&(w, c)| (w, c.distance(grabbed).min(segment_distance(origin, dir, reach, c))))
        .filter(|&(_, d)| d <= WRIST_DOCK_RADIUS)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(w, _)| w)
}

/// Sideways move (in the row's plane) that also lifts a gripped tile out to carry it, so it can
/// be dropped into the side slot (FEATURES 2.12a). Pulling towards the user still works too.
pub const SLIDE_OUT: f32 = 0.12;

/// Whether the gripped point moved [`SLIDE_OUT`] along the tile's plane since the grip.
pub fn slid_out(start: Vec3, now: Vec3, normal: Vec3) -> bool {
    let d = now - start;
    (d - normal * d.dot(normal)).length() >= SLIDE_OUT
}

/// Gap between neighbouring slots (m), including clearance for the corner grip.
pub const SIDE_SLOT_GAP: f32 = 0.060;

/// The empty side slot right of the row's rightmost tile (FEATURES 2.12a): same size and
/// orientation, one tile width plus a gap to the right.
pub fn side_slot_rect(rightmost: &DropRect) -> DropRect {
    let right = rightmost.pose.rotation * Vec3::X;
    let pos = rightmost.pose.position + right * (2.0 * rightmost.half.x + SIDE_SLOT_GAP);
    DropRect { pose: Pose::new(pos, rightmost.pose.rotation), half: rightmost.half }
}

/// A flat rectangle of the row (a tile, or the empty main area).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DropRect {
    pub pose: Pose,
    pub half: Vec2,
}

/// The main window area when the row has no tiles: `base_size` metres (the base monitor at
/// scale 1, 1.6 m wide) centred at [`MAIN_AREA_OFFSET`] in the anchor's frame.
pub fn main_area_rect(anchor: Pose, base_size: Vec2) -> DropRect {
    DropRect { pose: anchor.compose(&Pose::new(MAIN_AREA_OFFSET, Quat::IDENTITY)), half: base_size * 0.5 }
}

/// Where the laser meets the row's drop zone (each rect grown by [`ROW_DROP_MARGIN`]): the
/// nearest distance along the laser, if any.
pub fn row_hit(ray: &Ray, row: &[DropRect]) -> Option<f32> {
    row.iter()
        .filter_map(|r| {
            let (t, local) = ray_plane(ray, &r.pose)?;
            let h = r.half + Vec2::splat(ROW_DROP_MARGIN);
            (local.x.abs() <= h.x && local.y.abs() <= h.y).then_some(t)
        })
        .min_by(|a, b| a.total_cmp(b))
}

/// Whether releasing now would put the window back in the row. The drop zone is "the laser is
/// over the row" (see [`row_hit`]); so that a window just pulled out (still in front of the row)
/// does not fall straight back, a drop also needs either the laser to have left the row once
/// during this drag, or the gripped point pushed back to within [`ROW_DROP_DEPTH`] of the row.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RowDrop {
    armed: bool,
    pub over: bool,
}

impl RowDrop {
    /// `row_t`: [`row_hit`]'s distance; `reach`: the gripped point's distance along the laser.
    pub fn update(&mut self, row_t: Option<f32>, reach: f32) -> bool {
        self.over = match row_t {
            None => {
                self.armed = true;
                false
            }
            Some(t) => self.armed || t - reach <= ROW_DROP_DEPTH,
        };
        self.over
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Vec3, b: Vec3) -> bool {
        a.distance(b) < 1e-4
    }

    #[test]
    fn sliding_sideways_lifts_a_tile_and_the_side_slot_sits_right_of_the_row() {
        let start = Vec3::new(0.0, 1.5, -1.5);
        assert!(!slid_out(start, start + Vec3::new(0.08, 0.0, 0.05), Vec3::Z));
        assert!(slid_out(start, start + Vec3::new(0.13, 0.0, 0.0), Vec3::Z));
        let tile = DropRect { pose: Pose::new(Vec3::new(0.4, 1.5, -1.5), Quat::IDENTITY), half: Vec2::new(0.4, 0.25) };
        let side = side_slot_rect(&tile);
        assert!(close(side.pose.position, Vec3::new(0.4 + 0.8 + SIDE_SLOT_GAP, 1.5, -1.5)));
        assert_eq!(side.half, tile.half);
    }

    #[test]
    fn detach_needs_a_firm_pull_towards_the_user() {
        let start = Vec3::new(0.0, 1.5, -1.5);
        let n = Vec3::Z;
        assert!(!pulled_out(start, start + Vec3::new(0.0, 0.0, 0.05), n), "5 cm is not enough");
        assert!(!pulled_out(start, start + Vec3::new(0.3, 0.2, 0.0), n), "sliding along the row is not a pull");
        assert!(!pulled_out(start, start - Vec3::new(0.0, 0.0, 0.2), n), "pushing away is not a pull");
        assert!(pulled_out(start, start + Vec3::new(0.0, 0.0, DETACH_PULL + 0.001), n));
        assert!((pull_distance(start, start + Vec3::new(0.1, 0.0, 0.1), n) - 0.1).abs() < 1e-6);
    }

    #[test]
    fn grip_fraction_is_centre_relative_y_up() {
        let src = [100.0, 50.0, 200.0, 100.0];
        assert_eq!(grip_fraction((200.0, 100.0), src), Vec2::ZERO);
        assert_eq!(grip_fraction((100.0, 50.0), src), Vec2::new(-0.5, 0.5));
        assert_eq!(grip_fraction((300.0, 150.0), src), Vec2::new(0.5, -0.5));
        assert_eq!(grip_fraction((0.0, 0.0), [0.0, 0.0, 0.0, 0.0]), Vec2::ZERO);
    }

    #[test]
    fn dragged_window_keeps_the_grip_point_on_the_laser_and_faces_the_head() {
        let head = Vec3::new(0.0, 1.6, 0.0);
        for grabbed in [Vec3::new(0.0, 1.6, -1.0), Vec3::new(0.8, 1.9, -0.6), Vec3::new(-1.0, 1.0, 0.3)] {
            let grip = Vec2::new(0.3, -0.2);
            let p = drag_pose(head, grabbed, grip);
            assert!(close(p.transform_point(grip.extend(0.0)), grabbed), "{grabbed}");
            let to_head = (head - p.position).normalize();
            assert!(p.normal().dot(to_head) > 0.95, "faces the head: {}", p.normal().dot(to_head));
            // No roll: the window's x axis stays level.
            assert!((p.rotation * Vec3::X).y.abs() < 1e-4);
        }
    }

    #[test]
    fn wrist_target_picks_the_nearest_wrist_in_reach() {
        let origin = Vec3::new(0.2, 1.2, -0.3);
        let dir = Vec3::new(-1.0, 0.0, 0.0);
        let grabbed = laser_point(origin, dir, 0.5);
        let left = Vec3::new(-0.1, 1.25, -0.3); // 5 cm off the laser, before the gripped point
        assert_eq!(wrist_target(origin, dir, grabbed, &[(Wrist::Left, left)]), Some(Wrist::Left));
        // Too far from both the laser and the window.
        let far = Vec3::new(-0.1, 1.5, -0.3);
        assert_eq!(wrist_target(origin, dir, grabbed, &[(Wrist::Left, far)]), None);
        // The gripped window itself held close to the wrist counts even off the laser's line.
        let near_window = grabbed + Vec3::new(0.0, 0.0, 0.1);
        assert_eq!(wrist_target(origin, dir, grabbed, &[(Wrist::Right, near_window)]), Some(Wrist::Right));
        // Behind the hand does not count.
        let behind = origin + Vec3::new(0.2, 0.0, 0.0);
        assert_eq!(wrist_target(origin, dir, grabbed, &[(Wrist::Left, behind)]), None);
        // Nearest wins.
        let a = Vec3::new(-0.1, 1.29, -0.3);
        let b = Vec3::new(-0.1, 1.22, -0.3);
        assert_eq!(wrist_target(origin, dir, grabbed, &[(Wrist::Left, a), (Wrist::Right, b)]), Some(Wrist::Right));
    }

    #[test]
    fn row_drop_zone_includes_a_margin_and_needs_arming() {
        let anchor = Pose::new(Vec3::new(0.0, 1.6, -1.2), Quat::IDENTITY);
        let row = [main_area_rect(anchor, Vec2::new(1.6, 0.9))];
        let head = Vec3::new(0.0, 1.6, 0.0);
        let at = |x: f32, y: f32| Ray::new(head, Vec3::new(x, 1.6 + 0.08 + y, -1.55) - head);
        assert!(row_hit(&at(0.0, 0.0), &row).is_some());
        assert!(row_hit(&at(0.8 + ROW_DROP_MARGIN - 0.01, 0.0), &row).is_some(), "inside the margin");
        assert!(row_hit(&at(0.8 + ROW_DROP_MARGIN + 0.02, 0.0), &row).is_none());
        assert!(row_hit(&at(0.0, -0.45 - ROW_DROP_MARGIN - 0.02), &row).is_none(), "below the row");
        let t = row_hit(&at(0.0, 0.0), &row).unwrap();
        assert!((t - 1.552).abs() < 0.01, "{t}");

        // Just pulled out, 0.5 m in front of the row: no drop until the laser leaves the row once.
        let mut d = RowDrop::default();
        assert!(!d.update(Some(t), t - 0.5));
        assert!(!d.update(Some(t), t - 0.5));
        // Pushed back into the row surface: drop.
        assert!(d.update(Some(t), t - ROW_DROP_DEPTH + 0.01));
        let mut d = RowDrop::default();
        assert!(!d.update(None, 1.0));
        assert!(d.update(Some(t), t - 0.5), "armed after leaving the row");
        assert!(!d.update(None, 1.0));
    }

    #[test]
    fn wrist_frames_face_away_from_the_body() {
        let l = wrist_in_aim(Wrist::Left);
        let r = wrist_in_aim(Wrist::Right);
        assert!(close(l.normal(), Vec3::NEG_X) && close(r.normal(), Vec3::X));
        assert!(l.position.x < 0.0 && r.position.x > 0.0 && l.position.z > 0.0);
        let w = aim_local_wrists();
        assert_eq!(w.left.unwrap().pose, l);
    }

    #[test]
    fn tilt_integrates_with_dead_zone_and_limit() {
        use core::f32::consts::FRAC_PI_3 as L;
        assert_eq!(tilt_step(0.1, 0.19, 1.0), 0.1, "inside the dead zone");
        assert!((tilt_step(0.0, 1.0, 0.5) - L * 0.5).abs() < 1e-5, "60 deg/s at full deflection");
        assert!(tilt_step(0.0, -1.0, 0.1) < 0.0);
        assert_eq!(tilt_step(L - 0.01, 1.0, 1.0), L, "clamped");
        assert_eq!(tilt_step(-L, -1.0, 1.0), -L);
        assert!(tilt_step(0.0, 0.3, 0.1) < tilt_step(0.0, 0.9, 0.1));
    }

    #[test]
    fn tilted_drag_keeps_the_grip_point_and_pitches_about_x() {
        let head = Vec3::new(0.0, 1.6, 0.0);
        let grabbed = Vec3::new(0.3, 1.5, -1.2);
        let grip = Vec2::new(0.2, -0.1);
        let flat = drag_pose(head, grabbed, grip);
        let t = drag_pose_tilted(head, grabbed, grip, 0.5);
        assert!(close(t.transform_point(grip.extend(0.0)), grabbed));
        let rel = flat.rotation.inverse() * t.rotation;
        assert!(rel.angle_between(Quat::from_rotation_x(0.5)) < 5e-2, "{rel:?}");
        let top = t.transform_point(Vec3::new(0.0, 1.0, 0.0)) - t.position;
        assert!(top.dot(-(t.position - head).normalize()) > 0.3, "top edge towards the viewer");
    }

    #[test]
    fn reach_step_pushes_pulls_and_clamps() {
        assert_eq!(reach_step(1.0, 0.1, 1.0), 1.0, "dead zone");
        assert!((reach_step(1.0, 1.0, 1.0) - (1.0 + REACH_RATE)).abs() < 1e-5);
        assert_eq!(reach_step(1.0, -1.0, 10.0), REACH_MIN);
        assert_eq!(reach_step(3.9, 1.0, 10.0), REACH_MAX);
        assert_eq!(carry_axes(0.5, 0.9), (0.0, 0.9));
        assert_eq!(carry_axes(-0.9, 0.5), (-0.9, 0.0));
    }
}
