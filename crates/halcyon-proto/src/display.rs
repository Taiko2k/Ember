//! Retained display list for one UI panel (PLAN 6.3 "Boundary").
//!
//! The wasm module lays out a panel (taffy + cosmic-text) and sends the host one `DisplayList`
//! per change. The host only draws: SDF shapes, rasterizes glyphs, rasterizes icons, and
//! evaluates the glass material. No layout or text shaping happens on the host.
//!
//! Conventions
//! - Coordinates are panel *logical* pixels, origin top-left, y down. The host renders at
//!   `size * scale` physical pixels (supersampling, FEATURES 3: scale 2.0).
//! - Colours are sRGB-encoded, *straight* (non-premultiplied) alpha, 8 bit. The host converts to
//!   linear light, premultiplies, and blends in linear light.
//! - Text is *pre-shaped*: the module sends glyph ids and positions. Rationale: layout needs
//!   exact text metrics (flex sizing, ellipsis, hit regions), and those must be identical in
//!   the module and on screen. Shaping once, in the module, guarantees that and keeps the host
//!   free of cosmic-text/harfrust; the host rasterizes glyph outlines with swash from the same
//!   font bytes (`FontId` indexes the font table both sides load, see `FontTableInfo`).
//!   Both sides can embed the same bundled font or otherwise agree on the exact ordered font table.
//! - Serialization: serde, postcard-friendly (no `skip_serializing_if`, no untagged enums).
//!
//! Versioning: `DISPLAY_LIST_VERSION` changes whenever any type here changes shape. The host
//! rejects a module whose `DisplayList::version` differs.

use serde::{Deserialize, Serialize};

pub const DISPLAY_LIST_VERSION: u32 = 4;
pub const MAX_GRADIENT_STOPS: usize = 4;
pub const MAX_CLIP_DEPTH: usize = 32;

/// sRGB, straight alpha.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgba(pub [u8; 4]);

impl Rgba {
    pub const TRANSPARENT: Rgba = Rgba([0, 0, 0, 0]);
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Rgba([r, g, b, a])
    }
    /// Parse `#RGB`, `#RRGGBB` or `#RRGGBBAA`.
    pub fn from_hex(s: &str) -> Option<Rgba> {
        let h = s.strip_prefix('#')?;
        let p = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
        match h.len() {
            3 => {
                let n = |i: usize| {
                    u8::from_str_radix(h.get(i..i + 1)?, 16)
                        .ok()
                        .map(|v| v * 17)
                };
                Some(Rgba([n(0)?, n(1)?, n(2)?, 255]))
            }
            6 => Some(Rgba([p(0)?, p(2)?, p(4)?, 255])),
            8 => Some(Rgba([p(0)?, p(2)?, p(4)?, p(6)?])),
            _ => None,
        }
    }
    pub fn with_alpha(self, a: f32) -> Rgba {
        let mut c = self;
        c.0[3] = (self.0[3] as f32 * a.clamp(0.0, 1.0)).round() as u8;
        c
    }
    pub fn a(self) -> f32 {
        self.0[3] as f32 / 255.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stop {
    /// 0..1 along the gradient.
    pub at: f32,
    pub color: Rgba,
}

/// Fill of a rectangle. Gradient geometry is relative to the rect (0..1 on each axis), so the
/// same fill token works for any size. Gradients interpolate in linear premultiplied light.
/// Gradients support one to four stops in ascending order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Fill {
    None,
    Solid(Rgba),
    Linear {
        from: [f32; 2],
        to: [f32; 2],
        stops: Vec<Stop>,
    },
    /// Elliptical: `radius` is the half-extent on each axis, relative to the rect size.
    Radial {
        center: [f32; 2],
        radius: [f32; 2],
        stops: Vec<Stop>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Border {
    pub width: f32,
    pub color: Rgba,
}

/// Soft shadow or glow behind a rounded rect (blurred rounded-rect, analytic).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shadow {
    pub offset: [f32; 2],
    /// Gaussian sigma-ish blur radius in px.
    pub blur: f32,
    pub spread: f32,
    pub color: Rgba,
}

/// Per-corner radii: top-left, top-right, bottom-right, bottom-left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Radii(pub [f32; 4]);

impl Radii {
    pub fn all(r: f32) -> Self {
        Radii([r; 4])
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && py >= self.y && px < self.right() && py < self.bottom()
    }
    /// Rounded hit test matching the renderer's per-corner radius clamp.
    pub fn contains_rounded(&self, px: f32, py: f32, radii: Radii) -> bool {
        if !self.contains(px, py) {
            return false;
        }
        let half = [self.w * 0.5, self.h * 0.5];
        let x = px - self.x - half[0];
        let y = py - self.y - half[1];
        let corner = match (x < 0.0, y < 0.0) {
            (true, true) => 0,
            (false, true) => 1,
            (false, false) => 2,
            (true, false) => 3,
        };
        let rad = radii.0[corner].clamp(0.0, half[0].min(half[1]));
        let dx = (x.abs() - half[0] + rad).max(0.0);
        let dy = (y.abs() - half[1] + rad).max(0.0);
        dx * dx + dy * dy <= rad * rad
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        Rect {
            x,
            y,
            w: (self.right().min(o.right()) - x).max(0.0),
            h: (self.bottom().min(o.bottom()) - y).max(0.0),
        }
    }
}

/// Index into the font table shared by module and host (0 = Adwaita Sans).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FontId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Glyph {
    pub id: u16,
    /// Pen position of the glyph origin relative to `GlyphRun::origin`, logical px.
    pub x: f32,
    pub y: f32,
}

/// A run of glyphs in one font/size/weight/colour, already shaped and positioned.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlyphRun {
    pub font: FontId,
    /// em size in logical px.
    pub size: f32,
    /// Variable-font `wght` axis value (400, 500, 600...).
    pub weight: u16,
    /// Baseline origin of the run, logical px.
    pub origin: [f32; 2],
    pub color: Rgba,
    pub glyphs: Vec<Glyph>,
}

/// Image or icon by id, resolved by the host: `"app:<desktop-id>"`, `"icon:<name>"`, or a
/// module-registered id. `tint = Some(c)` recolours a monochrome (symbolic) icon with `c`;
/// `None` draws it in its own colours.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Image {
    pub id: String,
    pub rect: Rect,
    pub tint: Option<Rgba>,
}

/// Light shining up into a glass body from its bottom edge. Distances are in logical px.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Underglow {
    /// Light inside the body, and the lit line along the bottom edge.
    pub color: Rgba,
    pub edge: Rgba,
    /// Two falloffs added together: a bright one at the edge and a faint one reaching further up.
    pub near: f32,
    pub near_px: f32,
    pub far: f32,
    pub far_px: f32,
    /// How much brighter the body tint is at the top than at the bottom (0 = even).
    pub lift: f32,
}

/// Smoked-glass material parameters (FEATURES 9). All colours/gains come from the theme.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlassParams {
    pub radii: Radii,
    /// 0 = clear, 1 = smokiest.
    pub smoke: f32,
    /// Body tint over the backdrop, including an optional tint strength in alpha.
    pub tint: Rgba,
    /// Opacity at the given smoke is `opacity_base + opacity_smoke * smoke`.
    pub opacity_base: f32,
    pub opacity_smoke: f32,
    /// Gain applied to the environment's diffuse lighting of the body (rgb), times
    /// `(1 - env_smoke_falloff * smoke)`.
    pub env_gain: [f32; 3],
    pub env_smoke_falloff: f32,
    /// Radial top light: colour, ellipse half-size relative to the rect, fade end (0..1).
    pub top_light: Rgba,
    pub top_light_radius: [f32; 2],
    pub top_light_fade: f32,
    /// Reflected pool of colour below the content (centre x relative, strength 0..1).
    pub pool: Rgba,
    pub pool_center_x: f32,
    pub pool_center_y: f32,
    pub pool_radius: [f32; 2],
    /// 1 px top-edge highlight colour (follows the top arc only).
    pub highlight: Rgba,
    pub highlight_px: f32,
    pub bevel_px: f32,
    pub fresnel_f0: f32,
    /// Strength of the reflected environment (before Fresnel).
    pub reflect_gain: f32,
    pub saturation: f32,
    /// Lit-from-below glass. It replaces `top_light`, `pool` and the reflection; `highlight`
    /// then colours the whole rim, brightest along the top.
    pub glow: Option<Underglow>,
    /// Soft shadow under the island, drawn first (spill colour is just another shadow).
    pub shadow: Option<Shadow>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Primitive {
    Rect {
        rect: Rect,
        radii: Radii,
        fill: Fill,
        border: Option<Border>,
        shadow: Option<Shadow>,
    },
    Text(GlyphRun),
    Image(Image),
    /// Push a rounded-rect clip; everything until the matching `PopClip` is clipped to the
    /// intersection of all active clips.
    PushClip {
        rect: Rect,
        radii: Radii,
    },
    PopClip,
    Glass {
        rect: Rect,
        params: GlassParams,
    },
    /// Antialiased segment with round end caps, in panel pixels.
    Line { from: [f32; 2], to: [f32; 2], width: f32, color: Rgba },
    /// An invisible hit area. A panel with any hit areas passes input through other pixels.
    InputRegion(Rect),
    /// A soft shadow in the shape of the letters, in the run's colour. `blur` is about its sigma, px.
    TextHalo { run: GlyphRun, blur: f32 },
    /// The same for a symbolic icon, in its tint. One with its own colours has none.
    ImageHalo { image: Image, blur: f32 },
    /// A clip like `PushClip`, but what is in it fades out over so many px above the lower and
    /// below the upper edge (0 = cut off there).
    PushFade { rect: Rect, top: f32, bottom: f32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisplayList {
    pub version: u32,
    /// Panel size, logical px.
    pub size: [f32; 2],
    /// Recommended supersampling factor (physical px per logical px).
    pub scale: f32,
    /// Strength of perceptual glyph-coverage compensation, in the range 0..=1.5.
    pub text_gamma: f32,
    /// Ordered font-table fingerprint. Required when there are text primitives.
    pub font_table_hash: Option<u64>,
    pub prims: Vec<Primitive>,
}

impl DisplayList {
    /// How many primitives at the start are a plate behind everything else: 1 or 0.
    pub fn back_plate(&self) -> usize {
        let plate = |p: &Primitive| matches!(p, Primitive::Rect { rect, fill, shadow: None, .. } if *fill != Fill::None && [rect.x, rect.y, rect.w, rect.h] == [0.0, 0.0, self.size[0], self.size[1]]);
        usize::from(self.prims.len() > 1 && self.prims.first().is_some_and(plate))
    }

    pub fn new(size: [f32; 2], scale: f32) -> Self {
        DisplayList {
            version: DISPLAY_LIST_VERSION,
            size,
            scale,
            text_gamma: 1.0,
            font_table_hash: None,
            prims: Vec::new(),
        }
    }
}

/// Describes the font table: both sides must load identical bytes. The host compares `hash`
/// (FNV-1a 64 over the length-prefixed files in table order).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontTableInfo {
    pub family: String,
    pub hash: u64,
}

pub fn fnv1a64(bytes: &[u8]) -> u64 {
    hash_bytes(0xcbf29ce484222325, bytes)
}

pub fn font_table_hash<'a>(files: impl IntoIterator<Item = &'a [u8]>) -> u64 {
    files.into_iter().fold(fnv1a64(&[]), |hash, file| {
        hash_bytes(hash_bytes(hash, &(file.len() as u64).to_le_bytes()), file)
    })
}

fn hash_bytes(hash: u64, bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(hash, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100000001b3))
}
