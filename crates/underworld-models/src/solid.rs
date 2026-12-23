//! Closed solids made from a few kinds of surface. Every solid is watertight by construction:
//! its triangles share points, and normals are worked out afterwards from the angle between them.

use std::collections::HashMap;

pub type V3 = [f32; 3];

pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn scale(a: V3, k: f32) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}
pub fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub fn unit(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    if l > 0.0 { scale(a, 1.0 / l) } else { a }
}

/// A place and a direction: where a solid built around its own zero goes.
#[derive(Clone, Copy)]
pub struct Frame {
    pub at: V3,
    pub x: V3,
    pub y: V3,
    pub z: V3,
}

impl Frame {
    /// Local z along `z`, local y as near to `up` as that allows.
    pub fn facing(at: V3, z: V3, up: V3) -> Self {
        let z = unit(z);
        let x = unit(cross(up, z));
        Frame { at, x, y: cross(z, x), z }
    }

    pub fn point(&self, p: V3) -> V3 {
        add(self.at, add(scale(self.x, p[0]), add(scale(self.y, p[1]), scale(self.z, p[2]))))
    }

    /// The same directions around another local point.
    pub fn shift(&self, p: V3) -> Self {
        Frame { at: self.point(p), ..*self }
    }
}

pub struct Solid {
    pub points: Vec<V3>,
    pub triangles: Vec<[u32; 3]>,
    /// For each triangle, whether it is part of a bevel: glass is brighter there.
    pub bevels: Vec<bool>,
}

impl Solid {
    /// Joins rings of equally many points; a ring of one point is a pole. Open ends are closed.
    fn loft(rings: &[Vec<V3>], around: bool) -> Self {
        let mut s = Solid { points: Vec::new(), triangles: Vec::new(), bevels: Vec::new() };
        let starts: Vec<u32> = rings
            .iter()
            .map(|r| {
                s.points.extend(r);
                (s.points.len() - r.len()) as u32
            })
            .collect();
        let pairs = if around { rings.len() } else { rings.len() - 1 };
        for i in 0..pairs {
            let j = (i + 1) % rings.len();
            let (a, b, na, nb) = (starts[i], starts[j], rings[i].len(), rings[j].len());
            let n = na.max(nb) as u32;
            for k in 0..n {
                let l = (k + 1) % n;
                if na > 1 {
                    s.triangles.push([a + k, a + l, if nb > 1 { b + l } else { b }]);
                }
                if nb > 1 {
                    s.triangles.push([if na > 1 { a + k } else { a }, b + l, b + k]);
                }
            }
        }
        if !around {
            for (i, flip) in [(0, true), (rings.len() - 1, false)] {
                let ring = &rings[i];
                if ring.len() > 1 {
                    let middle = scale(ring.iter().fold([0.0; 3], |m, p| add(m, *p)), 1.0 / ring.len() as f32);
                    let c = s.points.len() as u32;
                    s.points.push(middle);
                    let n = ring.len() as u32;
                    for k in 0..n {
                        let (a, b) = (starts[i] + k, starts[i] + (k + 1) % n);
                        s.triangles.push(if flip { [c, b, a] } else { [c, a, b] });
                    }
                }
            }
        }
        s.outwards()
    }

    /// Turns the triangles so that they face out, whichever way the rings ran.
    fn outwards(mut self) -> Self {
        self.bevels.resize(self.triangles.len(), false);
        if self.volume() < 0.0 {
            self.triangles.iter_mut().for_each(|t| t.swap(1, 2));
        }
        self
    }

    pub fn volume(&self) -> f32 {
        let p = |i: u32| self.points[i as usize];
        self.triangles.iter().map(|t| dot(p(t[0]), cross(p(t[1]), p(t[2]))) / 6.0).sum()
    }

    /// Turned around local z from (radius, height) pairs; a radius of zero is a pole.
    pub fn lathe(profile: &[(f32, f32)], sides: usize) -> Self {
        let rings: Vec<Vec<V3>> = profile
            .iter()
            .map(|&(r, h)| {
                if r <= 0.0 {
                    return vec![[0.0, 0.0, h]];
                }
                (0..sides)
                    .map(|i| {
                        let (s, c) = (i as f32 / sides as f32 * std::f32::consts::TAU).sin_cos();
                        [r * c, r * s, h]
                    })
                    .collect()
            })
            .collect();
        Self::loft(&rings, false)
    }

    pub fn ball(radius: V3, sides: usize) -> Self {
        let steps = sides / 2;
        let profile: Vec<_> = (0..=steps)
            .map(|i| {
                let (s, c) = (i as f32 / steps as f32 * std::f32::consts::PI).sin_cos();
                (if i == 0 || i == steps { 0.0 } else { s }, -c)
            })
            .collect();
        let mut s = Self::lathe(&profile, sides);
        s.points.iter_mut().for_each(|p| *p = [p[0] * radius[0], p[1] * radius[1], p[2] * radius[2]]);
        s
    }

    /// A ring of round section lying in the local xy plane.
    pub fn ring(radius: f32, thick: f32, steps: usize, sides: usize) -> Self {
        let path: Vec<[f32; 5]> = (0..steps)
            .map(|i| {
                let (s, c) = (i as f32 / steps as f32 * std::f32::consts::TAU).sin_cos();
                [radius * c, radius * s, 0.0, thick, thick]
            })
            .collect();
        Self::sweep(&path, [0.0, 0.0, 1.0], sides, true)
    }

    /// A tube along a path of (x, y, z, half width, half height). `up` must never run along the
    /// path; the height is measured nearest to it. Open ends are rounded off.
    pub fn sweep(path: &[[f32; 5]], up: V3, sides: usize, around: bool) -> Self {
        Self::sweep_turning(path, &|_| up, sides, around)
    }

    /// As `sweep`, with an `up` of its own for each point of the path.
    pub fn sweep_turning(path: &[[f32; 5]], up: &dyn Fn(usize) -> V3, sides: usize, around: bool) -> Self {
        let n = path.len();
        let at = |i: usize| [path[i][0], path[i][1], path[i][2]];
        let section = |i: usize, shrink: f32, along: f32| -> Vec<V3> {
            let (a, b) = if around {
                ((i + n - 1) % n, (i + 1) % n)
            } else {
                (i.saturating_sub(1), (i + 1).min(n - 1))
            };
            let t = unit(sub(at(b), at(a)));
            let side = unit(cross(t, up(i)));
            let top = cross(side, t);
            let middle = add(at(i), scale(t, along));
            if shrink <= 0.0 {
                return vec![middle];
            }
            (0..sides)
                .map(|k| {
                    let (s, c) = (k as f32 / sides as f32 * std::f32::consts::TAU).sin_cos();
                    add(middle, add(scale(side, c * path[i][3] * shrink), scale(top, s * path[i][4] * shrink)))
                })
                .collect()
        };
        if around {
            let rings: Vec<_> = (0..n).map(|i| section(i, 1.0, 0.0)).collect();
            return Self::loft(&rings, true);
        }
        let end = |i: usize, sign: f32| -> Vec<Vec<V3>> {
            let reach = path[i][3].min(path[i][4]);
            (1..=5)
                .map(|k| {
                    let (s, c) = (k as f32 / 5.0 * std::f32::consts::FRAC_PI_2).sin_cos();
                    section(i, if k == 5 { 0.0 } else { c }, sign * reach * s)
                })
                .collect()
        };
        let mut rings = end(0, -1.0);
        rings.reverse();
        rings.extend((0..n).map(|i| section(i, 1.0, 0.0)));
        rings.extend(end(n - 1, 1.0));
        Self::loft(&rings, false)
    }

    /// A plate with round corners and rounded edges, its middle at zero, facing local z.
    pub fn slab(half: [f32; 2], corner: f32, depth: f32, bevel: f32) -> Self {
        let mut rings = Vec::new();
        for (sign, order) in [(-1.0, [0, 1, 2, 3, 4]), (1.0, [4, 3, 2, 1, 0])] {
            for k in order {
                let (s, c) = (k as f32 / 4.0 * std::f32::consts::FRAC_PI_2).sin_cos();
                let inset = bevel * (1.0 - s);
                let z = sign * (depth * 0.5 - bevel * (1.0 - c));
                rings.push(
                    round_rect([half[0] - inset, half[1] - inset], corner - inset)
                        .into_iter()
                        .map(|p| [p[0], p[1], z])
                        .collect(),
                );
            }
        }
        // With the edges fully rounded the two middle rings fall together.
        if depth - 2.0 * bevel < 1e-4 {
            rings.remove(5);
        }
        let mut s = Self::loft(&rings, false);
        s.bevels = s
            .triangles
            .iter()
            .map(|t| {
                let z = t.map(|i| s.points[i as usize][2]);
                (z[0] - z[1]).abs() + (z[1] - z[2]).abs() > 1e-4
            })
            .collect();
        s
    }

    /// A body with flat faces and narrow bevels along all its edges, like cut glass. The faces are
    /// outlines of point numbers, all running counter-clockwise seen from outside.
    pub fn cut(points: &[V3], faces: &[Vec<usize>], bevel: f32) -> Self {
        let mut s = Solid { points: Vec::new(), triangles: Vec::new(), bevels: Vec::new() };
        // Each face keeps its own, moved-in copy of its corners.
        let mut corner = HashMap::new();
        for (f, face) in faces.iter().enumerate() {
            let n = face.len();
            for k in 0..n {
                let p = points[face[k]];
                let u = unit(sub(points[face[(k + n - 1) % n]], p));
                let v = unit(sub(points[face[(k + 1) % n]], p));
                let c = cross(u, v);
                corner.insert((f, face[k]), s.points.len() as u32);
                s.points.push(add(p, scale(add(u, v), bevel / dot(c, c).sqrt())));
            }
        }
        let mut fill = |ring: &[u32], bevel: bool| {
            for k in 1..ring.len() - 1 {
                s.triangles.push([ring[0], ring[k], ring[k + 1]]);
                s.bevels.push(bevel);
            }
        };
        let mut across = HashMap::new();
        for (f, face) in faces.iter().enumerate() {
            fill(&face.iter().map(|&p| corner[&(f, p)]).collect::<Vec<_>>(), false);
            for k in 0..face.len() {
                across.insert((face[k], face[(k + 1) % face.len()]), f);
            }
        }
        for (&(a, b), &f) in &across {
            let g = across[&(b, a)];
            if a < b {
                fill(&[corner[&(f, b)], corner[&(f, a)], corner[&(g, a)], corner[&(g, b)]], true);
            }
        }
        for p in 0..points.len() {
            let Some(start) = faces.iter().position(|f| f.contains(&p)) else { continue };
            // Around the corner from face to face, over the edge that leaves `p`.
            let (mut f, mut ring) = (start, Vec::new());
            loop {
                ring.push(corner[&(f, p)]);
                let k = faces[f].iter().position(|&q| q == p).unwrap();
                let next = faces[f][(k + 1) % faces[f].len()];
                f = across[&(next, p)];
                if f == start {
                    break;
                }
            }
            ring.reverse();
            fill(&ring, true);
        }
        s
    }

    /// Cut glass from rings of corners, one point for a tip.
    pub fn crystal(rings: &[Vec<V3>], bevel: f32) -> Self {
        let points: Vec<V3> = rings.iter().flatten().copied().collect();
        let mut faces: Vec<Vec<usize>> = Vec::new();
        let mut a = 0;
        for r in rings.windows(2) {
            let (na, nb) = (r[0].len(), r[1].len());
            let b = a + na;
            for k in 0..na.max(nb) {
                let l = (k + 1) % na.max(nb);
                faces.push(match (na, nb) {
                    (1, _) => vec![a, b + l, b + k],
                    (_, 1) => vec![a + k, a + l, b],
                    _ => vec![a + k, a + l, b + l, b + k],
                });
            }
            a = b;
        }
        if rings[0].len() > 1 {
            faces.push((0..rings[0].len()).rev().collect());
        }
        if rings[rings.len() - 1].len() > 1 {
            faces.push((a..points.len()).collect());
        }
        // Which way the rings run shows in the volume of the plain body.
        let volume: f32 = faces
            .iter()
            .flat_map(|f| (1..f.len() - 1).map(|k| dot(points[f[0]], cross(points[f[k]], points[f[k + 1]]))))
            .sum();
        if volume < 0.0 {
            faces.iter_mut().for_each(|f| f.reverse());
        }
        Self::cut(&points, &faces, bevel)
    }

    /// A pane of cut glass with this outline, its middle at zero, facing local z. Its narrow
    /// sides count as bevels.
    pub fn pane(outline: &[[f32; 2]], depth: f32, bevel: f32) -> Self {
        let at = |z: f32| outline.iter().map(|p| [p[0], p[1], z]).collect();
        let mut s = Self::crystal(&[at(-depth * 0.5), at(depth * 0.5)], bevel);
        for (t, bevel) in s.triangles.iter().zip(&mut s.bevels) {
            let z = t.map(|i| s.points[i as usize][2]);
            *bevel = (z[0] - z[1]).abs() + (z[1] - z[2]).abs() > 1e-4;
        }
        s
    }

    pub fn placed(mut self, f: &Frame) -> Self {
        self.points.iter_mut().for_each(|p| *p = f.point(*p));
        self.outwards()
    }

    /// Points with normals, and triangles: faces that meet at less than `crease` degrees are
    /// shaded as one round surface. Large faces count more, so flat parts stay flat. A point also
    /// tells whether it belongs to a bevel.
    pub fn shaded(&self, crease: f32) -> (Vec<(V3, V3, bool)>, Vec<u32>) {
        let p = |i: u32| self.points[i as usize];
        let areas: Vec<V3> =
            self.triangles.iter().map(|t| cross(sub(p(t[1]), p(t[0])), sub(p(t[2]), p(t[0])))).collect();
        let mut around = vec![Vec::new(); self.points.len()];
        for (f, t) in self.triangles.iter().enumerate() {
            t.iter().for_each(|&i| around[i as usize].push(f));
        }
        let limit = crease.to_radians().cos();
        let mut out: Vec<(V3, V3, bool)> = Vec::new();
        let mut made: Vec<Vec<u32>> = vec![Vec::new(); self.points.len()];
        let mut indices = Vec::new();
        for (f, t) in self.triangles.iter().enumerate() {
            let own = unit(areas[f]);
            for &i in t {
                let sum = around[i as usize]
                    .iter()
                    .filter(|&&g| dot(unit(areas[g]), own) >= limit)
                    .fold([0.0; 3], |s, &g| add(s, areas[g]));
                let normal = unit(sum);
                let known = made[i as usize].iter().copied().find(|&v| {
                    let o = out[v as usize];
                    o.2 == self.bevels[f] && dot(o.1, normal) > 0.9999
                });
                indices.push(known.unwrap_or_else(|| {
                    out.push((p(i), normal, self.bevels[f]));
                    made[i as usize].push(out.len() as u32 - 1);
                    out.len() as u32 - 1
                }));
            }
        }
        (out, indices)
    }
}

fn round_rect(half: [f32; 2], corner: f32) -> Vec<[f32; 2]> {
    let corner = corner.clamp(0.001, half[0].min(half[1]) - 0.001);
    let steps = 8;
    let mut out = Vec::new();
    for (q, (sx, sy)) in [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)].into_iter().enumerate() {
        for i in 0..=steps {
            let (s, c) = ((q as f32 + i as f32 / steps as f32) * std::f32::consts::FRAC_PI_2).sin_cos();
            out.push([sx * (half[0] - corner) + corner * c, sy * (half[1] - corner) + corner * s]);
        }
    }
    out
}

/// A smooth line through the given values, `steps` pieces between each two.
pub fn curve<const N: usize>(through: &[[f32; N]], steps: usize) -> Vec<[f32; N]> {
    let last = through.len() - 1;
    let mut out = Vec::new();
    for i in 0..last {
        let (a, b, c, d) = (through[i.saturating_sub(1)], through[i], through[i + 1], through[(i + 2).min(last)]);
        for s in 0..steps {
            let t = s as f32 / steps as f32;
            out.push(std::array::from_fn(|k| {
                let (m, n) = ((c[k] - a[k]) * 0.5, (d[k] - b[k]) * 0.5);
                let (t2, t3) = (t * t, t * t * t);
                (2.0 * t3 - 3.0 * t2 + 1.0) * b[k]
                    + (t3 - 2.0 * t2 + t) * m
                    + (3.0 * t2 - 2.0 * t3) * c[k]
                    + (t3 - t2) * n
            }));
        }
    }
    out.push(through[last]);
    out
}
