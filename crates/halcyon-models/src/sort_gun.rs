//! The Sort Gun: a flame broken into splinters of cut glass, which hang in a slow whirl in front
//! of a hollow crystal. The loaded file burns in the crystal; the splinters close in on the grain
//! of light where the laser starts. All its colour is the mode's, so that it can be told from any side.

use crate::solid::{Frame, Solid};
use crate::*;

/// Corners around a middle, in the plane across `f.z`; `turn` in degrees.
fn corners(f: &Frame, n: usize, wide: f32, high: f32, turn: f32) -> Vec<V3> {
    (0..n)
        .map(|i| {
            let (s, c) = (i as f32 / n as f32 * std::f32::consts::TAU + turn.to_radians()).sin_cos();
            f.point([wide * c, high * s, 0.0])
        })
        .collect()
}

/// A long flat splinter from one point to another, thickest at `belly` of its length.
fn splinter(from: V3, to: V3, out: V3, wide: f32, belly: f32) -> Solid {
    let along = solid::sub(to, from);
    let f = Frame::facing(add(from, scale(along, belly)), along, out);
    Solid::crystal(&[vec![from], corners(&f, 4, wide, wide * 0.4, 0.0), vec![to]], 0.09)
}

pub fn sort_gun(mode: [f32; 4]) -> Model {
    let mut m = Parts::default();
    let pale = hex(0xFFF2E6);

    // The hollow crystal with the file's flame.
    let axis = Frame::facing([0.0, 9.9, -6.2], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]);
    let rings = [
        vec![axis.point([0.0, 0.0, -4.0])],
        corners(&axis, 6, 4.0, 4.3, 30.0),
        vec![axis.point([0.0, 0.0, 6.6])],
    ];
    m.add_cut(Solid::crystal(&rings, 0.12), |_, bevel| {
        if bevel { (clear(mode, 0.8), 0.9) } else { (clear(mix(mode, pale, 0.6), 0.08), 0.4) }
    });
    let burning = Frame::facing([0.0, 9.9, -6.5], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    m.add_loaded(|m| spark(m, &burning, 4.8, mode));

    // The splinters: angle around the axis (90 is up), distance and depth of the wide-open end,
    // depth of the end that closes in, width.
    for (angle, away, back, ahead, wide) in [
        (82.0f32, 6.6, -8.4, -18.2, 1.9),
        (14.0, 6.4, -9.0, -17.2, 1.7),
        (-52.0, 5.6, -10.0, -16.6, 1.35),
        (-128.0, 5.6, -9.2, -17.4, 1.5),
        (164.0, 6.4, -9.6, -16.6, 1.6),
        (122.0, 6.0, -10.6, -16.0, 1.1),
    ] {
        let around = |angle: f32, r: f32, z: f32| {
            let (s, c) = angle.to_radians().sin_cos();
            [r * c, axis.at[1] + r * s, z]
        };
        let (from, to) = (around(angle, away, back), around(angle + 26.0, 1.6, ahead));
        let out = solid::sub(from, [0.0, axis.at[1], back]);
        // Paler at the wide-open end, the full mode colour where they close in.
        m.add_cut(splinter(from, to, out, wide, 0.36), |p, bevel| {
            let t = (p[2] - ahead) / (back - ahead);
            if bevel { (clear(mix(mode, pale, t * 0.45), 0.85), 0.9) } else { (clear(mix(mode, pale, t * 0.3), 0.32), 0.6) }
        });
        // A thread of light in each, as in the grip.
        let along = solid::sub(to, from);
        let thread = [(0.16, 0.06), (0.36, 0.17), (0.86, 0.05)].map(|(t, r)| {
            let p = add(from, scale(along, t));
            [p[0], p[1], p[2], r, r]
        });
        m.add(Solid::sweep(&thread, [0.0, 1.0, 0.3], 8), light(mode));
    }

    // The grain of light they close in on, in a small crystal of its own.
    let tip = axis.shift([0.0, 0.0, 13.0]);
    m.add(Solid::ball([0.45, 0.45, 0.7], 14).placed(&tip), light(pale));
    let rings = [
        vec![tip.point([0.0, 0.0, -1.6])],
        corners(&tip, 6, 1.15, 1.15, 30.0),
        vec![tip.point([0.0, 0.0, 1.9])],
    ];
    m.add_cut(Solid::crystal(&rings, 0.1), |_, bevel| if bevel { (clear(mode, 0.9), 1.0) } else { (clear(mode, 0.3), 0.6) });

    // Two rounded panes, low and tilted well back: the user looks over them at the laser.
    let (s, c) = 42f32.to_radians().sin_cos();
    let face = Frame::facing([0.0, 11.7, 0.6], [0.0, s, c], [0.0, 1.0, 0.0]);
    m.add(Solid::slab([7.0, 4.5], 1.2, 0.5, 0.24).placed(&face), smoked(mode, PICTURE_GLASS));
    let picture = screen(&face.shift([0.0, 0.0, 0.25]), [6.3, 3.8]);
    let below = face.shift([0.0, -5.95, 0.5]);
    m.add(Solid::slab([5.4, 1.1], 0.7, 0.5, 0.24).placed(&below), smoked(mode, NAME_GLASS));
    let name = screen(&below.shift([0.0, 0.0, 0.25]), [4.7, 0.75]);

    // The grip: a six-sided rod with the mode colour as a filament in it.
    let rod = Frame::facing([0.0; 3], [0.0, 0.94, -0.34], [0.0, 0.0, 1.0]);
    let at = |h: f32, w: f32, d: f32| corners(&rod.shift([0.0, 0.0, h]), 6, w, d, 0.0);
    let rings =
        [vec![rod.point([0.0, 0.0, -8.4])], at(-5.2, 1.8, 2.15), at(4.4, 1.6, 1.9), vec![rod.point([0.0, 0.0, 6.2])]];
    m.add_cut(Solid::crystal(&rings, 0.15), |_, bevel| {
        if bevel { (clear(mix(mode, pale, 0.45), 0.65), 0.7) } else { (clear(hex(0x4A4245), 0.36), 0.0) }
    });
    let line = [-6.4f32, -3.0, 0.0, 3.0, 5.0].map(|h| {
        let p = rod.point([0.0, 0.0, h]);
        [p[0], p[1], p[2], 0.3, 0.3]
    });
    m.add(Solid::sweep(&line, [1.0, 0.0, 0.0], 12), light(mode));

    m.finish(tip.point([0.0, 0.0, 2.0]), picture, name)
}
