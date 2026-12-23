//! Prism: a flame broken into splinters of cut glass, which hang in a slow whirl in front
//! of a hollow crystal. The loaded file burns in the crystal; the splinters close in on the grain
//! of light where the laser starts.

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

pub fn prism(mode: [f32; 4]) -> Model {
    let mut m = Parts::default();

    // The hollow crystal.
    let axis = Frame::facing([0.0, 9.6, -6.6], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]);
    let rings = [
        vec![axis.point([0.0, 0.0, -4.0])],
        corners(&axis, 6, 4.0, 4.3, 30.0),
        vec![axis.point([0.0, 0.0, 6.6])],
    ];
    m.add_cut(Solid::crystal(&rings, 0.12), |p, bevel| {
        let t = (-p[2] - 3.0) / 12.0;
        if bevel { (clear(mode, 0.8), 0.9) } else { (clear(mix(hex(0xFFB37A), hex(0xFFF0DA), t), 0.08), 0.1) }
    });
    m.add_loaded(|m| spark(m, &Frame::facing([0.0, 9.6, -6.9], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]), 4.8));

    // The splinters: angle around the axis (90 is up), distance and depth of the wide-open end,
    // depth of the end that closes in, width.
    for (angle, away, back, ahead, wide) in [
        (82.0f32, 7.0, -8.6, -18.6, 1.9),
        (14.0, 6.4, -9.4, -17.6, 1.7),
        (-52.0, 5.6, -10.4, -17.0, 1.35),
        (-128.0, 5.6, -9.6, -17.8, 1.5),
        (164.0, 6.4, -10.0, -17.0, 1.6),
        (122.0, 6.2, -11.0, -16.4, 1.1),
    ] {
        let around = |angle: f32, r: f32, z: f32| {
            let (s, c) = angle.to_radians().sin_cos();
            [r * c, 9.6 + r * s, z]
        };
        let (from, to) = (around(angle, away, back), around(angle + 26.0, 1.5, ahead));
        // Hot at the top, red below, as in a flame.
        let tint = fire((from[1] - 3.5) / 13.0);
        m.add_cut(splinter(from, to, solid::sub(from, [0.0, 9.6, back]), wide, 0.36), |_, bevel| {
            if bevel { (clear(mix(tint, hex(0xFFF0D8), 0.4), 0.75), 0.7) } else { (clear(tint, 0.4), 0.55) }
        });
    }

    // The picture's pane, with two corners cut off, and a splinter of the same glass for the name.
    let face = Frame::facing([0.0, 13.2, -1.6], [0.0, 0.53, 0.848], [0.0, 1.0, 0.0]);
    let pane = [[-6.6, -4.6], [5.0, -4.6], [6.6, -3.0], [6.6, 4.6], [-5.0, 4.6], [-6.6, 3.0]];
    m.add_cut(Solid::pane(&pane, 0.44, 0.13).placed(&face), smoked(mode, PICTURE_GLASS));
    let picture = screen(&face.shift([0.0, 0.0, 0.22]), [5.5, 3.7]);
    let below = face.shift([0.0, -6.3, 0.4]);
    let slip = [[-5.6, -1.1], [4.9, -1.1], [5.6, 1.1], [-4.9, 1.1]];
    m.add_cut(Solid::pane(&slip, 0.44, 0.13).placed(&below), smoked(mode, NAME_GLASS));
    let name = screen(&below.shift([0.0, 0.0, 0.22]), [4.6, 0.8]);

    // The grip: a six-sided rod with the mode colour as a filament in it.
    let rod = Frame::facing([0.0; 3], [0.0, 0.94, -0.34], [0.0, 0.0, 1.0]);
    let at = |h: f32, w: f32, d: f32| corners(&rod.shift([0.0, 0.0, h]), 6, w, d, 0.0);
    let rings = [vec![rod.point([0.0, 0.0, -8.4])], at(-5.2, 1.8, 2.15), at(4.4, 1.6, 1.9), vec![rod.point([0.0, 0.0, 6.2])]];
    m.add_cut(Solid::crystal(&rings, 0.15), |_, bevel| {
        if bevel { (clear(hex(0xFFC890), 0.6), 0.5) } else { (clear(hex(0x6A3A48), 0.4), 0.0) }
    });
    let line = [-6.4f32, -3.0, 0.0, 3.0, 5.0].map(|h| {
        let p = rod.point([0.0, 0.0, h]);
        [p[0], p[1], p[2], 0.3, 0.3]
    });
    m.add(Solid::sweep(&line, [1.0, 0.0, 0.0], 12, false), light(mode));

    // The grain of light they close in on.
    let tip = axis.point([0.0, 0.0, 13.0]);
    m.add(Solid::ball([0.45, 0.45, 0.8], 14).placed(&Frame { at: tip, ..axis }), light(hex(0xFFF0D0)));

    m.finish(axis.point([0.0, 0.0, 13.8]), picture, name)
}
