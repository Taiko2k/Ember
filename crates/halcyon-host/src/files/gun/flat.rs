//! Pictures of the gun for a runtime that shows no models of ours, only panels (SteamVR overlays).
//! It is drawn straight from the front of its screens, and shown in their plane: so the panes around
//! them are where the screens are, from wherever one looks. Drawn once, on a thread, with the shading
//! of the renderer (shaders/mesh.frag).

use glam::{Mat3, Quat, Vec2, Vec3};

use super::model::{Model, Screen};

/// The longer side, px.
const LONG: f32 = 420.0;
/// m.
const BEHIND: f32 = 0.001;
const LIGHT: Vec3 = Vec3::new(-0.43, 0.76, 0.48);

pub struct Drawing {
    /// Its place among the models.
    pub mode: usize,
    pub png: Vec<u8>,
    /// Half its size, m.
    pub half: Vec2,
    /// Its middle, just behind the picture's screen, in the model's frame.
    pub middle: Vec3,
}

/// How a screen is turned in the model's frame.
pub fn turned(s: &Screen) -> Quat {
    let (right, up) = (Vec3::from(s.right), Vec3::from(s.up));
    Quat::from_mat3(&Mat3::from_cols(right, up, right.cross(up))).normalize()
}

pub fn drawings(models: &[Model]) -> Vec<Drawing> {
    let one = |(mode, m): (usize, &Model)| {
        let screen = &m.picture_screen;
        let turn = turned(screen);
        let (png, half, middle) = draw(m, turn.inverse())?;
        let front = turn * Vec3::Z;
        let behind = front.dot(Vec3::from(screen.center) - middle) - BEHIND;
        Some(Drawing { mode, png, half, middle: middle + front * behind })
    };
    models.iter().enumerate().filter_map(one).collect()
}

fn draw(model: &Model, turn: Quat) -> Option<(Vec<u8>, Vec2, Vec3)> {
    let points: Vec<Vec3> = model.vertices.iter().map(|v| turn * Vec3::from(v.pos)).collect();
    let (low, high) = points.iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(l, h), p| (l.min(*p), h.max(*p)));
    let (size, middle) = ((high - low).truncate(), (low + high) * 0.5);
    let scale = LONG / size.max_element().max(1e-3);
    let (w, h) = ((size.x * scale) as usize + 2, (size.y * scale) as usize + 2);
    let mut depth = vec![f32::NEG_INFINITY; w * h];
    let mut out = vec![[0f32; 4]; w * h];
    let (solid, glass) = model.indices.split_at(model.solid_indices);
    // Glass from the back to the front.
    let mut glass: Vec<&[u32]> = glass.chunks_exact(3).collect();
    let near = |t: &[u32]| t.iter().map(|i| points[*i as usize].z).sum::<f32>();
    glass.sort_by(|a, b| near(a).total_cmp(&near(b)));
    for (t, clear) in solid.chunks_exact(3).map(|t| (t, false)).chain(glass.into_iter().map(|t| (t, true))) {
        let v = [t[0], t[1], t[2]].map(|i| &model.vertices[i as usize]);
        let p = [t[0], t[1], t[2]].map(|i| {
            let p = (points[i as usize] - middle) * scale;
            Vec3::new(w as f32 * 0.5 + p.x, h as f32 * 0.5 - p.y, p.z)
        });
        let area = (p[1] - p[0]).truncate().perp_dot((p[2] - p[0]).truncate());
        if area.abs() < 1e-6 {
            continue;
        }
        let (from, to) = (p[0].min(p[1]).min(p[2]).max(Vec3::ZERO), p[0].max(p[1]).max(p[2]));
        for y in from.y as usize..=(to.y as usize).min(h - 1) {
            for x in from.x as usize..=(to.x as usize).min(w - 1) {
                let at = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                let part = |a: Vec3, b: Vec3| (b - a).truncate().perp_dot(at - a.truncate()) / area;
                let k = [part(p[1], p[2]), part(p[2], p[0]), part(p[0], p[1])];
                let i = y * w + x;
                let z = p[0].z * k[0] + p[1].z * k[1] + p[2].z * k[2];
                if k.iter().any(|k| *k < 0.0) || z <= depth[i] {
                    continue;
                }
                let n = turn * (Vec3::from(v[0].normal) * k[0] + Vec3::from(v[1].normal) * k[1] + Vec3::from(v[2].normal) * k[2]);
                let (rgb, a) = shade(v[0].color, v[0].emissive, n.normalize_or(Vec3::Z));
                if !clear {
                    depth[i] = z;
                }
                let under = out[i];
                for c in 0..3 {
                    out[i][c] = rgb[c] * a + under[c] * (1.0 - a);
                }
                out[i][3] = a + under[3] * (1.0 - a);
            }
        }
    }
    // A PNG is not premultiplied, and in sRGB.
    let px: Vec<u8> = out.iter().flat_map(|p| [p[0], p[1], p[2]].map(|c| ((c / p[3].max(1e-4)).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8).into_iter().chain([(p[3] * 255.0) as u8])).collect();
    let mut png = Vec::new();
    let mut e = png::Encoder::new(&mut png, w as u32, h as u32);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.write_header().ok()?.write_image_data(&px).ok()?;
    Some((png, Vec2::new(w as f32, h as f32) * 0.5 / scale, turn.inverse() * middle))
}

fn shade(color: [f32; 4], e: f32, n: Vec3) -> (Vec3, f32) {
    let (rgb, a, n) = (Vec3::from_slice(&color), color[3], if n.z < 0.0 { -n } else { n });
    let f = (1.0 - n.z).powi(3);
    let s = (1.0 - e) * 0.9 * n.dot((Vec3::Z + LIGHT).normalize()).max(0.0).powi(90);
    let light = 0.30 + 0.70 * n.dot(LIGHT).max(0.0) + 0.15 * n.y.max(0.0);
    let rim = rgb.lerp(Vec3::new(1.0, 0.86, 0.72), 0.45);
    let glass = if a < 1.0 { 1.0 } else { 0.25 };
    let out = rgb * (light + (1.0 - light) * e) + rim * f * glass * (1.0 - e) + Vec3::splat(s);
    (out, if a < 1.0 { (a + (1.0 - a) * 0.75 * f + s).min(1.0) } else { 1.0 })
}
