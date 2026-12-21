//! VR-side placement: extension rectangles -> 3D panels (tiles, popups, docks, detached).

use crate::ext::{ExtLayout, PinMode};
use crate::geom::{ray_plane, Pose, Ray, Rect};
use crate::spec::*;
use glam::{Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ---------------------------------------------------------------- anchor

/// The dashboard anchor. The head position is the centre of every swing and of the curve cylinder.
/// `yaw`/`pitch` are radians; pitch is 0 until the mover tilts the dashboard (no roll, ever).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Anchor {
    pub head: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    /// Head to anchor, metres (0.60 to 1.90).
    pub distance: f32,
}

impl Anchor {
    /// Placement on open: the head's yaw only, level, default distance. `head_yaw` is the rotation about +y
    /// of the head's forward direction (0 = looking down -z).
    pub fn at_open(head: Vec3, head_yaw: f32, distance: f32) -> Self {
        Self { head, yaw: head_yaw, pitch: 0.0, distance: clamp_distance(distance) }
    }
    /// Extract the yaw of a head orientation (forward projected on the floor plane). Looking steeply up or
    /// down (more than 60 degrees, as when lying down) it comes from the top of the head instead.
    pub fn yaw_of(head_rotation: Quat) -> f32 {
        let f = head_rotation * Vec3::NEG_Z;
        if f.y.abs() > STEEP_GAZE.sin() {
            // The top of the head points backwards when looking up and forwards when looking down.
            let u = head_rotation * Vec3::Y * -f.y.signum();
            return (-u.x).atan2(-u.z);
        }
        (-f.x).atan2(-f.z)
    }
    pub fn rotation(&self) -> Quat {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch)
    }
    /// Unit vector from the head towards the anchor.
    pub fn direction(&self) -> Vec3 {
        self.rotation() * Vec3::NEG_Z
    }
    pub fn pose(&self) -> Pose {
        Pose::new(self.head + self.direction() * self.distance, self.rotation())
    }
    /// The head in anchor-local coordinates (the curve's axis).
    pub fn head_local(&self) -> Vec3 {
        Vec3::new(0.0, 0.0, self.distance)
    }
    /// Radius of the curve and the head-to-main-area distance (FEATURES 2.7): anchor distance + 0.35.
    pub fn curve_radius(&self) -> f32 {
        self.distance - MAIN_AREA_OFFSET.z
    }
}

pub fn clamp_distance(d: f32) -> f32 {
    d.clamp(ANCHOR_DISTANCE_MIN, ANCHOR_DISTANCE_MAX)
}

// ---------------------------------------------------------------- inputs

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutSettings {
    /// Window-scale slider, 0.5 to 1.6.
    pub window_scale: f32,
    /// Logical size of the dashboard monitor as opened (1920x1080 by default); fixes metres per pixel.
    pub base_logical: Vec2,
    /// Safety clamp on how far round the row may wrap (radians from straight ahead).
    pub curve_max_half_angle: f32,
}

impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            window_scale: WINDOW_SCALE_DEFAULT,
            base_logical: Vec2::new(DEFAULT_BASE_LOGICAL.0, DEFAULT_BASE_LOGICAL.1),
            curve_max_half_angle: CURVE_MAX_HALF_ANGLE,
        }
    }
}

impl LayoutSettings {
    /// Metres per logical px at slider 1.0.
    pub fn base_mpp(&self) -> f32 {
        BASE_WIDTH_M / self.base_logical.x
    }
    /// Default single-window tile at 1×, excluding the monitor's outer gaps.
    pub fn main_slot_size(&self, gap: f32) -> Vec2 {
        (self.base_logical.floor() - Vec2::splat(2.0 * gap)).max(Vec2::ZERO) * self.base_mpp()
    }
    /// Metres per logical px for tiles, popups and detached windows.
    pub fn mpp(&self) -> f32 {
        self.base_mpp() * self.window_scale.clamp(WINDOW_SCALE_MIN, WINDOW_SCALE_MAX)
    }
}

/// Per-window state VR keeps (dock scales, remembered detached poses).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PinState {
    pub dock_scale: BTreeMap<String, f32>,
    pub detached: BTreeMap<String, Pose>,
}

impl PinState {
    pub fn dock_scale_of(&self, id: &str) -> f32 {
        self.dock_scale.get(id).copied().unwrap_or(1.0).clamp(DOCK_SCALE_MIN, DOCK_SCALE_MAX)
    }
}

/// A wrist's watch plane: local +x to the viewer's right when looking at the face, +y up the arm, +z towards the viewer.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WristFrame {
    pub pose: Pose,
    /// Watch fade, 0 (turned away) to 1.
    pub opacity: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Wrists {
    pub left: Option<WristFrame>,
    pub right: Option<WristFrame>,
}

impl Wrists {
    pub fn get(&self, w: Wrist) -> Option<WristFrame> {
        match w {
            Wrist::Left => self.left,
            Wrist::Right => self.right,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Wrist {
    Left,
    Right,
}

impl Wrist {
    /// Sign of the "away from the body" direction in the watch frame (the right wrist mirrors the left).
    pub fn outer_sign(self) -> f32 {
        match self {
            Wrist::Left => -1.0,
            Wrist::Right => 1.0,
        }
    }
    pub fn from_pin(m: PinMode) -> Option<Wrist> {
        match m {
            PinMode::Left => Some(Wrist::Left),
            PinMode::Right => Some(Wrist::Right),
            PinMode::Detached => None,
        }
    }
}

// ---------------------------------------------------------------- panels

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Instance {
    Tile,
    Docked(Wrist),
    Detached,
}

/// Identity of one 3D panel. A window can have two (tile and docked copy); popups carry their parent.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PanelId {
    /// The window (or popup) id, e.g. `win:2241`.
    pub window: String,
    pub instance: Instance,
    /// `Some(parent window id)` for popups.
    pub popup_of: Option<String>,
}

impl PanelId {
    pub fn is_popup(&self) -> bool {
        self.popup_of.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Panel {
    pub id: PanelId,
    /// Centre pose in stage space; front is +z.
    pub pose: Pose,
    /// Width, height in metres.
    pub size: Vec2,
    /// The cut-out rectangle on the virtual monitor (logical px).
    pub source: Rect,
    /// Metres per logical px of this panel.
    pub mpp: f32,
    /// Rounded-corner radius in metres (FEATURES 2.10).
    pub corner_radius: f32,
    pub opacity: f32,
    pub interactive: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hit {
    pub t: f32,
    pub point: Vec3,
    /// Metres from the panel centre in the panel plane (+x right, +y up).
    pub local: Vec2,
    /// Position on the virtual monitor, logical px (what `PointerMotion` takes).
    pub px: Vec2,
}

impl Panel {
    /// Panel-local metres to virtual-monitor logical px.
    pub fn local_to_px(&self, local: Vec2) -> Vec2 {
        let c = self.source.center();
        Vec2::new(c.x + local.x / self.mpp, c.y - local.y / self.mpp)
    }
    pub fn px_to_local(&self, px: Vec2) -> Vec2 {
        let c = self.source.center();
        Vec2::new((px.x - c.x) * self.mpp, -(px.y - c.y) * self.mpp)
    }
    /// World position of a logical-px point on this panel (used by tests and cursor markers).
    pub fn px_to_world(&self, px: Vec2) -> Vec3 {
        let l = self.px_to_local(px);
        self.pose.transform_point(Vec3::new(l.x, l.y, 0.0))
    }
    pub fn hit(&self, ray: &Ray) -> Option<Hit> {
        if !self.interactive {
            return None;
        }
        let (t, local) = ray_plane(ray, &self.pose)?;
        let h = self.size * 0.5;
        if local.x.abs() > h.x + 1e-5 || local.y.abs() > h.y + 1e-5 {
            return None;
        }
        let mut px = self.local_to_px(local);
        px.x = px.x.clamp(self.source.x, self.source.right());
        px.y = px.y.clamp(self.source.y, self.source.bottom());
        Some(Hit { t, point: ray.at(t), local, px })
    }
}

/// A quad the laser layer must treat as solid (clips/ends the beam).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Occluder {
    pub id: PanelId,
    pub pose: Pose,
    pub half_size: Vec2,
    pub corner_radius: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    /// Draw order: tiles, docked, detached, then popups.
    pub panels: Vec<Panel>,
    pub curved: bool,
    /// Cylinder radius when curved (head-to-main-area distance).
    pub radius: f32,
}

impl Placement {
    pub fn panel(&self, id: &PanelId) -> Option<&Panel> {
        self.panels.iter().find(|p| &p.id == id)
    }
    pub fn tile(&self, window: &str) -> Option<&Panel> {
        self.panels.iter().find(|p| p.id.window == window && p.id.instance == Instance::Tile && !p.id.is_popup())
    }
    /// Nearest interactive panel hit by the ray (popups sit in front of their parent so they win naturally).
    pub fn hit_test(&self, ray: &Ray) -> Option<(PanelId, Hit)> {
        let mut best: Option<(PanelId, Hit)> = None;
        for p in &self.panels {
            if let Some(h) = p.hit(ray)
                && best.as_ref().is_none_or(|(_, b)| h.t < b.t)
            {
                best = Some((p.id.clone(), h));
            }
        }
        best
    }
    /// Solid quads for the laser layer: every visible panel, interactive or not (a faded dock still blocks).
    pub fn occluders(&self) -> Vec<Occluder> {
        self.panels
            .iter()
            .filter(|p| p.opacity > 0.0)
            .map(|p| Occluder { id: p.id.clone(), pose: p.pose, half_size: p.size * 0.5, corner_radius: p.corner_radius })
            .collect()
    }
}

// ---------------------------------------------------------------- compute

fn corner_radius_m(size_px: Vec2, mpp: f32, gnome_scale: f32) -> f32 {
    let r_logical = (CORNER_RADIUS_FRACTION * size_px.x.min(size_px.y)).min(CORNER_RADIUS_CAP_SRC_PX / gnome_scale.max(1.0));
    r_logical * mpp
}

/// Default pose for a detached window with no remembered place: in front of the head (FEATURES 5.6).
pub fn default_detached_pose(anchor: &Anchor) -> Pose {
    let yaw = Quat::from_rotation_y(anchor.yaw);
    let dist = anchor.curve_radius();
    Pose::new(anchor.head + yaw * Vec3::new(0.0, 0.0, -dist), yaw)
}

/// Pose of a detached window facing the head from direction `dir` (unit, head to window) at `distance`: no roll.
pub fn facing_head_pose(head: Vec3, dir: Vec3, distance: f32) -> Pose {
    let pos = head + dir * distance;
    let to_head = (head - pos).normalize_or_zero();
    let yaw = (to_head.x).atan2(to_head.z);
    let pitch = (-to_head.y).asin();
    // Ry(yaw) * Rx(pitch) maps +z to (sin yaw cos p, -sin p, cos yaw cos p)
    Pose::new(pos, Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch))
}

/// Side slots start beyond the main area even when the main window is absent.
/// Pack by displayed widths, independently of temporary monitor coordinates. Every slot has at
/// least the default window's size at the window scale, with its window in the centre: the same
/// rectangle the drop outline shows.
fn slot_positions(layout: &ExtLayout, settings: &LayoutSettings) -> Vec<f32> {
    let main = layout.tiles.iter().find(|t| !t.locked);
    let mpp = settings.mpp();
    let slot_width = settings.main_slot_size(layout.gap()).x * (mpp / settings.base_mpp());
    let main_width = main.map_or(0.0, |t| t.width * mpp);
    let mut edge = slot_width.max(main_width) * 0.5;
    let gap = crate::grab::SIDE_SLOT_GAP;
    layout.tiles.iter().map(|tile| {
        if !tile.locked {
            return MAIN_AREA_OFFSET.x;
        }
        let width = slot_width.max(tile.width * mpp);
        edge += width + gap;
        edge - width * 0.5
    }).collect()
}

/// Compute every panel in stage space.
///
/// * `overlay_visible == false` drops tiles and their popups (docked and detached windows stay, FEATURES 1.7).
/// * Tiles come from `layout.tiles`; the extension has already tiled them, only the 3D mapping is done here.
pub fn place(
    layout: &ExtLayout,
    anchor: &Anchor,
    settings: &LayoutSettings,
    pins: &PinState,
    wrists: &Wrists,
    overlay_visible: bool,
) -> Placement {
    let mut out = Placement::default();
    if !layout.open || !layout.ready {
        return out;
    }
    let gscale = layout.scale();
    let mpp = settings.mpp();
    let apose = anchor.pose();
    let n = layout.tiles.len();
    let slotted = layout.tiles.iter().any(|t| t.locked);
    out.curved = n >= CURVE_MIN_TILES;
    out.radius = anchor.curve_radius();

    // ---- tiles
    if overlay_visible && layout.view_open && n > 0 {
        let min_x = layout.tiles.iter().map(|t| t.x).fold(f32::INFINITY, f32::min);
        let max_x = layout.tiles.iter().map(|t| t.x + t.width).fold(f32::NEG_INFINITY, f32::max);
        let left = (min_x - max_x) * 0.5 * settings.base_mpp();
        let min_y = layout.tiles.iter().map(|t| t.y).fold(f32::INFINITY, f32::min);
        let row_h = if layout.row_height > 0.0 { layout.row_height } else { settings.base_logical.y };
        let top = MAIN_AREA_OFFSET.y - settings.base_logical.y * settings.base_mpp() * 0.5
            + (row_h - min_y) * settings.base_mpp();
        let r = out.radius;
        let first = layout.tiles.iter().min_by(|a, b| a.x.total_cmp(&b.x)).unwrap();
        let first_half = first.width * 0.5;
        let first_px = first.x + first_half;
        let mut first_centre = left + first_half * mpp;
        let mut spacing = mpp;
        if out.curved && !slotted {
            let arc_limit = r * settings.curve_max_half_angle;
            let base_span = layout
                .tiles
                .iter()
                .map(|t| (left + (t.x + t.width * 0.5 - min_x) * settings.base_mpp()).abs())
                .fold(0.0, f32::max);
            let base_bend = (arc_limit / base_span).min(1.0);
            // Preserve the first corner and compress content by exactly the
            // same amount as spacing when the row reaches the arc limit.
            let fixed_left = left * base_bend;
            let span_px = layout.tiles.iter().map(|t| t.x + t.width * 0.5 - min_x).fold(0.0, f32::max);
            spacing = mpp.min((arc_limit - fixed_left) / span_px);
            first_centre = fixed_left + first_half * spacing;
        }
        let slots = slotted.then(|| slot_positions(layout, settings));
        if let Some(slots) = &slots {
            // The host bends long rows from these linear positions with a wider runtime radius.
            out.curved &= !layout.tiles.iter().zip(slots).any(|(tile, &centre)| {
                centre + tile.width * mpp * 0.5 > r * settings.curve_max_half_angle
            });
        }
        for (index, t) in layout.tiles.iter().enumerate() {
            let rect = t.rect();
            let c = rect.center();
            let (u, mpp) = if n == 1 && !t.locked {
                (MAIN_AREA_OFFSET.x, mpp)
            } else {
                slots.as_ref().map_or((first_centre + (c.x - first_px) * spacing, spacing), |s| (s[index], mpp))
            };
            let y = if !t.locked && (n == 1 || slotted) {
                MAIN_AREA_OFFSET.y
            } else if slotted {
                let default_h = settings.base_logical.y - 2.0 * layout.gap();
                // Centred on the default slot; a taller window grows upward from the slot's bottom.
                // Everything is at the window scale (`mpp`), like the slot itself.
                MAIN_AREA_OFFSET.y + (rect.h - default_h).max(0.0) * 0.5 * mpp
            } else {
                top - (c.y - min_y) * mpp
            };
            let local = if out.curved {
                let theta = u / r;
                Pose::new(
                    Vec3::new(r * theta.sin(), y, anchor.distance - r * theta.cos()),
                    Quat::from_rotation_y(-theta),
                )
            } else {
                Pose::new(Vec3::new(u, y, MAIN_AREA_OFFSET.z), Quat::IDENTITY)
            };
            out.panels.push(Panel {
                id: PanelId { window: t.id.clone(), instance: Instance::Tile, popup_of: None },
                pose: apose.compose(&local),
                size: rect.size() * mpp,
                source: rect,
                mpp,
                corner_radius: corner_radius_m(rect.size(), mpp, gscale),
                opacity: 1.0,
                interactive: true,
            });
        }
    }

    // ---- docked copies, stacked upwards per wrist
    for wrist in [Wrist::Left, Wrist::Right] {
        let Some(frame) = wrists.get(wrist) else { continue };
        let mut cursor = DOCK_STACK_START;
        for p in layout.pinned.iter().filter(|p| Wrist::from_pin(p.mode) == Some(wrist)) {
            let rect = p.rect();
            let s = pins.dock_scale_of(&p.id);
            let dmpp = DOCK_LONG_SIDE * s / rect.w.max(rect.h).max(1.0);
            let size = rect.size() * dmpp;
            let local = Pose::new(Vec3::new(0.0, cursor + size.y * 0.5, 0.0), Quat::IDENTITY);
            cursor += size.y + DOCK_SLIDER_HEIGHT + DOCK_GAP_EXTRA;
            out.panels.push(Panel {
                id: PanelId { window: p.id.clone(), instance: Instance::Docked(wrist), popup_of: None },
                pose: frame.pose.compose(&local),
                size,
                source: rect,
                mpp: dmpp,
                corner_radius: corner_radius_m(rect.size(), dmpp, gscale),
                opacity: frame.opacity,
                interactive: frame.opacity >= DOCK_MIN_INTERACTIVE_OPACITY,
            });
        }
    }

    // ---- detached
    for p in layout.pinned.iter().filter(|p| p.mode == PinMode::Detached) {
        let rect = p.rect();
        let pose = pins.detached.get(&p.id).copied().unwrap_or_else(|| default_detached_pose(anchor));
        out.panels.push(Panel {
            id: PanelId { window: p.id.clone(), instance: Instance::Detached, popup_of: None },
            pose,
            size: rect.size() * mpp,
            source: rect,
            mpp,
            corner_radius: corner_radius_m(rect.size(), mpp, gscale),
            opacity: 1.0,
            interactive: true,
        });
    }

    // ---- popups: attached to every visible instance of their parent
    let mut known: Vec<(String, Rect)> = layout.tiles.iter().map(|t| (t.id.clone(), t.rect())).collect();
    for p in &layout.pinned {
        if !known.iter().any(|(id, _)| *id == p.id) {
            known.push((p.id.clone(), p.rect()));
        }
    }
    let parents: Vec<Panel> = out.panels.clone();
    for pop in &layout.popups {
        let prect = pop.rect();
        let Some(parent_id) = resolve_popup_parent(pop.parent.as_deref(), prect, &known) else { continue };
        for par in parents.iter().filter(|p| p.id.window == parent_id) {
            let wrist = matches!(par.id.instance, Instance::Docked(_));
            let off = if wrist { POPUP_OFFSET_WRIST } else { POPUP_OFFSET };
            let d = prect.center() - par.source.center();
            let local = Pose::new(Vec3::new(d.x * par.mpp, -d.y * par.mpp, off), Quat::IDENTITY);
            out.panels.push(Panel {
                id: PanelId { window: pop.id.clone(), instance: par.id.instance, popup_of: Some(parent_id.clone()) },
                pose: par.pose.compose(&local),
                size: prect.size() * par.mpp,
                source: prect,
                mpp: par.mpp,
                corner_radius: 0.0,
                opacity: par.opacity,
                interactive: par.interactive,
            });
        }
    }
    out
}

/// FEATURES 2.11: the window GNOME names, else the one containing the popup's centre, else the nearest.
pub fn resolve_popup_parent(named: Option<&str>, popup: Rect, known: &[(String, Rect)]) -> Option<String> {
    if let Some(n) = named
        && known.iter().any(|(id, _)| id == n)
    {
        return Some(n.to_owned());
    }
    let c = popup.center();
    if let Some((id, _)) = known.iter().find(|(_, r)| r.contains(c)) {
        return Some(id.clone());
    }
    known
        .iter()
        .min_by(|a, b| a.1.distance_to(c).total_cmp(&b.1.distance_to(c)))
        .map(|(id, _)| id.clone())
}

/// Dock helpers (FEATURES 5.2/5.3), in the docked panel's local frame (metres).
pub fn dock_slider_center(panel_size: Vec2) -> Vec2 {
    Vec2::new(0.0, panel_size.y * 0.5 + 0.006 + DOCK_SLIDER_HEIGHT * 0.5)
}
/// Send-back button centre beside the outer top corner (ASSUMED 4 mm clearance).
pub fn dock_send_back_center(panel_size: Vec2, wrist: Wrist) -> Vec2 {
    let r = DOCK_BACK_DIAMETER * 0.5;
    Vec2::new(wrist.outer_sign() * (panel_size.x * 0.5 + r + 0.004), panel_size.y * 0.5 - r)
}
