//! The photo printer: a flat dark body behind its control sheet, and on top a hood with the slot
//! that pictures come out of, a glass tube that fills as the work goes on, a glass plate that the
//! picture rises along, and a small glass flag for a number.
//!
//! It is made of parts that the host puts together, because the control sheet is not always equally
//! high: the body is stretched to it, the hood sits on its upper edge, and the light in the tube is
//! stretched to how far the work is.

use crate::solid::{Frame, Solid};
use crate::*;

pub struct PhotoPrinter {
    /// The front is at zero and faces +Z, the middle of the sheet is the origin. For a sheet of the
    /// size [`SHEET`], in m; `loaded` is empty.
    pub body: Model,
    /// The origin is the middle of the sheet's upper edge. `muzzle`: the slot. `name_screen`: the
    /// flag. `loaded`: the slot's light, for when it works.
    pub hood: Model,
    /// The light in the tube, full. Its left end is the origin; it runs along +X.
    pub light: Model,
    /// Where the light goes, from the origin of the hood, and its full length, m.
    pub tube: ([f32; 3], f32),
    /// How far the hood stands above the sheet, m.
    pub rise: f32,
}

/// Half the size of the sheet that the body is made for, m.
pub const SHEET: [f32; 2] = [0.106, 0.086];

const SHELL: u32 = 0x1B2330;
const DEEP: u32 = 0x0B0F16;
/// Where the middle of the slot is, cm: sideways, up, back.
const SLOT: V3 = [-1.6, 1.95, -3.3];
/// The tube: how far to either side, height and depth, cm.
const TUBE: [f32; 3] = [8.6, 1.0, 0.1];
const RADIUS: f32 = 0.62;

fn shell(edge: [f32; 4]) -> impl Fn(V3, bool) -> Look {
    move |_, bevel| if bevel { (mix(hex(SHELL), edge, 0.16), 0.2) } else { (hex(SHELL), 0.05) }
}

/// A tube along x.
fn along(from: f32, to: f32, y: f32, z: f32, radius: f32, sides: usize) -> Solid {
    Solid::sweep(&[[from, y, z, radius, radius], [(from + to) * 0.5, y, z, radius, radius], [to, y, z, radius, radius]], [0.0, 1.0, 0.0], sides)
}

fn nothing() -> Screen {
    screen(&Frame::facing([0.0; 3], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]), [1.0, 1.0])
}

pub fn photo_printer(accent: [f32; 4]) -> PhotoPrinter {
    let front = |at: V3| Frame::facing(at, [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]);
    let up = |at: V3| Frame::facing(at, [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]);
    let pale = mix(accent, hex(0xFFFFFF), 0.6);
    let (w, h) = (SHEET[0] * 100.0, SHEET[1] * 100.0);

    let mut m = Parts::default();
    m.add(Solid::slab([w + 0.5, h + 0.5], 1.5, 2.4, 0.45).placed(&front([0.0, 0.0, -2.2])), shell(accent));
    // A seam of light all around, and a deeper, smaller part behind it.
    m.add(Solid::slab([w + 0.1, h + 0.1], 1.4, 0.3, 0.1).placed(&front([0.0, 0.0, -3.56])), light(accent));
    m.add(Solid::slab([w + 0.4, h + 0.4], 1.5, 1.8, 0.6).placed(&front([0.0, 0.0, -4.6])), shell(accent));
    // Glass around the front, like the edge of a screen.
    m.add(Solid::slab([w + 0.95, h + 0.95], 1.9, 0.5, 0.2).placed(&front([0.0, 0.0, -1.7])), move |_, bevel| {
        if bevel { (clear(pale, 0.5), 0.5) } else { (clear(accent, 0.12), 0.2) }
    });
    let body = m.finish([0.0; 3], nothing(), nothing());

    let mut m = Parts::default();
    m.add(Solid::slab([w - 0.2, 2.5], 1.7, 1.7, 0.5).placed(&up([0.0, 1.0, -3.0])), shell(accent));
    // The slot: a dark lip, and the light in it.
    m.add(Solid::slab([7.2, 0.62], 0.55, 0.24, 0.1).placed(&up([SLOT[0], SLOT[1] - 0.04, SLOT[2]])), |_, _| (hex(DEEP), 0.0));
    m.add_loaded(|m| m.add(Solid::slab([6.7, 0.24], 0.22, 0.1, 0.04).placed(&up([SLOT[0], SLOT[1] + 0.14, SLOT[2]])), light(pale)));
    // The plate that pictures rise along leans back.
    let (s, c) = 14f32.to_radians().sin_cos();
    let plate = Frame::facing([SLOT[0], SLOT[1] + 1.95, SLOT[2] - 1.35], [0.0, s, c], [0.0, 1.0, 0.0]);
    m.add(Solid::slab([7.0, 2.1], 0.9, 0.3, 0.12).placed(&plate), move |_, bevel| {
        if bevel { (clear(pale, 0.7), 0.7) } else { (clear(mix(hex(DEEP), accent, 0.12), 0.35), 0.88) }
    });
    // The tube between two caps.
    let [side, y, z] = TUBE;
    for end in [-1.0f32, 1.0] {
        m.add(along(end * (side + 0.1), end * (side + 0.9), y, z, RADIUS + 0.2, 20), |_, _| (mix(hex(SHELL), hex(0xFFFFFF), 0.25), 0.05));
    }
    m.add(along(-side, side, y, z, RADIUS, 24), move |_, _| (clear(pale, 0.14), 0.1));
    // The flag for the number, on a short stem.
    let flag = [w - 2.3, 3.75, -2.6];
    m.add(Solid::sweep(&[[flag[0], 1.7, flag[2], 0.16, 0.16], [flag[0], 2.2, flag[2], 0.16, 0.16], [flag[0], 2.7, flag[2], 0.16, 0.16]], [0.0, 0.0, 1.0], 12), light(accent));
    let flag = front(flag);
    m.add(Solid::slab([1.9, 1.35], 0.55, 0.4, 0.15).placed(&flag), smoked(accent, NAME_GLASS));
    let number = screen(&flag.shift([0.0, 0.0, 0.22]), [1.65, 1.1]);
    let hood = m.finish(SLOT, nothing(), number);

    let mut m = Parts::default();
    let length = side * 2.0 - 0.7;
    m.add(along(0.0, length, 0.0, 0.0, RADIUS * 0.6, 16), move |p, _| (mix(accent, pale, p[0] / length), 1.0));
    let light = m.finish([0.0; 3], nothing(), nothing());

    PhotoPrinter { body, hood, light, tube: (scale([-length * 0.5, y, z], 0.01), length * 0.01), rise: 0.062 }
}
