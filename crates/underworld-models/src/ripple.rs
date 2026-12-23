//! Ripple: a clear drop with the loaded file inside, sending out rings that get smaller towards
//! the front, like waves run backwards. The laser starts in the smallest one.

use crate::solid::{Frame, Solid};
use crate::*;

pub fn ripple(mode: [f32; 4]) -> Model {
    let mut m = Parts::default();
    let ice = hex(0xDCE6F2);

    // The drop.
    let axis = Frame::facing([0.0, 9.4, -7.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]);
    m.add(Solid::ball([3.7, 3.7, 3.9], 32).placed(&axis), |p, _| {
        (clear(mix(hex(0xFF9A4A), ice, (p[1] - 6.0) / 6.0), 0.1), 0.1)
    });
    m.add_loaded(|m| spark(m, &Frame::facing([0.0, 9.5, -7.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]), 4.2));

    // The rings of glass, each with a thread of light in it. The first leans like the picture's
    // pane, and each one after it stands up a little straighter.
    for (z, r, thick, lean) in [(1.6, 5.2, 0.62, 30.0f32), (5.4, 4.0, 0.52, 18.0), (8.5, 2.9, 0.43, 8.0), (11.0, 1.9, 0.34, 0.0)] {
        let (s, c) = lean.to_radians().sin_cos();
        let f = Frame::facing(axis.point([0.0, 0.0, z]), [0.0, -s, -c], [0.0, 1.0, 0.0]);
        m.add(Solid::ring(r, thick, 48, 12).placed(&f), |_, _| (clear(ice, 0.14), 0.1));
        m.add(Solid::ring(r, 0.12, 44, 6).placed(&f), light(mode));
    }
    let last = axis.shift([0.0, 0.0, 12.6]);
    m.add(Solid::ball([0.6; 3], 20).placed(&last), light(hex(0xFFE9C0)));

    // The picture's pane and the name's pill.
    let face = Frame::facing([0.0, 13.4, -0.6], [0.0, 0.53, 0.848], [0.0, 1.0, 0.0]);
    m.add(Solid::slab([6.7, 4.8], 1.9, 0.5, 0.24).placed(&face), smoked(mode, PICTURE_GLASS));
    let picture = screen(&face.shift([0.0, 0.0, 0.25]), [5.8, 3.9]);
    let below = face.shift([0.0, -6.4, 0.3]);
    m.add(Solid::slab([5.3, 1.15], 1.14, 0.5, 0.24).placed(&below), smoked(mode, NAME_GLASS));
    let name = screen(&below.shift([0.0, 0.0, 0.25]), [4.4, 0.75]);

    // The grip: a long pebble that hangs under the drop.
    let rod = Frame::facing([0.0, -0.6, 0.2], [0.0, 0.94, -0.34], [0.0, 0.0, 1.0]);
    m.add(Solid::ball([1.95, 2.35, 6.8], 30).placed(&rod), |_, _| (clear(ice, 0.16), 0.05));
    let thread = [-5.4, 0.0, 5.4].map(|h| {
        let p = rod.point([0.0, 0.0, h]);
        [p[0], p[1], p[2], 0.26, 0.26]
    });
    m.add(Solid::sweep(&thread, [1.0, 0.0, 0.0], 12, false), light(mode));

    m.finish(last.point([0.0, 0.0, 0.6]), picture, name)
}
