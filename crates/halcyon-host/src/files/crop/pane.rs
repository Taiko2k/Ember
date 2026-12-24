//! The pane of glass of a crop gizmo: how large it is, and when the parts beside it show. No
//! drawing in here.

use glam::Vec2;

use super::super::object::EM;

/// No picture makes the pane larger than this, with its glass margin, m. Only the pane follows it:
/// handles, buttons and texts keep their size.
pub const LARGEST: Vec2 = Vec2::new(0.40, 0.32);

/// Px of the drawing for an em.
const PX: f32 = 10.0;
/// Of glass around the picture, px.
pub const RIM: f32 = 20.0;
/// Without a picture, px.
pub const EMPTY: Vec2 = Vec2::new(360.0, 276.0);
/// It isn't thinner than this, so that its nodes and buttons are apart, px.
const LEAST: f32 = 120.0;
/// It grows and shrinks to a third of the way in this time, s.
const GROW_TAU: f32 = 0.12;
/// The parts beside it come and go in this time, and stay this long after the last laser, s.
const FADE_S: f32 = 0.12;
const STAY_S: f64 = 1.5;
/// Steps of the fade: each is drawn anew.
pub const STEPS: u8 = 8;

pub fn largest_px() -> Vec2 {
    LARGEST / EM * PX
}

/// The picture as large as it gets.
fn fit(size: [u32; 2], room: Vec2) -> Vec2 {
    let real = Vec2::new(size[0].max(1) as f32, size[1].max(1) as f32);
    real * (room / real).min_element()
}

/// The picture on a pane of this size, px.
pub fn picture_on(pane: Vec2, size: [u32; 2]) -> Vec2 {
    fit(size, pane - 2.0 * RIM)
}

/// The pane for a picture, px.
pub fn around(size: [u32; 2]) -> Vec2 {
    (fit(size, largest_px() - 2.0 * RIM) + 2.0 * RIM).max(Vec2::splat(LEAST))
}

#[derive(Clone, Debug)]
pub struct Pane {
    /// Now, px.
    pub size: Vec2,
    goal: Vec2,
    /// A hand had to do with it.
    seen: f64,
    level: f32,
    /// The tools stay this far above the middle, px, while they are in use: a turn may change the
    /// height of the pane.
    pub strip: Option<f32>,
    /// A hand has a part of the frame.
    pub pulling: bool,
}

impl Default for Pane {
    fn default() -> Self {
        Self { size: EMPTY, goal: EMPTY, seen: f64::NEG_INFINITY, level: 0.0, strip: None, pulling: false }
    }
}

impl Pane {
    pub fn set(&mut self, picture: Option<[u32; 2]>) {
        self.goal = picture.map_or(EMPTY, around);
    }

    /// Where it is going, px.
    pub fn goal(&self) -> Vec2 {
        self.goal
    }

    /// Of [`STEPS`]: how much of the parts beside it shows.
    pub fn shown(&self) -> u8 {
        (self.level * f32::from(STEPS)).round() as u8
    }

    /// One frame. True: it has another size.
    pub fn step(&mut self, used: bool, now: f64, dt: f32) -> bool {
        if used {
            self.seen = now;
        }
        let way = if now - self.seen < STAY_S { 1.0 } else { -1.0 };
        self.level = (self.level + way * dt / FADE_S).clamp(0.0, 1.0);
        if self.size == self.goal {
            return false;
        }
        self.size = self.goal.lerp(self.size, (-dt / GROW_TAU).exp());
        if self.size.distance(self.goal) < 0.5 {
            self.size = self.goal;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_picture_makes_it_too_large_or_too_thin() {
        for size in [[4000, 3000], [3000, 4000], [300, 9000], [9000, 40], [1, 1], [16, 16], [20000, 19999]] {
            let p = around(size);
            assert!((p / PX * EM).cmple(LARGEST + 1e-4).all() && p.min_element() >= LEAST, "{size:?}: {p}");
            let on = picture_on(p, size);
            assert!(on.cmple(p - 2.0 * RIM + 0.01).all() && ((on.x / on.y) / (size[0] as f32 / size[1] as f32) - 1.0).abs() < 1e-3);
        }
    }

    #[test]
    fn it_grows_gently_and_then_stays() {
        let mut p = Pane::default();
        p.set(Some([4000, 3000]));
        let (mut before, mut frames) = (p.size, 0);
        while p.step(false, 1.0, 1.0 / 90.0) {
            assert!((p.size - before).abs().max_element() < 11.0, "no jump");
            (before, frames) = (p.size, frames + 1);
        }
        assert!((20..90).contains(&frames) && p.size == around([4000, 3000]), "{frames}");
    }

    #[test]
    fn the_parts_beside_it_stay_a_moment_after_the_last_laser() {
        let mut p = Pane::default();
        let mut run = |used: bool, seconds: f64, from: f64| {
            for k in 0..(seconds * 90.0) as i32 {
                p.step(used, from + f64::from(k) / 90.0, 1.0 / 90.0);
            }
            p.shown()
        };
        assert_eq!((run(true, 0.2, 1.0), run(false, 1.4, 1.2), run(false, 0.4, 2.6)), (STEPS, STEPS, 0));
    }
}
