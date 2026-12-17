//! Window buttons (FEATURES 4.6 to 4.8): close and minimize above the top edge of a dashboard
//! tile or detached window. They are drawn in the lasers layer next to the border and glow,
//! fade with the window's glow (same `fade_step`, same call site), and take a trigger press
//! before anything behind them does. Geometry and picking come from `ember_layout::interact`;
//! this file adds the surface placement, the per-window fade and the press routing.

use std::collections::HashMap;

use ember_layout::border::{fade_step, srgb_to_linear};
use ember_layout::interact::{button_zone, pick_button, top_buttons, ButtonKind};
use ember_layout::spec::{BUTTON_RADIUS, GLOW_COLOR};
use ember_proto::windows::WindowInstance;
use glam::{Mat4, Vec2, Vec3};

use super::placement::WinPanel;
use crate::gfx::scene::ButtonDraw;
use crate::input::actions::InputEvent;
use crate::xr::surface;

/// Quad half size: the disc plus room for its pointed-at halo (must match the halo in scene.frag).
const QUAD_HALF: f32 = BUTTON_RADIUS + 0.010;

/// A window panel that carries buttons: dashboard tiles and detached windows (not docked copies, not popups).
pub fn eligible(p: &WinPanel) -> bool {
    p.popup_of.is_none() && matches!(p.instance, WindowInstance::Tile | WindowInstance::Detached)
}

/// World position and tangent rotation of a button centre `c` (window-plane metres) on the panel's surface.
pub fn pose(p: &WinPanel, c: Vec2) -> (Vec3, glam::Quat) {
    (p.pos + p.rot * surface::point(c.x, c.y, p.curve_radius), surface::tangent(p.rot, c.x, p.curve_radius))
}

/// The button a laser points at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ButtonHit {
    /// Index into the panel slice the hit was made on.
    pub index: usize,
    pub kind: ButtonKind,
    /// Distance along the ray to the window's surface at the laser (buttons sit in that surface).
    pub t: f32,
    /// Laser position in the window's plane (metres from its centre).
    pub local: Vec2,
}

/// Laser position on `p`'s surface: (distance, plane position).
fn laser_on(p: &WinPanel, origin: Vec3, dir: Vec3) -> Option<(f32, Vec2)> {
    let inv = p.rot.inverse();
    let (t, x, y) = surface::ray_hit(inv * (origin - p.pos), inv * dir, p.curve_radius)?;
    Some((t, Vec2::new(x, y)))
}

/// The nearest button under the laser among the windows `pickable` allows. Nearest centre wins
/// when two are in reach (also across windows).
pub fn pick(panels: &[WinPanel], pickable: impl Fn(&str) -> bool, origin: Vec3, dir: Vec3) -> Option<ButtonHit> {
    panels
        .iter()
        .enumerate()
        .filter(|(_, p)| eligible(p) && pickable(&p.key))
        .filter_map(|(index, p)| {
            let (t, local) = laser_on(p, origin, dir)?;
            let buttons = top_buttons(Vec2::new(p.size.0, p.size.1));
            let kind = pick_button(&buttons, local)?;
            let centre = buttons.iter().find(|b| b.kind == kind)?.center;
            Some((centre.distance(local), ButtonHit { index, kind, t, local }))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|a| a.1)
}

/// For a window that has no resize glow: the panel whose buttons the laser asks for by pointing at
/// its top band or the strip above it (nearest surface first). `showing(key)`: buttons are up.
pub fn zone_panel(panels: &[WinPanel], resizable: impl Fn(&str) -> bool, showing: impl Fn(&str) -> bool, origin: Vec3, dir: Vec3) -> Option<(usize, Vec2)> {
    panels
        .iter()
        .enumerate()
        .filter(|(_, p)| eligible(p) && !resizable(&p.window))
        .filter_map(|(index, p)| {
            let (t, local) = laser_on(p, origin, dir)?;
            button_zone(local, Vec2::new(p.size.0, p.size.1), showing(&p.key)).then_some((t, index, local))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|a| (a.1, a.2))
}

/// A bridge command to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cmd {
    pub method: &'static str,
    pub args_json: String,
}

/// What pressing `kind` on `p` asks the extension for. Close: `CloseWindow` (the app may ask about
/// unsaved work). Minimize: what a dock click on a shown window sends, `ActivateItem`, which hides
/// the tile (back to the desktop); a detached window is unpinned first (`SetPin` with an empty
/// mode puts it back in the row), because `ActivateItem` on a detached window would only re-attach it.
pub fn commands(kind: ButtonKind, p: &WinPanel) -> Vec<Cmd> {
    let id = serde_json::json!([p.window]).to_string();
    match kind {
        ButtonKind::Close => vec![Cmd { method: "CloseWindow", args_json: id }],
        ButtonKind::Minimize if p.instance == WindowInstance::Detached => {
            vec![Cmd { method: "SetPin", args_json: serde_json::json!([p.window, ""]).to_string() }, Cmd { method: "ActivateItem", args_json: id }]
        }
        ButtonKind::Minimize => vec![Cmd { method: "ActivateItem", args_json: id }],
        _ => Vec::new(),
    }
}

/// What the app does with an input event after the buttons saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Routed {
    /// Not ours: continue with the other handlers.
    Pass,
    /// Ours, nothing to send (the release of a button press).
    Swallow,
    /// Ours: send these (and a click haptic on `hand`).
    Run { hand: usize, cmds: Vec<Cmd> },
}

#[derive(Default)]
struct Slot {
    level: f32,
    want: bool,
    /// Per hand: the button the laser is on.
    hover: [Option<ButtonKind>; 2],
    /// Asked for this frame; becomes `hover` at `update`.
    hover_next: [Option<ButtonKind>; 2],
}

#[derive(Default)]
pub struct Buttons {
    slots: HashMap<String, Slot>,
    /// Trigger releases to swallow after a press on a button.
    swallow: [bool; 2],
}

impl Buttons {
    /// The window's glow (or its top band, for a window without one) is up this frame.
    pub fn want(&mut self, key: &str) {
        self.slots.entry(key.to_owned()).or_default().want = true;
    }

    /// `hand`'s laser is on `kind` of this window.
    pub fn hover(&mut self, key: &str, hand: usize, kind: ButtonKind) {
        let s = self.slots.entry(key.to_owned()).or_default();
        s.want = true;
        s.hover_next[hand] = Some(kind);
    }

    /// Fade level 0..1 of this window's buttons.
    pub fn level(&self, key: &str) -> f32 {
        self.slots.get(key).map_or(0.0, |s| s.level)
    }

    /// Whether the buttons can be pointed at: up at all, and not hidden by a drag.
    pub fn pickable(&self, key: &str, hidden: bool) -> bool {
        !hidden && self.level(key) > 0.0
    }

    /// Advance the fades (in 0.1 s, out 0.22 s like the glow); what was not asked for since the last
    /// call fades out. `hidden`: a resize or grip drag is on, nothing is asked for.
    pub fn update(&mut self, dt: f32, hidden: bool) {
        self.slots.retain(|_, s| {
            let on = s.want && !hidden;
            s.want = false;
            s.level = fade_step(s.level, on, dt);
            s.hover = if on { std::mem::take(&mut s.hover_next) } else { [None; 2] };
            s.hover_next = [None; 2];
            s.level > 0.0
        });
    }

    /// Route one input event. `hit` is the button `hand`'s laser is on (if any); `panels` the panels
    /// the hit's index refers to. A trigger press on a button is ours (no click for the window, no
    /// resize); so is its release.
    pub fn route(&mut self, ev: &InputEvent, hit: Option<&ButtonHit>, panels: &[WinPanel]) -> Routed {
        let InputEvent::Select { hand, pressed } = *ev else { return Routed::Pass };
        if !pressed {
            return if std::mem::take(&mut self.swallow[hand]) { Routed::Swallow } else { Routed::Pass };
        }
        let Some(h) = hit else { return Routed::Pass };
        let Some(p) = panels.get(h.index) else { return Routed::Pass };
        self.swallow[hand] = true;
        Routed::Run { hand, cmds: commands(h.kind, p) }
    }

    /// Drop the swallow flags (dashboard hidden, focus lost).
    pub fn cancel(&mut self) {
        self.swallow = [false; 2];
    }

    /// Lasers-layer draws for the panels whose buttons are up (in any state of fade).
    pub fn draw(&self, panels: &[WinPanel], out: &mut Vec<ButtonDraw>) {
        let amber = GLOW_COLOR.map(srgb_to_linear);
        for p in panels.iter().filter(|p| eligible(p)) {
            let Some(s) = self.slots.get(&p.key).filter(|s| s.level > 0.0) else { continue };
            for b in top_buttons(Vec2::new(p.size.0, p.size.1)) {
                let (pos, rot) = pose(p, b.center);
                out.push(ButtonDraw {
                    model: Mat4::from_scale_rotation_translation(Vec3::splat(QUAD_HALF), rot, pos),
                    half: QUAD_HALF,
                    glyph: if b.kind == ButtonKind::Close { 0 } else { 1 },
                    hover: if s.hover.contains(&Some(b.kind)) { 1.0 } else { 0.0 },
                    alpha: s.level,
                    amber,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::border::Borders;
    use glam::Quat;

    fn panel(key: &str, instance: WindowInstance, pos: Vec3, curve: f32) -> WinPanel {
        WinPanel {
            key: key.into(),
            window: "win:7".into(),
            popup_of: None,
            instance,
            pos,
            rot: Quat::IDENTITY,
            size: (0.8, 0.5),
            source: [0.0, 0.0, 800.0, 500.0],
            radius_m: 0.0,
            curve_radius: curve,
            interactive: true,
        }
    }

    fn flat() -> WinPanel {
        panel("a", WindowInstance::Tile, Vec3::new(0.0, 1.5, -1.0), 0.0)
    }

    /// A ray from the origin at the point `world`.
    fn ray_at(world: Vec3) -> (Vec3, Vec3) {
        (Vec3::ZERO, world.normalize())
    }

    #[test]
    fn placement_on_a_flat_tile() {
        let p = flat();
        let [close, min] = top_buttons(Vec2::new(0.8, 0.5));
        let (c, rot) = pose(&p, close.center);
        // 4 mm in from the right edge, 30 mm above the top edge.
        assert!((c - Vec3::new(0.4 - 0.004, 1.5 + 0.25 + 0.03, -1.0)).length() < 1e-6);
        assert_eq!(rot, Quat::IDENTITY);
        let (m, _) = pose(&p, min.center);
        assert!((c.x - m.x - 0.04).abs() < 1e-6 && (c.y - m.y).abs() < 1e-6);
    }

    #[test]
    fn placement_on_a_curved_tile_follows_the_surface() {
        // A tile far to the right on a 2 m cylinder: the buttons sit on the arc, tangent to it.
        let r = 2.0;
        let mut p = panel("a", WindowInstance::Tile, Vec3::new(0.0, 1.5, -1.0), r);
        p.rot = Quat::from_rotation_y(-0.0);
        let [close, _] = top_buttons(Vec2::new(0.8, 0.5));
        let (c, rot) = pose(&p, close.center);
        let x = close.center.x;
        assert!((c.x - r * (x / r).sin()).abs() < 1e-5);
        assert!(c.z > p.pos.z, "bends towards the viewer at the sides: {}", c.z);
        assert!((c.y - (1.5 + 0.28)).abs() < 1e-6);
        // Same surface as the window's own right edge, 4 mm along the arc inwards, so the tangent
        // turns by x / r about y.
        let n = rot * Vec3::Z;
        let want = Quat::from_rotation_y(-x / r) * Vec3::Z;
        assert!((n - want).length() < 1e-5);
        // A laser through the button centre picks it on the curved surface too.
        let (o, d) = ray_at(c);
        let hit = pick(&[p], |_| true, o, d).expect("hit");
        assert_eq!(hit.kind, ButtonKind::Close);
        assert!(hit.local.distance(close.center) < 1e-3, "{:?}", hit.local);
    }

    #[test]
    fn picks_the_nearest_button_and_only_those_pickable() {
        let p = flat();
        let [close, min] = top_buttons(Vec2::new(0.8, 0.5));
        let at = |c: Vec2| {
            let (w, _) = pose(&p, c);
            ray_at(w)
        };
        let (o, d) = at(close.center);
        assert_eq!(pick(std::slice::from_ref(&p), |_| true, o, d).unwrap().kind, ButtonKind::Close);
        let (o, d) = at(min.center);
        assert_eq!(pick(std::slice::from_ref(&p), |_| true, o, d).unwrap().kind, ButtonKind::Minimize);
        // 21 mm either side of the midpoint's centre: both within 24 mm, the nearer one wins.
        let mid = (close.center + min.center) * 0.5;
        let (o, d) = at(mid + Vec2::new(0.004, 0.0));
        assert_eq!(pick(std::slice::from_ref(&p), |_| true, o, d).unwrap().kind, ButtonKind::Close);
        let (o, d) = at(mid - Vec2::new(0.004, 0.0));
        assert_eq!(pick(std::slice::from_ref(&p), |_| true, o, d).unwrap().kind, ButtonKind::Minimize);
        // Outside the 24 mm hit radius, in the window, hidden buttons, a popup, a docked copy.
        let (o, d) = at(close.center + Vec2::new(0.0, 0.03));
        assert!(pick(std::slice::from_ref(&p), |_| true, o, d).is_none());
        let (o, d) = at(close.center);
        assert!(pick(std::slice::from_ref(&p), |_| false, o, d).is_none());
        let mut popup = p.clone();
        popup.popup_of = Some("win:1".into());
        assert!(pick(&[popup], |_| true, o, d).is_none());
        let mut docked = p.clone();
        docked.instance = WindowInstance::DockedLeft;
        assert!(pick(&[docked], |_| true, o, d).is_none());
        let mut detached = p.clone();
        detached.instance = WindowInstance::Detached;
        assert!(pick(&[detached], |_| true, o, d).is_some());
    }

    #[test]
    fn non_resizable_windows_show_buttons_from_their_top_band() {
        let p = flat();
        let at = |c: Vec2| ray_at(pose(&p, c).0);
        let (o, d) = at(Vec2::new(0.0, 0.25 - 0.03)); // inside the top band
        assert_eq!(zone_panel(std::slice::from_ref(&p), |_| false, |_| false, o, d).map(|z| z.0), Some(0));
        assert!(zone_panel(std::slice::from_ref(&p), |_| true, |_| false, o, d).is_none(), "resizable: the glow decides");
        let (o, d) = at(Vec2::new(0.0, 0.0));
        assert!(zone_panel(std::slice::from_ref(&p), |_| false, |_| false, o, d).is_none());
        let (o, d) = at(Vec2::new(0.0, 0.25 + 0.1));
        assert!(zone_panel(std::slice::from_ref(&p), |_| false, |_| false, o, d).is_none());
        assert!(zone_panel(std::slice::from_ref(&p), |_| false, |_| true, o, d).is_some(), "sticky");
    }

    #[test]
    fn buttons_fade_with_the_glow() {
        let mut b = Buttons::default();
        let mut borders = Borders::default();
        let size = Vec2::new(0.8, 0.5);
        let pattern = [true, true, true, false, false, true, true, false, false, false, false, false, false];
        for on in pattern {
            if on {
                b.want("a");
                borders.glow("a", 0, Vec2::new(0.0, 0.3), size);
            }
            b.update(0.04, false);
            borders.update(0.04);
            assert_eq!(b.level("a") > 0.0, borders.glow_showing("a", 0));
        }
        // In 0.1 s, out 0.22 s exactly like fade_step.
        let mut b = Buttons::default();
        b.want("a");
        b.update(0.05, false);
        assert!((b.level("a") - 0.5).abs() < 1e-5);
        b.want("a");
        b.update(0.05, false);
        assert!((b.level("a") - 1.0).abs() < 1e-5);
        b.update(0.11, false);
        assert!((b.level("a") - 0.5).abs() < 1e-4);
        b.update(0.12, false);
        assert_eq!(b.level("a"), 0.0);
        assert!(b.slots.is_empty());
    }

    #[test]
    fn hidden_while_dragging() {
        let mut b = Buttons::default();
        b.want("a");
        b.update(0.2, false);
        assert!(b.pickable("a", false));
        assert!(!b.pickable("a", true));
        b.want("a");
        b.update(0.05, true); // a drag is on: asked for, but fading out
        assert!(b.level("a") < 1.0);
        let mut out = Vec::new();
        b.draw(&[flat()], &mut out);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|d| d.alpha < 1.0 && d.hover == 0.0));
    }

    #[test]
    fn hover_turns_one_button_amber() {
        let mut b = Buttons::default();
        b.hover("a", 1, ButtonKind::Minimize);
        b.update(0.2, false);
        let mut out = Vec::new();
        b.draw(&[flat()], &mut out);
        assert_eq!(out.iter().map(|d| (d.glyph, d.hover)).collect::<Vec<_>>(), [(0, 0.0), (1, 1.0)]);
    }

    fn hit(kind: ButtonKind) -> ButtonHit {
        ButtonHit { index: 0, kind, t: 1.0, local: Vec2::ZERO }
    }

    #[test]
    fn a_press_on_close_sends_close_and_no_click() {
        let panels = [flat()];
        let mut b = Buttons::default();
        let press = InputEvent::Select { hand: 1, pressed: true };
        let r = b.route(&press, Some(&hit(ButtonKind::Close)), &panels);
        assert_eq!(r, Routed::Run { hand: 1, cmds: vec![Cmd { method: "CloseWindow", args_json: r#"["win:7"]"#.into() }] });
        // The release goes nowhere either; a later release elsewhere is not ours.
        let release = InputEvent::Select { hand: 1, pressed: false };
        assert_eq!(b.route(&release, None, &panels), Routed::Swallow);
        assert_eq!(b.route(&release, None, &panels), Routed::Pass);
        // Press off any button, other hand's release, other events: untouched.
        assert_eq!(b.route(&press, None, &panels), Routed::Pass);
        assert_eq!(b.route(&InputEvent::Grip { hand: 1, pressed: true }, Some(&hit(ButtonKind::Close)), &panels), Routed::Pass);
        b.route(&press, Some(&hit(ButtonKind::Close)), &panels);
        assert_eq!(b.route(&InputEvent::Select { hand: 0, pressed: false }, None, &panels), Routed::Pass);
    }

    #[test]
    fn minimize_is_a_dock_click_and_unpins_a_detached_window_first() {
        let tile = flat();
        assert_eq!(commands(ButtonKind::Minimize, &tile), vec![Cmd { method: "ActivateItem", args_json: r#"["win:7"]"#.into() }]);
        let mut d = flat();
        d.instance = WindowInstance::Detached;
        assert_eq!(
            commands(ButtonKind::Minimize, &d),
            vec![Cmd { method: "SetPin", args_json: r#"["win:7",""]"#.into() }, Cmd { method: "ActivateItem", args_json: r#"["win:7"]"#.into() }]
        );
        assert_eq!(commands(ButtonKind::Close, &d).len(), 1);
        // The prediction understands what is sent, in order.
        for c in commands(ButtonKind::Minimize, &d).iter().chain(&commands(ButtonKind::Close, &tile)) {
            assert!(crate::panels::stage::parse_change(c.method, &c.args_json).is_some(), "{}", c.method);
        }
    }
}
