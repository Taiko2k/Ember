use glam::Vec3;
use serde::{Deserialize, Deserializer};

/// The orb's parsed look and animation tokens. See [Self::DEFAULT_TOML].
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    pub(crate) glass: Glass,
    pub(crate) cloud: Cloud,
    pub(crate) motion: Motion,
    pub(crate) state: States,
    pub(crate) response: Response,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Color(pub Vec3);

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        let text = String::deserialize(de)?;
        let hex = text
            .strip_prefix('#')
            .filter(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| serde::de::Error::custom("expected an sRGB colour like #FFB86B"))?;
        let channel = |start| {
            let s = u8::from_str_radix(&hex[start..start + 2], 16).unwrap() as f32 / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        Ok(Self(Vec3::new(channel(0), channel(2), channel(4))))
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Glass {
    pub shell_color: Color,
    pub shell_opacity: f32,
    pub rim_color: Color,
    pub rim_power: f32,
    pub rim_tint: f32,
    pub rim_bias: f32,
    pub reflection_top: Color,
    pub reflection_bottom: Color,
    pub reflection_strength: f32,
    pub reflection_lod: f32,
    pub highlight_color: Color,
    pub highlight_strength: f32,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cloud {
    pub radius: f32,
    pub scale: f32,
    pub density_low: f32,
    pub density_high: f32,
    pub detail_mix: f32,
    pub edge_falloff: f32,
    pub spiral_contrast: f32,
    pub ripple_frequency: f32,
    pub band_frequency: f32,
    pub band_contrast: f32,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Motion {
    pub transition_s: f64,
    pub breathing_period_s: f64,
    pub approval_period_s: f64,
    pub swirl_period_s: f64,
    pub ripple_period_s: f64,
    pub flow_cells_per_s: [f64; 3],
    pub voice_response_s: f64,
    pub tool_attack_s: f64,
    pub tool_decay_s: f64,
    pub done_attack_s: f64,
    pub done_fade_s: f64,
    pub error_fade_s: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    pub color: Color,
    pub glow: f32,
    pub rim: f32,
    pub swirl: f32,
    pub ripple: f32,
    pub flow_speed: f32,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct States {
    pub idle: Profile,
    pub listening: Profile,
    pub thinking: Profile,
    pub working: Profile,
    pub waiting_approval: Profile,
    pub done: Profile,
    pub error: Profile,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Response {
    pub idle_breath_glow: f32,
    pub idle_breath_rim: f32,
    pub voice_glow: f32,
    pub voice_rim: f32,
    pub voice_ripple: f32,
    pub tool_glow: f32,
    pub tool_rim: f32,
    pub tool_ripple: f32,
    pub approval_glow: f32,
    pub approval_rim: f32,
    pub done_glow: f32,
    pub done_rim: f32,
    pub error_glow: f32,
    pub error_rim: f32,
}

impl Theme {
    pub const DEFAULT_TOML: &'static str = include_str!("../orb-theme.toml");

    /// Parse a partial override. Unknown tokens, invalid colours and invalid ranges fail the
    /// entire transaction. Omitted values come from the embedded theme.
    pub fn from_toml(text: &str) -> Result<Self, String> {
        let mut defaults: toml::Table =
            toml::from_str(Self::DEFAULT_TOML).expect("embedded orb-theme.toml must be valid TOML");
        let overrides: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
        merge(&mut defaults, overrides);
        let theme: Self = toml::Value::Table(defaults)
            .try_into()
            .map_err(|e| e.to_string())?;
        theme.validate()?;
        Ok(theme)
    }

    fn validate(&self) -> Result<(), String> {
        let g = &self.glass;
        let c = &self.cloud;
        let m = &self.motion;
        let r = &self.response;
        for (name, value, low, high) in [
            ("glass.shell_opacity", g.shell_opacity, 0.0, 1.0),
            ("glass.rim_power", g.rim_power, 0.5, 12.0),
            ("glass.rim_tint", g.rim_tint, 0.0, 1.0),
            ("glass.rim_bias", g.rim_bias, 0.0, 1.0),
            ("glass.reflection_strength", g.reflection_strength, 0.0, 4.0),
            ("glass.reflection_lod", g.reflection_lod, 0.0, 16.0),
            ("glass.highlight_strength", g.highlight_strength, 0.0, 4.0),
            ("cloud.radius", c.radius, 0.1, 1.0),
            ("cloud.scale", c.scale, 0.1, 24.0),
            ("cloud.density_low", c.density_low, 0.0, 1.0),
            ("cloud.density_high", c.density_high, 0.0, 1.0),
            ("cloud.detail_mix", c.detail_mix, 0.0, 1.0),
            ("cloud.edge_falloff", c.edge_falloff, 0.1, 6.0),
            ("cloud.spiral_contrast", c.spiral_contrast, 0.0, 1.0),
            ("cloud.ripple_frequency", c.ripple_frequency, 0.0, 40.0),
            ("cloud.band_frequency", c.band_frequency, 0.0, 16.0),
            ("cloud.band_contrast", c.band_contrast, 0.0, 0.8),
        ] {
            check(name, value.into(), low, high)?;
        }
        if c.density_high <= c.density_low {
            return Err("cloud.density_high must exceed cloud.density_low".into());
        }
        for (name, seconds) in [
            ("transition_s", m.transition_s),
            ("breathing_period_s", m.breathing_period_s),
            ("approval_period_s", m.approval_period_s),
            ("swirl_period_s", m.swirl_period_s),
            ("ripple_period_s", m.ripple_period_s),
            ("voice_response_s", m.voice_response_s),
            ("tool_attack_s", m.tool_attack_s),
            ("tool_decay_s", m.tool_decay_s),
            ("done_attack_s", m.done_attack_s),
            ("done_fade_s", m.done_fade_s),
            ("error_fade_s", m.error_fade_s),
        ] {
            check(&format!("motion.{name}"), seconds, 0.001, 120.0)?;
        }
        for speed in m.flow_cells_per_s {
            check("motion.flow_cells_per_s", speed, -10.0, 10.0)?;
        }
        for (name, profile) in [
            ("idle", self.state.idle),
            ("listening", self.state.listening),
            ("thinking", self.state.thinking),
            ("working", self.state.working),
            ("waiting_approval", self.state.waiting_approval),
            ("done", self.state.done),
            ("error", self.state.error),
        ] {
            for (field, value) in [
                ("glow", profile.glow),
                ("rim", profile.rim),
                ("swirl", profile.swirl),
                ("ripple", profile.ripple),
                ("flow_speed", profile.flow_speed),
            ] {
                check(&format!("state.{name}.{field}"), value.into(), 0.0, 8.0)?;
            }
        }
        for (name, gain) in [
            ("idle_breath_glow", r.idle_breath_glow),
            ("idle_breath_rim", r.idle_breath_rim),
            ("voice_glow", r.voice_glow),
            ("voice_rim", r.voice_rim),
            ("voice_ripple", r.voice_ripple),
            ("tool_glow", r.tool_glow),
            ("tool_rim", r.tool_rim),
            ("tool_ripple", r.tool_ripple),
            ("approval_glow", r.approval_glow),
            ("approval_rim", r.approval_rim),
            ("done_glow", r.done_glow),
            ("done_rim", r.done_rim),
            ("error_glow", r.error_glow),
            ("error_rim", r.error_rim),
        ] {
            check(&format!("response.{name}"), gain.into(), 0.0, 8.0)?;
        }
        Ok(())
    }

    pub(crate) fn gpu(&self) -> [[f32; 4]; 8] {
        let g = &self.glass;
        let c = &self.cloud;
        [
            g.shell_color.0.extend(g.shell_opacity).to_array(),
            g.rim_color.0.extend(g.rim_power).to_array(),
            g.reflection_top.0.extend(g.reflection_strength).to_array(),
            g.reflection_bottom.0.extend(g.reflection_lod).to_array(),
            g.highlight_color.0.extend(g.highlight_strength).to_array(),
            [c.radius, c.scale, c.density_low, c.density_high],
            [
                c.detail_mix,
                c.edge_falloff,
                c.spiral_contrast,
                c.ripple_frequency,
            ],
            [g.rim_tint, g.rim_bias, c.band_frequency, c.band_contrast],
        ]
    }
}

fn check(name: &str, value: f64, low: f64, high: f64) -> Result<(), String> {
    if !(low..=high).contains(&value) {
        return Err(format!("{name} must be finite and in {low}..={high}"));
    }
    Ok(())
}

fn merge(defaults: &mut toml::Table, overrides: toml::Table) {
    for (key, value) in overrides {
        match (defaults.get_mut(&key), value) {
            (Some(toml::Value::Table(base)), toml::Value::Table(patch)) => merge(base, patch),
            (_, value) => {
                defaults.insert(key, value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Theme;

    #[test]
    fn partial_overrides_keep_the_rest_and_validate() {
        let default = Theme::from_toml("").unwrap();
        let custom = Theme::from_toml("[state.idle]\nglow = 0.7").unwrap();
        assert_eq!(custom.state.idle.glow, 0.7);
        assert_eq!(custom.state.idle.color, default.state.idle.color);
        assert_eq!(
            custom.state.waiting_approval,
            default.state.waiting_approval
        );
        assert!(Theme::from_toml("[motion]\ntransition_s = nan").is_err());
        assert!(Theme::from_toml("[cloud]\ndensitty_low = 0.7").is_err());
        assert!(Theme::from_toml("[state.idle]\ncolor = 'blue'").is_err());
    }
}
