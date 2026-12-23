//! Hard-grip window gestures (TODO "Detach, move and dock windows with a hard grip"); the
//! geometry and thresholds are in `underworld_layout::grab`.
//!
//! * Grip a dashboard tile: nothing happens until the gripped point is pulled
//!   [`grab::DETACH_PULL`] out of the row towards the user, or slid [`grab::SLIDE_OUT`]
//!   sideways; then the window detaches (`SetPin(id, "detached")`) and follows the laser.
//! * Grip a detached window: it follows the laser. While it is carried an empty side slot
//!   waits right of the row (FEATURES 2.12a). Released over the side slot it is locked there
//!   (`LockWindow(id, -1)`); over an occupied side slot it takes that slot
//!   (`LockWindow(id, n)`, n from 1); over the main slot it becomes the main window
//!   (`LockWindow(id, 0)`). If it was carried out of a slot, it swaps with the window it is
//!   dropped on; if it was floating, that window and those after it move right. A side slot
//!   stays open while its window is carried, and takes it back (`SetPin(id, "")`). Released
//!   near the other hand's wrist it docks there (`SetPin(id, "left" | "right")`); anywhere else
//!   it stays where it is.
//! * Hold the trigger on the bar under a detached window (`panels/window_controls.rs`): the
//!   same carry, held by the bar.
//! * Grip a wrist-docked copy: it undocks into a detached window under the laser.
//!
//! The module places detached windows relative to the anchor at a default spot; the host keeps
//! where the user put each one (stage space) and overrides that pose, popups included.

use std::collections::HashMap;

use underworld_layout::geom::{Pose, Ray};
use underworld_layout::grab::{self, DropRect, RowDrop};
pub use underworld_layout::predict::DropTarget;
use underworld_layout::Wrist;
use underworld_proto::windows::WindowInstance;
use glam::{Quat, Vec2, Vec3};

use super::placement::WinPanel;
use super::resize::Source;
use crate::input::hints::{Button, Hints, Way};
use crate::xr::surface;

/// Something for the frame loop to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// `SetPin(window, mode)` on the extension ("" = back into the row).
    SetPin { window: String, mode: &'static str },
    /// `LockWindow(window, slot)`: -1 = lock into a new side slot, 0 = make it the main window,
    /// n = put it in the n-th side slot.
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

/// The slot the laser was on when the carrying began: letting go there again only counts once
/// the laser has left it.
#[derive(Clone, Copy, Debug)]
enum Home {
    Unknown,
    Slot(DropRect),
    Left,
}

#[derive(Clone, Debug)]
struct Grab {
    window: String,
    /// Distance of the gripped point along the laser.
    reach: f32,
    /// Gripped point as a fraction of the window (centre-relative, y up).
    frac: Vec2,
    /// Metres from that point to the held one: the bar hangs a fixed distance below the window.
    offset: Vec2,
    /// The button that holds it; only its release lets go.
    button: Source,
    phase: Phase,
    drop: RowDrop,
    wrist: Option<Wrist>,
    /// Pitch about the window's horizontal axis (radians, + = top towards the viewer).
    tilt: f32,
    /// What a release over the row would do.
    target: DropTarget,
    home: Home,
    /// Gripped while floating, so no slot is its own.
    floating: bool,
    /// The slot it was carried out of: 0 = main, n = the n-th side slot.
    origin: Option<i32>,
    // The slots' rects (at least the default shape). They stay as they are while a drop is
    // previewed, because the preview moves the windows.
    /// The main slot.
    main: Option<DropRect>,
    /// The occupied side slots.
    taken: Vec<DropRect>,
    /// The side slot it was carried out of.
    own: Option<DropRect>,
    /// The empty side slot at the end; none when `own` is the last one.
    side: Option<DropRect>,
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
    /// The default window's size at the window scale: the least size of every slot.
    pub main_slot_size: Vec2,
    pub curve_radius: f32,
    pub main: Option<&'a str>,
    /// The slot a window is in or was carried out of (`Stage::origin`).
    pub origin: &'a dyn Fn(&str) -> Option<i32>,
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

/// The slot around a window.
fn slot_of(p: &WinPanel, half: Vec2) -> DropRect {
    let r = rect_of(p);
    DropRect { half: r.half.max(half), ..r }
}

/// The next slot, on the same cylinder as the dashboard. `drop`: how far the last window's
/// centre is above that of a default window (a taller side window grows upwards).
fn next_slot(last: DropRect, half: Vec2, drop: f32, radius: f32) -> DropRect {
    let arc = last.half.x + grab::SIDE_SLOT_GAP + half.x;
    let centre = last.pose.transform_point(surface::point(arc, -drop, radius));
    let tangent = surface::tangent(last.pose.rotation, arc, radius);
    DropRect { pose: Pose::new(centre, tangent), half }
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

    /// The carried window over the row (not over a wrist).
    fn dropping(&self) -> Option<&Grab> {
        self.grabs.iter().flatten().find(|g| g.phase == Phase::Moving && g.drop.over && g.wrist.is_none())
    }

    /// Where a release would put the carried window in the row, if it would.
    pub fn target(&self) -> Option<DropTarget> {
        self.dropping().map(|g| g.target)
    }

    /// The carried window and the slot the layout preview (FEATURES 2.25) shows it in: the
    /// drop target's, else the side slot it came out of, which so stays open.
    pub fn drop_preview(&self) -> Option<(&str, DropTarget)> {
        self.dropping().map(|g| (g.window.as_str(), g.target)).or_else(|| {
            let g = self.grabs.iter().flatten().find(|g| g.phase == Phase::Moving && g.origin.is_some_and(|o| o > 0))?;
            Some((g.window.as_str(), DropTarget::Home))
        })
    }

    /// The side slot the carried window came out of.
    pub fn home_slot(&self) -> Option<DropRect> {
        self.grabs.iter().flatten().find(|g| g.phase == Phase::Moving).and_then(|g| g.own)
    }

    /// The empty side slot to outline while a window is carried (FEATURES 2.12a), if any.
    pub fn side_slot(&self) -> Option<DropRect> {
        self.grabs.iter().flatten().find(|g| g.phase == Phase::Moving).and_then(|g| g.side)
    }

    /// The occupied side slot a release would take.
    pub fn occupied_slot(&self) -> Option<DropRect> {
        let g = self.dropping()?;
        let DropTarget::Occupied(n) = g.target else { return None };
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

    /// While `hand` carries a window.
    pub fn held_hints(&self, hand: usize, out: &mut Hints) {
        let Some(g) = &self.grabs[hand] else { return };
        let docks = g.phase == Phase::Moving && g.drop.over && g.wrist.is_none();
        out.release(if g.button == Source::Trigger { Button::Trigger } else { Button::Grip }, if docks { "Dock" } else { "Place" });
        if g.phase == Phase::Moving {
            out.add(Button::Stick, Way::UpDown, "Distance");
            out.add(Button::Stick, Way::LeftRight, "Tilt");
        }
        out.block(Button::Stick);
    }

    /// The laser of a hand is on `panel`.
    pub fn hints(panel: &WinPanel, out: &mut Hints) {
        if panel.popup_of.is_none() {
            out.add(Button::Grip, Way::Press, "Move");
        }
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
            offset: Vec2::ZERO,
            button: Source::Grip,
            phase,
            drop: RowDrop::default(),
            wrist: None,
            tilt: self.tilts.get(&panel.window).copied().unwrap_or(0.0),
            target: DropTarget::Main,
            home: match phase {
                Phase::Pulling { .. } => Home::Slot(rect_of(panel)),
                Phase::Moving => Home::Unknown,
            },
            floating: panel.instance == WindowInstance::Detached,
            origin: None,
            main: None,
            taken: Vec::new(),
            own: None,
            side: None,
        });
        (true, out)
    }

    /// Trigger down on the bar of the detached `panel`, `local` metres from its centre (outside
    /// the window). False when the window is already held or is not a detached one.
    pub fn begin_bar(&mut self, hand: usize, panel: &WinPanel, local: Vec2, world: Vec3, origin: Vec3) -> bool {
        if panel.instance != WindowInstance::Detached || self.grabs.get(hand).is_none_or(Option::is_some) {
            return false;
        }
        let [x, y, w, h] = panel.source;
        if !self.begin(hand, panel, (x + w * 0.5, y + h), world, origin).0 {
            return false;
        }
        if let Some(g) = self.grabs[hand].as_mut() {
            g.frac = Vec2::new(0.0, -0.5);
            g.offset = local + Vec2::new(0.0, panel.size.1 * 0.5);
            g.button = Source::Trigger;
        }
        true
    }

    /// The window `hand` holds by its bar, and how far along the laser.
    pub fn bar_held(&self, hand: usize) -> Option<(&str, f32)> {
        self.grabs[hand].as_ref().filter(|g| g.button == Source::Trigger).map(|g| (g.window.as_str(), g.reach))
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
            g.origin = (f.origin)(&g.window);
            if g.floating && g.origin.take().is_some() {
                // The last carry ended without a release (focus lost): it floats since then.
                out.push(Action::SetPin { window: g.window.clone(), mode: "detached" });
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
            self.poses.insert(g.window.clone(), grab::drag_pose_tilted(head, point, g.frac * size + g.offset, g.tilt));
            self.tilts.insert(g.window.clone(), g.tilt);

            // Targets: the other hand's wrist first, then the row.
            let other = [(wrist_of(1 - hand), wrist_points[1 - hand])];
            let wrists: Vec<(Wrist, Vec3)> = other.iter().filter_map(|(w, p)| p.map(|p| (*w, p))).collect();
            let wrist = grab::wrist_target(origin, dir, point, &wrists);
            // The slots, unless the row shows what a drop would do.
            if !g.drop.over || g.target == DropTarget::Home || g.main.is_none() {
                let half = f.main_slot_size * 0.5;
                let ours = |p: &WinPanel| p.window == g.window;
                let row = || f.panels.iter().filter(|p| p.instance == WindowInstance::Tile && p.popup_of.is_none());
                g.main = row().find(|p| !ours(p) && Some(p.window.as_str()) == f.main).map(|p| slot_of(p, half))
                    .or_else(|| f.anchor.map(|(ap, ar)| grab::main_area_rect(Pose::new(ap, ar), f.main_slot_size)));
                (g.taken, g.own, g.side) = (Vec::new(), None, None);
                if f.anchor.is_some() {
                    // Tile order is the main window followed by the locked windows.
                    // World X is unreliable on a curved or rotated dashboard.
                    let from_side = g.origin.is_some_and(|o| o > 0);
                    let mut last = g.main.map(|r| (r, 0.0));
                    for p in row().filter(|p| if ours(p) { from_side } else { Some(p.window.as_str()) != f.main }) {
                        let slot = slot_of(p, half);
                        last = Some((slot, slot.half.y - half.y));
                        if ours(p) {
                            g.own = Some(slot);
                        } else {
                            g.taken.push(slot);
                        }
                    }
                    g.side = last.filter(|(r, _)| g.own != Some(*r)).map(|(r, drop)| next_slot(r, half, drop, f.curve_radius));
                }
            }
            let ray = Ray::new(origin, dir);
            let slots: Vec<(DropTarget, DropRect)> = g.taken.iter().enumerate().map(|(i, r)| (DropTarget::Occupied(i as i32 + 1), *r))
                .chain(g.own.map(|r| (DropTarget::Home, r)))
                .chain(g.side.map(|r| (DropTarget::Side, r)))
                .chain(g.main.map(|r| (DropTarget::Main, r)))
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
                Home::Unknown => g.home = hit.map_or(Home::Left, |(_, rect, _)| Home::Slot(rect)),
                Home::Slot(rect) if slot_hit(&ray, rect, f.curve_radius, grab::ROW_DROP_MARGIN).is_none() => {
                    g.home = Home::Left;
                    g.drop.update(None, g.reach);
                }
                _ => {}
            }
            g.drop.update(hit.map(|(.., t)| t), g.reach);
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

    /// `button` opened on `hand`: lets go if that is what holds the window.
    pub fn release_button(&mut self, hand: usize, button: Source) -> Vec<Action> {
        if self.grabs.get(hand).and_then(Option::as_ref).is_some_and(|g| g.button == button) { self.release(hand) } else { Vec::new() }
    }

    fn release(&mut self, hand: usize) -> Vec<Action> {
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
            log::info!("[window-grab] {} dropped on the {:?} slot", g.window, g.target);
            self.poses.remove(&g.window);
            self.tilts.remove(&g.window);
            let window = g.window;
            out.push(match g.target {
                DropTarget::Side => Action::Lock { window, slot: -1 },
                DropTarget::Main => Action::Lock { window, slot: 0 },
                DropTarget::Occupied(n) => Action::Lock { window, slot: n },
                DropTarget::Home => Action::SetPin { window, mode: "" },
            });
            out.push(Action::Click(hand));
        } else {
            log::info!("[window-grab] {} left detached where it is", g.window);
            if g.origin.is_some() {
                // From now on it floats: its slot closes and it is no longer swapped.
                out.push(Action::SetPin { window: g.window, mode: "detached" });
            }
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
pub(crate) mod tests {
    use super::*;
    use crate::panels::stage::Stage;

    pub(crate) fn panel(window: &str, instance: WindowInstance, pos: Vec3) -> WinPanel {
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
            origin: &|_| None,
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
    fn a_floating_window_can_take_an_occupied_side_slot() {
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
        assert_eq!(g.drop_preview(), Some(("a", DropTarget::Occupied(1))));
        assert!(g.occupied_slot().unwrap().pose.position.abs_diff_eq(side, 1e-5));
        // The preview moves "s" right: the target stays.
        panels[1].pos.x += 0.86;
        g.update(frame(&mut panels, 0, origin, side - origin, [None, None]));
        assert_eq!(g.release(0)[0], Action::Lock { window: "a".into(), slot: 1 });
    }

    /// Main "b" and side windows "a" and "s"; the left hand pulled "a" out.
    fn carry_side_window() -> (WindowGrab, Vec<WinPanel>, Vec3) {
        let mut panels: Vec<_> = ["b", "a", "s"].into_iter().enumerate().map(|(i, w)| panel(w, WindowInstance::Tile, side_place(i))).collect();
        let origin = Vec3::new(0.2, 1.3, -0.4);
        let mut g = WindowGrab::default();
        g.begin(0, &panels[1], (500.0, 281.25), side_place(1), origin);
        let closer = origin + Vec3::new(0.0, 0.0, 0.15);
        carry(&mut g, &mut panels, closer, side_place(1) - origin);
        assert!(g.moving(0));
        // The slot stays open from the first frame on.
        assert_eq!(g.drop_preview(), Some(("a", DropTarget::Home)));
        assert_eq!(g.target(), None);
        panels.push(panel("a", WindowInstance::Detached, side_place(1)));
        (g, panels, closer)
    }

    fn side_place(i: usize) -> Vec3 {
        Vec3::new(1.7 * i as f32, 1.68, -1.55)
    }

    fn carry(g: &mut WindowGrab, panels: &mut [WinPanel], origin: Vec3, dir: Vec3) -> Vec<Action> {
        // As the layout places them each frame.
        for (i, w) in ["b", "a", "s"].into_iter().enumerate() {
            if let Some(p) = panels.iter_mut().find(|p| p.window == w && p.instance == WindowInstance::Tile) {
                p.pos = side_place(i);
            }
        }
        let mut f = frame(panels, 0, origin, dir, [None, None]);
        f.origin = &|w| (w == "a").then_some(1);
        g.update(f)
    }

    #[test]
    fn a_side_slot_waits_for_its_window() {
        let (mut g, mut panels, origin) = carry_side_window();
        let at = |i: usize| side_place(i) - origin;
        carry(&mut g, &mut panels, origin, at(1));
        assert_eq!(g.target(), None, "just pulled out");
        carry(&mut g, &mut panels, origin, Vec3::Y);
        carry(&mut g, &mut panels, origin, at(1));
        assert_eq!(g.target(), Some(DropTarget::Home));
        assert!(g.home_slot().unwrap().pose.position.abs_diff_eq(side_place(1), 1e-5));
        assert_eq!(g.release(0)[0], Action::SetPin { window: "a".into(), mode: "" });
    }

    #[test]
    fn a_side_window_can_be_dropped_on_the_others() {
        for (place, target, slot) in [(0, DropTarget::Main, 0), (2, DropTarget::Occupied(1), 1)] {
            let (mut g, mut panels, origin) = carry_side_window();
            carry(&mut g, &mut panels, origin, Vec3::Y);
            carry(&mut g, &mut panels, origin, side_place(place) - origin);
            assert_eq!(g.drop_preview(), Some(("a", target)));
            // The preview swaps the panels; the slots stay where they are.
            for p in panels.iter_mut().filter(|p| p.instance == WindowInstance::Tile) {
                p.pos.x = 1.7 - p.pos.x;
            }
            let mut f = frame(&mut panels, 0, origin, side_place(place) - origin, [None, None]);
            f.origin = &|_| Some(1);
            g.update(f);
            assert_eq!(g.release(0)[0], Action::Lock { window: "a".into(), slot });
        }
    }

    #[test]
    fn a_window_let_go_in_mid_air_floats_from_then_on() {
        let (mut g, mut panels, origin) = carry_side_window();
        carry(&mut g, &mut panels, origin, Vec3::Y);
        assert_eq!(g.release(0), vec![Action::SetPin { window: "a".into(), mode: "detached" }]);
        // Also when the carry was cut off: the next grip says so.
        let (mut g, mut panels, origin) = carry_side_window();
        g.cancel();
        let held = panels.last().unwrap().clone();
        g.begin(0, &held, (500.0, 281.25), held.pos, origin);
        let acts = carry(&mut g, &mut panels, origin, Vec3::Y);
        assert_eq!(acts[0], Action::SetPin { window: "a".into(), mode: "detached" });
        assert_eq!(g.drop_preview(), None);
    }

    /// The outlines are exactly where the windows go, at every window scale and on the curve.
    #[test]
    fn a_window_lands_in_the_middle_of_its_outline() {
        use crate::panels::placement;
        use underworld_layout::{ExtLayout, spec::ANCHOR_DISTANCE_DEFAULT};
        let layout: ExtLayout = serde_json::from_value(serde_json::json!({
            "open": true, "view_open": true, "ready": true, "base_logical": [1536, 864], "tile_gap": 13,
            "monitor": {"width": 1536, "height": 864, "scale": 2.5}, "row_height": 864,
            "tiles": [
                {"id": "b", "x": 13, "y": 13, "width": 1510, "height": 838},
                {"id": "s", "x": 16397, "y": 13, "width": 600, "height": 838, "locked": true},
            ],
            "pinned": [{"id": "a", "mode": "detached", "x": 32781, "y": 13, "width": 1510, "height": 838}],
        })).unwrap();
        let anchor = (Vec3::new(0.3, 1.5, -1.0), Quat::from_rotation_y(0.4));
        for scale in [0.6_f32, 0.8, 1.0, 1.4] {
            for curve in [0.0_f32, 3.0] {
                let mut layout = layout.clone();
                if curve == 0.0 {
                    // Without curved layers a row of three is bent as flat panels; two stay in a plane.
                    layout.tiles.pop();
                }
                let mut stage = Stage::default();
                stage.set_layout(1, layout, 0.0);
                let mpp = placement::settings_for_mpp(stage.base(), None).base_mpp() * scale;
                let panels = |stage: &Stage| {
                    let l = stage.effective(0.0).or(stage.confirmed()).unwrap();
                    let placed = placement::layout_with(l, ANCHOR_DISTANCE_DEFAULT, &placement::settings_for_mpp(stage.base(), Some(mpp)), true);
                    let frames = super::super::module_panels::Frames { anchor: Some(anchor), head: None, hands: [None, None] };
                    let radius = placement::window_curve(&placed, curve, ANCHOR_DISTANCE_DEFAULT);
                    (placement::resolve_all(&placed, &frames, radius, ANCHOR_DISTANCE_DEFAULT), radius)
                };
                let (mut before, radius) = panels(&stage);
                let mut g = WindowGrab::default();
                let held = before.iter().find(|p| p.window == "a").unwrap().clone();
                g.begin(0, &held, (0.0, 0.0), held.pos, HEAD);
                g.update(FrameIn {
                    head: Some(HEAD), rays: [Some((HEAD, Vec3::Y)), None], aims: [None, None], anchor: Some(anchor),
                    main_slot_size: stage.main_slot_size(Some(mpp)), curve_radius: radius,
                    main: stage.main_window(), origin: &|w| stage.origin(w), panels: &mut before,
                });
                let slot = g.side_slot().unwrap();
                stage.set_preview(Some(("a", DropTarget::Side)));
                let (after, radius_after) = panels(&stage);
                assert_eq!(radius_after, radius);
                let a = after.iter().find(|p| p.window == "a" && p.instance == WindowInstance::Tile).unwrap();
                assert!(a.pos.distance(slot.pose.position) < 2e-3, "scale {scale} curve {curve}: {} and {}", a.pos, slot.pose.position);
                assert!((Vec2::new(a.size.0, a.size.1) * 0.5).abs_diff_eq(slot.half, 1e-3));
            }
        }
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

    #[test]
    fn the_bar_carries_a_detached_window_without_a_jump() {
        let size = Vec2::new(0.8, 0.45);
        let local = Vec2::new(0.06, -size.y * 0.5 - 0.042);
        for tilt in [0.0, 0.5] {
            // Where an earlier carry left it: facing the head, tilted.
            let pose = grab::drag_pose_tilted(HEAD, Vec3::new(0.9, 1.4, -1.0), Vec2::ZERO, tilt);
            let mut a = panel("a", WindowInstance::Detached, pose.position);
            a.rot = pose.rotation;
            let mut g = WindowGrab::default();
            g.poses.insert("a".into(), pose);
            g.tilts.insert("a".into(), tilt);
            let world = pose.transform_point(local.extend(0.0));
            let origin = Vec3::new(0.2, 1.3, -0.4);
            assert!(g.begin_bar(1, &a, local, world, origin));
            let mut panels = vec![a];
            assert!(g.update(frame(&mut panels, 1, origin, world - origin, [None, None])).is_empty());
            assert!(panels[0].pos.distance(pose.position) < 5e-3, "{} {}", panels[0].pos, pose.position);
            assert!(panels[0].rot.angle_between(pose.rotation) < 1e-2);
            // The held point stays on the laser, also when the window's size changes.
            panels[0].size = (1.2, 0.7);
            let dir = Vec3::new(0.6, 0.3, -0.6).normalize();
            g.update(frame(&mut panels, 1, origin, dir, [None, None]));
            let held = panels[0].pos + panels[0].rot * Vec3::new(local.x, -0.35 - 0.042, 0.0);
            assert!(held.distance(origin + dir * world.distance(origin)) < 1e-3);
        }
    }

    #[test]
    fn only_the_button_that_holds_a_window_lets_go() {
        let a = panel("a", WindowInstance::Detached, Vec3::new(1.2, 1.6, -0.8));
        let origin = Vec3::new(0.2, 1.3, -0.4);
        let bar = Vec2::new(0.0, -0.267);
        let mut g = WindowGrab::default();
        assert!(g.begin_bar(0, &a, bar, a.pos, origin));
        assert_eq!(g.bar_held(0).map(|b| b.0), Some("a"));
        assert!(!g.begin_bar(1, &a, bar, a.pos, origin), "already held");
        g.release_button(0, Source::Grip);
        assert!(g.holding(0));
        g.release_button(0, Source::Trigger);
        assert!(!g.holding(0));

        g.begin(0, &a, (500.0, 281.25), a.pos, origin);
        assert!(g.bar_held(0).is_none());
        g.release_button(0, Source::Trigger);
        assert!(g.holding(0));
        g.release_button(0, Source::Grip);
        assert!(!g.holding(0));
        for instance in [WindowInstance::Tile, WindowInstance::DockedLeft] {
            assert!(!g.begin_bar(0, &panel("b", instance, a.pos), bar, a.pos, origin));
        }
    }

    #[test]
    fn a_window_held_by_its_bar_drops_into_the_row_and_on_a_wrist() {
        let origin = Vec3::new(0.2, 1.3, -0.4);
        let start = || {
            let panels = vec![panel("a", WindowInstance::Detached, Vec3::new(1.2, 1.6, -0.8)), panel("b", WindowInstance::Tile, Vec3::new(0.0, 1.68, -1.55))];
            let world = panels[0].pos - Vec3::Y * 0.267;
            let mut g = WindowGrab::default();
            assert!(g.begin_bar(1, &panels[0], Vec2::new(0.0, -0.267), world, origin));
            (g, panels, world)
        };
        let (mut g, mut panels, world) = start();
        g.update(frame(&mut panels, 1, origin, world - origin, [None, None]));
        g.update(frame(&mut panels, 1, origin, Vec3::new(0.0, 1.68, -1.55) - origin, [None, None]));
        assert_eq!(g.release_button(1, Source::Trigger)[0], Action::Lock { window: "a".into(), slot: 0 });

        let (mut g, mut panels, _) = start();
        let aim = (Vec3::new(-0.3, 1.2, -0.4), Quat::IDENTITY);
        let wrist = Pose::new(aim.0, aim.1).transform_point(grab::wrist_in_aim(Wrist::Left).position);
        g.update(frame(&mut panels, 1, origin, wrist - origin, [Some(aim), None]));
        assert_eq!(g.release_button(1, Source::Trigger)[0], Action::SetPin { window: "a".into(), mode: "left" });
    }

    #[test]
    fn the_stick_tilts_and_pushes_a_window_held_by_its_bar() {
        let origin = Vec3::new(0.2, 1.3, -0.4);
        let mut panels = vec![panel("a", WindowInstance::Detached, Vec3::new(1.2, 1.6, -0.8))];
        let world = panels[0].pos - Vec3::Y * 0.267;
        let dir = (world - origin).normalize();
        let mut g = WindowGrab::default();
        assert!(g.begin_bar(1, &panels[0], Vec2::new(0.0, -0.267), world, origin));
        g.update(frame(&mut panels, 1, origin, dir, [None, None]));
        let level = panels[0].rot;
        let bar = |p: &WinPanel| p.pos + p.rot * Vec3::new(0.0, -0.267, 0.0);

        g.stick(1, (1.0, 0.0), 0.5);
        g.update(frame(&mut panels, 1, origin, dir, [None, None]));
        assert!((panels[0].rot * Vec3::Y).dot(level * Vec3::Z) > 0.3, "right tips the top towards the user");
        assert!(bar(&panels[0]).distance(world) < 1e-3, "it tilts about the bar");

        g.stick(1, (0.0, 1.0), 0.5);
        g.update(frame(&mut panels, 1, origin, dir, [None, None]));
        assert!((bar(&panels[0]).distance(origin) - world.distance(origin) - 0.45).abs() < 1e-3, "forward pushes");

        let tilted = panels[0].rot;
        g.release_button(1, Source::Trigger);
        g.update(frame(&mut panels, 1, origin, dir, [None, None]));
        assert!(panels[0].rot.angle_between(tilted) < 1e-3, "the tilt is kept");
    }

    #[test]
    fn it_says_what_the_buttons_do() {
        use crate::input::hints::tests::of;
        let p = panel("a", WindowInstance::Tile, Vec3::new(0.0, 1.6, -1.2));
        let mut grab = WindowGrab::default();
        assert_eq!(of(|h| WindowGrab::hints(&p, h)), ["Grip Press Move"]);
        assert!(of(|h| WindowGrab::hints(&WinPanel { popup_of: Some("a".into()), ..p.clone() }, h)).is_empty());
        assert!(grab.begin(1, &p, (500.0, 280.0), p.pos, HEAD).0);
        assert_eq!(of(|h| { grab.held_hints(1, h); WindowGrab::hints(&p, h) }), ["Grip Release Place"]);
        assert!(of(|h| grab.held_hints(0, h)).is_empty());
    }
}
