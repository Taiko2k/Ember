//! Window panels in the world: the dashboard module's [`WindowLayout`] (or the built-in default
//! from underworld-layout while no module provides one) resolved against the anchor, plus hit tests
//! that map a laser to virtual-monitor logical px.
//!
//! Split (PLAN 6.3): the module decides *where* windows go (flat/curved/popups, from the
//! extension's layout, with underworld-layout); the host only resolves the frames every frame,
//! draws the quads, builds the occluders and maps hits back to `PointerMotion` coordinates.

use glam::{Quat, Vec3};
use underworld_layout::{Anchor, ExtLayout, Instance, LayoutSettings, PinState, Wrist, place};
use underworld_proto::windows::{WindowInstance, WindowLayout, WindowPanel};
use underworld_proto::{Placement, Pose};

use super::module_panels::{Frames, resolve};
use crate::xr::surface;

/// One window (or popup) quad in stage space.
#[derive(Clone, Debug, PartialEq)]
pub struct WinPanel {
    /// Unique per quad: window id, instance and parent.
    pub key: String,
    pub window: String,
    pub popup_of: Option<String>,
    pub instance: WindowInstance,
    pub pos: Vec3,
    pub rot: Quat,
    /// Metres.
    pub size: (f32, f32),
    /// Cut-out on the virtual monitor, logical px: x, y, w, h.
    pub source: [f64; 4],
    pub radius_m: f32,
    pub curve_radius: f32,
    pub interactive: bool,
}

impl WinPanel {
    /// Metres per logical px.
    pub fn mpp(&self) -> f32 {
        if self.source[2] > 0.0 { self.size.0 / self.source[2] as f32 } else { 0.0 }
    }

    pub fn normal(&self) -> Vec3 {
        self.rot * Vec3::Z
    }

    pub fn tangent_at_px(&self, px: (f64, f64)) -> Quat {
        let [x, _, w, _] = self.source;
        surface::tangent(self.rot, (px.0 - x - w * 0.5) as f32 * self.mpp(), self.curve_radius)
    }

    /// Ray hit: (distance, logical px on the monitor, world point).
    pub fn hit(&self, origin: Vec3, dir: Vec3) -> Option<(f32, (f64, f64), Vec3)> {
        let inv = self.rot.inverse();
        let (t, x, y) = surface::ray_hit(inv * (origin - self.pos), inv * dir, self.curve_radius)?;
        if x.abs() > self.size.0 * 0.5 + 1e-5 || y.abs() > self.size.1 * 0.5 + 1e-5 {
            return None;
        }
        Some((t, self.local_to_px((x, y)), origin + dir * t))
    }

    pub fn local_to_px(&self, l: (f32, f32)) -> (f64, f64) {
        let m = self.mpp() as f64;
        let [x, y, w, h] = self.source;
        let px = (x + w * 0.5 + l.0 as f64 / m).clamp(x, x + w);
        let py = (y + h * 0.5 - l.1 as f64 / m).clamp(y, y + h);
        (px, py)
    }

    pub fn px_to_world(&self, px: (f64, f64)) -> Vec3 {
        let m = self.mpp() as f64;
        let [x, y, w, h] = self.source;
        let l = surface::point(((px.0 - x - w * 0.5) * m) as f32, (-(px.1 - y - h * 0.5) * m) as f32, self.curve_radius);
        self.pos + self.rot * l
    }

    pub fn contains_px(&self, px: (f64, f64)) -> bool {
        let [x, y, w, h] = self.source;
        px.0 >= x && px.0 <= x + w && px.1 >= y && px.1 <= y + h
    }
}

fn key(p: &WindowPanel) -> String {
    format!("{}|{:?}|{}", p.window, p.instance, p.popup_of.as_deref().unwrap_or(""))
}

fn unbent_x(pose: &Pose, curved: bool, design_distance: f32) -> f32 {
    if curved {
        let radius = design_distance - underworld_layout::spec::MAIN_AREA_OFFSET.z;
        pose.pos[0].atan2(design_distance - pose.pos[2]) * radius
    } else {
        pose.pos[0]
    }
}

/// Widen the curve for rows whose full-sized tiles would otherwise wrap too far.
pub fn window_curve(layout: &WindowLayout, radius: f32, design_distance: f32) -> f32 {
    if radius <= 0.0 {
        return 0.0;
    }
    let minimum = layout.panels.iter().filter_map(|panel| {
        if panel.instance != WindowInstance::Tile || panel.popup_of.is_some() {
            return None;
        }
        let Placement::Anchor(pose) = &panel.placement else { return None };
        let edge = unbent_x(pose, layout.curved, design_distance).abs() + panel.size_m[0] * 0.5;
        Some(edge / underworld_layout::spec::CURVE_MAX_HALF_ANGLE)
    }).fold(0.0, f32::max);
    radius.max(minimum)
}

/// Resolves every panel's frame (anchor, hands); panels whose frame is untracked are dropped.
pub fn resolve_all(layout: &WindowLayout, frames: &Frames, curve_radius: f32, design_distance: f32) -> Vec<WinPanel> {
    layout
        .panels
        .iter()
        .filter(|p| p.opacity > 0.0 && p.size_m[0] > 0.0 && p.size_m[1] > 0.0 && p.source[2] > 0.0 && p.source[3] > 0.0)
        .filter_map(|p| {
            let (mut pos, mut rot) = resolve(&p.placement, frames)?;
            let mut radius = 0.0;
            if curve_radius > 0.0 && p.instance == WindowInstance::Tile {
                if let (Placement::Anchor(pose), Some((anchor, orientation))) = (&p.placement, frames.anchor) {
                    // Undo the module's design-radius bend before applying the runtime radius.
                    let x = unbent_x(pose, layout.curved, design_distance);
                    let offset = if p.popup_of.is_some() { underworld_layout::spec::POPUP_OFFSET } else { 0.0 };
                    let local = Vec3::new(x, pose.pos[1], underworld_layout::spec::MAIN_AREA_OFFSET.z + offset);
                    let (bent, tangent, surface_radius) = surface::bend(local, Quat::IDENTITY, curve_radius, offset);
                    pos = anchor + orientation * bent;
                    rot = orientation * tangent;
                    radius = surface_radius;
                }
            }
            Some(WinPanel {
                key: key(p),
                window: p.window.clone(),
                popup_of: p.popup_of.clone(),
                instance: p.instance,
                pos,
                rot,
                size: (p.size_m[0], p.size_m[1]),
                source: p.source.map(|v| v as f64),
                radius_m: p.corner_radius_m,
                curve_radius: radius,
                interactive: p.interactive,
            })
        })
        .collect()
}

/// Nearest interactive window panel hit: (index, distance, px, world).
pub fn hit(panels: &[WinPanel], origin: Vec3, dir: Vec3) -> Option<(usize, f32, (f64, f64), Vec3)> {
    let mut best: Option<(usize, f32, (f64, f64), Vec3)> = None;
    for (i, p) in panels.iter().enumerate().filter(|(_, p)| p.interactive) {
        if let Some((t, px, w)) = p.hit(origin, dir) {
            if best.is_none_or(|b| t < b.1) {
                best = Some((i, t, px, w));
            }
        }
    }
    best
}

/// The panel showing a monitor px (popups first: they are on top).
pub fn panel_at_px(panels: &[WinPanel], px: (f64, f64)) -> Option<usize> {
    panels.iter().enumerate().rev().find(|(_, p)| p.interactive && p.contains_px(px)).map(|(i, _)| i)
}

// ---------------------------------------------------------------- built-in default

/// underworld-layout's placement in the anchor's frame (what the dashboard module computes too);
/// used until a module sends a placement.
pub fn default_layout(layout: &ExtLayout, distance: f32, overlay_visible: bool) -> WindowLayout {
    let mut settings = LayoutSettings::default();
    if let Some(base) = layout.initial_size() {
        settings.base_logical = glam::Vec2::from_array(base);
    }
    layout_with(layout, distance, &settings, overlay_visible)
}

/// Metres per logical px of the tiles in a module's layout (what its window-scale slider made).
pub fn tile_mpp(layout: &WindowLayout) -> Option<f32> {
    layout.panels.iter().find(|p| p.instance == WindowInstance::Tile && p.popup_of.is_none() && p.source[2] > 0.0).map(|p| p.size_m[0] / p.source[2])
}

/// Settings that reproduce `mpp` (metres per px) for a monitor opened at `base` px.
pub fn settings_for_mpp(base: Option<[f32; 2]>, mpp: Option<f32>) -> LayoutSettings {
    let mut s = LayoutSettings::default();
    if let Some([w, h]) = base {
        s.base_logical = glam::Vec2::new(w, h);
    }
    if let Some(mpp) = mpp.filter(|m| *m > 0.0) {
        s.window_scale = mpp * s.base_logical.x / underworld_layout::spec::BASE_WIDTH_M;
    }
    s
}

/// underworld-layout's placement of `layout` in the anchor's frame.
pub fn layout_with(layout: &ExtLayout, distance: f32, settings: &LayoutSettings, overlay_visible: bool) -> WindowLayout {
    let anchor = Anchor::at_open(Vec3::new(0.0, 0.0, distance), 0.0, distance);
    // Docked copies are placed in each hand's aim frame (`Placement::Hand`); see underworld_layout::grab.
    let p = place(layout, &anchor, settings, &PinState::default(), &underworld_layout::grab::aim_local_wrists(), overlay_visible);
    WindowLayout {
        curved: p.curved,
        panels: p
            .panels
            .iter()
            .map(|panel| WindowPanel {
                window: panel.id.window.clone(),
                popup_of: panel.id.popup_of.clone(),
                instance: match panel.id.instance {
                    Instance::Tile => WindowInstance::Tile,
                    Instance::Docked(Wrist::Left) => WindowInstance::DockedLeft,
                    Instance::Docked(Wrist::Right) => WindowInstance::DockedRight,
                    Instance::Detached => WindowInstance::Detached,
                },
                placement: {
                    let pose = Pose { pos: panel.pose.position.to_array(), rot: panel.pose.rotation.to_array() };
                    match panel.id.instance {
                        Instance::Docked(Wrist::Left) => Placement::Hand(underworld_proto::Hand::Left, pose),
                        Instance::Docked(Wrist::Right) => Placement::Hand(underworld_proto::Hand::Right, pose),
                        _ => Placement::Anchor(pose),
                    }
                },
                size_m: panel.size.to_array(),
                source: [panel.source.x, panel.source.y, panel.source.w, panel.source.h],
                corner_radius_m: panel.corner_radius,
                opacity: panel.opacity,
                interactive: panel.interactive,
            })
            .collect(),
    }
}

/// `--direct` (no extension, no layout): the whole monitor as one flat window in the main area.
pub fn whole_monitor(logical: (f64, f64), corner_radius_px: f32) -> WindowLayout {
    let mpp = underworld_layout::spec::BASE_WIDTH_M / logical.0 as f32;
    let size = [logical.0 as f32 * mpp, logical.1 as f32 * mpp];
    let o = underworld_layout::spec::MAIN_AREA_OFFSET;
    WindowLayout {
        curved: false,
        panels: vec![WindowPanel {
            window: "monitor".into(),
            popup_of: None,
            instance: WindowInstance::Tile,
            placement: Placement::Anchor(Pose { pos: [o.x, o.y, o.z], rot: [0.0, 0.0, 0.0, 1.0] }),
            size_m: size,
            source: [0.0, 0.0, logical.0 as f32, logical.1 as f32],
            corner_radius_m: corner_radius_px * mpp,
            opacity: 1.0,
            interactive: true,
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames() -> Frames {
        Frames { anchor: Some((Vec3::new(0.0, 1.6, -1.2), Quat::IDENTITY)), head: Some((Vec3::new(0.0, 1.6, 0.0), Quat::IDENTITY)), hands: [None, None] }
    }

    fn ext(n: usize) -> ExtLayout {
        let tiles: Vec<serde_json::Value> =
            (0..n).map(|i| serde_json::json!({"id": format!("win:{i}"), "x": 16 + i * 1050, "y": 16, "width": 1034, "height": 1048})).collect();
        serde_json::from_value(serde_json::json!({
            "open": true, "view_open": true, "ready": true,
            "monitor": {"width": if n <= 1 { 1920 } else { 1056 * n.min(3) }, "height": 1080, "scale": 2},
            "row_height": 1080, "tiles": tiles,
            "popups": [{"id": "win:99", "parent": "win:0", "x": 100, "y": 100, "width": 200, "height": 100}]
        }))
        .unwrap()
    }

    #[test]
    fn hits_map_back_to_monitor_px() {
        let panels = resolve_all(&default_layout(&ext(1), 1.2, true), &frames(), 3.0, 1.2);
        assert_eq!(panels.len(), 2, "tile + popup");
        let tile = &panels[0];
        // Aim at the tile's px (500, 600) from the head.
        let target = tile.px_to_world((500.0, 600.0));
        let head = Vec3::new(0.0, 1.6, 0.0);
        let (i, _, px, _) = hit(&panels, head, (target - head).normalize()).unwrap();
        assert_eq!(i, 0);
        assert!((px.0 - 500.0).abs() < 0.05 && (px.1 - 600.0).abs() < 0.05, "{px:?}");
        // The popup is in front of its parent and wins where they overlap.
        let p = panels[1].px_to_world((150.0, 150.0));
        let (i, _, px, _) = hit(&panels, head, (p - head).normalize()).unwrap();
        assert_eq!(i, 1);
        assert!((px.0 - 150.0).abs() < 0.05);
        assert_eq!(panel_at_px(&panels, (150.0, 150.0)), Some(1));
        assert_eq!(panel_at_px(&panels, (1000.0, 900.0)), Some(0));
    }

    #[test]
    fn curved_rows_face_the_head() {
        let panels = resolve_all(&default_layout(&ext(3), 1.2, true), &frames(), 0.0, 1.2);
        let tiles: Vec<&WinPanel> = panels.iter().filter(|p| p.popup_of.is_none()).collect();
        assert_eq!(tiles.len(), 3);
        let head = Vec3::new(0.0, 1.6, 0.0);
        for t in tiles {
            let to_head = Vec3::new(head.x - t.pos.x, 0.0, head.z - t.pos.z).normalize();
            assert!(t.normal().dot(to_head) > 0.999, "tile {} faces the head", t.window);
            let r = Vec3::new(t.pos.x - head.x, 0.0, t.pos.z - head.z).length();
            assert!((r - 1.55).abs() < 1e-3, "on the 1.55 m cylinder: {r}");
        }
    }

    #[test]
    fn docked_copies_ride_on_the_hand() {
        let mut e = ext(1);
        e.pinned = serde_json::from_value(serde_json::json!([
            {"id": "win:0", "mode": "left", "tile": true, "x": 16, "y": 16, "width": 1034, "height": 1048},
        ]))
        .unwrap();
        let l = default_layout(&e, 1.2, true);
        let dock = l.panels.iter().find(|p| p.instance == WindowInstance::DockedLeft && p.popup_of.is_none()).expect("docked copy");
        assert!(matches!(dock.placement, Placement::Hand(underworld_proto::Hand::Left, _)));
        let mut f = frames();
        f.hands[0] = Some((Vec3::new(-0.2, 1.1, -0.3), Quat::IDENTITY));
        let panels = resolve_all(&l, &f, 3.0, 1.2);
        let p = panels.iter().find(|p| p.instance == WindowInstance::DockedLeft && p.popup_of.is_none()).unwrap();
        assert!((p.size.0.max(p.size.1) - 0.16).abs() < 1e-4, "16 cm long side");
        assert!(p.normal().x < -0.99, "faces out of the left wrist");
    }

    #[test]
    fn whole_monitor_is_flat_and_1_6_m() {
        let w = whole_monitor((2560.0, 1440.0), 8.0);
        assert!((w.panels[0].size_m[0] - 1.6).abs() < 1e-5);
    }
}
