//! Design tokens loaded from TOML. Widgets and apps read *only* tokens (no literals), so a new
//! design language is a new theme file. `Theme::default()` is the built-in Underworld Float
//! (FEATURES 12); a file given to `Theme::parse_over` overrides tokens by name, anything it
//! omits falls back to the base, so a partial or broken file never breaks startup.
//!
//! Token spaces (all flat string-keyed, dots allowed, so new widgets can add their own):
//! - `[colors]`  name = "#RRGGBB[AA]" | "othername" | "othername@0.5" (alias with alpha scale)
//! - `[dims]`    name = number (px or unitless ratio)
//! - `[fills.<name>]` kind = "solid"|"linear"|"radial", from/to or center/radius (0..1 of the
//!   rect), stops = [[at, "colour"], ...]
//! - `[text.<name>]` font style: family, size, weight, color, tabular, line_height (ratio)
//! - Shadows use a `shadow.<name>` color and matching dims for offset, blur and spread.
//! - `[glass.<name>]` smoked-glass material parameters (FEATURES 9)
//! - top-level: name, scale (supersampling), text_gamma (renderer hint), motion.* in [dims] (ms)

use crate::display::*;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    pub family: Option<String>,
    pub size: f32,
    pub weight: u16,
    pub color: Rgba,
    pub tabular: bool,
    /// Line height as a ratio of size.
    pub line_height: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub name: String,
    pub scale: f32,
    pub text_gamma: f32,
    font_family: Option<String>,
    colors: BTreeMap<String, String>,
    dims: BTreeMap<String, f32>,
    fills: BTreeMap<String, toml::Value>,
    text: BTreeMap<String, TextStyleRaw>,
    glass: BTreeMap<String, GlassRaw>,
}

#[derive(Clone, Debug, PartialEq)]
struct TextStyleRaw {
    family: Option<String>,
    size: f32,
    weight: u16,
    color: String,
    tabular: bool,
    line_height: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct GlassRaw(BTreeMap<String, toml::Value>);

pub const DEFAULT_THEME_TOML: &str = include_str!("../themes/underworld-float.toml");
pub const FROSTED_THEME_TOML: &str = include_str!("../themes/frosted-light.toml");

impl Default for Theme {
    fn default() -> Self {
        let empty = Theme {
            name: String::new(),
            scale: 2.0,
            text_gamma: 1.0,
            font_family: None,
            colors: Default::default(),
            dims: Default::default(),
            fills: Default::default(),
            text: Default::default(),
            glass: Default::default(),
        };
        empty
            .parse_over(DEFAULT_THEME_TOML)
            .expect("built-in theme must parse")
    }
}

fn flatten(prefix: &str, v: &toml::Value, out: &mut Vec<(String, toml::Value)>) {
    match v {
        toml::Value::Table(t) => {
            for (k, v) in t {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten(&key, v, out);
            }
        }
        _ => out.push((prefix.to_string(), v.clone())),
    }
}

fn num(v: &toml::Value) -> Option<f32> {
    v.as_float()
        .map(|f| f as f32)
        .or_else(|| v.as_integer().map(|i| i as f32))
        .filter(|f| f.is_finite())
}

/// Adds `over` to `into`, table by table; other values replace.
fn merge(into: &mut toml::Table, over: &toml::Table) {
    for (k, v) in over {
        match (into.get_mut(k), v) {
            (Some(toml::Value::Table(a)), toml::Value::Table(b)) => merge(a, b),
            _ => {
                into.insert(k.clone(), v.clone());
            }
        }
    }
}

/// The theme document `src` as it looks under the sky `sky`: its `[sky.<name>]` tables (same
/// layout as the document itself) applied over the rest. The built-in theme's tables for that
/// sky come first, so a theme that says nothing about skies still gets the matching glass.
pub fn for_sky(src: &str, sky: &str) -> Result<String, String> {
    fn take(doc: &mut toml::Table, sky: &str) -> Option<toml::Table> {
        match doc.remove("sky")? {
            toml::Value::Table(mut t) => match t.remove(sky)? {
                toml::Value::Table(t) => Some(t),
                _ => None,
            },
            _ => None,
        }
    }
    let parse = |s: &str| s.parse::<toml::Table>().map_err(|e| e.to_string());
    let mut own = parse(src)?;
    let own_sky = take(&mut own, sky);
    let mut out = take(&mut parse(DEFAULT_THEME_TOML)?, sky).unwrap_or_default();
    merge(&mut out, &own);
    if let Some(t) = &own_sky {
        merge(&mut out, t);
    }
    toml::to_string(&out).map_err(|e| e.to_string())
}

impl Theme {
    /// Load a theme file over the built-in default. On any error the default is returned
    /// together with the error text, so the caller can show it in VR.
    pub fn load_file(path: &std::path::Path) -> (Theme, Option<String>) {
        let base = Theme::default();
        match std::fs::read_to_string(path) {
            Ok(s) => match base.clone().parse_over(&s) {
                Ok(t) => (t, None),
                Err(e) => (base, Some(format!("{}: {e}", path.display()))),
            },
            Err(e) => (base, Some(format!("{}: {e}", path.display()))),
        }
    }

    /// Parse TOML and merge it over `self` (token by token).
    pub fn parse_over(mut self, src: &str) -> Result<Theme, String> {
        let root: toml::Table = src.parse().map_err(|e: toml::de::Error| e.to_string())?;
        if let Some(n) = root.get("name").and_then(|v| v.as_str()) {
            self.name = n.to_string();
        }
        if let Some(v) = root.get("scale") {
            self.scale = num(v)
                .filter(|s| (0.25..=4.0).contains(s))
                .ok_or("scale must be between 0.25 and 4")?;
        }
        if let Some(v) = root.get("text_gamma") {
            self.text_gamma = num(v)
                .filter(|s| (0.0..=1.5).contains(s))
                .ok_or("text_gamma must be between 0 and 1.5")?;
        }
        if let Some(v) = root.get("font_family") {
            self.font_family = Some(
                v.as_str()
                    .ok_or("font_family must be a string")?
                    .to_string(),
            );
        }
        for key in ["colors", "dims", "fills", "text", "glass"] {
            if root.get(key).is_some_and(|v| !v.is_table()) {
                return Err(format!("{key}: expected table"));
            }
        }
        let mut flat = Vec::new();
        if let Some(c) = root.get("colors") {
            flatten("", c, &mut flat);
            for (k, v) in flat.drain(..) {
                let s = v
                    .as_str()
                    .ok_or_else(|| format!("colors.{k}: expected string"))?;
                self.colors.insert(k, s.to_string());
            }
        }
        if let Some(c) = root.get("dims") {
            flatten("", c, &mut flat);
            for (k, v) in flat.drain(..) {
                self.dims.insert(
                    k.clone(),
                    num(&v).ok_or_else(|| format!("dims.{k}: expected number"))?,
                );
            }
        }
        if let Some(toml::Value::Table(t)) = root.get("fills") {
            for (k, v) in t {
                let table = v
                    .as_table()
                    .ok_or_else(|| format!("fills.{k}: expected table"))?;
                let mut merged = self
                    .fills
                    .remove(k)
                    .and_then(|old| {
                        let kind = table.get("kind");
                        (kind.is_none() || kind == old.get("kind")).then_some(old)
                    })
                    .unwrap_or_else(|| toml::Value::Table(toml::Table::new()));
                merged.as_table_mut().unwrap().extend(table.clone());
                self.fills.insert(k.clone(), merged);
            }
        }
        if let Some(toml::Value::Table(t)) = root.get("text") {
            for (k, v) in t {
                if !v.is_table() {
                    return Err(format!("text.{k}: expected table"));
                }
                let g = |f: &str| v.get(f);
                let prev = self.text.get(k).cloned();
                let d = prev.unwrap_or(TextStyleRaw {
                    family: None,
                    size: 16.0,
                    weight: 400,
                    color: "text".into(),
                    tabular: false,
                    line_height: 1.25,
                });
                for (field, value) in [("size", g("size")), ("line_height", g("line_height"))] {
                    if let Some(value) = value {
                        if !num(value).is_some_and(|n| n > 0.0) {
                            return Err(format!("text.{k}.{field}: expected positive number"));
                        }
                    }
                }
                if let Some(weight) = g("weight") {
                    if !weight.as_integer().is_some_and(|n| (1..=1000).contains(&n)) {
                        return Err(format!("text.{k}.weight: expected integer from 1 to 1000"));
                    }
                }
                for field in ["family", "color"] {
                    if g(field).is_some_and(|v| !v.is_str()) {
                        return Err(format!("text.{k}.{field}: expected string"));
                    }
                }
                if g("tabular").is_some_and(|v| !v.is_bool()) {
                    return Err(format!("text.{k}.tabular: expected boolean"));
                }
                self.text.insert(
                    k.clone(),
                    TextStyleRaw {
                        family: g("family")
                            .and_then(|v| v.as_str())
                            .map(str::to_owned)
                            .or(d.family),
                        size: g("size").and_then(num).unwrap_or(d.size),
                        weight: g("weight")
                            .and_then(num)
                            .map(|w| w as u16)
                            .unwrap_or(d.weight),
                        color: g("color")
                            .and_then(|c| c.as_str())
                            .map(String::from)
                            .unwrap_or(d.color),
                        tabular: g("tabular").and_then(|c| c.as_bool()).unwrap_or(d.tabular),
                        line_height: g("line_height").and_then(num).unwrap_or(d.line_height),
                    },
                );
            }
        }
        if let Some(toml::Value::Table(t)) = root.get("glass") {
            for (k, v) in t {
                let tbl = v
                    .as_table()
                    .ok_or_else(|| format!("glass.{k}: expected table"))?;
                let e = self.glass.entry(k.clone()).or_default();
                for (kk, vv) in tbl {
                    e.0.insert(kk.clone(), vv.clone());
                }
            }
        }
        for k in self.colors.keys() {
            self.color_opt(k)
                .ok_or_else(|| format!("colors.{k}: invalid colour or alias"))?;
        }
        for (k, f) in &self.fills {
            parse_fill(&self, f).map_err(|e| format!("fills.{k}: {e}"))?;
        }
        for (k, t) in &self.text {
            self.color_opt(&t.color)
                .ok_or_else(|| format!("text.{k}.color: invalid colour"))?;
        }
        for k in self.glass.keys() {
            self.try_glass(k, 1.0)?;
        }
        Ok(self)
    }

    pub fn color_opt(&self, spec: &str) -> Option<Rgba> {
        self.color_depth(spec, 0)
    }

    fn color_depth(&self, spec: &str, depth: u32) -> Option<Rgba> {
        if depth > 8 {
            return None;
        }
        if spec.starts_with('#') {
            return Rgba::from_hex(spec);
        }
        let (name, alpha) = match spec.split_once('@') {
            Some((n, a)) => (
                n,
                a.parse::<f32>().ok().filter(|a| (0.0..=1.0).contains(a))?,
            ),
            None => (spec, 1.0),
        };
        let c = self.color_depth(self.colors.get(name)?, depth + 1)?;
        Some(if alpha == 1.0 { c } else { c.with_alpha(alpha) })
    }

    /// Colour token (or literal / alias spec). Unknown tokens log and render magenta so they
    /// are obvious, never a panic.
    pub fn color(&self, spec: &str) -> Rgba {
        self.color_opt(spec).unwrap_or_else(|| {
            log::warn!("theme '{}': unknown colour token '{spec}'", self.name);
            Rgba([255, 0, 255, 255])
        })
    }

    pub fn dim(&self, name: &str) -> f32 {
        self.dims.get(name).copied().unwrap_or_else(|| {
            log::warn!("theme '{}': unknown dimension token '{name}'", self.name);
            0.0
        })
    }

    /// A flat surface (FEATURES 12): fill `sheet.<name>`, radius `sheet.<name>.radius`
    /// and shadow `shadow.sheet.<name>`. Most panels use this; glass is kept for a few
    /// elements (the keyboard, select popups).
    pub fn surface(&self, name: &str) -> (Fill, Radii, Option<Shadow>) {
        let key = format!("sheet.{name}");
        let radius = format!("{key}.radius");
        let r = if self.has_dim(&radius) { self.dim(&radius) } else { 0.0 };
        (self.fill(&key), Radii::all(r), self.shadow(&key))
    }

    pub fn has_dim(&self, name: &str) -> bool {
        self.dims.contains_key(name)
    }

    /// A fill token; falls back to a solid colour token of the same name, then transparent.
    pub fn fill(&self, name: &str) -> Fill {
        if let Some(f) = self.fills.get(name) {
            return parse_fill(self, f).expect("validated theme fill");
        }
        match self.color_opt(name) {
            Some(c) => Fill::Solid(c),
            None => {
                log::warn!("theme '{}': unknown fill token '{name}'", self.name);
                Fill::Solid(Rgba([255, 0, 255, 255]))
            }
        }
    }

    pub fn text_style(&self, name: &str) -> TextStyle {
        let r = self.text.get(name).cloned().unwrap_or_else(|| {
            log::warn!("theme '{}': unknown text style '{name}'", self.name);
            TextStyleRaw {
                family: None,
                size: 16.0,
                weight: 400,
                color: "text".into(),
                tabular: false,
                line_height: 1.25,
            }
        });
        TextStyle {
            family: r.family.or_else(|| self.font_family.clone()),
            size: r.size,
            weight: r.weight,
            color: self.color(&r.color),
            tabular: r.tabular,
            line_height: r.line_height,
        }
    }

    pub fn shadow(&self, name: &str) -> Option<Shadow> {
        let token = format!("shadow.{name}");
        let color = self.color(&token);
        (color.a() > 0.0).then(|| {
            let dim = |key| self.dim(&format!("{token}.{key}"));
            Shadow {
                offset: [dim("dx"), dim("dy")],
                blur: dim("blur"),
                spread: dim("spread"),
                color,
            }
        })
    }

    pub fn glass(&self, name: &str, smoke: f32) -> GlassParams {
        self.try_glass(name, smoke).unwrap_or_else(|e| {
            log::warn!("{e}");
            self.try_glass("default", smoke).expect("default glass")
        })
    }

    fn try_glass(&self, name: &str, smoke: f32) -> Result<GlassParams, String> {
        let raw = self
            .glass
            .get(name)
            .ok_or_else(|| format!("unknown glass preset '{name}'"))?;
        let base = self.glass.get("default").ok_or("missing glass.default")?;
        let get = |k: &str| raw.0.get(k).or_else(|| base.0.get(k));
        let number = |key| {
            get(key)
                .and_then(num)
                .ok_or_else(|| format!("glass.{name}.{key}: expected finite number"))
        };
        let color = |key| {
            get(key)
                .and_then(toml::Value::as_str)
                .and_then(|v| self.color_opt(v))
                .ok_or_else(|| format!("glass.{name}.{key}: expected a colour token"))
        };
        let shadow_color = color("shadow_color")?;
        let shadow = if shadow_color.a() > 0.0 {
            Some(Shadow {
                offset: [number("shadow_dx")?, number("shadow_dy")?],
                blur: number("shadow_blur")?,
                spread: number("shadow_spread")?,
                color: shadow_color,
            })
        } else {
            None
        };
        let glow_color = color("glow")?;
        let glow = if glow_color.a() > 0.0 {
            Some(Underglow {
                color: glow_color,
                edge: color("glow_edge")?,
                near: number("glow_near")?,
                near_px: number("glow_near_px")?,
                far: number("glow_far")?,
                far_px: number("glow_far_px")?,
                lift: number("body_lift")?,
            })
        } else {
            None
        };
        let env_gain = get("env_gain")
            .and_then(toml::Value::as_array)
            .and_then(|v| match v.as_slice() {
                [r, g, b] => Some([num(r)?, num(g)?, num(b)?]),
                _ => None,
            })
            .ok_or_else(|| format!("glass.{name}.env_gain: expected three finite numbers"))?;
        let s = smoke.clamp(0.0, 1.0);
        let radii = match get("radii") {
            Some(v) => {
                let a = v
                    .as_array()
                    .filter(|a| a.len() == 4)
                    .ok_or("glass radii must have four entries")?;
                let radius = |i| {
                    a.get(i)
                        .and_then(num)
                        .filter(|r| *r >= 0.0)
                        .ok_or("invalid glass radius")
                };
                Radii([radius(0)?, radius(1)?, radius(2)?, radius(3)?])
            }
            None => Radii::all(number("radius")?),
        };
        Ok(GlassParams {
            radii,
            smoke: s,
            tint: color("tint")?,
            opacity_base: number("opacity_base")?,
            opacity_smoke: number("opacity_smoke")?,
            env_gain,
            env_smoke_falloff: number("env_smoke_falloff")?,
            top_light: color("top_light")?,
            top_light_radius: [number("top_light_rx")?, number("top_light_ry")?],
            top_light_fade: number("top_light_fade")?,
            pool: color("pool")?,
            pool_center_x: number("pool_center_x")?,
            pool_center_y: number("pool_center_y")?,
            pool_radius: [number("pool_rx")?, number("pool_ry")?],
            highlight: color("highlight")?,
            highlight_px: number("highlight_px")?,
            bevel_px: number("bevel_px")?,
            fresnel_f0: number("fresnel_f0")?,
            reflect_gain: number("reflect_gain")?,
            saturation: number("saturation")?,
            glow,
            shadow,
        })
    }
}

fn parse_stops(t: &Theme, v: &toml::Value) -> Result<Vec<Stop>, String> {
    let arr = v
        .get("stops")
        .and_then(|s| s.as_array())
        .ok_or("missing stops")?;
    if arr.is_empty() || arr.len() > MAX_GRADIENT_STOPS {
        return Err(format!("expected one to {MAX_GRADIENT_STOPS} stops"));
    }
    let stops: Vec<Stop> = arr
        .iter()
        .map(|s| {
            let a = s.as_array().ok_or("stop must be [at, colour]")?;
            let at = num(a.first().ok_or("stop at")?).ok_or("stop at")?;
            let c = a.get(1).and_then(|c| c.as_str()).ok_or("stop colour")?;
            Ok(Stop {
                at,
                color: t.color_opt(c).ok_or_else(|| format!("bad colour '{c}'"))?,
            })
        })
        .collect::<Result<_, String>>()?;
    if stops.iter().any(|s| !(0.0..=1.0).contains(&s.at))
        || stops.windows(2).any(|s| s[0].at > s[1].at)
    {
        return Err("stops must be in order within 0..=1".into());
    }
    Ok(stops)
}

fn pair(v: Option<&toml::Value>, d: [f32; 2]) -> [f32; 2] {
    v.and_then(|v| v.as_array())
        .and_then(|a| Some([num(a.first()?)?, num(a.get(1)?)?]))
        .unwrap_or(d)
}

fn parse_fill(t: &Theme, v: &toml::Value) -> Result<Fill, String> {
    match v.get("kind").and_then(|k| k.as_str()).unwrap_or("solid") {
        "none" => Ok(Fill::None),
        "solid" => {
            let c = v
                .get("color")
                .and_then(|c| c.as_str())
                .ok_or("missing color")?;
            Ok(Fill::Solid(
                t.color_opt(c).ok_or_else(|| format!("bad colour '{c}'"))?,
            ))
        }
        "linear" => Ok(Fill::Linear {
            from: pair(v.get("from"), [0.0, 0.0]),
            to: pair(v.get("to"), [0.0, 1.0]),
            stops: parse_stops(t, v)?,
        }),
        "radial" => Ok(Fill::Radial {
            center: pair(v.get("center"), [0.5, 0.5]),
            radius: pair(v.get("radius"), [0.5, 0.5]),
            stops: parse_stops(t, v)?,
        }),
        k => Err(format!("unknown fill kind '{k}'")),
    }
}
