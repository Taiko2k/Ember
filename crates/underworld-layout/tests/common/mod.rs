#![allow(dead_code)]
use underworld_layout::*;
use glam::{Quat, Vec2, Vec3};

pub fn monitor() -> ExtMonitor {
    ExtMonitor { connector: "Meta-0".into(), x: 1920, y: 0, width: 1920.0, height: 1080.0, scale: 2.0 }
}

pub fn tile(id: &str, x: f32, w: f32, h: f32) -> ExtTile {
    ExtTile {
        id: id.into(),
        title: id.into(),
        x,
        y: 16.0,
        width: w,
        height: h,
        limits: Some(ExtLimits { min: [360.0, 200.0], max: [2400.0, 1512.0] }),
        locked: false,
        capture: None,
    }
}

/// Mimic the extension's tiling (DBUS.md "Tiling rules") for `n` default tiles at 1920x1080 logical, scale 2.
pub fn layout_n(n: usize) -> ExtLayout {
    let g = 16.0;
    let base_phys = if n <= 1 { 3840.0 } else { 2.0 * (3840.0f32 * 1.10 / 4.0).round() * n.min(3) as f32 };
    let base = base_phys / 2.0;
    let w = ((base - g * (n as f32 + 1.0)) / n.max(1) as f32).floor();
    let mut tiles = vec![];
    for i in 0..n {
        tiles.push(tile(&format!("win:{}", 100 + i), g + i as f32 * (w + g), w, 1048.0));
    }
    ExtLayout {
        open: true,
        view_open: true,
        ready: true,
        node_id: Some(57),
        monitor: Some(monitor()),
        desired_width_px: Some(base_phys as u32),
        desired_height_px: Some(2160),
        row_height: 1080.0,
        tiles,
        ..Default::default()
    }
}

pub fn anchor() -> Anchor {
    Anchor::at_open(Vec3::new(0.3, 1.6, -0.2), 0.0, 1.2)
}

pub fn run(l: &ExtLayout) -> Placement {
    let settings = LayoutSettings { window_scale: 1.0, ..Default::default() };
    place(l, &anchor(), &settings, &PinState::default(), &Wrists::default(), true)
}

pub fn wrist_pair() -> Wrists {
    let left = Pose::new(Vec3::new(-0.3, 1.1, -0.4), Quat::from_rotation_y(0.4));
    let right = Pose::new(Vec3::new(0.3, 1.1, -0.4), Quat::from_rotation_y(-0.4));
    Wrists { left: Some(WristFrame { pose: left, opacity: 1.0 }), right: Some(WristFrame { pose: right, opacity: 1.0 }) }
}

pub fn v2(x: f32, y: f32) -> Vec2 {
    Vec2::new(x, y)
}
