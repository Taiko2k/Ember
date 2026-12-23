mod common;
use common::*;
use glam::{Quat, Vec2, Vec3};
use underworld_layout::*;
use underworld_layout::spec::MAIN_AREA_OFFSET;

const EPS: f32 = 1e-3;

fn approx(a: f32, b: f32) {
    assert!((a - b).abs() < EPS, "{a} != {b}");
}
fn approx3(a: Vec3, b: Vec3) {
    assert!((a - b).length() < EPS, "{a:?} != {b:?}");
}

#[test]
fn parses_the_documented_layout_json() {
    let json = r#"{
      "open": true, "view_open": true, "window_mode": 3, "ready": true, "node_id": 57,
      "monitor": {"connector": "Meta-0", "x": 1920, "y": 0, "width": 1920, "height": 1080, "scale": 2},
      "desired_width_px": 4224, "desired_height_px": 2160, "row_height": 1080,
      "tiles":  [{"id": "win:2241", "title": "t", "x": 16, "y": 16, "width": 1032, "height": 1048,
                  "limits": {"min": [360, 200], "max": [2400, 1512]}}],
      "popups": [{"id": "win:2250", "parent": "win:2241", "x": 300, "y": 120, "width": 240, "height": 300}],
      "pinned": [{"id": "win:2241", "mode": "left", "tile": true, "title": "t",
                  "x": 16, "y": 16, "width": 1032, "height": 1048, "limits": null}]
    }"#;
    let l: ExtLayout = serde_json::from_str(json).unwrap();
    assert_eq!(l.tiles.len(), 1);
    assert_eq!(l.pinned[0].mode, PinMode::Left);
    assert!(l.pinned[0].limits.is_none());
    assert_eq!(l.popups[0].parent.as_deref(), Some("win:2241"));
    assert_eq!(l.scale(), 2.0);
    // not-ready layout: nulls and missing keys
    let l: ExtLayout = serde_json::from_str(r#"{"open":false,"monitor":null,"tiles":[],"popups":[],"pinned":[]}"#).unwrap();
    assert!(run(&l).panels.is_empty());
}

#[test]
fn one_window_is_flat_and_fills_the_main_area() {
    let l = layout_n(1);
    let p = run(&l);
    assert!(!p.curved);
    let t = p.tile("win:100").unwrap();
    let a = anchor().pose();
    let local = a.inverse_transform_point(t.pose.position);
    approx3(local, MAIN_AREA_OFFSET);
    let mpp = 1.6 / 1920.0;
    approx(t.size.x, 1888.0 * mpp);
    approx(t.size.y, 1048.0 * mpp);
    approx3(t.pose.normal(), a.normal());
    assert!(t.corner_radius > 0.0 && t.corner_radius <= 15.0 * mpp + 1e-6);
}

#[test]
fn locked_tiles_reserve_the_centre_and_keep_their_width_on_wide_rows() {
    let mut l = layout_n(1);
    l.tiles[0].locked = true;
    let right = run(&l);
    let tile = right.tile("win:100").unwrap();
    let x = anchor().pose().inverse_transform_point(tile.pose.position).x;
    approx(x - tile.size.x * 0.5, LayoutSettings::default().main_slot_size(l.gap()).x * 0.5 + grab::SIDE_SLOT_GAP);

    let mut l = layout_n(5);
    for t in &mut l.tiles[1..] {
        t.locked = true;
    }
    let settings = LayoutSettings { window_scale: 1.6, ..Default::default() };
    let row = place(&l, &anchor(), &settings, &PinState::default(), &Wrists::default(), true);
    assert!(!row.curved);
    let mut edge = f32::NEG_INFINITY;
    for (tile, source) in row.panels.iter().zip(&l.tiles) {
        let centre = anchor().pose().inverse_transform_point(tile.pose.position).x;
        approx(tile.size.x, source.width * settings.mpp());
        assert!(centre - tile.size.x * 0.5 > edge);
        edge = centre + tile.size.x * 0.5;
    }
}

#[test]
fn side_windows_sit_in_the_middle_of_their_slots_at_every_scale() {
    let mut l = layout_n(4);
    for t in &mut l.tiles {
        (t.width, t.height) = (1888.0, 1048.0);
    }
    for t in &mut l.tiles[1..] {
        t.locked = true;
    }
    l.tiles[2].width = 700.0; // a fixed-size window
    for window_scale in [0.5, 0.8, 1.0, 1.3] {
        let settings = LayoutSettings { window_scale, ..Default::default() };
        let row = place(&l, &anchor(), &settings, &PinState::default(), &Wrists::default(), true);
        let r = anchor().curve_radius();
        let step = settings.main_slot_size(l.gap()).x * window_scale + grab::SIDE_SLOT_GAP;
        for (i, tile) in row.panels.iter().enumerate() {
            let p = anchor().pose().inverse_transform_point(tile.pose.position);
            let x = if row.curved { p.x.atan2(anchor().distance - p.z) * r } else { p.x };
            assert!((x - step * i as f32).abs() < 1e-3, "scale {window_scale} slot {i}: {x}");
        }
    }
}

#[test]
fn two_windows_are_flat_side_by_side_and_symmetric() {
    let l = layout_n(2);
    assert_eq!(l.tiles[0].width, 1032.0);
    let p = run(&l);
    assert!(!p.curved);
    let a = anchor().pose();
    let l0 = a.inverse_transform_point(p.tile("win:100").unwrap().pose.position);
    let l1 = a.inverse_transform_point(p.tile("win:101").unwrap().pose.position);
    approx(l0.x, -l1.x);
    approx(l0.y, l1.y);
    approx(l0.z, -0.35);
    approx(l1.z, -0.35);
    approx(l1.x - l0.x, (1032.0 + 16.0) * 1.6 / 1920.0);
    approx(p.tile("win:100").unwrap().size.x, 1032.0 * 1.6 / 1920.0);
}

#[test]
fn three_to_six_windows_wrap_a_cylinder_round_the_head() {
    let settings = LayoutSettings { window_scale: 1.0, ..Default::default() };
    for n in 3..=6 {
        let l = layout_n(n);
        let anc = anchor();
        let p = place(&l, &anc, &settings, &PinState::default(), &Wrists::default(), true);
        assert!(p.curved, "n={n}");
        approx(p.radius, 1.55);
        let mpp = 1.6 / 1920.0;
        let mut angles = vec![];
        for t in &l.tiles {
            let pan = p.tile(&t.id).unwrap();
            // on the cylinder of radius R about the head, at the same height
            let d = pan.pose.position - anc.head;
            approx(Vec2::new(d.x, d.z).length(), 1.55);
            // faces the head (normal points at the head, no pitch)
            let to_head = Vec3::new(-d.x, 0.0, -d.z).normalize();
            approx3(pan.pose.normal(), to_head);
            approx(pan.pose.normal().y, 0.0);
            // keeps its own size
            approx(pan.size.x, t.width * mpp);
            angles.push(d.x.atan2(-d.z));
        }
        // symmetric about straight ahead, growing equally left and right
        for i in 0..n {
            approx(angles[i], -angles[n - 1 - i]);
        }
        // arc length between neighbours = centre distance in px * mpp
        for i in 1..n {
            let arc = (angles[i] - angles[i - 1]) * 1.55;
            let want = (l.tiles[i].x + l.tiles[i].width / 2.0 - l.tiles[i - 1].x - l.tiles[i - 1].width / 2.0) * mpp;
            approx(arc, want);
        }
        // order shown = left to right
        assert!(angles.windows(2).all(|w| w[1] > w[0]));
    }
}

#[test]
fn curve_total_span_for_six_is_reasonable() {
    let l = layout_n(6);
    let p = run(&l);
    let a0 = (p.tile("win:100").unwrap().pose.position - anchor().head).x.atan2(-(p.tile("win:100").unwrap().pose.position - anchor().head).z);
    assert!(a0.abs() < 1.0, "half span {a0}"); // < 57 degrees for the default stream width
}

#[test]
fn curve_half_angle_clamp_keeps_order() {
    let l = layout_n(6);
    let s = LayoutSettings { curve_max_half_angle: 0.3, ..Default::default() };
    let p = place(&l, &anchor(), &s, &PinState::default(), &Wrists::default(), true);
    let angles: Vec<f32> = l
        .tiles
        .iter()
        .map(|t| {
            let d = p.tile(&t.id).unwrap().pose.position - anchor().head;
            d.x.atan2(-d.z)
        })
        .collect();
    approx(angles[5], 0.3 * (angles[5] / angles[5].abs()).abs());
    assert!(angles.windows(2).all(|w| w[1] > w[0]));
}

#[test]
fn primary_window_scale_keeps_the_centre_fixed() {
    let l = layout_n(1);
    let anc = anchor();
    let at = |s: f32| {
        let st = LayoutSettings { window_scale: s, ..Default::default() };
        let p = place(&l, &anc, &st, &PinState::default(), &Wrists::default(), true);
        let t = p.tile("win:100").unwrap().clone();
        let local = anc.pose().inverse_transform_point(t.pose.position);
        (local, t.size.x)
    };
    let (c1, w1) = at(1.0);
    let (c2, w2) = at(1.6);
    let (c3, w3) = at(0.5);
    for centre in [c1, c2, c3] {
        approx3(centre, MAIN_AREA_OFFSET);
    }
    approx(w2 / w1, 1.6);
    approx(w3 / w1, 0.5);
}

#[test]
fn curved_window_scale_keeps_the_first_tiles_corner_fixed() {
    let l = layout_n(6);
    let anc = anchor();
    let corner = |window_scale| {
        let st = LayoutSettings { window_scale, curve_max_half_angle: 0.6, ..Default::default() };
        let p = place(&l, &anc, &st, &PinState::default(), &Wrists::default(), true);
        let t = p.tile("win:100").unwrap();
        let d = t.pose.position - anc.head;
        let centre_arc = d.x.atan2(-d.z) * p.radius;
        Vec2::new(centre_arc - t.size.x / 2.0, d.y + t.size.y / 2.0)
    };
    assert!(corner(1.0).abs_diff_eq(corner(0.5), EPS));
    assert!(corner(1.0).abs_diff_eq(corner(1.6), EPS));
}

#[test]
fn fixed_size_and_tall_windows_share_the_primary_slot_centre() {
    let mut l = layout_n(1);
    for (width, height) in [(640.0, 360.0), (1888.0, 1400.0)] {
        l.tiles[0].width = width;
        l.tiles[0].height = height;
        l.row_height = height + 32.0;
        let p = run(&l);
        let t = p.tile("win:100").unwrap();
        approx3(anchor().pose().inverse_transform_point(t.pose.position), MAIN_AREA_OFFSET);
    }
}

#[test]
fn anchor_yaw_pitch_and_distance_move_everything_together() {
    let l = layout_n(3);
    let mut a = anchor();
    let before = place(&l, &a, &LayoutSettings::default(), &PinState::default(), &Wrists::default(), true);
    a.recentre(0.9);
    a.distance = 1.7;
    let after = place(&l, &a, &LayoutSettings::default(), &PinState::default(), &Wrists::default(), true);
    // the head stays the centre of the curve; radius follows distance
    approx(after.radius, 2.05);
    for t in &l.tiles {
        let d = after.tile(&t.id).unwrap().pose.position - a.head;
        approx(Vec2::new(d.x, d.z).length(), 2.05);
        assert!(before.tile(&t.id).unwrap().pose.position != after.tile(&t.id).unwrap().pose.position);
    }
    // anchor 1.2 m ahead at yaw 0
    let a0 = anchor();
    approx3(a0.pose().position, a0.head + Vec3::new(0.0, 0.0, -1.2));
    // yaw extraction round trip
    let q = Quat::from_rotation_y(0.7) * Quat::from_rotation_x(-0.3);
    approx(Anchor::yaw_of(q), 0.7);
}

#[test]
fn round_trip_pose_to_hit_to_logical_px() {
    for n in [1usize, 2, 3, 4, 6] {
        let l = layout_n(n);
        let anc = anchor();
        let p = run(&l);
        for t in &l.tiles {
            let pan = p.tile(&t.id).unwrap();
            for (fx, fy) in [(0.0, 0.0), (1.0, 0.0), (0.5, 0.5), (0.99, 0.99), (0.25, 0.75), (0.5, 1.0)] {
                let px = Vec2::new(t.x + t.width * fx, t.y + t.height * fy);
                let world = pan.px_to_world(px);
                let ray = Ray::new(anc.head, world - anc.head);
                let (id, hit) = p.hit_test(&ray).expect("hit");
                assert_eq!(id.window, t.id, "n={n} f=({fx},{fy})");
                assert!((hit.px - px).length() < 0.05, "{:?} vs {:?}", hit.px, px);
                approx3(hit.point, world);
            }
        }
    }
}

#[test]
fn rays_between_or_outside_tiles_miss_and_back_hits_are_ignored() {
    let l = layout_n(1);
    let p = run(&l);
    let anc = anchor();
    // far above
    assert!(p.hit_test(&Ray::new(anc.head, Vec3::new(0.0, 1.0, -0.2))).is_none());
    // from behind
    let t = p.tile("win:100").unwrap();
    let behind = Ray::new(t.pose.position - t.pose.normal(), t.pose.normal());
    assert!(p.hit_test(&behind).is_none());
}

#[test]
fn hit_px_is_clamped_to_the_rect() {
    let l = layout_n(1);
    let p = run(&l);
    let t = p.tile("win:100").unwrap();
    let edge = t.pose.transform_point(Vec3::new(t.size.x / 2.0, t.size.y / 2.0, 0.0));
    let ray = Ray::new(t.pose.position + t.pose.normal(), edge - (t.pose.position + t.pose.normal()));
    let h = t.hit(&ray).unwrap();
    assert!(h.px.x <= t.source.right() && h.px.y >= t.source.y);
}

#[test]
fn overlay_hidden_drops_tiles_and_popups_keeps_pins() {
    let mut l = layout_n(1);
    l.pinned.push(ExtPinned {
        id: "win:900".into(),
        mode: PinMode::Detached,
        tile: false,
        from: None,
        title: String::new(),
        x: 16.0,
        y: 1100.0,
        width: 600.0,
        height: 400.0,
        limits: None,
        capture: None,
    });
    l.popups.push(ExtPopup { id: "win:p1".into(), parent: Some("win:100".into()), x: 100.0, y: 100.0, width: 200.0, height: 200.0, capture: None });
    let shown = run(&l);
    assert!(shown.panels.iter().any(|p| p.id.window == "win:p1"));
    let hidden = place(&l, &anchor(), &LayoutSettings::default(), &PinState::default(), &Wrists::default(), false);
    assert!(hidden.tile("win:100").is_none());
    assert!(!hidden.panels.iter().any(|p| p.id.window == "win:p1"));
    assert!(hidden.panels.iter().any(|p| p.id.window == "win:900" && p.id.instance == Instance::Detached));
}

#[test]
fn not_ready_or_view_closed_gives_no_tiles() {
    let mut l = layout_n(2);
    l.view_open = false;
    assert!(run(&l).panels.is_empty());
    let mut l = layout_n(2);
    l.ready = false;
    assert!(run(&l).panels.is_empty());
}

// ------------------------------------------------------------ popups

#[test]
fn popup_floats_1cm_in_front_of_parent_at_the_right_spot_and_wins_the_hit() {
    let mut l = layout_n(1);
    l.popups.push(ExtPopup { id: "win:p".into(), parent: Some("win:100".into()), x: 300.0, y: 120.0, width: 240.0, height: 300.0, capture: None });
    let p = run(&l);
    let parent = p.tile("win:100").unwrap();
    let pop = p.panels.iter().find(|x| x.id.window == "win:p").unwrap();
    assert_eq!(pop.id.popup_of.as_deref(), Some("win:100"));
    let rel = parent.pose.inverse_transform_point(pop.pose.position);
    approx(rel.z, 0.01);
    let mpp = 1.6 / 1920.0;
    approx(rel.x, (420.0 - parent.source.center().x) * mpp);
    approx(rel.y, -(270.0 - parent.source.center().y) * mpp);
    approx(pop.size.x, 240.0 * mpp);
    // a ray through the popup centre hits the popup, with the popup's own px (monitor space)
    let anc = anchor();
    let ray = Ray::new(anc.head, pop.pose.position - anc.head);
    let (id, hit) = p.hit_test(&ray).unwrap();
    assert!(id.is_popup());
    assert!((hit.px - Vec2::new(420.0, 270.0)).length() < 0.1);
    // beside the popup the tile is hit
    let beside = parent.px_to_world(Vec2::new(900.0, 700.0));
    let (id, hit) = p.hit_test(&Ray::new(anc.head, beside - anc.head)).unwrap();
    assert!(!id.is_popup());
    assert!((hit.px - Vec2::new(900.0, 700.0)).length() < 0.1);
}

#[test]
fn popup_follows_curved_parent() {
    let mut l = layout_n(4);
    let t = l.tiles[3].clone();
    l.popups.push(ExtPopup { id: "p".into(), parent: Some(t.id.clone()), x: t.x + 10.0, y: 50.0, width: 100.0, height: 100.0, capture: None });
    let p = run(&l);
    let par = p.tile(&t.id).unwrap();
    let pop = p.panels.iter().find(|x| x.id.window == "p").unwrap();
    approx3(pop.pose.normal(), par.pose.normal());
    approx(par.pose.inverse_transform_point(pop.pose.position).z, 0.01);
}

#[test]
fn popup_parent_resolution_rules() {
    let known = vec![
        ("a".to_string(), Rect::new(0.0, 0.0, 100.0, 100.0)),
        ("b".to_string(), Rect::new(200.0, 0.0, 100.0, 100.0)),
    ];
    // named parent wins even if the centre is elsewhere
    assert_eq!(resolve_popup_parent(Some("a"), Rect::new(220.0, 10.0, 20.0, 20.0), &known).as_deref(), Some("a"));
    // unknown name falls back to containment
    assert_eq!(resolve_popup_parent(Some("zzz"), Rect::new(220.0, 10.0, 20.0, 20.0), &known).as_deref(), Some("b"));
    // null parent, centre containment
    assert_eq!(resolve_popup_parent(None, Rect::new(10.0, 10.0, 20.0, 20.0), &known).as_deref(), Some("a"));
    // nowhere: nearest
    assert_eq!(resolve_popup_parent(None, Rect::new(130.0, 10.0, 20.0, 20.0), &known).as_deref(), Some("a"));
    assert_eq!(resolve_popup_parent(None, Rect::new(160.0, 10.0, 20.0, 20.0), &known).as_deref(), Some("b"));
    assert_eq!(resolve_popup_parent(None, Rect::new(0.0, 0.0, 1.0, 1.0), &[]), None);
}

// ------------------------------------------------------------ docked and detached

fn pinned(id: &str, mode: PinMode, tile: bool, w: f32, h: f32) -> ExtPinned {
    ExtPinned { id: id.into(), mode, tile, from: None, title: String::new(), x: 16.0, y: 1100.0, width: w, height: h, limits: None, capture: None }
}

#[test]
fn docked_copies_stack_upwards_with_16cm_long_side() {
    let mut l = layout_n(2);
    l.pinned.push(pinned("win:100", PinMode::Left, true, 1032.0, 1048.0));
    l.pinned.push(pinned("win:777", PinMode::Left, false, 800.0, 400.0));
    l.pinned.push(pinned("win:101", PinMode::Right, true, 1032.0, 1048.0));
    let w = wrist_pair();
    let mut pins = PinState::default();
    pins.dock_scale.insert("win:777".into(), 0.5);
    let p = place(&l, &anchor(), &LayoutSettings::default(), &pins, &w, true);
    let find = |id: &str, wr| p.panels.iter().find(|x| x.id.window == id && x.id.instance == Instance::Docked(wr)).unwrap();
    let a = find("win:100", Wrist::Left);
    let b = find("win:777", Wrist::Left);
    let c = find("win:101", Wrist::Right);
    approx(a.size.y.max(a.size.x), 0.16);
    approx(b.size.x.max(b.size.y), 0.08); // dock scale 0.5
    approx(c.size.y.max(c.size.x), 0.16);
    let wl = w.left.unwrap().pose;
    let la = wl.inverse_transform_point(a.pose.position);
    let lb = wl.inverse_transform_point(b.pose.position);
    approx(la.y - a.size.y / 2.0, 0.05); // stack starts 5 cm above the watch centre
    approx(lb.y - b.size.y / 2.0, 0.05 + a.size.y + 0.035 + 0.012);
    assert!(lb.y > la.y);
    // the tile also stays in the row
    assert!(p.tile("win:100").is_some());
    // docked copies are in the watch frame
    approx3(a.pose.normal(), wl.normal());
}

#[test]
fn docked_hit_maps_to_the_pinned_rect_px() {
    let mut l = layout_n(1);
    l.pinned.push(pinned("win:100", PinMode::Right, true, 1888.0, 1048.0));
    let w = wrist_pair();
    let p = place(&l, &anchor(), &LayoutSettings::default(), &PinState::default(), &w, true);
    let d = p.panels.iter().find(|x| matches!(x.id.instance, Instance::Docked(_))).unwrap();
    let px = Vec2::new(16.0 + 400.0, 1100.0 + 300.0);
    let world = d.px_to_world(px);
    let ray = Ray::new(world + d.pose.normal() * 0.2, -d.pose.normal());
    let (id, hit) = p.hit_test(&ray).unwrap();
    assert_eq!(id.instance, Instance::Docked(Wrist::Right));
    assert!((hit.px - px).length() < 0.05);
}

#[test]
fn faded_dock_is_not_interactive_but_still_occludes() {
    let mut l = layout_n(1);
    l.pinned.push(pinned("win:100", PinMode::Left, true, 1888.0, 1048.0));
    let mut w = wrist_pair();
    w.left.as_mut().unwrap().opacity = 0.1;
    let p = place(&l, &anchor(), &LayoutSettings::default(), &PinState::default(), &w, true);
    let d = p.panels.iter().find(|x| matches!(x.id.instance, Instance::Docked(_))).unwrap();
    assert!(!d.interactive);
    let ray = Ray::new(d.pose.position + d.pose.normal(), -d.pose.normal());
    assert!(p.hit_test(&ray).is_none());
    w.left.as_mut().unwrap().opacity = 0.0;
    let p = place(&l, &anchor(), &LayoutSettings::default(), &PinState::default(), &w, true);
    assert!(p.occluders().iter().all(|o| !matches!(o.id.instance, Instance::Docked(_))));
}

#[test]
fn popups_attach_to_docked_copies_with_3mm_offset() {
    let mut l = layout_n(1);
    l.pinned.push(pinned("win:100", PinMode::Left, true, 1888.0, 1048.0));
    l.popups.push(ExtPopup { id: "pp".into(), parent: Some("win:100".into()), x: 100.0, y: 100.0, width: 200.0, height: 100.0, capture: None });
    let p = place(&l, &anchor(), &LayoutSettings::default(), &PinState::default(), &wrist_pair(), true);
    let pops: Vec<_> = p.panels.iter().filter(|x| x.id.window == "pp").collect();
    assert_eq!(pops.len(), 2); // one over the tile, one over the dock
    let dock_pop = pops.iter().find(|x| matches!(x.id.instance, Instance::Docked(_))).unwrap();
    let dock = p.panels.iter().find(|x| matches!(x.id.instance, Instance::Docked(_)) && !x.id.is_popup()).unwrap();
    approx(dock.pose.inverse_transform_point(dock_pop.pose.position).z, 0.003);
}

#[test]
fn detached_uses_remembered_pose_or_defaults_to_front_of_head() {
    let mut l = layout_n(1);
    l.pinned.push(pinned("win:900", PinMode::Detached, false, 960.0, 540.0));
    let anc = anchor();
    let settings = LayoutSettings::default();
    let p = place(&l, &anc, &settings, &PinState::default(), &Wrists::default(), true);
    let d = p.panels.iter().find(|x| x.id.instance == Instance::Detached).unwrap();
    approx3(d.pose.position, anc.head + Vec3::new(0.0, 0.0, -1.55));
    approx(d.size.x, 960.0 * settings.mpp());
    let mut pins = PinState::default();
    let remembered = Pose::new(Vec3::new(2.0, 1.0, -1.0), Quat::from_rotation_y(0.5));
    pins.detached.insert("win:900".into(), remembered);
    let st = LayoutSettings { window_scale: 1.2, ..Default::default() };
    let p = place(&l, &anc, &st, &pins, &Wrists::default(), true);
    let d = p.panels.iter().find(|x| x.id.instance == Instance::Detached).unwrap();
    assert_eq!(d.pose, remembered);
    approx(d.size.x, 960.0 * 1.6 / 1920.0 * 1.2); // window scale applies to detached too
    // stays put when the dashboard anchor turns
    let mut a2 = anc;
    a2.recentre(1.2);
    let p2 = place(&l, &a2, &st, &pins, &Wrists::default(), true);
    assert_eq!(p2.panels.iter().find(|x| x.id.instance == Instance::Detached).unwrap().pose, remembered);
}

#[test]
fn detach_keeps_the_tile_pose_exactly() {
    let mut l = layout_n(3);
    let anc = anchor();
    let mut st = LayoutState::new(anc);
    st.dashboard.overlay = Overlay::Visible;
    let before = st.update(&l, &Wrists::default());
    let id = "win:101";
    let tile_pose = before.tile(id).unwrap().pose;
    st.remember_detach_pose(id, &before);
    // extension: window 101 leaves the row and goes to the shelf
    let t = l.tiles.remove(1);
    l.pinned.push(ExtPinned { id: id.into(), mode: PinMode::Detached, tile: false, from: None, title: String::new(), x: 16.0, y: 1100.0, width: t.width, height: t.height, limits: None, capture: None });
    let after = st.update(&l, &Wrists::default());
    let d = after.panels.iter().find(|x| x.id.window == id).unwrap();
    assert_eq!(d.id.instance, Instance::Detached);
    assert_eq!(d.pose, tile_pose);
    approx(d.size.x, t.width * st.settings.mpp());
}

#[test]
fn occluders_cover_every_visible_panel() {
    let mut l = layout_n(3);
    l.popups.push(ExtPopup { id: "p".into(), parent: Some("win:100".into()), x: 20.0, y: 20.0, width: 50.0, height: 50.0, capture: None });
    let p = run(&l);
    let o = p.occluders();
    assert_eq!(o.len(), p.panels.len());
    assert_eq!(o.len(), 4);
    let t = p.tile("win:100").unwrap();
    let oc = o.iter().find(|x| x.id == t.id).unwrap();
    approx(oc.half_size.x, t.size.x / 2.0);
    assert_eq!(oc.pose, t.pose);
    assert_eq!(oc.corner_radius, t.corner_radius);
}

#[test]
fn dock_slider_and_send_back_geometry() {
    let size = Vec2::new(0.16, 0.09);
    let s = dock_slider_center(size);
    assert!(s.y > size.y / 2.0);
    let l = dock_send_back_center(size, Wrist::Left);
    let r = dock_send_back_center(size, Wrist::Right);
    approx(l.x, -r.x);
    assert!(r.x > size.x / 2.0); // outside the window, away from the body
    approx(r.y, size.y / 2.0 - 0.011);
}

// ------------------------------------------------------------ serde

#[test]
fn layout_state_survives_a_serde_round_trip_across_module_reloads() {
    let mut l = layout_n(3);
    l.pinned.push(pinned("win:100", PinMode::Left, true, 600.0, 400.0));
    l.pinned.push(pinned("win:900", PinMode::Detached, false, 600.0, 400.0));
    let mut st = LayoutState::new(anchor());
    st.dashboard.apply(DashEvent::ToggleOverlay);
    st.dashboard.apply(DashEvent::LaunchApp { item_id: "app:x.desktop".into(), app_id: "x.desktop".into(), now: 1.0 });
    st.pins.dock_scale.insert("win:100".into(), 1.3);
    st.pins.detached.insert("win:900".into(), Pose::new(Vec3::new(1.0, 1.5, -2.0), Quat::from_rotation_y(0.3)));
    st.settings.window_scale = 1.25;
    let before = st.update(&l, &wrist_pair());
    let json = serde_json::to_string(&st).unwrap();
    let mut back: LayoutState = serde_json::from_str(&json).unwrap();
    assert_eq!(back, st);
    let after = back.update(&l, &wrist_pair());
    assert_eq!(before, after);
    let pjson = serde_json::to_string(&after).unwrap();
    let pback: Placement = serde_json::from_str(&pjson).unwrap();
    assert_eq!(pback.panels.len(), after.panels.len());
}

#[test]
fn drop_preview_keeps_the_carried_window_and_adds_its_slot() {
    use underworld_layout::predict::{preview_drop, DropTarget};
    let l: ExtLayout = serde_json::from_value(serde_json::json!({
        "open": true, "view_open": true, "ready": true, "window_mode": 3,
        "monitor": {"width": 1920, "height": 1080, "scale": 2}, "row_height": 1080,
        "tiles": [{"id": "a", "x": 16, "y": 16, "width": 1888, "height": 1048}],
        "pinned": [{"id": "d", "mode": "detached", "tile": false, "x": 16, "y": 1080, "width": 800, "height": 600}]
    }))
    .unwrap();
    let p = preview_drop(&l, [1920.0, 1080.0], "d", DropTarget::Side).unwrap();
    let anchor = Anchor::at_open(Vec3::new(0.0, 0.0, 1.2), 0.0, 1.2);
    let placed = place(&p.layout, &anchor, &LayoutSettings::default(), &PinState::default(), &Wrists::default(), true);
    let of = |id: &str| placed.panels.iter().filter(|q| q.id.window == id && q.id.popup_of.is_none()).map(|q| q.id.instance).collect::<Vec<_>>();
    assert_eq!(of("a"), [Instance::Tile]);
    let mut d = of("d");
    d.sort();
    assert_eq!(d.len(), 2, "{d:?}: a slot in the row and the carried window");
    assert!(d.contains(&Instance::Tile) && d.contains(&Instance::Detached));
}
