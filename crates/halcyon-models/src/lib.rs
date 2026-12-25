//! Halcyon's hand tools as 3D models, built from code: the Sort Gun, which holds one file, shows
//! it, and sends it to the folder it points at, and is made of glass; and the body of the photo
//! printer, which has frames of its own ([`photo_printer`]).
//!
//! Metres, +Y up, the tool points towards -Z, the origin is the middle of the grip. Triangles are
//! counter-clockwise from outside and every part is a closed shell.
//!
//! # Drawing
//!
//! 1. The first `solid_indices` indices, with depth writes, culling back faces.
//! 2. The picture, opaque, with depth writes.
//! 3. The remaining indices, the glass: depth test but no depth writes, straight alpha blending
//!    (`src.rgb * src.a + dst.rgb * (1 - src.a)`) in linear light, first with front faces culled,
//!    then with back faces culled. They are ordered for the user's own view, farthest part first.
//! 4. The name, light text blended over its pane.
//!
//! # Shading
//!
//! Everything uses one formula, without refraction or screen-space effects. `rgb`, `a` and `e` are
//! the vertex colour, its opacity and `emissive`; `N` is the unit normal, turned towards the eye
//! for back faces; `V` and `L` point to the eye and the main light, `H = normalize(V + L)`.
//!
//! ```text
//! F     = pow(1 - dot(N, V), 3)                              // Fresnel rim
//! S     = (1 - e) * 0.9 * pow(max(dot(N, H), 0), 90)         // highlight
//! light = 0.30 + 0.70 * max(dot(N, L), 0) + 0.15 * max(N.y, 0)
//! rim   = mix(rgb, vec3(1.0, 0.86, 0.72), 0.45)
//! glass = a < 1 ? 1 : 0.25                                   // solid parts have a weak rim
//! out.rgb = rgb * mix(light, 1, e) + rim * F * glass * (1 - e) + S
//! out.a   = a < 1 ? min(a + (1 - a) * 0.75 * F + S, 1) : 1
//! ```

mod photo_printer;
mod solid;
mod sort_gun;

use solid::{Frame, Solid, V3, add, scale};
use std::ops::Range;

pub use photo_printer::{PhotoPrinter, SHEET as PRINTER_SHEET, photo_printer};
pub use sort_gun::sort_gun;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    /// Linear, not sRGB; the alpha is the opacity (1 = solid) and is not multiplied in.
    pub color: [f32; 4],
    /// 0 for a lit surface; from there up to 1 the colour shines by itself.
    pub emissive: f32,
}

/// A flat place for a picture or text, just above the glass behind it. `right` and `up` are unit
/// vectors as the user sees them; `half` is half the width and height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub center: [f32; 3],
    pub right: [f32; 3],
    pub up: [f32; 3],
    pub half: [f32; 2],
}

pub struct Model {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// How many of the indices, from the first, are solid; the rest are glass.
    pub solid_indices: usize,
    /// Where the laser starts.
    pub muzzle: [f32; 3],
    pub name_screen: Screen,
    pub picture_screen: Screen,
    /// The vertices of the part that says "a file is loaded": hide or dim them while there is none.
    pub loaded: Range<usize>,
}

/// Colour with opacity, and glow.
type Look = ([f32; 4], f32);

/// Collects the parts of a model. Models are written in centimetres.
#[derive(Default)]
struct Parts {
    vertices: Vec<Vertex>,
    solid: Vec<u32>,
    /// Glass parts with their middle's z.
    glass: Vec<(f32, Vec<u32>)>,
    loaded: Range<usize>,
}

impl Parts {
    /// A part with round surfaces. `paint` gives the look by place, and on bevels or off them.
    fn add(&mut self, solid: Solid, paint: impl Fn(V3, bool) -> Look) {
        self.add_creased(solid, 38.0, paint);
    }

    /// A part whose facets all stay flat.
    fn add_cut(&mut self, solid: Solid, paint: impl Fn(V3, bool) -> Look) {
        self.add_creased(solid, 8.0, paint);
    }

    fn add_creased(&mut self, solid: Solid, crease: f32, paint: impl Fn(V3, bool) -> Look) {
        let (points, indices) = solid.shaded(crease);
        let base = self.vertices.len() as u32;
        let (mut z, mut clear) = (0.0, false);
        for &(p, normal, bevel) in &points {
            let (color, emissive) = paint(p, bevel);
            clear |= color[3] < 1.0;
            z += p[2] / points.len() as f32;
            self.vertices.push(Vertex { pos: scale(p, 0.01), normal, color, emissive });
        }
        let indices = indices.into_iter().map(|i| i + base);
        if clear {
            self.glass.push((z, indices.collect()));
        } else {
            self.solid.extend(indices);
        }
    }

    /// Parts that show whether a file is loaded; all of them in one go.
    fn add_loaded(&mut self, build: impl FnOnce(&mut Self)) {
        let start = self.vertices.len();
        build(self);
        self.loaded = start..self.vertices.len();
    }

    fn finish(mut self, muzzle: V3, picture: Screen, name: Screen) -> Model {
        let solid_indices = self.solid.len();
        self.glass.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut indices = self.solid;
        indices.extend(self.glass.into_iter().flat_map(|g| g.1));
        Model {
            vertices: self.vertices,
            indices,
            solid_indices,
            muzzle: scale(muzzle, 0.01),
            name_screen: name,
            picture_screen: picture,
            loaded: self.loaded,
        }
    }
}

/// A screen lying just in front of a surface whose front is at the frame's zero.
fn screen(f: &Frame, half: [f32; 2]) -> Screen {
    Screen {
        center: scale(add(f.at, scale(f.z, 0.06)), 0.01),
        right: f.x,
        up: f.y,
        half: half.map(|h| h * 0.01),
    }
}

/// An sRGB colour as linear, solid.
fn hex(rgb: u32) -> [f32; 4] {
    let f = |shift: u32| {
        let v = (rgb >> shift & 0xFF) as f32 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    [f(16), f(8), f(0), 1.0]
}

/// The same colour at another opacity.
fn clear(c: [f32; 4], alpha: f32) -> [f32; 4] {
    [c[0], c[1], c[2], alpha]
}

fn mix(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let t = t.clamp(0.0, 1.0);
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// Light in one colour.
fn light(c: [f32; 4]) -> impl Fn(V3, bool) -> Look {
    move |_, _| (c, 1.0)
}

/// Glass for behind a screen, lit from its edges in the mode colour. Mostly glowing, so that it
/// stays dark: rim and highlight are weak on it.
fn smoked(mode: [f32; 4], alpha: f32) -> impl Fn(V3, bool) -> Look {
    move |_, bevel| if bevel { (clear(mode, 0.75), 0.85) } else { (clear(hex(0x140E11), alpha), 0.85) }
}

/// Behind the picture, which covers most of it, and behind the name, which has to stand out.
const PICTURE_GLASS: f32 = 0.5;
const NAME_GLASS: f32 = 0.88;

/// The loaded file as a small burning flame, `size` high: a leaning lock and a smaller one beside
/// it, like Halcyon's symbol, from the mode colour up to a pale tip. Seen best along the frame's z.
fn spark(m: &mut Parts, f: &Frame, size: f32, mode: [f32; 4]) {
    // Sideways, up, radius.
    let tall = [[0.0, -0.43, 0.03], [0.0, -0.415, 0.085], [0.0, -0.37, 0.155], [0.0, -0.3, 0.205], [0.0, -0.18, 0.23], [-0.02, 0.0, 0.2], [-0.05, 0.17, 0.12], [0.02, 0.34, 0.06], [0.13, 0.5, 0.006]];
    let small = [[0.12, -0.26, 0.13], [0.23, -0.06, 0.1], [0.23, 0.08, 0.055], [0.3, 0.2, 0.006]];
    for lock in [&tall[..], &small[..]] {
        let path: Vec<[f32; 5]> = solid::curve(lock, 5)
            .into_iter()
            .map(|[x, y, r]| {
                let p = f.point([x * size, y * size, 0.0]);
                [p[0], p[1], p[2], r * size, r * size]
            })
            .collect();
        m.add(Solid::sweep(&path, f.z, 18), |p, _| (mix(mode, hex(0xFFF0D0), (p[1] - f.at[1]) / size * 1.1 + 0.02), 0.95));
    }
}

#[cfg(test)]
mod tests {
    use super::solid::{cross, dot, sub, unit};
    use super::*;
    use std::collections::HashMap;

    const MODE: [f32; 4] = [0.9, 0.3, 0.1, 1.0];

    // As the host has them: amber for copy, red for move.
    const COPY: [f32; 4] = [0.94, 0.38, 0.09, 1.0];
    const MOVE: [f32; 4] = [0.92, 0.07, 0.05, 1.0];

    /// What holds for every model.
    fn all(check: impl Fn(&str, &Model)) {
        each(&check);
        let p = photo_printer([0.1, 0.6, 0.8, 1.0]);
        [("printer body", &p.body), ("printer hood", &p.hood), ("printer light", &p.light)].iter().for_each(|(name, m)| check(name, m));
    }

    /// Tools for the hand.
    fn each(check: impl Fn(&str, &Model)) {
        check("sort gun", &sort_gun(MODE));
    }

    #[test]
    fn the_printer_fits_together() {
        let p = photo_printer([0.1, 0.6, 0.8, 1.0]);
        let side = |m: &Model, k: usize| {
            let v = m.vertices.iter().map(|v| v.pos[k]);
            (v.clone().fold(f32::MAX, f32::min), v.fold(f32::MIN, f32::max))
        };
        // The body stays behind the sheets, which reach a centimetre back, and shows around them.
        assert!(side(&p.body, 2).1 < -0.009 && side(&p.body, 2).0 > -0.08);
        assert!(side(&p.body, 0).1 > PRINTER_SHEET[0] && side(&p.body, 1).1 > PRINTER_SHEET[1]);
        // The hood stands on the upper edge, within its stated height.
        assert!(side(&p.hood, 1).0 < 0.005 && side(&p.hood, 1).1 <= p.rise);
        assert!(side(&p.hood, 1).1 > p.rise - 0.012, "{:?}", side(&p.hood, 1));
        // The light is within the tube.
        let (from, long) = p.tube;
        assert!((side(&p.light, 0).1 - long).abs() < 0.006 && from[0] + long < side(&p.hood, 0).1);
        assert!(p.hood.muzzle[1] > 0.01 && !p.hood.loaded.is_empty());
        assert_eq!(p.light.solid_indices, p.light.indices.len());
    }

    #[test]
    fn indices_are_in_range_and_the_model_is_small_enough() {
        each(|name, m| {
            assert_eq!(m.indices.len() % 3, 0);
            assert!(m.indices.iter().all(|&i| (i as usize) < m.vertices.len()), "{name}");
            let triangles = m.indices.len() / 3;
            assert!((500..=15_000).contains(&triangles), "{name}: {triangles} triangles");
            assert!(!m.loaded.is_empty() && m.loaded.end <= m.vertices.len(), "{name}");
        });
    }

    #[test]
    fn solid_triangles_come_first_and_only_the_rest_is_see_through() {
        each(|name, m| {
            assert!(m.solid_indices % 3 == 0 && m.solid_indices > 0 && m.solid_indices < m.indices.len());
            let alpha = |i: &u32| m.vertices[*i as usize].color[3];
            assert!(m.indices[..m.solid_indices].iter().all(|i| alpha(i) == 1.0), "{name}");
            assert!(m.indices[m.solid_indices..].iter().all(|i| (0.0..1.0).contains(&alpha(i))), "{name}");
        });
    }

    #[test]
    fn values_are_finite_and_normals_have_length_one() {
        all(|name, m| {
            for v in &m.vertices {
                assert!(v.pos.iter().chain(&v.color).all(|x| x.is_finite()), "{name}");
                assert!((dot(v.normal, v.normal) - 1.0).abs() < 1e-3, "{name}: {:?}", v);
                assert!((0.0..=1.0).contains(&v.emissive), "{name}");
            }
        });
    }

    /// Every edge is used once in each direction, so there are no holes and no flipped faces.
    #[test]
    fn surfaces_are_closed_and_consistently_wound() {
        all(|name, m| {
            let key = |i: u32| m.vertices[i as usize].pos.map(f32::to_bits);
            let mut edges: HashMap<_, i32> = HashMap::new();
            for t in m.indices.chunks(3) {
                for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                    let (a, b) = (key(a), key(b));
                    assert_ne!(a, b, "{name}: a triangle without area");
                    *edges.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
                }
            }
            let open = edges.values().filter(|&&n| n != 0).count();
            assert_eq!(open, 0, "{name}: open edges");
        });
    }

    #[test]
    fn normals_point_the_way_the_triangles_face() {
        all(|name, m| {
            for t in m.indices.chunks(3) {
                let v = [0, 1, 2].map(|k| m.vertices[t[k] as usize]);
                let p = v.map(|v| scale(v.pos, 100.0));
                let face = cross(sub(p[1], p[0]), sub(p[2], p[0]));
                assert!(dot(face, face) > 0.0, "{name}: a triangle without area");
                assert!(v.iter().all(|v| dot(unit(face), v.normal) > 0.0), "{name}: {:?}", v);
            }
        });
    }

    /// Parts that are closed but inside out would show as a negative volume.
    #[test]
    fn every_part_faces_outwards() {
        fn root(p: &mut [usize], mut i: usize) -> usize {
            while p[i] != i {
                p[i] = p[p[i]];
                i = p[i];
            }
            i
        }
        all(|name, m| {
            // Parts hang together by their positions; vertices are split by normal.
            let mut parent: Vec<usize> = (0..m.vertices.len()).collect();
            let mut seen = HashMap::new();
            for (i, v) in m.vertices.iter().enumerate() {
                let first = *seen.entry(v.pos.map(f32::to_bits)).or_insert(i);
                let (a, b) = (root(&mut parent, i), root(&mut parent, first));
                parent[a] = b;
            }
            for t in m.indices.chunks(3) {
                for k in 1..3 {
                    let (a, b) = (root(&mut parent, t[0] as usize), root(&mut parent, t[k] as usize));
                    parent[a] = b;
                }
            }
            let mut volume: HashMap<usize, f64> = HashMap::new();
            for t in m.indices.chunks(3) {
                let p = [0, 1, 2].map(|k| scale(m.vertices[t[k] as usize].pos, 100.0));
                *volume.entry(root(&mut parent, t[0] as usize)).or_default() +=
                    dot(p[0], cross(p[1], p[2])) as f64 / 6.0;
            }
            assert!(volume.values().all(|&v| v > 0.0), "{name}: {volume:?}");
        });
    }

    #[test]
    fn it_is_a_hand_tool_in_size_with_the_grip_at_zero() {
        each(|name, m| {
            let side = |k: usize| {
                let v = m.vertices.iter().map(|v| v.pos[k]);
                (v.clone().fold(f32::MAX, f32::min), v.fold(f32::MIN, f32::max))
            };
            let sizes = [0, 1, 2].map(|k| side(k).1 - side(k).0);
            let longest = sizes.iter().copied().fold(0.0, f32::max);
            assert!((0.18..=0.28).contains(&longest), "{name}: {sizes:?}");
            assert!(side(1).0 < -0.04 && side(1).1 > 0.08, "{name}: {:?}", side(1));
            assert!(m.muzzle[2] < -0.04 && m.muzzle[0].abs() < 1e-4, "{name}: {:?}", m.muzzle);
        });
    }

    #[test]
    fn nothing_stands_between_the_eyes_and_the_screens() {
        // An eye half an arm's length behind and above the grip.
        let eye = [0.0, 0.28, 0.40];
        each(|name, m| {
            for (s, least) in [(&m.picture_screen, 0.035), (&m.name_screen, 0.007)] {
                let facing = cross(s.right, s.up);
                assert!((dot(facing, facing) - 1.0).abs() < 1e-3 && dot(s.right, s.up).abs() < 1e-3);
                assert!(s.right[0] > 0.99, "{name}: text must run from left to right");
                assert!(dot(unit(sub(eye, s.center)), facing) > 0.9, "{name}: turned away from the eyes");
                assert!(s.half[1] >= least && s.half[0] >= 0.04, "{name}: too small");
                for (u, v) in [(0.0, 0.0), (0.95, 0.9), (-0.95, 0.9), (0.95, -0.9), (-0.95, -0.9)] {
                    let p = add(s.center, add(scale(s.right, u * s.half[0]), scale(s.up, v * s.half[1])));
                    assert!(!blocked(m, eye, p), "{name}: covered at {u} {v}");
                }
            }
        });
    }

    /// The user sees where the laser starts, over the top edge of the picture's pane.
    #[test]
    fn the_pane_does_not_hide_the_start_of_the_laser() {
        let m = sort_gun(MODE);
        let (eye, s) = ([0.0, 0.28, 0.40], &m.picture_screen);
        let (d, normal) = (sub(m.muzzle, eye), cross(s.right, s.up));
        let t = dot(sub(s.center, eye), normal) / dot(d, normal);
        let height = dot(sub(add(eye, scale(d, t)), s.center), s.up);
        assert!(height > s.half[1] + 0.007, "{height}");
    }

    fn blocked(m: &Model, from: V3, to: V3) -> bool {
        let d = sub(to, from);
        m.indices.chunks(3).any(|t| {
            let [a, b, c] = [0, 1, 2].map(|k| m.vertices[t[k] as usize].pos);
            let (e, f) = (sub(b, a), sub(c, a));
            let h = cross(d, f);
            let det = dot(e, h);
            if det.abs() < 1e-12 {
                return false;
            }
            let s = sub(from, a);
            let u = dot(s, h) / det;
            let q = cross(s, e);
            let (v, w) = (dot(d, q) / det, dot(f, q) / det);
            u >= 0.0 && v >= 0.0 && u + v <= 1.0 && w > 0.0 && w < 1.0
        })
    }

    #[test]
    fn copy_never_looks_red_and_move_never_amber() {
        // Green against red: about 0.4 for the amber, under 0.1 for the red.
        for v in sort_gun(COPY).vertices {
            assert!(v.color[1] > 0.35 * v.color[0], "{:?}", v);
        }
        for v in sort_gun(MOVE).vertices {
            let [r, g, b, _] = v.color;
            // What is not reddish has to be nearly colourless.
            assert!(g < 0.2 * r || b > 0.55 * g, "{:?}", v);
        }
    }

    #[test]
    fn the_mode_colour_shows_in_the_front_half_too() {
        let m = sort_gun(MODE);
        let shows = |front: bool| {
            m.vertices.iter().filter(|v| (v.pos[2] < -0.11) == front && v.color == MODE && v.emissive > 0.0).count()
        };
        assert!(shows(true) > 50 && shows(false) > 50);
    }
}
