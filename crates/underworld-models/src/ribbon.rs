//! Ribbon: one band of glass that runs under the hand, up in front of the knuckles, over
//! the loaded file and, turning on its edge, off to a point at the front. Its edges are lines of light.

use crate::solid::{Frame, Solid, cross, curve, sub, unit};
use crate::*;

pub fn ribbon(mode: [f32; 4]) -> Model {
    let mut m = Parts::default();

    // x, y, z, half width, half thickness, and how far the band is rolled over, in degrees.
    let band = curve(
        &[
            [1.6, -7.2, 4.6, 0.3, 0.1, 50.0],
            [0.8, -8.4, 0.2, 1.6, 0.26, 25.0],
            [0.0, -6.0, -6.0, 2.4, 0.3, 0.0],
            [0.0, 0.5, -8.8, 2.7, 0.32, -8.0],
            [0.0, 6.5, -6.0, 2.9, 0.32, 0.0],
            [0.0, 11.0, -3.8, 3.0, 0.32, 0.0],
            [0.0, 14.8, -6.6, 2.9, 0.32, 8.0],
            [0.0, 14.0, -11.4, 2.5, 0.3, 28.0],
            [0.0, 10.8, -15.6, 1.8, 0.24, 62.0],
            [0.0, 9.3, -19.6, 0.14, 0.08, 90.0],
        ],
        8,
    );
    let n = band.len();
    let at = |i: usize| [band[i][0], band[i][1], band[i][2]];
    let across = |i: usize| {
        let t = unit(sub(at((i + 1).min(n - 1)), at(i.saturating_sub(1))));
        let (s, c) = band[i][5].to_radians().sin_cos();
        let x = [1.0, 0.0, 0.0];
        add(scale(x, c), scale(unit(cross(t, x)), s))
    };
    let path: Vec<[f32; 5]> = band.iter().map(|b| [b[0], b[1], b[2], b[4], b[3]]).collect();
    m.add(Solid::sweep_turning(&path, &across, 20, false), |p, _| {
        let t = (p[1] + 8.0) / 20.0 + (-p[2] - 8.0).max(0.0) / 26.0;
        (clear(mix(hex(0xD0203A), hex(0xFF9A3C), t), 0.28), 0.4)
    });
    for s in [1.0f32, -1.0] {
        let edge: Vec<[f32; 5]> = (0..n)
            .map(|i| {
                let p = add(at(i), scale(across(i), s * band[i][3]));
                [p[0], p[1], p[2], 0.14, 0.14]
            })
            .collect();
        m.add(Solid::sweep_turning(&edge, &across, 8, false), light(mode));
    }
    m.add_loaded(|m| spark(m, &Frame::facing([0.0, 10.4, -8.6], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]), 4.4));

    let face = Frame::facing([0.0, 13.6, -0.8], [0.0, 0.53, 0.848], [0.0, 1.0, 0.0]);
    m.add(Solid::slab([7.0, 4.5], 1.2, 0.5, 0.24).placed(&face), smoked(mode, PICTURE_GLASS));
    let picture = screen(&face.shift([0.0, 0.0, 0.25]), [6.3, 3.8]);
    let below = face.shift([0.0, -6.0, 0.5]);
    m.add(Solid::slab([5.4, 1.1], 0.7, 0.5, 0.24).placed(&below), smoked(mode, NAME_GLASS));
    let name = screen(&below.shift([0.0, 0.0, 0.25]), [4.7, 0.75]);

    // The grip hangs free in the ribbon's bend.
    let rod = Frame::facing([0.0, -0.4, 0.1], [0.0, 0.94, -0.34], [0.0, 0.0, 1.0]);
    m.add(Solid::ball([1.9, 2.3, 6.2], 30).placed(&rod), |p, _| {
        (clear(mix(hex(0x9A1F3A), hex(0xFF8A3A), (p[1] + 6.0) / 11.0), 0.36), 0.15)
    });

    let tip = [0.0, 9.25, -20.3];
    m.add(Solid::ball([0.5; 3], 16).placed(&Frame { at: tip, ..face }), light(hex(0xFFF0D0)));

    m.finish([0.0, 9.25, -20.8], picture, name)
}
