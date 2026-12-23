//! What can be set on the video converter, and which of it the installed ffmpeg can do.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::super::gizmo::Setting;
use super::super::menu::Choice;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Preset {
    Share,
    Small,
    High,
    Under10,
    Modern,
    Gif,
    Audio,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    Mp4,
    Hevc,
    Vp9,
    Av1,
    Mkv,
    Gif,
    Audio,
}

/// The shorter side is at most this; never enlarged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Size {
    Original,
    P1080,
    P720,
    P480,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    Low,
    Medium,
    High,
}

const PRESETS: [(Preset, &str, &str); 8] = [
    (Preset::Share, "share", "Share"),
    (Preset::Small, "small", "Small"),
    (Preset::High, "high", "High quality"),
    (Preset::Under10, "under-10", "Under 10 MB"),
    (Preset::Modern, "modern", "Modern"),
    (Preset::Gif, "gif", "GIF"),
    (Preset::Audio, "audio", "Audio only"),
    (Preset::Custom, "custom", "Custom"),
];
/// The last one is what a file in this format is called in a sentence.
const FORMATS: [(Format, &str, &str, &str); 7] = [
    (Format::Mp4, "mp4", "MP4", "MP4"),
    (Format::Hevc, "hevc", "HEVC", "MP4 HEVC"),
    (Format::Vp9, "vp9", "VP9", "WebM VP9"),
    (Format::Av1, "av1", "AV1", "WebM AV1"),
    (Format::Mkv, "mkv", "MKV", "MKV"),
    (Format::Gif, "gif", "GIF", "GIF"),
    (Format::Audio, "audio", "Audio", "M4A"),
];
const SIZES: [(Size, &str, &str); 4] = [(Size::Original, "original", "Original"), (Size::P1080, "1080", "1080p"), (Size::P720, "720", "720p"), (Size::P480, "480", "480p")];
const QUALITIES: [(Quality, &str, &str); 3] = [(Quality::Low, "low", "Low"), (Quality::Medium, "medium", "Medium"), (Quality::High, "high", "High")];

impl Format {
    pub fn name(self) -> &'static str {
        FORMATS.iter().find(|f| f.0 == self).unwrap().3
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Mp4 | Format::Hevc => "mp4",
            Format::Vp9 | Format::Av1 => "webm",
            Format::Mkv => "mkv",
            Format::Gif => "gif",
            Format::Audio => "m4a",
        }
    }
}

impl Size {
    pub fn side(self) -> Option<u32> {
        match self {
            Size::Original => None,
            Size::P1080 => Some(1080),
            Size::P720 => Some(720),
            Size::P480 => Some(480),
        }
    }

    fn name(self) -> &'static str {
        SIZES.iter().find(|s| s.0 == self).unwrap().2
    }
}

/// What the installed ffmpeg has.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Can {
    encoders: Vec<String>,
    /// HDR can be brought into the range of other screens.
    pub tone_map: bool,
}

impl Can {
    /// From its own lists: `-encoders` and `-filters`. A line has flags, a name and a description.
    pub fn new(encoders: &str, filters: &str) -> Self {
        let names = |list: &str| list.lines().filter_map(|l| l.split_whitespace().nth(1)).map(str::to_owned).collect::<Vec<_>>();
        let filters = names(filters);
        Self { encoders: names(encoders), tone_map: ["zscale", "tonemap"].iter().all(|f| filters.iter().any(|x| x == f)) }
    }

    pub fn encoder(&self, name: &str) -> bool {
        self.encoders.iter().any(|e| e == name)
    }

    pub fn format(&self, f: Format) -> bool {
        let video = match f {
            Format::Mp4 | Format::Mkv => self.encoder("libx264"),
            Format::Hevc => self.encoder("libx265"),
            Format::Vp9 => self.encoder("libvpx-vp9"),
            Format::Av1 => self.encoder("libsvtav1") || self.encoder("libaom-av1"),
            Format::Gif => return self.encoder("gif") && self.encoder("png"),
            Format::Audio => true,
        };
        video && self.encoder(if f.extension() == "webm" { "libopus" } else { "aac" })
    }

    fn preset(&self, p: Preset) -> bool {
        p == Preset::Custom || self.format(p.values(self).0)
    }
}

type Values = (Format, Size, Quality);

impl Preset {
    /// What it sets. Not for [`Preset::Custom`], which is anything.
    fn values(self, can: &Can) -> Values {
        match self {
            Preset::Share | Preset::Custom => (Format::Mp4, Size::P1080, Quality::Medium),
            Preset::Small => (Format::Mp4, Size::P720, Quality::Medium),
            Preset::High => (Format::Mp4, Size::Original, Quality::High),
            Preset::Under10 => (Format::Mp4, Size::Original, Quality::Medium),
            Preset::Modern if can.format(Format::Av1) => (Format::Av1, Size::Original, Quality::Medium),
            Preset::Modern => (Format::Hevc, Size::Original, Quality::Medium),
            Preset::Gif => (Format::Gif, Size::P480, Quality::Medium),
            Preset::Audio => (Format::Audio, Size::Original, Quality::Medium),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub preset: Preset,
    pub format: Format,
    pub size: Size,
    pub quality: Quality,
    /// The user's own last ones, for the way back from a preset.
    #[serde(default)]
    custom: Option<Values>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { preset: Preset::Share, format: Format::Mp4, size: Size::P1080, quality: Quality::Medium, custom: None }
    }
}

impl Settings {
    /// Largest result, bytes.
    pub fn limit(&self) -> Option<u64> {
        (self.preset == Preset::Under10).then_some(10_000_000)
    }

    /// Made to be passed on: without titles, dates and the like. Where a video was taken is left out
    /// of every result.
    pub fn bare(&self) -> bool {
        matches!(self.preset, Preset::Share | Preset::Small | Preset::Under10)
    }

    /// In a few words, for the queue.
    pub fn short(&self) -> String {
        let name = self.format.name();
        match (self.limit(), self.format, self.size) {
            (Some(_), ..) => format!("{name}, under 10 MB"),
            (_, Format::Audio, _) => format!("{name}, sound only"),
            (_, _, Size::Original) => name.into(),
            (.., size) => format!("{name}, {}", size.name()),
        }
    }

    /// One of the pills was pressed. False: nobody has such a thing.
    pub fn choose(&mut self, option: &str, choice: &str, can: &Can) -> bool {
        if option == "preset" {
            let Some(p) = PRESETS.iter().find(|p| p.1 == choice).map(|p| p.0).filter(|p| can.preset(*p)) else { return false };
            let own = (self.format, self.size, self.quality);
            (self.format, self.size, self.quality) = if p == Preset::Custom { self.custom.unwrap_or(own) } else { p.values(can) };
            self.preset = p;
            return true;
        }
        match option {
            "format" => match FORMATS.iter().find(|f| f.1 == choice && can.format(f.0)) {
                Some(f) => self.format = f.0,
                None => return false,
            },
            "size" => match SIZES.iter().find(|s| s.1 == choice) {
                Some(s) => self.size = s.0,
                None => return false,
            },
            "quality" => match QUALITIES.iter().find(|q| q.1 == choice) {
                Some(q) => self.quality = q.0,
                None => return false,
            },
            _ => return false,
        }
        self.preset = Preset::Custom;
        self.custom = Some((self.format, self.size, self.quality));
        true
    }

    /// Something that this ffmpeg can do, in case the last one could do more.
    pub fn fitted(mut self, can: &Can) -> Self {
        if !can.preset(self.preset) || !can.format(self.format) {
            let first = PRESETS.iter().find(|p| p.0 != Preset::Custom && can.preset(p.0)).map(|p| p.0);
            (self.custom, self.preset) = (None, first.unwrap_or(Preset::Share));
        }
        if self.preset != Preset::Custom {
            (self.format, self.size, self.quality) = self.preset.values(can);
        }
        self
    }

    /// The pills. `side`: the shorter one of the source; sizes above it change nothing.
    pub fn pills(&self, can: &Can, side: Option<u32>) -> Vec<Setting> {
        let choice = |id: &str, label: &str| Choice { id: id.into(), label: label.into() };
        let limited = self.limit().is_some();
        let (sound, moving) = (self.format == Format::Audio, self.format == Format::Gif);
        let all = |ids: &[&str]| ids.iter().map(|i| (*i).to_owned()).collect::<Vec<_>>();
        vec![
            Setting {
                id: "preset".into(),
                choices: PRESETS.iter().filter(|p| can.preset(p.0)).map(|p| choice(p.1, p.2)).collect(),
                chosen: PRESETS.iter().find(|p| p.0 == self.preset).map(|p| p.1.into()),
                dim: if self.custom.is_none() && self.preset != Preset::Custom { all(&["custom"]) } else { Vec::new() },
                columns: 4,
                ..Setting::default()
            },
            Setting {
                id: "format".into(),
                label: "Format".into(),
                choices: FORMATS.iter().filter(|f| can.format(f.0)).map(|f| choice(f.1, f.2)).collect(),
                chosen: FORMATS.iter().find(|f| f.0 == self.format).map(|f| f.1.into()),
                columns: 7,
                ..Setting::default()
            },
            Setting {
                id: "size".into(),
                label: "Size".into(),
                choices: SIZES.iter().map(|s| choice(s.1, s.2)).collect(),
                // Under a limit, what fits decides.
                chosen: SIZES.iter().find(|s| s.0 == self.size && !limited && !sound).map(|s| s.1.into()),
                dim: SIZES.iter().filter(|s| limited || sound || s.0.side().is_some_and(|n| side.is_some_and(|has| n >= has))).map(|s| s.1.into()).collect(),
                columns: 4,
                beside: false,
            },
            Setting {
                id: "quality".into(),
                label: if moving { "Smoothness".into() } else { "Quality".into() },
                choices: QUALITIES.iter().map(|q| choice(q.1, q.2)).collect(),
                chosen: QUALITIES.iter().find(|q| q.0 == self.quality && !limited).map(|q| q.1.into()),
                dim: if limited { all(&["low", "medium", "high"]) } else { Vec::new() },
                columns: 3,
                beside: true,
            },
        ]
    }

    pub fn load(file: &Path) -> Self {
        std::fs::read(file).ok().and_then(|s| serde_json::from_slice(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(file.parent().unwrap_or(Path::new("/")))?;
        let new = file.with_extension(format!("tmp-{}", std::process::id()));
        std::fs::write(&new, serde_json::to_vec(self)?).and_then(|()| std::fs::rename(&new, file)).inspect_err(|_| drop(std::fs::remove_file(&new)))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// With these encoders only.
    pub fn can(encoders: &[&str]) -> Can {
        Can { encoders: encoders.iter().map(|e| (*e).into()).collect(), tone_map: true }
    }

    pub fn all() -> Can {
        can(&["libx264", "libx265", "libvpx-vp9", "libsvtav1", "gif", "png", "aac", "libopus"])
    }

    fn ids(s: &Setting) -> Vec<&str> {
        s.choices.iter().map(|c| c.id.as_str()).collect()
    }

    #[test]
    fn a_preset_sets_all_and_a_change_makes_it_custom() {
        let (can, mut s) = (all(), Settings::default());
        assert!(s.choose("preset", "small", &can));
        assert_eq!((s.format, s.size, s.short().as_str()), (Format::Mp4, Size::P720, "MP4, 720p"));
        assert!(s.choose("quality", "high", &can));
        assert_eq!((s.preset, s.size, s.quality), (Preset::Custom, Size::P720, Quality::High));
        assert!(s.choose("preset", "gif", &can) && s.format == Format::Gif);
        assert!(s.choose("preset", "custom", &can));
        assert_eq!((s.format, s.size, s.quality), (Format::Mp4, Size::P720, Quality::High), "the way back");
        assert!(!s.choose("format", "avi", &can) && !s.choose("colour", "red", &can));
        assert!(!s.bare() && Settings::default().bare());
    }

    #[test]
    fn only_what_ffmpeg_has_is_offered() {
        let few = can(&["libx265", "aac"]);
        let mut s = Settings::default().fitted(&few);
        assert_eq!((s.preset, s.format), (Preset::Modern, Format::Hevc), "without H.264 and AV1");
        let pills = s.pills(&few, None);
        assert_eq!((ids(&pills[0]), ids(&pills[1])), (vec!["modern", "audio", "custom"], vec!["hevc", "audio"]));
        assert!(!s.choose("preset", "share", &few) && !s.choose("format", "mp4", &few));
        let listed = Can::new(" V....D libx264   H.264\n A....D aac  AAC\n", " .S tonemap V->V x\n .S zscale V->V y\n");
        assert!(listed.format(Format::Mp4) && !listed.format(Format::Hevc) && listed.tone_map);
        assert!(!Can::default().format(Format::Audio));
    }

    #[test]
    fn sizes_that_change_nothing_are_dim() {
        let mut s = Settings::default();
        assert_eq!(s.pills(&all(), Some(1080))[2].dim, ["1080"]);
        assert!(s.pills(&all(), Some(2160))[2].dim.is_empty());
        s.choose("preset", "under-10", &all());
        let pills = s.pills(&all(), Some(2160));
        assert_eq!((pills[2].dim.len(), pills[2].chosen.as_ref(), pills[3].chosen.as_ref()), (4, None, None));
    }

    #[test]
    fn the_last_settings_are_kept() {
        let dir = std::env::temp_dir().join(format!("underworld-convert-settings-{}", std::process::id()));
        let file = dir.join("a/video-converter.json");
        assert_eq!(Settings::load(&file), Settings::default());
        let mut s = Settings::default();
        s.choose("size", "480", &all());
        s.save(&file).unwrap();
        assert_eq!(Settings::load(&file), s);
        std::fs::write(&file, "{\"preset\":\"Nonsense\"}").unwrap();
        assert_eq!(Settings::load(&file), Settings::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
