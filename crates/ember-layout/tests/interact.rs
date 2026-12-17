use glam::{Vec2, Vec3};
use ember_layout::*;

fn v(x: f32, y: f32) -> Vec2 {
    Vec2::new(x, y)
}
fn approx(a: f32, b: f32) {
    assert!((a - b).abs() < 1e-3, "{a} != {b}");
}

const SIZE: Vec2 = Vec2::new(0.8, 0.5);

#[test]
fn resize_hit_edges_corners_and_reach() {
    assert_eq!(resize_hit(v(0.0, 0.0), SIZE, false), None); // inside
    assert_eq!(resize_hit(v(0.39, 0.1), SIZE, false), None);
    let e = resize_hit(v(0.45, 0.0), SIZE, false).unwrap(); // 5 cm right of the right edge
    assert!(e.right && !e.left && !e.top && !e.bottom && !e.is_corner());
    let e = resize_hit(v(-0.45, 0.1), SIZE, false).unwrap();
    assert!(e.left && !e.right && !e.vertical());
    let e = resize_hit(v(0.05, 0.31), SIZE, false).unwrap();
    assert!(e.top && !e.horizontal());
    let e = resize_hit(v(0.0, -0.32), SIZE, false).unwrap();
    assert!(e.bottom && !e.horizontal());
    // 80 mm reach
    assert!(resize_hit(v(0.4 + 0.079, 0.0), SIZE, false).is_some());
    assert!(resize_hit(v(0.4 + 0.081, 0.0), SIZE, false).is_none());
    // sticky: up to 120 mm
    assert!(resize_hit(v(0.4 + 0.11, 0.0), SIZE, true).is_some());
    assert!(resize_hit(v(0.4 + 0.13, 0.0), SIZE, true).is_none());
    // within 60 mm of a corner -> both axes
    let c = resize_hit(v(0.42, 0.27), SIZE, false).unwrap();
    assert!(c.is_corner() && c.right && c.top);
    let c = resize_hit(v(-0.41, -0.2), SIZE, false).unwrap(); // beside the left edge, 5 cm from the bottom-left corner
    assert!(c.is_corner() && c.left && c.bottom);
    let c = resize_hit(v(-0.41, -0.29), SIZE, false).unwrap();
    assert!(c.is_corner() && c.left && c.bottom);
    // far along an edge is only that edge
    let e = resize_hit(v(0.42, 0.0), SIZE, false).unwrap();
    assert!(!e.is_corner());
    // diagonal beyond the corner zone picks the axis with the larger overshoot
    let d = resize_hit(v(0.4 + 0.05, 0.25 + 0.05 + 0.0), SIZE, false);
    assert!(d.is_some());
    let d = resize_hit(v(0.4 + 0.058, 0.25 + 0.056 - 0.0), SIZE, true).unwrap();
    assert!(d.is_corner() || d.right);
}

#[test]
fn corner_zone_edge_distances() {
    // 59 mm along the top edge from the top-right corner, right above it
    let e = resize_hit(v(0.4 - 0.059, 0.25 + 0.01), SIZE, false).unwrap();
    assert!(e.is_corner());
    let e = resize_hit(v(0.4 - 0.065, 0.25 + 0.01), SIZE, false).unwrap();
    assert!(!e.is_corner() && e.top);
}

#[test]
fn tap_rule() {
    assert!(is_tap(0.2, 0.01));
    assert!(!is_tap(0.4, 0.01));
    assert!(!is_tap(0.2, 0.02));
}

fn limits() -> Option<ExtLimits> {
    Some(ExtLimits { min: [360.0, 200.0], max: [2400.0, 1512.0] })
}

#[test]
fn resize_preview_keeps_the_opposite_edge_fixed() {
    let mpp = 1.6 / 1920.0;
    let start = v(1000.0, 600.0);
    let half = start * mpp * 0.5;
    // drag the right edge 10 cm further out
    let e = Edges { right: true, ..Default::default() };
    let r = resize_preview(start, mpp, e, v(half.x + 0.10, 0.0), limits()).unwrap();
    assert_eq!(r.size_px.y, 600.0);
    approx(r.size_px.x, 1000.0 + 0.10 / mpp);
    approx(r.center.x - r.size_m.x / 2.0, -half.x); // left edge unmoved
    // drag the left edge inwards
    let e = Edges { left: true, ..Default::default() };
    let r = resize_preview(start, mpp, e, v(-half.x + 0.2, 0.0), limits()).unwrap();
    approx(r.center.x + r.size_m.x / 2.0, half.x); // right edge unmoved
    assert!(r.size_px.x < 1000.0);
    // corner: top-right
    let e = Edges { right: true, top: true, ..Default::default() };
    let r = resize_preview(start, mpp, e, v(half.x + 0.05, half.y + 0.05), limits()).unwrap();
    approx(r.center.x - r.size_m.x / 2.0, -half.x);
    approx(r.center.y - r.size_m.y / 2.0, -half.y);
    assert!(r.size_px.x > 1000.0 && r.size_px.y > 600.0);
    // bottom edge dragged down
    let e = Edges { bottom: true, ..Default::default() };
    let r = resize_preview(start, mpp, e, v(0.0, -half.y - 0.1), limits()).unwrap();
    approx(r.center.y + r.size_m.y / 2.0, half.y);
    // integer logical size
    assert_eq!(r.size_px.y, r.size_px.y.round());
}

#[test]
fn resize_preview_clamps_to_limits_and_refuses_fixed_size_windows() {
    let mpp = 1.6 / 1920.0;
    let start = v(1000.0, 600.0);
    let e = Edges { right: true, ..Default::default() };
    let r = resize_preview(start, mpp, e, v(10.0, 0.0), limits()).unwrap();
    assert_eq!(r.size_px.x, 2400.0);
    let r = resize_preview(start, mpp, e, v(-10.0, 0.0), limits()).unwrap();
    assert_eq!(r.size_px.x, 360.0);
    // app min below 320x200 still floors at 320x200
    let lim = Some(ExtLimits { min: [100.0, 100.0], max: [2400.0, 1512.0] });
    let e = Edges { right: true, bottom: true, ..Default::default() };
    let r = resize_preview(start, mpp, e, v(-10.0, 10.0), lim).unwrap();
    assert_eq!((r.size_px.x, r.size_px.y), (320.0, 200.0));
    assert!(resize_preview(start, mpp, e, v(0.0, 0.0), None).is_none());
    assert!(resize_preview(start, mpp, Edges::default(), v(0.0, 0.0), limits()).is_none());
}

#[test]
fn glow_outline_numbers() {
    let (half, r) = glow_outline(SIZE);
    approx(half.x, 0.418);
    assert_eq!(r, 0.0);
}

#[test]
fn window_buttons_positions_and_picking() {
    let b = window_buttons(SIZE, false);
    let get = |k| b.iter().find(|x| x.kind == k).unwrap().center;
    approx(get(ButtonKind::Close).x, 0.4 - 0.004);
    approx(get(ButtonKind::Close).y, 0.25 + 0.030);
    approx(get(ButtonKind::Close).x - get(ButtonKind::Minimize).x, 0.04);
    approx(get(ButtonKind::DockLeft).x, -0.418);
    approx(get(ButtonKind::DockRight).y, -0.268);
    approx(get(ButtonKind::Unlock).x, 0.0);
    assert!(b.iter().all(|x| x.kind != ButtonKind::Mover));
    let d = window_buttons(SIZE, true);
    let dg = |k| d.iter().find(|x| x.kind == k).unwrap().center;
    approx(dg(ButtonKind::SendBack).x - dg(ButtonKind::Mover).x, 0.04);
    assert!(d.iter().all(|x| x.kind != ButtonKind::Unlock));
    // hit radius 24 mm, nearest wins
    assert_eq!(pick_button(&b, get(ButtonKind::Close) + v(0.02, 0.0)), Some(ButtonKind::Close));
    assert_eq!(pick_button(&b, get(ButtonKind::Close) + v(0.0, 0.03)), None); // 30 mm: outside the 24 mm hit radius
    // between close and minimize (centres 40 mm apart), a point 15 mm from minimize is closer to minimize
    let mid = get(ButtonKind::Minimize) + v(0.015, 0.0);
    assert_eq!(pick_button(&b, mid), Some(ButtonKind::Minimize));
    assert_eq!(pick_button(&b, v(0.0, 0.0)), None);
}

#[test]
fn scale_sliders() {
    approx(quantize_window_scale(1.02), 1.0);
    approx(quantize_window_scale(1.03), 1.05);
    approx(quantize_window_scale(0.1), 0.5);
    approx(quantize_window_scale(9.0), 1.6);
    approx(slider_value(-0.057, 0.114, 0.5, 1.6), 0.5);
    approx(slider_value(0.0, 0.114, 0.5, 1.6), 1.05);
    approx(slider_value(1.0, 0.114, 0.5, 1.6), 1.6);
    approx(dock_slider_value(0.0), 1.05);
    assert!(crossed_unity(0.95, 1.0));
    assert!(crossed_unity(1.05, 0.95));
    assert!(!crossed_unity(1.05, 1.1));
    assert!(!crossed_unity(0.9, 0.95));
}

#[test]
fn window_modes() {
    assert_eq!(WindowMode::from_u32(1), Some(WindowMode::Single));
    assert_eq!(WindowMode::from_u32(4), None);
    assert_eq!(WindowMode::Split.max_tiles(), Some(2));
    assert_eq!(WindowMode::Multiple.max_tiles(), None);
    let mut s = ModeSwitcher::default();
    assert_eq!(s.highlighted(), WindowMode::Multiple);
    assert_eq!(s.click(WindowMode::Multiple), None);
    assert_eq!(s.click(WindowMode::Single), Some(1));
    assert_eq!(s.highlighted(), WindowMode::Multiple); // not until confirmed
    s.on_layout(3);
    assert_eq!(s.requested, Some(WindowMode::Single));
    s.on_layout(1);
    assert_eq!(s.highlighted(), WindowMode::Single);
    assert_eq!(s.requested, None);
    s.reset();
    assert_eq!(s.highlighted(), WindowMode::Multiple);
}

#[test]
fn distance_stick() {
    approx(stick_deflection(0.1), 0.0);
    approx(stick_deflection(-0.2), 0.0);
    approx(stick_deflection(1.0), 1.0);
    approx(stick_deflection(0.6), 0.5);
    approx(stick_deflection(-0.6), -0.5);
    assert_eq!(stronger_stick(0.3, -0.8), -0.8);
    // 0.65 m/s at full push, 50 ms cap on dt
    approx(dashboard_distance_step(1.2, 1.0, 0.016), 1.2 + 0.65 * 0.016);
    approx(dashboard_distance_step(1.2, 1.0, 1.0), 1.2 + 0.65 * 0.05);
    assert!(dashboard_distance_step(1.2, -1.0, 0.016) < 1.2);
    approx(dashboard_distance_step(1.2, 0.15, 0.016), 1.2);
    approx(dashboard_distance_step(1.89, 1.0, 0.05), 1.9);
    approx(dashboard_distance_step(0.61, -1.0, 0.05), 0.6);
    approx(detached_distance_step(1.0, 1.0, 0.05), 1.045);
    approx(detached_distance_step(0.36, -1.0, 0.05), 0.35);
    approx(detached_distance_step(3.99, 1.0, 0.05), 4.0);
    // holding for a long time reaches the limits
    let mut d = 1.2;
    for _ in 0..400 {
        d = dashboard_distance_step(d, 1.0, 0.016);
    }
    approx(d, 1.9);
}

#[test]
fn mover_swing_keeps_distance_faces_the_head_and_has_no_roll() {
    let head = Vec3::new(0.0, 1.6, 0.0);
    let mut a = Anchor::at_open(head, 0.0, 1.2);
    let hand = head + Vec3::new(0.2, -0.4, -0.3);
    let aim = |yaw: f32, pitch: f32| dir_from_angles(yaw, pitch) * 1.2 + head - hand;
    // grab with the ray pointing at the mover
    let drag = a.begin_swing(hand, aim(0.0, 0.0).normalize()).unwrap();
    // pressing doesn't move it
    a.swing(&drag, hand, aim(0.0, 0.0).normalize());
    assert!((a.yaw).abs() < 1e-3 && (a.pitch).abs() < 1e-3);
    // swing 40 degrees to the left and 20 up
    a.swing(&drag, hand, aim(0.7, 0.35).normalize());
    approx(a.yaw, 0.7);
    approx(a.pitch, 0.35);
    approx((a.pose().position - head).length(), 1.2);
    // the anchor's front (+z) points at the head, and there is no roll (local x stays horizontal)
    let n = a.pose().normal();
    let to_head = (head - a.pose().position).normalize();
    assert!((n - to_head).length() < 1e-3);
    let right = a.rotation() * Vec3::X;
    assert!(right.y.abs() < 1e-4);
    // elevation limit +-65 degrees
    a.swing(&drag, hand, aim(0.0, 1.3).normalize());
    approx(a.pitch, 65f32.to_radians());
    a.swing(&drag, hand, aim(0.0, -1.3).normalize());
    approx(a.pitch, -65f32.to_radians());
    // a ray that misses the sphere holds the last value
    let p = a.pitch;
    a.swing(&drag, Vec3::new(50.0, 1.0, 50.0), Vec3::X);
    assert_eq!(a.pitch, p);
    // reopening recentres
    a.recentre(0.2);
    assert_eq!((a.yaw, a.pitch), (0.2, 0.0));
}

#[test]
fn mover_grab_offset_does_not_jump() {
    let head = Vec3::ZERO;
    let mut a = Anchor::at_open(head, 0.5, 1.2);
    let hand = Vec3::new(0.0, -0.3, -0.2);
    // grab a point slightly off the dashboard centre
    let grab = dir_from_angles(0.6, 0.1) * 1.2 - hand;
    let drag = a.begin_swing(hand, grab.normalize()).unwrap();
    a.swing(&drag, hand, grab.normalize());
    approx(a.yaw, 0.5);
    approx(a.pitch, 0.0);
    // move the ray by +0.2 yaw: dashboard moves by +0.2
    let g2 = dir_from_angles(0.8, 0.1) * 1.2 - hand;
    a.swing(&drag, hand, g2.normalize());
    approx(a.yaw, 0.7);
}

#[test]
fn angle_helpers_round_trip() {
    for (y, p) in [(0.0, 0.0), (1.0, 0.5), (-2.5, -0.8), (3.0, 1.2)] {
        let (y2, p2) = angles_of(dir_from_angles(y, p));
        approx(y2, y);
        approx(p2, p);
    }
    let d = dir_from_angles(0.0, 0.0);
    assert!((d - Vec3::NEG_Z).length() < 1e-6);
    // detached facing pose points its front at the head
    let head = Vec3::new(0.0, 1.6, 0.0);
    let p = facing_head_pose(head, dir_from_angles(1.0, 0.3), 2.0);
    assert!((p.normal() - (head - p.position).normalize()).length() < 1e-3);
    assert!((p.rotation * Vec3::X).y.abs() < 1e-4);
}

#[test]
fn detached_swing_uses_the_current_distance() {
    let head = Vec3::new(0.0, 1.6, 0.0);
    let cur = (0.3, 0.0);
    let hand = head + Vec3::new(0.0, -0.5, -0.2);
    let dist = 2.5;
    let target = |y: f32, p: f32| (dir_from_angles(y, p) * dist + head - hand).normalize();
    let drag = SphereDrag::begin(head, dist, 1.4, cur, hand, target(0.3, 0.0)).unwrap();
    let (y, p) = drag.update(hand, target(-0.5, 0.4)).unwrap();
    approx(y, -0.5);
    approx(p, 0.4);
}

#[test]
fn top_buttons_match_the_full_set_and_the_zone_covers_them() {
    let t = top_buttons(SIZE);
    let all = window_buttons(SIZE, false);
    for b in t {
        assert_eq!(all.iter().find(|a| a.kind == b.kind).unwrap().center, b.center);
        assert!(button_zone(b.center, SIZE, false), "{:?}", b.kind);
    }
    approx(t[0].center.x, 0.4 - 0.004);
    approx(t[0].center.y, 0.25 + 0.03);
    approx(t[0].center.x - t[1].center.x, 0.04);
    // Top band inside the window, the strip above it, not the middle or far above.
    assert!(button_zone(v(0.0, 0.25 - 0.05), SIZE, false));
    assert!(!button_zone(v(0.0, 0.0), SIZE, false));
    assert!(!button_zone(v(0.0, 0.25 + 0.1), SIZE, false));
    assert!(button_zone(v(0.0, 0.25 + 0.1), SIZE, true)); // sticky: keep reach 120 mm
    assert!(!button_zone(v(0.6, 0.3), SIZE, true));
}
