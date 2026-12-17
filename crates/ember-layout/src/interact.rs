//! Window buttons, resize grip, scale sliders, window modes, distance stick and the mover swing
//! (FEATURES 2.3, 2.12, 2.13, 3.14, 4.x, 5.2). All pure functions of their arguments.
//!
//! Window-plane coordinates: metres from the window centre, +x right, +y up.

use crate::ext::ExtLimits;
use crate::place::{clamp_distance, Anchor};
use crate::spec::*;
use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

// ------------------------------------------------------------------ resize grip

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

impl Edges {
    pub fn is_corner(&self) -> bool {
        (self.left || self.right) && (self.top || self.bottom)
    }
    pub fn horizontal(&self) -> bool {
        self.left || self.right
    }
    pub fn vertical(&self) -> bool {
        self.top || self.bottom
    }
}

/// Which edge or corner a laser at `local` (in the window plane, relative to the window centre) points at.
///
/// `showing` = the glow is already up for this window (sticky hover): the reach grows from 80 mm to 120 mm.
/// Inside the window there is no grip. Within 60 mm of a corner point both axes are grabbed (FEATURES 4.3).
pub fn resize_hit(local: Vec2, size: Vec2, showing: bool) -> Option<Edges> {
    let half = size * 0.5;
    let ox = local.x.abs() - half.x;
    let oy = local.y.abs() - half.y;
    if ox <= 0.0 && oy <= 0.0 {
        return None;
    }
    let reach = if showing { GLOW_KEEP_REACH } else { GLOW_PICKUP_REACH };
    let (px, py) = (ox.max(0.0), oy.max(0.0));
    if (px * px + py * py).sqrt() > reach {
        return None;
    }
    let corner = Vec2::new(half.x.copysign(local.x), half.y.copysign(local.y));
    let near_corner = local.distance(corner) <= RESIZE_CORNER_ZONE;
    let (use_x, use_y) = if near_corner {
        (true, true)
    } else if ox > 0.0 && oy > 0.0 {
        if ox >= oy { (true, false) } else { (false, true) }
    } else {
        (ox > 0.0, oy > 0.0)
    };
    Some(Edges {
        left: use_x && local.x < 0.0,
        right: use_x && local.x > 0.0,
        top: use_y && local.y > 0.0,
        bottom: use_y && local.y < 0.0,
    })
}

/// A press released within 0.3 s and 12 mm taps (the lock stays until the next press).
pub fn is_tap(held_secs: f32, moved_m: f32) -> bool {
    held_secs <= RESIZE_TAP_MAX_SECS && moved_m <= RESIZE_TAP_MAX_MOVE
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResizePreview {
    /// New logical size to send with `ResizeWindow` on release (rounded, clamped).
    pub size_px: Vec2,
    /// Outline centre in the window's *original* plane, metres from the original window centre.
    pub center: Vec2,
    /// Outline size in metres.
    pub size_m: Vec2,
}

/// Preview and result of dragging `edges` to `laser` (window-plane metres, original plane).
/// Returns `None` if the window cannot be resized (`limits == None`) or `edges` is empty.
/// The opposite edge stays fixed.
pub fn resize_preview(
    start_size_px: Vec2,
    mpp: f32,
    edges: Edges,
    laser: Vec2,
    limits: Option<ExtLimits>,
) -> Option<ResizePreview> {
    let lim = limits?;
    if !edges.horizontal() && !edges.vertical() {
        return None;
    }
    let half = start_size_px * mpp * 0.5;
    let min = Vec2::new(lim.min[0].max(RESIZE_MIN_LOGICAL.0), lim.min[1].max(RESIZE_MIN_LOGICAL.1));
    let max = Vec2::new(lim.max[0], lim.max[1]).max(min);
    let mut size_px = start_size_px;
    let mut center = Vec2::ZERO;
    if edges.horizontal() {
        let (fixed, sign) = if edges.right { (-half.x, 1.0) } else { (half.x, -1.0) };
        let w_m = (laser.x - fixed) * sign;
        size_px.x = (w_m / mpp).clamp(min.x, max.x).round();
        center.x = fixed + sign * size_px.x * mpp * 0.5;
    }
    if edges.vertical() {
        let (fixed, sign) = if edges.top { (-half.y, 1.0) } else { (half.y, -1.0) };
        let h_m = (laser.y - fixed) * sign;
        size_px.y = (h_m / mpp).clamp(min.y, max.y).round();
        center.y = fixed + sign * size_px.y * mpp * 0.5;
    }
    Some(ResizePreview { size_px, center, size_m: size_px * mpp })
}

/// Square-cornered outline 18 mm outside the window (FEATURES 4.1). Returns (half size, radius).
pub fn glow_outline(size: Vec2) -> (Vec2, f32) {
    (size * 0.5 + Vec2::splat(GLOW_OUTLINE_OFFSET), GLOW_CORNER_RADIUS)
}

// ------------------------------------------------------------------ window buttons

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ButtonKind {
    Close,
    Minimize,
    DockLeft,
    DockRight,
    Unlock,
    Mover,
    SendBack,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Button {
    pub kind: ButtonKind,
    pub center: Vec2,
}

/// Button centres for a window of `size` metres (FEATURES 4.6-4.11). `detached` swaps the dock/unlock set
/// for mover + send-back.
pub fn window_buttons(size: Vec2, detached: bool) -> Vec<Button> {
    let h = size * 0.5;
    let close = Vec2::new(h.x - CLOSE_INSET_X, h.y + CLOSE_UP);
    let mut v = vec![
        Button { kind: ButtonKind::Close, center: close },
        Button { kind: ButtonKind::Minimize, center: close - Vec2::new(BUTTON_SPACING, 0.0) },
    ];
    let bottom = Vec2::new(0.0, -h.y - BOTTOM_BUTTON_DOWN);
    if detached {
        v.push(Button { kind: ButtonKind::Mover, center: bottom });
        v.push(Button { kind: ButtonKind::SendBack, center: bottom + Vec2::new(BUTTON_SPACING, 0.0) });
    } else {
        v.push(Button { kind: ButtonKind::DockLeft, center: Vec2::new(-h.x - DOCK_BUTTON_OUT, -h.y - DOCK_BUTTON_OUT) });
        v.push(Button { kind: ButtonKind::DockRight, center: Vec2::new(h.x + DOCK_BUTTON_OUT, -h.y - DOCK_BUTTON_OUT) });
        v.push(Button { kind: ButtonKind::Unlock, center: bottom });
    }
    v
}

/// Nearest button whose 24 mm hit radius contains `local`; the nearest wins when two are in reach.
pub fn pick_button(buttons: &[Button], local: Vec2) -> Option<ButtonKind> {
    buttons
        .iter()
        .map(|b| (b.kind, b.center.distance(local)))
        .filter(|(_, d)| *d <= BUTTON_HIT_RADIUS)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(k, _)| k)
}

/// The two buttons above a window's top edge: close, and minimize 40 mm to its left (FEATURES 4.7, 4.8).
pub fn top_buttons(size: Vec2) -> [Button; 2] {
    let close = Vec2::new(size.x * 0.5 - CLOSE_INSET_X, size.y * 0.5 + CLOSE_UP);
    [Button { kind: ButtonKind::Close, center: close }, Button { kind: ButtonKind::Minimize, center: close - Vec2::new(BUTTON_SPACING, 0.0) }]
}

/// Where the laser must be for a window that has no resize glow (layout `limits` null) to show its
/// buttons: its top band (60 mm inside the top edge) and the strip above it up to the glow's pick-up
/// reach (80 mm; 120 mm once `showing`), as wide as the window plus 40 mm each side.
pub fn button_zone(local: Vec2, size: Vec2, showing: bool) -> bool {
    let half = size * 0.5;
    let reach = if showing { GLOW_KEEP_REACH } else { GLOW_PICKUP_REACH };
    local.x.abs() <= half.x + BUTTON_SPACING && local.y >= half.y - BUTTON_ZONE_BAND && local.y <= half.y + reach
}

/// Height of the top band inside a window that shows the buttons of a non-resizable window.
pub const BUTTON_ZONE_BAND: f32 = 0.060;

// ------------------------------------------------------------------ sliders

/// Snap a window-scale value to the 0.05 step inside 0.5 to 1.6.
pub fn quantize_window_scale(v: f32) -> f32 {
    let q = (v / WINDOW_SCALE_STEP).round() * WINDOW_SCALE_STEP;
    // strip float noise: values are multiples of 0.05
    ((q * 100.0).round() / 100.0).clamp(WINDOW_SCALE_MIN, WINDOW_SCALE_MAX)
}

/// Slider value for a pointer at `u` metres from the track centre of a track `width` wide.
pub fn slider_value(u: f32, width: f32, min: f32, max: f32) -> f32 {
    let f = (u / width + 0.5).clamp(0.0, 1.0);
    min + f * (max - min)
}

/// Dock scale slider (11.4 cm, 0.5 to 1.6), snapped like the window slider.
pub fn dock_slider_value(u: f32) -> f32 {
    quantize_window_scale(slider_value(u, DOCK_SLIDER_WIDTH, DOCK_SCALE_MIN, DOCK_SCALE_MAX))
}

/// A haptic pulse fires when a drag passes 1.0 in either direction.
pub fn crossed_unity(prev: f32, new: f32) -> bool {
    (prev < 1.0 && new >= 1.0) || (prev > 1.0 && new <= 1.0)
}

// ------------------------------------------------------------------ window modes

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowMode {
    Single = 1,
    Split = 2,
    Multiple = 3,
}

impl WindowMode {
    pub fn from_u32(v: u32) -> Option<Self> {
        match v {
            1 => Some(Self::Single),
            2 => Some(Self::Split),
            3 => Some(Self::Multiple),
            _ => None,
        }
    }
    pub fn as_u32(self) -> u32 {
        self as u32
    }
    /// Tile cap enforced by the *extension* (informational only for UI hints).
    pub fn max_tiles(self) -> Option<usize> {
        match self {
            Self::Single => Some(1),
            Self::Split => Some(2),
            Self::Multiple => None,
        }
    }
}

/// The capsule: the highlight only changes when the extension confirms the mode (FEATURES 2.12).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeSwitcher {
    pub confirmed: WindowMode,
    pub requested: Option<WindowMode>,
}

impl Default for ModeSwitcher {
    fn default() -> Self {
        Self { confirmed: WindowMode::Multiple, requested: None }
    }
}

impl ModeSwitcher {
    /// Click on a capsule button: returns the value to send with `SetWindowMode`, if any.
    pub fn click(&mut self, m: WindowMode) -> Option<u32> {
        if m == self.confirmed && self.requested.is_none() {
            return None;
        }
        self.requested = Some(m);
        Some(m.as_u32())
    }
    /// Feed `window_mode` from every layout report.
    pub fn on_layout(&mut self, window_mode: u32) {
        if let Some(m) = WindowMode::from_u32(window_mode) {
            self.confirmed = m;
            if self.requested == Some(m) {
                self.requested = None;
            }
        }
    }
    /// Reset when a dashboard is created (FEATURES 2.12: default Multiple, not saved).
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn highlighted(&self) -> WindowMode {
        self.confirmed
    }
}

// ------------------------------------------------------------------ distance stick

/// Dead-zone-rescaled stick value in -1..1 (0 inside the 0.2 dead zone).
pub fn stick_deflection(v: f32) -> f32 {
    let a = v.abs();
    if a <= DISTANCE_DEAD_ZONE {
        0.0
    } else {
        v.signum() * ((a - DISTANCE_DEAD_ZONE) / (1.0 - DISTANCE_DEAD_ZONE)).min(1.0)
    }
}

/// If both lasers are on the bar the stronger deflection wins (FEATURES 2.3).
pub fn stronger_stick(a: f32, b: f32) -> f32 {
    if a.abs() >= b.abs() { a } else { b }
}

/// Push forward (stick y > 0) to move the dashboard away. Frame step capped at 50 ms. Range 0.60 to 1.90 m.
pub fn dashboard_distance_step(distance: f32, stick_y: f32, dt: f32) -> f32 {
    let dt = dt.clamp(0.0, DISTANCE_MAX_DT);
    clamp_distance(distance + stick_deflection(stick_y) * DISTANCE_SPEED * dt)
}

/// Detached window: 0.35 to 4.0 m from the head, up to 0.9 m/s (FEATURES 4.12).
pub fn detached_distance_step(distance: f32, stick_y: f32, dt: f32) -> f32 {
    let dt = dt.clamp(0.0, DISTANCE_MAX_DT);
    (distance + stick_deflection(stick_y) * DETACHED_SPEED * dt).clamp(DETACHED_DISTANCE_MIN, DETACHED_DISTANCE_MAX)
}

// ------------------------------------------------------------------ mover swing

/// Unit direction for yaw/pitch as used by `Anchor` (yaw 0, pitch 0 = -z).
pub fn dir_from_angles(yaw: f32, pitch: f32) -> Vec3 {
    Vec3::new(-yaw.sin() * pitch.cos(), pitch.sin(), -yaw.cos() * pitch.cos())
}

pub fn angles_of(dir: Vec3) -> (f32, f32) {
    (( -dir.x).atan2(-dir.z), dir.y.clamp(-1.0, 1.0).asin())
}

fn wrap(a: f32) -> f32 {
    let tau = core::f32::consts::TAU;
    let mut x = (a + core::f32::consts::PI) % tau;
    if x < 0.0 {
        x += tau;
    }
    x - core::f32::consts::PI
}

/// Where a ray crosses the sphere of `radius` round `centre` (the far crossing when the origin is inside).
pub fn ray_sphere(origin: Vec3, dir: Vec3, centre: Vec3, radius: f32) -> Option<Vec3> {
    let oc = origin - centre;
    let b = oc.dot(dir);
    let c = oc.length_squared() - radius * radius;
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let s = disc.sqrt();
    let (t1, t2) = (-b - s, -b + s);
    let t = if t1 >= 0.0 { t1 } else if t2 >= 0.0 { t2 } else { return None };
    Some(origin + dir * t)
}

/// Hold-the-trigger-on-the-mover drag. The dashboard keeps its distance and keeps facing the head; the grab
/// offset is kept so it doesn't jump when you press.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SphereDrag {
    pub head: Vec3,
    pub radius: f32,
    pub max_pitch: f32,
    offset_yaw: f32,
    offset_pitch: f32,
}

impl SphereDrag {
    /// `current` = current (yaw, pitch) of the dashboard (or detached window).
    pub fn begin(head: Vec3, radius: f32, max_pitch: f32, current: (f32, f32), ray_origin: Vec3, ray_dir: Vec3) -> Option<Self> {
        let hit = ray_sphere(ray_origin, ray_dir, head, radius)?;
        let (y, p) = angles_of((hit - head).normalize_or_zero());
        Some(Self { head, radius, max_pitch, offset_yaw: wrap(current.0 - y), offset_pitch: current.1 - p })
    }
    /// New (yaw, pitch); `None` while the ray misses the sphere (hold the last value).
    pub fn update(&self, ray_origin: Vec3, ray_dir: Vec3) -> Option<(f32, f32)> {
        let hit = ray_sphere(ray_origin, ray_dir, self.head, self.radius)?;
        let (y, p) = angles_of((hit - self.head).normalize_or_zero());
        Some((wrap(y + self.offset_yaw), (p + self.offset_pitch).clamp(-self.max_pitch, self.max_pitch)))
    }
}

impl Anchor {
    /// Start a mover drag (sphere radius = the anchor distance, elevation limited to +-65 degrees).
    pub fn begin_swing(&self, ray_origin: Vec3, ray_dir: Vec3) -> Option<SphereDrag> {
        SphereDrag::begin(self.head, self.distance, MOVER_MAX_ELEVATION, (self.yaw, self.pitch), ray_origin, ray_dir)
    }
    pub fn swing(&mut self, drag: &SphereDrag, ray_origin: Vec3, ray_dir: Vec3) {
        if let Some((y, p)) = drag.update(ray_origin, ray_dir) {
            self.yaw = y;
            self.pitch = p;
        }
    }
    /// Reopening puts the dashboard straight ahead again (FEATURES 3.14).
    pub fn recentre(&mut self, head_yaw: f32) {
        self.yaw = head_yaw;
        self.pitch = 0.0;
    }
}
