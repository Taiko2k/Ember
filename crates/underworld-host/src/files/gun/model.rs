//! A crude stand-in for the look of the sort gun, until `crates/underworld-models` is there. Delete
//! this file then: its types are exactly the ones of that crate, and only [`sort_gun`] is called.
//!
//! Metres, +Y up, the barrel towards -Z, the origin in the middle of the grip, triangles
//! counter-clockwise, every part a closed shell.

/// `color` is linear and not premultiplied, its alpha the opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub color: [f32; 4],
    pub emissive: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub center: [f32; 3],
    pub right: [f32; 3],
    pub up: [f32; 3],
    pub half: [f32; 2],
}

#[derive(Clone, Debug)]
pub struct Model {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// The first so many indices are solid, the rest is glass.
    pub solid_indices: usize,
    pub muzzle: [f32; 3],
    pub name_screen: Screen,
    pub picture_screen: Screen,
    /// The vertices of what says that a file is loaded.
    pub loaded: std::ops::Range<usize>,
}

type Look = ([f32; 4], f32);

#[derive(Default)]
struct Mesh {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
}

impl Mesh {
    /// Corners counter-clockwise, seen from where the normal points.
    fn quad(&mut self, corners: [[f32; 3]; 4], normals: [[f32; 3]; 4], (color, emissive): Look) {
        let first = self.vertices.len() as u32;
        self.vertices.extend(corners.into_iter().zip(normals).map(|(pos, normal)| Vertex { pos, normal, color, emissive }));
        self.indices.extend([0, 1, 2, 0, 2, 3].map(|i| first + i));
    }

    fn cuboid(&mut self, c: [f32; 3], h: [f32; 3], look: Look) {
        for axis in 0..3 {
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            for side in [-1.0, 1.0] {
                let mut normal = [0.0; 3];
                normal[axis] = side;
                let corner = |a: f32, b: f32| {
                    let mut p = c;
                    p[axis] += side * h[axis];
                    p[u] += side * a * h[u];
                    p[v] += b * h[v];
                    p
                };
                self.quad([corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)], [normal; 4], look);
            }
        }
    }

    /// Round about the barrel's axis at height `y`: radii at places along z, from the back (large
    /// z) to the front.
    fn turned(&mut self, y: f32, profile: &[(f32, f32)], look: Look) {
        const SIDES: usize = 24;
        for part in profile.windows(2) {
            let ((z0, r0), (z1, r1)) = (part[0], part[1]);
            let long = (r1 - r0).hypot(z0 - z1).max(1e-6);
            let (out, along) = ((z0 - z1) / long, (r1 - r0) / long);
            let at = |k: usize| {
                let (s, c) = (k as f32 / SIDES as f32 * std::f32::consts::TAU).sin_cos();
                ([c * r0, y + s * r0, z0], [c * r1, y + s * r1, z1], [c * out, s * out, along])
            };
            for k in 0..SIDES {
                let (a, b) = (at(k), at(k + 1));
                self.quad([a.0, a.1, b.1, b.0], [a.2, a.2, b.2, b.2], look);
            }
        }
    }
}

const BARREL: f32 = 0.062;
const FRONT: f32 = -0.17;

/// `mode`: the colour of its lights, linear.
pub fn sort_gun(mode: [f32; 4]) -> Model {
    let dark = ([0.035, 0.04, 0.055, 1.0], 0.0);
    let pale = ([0.5, 0.55, 0.62, 1.0], 0.0);
    let light = (mode, 1.0);
    let glass = ([0.30, 0.55, 0.75, 0.16], 0.0);
    let mut m = Mesh::default();
    m.cuboid([0.0, 0.0, 0.004], [0.013, 0.045, 0.018], dark);
    m.cuboid([0.0, BARREL - 0.012, -0.03], [0.012, 0.006, 0.075], pale);
    m.turned(BARREL, &[(FRONT, 0.014), (FRONT, 0.02), (FRONT - 0.006, 0.02), (FRONT - 0.006, 0.014), (FRONT, 0.014)], light);
    // What holds the screens.
    m.cuboid([0.0, BARREL + 0.03, 0.034], [0.004, 0.02, 0.003], pale);
    // The core of light in the barrel.
    let start = m.vertices.len();
    m.turned(BARREL, &[(0.02, 0.0), (0.02, 0.006), (FRONT + 0.02, 0.006), (FRONT + 0.02, 0.0)], ([1.0, 0.5, 0.12, 1.0], 0.95));
    let loaded = start..m.vertices.len();
    let solid_indices = m.indices.len();
    m.turned(BARREL, &[(0.05, 0.0), (0.046, 0.016), (0.03, 0.025), (-0.06, 0.028), (FRONT + 0.01, 0.02), (FRONT, 0.018), (FRONT, 0.0)], glass);
    // Behind the screens.
    let first = m.vertices.len();
    m.cuboid([0.0, 0.058, -0.0035], [0.07, 0.062, 0.003], ([0.02, 0.018, 0.022, 0.7], 0.5));
    // Leans back a little.
    let (sin, cos) = 0.3f32.sin_cos();
    for v in &mut m.vertices[first..] {
        let lean = |[x, y, z]: [f32; 3]| [x, y * cos + z * sin, z * cos - y * sin];
        let p = lean(v.pos);
        (v.pos, v.normal) = ([p[0], p[1] + BARREL + 0.045, p[2] + 0.04], lean(v.normal));
    }
    let screen = |y: f32, half| Screen { center: [0.0, BARREL + 0.045 + y * cos, 0.04 - y * sin], right: [1.0, 0.0, 0.0], up: [0.0, cos, -sin], half };
    Model {
        vertices: m.vertices,
        indices: m.indices,
        solid_indices,
        muzzle: [0.0, BARREL, FRONT - 0.006],
        name_screen: screen(0.012, [0.055, 0.009]),
        picture_screen: screen(0.072, [0.06, 0.042]),
        loaded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    #[test]
    fn triangles_turn_the_way_their_normals_point() {
        let m = sort_gun([1.0; 4]);
        assert!(m.solid_indices > 0 && m.solid_indices < m.indices.len() && m.solid_indices % 3 == 0);
        for (i, t) in m.indices.chunks_exact(3).enumerate() {
            let v = [t[0], t[1], t[2]].map(|k| m.vertices[k as usize]);
            let [a, b, c] = v.map(|v| Vec3::from(v.pos));
            let face = (b - a).cross(c - a);
            // The tips of cones have no area.
            assert!(face.length() < 1e-9 || v.iter().all(|v| face.dot(Vec3::from(v.normal)) >= 0.0), "triangle {i}");
            assert_eq!(v.iter().all(|v| v.color[3] == 1.0), i * 3 < m.solid_indices);
        }
    }
}
