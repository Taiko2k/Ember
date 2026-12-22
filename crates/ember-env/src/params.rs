//! Look parameters for the sky and the floor grid, read from a TOML file at bake time.
//!
//! Every field has a built-in default matching FEATURES.md section 10, so a missing file or a
//! file that sets only a few keys is fine. Angles are in degrees, colours are linear RGB.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Params {
    pub sky: SkyParams,
    pub grid: GridParams,
}

impl Params {
    /// Parse a TOML document. Unknown keys are an error (catches typos).
    pub fn from_toml(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|e| format!("params: {e}"))
    }

    /// Keep the same grid geometry, user opacity, and sky resolution in both looks.
    pub fn afterglow(&self) -> Self {
        let mut dusk = Self::from_toml(include_str!("../afterglow.toml")).expect("built-in Afterglow parameters");
        dusk.sky.resolution = self.sky.resolution;
        dusk.grid = GridParams { color: dusk.grid.color, ..self.grid.clone() };
        dusk
    }

    /// The built-in defaults as a commented TOML file (written by `env-preview --write-params`).
    pub const DEFAULT_TOML: &'static str = include_str!("../env-params.toml");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Resolution {
    /// Ultra on GPUs with at least 6 GiB of memory, else high; falls back if the device can't.
    Auto,
    /// 12288x6144.
    Ultra,
    /// 8192x4096.
    High,
    /// 4096x4096.
    Low,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Aurora {
    /// Centre azimuth, degrees (0 = forward/-Z, positive = right/+X).
    pub azimuth: f32,
    /// Half width in azimuth, degrees.
    pub half_width: f32,
    /// Elevation of the lower rim, degrees.
    pub base_elevation: f32,
    /// Typical curtain height, degrees.
    pub height: f32,
    pub brightness: f32,
    /// Lower-rim softness, degrees (small = sharp).
    pub rim: f32,
    /// How much the lower edge folds up and down, degrees.
    pub fold: f32,
    pub seed: u32,
}

impl Default for Aurora {
    fn default() -> Self {
        Self { azimuth: 30.0, half_width: 30.0, base_elevation: 6.0, height: 14.0, brightness: 1.0, rim: 0.6, fold: 1.2, seed: 1 }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SkyParams {
    /// Twilight clouds and mountain ranges in place of the aurora curtains.
    pub clouds: bool,
    pub resolution: Resolution,
    pub seed: u32,
    /// Linear luminance below which the sky and ground fall off to black (0 = off).
    pub black_point: f32,
    /// Colour strength of the finished sky (1 = unchanged).
    pub saturation: f32,
    pub zenith: [f32; 3],
    pub horizon: [f32; 3],
    /// Exponent of the horizon to zenith gradient.
    pub gradient_power: f32,
    pub horizon_band: [f32; 3],
    /// Height of the faint horizon band, degrees.
    pub horizon_band_height: f32,
    pub ground_horizon: [f32; 3],
    pub ground_nadir: [f32; 3],
    /// Ground darkening falloff below the horizon, degrees.
    pub ground_falloff: f32,
    /// Horizon edge softness, degrees.
    pub horizon_softness: f32,

    pub star_warm: [f32; 3],
    pub star_cool: [f32; 3],
    /// Star core size (gaussian sigma), degrees. Floored at about half a texel.
    pub star_size: f32,
    /// Soft maximum of a star's linear value; stars never get brighter than this.
    pub star_max: f32,
    pub star_density: f32,
    pub star_brightness: f32,
    /// Strength of the faint tail.
    pub star_faint: f32,
    /// Extra star density inside the galactic band.
    pub star_band_boost: f32,

    /// Two points (azimuth, elevation in degrees) the galactic band passes through.
    pub band_through: [[f32; 2]; 2],
    /// Half width of the galactic band, degrees.
    pub band_width: f32,
    pub band_color: [f32; 3],
    /// 0..1, how dark the dust lane is.
    pub dust_strength: f32,
    /// Dust lane width as a fraction of the band width.
    pub dust_width: f32,
    /// Lane offset from the band centre, fraction of the band width.
    pub dust_offset: f32,
    /// 0..1, how cloudy the band is.
    pub band_clumpiness: f32,

    /// Amber twilight glow: azimuth, azimuth width, height above horizon, depth below (degrees).
    pub glow_azimuth: f32,
    pub glow_width: f32,
    pub glow_height: f32,
    pub glow_depth: f32,
    pub glow_color: [f32; 3],
    /// Strength of the wide faint halo around the glow.
    pub glow_halo: f32,

    pub aurora_teal: [f32; 3],
    pub aurora_violet: [f32; 3],
    /// Teal decay height as a fraction of the curtain height.
    pub aurora_teal_decay: f32,
    /// 0..1 contrast of the vertical rays.
    pub aurora_rays: f32,
    pub aurora: [Aurora; 2],
}

impl Default for SkyParams {
    fn default() -> Self {
        Self {
            resolution: Resolution::Auto,
            clouds: false,
            seed: 7,
            black_point: 0.005,
            saturation: 1.15,
            zenith: [0.0012, 0.0018, 0.0036],
            horizon: [0.0026, 0.0031, 0.0046],
            gradient_power: 0.6,
            horizon_band: [0.0045, 0.0048, 0.0058],
            horizon_band_height: 5.0,
            ground_horizon: [0.0048, 0.0051, 0.0060],
            ground_nadir: [0.0024, 0.0026, 0.0032],
            ground_falloff: 18.0,
            horizon_softness: 0.25,

            star_warm: [1.0, 0.708, 0.479],  // #FFDBB8
            star_cool: [0.708, 0.807, 1.0],  // #DBE8FF
            star_size: 0.02,
            star_max: 0.42,
            star_density: 1.0,
            star_brightness: 1.1,
            star_faint: 1.0,
            star_band_boost: 2.0,

            band_through: [[-35.0, 50.0], [55.0, 2.0]],
            band_width: 13.0,
            band_color: [0.0055, 0.0052, 0.0068],
            dust_strength: 0.85,
            dust_width: 0.28,
            dust_offset: 0.1,
            band_clumpiness: 0.7,

            glow_azimuth: -40.0,
            glow_width: 32.0,
            glow_height: 5.0,
            glow_depth: 1.2,
            glow_color: [0.018, 0.0125, 0.0085],
            glow_halo: 0.35,

            aurora_teal: [0.005, 0.031, 0.023],
            aurora_violet: [0.0050, 0.0030, 0.011],
            aurora_teal_decay: 0.8,
            aurora_rays: 0.6,
            aurora: [
                Aurora { azimuth: 25.0, half_width: 34.0, base_elevation: 6.0, height: 11.0, brightness: 1.0, rim: 0.8, fold: 1.4, seed: 11 },
                Aurora { azimuth: 78.0, half_width: 24.0, base_elevation: 4.5, height: 9.0, brightness: 0.7, rim: 0.7, fold: 1.0, seed: 29 },
            ],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct GridParams {
    /// Ignored: the grid is no longer a texture. Accepted so older files still load.
    #[serde(skip_serializing)]
    pub resolution: Option<Resolution>,
    /// Linear RGB line colour.
    pub color: [f32; 3],
    /// Peak opacity of a line.
    pub opacity: f32,
    /// User scale on `opacity` (settings key `grid_opacity`).
    pub grid_opacity: f32,
    /// Quad edge length, metres.
    pub size: f32,
    /// Cell size, metres.
    pub cell: f32,
    /// Line width near the viewer, metres.
    pub line_width: f32,
    /// Eye height used to widen lines with distance, metres.
    pub eye_height: f32,
    /// Fade from `fade_start` (opaque) to `fade_end` (gone), metres from the eye, with this power.
    pub fade_start: f32,
    pub fade_end: f32,
    pub fade_power: f32,
    /// Floor height in the caller's space, metres.
    pub floor_y: f32,
}

impl Default for GridParams {
    fn default() -> Self {
        Self {
            resolution: None,
            color: [0.39, 0.50, 0.62],
            opacity: 0.15,
            grid_opacity: 1.0,
            size: 32.0,
            cell: 0.5,
            line_width: 0.0026,
            eye_height: 1.6,
            fade_start: 1.0,
            fade_end: 13.0,
            fade_power: 1.5,
            floor_y: 0.0,
        }
    }
}

// ------------------------------------------------------------------------- GPU layouts

/// std140 mirror of `SkyBake` in sky_bake.frag (all vec4).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct SkyBakeGpu {
    pub v: [[f32; 4]; 22],
}

/// std140 mirror of `DrawParams` in the draw shaders.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct DrawGpu {
    pub v: [[f32; 4]; 4],
}

fn rad(d: f32) -> f32 {
    d.to_radians()
}

fn c4(c: [f32; 3], w: f32) -> [f32; 4] {
    [c[0], c[1], c[2], w]
}

fn dir(az_el: [f32; 2]) -> glam::Vec3 {
    let (az, el) = (rad(az_el[0]), rad(az_el[1]));
    glam::Vec3::new(el.cos() * az.sin(), el.sin(), -el.cos() * az.cos())
}

impl SkyParams {
    pub(crate) fn gpu(&self, w: u32, h: u32) -> SkyBakeGpu {
        let n = dir(self.band_through[0]).cross(dir(self.band_through[1])).normalize_or(glam::Vec3::X);
        let mut v = [[0.0f32; 4]; 22];
        v[0] = [w as f32, h as f32, self.seed as f32, self.clouds as u8 as f32];
        v[1] = c4(self.zenith, self.black_point.max(0.0));
        v[2] = c4(self.horizon, self.gradient_power);
        v[3] = c4(self.horizon_band, rad(self.horizon_band_height));
        v[4] = c4(self.ground_horizon, rad(self.ground_falloff));
        v[5] = c4(self.ground_nadir, rad(self.horizon_softness));
        v[6] = c4(self.star_warm, rad(self.star_size));
        v[7] = c4(self.star_cool, self.star_max);
        v[8] = [self.star_density, self.star_brightness, self.star_faint, self.star_band_boost];
        v[9] = [n.x, n.y, n.z, rad(self.band_width)];
        v[10] = c4(self.band_color, self.saturation);
        v[11] = [self.dust_strength, self.dust_width, self.dust_offset, self.band_clumpiness];
        v[12] = [rad(self.glow_azimuth), rad(self.glow_width), rad(self.glow_height), rad(self.glow_depth)];
        v[13] = c4(self.glow_color, self.glow_halo);
        v[14] = c4(self.aurora_teal, self.aurora_teal_decay);
        v[15] = c4(self.aurora_violet, self.aurora_rays);
        for (i, a) in self.aurora.iter().enumerate() {
            v[16 + i] = [rad(a.azimuth), rad(a.half_width), rad(a.base_elevation), rad(a.height)];
            v[18 + i] = [a.brightness, rad(a.rim), rad(a.fold), a.seed as f32];
        }
        SkyBakeGpu { v }
    }
}

pub(crate) fn draw_gpu(g: &GridParams, dither_mode: f32, dither_steps: f32) -> DrawGpu {
    DrawGpu {
        v: [
            c4(g.color, g.opacity * g.grid_opacity),
            [g.fade_start, g.fade_end, g.fade_power, g.size * 0.5],
            [g.floor_y, g.cell.max(1e-3), g.line_width, g.eye_height.max(1e-3)],
            [dither_mode, dither_steps, 0.0, 0.0],
        ],
    }
}
