//! Icon lookup for UI display lists (halcyon-ui `ImageSource`): `app:<desktop-id>` resolves the
//! app's icon (the GIcon string the extension reported in `ListItems`, else the desktop file's
//! `Icon=`) in the installed icon themes; `appsym:<desktop-id>` prefers the app's own
//! `<icon>-symbolic` (falling back to the colour icon); `icon:<name>` resolves Adwaita symbolic icons that are
//! not built into halcyon-ui; `steam:<app id>` resolves a Steam game's cached icon (games
//! sub-dock; JPEGs are converted to PNG for halcyon-ui); `cover:<n>` is a media bar's cover, held in
//! memory ([`Icons::add_cover`]). Lookups are cached; a miss is cached too.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use halcyon_ui::render::{ImageData, ImageSource, Picture};

/// Icons halcyon-ui draws itself (its built-in set wins for these ids).
const BUILTIN: [&str; 27] = ["play", "pause", "previous", "next", "search", "apps", "chevron-left", "chevron-right", "volume", "volume-off", "microphone", "settings", "info", "keyboard", "check", "halcyon", "backspace", "enter", "shift", "caps", "tab", "arrow-left", "arrow-right", "arrow-up", "arrow-down", "close", "minimize"];
const SIZES: [&str; 11] = ["scalable", "512x512", "256x256", "192x192", "128x128", "96x96", "72x72", "64x64", "48x48", "32x32", "symbolic"];
const THEMES: [&str; 4] = ["hicolor", "Adwaita", "AdwaitaLegacy", "breeze"];

#[derive(Default)]
struct Inner {
    /// desktop id -> GIcon string from ListItems.
    gicons: HashMap<String, String>,
    found: HashMap<String, Option<PathBuf>>,
    /// Covers and pictures of files by image id, and how many there have been.
    covers: HashMap<String, Arc<Picture>>,
    covers_seen: u64,
}

/// Shared between the renderer (as its `ImageSource`) and the bridge code that learns GIcons.
#[derive(Clone, Default)]
pub struct Icons(Arc<Mutex<Inner>>);

fn data_dirs() -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let mut v = vec![std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"))];
    let sys = std::env::var("XDG_DATA_DIRS").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    v.extend(sys.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    for extra in [home.join(".local/share/flatpak/exports/share"), PathBuf::from("/var/lib/flatpak/exports/share"), PathBuf::from("/usr/share")] {
        if !v.contains(&extra) {
            v.push(extra);
        }
    }
    v
}

/// The `Icon=` of a desktop file (searched in the XDG application dirs).
pub fn desktop_icon(desktop_id: &str) -> Option<String> {
    let file = if desktop_id.ends_with(".desktop") { desktop_id.to_string() } else { format!("{desktop_id}.desktop") };
    for d in data_dirs() {
        if let Ok(s) = std::fs::read_to_string(d.join("applications").join(&file)) {
            let mut in_entry = false;
            for l in s.lines() {
                let l = l.trim();
                if l.starts_with('[') {
                    in_entry = l == "[Desktop Entry]";
                } else if in_entry {
                    if let Some(v) = l.strip_prefix("Icon=") {
                        return Some(v.trim().to_string());
                    }
                }
            }
        }
    }
    None
}

/// Candidate icon names of a serialized GIcon: a file path, a themed name, several names, or
/// `". GThemedIcon a b c"`.
fn gicon_names(gicon: &str) -> Vec<String> {
    let g = gicon.trim();
    if g.is_empty() {
        return vec![];
    }
    if g.starts_with('/') {
        return vec![g.to_string()];
    }
    if let Some(p) = g.strip_prefix("file://") {
        return vec![p.to_string()];
    }
    g.split_whitespace().filter(|t| *t != "." && !t.starts_with("GThemedIcon") && !t.starts_with("GFileIcon")).map(String::from).collect()
}

/// A themed icon name (or an absolute path) to a file.
pub fn find_icon(name: &str, symbolic: bool) -> Option<PathBuf> {
    if name.starts_with('/') {
        let p = PathBuf::from(name);
        return p.is_file().then_some(p);
    }
    let dirs = data_dirs();
    if symbolic {
        for d in &dirs {
            for sub in ["status", "ui", "actions", "devices", "apps", "places", "mimetypes", "categories", "emblems"] {
                let p = d.join(format!("icons/Adwaita/symbolic/{sub}/{name}-symbolic.svg"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        return None;
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let mut roots: Vec<PathBuf> = vec![home.join(".icons")];
    roots.extend(dirs.iter().map(|d| d.join("icons")));
    for theme in THEMES {
        for root in &roots {
            for size in SIZES {
                for ext in ["svg", "png"] {
                    let p = root.join(theme).join(size).join("apps").join(format!("{name}.{ext}"));
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
            // Breeze sorts by kind first.
            for size in ["64", "48", "32"] {
                let p = root.join(theme).join("apps").join(size).join(format!("{name}.svg"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    for d in &dirs {
        for ext in ["svg", "png"] {
            let p = d.join("pixmaps").join(format!("{name}.{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// A JPEG as PNG bytes (halcyon-ui rasterizes SVG and PNG only).
pub fn jpeg_to_png(jpeg: Vec<u8>) -> Option<Vec<u8>> {
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(jpeg), opts);
    let rgb = dec.decode().ok()?;
    let info = dec.info()?;
    let (w, h) = (info.width as u32, info.height as u32);
    if w == 0 || h == 0 || rgb.len() < (w * h * 3) as usize {
        return None;
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().ok()?;
        wr.write_image_data(&rgb[..(w * h * 3) as usize]).ok()?;
    }
    Some(out)
}

fn read(p: &Path) -> Option<ImageData> {
    let b = std::fs::read(p).ok()?;
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    Some(match ext.as_str() {
        "svg" => ImageData::Svg(b),
        "jpg" | "jpeg" => ImageData::Png(jpeg_to_png(b)?),
        _ => ImageData::Png(b),
    })
}

impl Icons {
    /// Keeps a cover and returns its image id. Ids are never reused: the renderer caches by id.
    pub fn add_cover(&self, png: Vec<u8>) -> String {
        self.keep(Picture::from_png(&png).map(Arc::new))
    }

    /// The same for what is decoded already, which costs the frame loop nothing.
    pub fn add_picture(&self, picture: impl Into<Arc<Picture>>) -> String {
        self.keep(Some(picture.into()))
    }

    fn keep(&self, picture: Option<Arc<Picture>>) -> String {
        let mut g = self.0.lock().unwrap();
        g.covers_seen += 1;
        let id = format!("cover:{}", g.covers_seen);
        g.covers.extend(picture.map(|p| (id.clone(), p)));
        id
    }

    pub fn drop_cover(&self, id: &str) {
        self.0.lock().unwrap().covers.remove(id);
    }

    /// The file of an image id that someone else hands out.
    pub fn know(&self, id: &str, file: PathBuf) {
        self.0.lock().unwrap().found.insert(id.into(), Some(file));
    }

    /// Remember the GIcons of `ListItems` entries.
    pub fn learn(&self, items: &[serde_json::Value]) {
        let mut g = self.0.lock().unwrap();
        for it in items {
            if let (Some(app), Some(icon)) = (it["app_id"].as_str(), it["icon"].as_str()) {
                if g.gicons.get(app).map(String::as_str) != Some(icon) {
                    g.gicons.insert(app.to_string(), icon.to_string());
                    g.found.remove(&format!("app:{app}"));
                    g.found.remove(&format!("appsym:{app}"));
                }
            }
        }
    }

    /// Resolve an image id to a file (cached).
    pub fn path(&self, id: &str) -> Option<PathBuf> {
        if let Some(hit) = self.0.lock().unwrap().found.get(id) {
            return hit.clone();
        }
        let found = if let Some(app) = id.strip_prefix("app:") {
            let gicon = self.0.lock().unwrap().gicons.get(app).cloned();
            gicon
                .iter()
                .flat_map(|g| gicon_names(g))
                .chain(desktop_icon(app))
                .chain(std::iter::once(app.trim_end_matches(".desktop").to_string()))
                .find_map(|n| find_icon(&n, false))
        } else if let Some(app) = id.strip_prefix("appsym:") {
            // The app's own symbolic icon (`<icon>-symbolic` in any icon theme), for the
            // dashboard's app column; else its full-colour icon (the renderer dims it).
            let gicon = self.0.lock().unwrap().gicons.get(app).cloned();
            let names: Vec<String> = gicon
                .iter()
                .flat_map(|g| gicon_names(g))
                .chain(desktop_icon(app))
                .chain(std::iter::once(app.trim_end_matches(".desktop").to_string()))
                .filter(|n| !n.starts_with('/'))
                .collect();
            names
                .iter()
                .find_map(|n| {
                    let base = n.trim_end_matches("-symbolic");
                    find_icon(&format!("{base}-symbolic"), false).or_else(|| find_icon(base, true))
                })
                .or_else(|| self.path(&format!("app:{app}")))
        } else if let Some(name) = id.strip_prefix("icon:") {
            if BUILTIN.contains(&name) { None } else { find_icon(name, true) }
        } else if let Some(app) = id.strip_prefix("steam:") {
            app.parse::<u32>().ok().and_then(|a| crate::games::steam::Library::from_env().icon(a))
        } else {
            None
        };
        self.0.lock().unwrap().found.insert(id.to_string(), found.clone());
        found
    }

    /// Adds `"icon_ok"` to each item (the module shows the initial when false).
    pub fn annotate(&self, items: &mut [serde_json::Value]) {
        self.learn(items);
        for it in items.iter_mut() {
            let ok = it["app_id"].as_str().is_some_and(|a| !a.is_empty() && self.path(&format!("app:{a}")).is_some());
            if let Some(o) = it.as_object_mut() {
                o.insert("icon_ok".into(), serde_json::Value::Bool(ok));
            }
        }
    }
}

impl ImageSource for Icons {
    fn load(&mut self, id: &str) -> Option<ImageData> {
        // One that is gone, or could not be read.
        if id.starts_with("cover:") {
            return None;
        }
        if let Some(svg) = crate::files::look::icon_svg(id) {
            return Some(ImageData::Svg(svg.into_bytes()));
        }
        if id == "asset:halcyon-icon" {
            return Some(ImageData::Svg(
                include_bytes!("../../../../data/icons/hicolor/scalable/apps/halcyon-vr.svg").to_vec(),
            ));
        }
        // The settings page's sky pictures: crops of what env-preview renders from halcyon-env.
        let sky: Option<&[u8]> = match id {
            "asset:sky-aurora" => Some(include_bytes!("../../../../data/skies/aurora.png")),
            "asset:sky-afterglow" => Some(include_bytes!("../../../../data/skies/afterglow.png")),
            _ => None,
        };
        if let Some(png) = sky {
            return Some(ImageData::Png(png.to_vec()));
        }
        self.path(id).and_then(|p| read(&p))
    }

    fn picture(&mut self, id: &str) -> Option<Arc<Picture>> {
        id.starts_with("cover:").then(|| self.0.lock().unwrap().covers.get(id).cloned()).flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gicon_strings() {
        assert_eq!(gicon_names("org.gnome.Calculator"), vec!["org.gnome.Calculator"]);
        assert_eq!(gicon_names(". GThemedIcon firefox firefox-symbolic"), vec!["firefox", "firefox-symbolic"]);
        assert_eq!(gicon_names("/opt/x/icon.png"), vec!["/opt/x/icon.png"]);
        assert!(gicon_names("").is_empty());
    }

    #[test]
    fn builtins_are_left_to_halcyon_ui() {
        let i = Icons::default();
        assert_eq!(i.path("icon:halcyon"), None);
        let mut items = vec![serde_json::json!({"app_id": "no.such.app.desktop", "icon": "no-such-icon-xyz"})];
        i.annotate(&mut items);
        assert_eq!(items[0]["icon_ok"], false);
        assert_eq!(i.path("steam:not-a-number"), None);
    }

    /// A made-up 8x8 grey JPEG (one component).
    const TINY_JPEG: [u8; 159] = [
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
        0xFF, 0xDB, 0x00, 0x43, 0x00, 0x10, 0x0B, 0x0C, 0x0E, 0x0C, 0x0A, 0x10, 0x0E, 0x0D, 0x0E, 0x12, 0x11, 0x10, 0x13, 0x18,
        0x28, 0x1A, 0x18, 0x16, 0x16, 0x18, 0x31, 0x23, 0x25, 0x1D, 0x28, 0x3A, 0x33, 0x3D, 0x3C, 0x39, 0x33, 0x38, 0x37, 0x40,
        0x48, 0x5C, 0x4E, 0x40, 0x44, 0x57, 0x45, 0x37, 0x38, 0x50, 0x6D, 0x51, 0x57, 0x5F, 0x62, 0x67, 0x68, 0x67, 0x3E, 0x4D,
        0x71, 0x79, 0x70, 0x64, 0x78, 0x5C, 0x65, 0x67, 0x63, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x08, 0x00, 0x08, 0x01, 0x01,
        0x11, 0x00, 0xFF, 0xC4, 0x00, 0x14, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0xFF, 0xC4, 0x00, 0x14, 0x10, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0x3F, 0xFF, 0xD9,
    ];

    #[test]
    fn jpeg_becomes_png() {
        let png = jpeg_to_png(TINY_JPEG.to_vec()).expect("decodes");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(jpeg_to_png(vec![0xFF, 0xD8, 0x00]), None, "truncated");
    }
}
