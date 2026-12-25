//! The photo printer, a small machine of dark blocks with glowing edges. On top four bays with a
//! glass cartridge each, one for every input. In front on the left the controls, on the right a
//! window behind which the picture develops, with a bolt beside it that shoots the picture out
//! through the slot on the right side, and a glass tube that fills as the work goes on. Below hang
//! the menu button and the ring of the output.
//!
//! It is made of parts that the host puts together, because some of them move, and because a part
//! has one colour: what lights up, or goes dark, is another part in the same place. The origin is
//! the middle of the body, the front faces +Z. What is written on it is the host's.

use crate::solid::{Frame, Solid};
use crate::*;

pub struct PhotoPrinter {
    /// `loaded`: the light around the slot, for when a picture leaves. `muzzle`: the slot.
    pub body: Model,
    /// The same while the machine isn't set up.
    pub dark: Model,
    /// Its middle is the origin; see [`BOLT`]. `loaded`: it is under tension.
    pub bolt: Model,
    /// The light in the tube, full. Its left end is the origin; it runs along +X. See [`TUBE`].
    pub light: Model,
    /// The cartridge of a filled bay; the same while it stands up out of the bay; the low plate of
    /// an empty one, and that when it is what the machine needs. The origin of all is the middle of
    /// the bay, [`BAYS`].
    pub full: Model,
    pub raised: Model,
    pub empty: Model,
    pub wanted: Model,
    /// A node, flat around +Y: idle, lit, and where a wire doesn't go; and the light in one that is
    /// connected.
    pub ring: Model,
    pub ring_lit: Model,
    pub ring_dim: Model,
    pub filled: Model,
    /// A thin line of light from the origin to 1 m along +X.
    pub line: Model,
}

/// Half the size of the body without what stands on it and hangs below it, m, and how far its front
/// is ahead of the middle.
pub const HALF: [f32; 2] = [0.1065, 0.064];
pub const FRONT: f32 = 0.05;
/// The lower end of what hangs below, m.
pub const LOW: f32 = -0.096;
/// The bays: the x of the first and from one to the next, the height that their parts start from,
/// and half the size of one, m.
pub const BAYS: [f32; 3] = [-0.073, 0.047, 0.054];
pub const BAY_HALF: f32 = 0.0215;
/// The front of a cartridge, and of a plate, m; and the middle and half the size of what is written
/// there, from the origin of the part.
pub const CARTRIDGE_FRONT: f32 = 0.0088;
pub const CARTRIDGE: ([f32; 2], [f32; 2]) = ([0.0, 0.022], [0.0185, 0.026]);
pub const PLATE: ([f32; 2], [f32; 2]) = ([0.0, 0.0142], [0.0185, 0.0115]);
/// Where the ring is, from the origin of the part: of a cartridge, and of a plate.
pub const NECK: [f32; 2] = [-0.005, 0.0508];
pub const PLATE_NECK: [f32; 2] = [0.0, 0.0282];
/// How far a chosen cartridge comes up, m.
pub const LIFT: f32 = 0.024;
/// The controls: the middle and half the size, m, their faces all at [`FRONT`].
pub const COUNT: ([f32; 2], [f32; 2]) = ([-0.063, 0.0275], [0.021, 0.0105]);
pub const PRINT: ([f32; 2], f32) = ([-0.063, -0.017], 0.0205);
pub const MENU: ([f32; 2], f32) = ([-0.063, -0.082], 0.015);
/// The middle of the window's room and half its inner size, m.
pub const WINDOW: ([f32; 3], [f32; 2]) = ([0.036, -0.004, 0.006], [0.042, 0.042]);
/// The bolt: at rest, pulled back, and slammed forward (x), then its y and z, m.
pub const BOLT: ([f32; 3], [f32; 2]) = ([-0.0135, -0.0175, 0.068], [-0.004, 0.006]);
/// Where the tube's light starts, and its full length, m.
pub const TUBE: ([f32; 3], f32) = ([-0.019, -0.0575, 0.0435], 0.098);
/// The output's ring, before its arm, m.
pub const OUTPUT: [f32; 3] = [0.062, -0.0835, 0.0135];

const SHELL: u32 = 0x1B2330;
const DEEP: u32 = 0x0B0F16;
const GREY: u32 = 0x3A4656;
const GLASS: u32 = 0x1B4A5C;
const AMBER: u32 = 0xFFB86B;
const WHITE: u32 = 0xFFFFFF;
/// The middle of the window, cm.
const MID: f32 = -0.4;
/// The block and the frame of the window from the side: z and y, cm.
const SIDE: [[f32; 2]; 8] = [[4.0, -5.2], [3.0, -6.4], [-4.0, -6.4], [-5.0, -5.2], [-5.0, 3.8], [-3.2, 5.4], [2.6, 5.4], [4.0, 4.2]];

/// An outline drawn out along an axis (0 is x and so on); it gives the two others in their order,
/// but for x: z and y.
fn prism(outline: &[[f32; 2]], axis: usize, from: f32, to: f32, bevel: f32) -> Solid {
    let ring = |t: f32| -> Vec<V3> {
        outline
            .iter()
            .map(|&[a, b]| match axis {
                0 => [t, b, a],
                1 => [a, t, b],
                _ => [a, b, t],
            })
            .collect()
    };
    Solid::crystal(&[ring(from), ring(to)], bevel)
}

fn rect(at: [f32; 2], half: [f32; 2]) -> Vec<[f32; 2]> {
    [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]].map(|[x, y]: [f32; 2]| [at[0] + x * half[0], at[1] + y * half[1]]).into()
}

/// A rectangle with its corners cut off.
fn cut(at: [f32; 2], half: [f32; 2], c: f32) -> Vec<[f32; 2]> {
    let [w, h] = half;
    [[w - c, -h], [w, c - h], [w, h - c], [w - c, h], [c - w, h], [-w, h - c], [-w, c - h], [c - w, -h]].map(|[x, y]| [at[0] + x, at[1] + y]).into()
}

/// A frame around x between two outlines like [`cut`]s, with bevelled outer edges.
fn frame(outer: [f32; 2], inner: [f32; 2], corners: [f32; 2], at: [f32; 2], x: [f32; 2], bevel: f32) -> Solid {
    let ring = |half: [f32; 2], c: f32, x: f32| cut(at, half, c).into_iter().map(|[z, y]| [x, y, z]).collect::<Vec<V3>>();
    let less = outer.map(|h| h - bevel);
    let [c, d] = corners;
    Solid::band(
        &[ring(less, c, x[0]), ring(outer, c, x[0] + bevel), ring(outer, c, x[1] - bevel), ring(less, c, x[1]), ring(inner, d, x[1]), ring(inner, d, x[0])],
        &[true, false, true, false, false, false],
    )
}

/// A ring lying flat around the y axis.
fn hoop(radius: f32, thick: f32, y: f32) -> Solid {
    let circle = |r: f32, y: f32| (0..28).map(|i| (i as f32 / 28.0 * std::f32::consts::TAU).sin_cos()).map(|(s, c)| [r * c, y, r * s]).collect::<Vec<V3>>();
    let loops: Vec<_> = (0..8).map(|k| (k as f32 / 8.0 * std::f32::consts::TAU).sin_cos()).map(|(s, c)| circle(radius + thick * c, y + thick * s)).collect();
    Solid::band(&loops, &[false; 8])
}

/// A round key with a rounded front edge, its front at `z`.
fn key(at: [f32; 2], radius: f32, z: f32, depth: f32, sides: usize) -> Solid {
    let b = 0.18f32.min(depth * 0.4);
    let profile = [(0.0, z - depth), (radius, z - depth), (radius, z - b), (radius - b * 0.3, z - b * 0.3), (radius - b, z), (0.0, z)];
    let mut s = Solid::lathe(&profile, sides);
    s.points.iter_mut().for_each(|p| *p = [p[0] + at[0], p[1] + at[1], p[2]]);
    s
}

/// A tube along x with flat ends.
fn rod(from: f32, to: f32, y: f32, z: f32, radius: f32, sides: usize) -> Solid {
    let f = Frame::facing([0.0, y, z], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    Solid::lathe(&[(0.0, from), (radius, from), (radius, to), (0.0, to)], sides).placed(&f)
}

/// Dark, with light in its edges.
fn shell(edge: [f32; 4], glow: f32) -> impl Fn(V3, bool) -> Look {
    move |_, bevel| if bevel { (mix(hex(SHELL), edge, 0.7), glow) } else { (hex(SHELL), 0.05) }
}

fn plain(rgb: u32) -> impl Fn(V3, bool) -> Look {
    move |_, _| (hex(rgb), 0.05)
}

fn nothing() -> Screen {
    screen(&Frame::facing([0.0; 3], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]), [1.0, 1.0])
}

fn done(m: Parts) -> Model {
    m.finish([0.0; 3], nothing(), nothing())
}

fn cm(v: f32) -> f32 {
    v * 100.0
}

fn body(accent: [f32; 4], on: bool) -> Model {
    let dim = hex(0x1C5C70);
    let pale = mix(accent, hex(WHITE), 0.6);
    let seam = if on { accent } else { mix(hex(DEEP), dim, 0.6) };
    let edge = || shell(if on { accent } else { dim }, if on { 0.62 } else { 0.25 });
    let front = cm(FRONT);
    let mut m = Parts::default();

    // The block of the controls, with a plate of light at its end.
    m.add_cut(prism(&SIDE, 0, -10.1, -2.5, 0.22), edge());
    m.add_cut(prism(&SIDE.map(|p| p.map(|v| v * 0.86)), 0, -10.3, -9.9, 0.08), light(seam));
    m.add_cut(prism(&SIDE.map(|p| p.map(|v| v * 0.8)), 0, -10.6, -10.2, 0.1), edge());
    // Around the window: sill, lintel and back.
    let (from, to) = (-2.45, 8.45);
    m.add_cut(prism(&[[4.0, -5.2], [3.0, -6.4], [-4.0, -6.4], [-5.0, -5.2], [-5.0, -4.9], [4.0, -4.9]], 0, from, to, 0.1), edge());
    m.add_cut(prism(&[[4.0, 4.1], [-5.0, 4.1], [-3.2, 5.4], [2.6, 5.4]], 0, from, to, 0.1), edge());
    m.add_cut(prism(&rect([-3.7, -0.4], [1.3, 4.5]), 0, from, to, 0.05), plain(0x121821));
    for y in [-4.82, 4.02] {
        m.add_cut(prism(&rect([2.6, y], [0.09, 0.08]), 0, from + 0.1, to - 0.1, 0.02), light(seam));
    }
    for y in [-3.0, -0.4, 2.2] {
        m.add_cut(prism(&rect([-2.36, y], [0.06, 0.05]), 0, from + 0.1, to - 0.1, 0.015), light(mix(hex(DEEP), dim, if on { 0.8 } else { 0.35 })));
    }
    // The collar around the slot, and the light in that.
    let middle = [0.6, MID];
    m.add_cut(frame([5.3, 6.45], [1.35, 4.8], [1.6, 0.45], middle, [8.35, 10.65], 0.22), edge());
    for y in [-3.4, -0.4, 2.6] {
        m.add_cut(prism(&rect([9.5, y], [0.22, 0.75]), 2, 5.8, 5.98, 0.05), light(seam));
    }
    let slot = |x: f32| frame([1.75, 5.2], [1.37, 4.82], [0.6, 0.45], middle, [10.5, x], 0.05);
    m.add_cut(slot(10.72), light(seam));
    m.add_loaded(|m| m.add_cut(slot(10.85), light(pale)));

    // The tube's caps; and the glass, which is drawn after everything solid.
    let ([x, y, z], long) = (TUBE.0.map(cm), cm(TUBE.1));
    for [a, b] in [[x - 0.5, x + 0.15], [x + long - 0.15, x + long + 0.5]] {
        m.add(rod(a, b, y, z, 0.92, 20), plain(GREY));
    }
    m.add(rod(x + 0.1, x + long - 0.1, y, z, 0.72, 24), move |_, _| (clear(hex(0xA8E6F8), 0.12), 0.1));
    m.add_cut(prism(&rect([(from + to) * 0.5, MID], [5.42, 4.42]), 2, 3.55, 3.75, 0.05), move |_, bevel| if bevel { (clear(seam, 0.5), 0.6) } else { (clear(hex(0xA8E6F8), 0.03), 0.3) });

    // The controls. Their faces are at one depth, where the host writes on them.
    let ([cx, cy], [w, h]) = (COUNT.0.map(cm), COUNT.1.map(cm));
    let round = if on { light(accent) } else { light(hex(AMBER)) };
    m.add_cut(prism(&cut([cx, cy], [w + 0.2, h + 0.2], 0.5), 2, 3.8, front - 0.3, 0.08), round);
    m.add_cut(prism(&cut([cx, cy], [w, h], 0.4), 2, 4.2, front - 0.05, 0.08), plain(DEEP));
    let ([px, py], r) = (PRINT.0.map(cm), cm(PRINT.1));
    m.add(key([px, py], r + 0.4, 4.3, 0.5, 36), plain(DEEP));
    m.add(key([px, py], r + 0.12, 4.65, 0.5, 36), light(seam));
    m.add(key([px, py], r, front - 0.05, 0.8, 36), plain(if on { 0x2B5264 } else { 0x202832 }));
    // The menu button hangs from the block, away from the others.
    let ([mx, my], r) = (MENU.0.map(cm), cm(MENU.1));
    m.add_cut(prism(&[[mx - 1.5, -6.2], [mx - 0.9, my], [mx + 0.9, my], [mx + 1.5, -6.2]], 2, 1.6, 3.9, 0.12), edge());
    m.add(key([mx, my], r - 0.1, front - 0.35, 1.2, 32), light(seam));
    m.add(key([mx, my], r - 0.28, front - 0.05, 0.6, 32), plain(0x202A38));
    // The arm of the output's ring.
    let [ox, oy, _] = OUTPUT.map(cm);
    m.add_cut(prism(&[[ox - 1.6, -6.2], [ox - 1.05, oy + 0.2], [ox + 1.05, oy + 0.2], [ox + 1.6, -6.2]], 2, -1.1, 1.1, 0.12), edge());

    // The bays.
    for i in 0..4 {
        let x = cm(BAYS[0] + BAYS[1] * i as f32);
        m.add_cut(prism(&cut([x, 0.0], [2.15, 1.35], 0.35), 1, 5.3, 5.8, 0.1), shell(if on { accent } else { dim }, if on { 0.5 } else { 0.2 }));
    }
    m.finish([10.7, MID, 0.6], nothing(), nothing())
}

/// The cartridge: glass with one corner cut off, a thread of light in it and three seams, and the
/// neck of its ring.
fn cartridge(edge: [f32; 4], fill: f32) -> Model {
    let mut m = Parts::default();
    let outline = [[-1.85, -0.4], [1.85, -0.4], [1.85, 3.7], [0.95, 4.8], [-1.85, 4.8]];
    m.add_cut(prism(&outline, 2, -0.8, 0.8, 0.13), move |_, bevel| {
        if bevel { (clear(edge, 0.95), 0.95) } else { (clear(mix(hex(GLASS), edge, fill), 0.6), 0.45) }
    });
    for y in [2.3, 2.6, 2.9] {
        m.add_cut(prism(&rect([1.42, y], [0.3, 0.05]), 2, -0.86, 0.86, 0.015), light(edge));
    }
    let f = Frame::facing([cm(NECK[0]), 4.75, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]);
    m.add(Solid::lathe(&[(0.0, 0.0), (0.8, 0.0), (0.8, 0.3), (0.0, 0.3)], 24).placed(&f), plain(GREY));
    done(m)
}

fn plate(edge: [f32; 4], glow: f32, alpha: f32) -> Model {
    let mut m = Parts::default();
    let ([x, y], [w, h]) = (PLATE.0.map(cm), PLATE.1.map(cm));
    m.add_cut(prism(&cut([x, y], [w, h], 0.35), 2, 0.3, 0.8, 0.09), move |_, bevel| {
        if bevel { (clear(edge, 0.9), glow) } else { (clear(mix(hex(GLASS), edge, 0.2), alpha), 0.4) }
    });
    done(m)
}

fn one(solid: Solid, color: [f32; 4]) -> Model {
    let mut m = Parts::default();
    m.add(solid, light(color));
    done(m)
}

pub fn photo_printer(accent: [f32; 4]) -> PhotoPrinter {
    let (dim, amber) = (hex(0x1C5C70), hex(AMBER));
    let pale = mix(accent, hex(WHITE), 0.6);

    let mut m = Parts::default();
    m.add_cut(prism(&rect([0.0, 0.0], [0.95, 4.0]), 0, -0.5, 0.5, 0.14), move |_, bevel| if bevel { (accent, 0.8) } else { (hex(GREY), 0.05) });
    m.add_loaded(|m| m.add_cut(prism(&rect([0.0, 0.0], [1.02, 4.07]), 0, 0.2, 0.62, 0.1), light(pale)));
    // Its spring rods run back into the block.
    for y in [-2.1, 2.1] {
        m.add(rod(-8.6, -0.4, y, 0.0, 0.3, 14), plain(GREY));
    }
    let bolt = done(m);

    let long = cm(TUBE.1);
    let mut m = Parts::default();
    m.add(rod(0.0, long, 0.0, 0.0, 0.47, 18), move |p, _| (mix(accent, pale, p[0] / long), 1.0));
    let light = done(m);

    let f = Frame::facing([0.0; 3], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]);
    PhotoPrinter {
        body: body(accent, true),
        dark: body(accent, false),
        bolt,
        light,
        full: cartridge(accent, 0.0),
        raised: cartridge(pale, 0.12),
        empty: plate(mix(dim, accent, 0.25), 0.7, 0.3),
        wanted: plate(amber, 1.0, 0.45),
        ring: one(hoop(0.66, 0.13, 0.0), accent),
        ring_lit: one(hoop(0.8, 0.2, 0.0), pale),
        ring_dim: one(hoop(0.66, 0.1, 0.0), mix(hex(DEEP), dim, 0.7)),
        filled: one(Solid::lathe(&[(0.0, -0.05), (0.48, -0.05), (0.48, 0.05), (0.0, 0.05)], 20).placed(&f), accent),
        line: one(rod(0.0, 100.0, 0.0, 0.0, 0.07, 8), accent),
    }
}

impl PhotoPrinter {
    /// All parts, in an order that the host counts on.
    pub fn parts(&self) -> [&Model; 13] {
        [&self.body, &self.dark, &self.bolt, &self.light, &self.full, &self.raised, &self.empty, &self.wanted, &self.ring, &self.ring_lit, &self.ring_dim, &self.filled, &self.line]
    }
}

#[cfg(test)]
pub(crate) fn size(m: &Model, k: usize) -> [f32; 2] {
    let v = m.vertices.iter().map(|v| v.pos[k]);
    [v.clone().fold(f32::MAX, f32::min), v.fold(f32::MIN, f32::max)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parts_fit_where_they_are_said_to_be() {
        let p = photo_printer([0.1, 0.6, 0.8, 1.0]);
        for b in [&p.body, &p.dark] {
            let [x, y, z] = [0, 1, 2].map(|k| size(b, k));
            assert!((x[1] - x[0] - 0.21).abs() < 0.01 && z[1] - z[0] < 0.115, "{x:?} {z:?}");
            assert!((y[0] - LOW).abs() < 0.002 && y[1] < 0.062, "{y:?}");
            assert!((x[0] + HALF[0]).abs() < 0.002 && (x[1] - HALF[0]).abs() < 0.003);
        }
        // With a cartridge it is as high as in the design.
        let high = BAYS[2] + NECK[1] - LOW;
        assert!((0.19..0.21).contains(&high), "{high}");
        // Nothing solid of the machine stands before what is written on it.
        let (at, half) = (COUNT.0, COUNT.1);
        let before = |b: &Model, at: [f32; 2], half: [f32; 2]| b.vertices.iter().filter(|v| (v.pos[0] - at[0]).abs() < half[0] && (v.pos[1] - at[1]).abs() < half[1]).any(|v| v.pos[2] > FRONT);
        assert!(!before(&p.body, at, half) && !before(&p.body, PRINT.0, [PRINT.1; 2]) && !before(&p.body, MENU.0, [MENU.1; 2]));
        for (m, front) in [(&p.full, CARTRIDGE_FRONT), (&p.raised, CARTRIDGE_FRONT), (&p.empty, CARTRIDGE_FRONT)] {
            assert!(size(m, 2)[1] < front && size(m, 0)[1] <= BAY_HALF);
        }
        // The buttons are well apart, and the bays do not touch.
        assert!((PRINT.0[1] - PRINT.1) - (MENU.0[1] + MENU.1) > 0.025 && BAYS[1] > 2.0 * BAY_HALF);
        // The light ends within the tube, and the bolt passes the window but not the collar.
        assert!(TUBE.0[0] + TUBE.1 < 0.0845 && (size(&p.light, 0)[1] - TUBE.1).abs() < 1e-4);
        assert!(BOLT.0[2] + 0.007 < 0.0835 && WINDOW.0[0] + WINDOW.1[0] < 0.0845);
    }

    #[test]
    fn together_they_are_light_enough_for_every_frame() {
        let p = photo_printer([0.1, 0.6, 0.8, 1.0]);
        let count = |m: &Model| m.indices.len() / 3;
        let all = count(&p.body) + count(&p.bolt) + count(&p.light) + 4 * count(&p.full) + 5 * (count(&p.ring) + count(&p.filled));
        assert!((4_000..14_000).contains(&all), "{all} triangles");
        assert!(!p.body.loaded.is_empty() && !p.bolt.loaded.is_empty());
        let red = |m: &Model| m.vertices.iter().any(|v| v.emissive > 0.5 && v.color[0] > v.color[2]);
        assert!(red(&p.dark) && red(&p.wanted) && !red(&p.body) && !red(&p.empty), "amber only where something is missing");
    }
}
