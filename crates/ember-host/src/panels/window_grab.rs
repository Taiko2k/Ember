//! Hard-grip window gestures (TODO "Detach, move and dock windows with a hard grip"); the
//! geometry and thresholds are in `ember_layout::grab`.
//!
//! * Grip a dashboard tile: nothing happens until the gripped point is pulled
//!   [`grab::DETACH_PULL`] out of the row towards the user, or slid [`grab::SLIDE_OUT`]
//!   sideways; then the window detaches (`SetPin(id, "detached")`) and follows the laser.
//! * Grip a detached window: it follows the laser. While it is carried an empty side slot
//!   waits right of the row (FEATURES 2.12a). Released over the side slot it is locked there
//!   (`LockWindow(id, -1)`); over an occupied side slot it replaces the window there
//!   (`LockWindow(id, n)`, n from 1); over the rest of the row it becomes the main window
//!   (`LockWindow(id, 0)`; a window that was locked swaps with the main one); released near
//!   the other hand's wrist it docks there (`SetPin(id, "left" | "right")`); anywhere else it
//!   stays where it is.
//! * Grip a wrist-docked copy: it undocks into a detached window under the laser.
//!
//! The module places detached windows relative to the anchor at a default spot; the host keeps
//! where the user put each one (stage space) and overrides that pose, popups included.

use std::collections::HashMap;

use ember_layout::geom::{Pose, Ray};
use ember_layout::grab::{self, DropRect, RowDrop};
pub use ember_layout::predict::DropTarget;
use ember_layout::Wrist;
use ember_proto::windows::WindowInstance;
use glam::{Quat, Vec2, Vec3};

use super::placement::WinPanel;
use crate::xr::surface;

/// Something for the frame loop to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// `SetPin(window, mode)` on the extension ("" = back into the row).
    SetPin { window: String, mode: &'static str },
    /// `LockWindow(window, slot)`: -1 = lock into a new side slot, 0 = make it the main window,
    /// n = replace the window in the n-th side slot.
    Lock { window: String, slot: i32 },
    /// A light pulse on this hand: the drop target under the gripped window changed.
    Hover(usize),
    /// A firmer pulse: the window detached / was dropped somewhere.
    Click(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    /// A tile gripped but not yet pulled out: (gripped point at grip time, tile front normal).
    Pulling { start: Vec3, normal: Vec3 },
    /// Following the laser.
    Moving,
}

/// The slot the laser was on when the carrying began. Its window, or the one that moved up into
/// it, must not be replaced just because the grip is let go again there.
#[derive(Clone, Copy, Debug)]
enum Home {
    Unknown,
    /// `own`: the window was pulled out of this slot.
    Slot { rect: DropRect, own: bool },
    Left,
}

#[derive(Clone, Debug)]
struct Grab {
    window: String,
    /// Distance of the gripped point along the laser.
    reach: f32,
    /// Gripped point as a fraction of the window (centre-relative, y up).
    frac: Vec2,
    phase: Phase,
    drop: RowDrop,
    wrist: Option<Wrist>,
    /// Pitch about the window's horizontal axis (radians, + = top towards the viewer).
    tilt: f32,
    /// What a release over the row would do: the main slot or the side slot.
    target: DropTarget,
    home: Home,
    /// The empty side slot's rect, frozen while a side slot is the target (the preview moves the row).
    side: Option<DropRect>,
    /// The occupied side slots, frozen likewise.
    taken: Vec<DropRect>,
    /// The main slot's rect (the default shape), for its hint outline.
    main: Option<DropRect>,
}

/// What the gestures need of the frame.
pub struct FrameIn<'a> {
    pub head: Option<Vec3>,
    /// Laser per hand: origin, unit direction.
    pub rays: [Option<(Vec3, Vec3)>; 2],
    /// Aim pose per hand (for the wrist positions).
    pub aims: [Option<(Vec3, Quat)>; 2],
    /// Dashboard anchor (for the empty primary drop zone).
    pub anchor: Option<(Vec3, Quat)>,
    /// Minimum size of the primary drop zone.
    pub main_slot_size: Vec2,
    pub curve_radius: f32,
    pub main: Option<&'a str>,
    pub panels: &'a mut [WinPanel],
}

#[derive(Default)]
pub struct WindowGrab {
    grabs: [Option<Grab>; 2],
    /// Where the user left each detached window (stage space).
    poses: HashMap<String, Pose>,
    /// The tilt each detached window was left with (in memory, like `poses`).
    tilts: HashMap<String, f32>,
}

fn wrist_of(hand: usize) -> Wrist {
    if hand == 0 { Wrist::Left } else { Wrist::Right }
}

fn pin_mode(w: Wrist) -> &'static str {
    match w {
        Wrist::Left => "left",
        Wrist::Right => "right",
    }
}

fn rect_of(p: &WinPanel) -> DropRect {
    DropRect { pose: Pose::new(p.pos, p.rot), half: Vec2::new(p.size.0, p.size.1) * 0.5 }
}

/// Continue on the same cylinder as the dashboard, including for an empty row.
fn next_slot(last: DropRect, radius: f32) -> DropRect {
    let arc = last.half.x * 2.0 + grab::SIDE_SLOT_GAP;
    let centre = last.pose.transform_point(surface::point(arc, 0.0, radius));
    let tangent = surface::tangent(last.pose.rotation, arc, radius);
    DropRect { pose: Pose::new(centre, tangent), half: last.half }
}

fn slot_hit(ray: &Ray, slot: DropRect, radius: f32, margin: f32) -> Option<f32> {
    let local = slot.pose.inverse_transform_point(ray.origin);
    let (t, x, y) = surface::ray_hit(local, slot.pose.rotation.inverse() * ray.dir, radius)?;
    let half = slot.half + Vec2::splat(margin);
    (x.abs() <= half.x && y.abs() <= half.y).then_some(t)
}

impl WindowGrab {
    pub fn holding(&self, hand: usize) -> bool {
        self.grabs[hand].is_some()
    }

    /// The window a hand carries over the row (not over a wrist) and where a release would put it,
    /// so the layout preview (FEATURES 2.25) shows it.
    pub fn drop_preview(&self) -> Option<(&str, DropTarget)> {
        self.grabs
            .iter()
            .flatten()
            .find(|g| g.phase == Phase::Moving && g.drop.over && g.wrist.is_none())
            .map(|g| (g.window.as_str(), g.target))
    }

    /// The empty side slot to outline while a window is carried (FEATURES 2.12a), if any.
    pub fn side_slot(&self) -> Option<DropRect> {
        self.grabs.iter().flatten().find(|g| g.phase == Phase::Moving).and_then(|g| g.side)
    }

    /// The occupied side slot a release would take over.
    pub fn replaced_slot(&self) -> Option<DropRect> {
        let g = self.grabs.iter().flatten().find(|g| g.phase == Phase::Moving && g.drop.over && g.wrist.is_none())?;
        let DropTarget::Replace(n) = g.target else { return None };
        g.taken.get(n as usize - 1).copied()
    }

    /// The main slot's hint rect while a window is carried.
    pub fn main_slot(&self) -> Option<DropRect> {
        self.grabs.iter().flatten().find(|g| g.phase == Phase::Moving).and_then(|g| g.main)
    }

    /// True while `hand` carries a window (past the pull threshold).
    #[cfg(test)]
    pub fn moving(&self, hand: usize) -> bool {
        self.grabs[hand].as_ref().is_some_and(|g| g.phase == Phase::Moving)
    }

    /// Grip closed on `panel` at monitor px `px`, world point `world`, laser from `origin`.
    /// Popups and panels the other hand already holds are not grabbed (returns false).
    pub fn begin(&mut self, hand: usize, panel: &WinPanel, px: (f64, f64), world: Vec3, origin: Vec3) -> (bool, Vec<Action>) {
        let mut out = Vec::new();
        if hand > 1 || panel.popup_of.is_some() || self.grabs.iter().flatten().any(|g| g.window == panel.window) {
            return (false, out);
        }
        let phase = match panel.instance {
            WindowInstance::Tile => Phase::Pulling { start: world, normal: panel.normal() },
            WindowInstance::Detached => Phase::Moving,
            WindowInstance::DockedLeft | WindowInstance::DockedRight => {
                out.push(Action::SetPin { window: panel.window.clone(), mode: "detached" });
                out.push(Action::Click(hand));
                Phase::Moving
            }
        };
        log::info!("[window-grab] {} grips {} ({:?})", if hand == 0 { "left" } else { "right" }, panel.window, panel.instance);
        self.grabs[hand] = Some(Grab {
            window: panel.window.clone(),
            reach: world.distance(origin).max(0.05),
            frac: grab::grip_fraction(px, panel.source),
            phase,
            drop: RowDrop::default(),
            wrist: None,
            tilt: self.tilts.get(&panel.window).copied().unwrap_or(0.0),
            target: DropTarget::Main,
            home: match phase {
                Phase::Pulling { .. } => Home::Slot { rect: rect_of(panel), own: true },
                Phase::Moving => Home::Unknown,
            },
            side: None,
            taken: Vec::new(),
            main: None,
        });
        (true, out)
    }

    /// Thumbstick of `hand` this frame: x tilts the window it carries, y pushes it away
    /// (forward) or pulls it in (back) along the laser; only the dominant axis acts. While it
    /// carries one the stick belongs to the grab (the caller must not scroll with it).
    pub fn stick(&mut self, hand: usize, stick: (f32, f32), dt: f32) {
        if let Some(g) = self.grabs.get_mut(hand).and_then(Option::as_mut).filter(|g| g.phase == Phase::Moving) {
            let (x, y) = grab::carry_axes(stick.0, stick.1);
            g.tilt = grab::tilt_step(g.tilt, x, dt);
            g.reach = grab::reach_step(g.reach, y, dt);
        }
    }

    /// Per frame, right after the panels are resolved: moves the gripped windows, applies the
    /// remembered detached poses, and reports detaches and target changes.
    pub fn update(&mut self, f: FrameIn<'_>) -> Vec<Action> {
        let mut out = Vec::new();
        let wrist_points: [Option<Vec3>; 2] =
            [0, 1].map(|h| f.aims[h].map(|(p, r)| Pose::new(p, r).transform_point(grab::wrist_in_aim(wrist_of(h)).position)));
        for hand in 0..2 {
            let Some(g) = self.grabs[hand].as_mut() else { continue };
            let Some((origin, dir)) = f.rays[hand] else { continue };
            let point = grab::laser_point(origin, dir, g.reach);
            if let Phase::Pulling { start, normal } = g.phase {
                if !grab::pulled_out(start, point, normal) && !grab::slid_out(start, point, normal) {
                    continue;
                }
                log::info!("[window-grab] {} pulled or slid out of the row: detach", g.window);
                g.phase = Phase::Moving;
                out.push(Action::SetPin { window: g.window.clone(), mode: "detached" });
                out.push(Action::Click(hand));
            }
            let Some(head) = f.head else { continue };
            // The window's current size: its detached panel once the layout has caught up, else
            // the tile or docked copy that was gripped.
            let size = f
                .panels
                .iter()
                .filter(|p| p.window == g.window && p.popup_of.is_none())
                .max_by_key(|p| p.instance == WindowInstance::Detached)
                .map(|p| Vec2::new(p.size.0, p.size.1));
            let Some(size) = size else { continue };
            self.poses.insert(g.window.clone(), grab::drag_pose_tilted(head, point, g.frac * size, g.tilt));
            self.tilts.insert(g.window.clone(), g.tilt);

            // Targets: the other hand's wrist first, then the row.
            let other = [(wrist_of(1 - hand), wrist_points[1 - hand])];
            let wrists: Vec<(Wrist, Vec3)> = other.iter().filter_map(|(w, p)| p.map(|p| (*w, p))).collect();
            let wrist = grab::wrist_target(origin, dir, point, &wrists);
            let tile = |p: &&WinPanel| p.instance == WindowInstance::Tile && p.popup_of.is_none() && p.window != g.window;
            let main = f.panels.iter().filter(tile).find(|p| Some(p.window.as_str()) == f.main)
                .map(rect_of)
                .map(|mut r| {
                    r.half = r.half.max(f.main_slot_size * 0.5);
                    r
                })
                .or_else(|| f.anchor.map(|(ap, ar)| grab::main_area_rect(Pose::new(ap, ar), f.main_slot_size)));
            // Tile order is the main window followed by the locked windows.
            // World X is unreliable on a curved or rotated dashboard.
            if f.anchor.is_none() {
                g.side = None;
                g.taken.clear();
            } else if !g.drop.over || g.target == DropTarget::Main || g.side.is_none() {
                g.taken = f.panels.iter().filter(tile).filter(|p| Some(p.window.as_str()) != f.main).map(rect_of).collect();
                g.side = g.taken.last().copied().or(main).map(|r| next_slot(r, f.curve_radius));
            }
            g.main = main;
            let ray = Ray::new(origin, dir);
            let slots: Vec<(DropTarget, DropRect)> = g.taken.iter().enumerate().map(|(i, r)| (DropTarget::Replace(i as i32 + 1), *r))
                .chain(g.side.map(|r| (DropTarget::Side, r)))
                .chain(main.map(|r| (DropTarget::Main, r)))
                .collect();
            // The margins of neighbours overlap: the slot itself comes first.
            let hit = [0.0, grab::ROW_DROP_MARGIN].into_iter().find_map(|margin| {
                slots.iter().find_map(|(target, r)| slot_hit(&ray, *r, f.curve_radius, margin).map(|t| (*target, *r, t)))
            });
            let was_over = g.drop.over;
            let was_target = g.target;
            // Moving directly from the centre to the side crosses no empty
            // space. Arm that explicit target even if the hand pulled forward.
            if matches!(hit, Some((DropTarget::Side, ..))) {
                g.drop.update(None, g.reach);
            }
            match g.home {
                Home::Unknown => g.home = hit.map_or(Home::Left, |(_, rect, _)| Home::Slot { rect, own: false }),
                Home::Slot { rect, .. } if slot_hit(&ray, rect, f.curve_radius, grab::ROW_DROP_MARGIN).is_none() => {
                    g.home = Home::Left;
                    g.drop.update(None, g.reach);
                }
                _ => {}
            }
            if matches!((g.home, hit), (Home::Slot { own: true, .. }, Some((DropTarget::Replace(_), ..)))) {
                g.drop.over = false;
            } else {
                g.drop.update(hit.map(|(.., t)| t), g.reach);
            }
            let over = g.drop.over && wrist.is_none();
            if let Some((target, ..)) = hit {
                g.target = target;
            }
            if wrist != g.wrist && wrist.is_some() || (over && (!was_over || g.target != was_target)) {
                out.push(Action::Hover(hand));
            }
            g.wrist = wrist;
        }
        self.apply(f.panels);
        out
    }

    /// Moves every detached window to where the user left it, and gripped windows (even while
    /// the layout still shows them as a tile or a docked copy) to the laser; popups follow.
    fn apply(&self, panels: &mut [WinPanel]) {
        let moving: Vec<&str> = self.grabs.iter().flatten().filter(|g| g.phase == Phase::Moving).map(|g| g.window.as_str()).collect();
        let mut moved: Vec<(String, WindowInstance, Pose, Pose)> = Vec::new();
        for p in panels.iter_mut().filter(|p| p.popup_of.is_none()) {
            let follow = p.instance == WindowInstance::Detached || moving.contains(&p.window.as_str());
            let Some(pose) = self.poses.get(&p.window).filter(|_| follow) else { continue };
            moved.push((p.window.clone(), p.instance, Pose::new(p.pos, p.rot), *pose));
            p.pos = pose.position;
            p.rot = pose.rotation;
            p.curve_radius = 0.0;
        }
        for p in panels.iter_mut() {
            let Some(parent) = p.popup_of.as_deref() else { continue };
            let Some((_, _, old, new)) = moved.iter().find(|m| m.0 == parent && m.1 == p.instance) else { continue };
            let rel = Pose::new(old.rotation.inverse() * (p.pos - old.position), old.rotation.inverse() * p.rot);
            let to = new.compose(&rel);
            p.pos = to.position;
            p.rot = to.rotation;
            p.curve_radius = 0.0;
        }
    }

    /// Grip opened on `hand`.
    pub fn release(&mut self, hand: usize) -> Vec<Action> {
        let mut out = Vec::new();
        let Some(g) = self.grabs.get_mut(hand).and_then(Option::take) else { return out };
        if g.phase != Phase::Moving {
            log::info!("[window-grab] {} released before the pull threshold: nothing", g.window);
            return out;
        }
        if let Some(w) = g.wrist {
            log::info!("[window-grab] {} dropped on the {} wrist: dock", g.window, pin_mode(w));
            self.poses.remove(&g.window);
            self.tilts.remove(&g.window);
            out.push(Action::SetPin { window: g.window, mode: pin_mode(w) });
            out.push(Action::Click(hand));
        } else if g.drop.over {
            let slot = match g.target {
                DropTarget::Side => -1,
                DropTarget::Main => 0,
                DropTarget::Replace(n) => n,
            };
            log::info!("[window-grab] {} dropped on the {:?} slot", g.window, g.target);
            self.poses.remove(&g.window);
            self.tilts.remove(&g.window);
            out.push(Action::Lock { window: g.window, slot });
            out.push(Action::Click(hand));
        } else {
            log::info!("[window-grab] {} left detached where it is", g.window);
        }
        out
    }

    /// Overlay hidden or focus lost: let go without dropping anywhere (a detached window stays
    /// where it is).
    pub fn cancel(&mut self) {
        self.grabs = [None, None];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::stage::Stage;

    fn panel(window: &str, instance: WindowInstance, pos: Vec3) -> WinPanel {
        WinPanel {
            key: format!("{window}|{instance:?}|"),
            window: window.into(),
            popup_of: None,
            instance,
            pos,
            rot: Quat::IDENTITY,
            size: (0.8, 0.45),
            source: [0.0, 0.0, 1000.0, 562.5],
            radius_m: 0.0,
            curve_radius: 0.0,
            interactive: true,
        }
    }

    const HEAD: Vec3 = Vec3::new(0.0, 1.6, 0.0);

    fn frame<'a>(panels: &'a mut [WinPanel], hand: usize, origin: Vec3, dir: Vec3, aims: [Option<(Vec3, Quat)>; 2]) -> FrameIn<'a> {
        let mut rays = [None, None];
        rays[hand] = Some((origin, dir.normalize()));
        FrameIn {
            head: Some(HEAD),
            rays,
            aims,
            main: Some("b"),
            curve_radius: 0.0,
            anchor: Some((Vec3::new(0.0, 1.6, -1.2), Quat::IDENTITY)),
            main_slot_size: Stage::default().main_slot_size(None),
            panels,
        }
    }

    /// Two tiles side by side; the right hand grips tile "a" at its centre.
    fn grip_tile() -> (WindowGrab, Vec<WinPanel>, Vec3) {
        let mut panels = vec![panel("a", WindowInstance::Tile, Vec3::new(-0.41, 1.68, -1.55)), panel("b", WindowInstance::Tile, Vec3::new(0.41, 1.68, -1.55))];
        let origin = Vec3::new(0.2, 1.3, -0.4);
        let mut g = WindowGrab::default();
        let (ok, acts) = g.begin(1, &panels[0], (500.0, 281.25), panels[0].pos, origin);
        assert!(ok && acts.is_empty());
        let dir = panels[0].pos - origin;
        let acts = g.update(frame(&mut panels, 1, origin, dir, [None, None]));
        assert!(acts.is_empty());
        (g, panels, origin)
    }

    #[test]
    fn a_short_pull_does_nothing() {
        let (mut g, mut panels, origin) = grip_tile();
        // Pull 4 cm towards the user.
        let o2 = origin + Vec3::new(0.0, 0.0, 0.04);
        let before = panels[0].pos;
        assert!(g.update(frame(&mut panels, 1, o2, before - origin, [None, None])).is_empty());
        assert_eq!(panels[0].pos, before, "nothing visible before the threshold");
        assert!(g.release(1).is_empty());
    }

    #[test]
    fn pulling_out_detaches_and_the_window_follows_the_laser() {
        let (mut g, mut panels, origin) = grip_tile();
        let tile = panels[0].pos;
        let o2 = origin + Vec3::new(0.0, 0.0, 0.15);
        let acts = g.update(frame(&mut panels, 1, o2, tile - origin, [None, None]));
        assert_eq!(acts[0], Action::SetPin { window: "a".into(), mode: "detached" });
        assert!(g.moving(1));
        // The gripped point (the centre) is on the laser.
        assert!(panels[0].pos.distance(tile + Vec3::new(0.0, 0.0, 0.15)) < 1e-3, "{}", panels[0].pos);
        // Still in front of the row: releasing leaves it detached there.
        assert!(g.release(1).is_empty());
        // The layout catches up: the window is a detached panel at the module's default spot,
        // the host puts it where the user left it.
        let mut panels = vec![panel("a", WindowInstance::Detached, Vec3::new(0.0, 1.6, -1.55)), panel("b", WindowInstance::Tile, Vec3::ZERO)];
        g.update(frame(&mut panels, 1, o2, Vec3::NEG_Z, [None, None]));
        assert!(panels[0].pos.distance(tile + Vec3::new(0.0, 0.0, 0.15)) < 1e-3);
    }

    #[test]
    fn detached_window_drops_back_into_the_row_after_leaving_it() {
        let mut panels = vec![panel("a", WindowInstance::Detached, Vec3::new(1.2, 1.6, -0.8)), panel("b", WindowInstance::Tile, Vec3::new(0.0, 1.68, -1.55))];
        let origin = Vec3::new(0.2, 1.3, -0.4);
        let mut g = WindowGrab::default();
        let a = panels[0].pos;
        g.begin(0, &panels[0], (500.0, 281.25), a, origin);
        // Off the row: no target.
        let acts = g.update(frame(&mut panels, 0, origin, a - origin, [None, None]));
        assert!(acts.is_empty(), "{acts:?}");
        // Over tile b: hover cue, release re-attaches.
        let acts = g.update(frame(&mut panels, 0, origin, Vec3::new(0.0, 1.68, -1.55) - origin, [None, None]));
        assert_eq!(acts, vec![Action::Hover(0)]);
        assert_eq!(g.drop_preview(), Some(("a", DropTarget::Main)));
        assert_eq!(g.release(0)[0], Action::Lock { window: "a".into(), slot: 0 });
    }

    #[test]
    fn sliding_a_tile_sideways_lifts_it_and_the_side_slot_locks_it() {
        let (mut g, mut panels, origin) = grip_tile();
        // Slide 15 cm to the right in the row's plane: it detaches.
        let to = panels[0].pos + Vec3::new(0.15, 0.0, 0.0);
        let acts = g.update(frame(&mut panels, 1, origin, to - origin, [None, None]));
        assert_eq!(acts[0], Action::SetPin { window: "a".into(), mode: "detached" });
        // The side slot waits right of tile b (the only other tile).
        let side = g.side_slot().expect("a side slot while carrying");
        assert!(side.pose.position.x > panels[1].pos.x + 0.8, "{}", side.pose.position);
        // Leave the row, then aim at the side slot: it becomes the target.
        g.update(frame(&mut panels, 1, origin, Vec3::new(0.0, 3.0, -1.0), [None, None]));
        let acts = g.update(frame(&mut panels, 1, origin, side.pose.position - origin, [None, None]));
        assert_eq!(acts, vec![Action::Hover(1)]);
        assert_eq!(g.drop_preview(), Some(("a", DropTarget::Side)));
        assert_eq!(g.release(1)[0], Action::Lock { window: "a".into(), slot: -1 });
    }

    #[test]
    fn an_occupied_side_slot_can_be_replaced() {
        let side = Vec3::new(0.86, 1.68, -1.55);
        let mut panels = vec![
            panel("b", WindowInstance::Tile, Vec3::new(0.0, 1.68, -1.55)),
            panel("s", WindowInstance::Tile, side),
            panel("a", WindowInstance::Detached, Vec3::new(-1.2, 1.6, -0.8)),
        ];
        let origin = Vec3::new(0.2, 1.3, -0.4);
        let mut g = WindowGrab::default();
        let a = panels[2].pos;
        g.begin(0, &panels[2], (500.0, 281.25), a, origin);
        g.update(frame(&mut panels, 0, origin, a - origin, [None, None]));
        assert_eq!(g.drop_preview(), None);
        g.update(frame(&mut panels, 0, origin, side - origin, [None, None]));
        assert_eq!(g.drop_preview(), Some(("a", DropTarget::Replace(1))));
        assert!(g.replaced_slot().unwrap().pose.position.abs_diff_eq(side, 1e-5));
        // The preview takes "s" out of the row: the target stays.
        panels.remove(1);
        g.update(frame(&mut panels, 0, origin, side - origin, [None, None]));
        assert_eq!(g.release(0)[0], Action::Lock { window: "a".into(), slot: 1 });
    }

    #[test]
    fn a_side_window_pulled_out_does_not_replace_the_one_that_moves_up() {
        let place = |i: i32| Vec3::new(0.86 * i as f32, 1.68, -1.55);
        let mut panels = vec![
            panel("b", WindowInstance::Tile, place(0)),
            panel("a", WindowInstance::Tile, place(1)),
            panel("s", WindowInstance::Tile, place(2)),
        ];
        let origin = Vec3::new(0.2, 1.3, -0.4);
        let mut g = WindowGrab::default();
        g.begin(0, &panels[1], (500.0, 281.25), place(1), origin);
        let closer = origin + Vec3::new(0.0, 0.0, 0.15);
        let dir = place(1) - origin;
        g.update(frame(&mut panels, 0, closer, dir, [None, None]));
        assert!(g.moving(0));
        panels[1] = panel("a", WindowInstance::Detached, place(1));
        panels[2].pos = place(1);
        g.update(frame(&mut panels, 0, closer, dir, [None, None]));
        assert_eq!(g.drop_preview(), None);
        // Elsewhere and back: now it is meant.
        g.update(frame(&mut panels, 0, closer, Vec3::Y, [None, None]));
        g.update(frame(&mut panels, 0, closer, place(1) - closer, [None, None]));
        assert_eq!(g.drop_preview(), Some(("a", DropTarget::Replace(1))));
    }

    #[test]
    fn empty_row_accepts_a_curved_right_drop_without_leaving_the_centre_first() {
        let origin = HEAD;
        let start = Vec3::new(0.0, 1.76, -1.55);
        let mut panels = vec![panel("a", WindowInstance::Detached, start)];
        let mut grab = WindowGrab::default();
        grab.begin(0, &panels[0], (500.0, 281.25), start, origin);
        let radius = 3.0;
        let arc = Stage::default().main_slot_size(None).x + grab::SIDE_SLOT_GAP;
        let target = start + surface::point(arc, 0.0, radius);
        let mut input = frame(&mut panels, 0, origin, target - origin, [None, None]);
        input.main = None;
        input.curve_radius = radius;
        grab.update(input);
        let side = grab.side_slot().unwrap();
        assert!(side.pose.position.abs_diff_eq(target, 1e-5));
        assert!(side.pose.rotation.abs_diff_eq(Quat::from_rotation_y(-arc / radius), 1e-5));
        assert_eq!(grab.drop_preview(), Some(("a", DropTarget::Side)));
        assert_eq!(grab.release(0)[0], Action::Lock { window: "a".into(), slot: -1 });
    }

    #[test]
    fn dropping_on_the_other_wrist_docks_and_gripping_a_dock_undocks() {
        let mut panels = vec![panel("a", WindowInstance::Detached, Vec3::new(0.0, 1.4, -0.9))];
        let origin = Vec3::new(0.25, 1.2, -0.35);
        let mut g = WindowGrab::default();
        let a = panels[0].pos;
        g.begin(1, &panels[0], (500.0, 281.25), a, origin);
        // The left hand's aim pose puts its wrist on the right hand's laser, 30 cm out.
        let dir = Vec3::new(-1.0, 0.0, 0.0);
        let wrist_world = origin + dir * 0.3;
        let left_aim_pos = wrist_world - grab::wrist_in_aim(Wrist::Left).position;
        let aims = [Some((left_aim_pos, Quat::IDENTITY)), Some((origin, Quat::IDENTITY))];
        let acts = g.update(frame(&mut panels, 1, origin, dir, aims));
        assert_eq!(acts, vec![Action::Hover(1)]);
        assert_eq!(g.release(1)[0], Action::SetPin { window: "a".into(), mode: "left" });

        // Its own wrist is never a target: the left hand grips, the laser points back at the left wrist.
        let mut panels = vec![panel("c", WindowInstance::Detached, Vec3::new(0.0, 1.4, -0.9))];
        let mut g = WindowGrab::default();
        g.begin(0, &panels[0], (500.0, 281.25), panels[0].pos, left_aim_pos);
        g.update(frame(&mut panels, 0, left_aim_pos, Vec3::Z, [Some((left_aim_pos, Quat::IDENTITY)), None]));
        assert!(g.release(0).is_empty());

        // A docked copy: gripping it undocks.
        let docked = panel("d", WindowInstance::DockedLeft, wrist_world);
        let mut g = WindowGrab::default();
        let (ok, acts) = g.begin(1, &docked, (500.0, 281.25), wrist_world, origin);
        assert!(ok && g.moving(1));
        assert_eq!(acts[0], Action::SetPin { window: "d".into(), mode: "detached" });
    }

    #[test]
    fn stick_tilts_the_carried_window_and_the_tilt_is_kept() {
        let mut panels = vec![panel("a", WindowInstance::Detached, Vec3::new(0.0, 1.6, -1.0))];
        let origin = Vec3::new(0.2, 1.3, -0.4);
        let mut g = WindowGrab::default();
        let a = panels[0].pos;
        g.begin(0, &panels[0], (500.0, 281.25), a, origin);
        g.update(frame(&mut panels, 0, origin, a - origin, [None, None]));
        let flat = panels[0].rot;
        g.stick(0, (1.0, 0.0), 0.5);
        g.update(frame(&mut panels, 0, origin, a - origin, [None, None]));
        assert!(panels[0].pos.distance(a) < 1e-3, "grip point stays under the laser");
        assert!(panels[0].rot.angle_between(flat) > 0.4);
        let tilted = panels[0].rot;
        g.release(0);
        g.stick(0, (1.0, 0.0), 1.0); // not gripping: ignored
        let mut panels = vec![panel("a", WindowInstance::Detached, Vec3::new(0.0, 1.6, -1.0))];
        g.update(frame(&mut panels, 1, origin, Vec3::NEG_Z, [None, None]));
        assert!(panels[0].rot.angle_between(tilted) < 1e-3, "kept after release {:?} {:?}", panels[0].rot, tilted);
    }

    #[test]
    fn stick_forward_pushes_the_carried_window_away_and_back_pulls_it_in() {
        let mut panels = vec![panel("a", WindowInstance::Detached, Vec3::new(0.0, 1.6, -1.0))];
        let origin = Vec3::new(0.2, 1.3, -0.4);
        let mut g = WindowGrab::default();
        let a = panels[0].pos;
        let dir = (a - origin).normalize();
        g.begin(0, &panels[0], (500.0, 281.25), a, origin);
        let start = a.distance(origin);
        g.update(frame(&mut panels, 0, origin, dir, [None, None]));
        let flat = panels[0].rot; // facing the head from the start distance, untilted
        g.stick(0, (0.0, 1.0), 0.5); // forward: away, 0.45 m
        g.update(frame(&mut panels, 0, origin, dir, [None, None]));
        assert!((panels[0].pos.distance(origin) - (start + 0.45)).abs() < 0.05, "{}", panels[0].pos.distance(origin));
        g.stick(0, (0.3, -1.0), 0.5); // back wins over a little x: in again, no tilt
        g.update(frame(&mut panels, 0, origin, dir, [None, None]));
        assert!((panels[0].pos.distance(origin) - start).abs() < 0.05);
        assert!(panels[0].rot.angle_between(flat) < 0.05, "dominant axis only");
        g.stick(0, (0.0, -1.0), 10.0); // clamped near the hand
        g.update(frame(&mut panels, 0, origin, dir, [None, None]));
        assert!(panels[0].pos.distance(origin) > grab::REACH_MIN - 0.05);
    }

    #[test]
    fn popups_follow_and_one_window_per_hand() {
        let mut panels = vec![panel("a", WindowInstance::Detached, Vec3::new(0.0, 1.6, -1.0))];
        let mut pop = panel("p", WindowInstance::Detached, Vec3::new(0.1, 1.6, -0.99));
        pop.popup_of = Some("a".into());
        panels.push(pop.clone());
        let origin = Vec3::new(0.2, 1.3, -0.4);
        let mut g = WindowGrab::default();
        assert!(!g.begin(0, &pop, (1.0, 1.0), pop.pos, origin).0, "popups are not gripped");
        assert!(g.begin(0, &panels[0], (500.0, 281.25), panels[0].pos, origin).0);
        assert!(!g.begin(1, &panels[0], (500.0, 281.25), panels[0].pos, origin).0, "already held");
        let target = Vec3::new(0.5, 1.6, -1.0);
        g.update(frame(&mut panels, 0, origin, target - origin, [None, None]));
        let offset = panels[1].pos - panels[0].pos;
        assert!((offset.length() - Vec3::new(0.1, 0.0, 0.01).length()).abs() < 1e-4, "popup keeps its offset");
    }
}
