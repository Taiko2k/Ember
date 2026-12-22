//! A small, soft lighting map of the sky, computed on the CPU from the sky parameters alone.
//!
//! This is the glass material's backdrop (FEATURES 9.8): a low-resolution equirect of the
//! sky's broad light, not its detail. It follows the built-in `sky_bake.frag` term by term but
//! replaces every noise and star field by its average, so the result is already smooth, needs
//! no GPU work or readback, and costs a few milliseconds at 256 x 128 (see the timing test).
//!
//! What is approximated: noise-driven structure (galactic band warp, clouds and rifts, aurora
//! fold and ray noise) becomes its mean, and stars become their mean radiance. A shader
//! override of `sky_bake.frag` is not reflected; only the parameters are.

use crate::params::SkyParams;
use std::f32::consts::PI;

/// Equirect radiance map: linear RGB with alpha 1, row-major from the top (zenith), u = 0.5
/// looking forward (-Z), azimuth increasing to the right (+X). Same layout as the baked sky.
#[derive(Clone, Debug)]
pub struct LightingMap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<[f32; 4]>,
}

/// Rows of the high-resolution bake; star cores are floored at about half its texel.
const BAKE_ROWS: f32 = 6144.0;
/// Sub-samples per texel along each axis (box prefilter).
const SUB: u32 = 2;

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn wrap_pi(a: f32) -> f32 {
    a - 2.0 * PI * ((a + PI) / (2.0 * PI)).floor()
}

fn dir(az_el: [f32; 2]) -> [f32; 3] {
    let (az, el) = (az_el[0].to_radians(), az_el[1].to_radians());
    [el.cos() * az.sin(), el.sin(), -el.cos() * az.cos()]
}

fn add(acc: &mut [f32; 3], c: [f32; 3], k: f32) {
    for i in 0..3 {
        acc[i] += c[i] * k;
    }
}

/// Parameters converted once (radians, band normal, mean star radiance).
struct Sky<'a> {
    p: &'a SkyParams,
    band_n: [f32; 3],
    band_w: f32,
    /// Mean radiance of each star layer (before the in-band boost) and the mean star tint.
    star_layers: [f32; 3],
    star_tint: [f32; 3],
    hband_h: f32,
    ground_falloff: f32,
    soft: f32,
    glow: [f32; 4],
}

impl<'a> Sky<'a> {
    fn new(p: &'a SkyParams) -> Self {
        let (a, b) = (dir(p.band_through[0]), dir(p.band_through[1]));
        let c = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        let len = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt();
        let band_n = if len > 1e-6 { c.map(|v| v / len) } else { [1.0, 0.0, 0.0] };
        Self {
            p,
            band_n,
            band_w: p.band_width.to_radians(),
            star_layers: star_layers(p),
            star_tint: std::array::from_fn(|i| 0.5 * (p.star_warm[i] + p.star_cool[i])),
            hband_h: p.horizon_band_height.to_radians().max(1e-4),
            ground_falloff: p.ground_falloff.to_radians().max(1e-4),
            soft: p.horizon_softness.to_radians().max(1e-5),
            glow: [
                p.glow_azimuth.to_radians(),
                p.glow_width.to_radians().max(1e-4),
                p.glow_height.to_radians().max(1e-4),
                p.glow_depth.to_radians().max(1e-4),
            ],
        }
    }

    /// Mean galactic band brightness and in-band weight in direction `d`.
    fn galaxy(&self, d: [f32; 3]) -> (f32, f32) {
        let p = self.p;
        let s = d[0] * self.band_n[0] + d[1] * self.band_n[1] + d[2] * self.band_n[2];
        // Mean width factor 0.75 + 0.6 * E[fbm] with E[fbm] = 0.5.
        let width = (self.band_w * 1.05).max(1e-4);
        let core = (-(s * s) / (width * width)).exp();
        // E[smoothstep(0.25, 0.75, fbm)] is about 0.5 for a fbm centred on 0.5.
        let clump = 1.0 + (0.8 - 1.0) * p.band_clumpiness;
        let lane_c = p.dust_offset * width;
        let lane_w = (width * p.dust_width).max(1e-5);
        let lane = (-((s - lane_c) / lane_w).powi(2)).exp();
        let mut b = core * clump * (1.0 - p.dust_strength * lane * 0.775);
        // Rifts: smoothstep(0.55, 0.8, fbm) averages about 0.1.
        b *= 1.0 - 0.045 * p.dust_strength * core;
        (b, core)
    }

    /// Everything that depends on elevation only.
    fn row(&self, el: f32) -> Row {
        let p = self.p;
        let e = el.max(0.0);
        let grad = (e / (0.5 * PI)).clamp(0.0, 1.0).powf(p.gradient_power);
        let mut sky: [f32; 3] = std::array::from_fn(|i| p.horizon[i] + (p.zenith[i] - p.horizon[i]) * grad);
        add(&mut sky, p.horizon_band, (-e / self.hband_h).exp());
        let g = (-el).max(0.0);
        let t = (-g / self.ground_falloff).exp();
        let mut ground: [f32; 3] =
            std::array::from_fn(|i| p.ground_nadir[i] + (p.ground_horizon[i] - p.ground_nadir[i]) * t);
        add(&mut ground, p.horizon_band, 0.6 * (-g / (0.25 * self.hband_h)).exp());
        let [_, _, gh, gd] = self.glow;
        Row {
            el,
            sin: el.sin(),
            cos: el.cos(),
            sky_w: smoothstep(-self.soft, self.soft, el),
            ext: smoothstep(0.0, 0.25, e) * 0.85 + 0.15 * smoothstep(0.0, 0.04, e),
            sky,
            ground,
            gel: (-e / gh).exp(),
            gel2: (-e / (3.5 * gh)).exp(),
            ground_glow: (if p.clouds { 0.018 } else { 0.5 }) * (-g / gd).exp(),
        }
    }

    /// Everything that depends on azimuth only.
    fn col(&self, az: f32) -> Col {
        let [gaz_c, gw, _, _] = self.glow;
        let da = wrap_pi(az - gaz_c);
        let curtains = std::array::from_fn(|k| {
            let a = self.p.aurora.get(k)?;
            let x = wrap_pi(az - a.azimuth.to_radians()) / a.half_width.to_radians().max(1e-4);
            if x.abs() > 1.3 {
                return None;
            }
            let env = smoothstep(1.05, 0.15, x.abs()) * a.brightness;
            let base = a.base_elevation.to_radians() + a.fold.to_radians() * (x * 1.8 + k as f32 * 1.7).sin() * 0.5;
            (env > 0.0).then_some((env, base))
        });
        Col {
            sin: az.sin(),
            cos: az.cos(),
            gaz: (-(da * da) / (gw * gw)).exp(),
            gaz2: (-(da * da) / (4.0 * gw * gw)).exp(),
            curtains,
        }
    }

    /// Mean aurora curtain `k` at elevation `el`, given its envelope and lower-rim elevation.
    fn curtain(&self, k: usize, env: f32, base: f32, el: f32) -> [f32; 3] {
        let p = self.p;
        let a = &p.aurora[k];
        let (height, rim) = (a.height.to_radians().max(1e-4), a.rim.to_radians().max(1e-5));
        let t = el - base;
        // Ray noise averages to (0.35 + 1.3 * 0.5) * (0.8 + 0.4 * 0.5) = 1.
        let lower = if t < 0.0 { (-(t * t) / (rim * rim)).exp() } else { 1.0 };
        let tt = t.max(0.0) / height;
        let teal = lower * (-tt / p.aurora_teal_decay.max(1e-4)).exp() * smoothstep(0.0, 0.08, tt + 0.08);
        let violet = lower * (-((tt - 0.9) / 0.6).powi(2)).exp() * smoothstep(2.2, 0.8, tt);
        std::array::from_fn(|i| (p.aurora_teal[i] * teal + p.aurora_violet[i] * violet) * env)
    }

    /// The black point and saturation applied at the end of the bake.
    fn radiance(&self, r: &Row, c: &Col) -> [f32; 3] {
        let c = self.raw_radiance(r, c).map(|v| v.max(0.0));
        let lum = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        let toe = lum / (lum + self.p.black_point.max(0.0)).max(1e-6);
        c.map(|v| (toe * (lum + (v - lum) * self.p.saturation)).max(0.0))
    }

    fn raw_radiance(&self, r: &Row, c: &Col) -> [f32; 3] {
        let p = self.p;
        let mut ground = r.ground;
        add(&mut ground, p.glow_color, c.gaz * r.ground_glow);
        if p.clouds {
            // Mean cloud cover and a soft band of mountain haze. The host uses
            // the baked texture for the exact silhouettes and local lighting.
            let e = r.el.max(0.0);
            let mut sky = r.sky;
            add(&mut sky, self.star_tint, self.star_layers.iter().sum::<f32>() * smoothstep(0.16, 0.56, e));
            add(&mut sky, p.glow_color, c.gaz * r.gel + p.glow_halo * c.gaz2 * r.gel2);
            let cover = 0.78 * (1.0 - smoothstep(0.28, 0.72, e));
            let mut clouds = [0.006, 0.0038, 0.0073];
            add(&mut clouds, [0.089, 0.008, 0.009], c.gaz * r.gel2);
            let peaks = smoothstep(0.008, 0.095, e + 0.02 * c.gaz);
            return std::array::from_fn(|i| {
                let dusk = sky[i] + (clouds[i] - sky[i]) * cover;
                ground[i] + (dusk - ground[i]) * peaks * r.sky_w
            });
        }
        let d = [r.cos * c.sin, r.sin, -r.cos * c.cos];
        let mut sky = r.sky;
        let (mw, in_band) = self.galaxy(d);
        add(&mut sky, p.band_color, mw * r.ext);
        // Star density rises inside the band: the medium layer by half, the faint one fully.
        let boost = 1.0 + p.star_band_boost * in_band * mw;
        let [bright, medium, faint] = self.star_layers;
        let stars = bright + medium * 0.5 * (1.0 + boost) + faint * boost;
        add(&mut sky, self.star_tint, stars * r.ext);
        add(&mut sky, p.glow_color, c.gaz * r.gel + p.glow_halo * c.gaz2 * r.gel2);
        for (k, curtain) in c.curtains.iter().enumerate() {
            if let Some((env, base)) = *curtain {
                add(&mut sky, self.curtain(k, env, base, r.el), 1.0);
            }
        }
        std::array::from_fn(|i| (ground[i] + (sky[i] - ground[i]) * r.sky_w).max(0.0))
    }
}

struct Row {
    el: f32,
    sin: f32,
    cos: f32,
    sky_w: f32,
    ext: f32,
    sky: [f32; 3],
    ground: [f32; 3],
    gel: f32,
    gel2: f32,
    ground_glow: f32,
}

struct Col {
    sin: f32,
    cos: f32,
    gaz: f32,
    gaz2: f32,
    /// Per aurora curtain: envelope times brightness and lower-rim elevation, if it is here.
    curtains: [Option<(f32, f32)>; 2],
}

/// Mean radiance of the three star layers outside the galactic band: stars per steradian
/// (about N^2 times the keep probability for a shell of cells at radius N) times the mean
/// magnitude bright / (gamma + 1) times a gaussian's solid angle 2 pi sigma^2. The soft clamp
/// on bright cores is ignored (it trims the brightest few percent).
fn star_layers(p: &SkyParams) -> [f32; 3] {
    let sigma = p.star_size.to_radians().max(0.55 * PI / BAKE_ROWS);
    let n = p.star_density.max(0.0).sqrt();
    let layers = [(22.0 * n, 0.35, p.star_brightness, 5.0), (45.0 * n, 0.45, p.star_brightness * 0.25, 3.0), (
        95.0 * n,
        0.5 * 0.6,
        p.star_brightness * 0.06 * p.star_faint,
        1.5,
    )];
    layers.map(|(radius, prob, bright, gamma)| {
        let sg = sigma * (1.0 + 0.35 / (gamma * 0.5 + 1.0));
        radius * radius * prob * bright / (gamma + 1.0) * 2.0 * PI * sg * sg
    })
}

/// Compute the lighting map for `sky` at `width` x `height` (e.g. 256 x 128). Each texel is the
/// mean of a 2 x 2 grid of directions inside it. Zero sizes give an empty map.
pub fn lighting_map(sky: &SkyParams, width: u32, height: u32) -> LightingMap {
    let s = Sky::new(sky);
    let (w, h) = (width as usize, height as usize);
    let sub = SUB as usize;
    let rows: Vec<Row> = (0..h * sub).map(|i| s.row((0.5 - (i as f32 + 0.5) / (h * sub) as f32) * PI)).collect();
    let cols: Vec<Col> = (0..w * sub).map(|i| s.col(((i as f32 + 0.5) / (w * sub) as f32 - 0.5) * 2.0 * PI)).collect();
    let inv = 1.0 / (sub * sub) as f32;
    let mut rgba = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0.0f32; 3];
            for r in &rows[y * sub..(y + 1) * sub] {
                for c in &cols[x * sub..(x + 1) * sub] {
                    add(&mut acc, s.radiance(r, c), inv);
                }
            }
            rgba.push([acc[0], acc[1], acc[2], 1.0]);
        }
    }
    LightingMap { width, height, rgba }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_map_is_finite_lit_and_fast() {
        let p = SkyParams::default();
        let t = std::time::Instant::now();
        let m = lighting_map(&p, 256, 128);
        let ms = t.elapsed().as_secs_f64() * 1e3;
        eprintln!("lighting_map 256x128: {ms:.1} ms");
        assert_eq!(m.rgba.len(), 256 * 128);
        assert!(m.rgba.iter().all(|c| c.iter().all(|v| v.is_finite() && *v >= 0.0) && c[3] == 1.0));
        // The amber glow sits at azimuth -40 deg just above the horizon: brighter than the sky
        // opposite it, and warmer (red over blue).
        let at = |az: f32, el: f32| {
            let x = (((az / 360.0) + 0.5) * 256.0) as usize;
            let y = ((0.5 - el / 180.0) * 128.0) as usize;
            m.rgba[y * 256 + x]
        };
        let glow = at(-40.0, 2.0);
        let opposite = at(140.0, 2.0);
        assert!(glow[0] > 2.0 * opposite[0] && glow[0] > glow[2], "{glow:?} vs {opposite:?}");
        // The aurora (around +25 deg, a few degrees up) is green-dominant.
        let aurora = at(25.0, 9.0);
        assert!(aurora[1] > aurora[0] && aurora[1] > at(-150.0, 9.0)[1], "{aurora:?}");
        // Zero size is fine.
        assert!(lighting_map(&p, 0, 0).rgba.is_empty());
    }
}
