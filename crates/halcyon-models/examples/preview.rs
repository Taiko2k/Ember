//! Draws the Sort Gun and the photo printer to PNG files, with exactly the shading that the crate's docs describe:
//! `cargo run -p halcyon-models --example preview -- <folder>`

use ab_glyph::{Font, FontRef, ScaleFont};
use halcyon_models::{Model, Screen, sort_gun};

type V3 = [f32; 3];
const SAMPLES: usize = 3;
const AMBER: V3 = [0.94, 0.38, 0.09];
const RED: V3 = [0.92, 0.07, 0.05];

fn add(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] + b[i])
}
fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}
fn mul(a: V3, k: f32) -> V3 {
    a.map(|v| v * k)
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn unit(a: V3) -> V3 {
    mul(a, 1.0 / dot(a, a).sqrt().max(1e-12))
}
fn mix(a: V3, b: V3, t: f32) -> V3 {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

struct Camera {
    eye: V3,
    right: V3,
    up: V3,
    ahead: V3,
    zoom: f32,
}

impl Camera {
    /// `tall` is how many metres fit into the picture's height at the target.
    fn new(eye: V3, target: V3, tall: f32) -> Self {
        let d = sub(target, eye);
        let ahead = unit(d);
        let right = unit(cross(ahead, [0.0, 1.0, 0.0]));
        Camera { eye, right, up: cross(right, ahead), ahead, zoom: dot(d, d).sqrt() / tall }
    }
}

/// Linear light, drawn at several samples a pixel.
struct Canvas {
    w: usize,
    h: usize,
    color: Vec<V3>,
    depth: Vec<f32>,
    /// How many layers of glass were blended here: the cost in the headset.
    layers: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Point {
    pos: V3,
    normal: V3,
    color: [f32; 4],
    glow: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum Cull {
    Back,
    Front,
}

impl Canvas {
    fn new(w: usize, h: usize) -> Self {
        let (w, h) = (w * SAMPLES, h * SAMPLES);
        let color = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f32 / w as f32 - 0.5, (i / w) as f32 / h as f32 - 0.45);
                mix([0.022, 0.019, 0.026], [0.005, 0.005, 0.008], ((x * x + y * y) * 3.2).min(1.0))
            })
            .collect();
        Canvas { w, h, color, depth: vec![f32::MAX; w * h], layers: vec![0; w * h] }
    }

    fn triangle(&mut self, cam: &Camera, p: [Point; 3], cull: Cull, write: bool, shade: &dyn Fn(Point, bool) -> [f32; 4]) {
        let face = cross(sub(p[1].pos, p[0].pos), sub(p[2].pos, p[0].pos));
        let front = dot(face, sub(cam.eye, p[0].pos)) > 0.0;
        if front != (cull == Cull::Back) {
            return;
        }
        let s = p.map(|p| {
            let d = sub(p.pos, cam.eye);
            let z = dot(d, cam.ahead);
            let k = cam.zoom * self.h as f32 / z;
            [self.w as f32 * 0.5 + dot(d, cam.right) * k, self.h as f32 * 0.5 - dot(d, cam.up) * k, z]
        });
        if s.iter().any(|s| s[2] < 0.01) {
            return;
        }
        // Worked out the same way from both sides of a shared edge, or glass would show seams.
        let line = |a: V3, b: V3, x: f32, y: f32| (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0]);
        let edge = |a: V3, b: V3, x: f32, y: f32| {
            if (a[0], a[1]) < (b[0], b[1]) { line(a, b, x, y) } else { -line(b, a, x, y) }
        };
        let area = edge(s[0], s[1], s[2][0], s[2][1]);
        if area == 0.0 {
            return;
        }
        let span = |k: usize, max: usize| {
            let lo = s.iter().map(|s| s[k]).fold(f32::MAX, f32::min).max(0.0) as usize;
            let hi = s.iter().map(|s| s[k]).fold(f32::MIN, f32::max).max(0.0) as usize;
            lo..(hi + 1).min(max)
        };
        for y in span(1, self.h) {
            for x in span(0, self.w) {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let b = [edge(s[1], s[2], fx, fy), edge(s[2], s[0], fx, fy), edge(s[0], s[1], fx, fy)].map(|v| v / area);
                // A sample exactly on a shared edge belongs to one of its triangles only.
                let inside = (0..3).all(|k| {
                    let (a, c) = (s[(k + 1) % 3], s[(k + 2) % 3]);
                    let first = (a[1], a[0]) < (c[1], c[0]);
                    b[k] > 0.0 || (b[k] == 0.0 && first)
                });
                if !inside {
                    continue;
                }
                let w: [f32; 3] = std::array::from_fn(|k| b[k] / s[k][2]);
                let z = 1.0 / (w[0] + w[1] + w[2]);
                let i = y * self.w + x;
                if z >= self.depth[i] {
                    continue;
                }
                let of = |f: &dyn Fn(&Point) -> f32| (0..3).map(|k| f(&p[k]) * w[k]).sum::<f32>() * z;
                let here = Point {
                    pos: std::array::from_fn(|j| of(&|p| p.pos[j])),
                    normal: std::array::from_fn(|j| of(&|p| p.normal[j])),
                    color: std::array::from_fn(|j| of(&|p| p.color[j])),
                    glow: of(&|p| p.glow),
                };
                let c = shade(here, front);
                self.color[i] = mix(self.color[i], [c[0], c[1], c[2]], c[3]);
                if write {
                    self.depth[i] = z;
                } else {
                    self.layers[i] += 1;
                }
            }
        }
    }

    /// Down to one sample a pixel, as sRGB, into a larger picture.
    fn copy_to(&self, out: &mut Sheet, at: [usize; 2]) {
        for y in 0..self.h / SAMPLES {
            for x in 0..self.w / SAMPLES {
                let mut sum = [0.0; 3];
                for j in 0..SAMPLES * SAMPLES {
                    let i = (y * SAMPLES + j / SAMPLES) * self.w + x * SAMPLES + j % SAMPLES;
                    sum = add(sum, self.color[i].map(|v| v.min(1.0)));
                }
                out.pixels[(at[1] + y) * out.w + at[0] + x] = mul(sum, 1.0 / (SAMPLES * SAMPLES) as f32);
            }
        }
    }
}

/// The formula of the crate's docs.
fn shade(p: Point, front: bool, eye: V3, solid: bool) -> [f32; 4] {
    let light = unit([-0.45, 0.8, 0.5]);
    let n = mul(unit(p.normal), if front { 1.0 } else { -1.0 });
    let v = unit(sub(eye, p.pos));
    let h = unit(add(v, light));
    let (rgb, a, e) = ([p.color[0], p.color[1], p.color[2]], p.color[3], p.glow);
    let f = (1.0 - dot(n, v).clamp(0.0, 1.0)).powi(3);
    let s = (1.0 - e) * 0.9 * dot(n, h).max(0.0).powi(90);
    let lit = 0.30 + 0.70 * dot(n, light).max(0.0) + 0.15 * n[1].max(0.0);
    let rim = mul(mix(rgb, [1.0, 0.86, 0.72], 0.45), f * if solid { 0.25 } else { 1.0 } * (1.0 - e));
    let c = add(add(mul(rgb, lit + (1.0 - lit) * e), rim), [s; 3]);
    [c[0], c[1], c[2], if solid { 1.0 } else { (a + (1.0 - a) * 0.75 * f + s).min(1.0) }]
}

fn draw(canvas: &mut Canvas, cam: &Camera, m: &Model, font: &FontRef, hand: bool) {
    let points = |t: &[u32]| {
        [0, 1, 2].map(|k| {
            let v = &m.vertices[t[k] as usize];
            Point { pos: v.pos, normal: v.normal, color: v.color, glow: v.emissive }
        })
    };
    let (solid, glass) = m.indices.split_at(m.solid_indices);
    for t in solid.chunks(3) {
        canvas.triangle(cam, points(t), Cull::Back, true, &|p, f| shade(p, f, cam.eye, true));
    }
    draw_screen(canvas, cam, &m.picture_screen, &|u, v, ratio| {
        let c = cat(u, v, ratio);
        [c[0], c[1], c[2], 1.0]
    });
    if hand {
        draw_hand(canvas, cam);
    }
    for cull in [Cull::Front, Cull::Back] {
        for t in glass.chunks(3) {
            canvas.triangle(cam, points(t), cull, false, &|p, f| shade(p, f, cam.eye, false));
        }
    }
    let text = Text::new(font, "cat_042.png", 200.0);
    draw_screen(canvas, cam, &m.name_screen, &|u, v, ratio| {
        // Centred, seven tenths of the screen's height.
        let k = text.h as f32 / 1.4;
        [0.87, 0.78, 0.68, text.at(u * ratio * k + text.w as f32 / 2.0, v * k + text.h as f32 / 2.0)]
    });
}

/// `paint` gets places from -1 to 1, y down, and the width over the height.
fn draw_screen(canvas: &mut Canvas, cam: &Camera, s: &Screen, paint: &dyn Fn(f32, f32, f32) -> [f32; 4]) {
    let normal = cross(s.right, s.up);
    let corner = |u: f32, v: f32| Point {
        pos: add(s.center, add(mul(s.right, u * s.half[0]), mul(s.up, -v * s.half[1]))),
        normal,
        color: [u, v, 0.0, 1.0],
        glow: 1.0,
    };
    let q = [corner(-1.0, -1.0), corner(-1.0, 1.0), corner(1.0, 1.0), corner(1.0, -1.0)];
    for t in [[q[0], q[1], q[2]], [q[0], q[2], q[3]]] {
        canvas.triangle(cam, t, Cull::Back, true, &|p, _| {
            paint(p.color[0], p.color[1], s.half[0] / s.half[1])
        });
    }
}

/// A made-up picture: a ginger cat in front of a teal evening.
fn cat(u: f32, v: f32, ratio: f32) -> V3 {
    let (x, y) = (u * ratio, v);
    let mut c = mix([0.05, 0.22, 0.30], [0.75, 0.42, 0.25], (v * 0.5 + 0.5).powi(2));
    let ball = |cx: f32, cy: f32, rx: f32, ry: f32| ((x - cx) / rx).powi(2) + ((y - cy) / ry).powi(2) < 1.0;
    if ball(0.95, -0.55, 0.2, 0.2) {
        c = [0.95, 0.85, 0.6];
    }
    if y > 0.62 + 0.08 * (x * 3.0).sin() {
        c = [0.05, 0.12, 0.10];
    }
    let fur = [0.80, 0.27, 0.05];
    let a = x.abs();
    if ball(0.0, 1.05, 0.62, 0.62) {
        c = fur;
    }
    // Ears, head, stripes, face.
    if y > -0.80 && y < -0.1 && (a - 0.42).abs() < (y + 0.80) * 0.42 {
        c = if y > -0.62 && (a - 0.42).abs() < (y + 0.62) * 0.36 { [0.75, 0.30, 0.25] } else { fur };
    }
    if ball(0.0, 0.08, 0.66, 0.56) {
        c = fur;
        if y < -0.2 && (a < 0.045 || (a - 0.17).abs() < 0.035) {
            c = [0.42, 0.10, 0.02];
        }
        if ball(-0.13, 0.32, 0.18, 0.15) || ball(0.13, 0.32, 0.18, 0.15) {
            c = [0.95, 0.85, 0.72];
        }
        if ((a - 0.29) / 0.12).powi(2) + (y / 0.14).powi(2) < 1.0 {
            c = if a > 0.255 && a < 0.325 { [0.01, 0.01, 0.01] } else { [0.45, 0.70, 0.15] };
        }
        if y > 0.17 && y < 0.26 && a < (0.26 - y) * 0.9 {
            c = [0.80, 0.25, 0.25];
        }
    }
    c
}

/// A neutral fist and forearm, seen through: only for scale.
fn draw_hand(canvas: &mut Canvas, cam: &Camera) {
    let mut layer = Canvas { w: canvas.w, h: canvas.h, color: canvas.color.clone(), depth: vec![f32::MAX; canvas.w * canvas.h], layers: vec![0; canvas.w * canvas.h] };
    let mut blob = |at: V3, along: V3, radius: [f32; 3]| {
        let z = unit(along);
        let x = unit(cross([0.0, 1.0, 0.01], z));
        let y = cross(z, x);
        let on = |i: usize, j: usize| {
            let (a, b) = (i as f32 / 28.0 * std::f32::consts::TAU, j as f32 / 14.0 * std::f32::consts::PI);
            // Rounder than a ball, so that it reads as a block.
            let r = |v: f32| v.signum() * v.abs().powf(0.75);
            let s = [r(a.cos()) * r(b.sin()), r(a.sin()) * r(b.sin()), r(b.cos())];
            let to = |s: V3| add(mul(x, s[0]), add(mul(y, s[1]), mul(z, s[2])));
            Point {
                pos: add(at, to([s[0] * radius[0] * 0.01, s[1] * radius[1] * 0.01, s[2] * radius[2] * 0.01])),
                normal: to([s[0] / radius[0], s[1] / radius[1], s[2] / radius[2]]),
                color: [0.30, 0.31, 0.34, 1.0],
                glow: 0.0,
            }
        };
        for i in 0..28 {
            for j in 0..14 {
                let q = [on(i, j), on(i, j + 1), on(i + 1, j + 1), on(i + 1, j)];
                for t in [[q[0], q[1], q[2]], [q[0], q[2], q[3]]] {
                    layer.triangle(cam, t, Cull::Back, true, &|p, f| shade(p, f, cam.eye, true));
                }
            }
        }
    };
    blob([0.004, -0.003, 0.0], [0.0, 0.34, 0.94], [4.0, 4.5, 4.2]);
    for (i, y) in [2.9f32, 1.0, -0.9, -2.8].into_iter().enumerate() {
        blob([-0.004, y * 0.01, -0.022 - y * 0.0036], [1.0, 0.0, 0.0], [1.05, 2.4 - i as f32 * 0.12, 3.7]);
    }
    blob([-0.02, 0.036, 0.004], [-0.25, 0.25, -1.0], [1.1, 1.1, 3.4]);
    blob([0.012, -0.055, 0.115], [0.08, -0.5, 1.0], [2.7, 2.9, 10.5]);
    for i in 0..canvas.color.len() {
        if layer.depth[i] < canvas.depth[i] {
            canvas.color[i] = mix(canvas.color[i], layer.color[i], 0.42);
        }
    }
}

struct Sheet {
    w: usize,
    h: usize,
    pixels: Vec<V3>,
}

impl Sheet {
    fn new(w: usize, h: usize) -> Self {
        Sheet { w, h, pixels: vec![[0.005, 0.005, 0.008]; w * h] }
    }

    fn write(&mut self, font: &FontRef, text: &str, size: f32, at: [usize; 2], color: V3) {
        let text = Text::new(font, text, size);
        for y in 0..text.h {
            for x in 0..text.w {
                let (px, py) = (at[0] + x, at[1] + y);
                if px < self.w && py < self.h {
                    let p = &mut self.pixels[py * self.w + px];
                    *p = mix(*p, color, text.ink[y * text.w + x]);
                }
            }
        }
    }

    fn save(&self, path: &std::path::Path) {
        let srgb = |v: f32| if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
        let bytes: Vec<u8> = self.pixels.iter().flatten().map(|&v| (srgb(v.clamp(0.0, 1.0)) * 255.0 + 0.5) as u8).collect();
        let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
        let mut png = png::Encoder::new(file, self.w as u32, self.h as u32);
        png.set_color(png::ColorType::Rgb);
        png.set_depth(png::BitDepth::Eight);
        png.write_header().unwrap().write_image_data(&bytes).unwrap();
    }
}

struct Text {
    w: usize,
    h: usize,
    ink: Vec<f32>,
}

impl Text {
    fn new(font: &FontRef, text: &str, size: f32) -> Self {
        let scaled = font.as_scaled(size);
        let mut x = 0.0;
        let mut glyphs = Vec::new();
        for c in text.chars() {
            let id = font.glyph_id(c);
            glyphs.push(id.with_scale_and_position(size, ab_glyph::point(x, scaled.ascent())));
            x += scaled.h_advance(id);
        }
        let (w, h) = (x.ceil() as usize, scaled.height().ceil() as usize);
        let mut ink = vec![0.0f32; w * h];
        for g in glyphs.into_iter().filter_map(|g| font.outline_glyph(g)) {
            let b = g.px_bounds();
            g.draw(|gx, gy, c| {
                let (x, y) = (b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32);
                if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
                    let p = &mut ink[y as usize * w + x as usize];
                    *p = p.max(c);
                }
            });
        }
        Text { w, h, ink }
    }

    fn at(&self, x: f32, y: f32) -> f32 {
        if x < 0.0 || y < 0.0 || x as usize >= self.w || y as usize >= self.h {
            return 0.0;
        }
        self.ink[y as usize * self.w + x as usize]
    }
}

fn main() {
    let folder = std::path::PathBuf::from(std::env::args().nth(1).expect("a folder for the pictures"));
    let data = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../halcyon-ui/fonts/AdwaitaSans-Regular.ttf")).unwrap();
    let font = FontRef::try_from_slice(&data).unwrap();
    let (ink, dim) = ([0.8, 0.8, 0.85], [0.26, 0.29, 0.34]);
    let middle = [0.0, 0.055, -0.075];
    let front = Camera::new([0.42, 0.24, -0.56], middle, 0.34);
    let side = Camera::new([0.95, 0.075, -0.075], middle, 0.35);
    let own = Camera::new([-0.03, 0.30, 0.42], [0.0, 0.075, -0.05], 0.33);
    const W: usize = 600;
    const H: usize = 680;
    let views = [("three-quarter front", &front, false), ("side", &side, true), ("your own view", &own, true)];

    let mut sheet = Sheet::new(W * 3, H * 2 + 90);
    sheet.write(&font, "Sort gun", 44.0, [30, 20], ink);
    for (row, (mode, color)) in [("copy", AMBER), ("move", RED)].into_iter().enumerate() {
        let model = sort_gun([color[0], color[1], color[2], 1.0]);
        let glass = (model.indices.len() - model.solid_indices) / 3;
        println!("{mode}: {} triangles, {glass} of them glass", model.indices.len() / 3);
        for (k, (label, cam, hand)) in views.into_iter().enumerate() {
            let mut canvas = Canvas::new(W, H);
            draw(&mut canvas, cam, &model, &font, hand);
            let glass: Vec<f32> = canvas.layers.iter().filter(|&&n| n > 0).map(|&n| n as f32).collect();
            let most = glass.iter().copied().fold(0.0, f32::max);
            println!("  {label}: {:.1} layers of glass on average, {most} at most", glass.iter().sum::<f32>() / glass.len() as f32);
            canvas.copy_to(&mut sheet, [W * k, 90 + H * row]);
            sheet.write(&font, &format!("{label}, {mode}"), 24.0, [W * k + 30, 90 + H * (row + 1) - 42], dim);
        }
    }
    sheet.save(&folder.join("final.png"));
    printer(&font, &folder);
}

/// A model moved and stretched, for this picture only.
fn moved(m: &Model, at: V3, size: V3) -> Vec<Point> {
    let put = |p: V3| std::array::from_fn(|k| p[k] * size[k] + at[k]);
    m.vertices.iter().map(|v| Point { pos: put(v.pos), normal: unit(std::array::from_fn(|k| v.normal[k] / size[k])), color: v.color, glow: v.emissive }).collect()
}

/// The printer put together as the host does it, but without what is written on it.
fn printer(font: &FontRef, folder: &std::path::Path) {
    use halcyon_models::photo_printer::*;
    const W: usize = 900;
    const H: usize = 900;
    let p = photo_printer([0.089, 0.761, 1.0, 1.0]);
    let count = |m: &Model| m.indices.len() / 3;
    println!("printer: body {}, all parts {} triangles", count(&p.body), p.parts().iter().map(|m| count(m)).sum::<usize>());
    let mut sheet = Sheet::new(W * 3, H);
    let views = [("idle", [0.0, 0.10, 0.75]), ("printing", [0.42, 0.26, 0.55]), ("not set up", [-0.40, 0.18, 0.55])];
    for (k, (name, eye)) in views.into_iter().enumerate() {
        let cam = Camera::new(eye, [0.0, 0.01, 0.0], 0.30);
        let mut canvas = Canvas::new(W, H);
        let (off, done) = (k == 2, [0.0, 0.6, 0.0][k]);
        let one = [1.0; 3];
        let [by, bz] = BOLT.1;
        let mut parts: Vec<(&Model, V3, V3, bool)> = vec![(if off { &p.dark } else { &p.body }, [0.0; 3], one, k == 1), (&p.bolt, [BOLT.0[0], by, bz], one, k == 1)];
        if done > 0.0 {
            parts.push((&p.light, TUBE.0, [done, 1.0, 1.0], false));
        }
        for i in 0..4 {
            let up = if k == 1 && i == 0 { LIFT } else { 0.0 };
            let at = [BAYS[0] + BAYS[1] * i as f32, BAYS[2] + up, 0.0];
            let full = !off && i != 2;
            parts.push((match (full, off && i == 3) { (true, _) if up > 0.0 => &p.raised, (true, _) => &p.full, (_, true) => &p.wanted, _ => &p.empty }, at, one, false));
            let n = if full { NECK } else { PLATE_NECK };
            let at = add(at, [n[0], n[1], 0.0]);
            parts.push((if off { &p.ring_dim } else { &p.ring }, at, one, false));
            if full {
                parts.push((&p.filled, at, one, false));
            }
        }
        parts.push((if off { &p.ring_dim } else { &p.ring }, OUTPUT, one, false));
        let parts: Vec<_> = parts.into_iter().map(|(m, at, size, loaded)| (m, moved(m, at, size), loaded)).collect();
        let of = |v: &[Point], t: &[u32]| [0, 1, 2].map(|k| v[t[k] as usize]);
        for (m, v, loaded) in &parts {
            for t in m.indices[..m.solid_indices].chunks(3).filter(|t| *loaded || !m.loaded.contains(&(t[0] as usize))) {
                canvas.triangle(&cam, of(v, t), Cull::Back, true, &|p, f| shade(p, f, cam.eye, true));
            }
        }
        if k == 1 {
            let s = Screen { center: WINDOW.0, right: [1.0, 0.0, 0.0], up: [0.0, 1.0, 0.0], half: WINDOW.1 };
            draw_screen(&mut canvas, &cam, &s, &|u, v, r| {
                let c = cat(u, v, r);
                [c[0], c[1], c[2], 1.0]
            });
        }
        for (m, v, _) in &parts {
            for cull in [Cull::Front, Cull::Back] {
                for t in m.indices[m.solid_indices..].chunks(3) {
                    canvas.triangle(&cam, of(v, t), cull, false, &|p, f| shade(p, f, cam.eye, false));
                }
            }
        }
        canvas.copy_to(&mut sheet, [W * k, 0]);
        sheet.write(font, name, 24.0, [W * k + 30, H - 42], [0.26, 0.29, 0.34]);
    }
    sheet.save(&folder.join("printer.png"));
}
