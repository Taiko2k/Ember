//! Steam's local library, read-only: game names from `steamapps/appmanifest_<id>.acf` (in every
//! library folder listed in `steamapps/libraryfolders.vdf`) and icons from Steam's image cache
//! (`appcache/librarycache`). The Steam root is looked up from `$HOME/.steam/steam`,
//! `$HOME/.steam/root`, `$XDG_DATA_HOME/Steam` and the Flatpak's data folder; nothing is
//! hardcoded and nothing is written.
//!
//! The files are Valve's text KeyValues format ("VDF"): quoted keys and values, `{ }` for nested
//! sections, `//` comments.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A parsed KeyValues node.
#[derive(Clone, Debug, PartialEq)]
pub enum Vdf {
    Str(String),
    Obj(Vec<(String, Vdf)>),
}

impl Vdf {
    /// The first child named `key` (KeyValues keys are case-insensitive).
    pub fn get(&self, key: &str) -> Option<&Vdf> {
        match self {
            Vdf::Obj(v) => v.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v),
            Vdf::Str(_) => None,
        }
    }

    pub fn str(&self) -> Option<&str> {
        match self {
            Vdf::Str(s) => Some(s),
            Vdf::Obj(_) => None,
        }
    }

    pub fn entries(&self) -> &[(String, Vdf)] {
        match self {
            Vdf::Obj(v) => v,
            Vdf::Str(_) => &[],
        }
    }
}

#[derive(Debug, PartialEq)]
enum Tok {
    S(String),
    Open,
    Close,
}

fn tokens(text: &str) -> Option<Vec<Tok>> {
    let mut out = Vec::new();
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            c if c.is_whitespace() => {}
            '{' => out.push(Tok::Open),
            '}' => out.push(Tok::Close),
            '/' if it.peek() == Some(&'/') => {
                for c in it.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '"' => {
                let mut s = String::new();
                loop {
                    match it.next()? {
                        '"' => break,
                        '\\' => match it.next()? {
                            'n' => s.push('\n'),
                            't' => s.push('\t'),
                            other => s.push(other),
                        },
                        other => s.push(other),
                    }
                }
                out.push(Tok::S(s));
            }
            // Unquoted tokens (allowed by the format, rare in Steam's files).
            _ => {
                let mut s = String::from(c);
                while let Some(&n) = it.peek() {
                    if n.is_whitespace() || n == '{' || n == '}' || n == '"' {
                        break;
                    }
                    s.push(n);
                    it.next();
                }
                out.push(Tok::S(s));
            }
        }
    }
    Some(out)
}

fn object(toks: &[Tok], i: &mut usize, nested: bool) -> Option<Vdf> {
    let mut v = Vec::new();
    while *i < toks.len() {
        match &toks[*i] {
            Tok::Close if nested => {
                *i += 1;
                return Some(Vdf::Obj(v));
            }
            Tok::S(k) => {
                *i += 1;
                match toks.get(*i)? {
                    Tok::S(val) => {
                        *i += 1;
                        v.push((k.clone(), Vdf::Str(val.clone())));
                    }
                    Tok::Open => {
                        *i += 1;
                        v.push((k.clone(), object(toks, i, true)?));
                    }
                    Tok::Close => return None,
                }
            }
            _ => return None,
        }
    }
    (!nested).then_some(Vdf::Obj(v))
}

/// Parses a KeyValues text file into its top-level object (`None` if it is malformed).
pub fn parse_vdf(text: &str) -> Option<Vdf> {
    let toks = tokens(text)?;
    let mut i = 0;
    object(&toks, &mut i, false)
}

/// The game's name from an `appmanifest_<id>.acf`.
pub fn manifest_name(acf: &str) -> Option<String> {
    let v = parse_vdf(acf)?;
    let name = v.get("AppState")?.get("name")?.str()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// The library folders listed in `libraryfolders.vdf` (each has its own `steamapps`).
pub fn library_paths(vdf: &str) -> Vec<PathBuf> {
    let Some(v) = parse_vdf(vdf) else { return vec![] };
    let Some(root) = v.get("libraryfolders") else { return vec![] };
    root.entries()
        .iter()
        .filter_map(|(_, f)| match f {
            Vdf::Obj(_) => f.get("path").and_then(Vdf::str).map(PathBuf::from),
            // Older format: "1" "/path".
            Vdf::Str(s) if s.starts_with('/') => Some(PathBuf::from(s)),
            Vdf::Str(_) => None,
        })
        .collect()
}

/// Steam root candidates, from the user's home and XDG data folder (existing ones, deduplicated
/// by their canonical path).
pub fn roots_from(home: Option<&Path>, xdg_data: Option<&Path>) -> Vec<PathBuf> {
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Some(h) = home {
        cands.push(h.join(".steam/steam"));
        cands.push(h.join(".steam/root"));
    }
    match (xdg_data, home) {
        (Some(d), _) => cands.push(d.join("Steam")),
        (None, Some(h)) => cands.push(h.join(".local/share/Steam")),
        _ => {}
    }
    if let Some(h) = home {
        cands.push(h.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"));
    }
    let mut out: Vec<PathBuf> = Vec::new();
    for c in cands {
        let Ok(real) = c.canonicalize() else { continue };
        if real.join("steamapps").is_dir() && !out.contains(&real) {
            out.push(real);
        }
    }
    out
}

pub fn steam_roots() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let xdg = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()).map(PathBuf::from);
    roots_from(home.as_deref(), xdg.as_deref())
}

/// A file name of 40 hex digits plus `.jpg`: the per-app icon in the newer cache layout.
fn is_hash_jpg(name: &str) -> bool {
    name.strip_suffix(".jpg").is_some_and(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The best icon for `app_id` in a `librarycache` folder: the square app icon (the hash-named
/// JPEG in `<id>/`, or `<id>_icon.jpg` in the older flat layout), else the header image.
pub fn icon_in(cache: &Path, app_id: u32) -> Option<PathBuf> {
    let dir = cache.join(app_id.to_string());
    if let Ok(rd) = std::fs::read_dir(&dir) {
        // The icon is the smallest hash-named JPEG at the top level.
        let mut icons: Vec<(u64, PathBuf)> = rd
            .flatten()
            .filter(|e| e.file_name().to_str().is_some_and(is_hash_jpg))
            .filter_map(|e| Some((e.metadata().ok().filter(|m| m.is_file())?.len(), e.path())))
            .collect();
        icons.sort();
        if let Some((_, p)) = icons.into_iter().next() {
            return Some(p);
        }
    }
    [format!("{app_id}_icon.jpg"), format!("{app_id}/header.jpg"), format!("{app_id}_header.jpg")]
        .into_iter()
        .map(|f| cache.join(f))
        .find(|p| p.is_file())
}

/// Name and icon lookups over every Steam root and library folder (names cached; a miss is
/// cached too until [`Library::forget_misses`]).
#[derive(Default)]
pub struct Library {
    roots: Vec<PathBuf>,
    names: HashMap<u32, Option<String>>,
    icons: HashMap<u32, Option<PathBuf>>,
}

impl Library {
    pub fn new(roots: Vec<PathBuf>) -> Self {
        Library { roots, names: HashMap::new(), icons: HashMap::new() }
    }

    pub fn from_env() -> Self {
        Self::new(steam_roots())
    }

    fn steamapps_dirs(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = Vec::new();
        for r in &self.roots {
            let own = r.join("steamapps");
            if !v.contains(&own) {
                v.push(own.clone());
            }
            if let Ok(t) = std::fs::read_to_string(own.join("libraryfolders.vdf")) {
                for p in library_paths(&t) {
                    let d = p.join("steamapps");
                    if !v.contains(&d) {
                        v.push(d);
                    }
                }
            }
        }
        v
    }

    pub fn name(&mut self, app_id: u32) -> Option<String> {
        if let Some(n) = self.names.get(&app_id) {
            return n.clone();
        }
        let file = format!("appmanifest_{app_id}.acf");
        let n = self.steamapps_dirs().into_iter().find_map(|d| std::fs::read_to_string(d.join(&file)).ok().and_then(|t| manifest_name(&t)));
        self.names.insert(app_id, n.clone());
        n
    }

    pub fn forget_misses(&mut self) {
        self.names.retain(|_, n| n.is_some());
        self.icons.retain(|_, n| n.is_some());
    }

    pub fn icon(&mut self, app_id: u32) -> Option<PathBuf> {
        if let Some(p) = self.icons.get(&app_id) {
            return p.clone();
        }
        let p = self.roots.iter().find_map(|r| icon_in(&r.join("appcache/librarycache"), app_id));
        self.icons.insert(app_id, p.clone());
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACF: &str = r#"
"AppState"
{
	"appid"		"424242"
	"Universe"		"1"
	"name"		"Example \"Quoted\" Game"
	"StateFlags"		"4"
	// a comment
	"UserConfig"
	{
		"language"		"english"
	}
}
"#;

    const FOLDERS: &str = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"/srv/games/SteamLibrary"
		"label"		""
		"apps"
		{
			"424242"		"1234"
		}
	}
	"1"
	{
		"PATH"		"/mnt/other"
	}
}
"#;

    #[test]
    fn vdf_parses_nested_sections_and_escapes() {
        let v = parse_vdf(ACF).unwrap();
        let app = v.get("appstate").unwrap();
        assert_eq!(app.get("APPID").and_then(Vdf::str), Some("424242"));
        assert_eq!(app.get("UserConfig").and_then(|u| u.get("language")).and_then(Vdf::str), Some("english"));
        assert_eq!(manifest_name(ACF).as_deref(), Some("Example \"Quoted\" Game"));
    }

    #[test]
    fn vdf_rejects_broken_files() {
        assert_eq!(parse_vdf(r#""a" { "b" "c" "#), None, "unclosed section");
        assert_eq!(parse_vdf(r#""a" "#), None, "key without value");
        assert_eq!(parse_vdf(r#""a" "b" }"#), None, "stray close");
        assert_eq!(manifest_name(r#""AppState" { "name" "" }"#), None);
        assert_eq!(manifest_name(r#""Other" { "name" "x" }"#), None);
        assert_eq!(parse_vdf(""), Some(Vdf::Obj(vec![])));
    }

    #[test]
    fn library_folders() {
        assert_eq!(library_paths(FOLDERS), vec![PathBuf::from("/srv/games/SteamLibrary"), PathBuf::from("/mnt/other")]);
        assert_eq!(library_paths(r#""libraryfolders" { "1" "/old/style" "contentstatsid" "123" }"#), vec![PathBuf::from("/old/style")]);
        assert!(library_paths("garbage {").is_empty());
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("underworld-steam-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn library_names_and_icons_from_a_fake_root() {
        let home = tmp("lib");
        let root = home.join(".local/share/Steam");
        let other = home.join("SecondLibrary");
        std::fs::create_dir_all(root.join("steamapps")).unwrap();
        std::fs::create_dir_all(other.join("steamapps")).unwrap();
        std::fs::write(
            root.join("steamapps/libraryfolders.vdf"),
            format!("\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} \"1\" {{ \"path\" \"{}\" }} }}", root.display(), other.display()),
        )
        .unwrap();
        std::fs::write(other.join("steamapps/appmanifest_424242.acf"), ACF).unwrap();
        let cache = root.join("appcache/librarycache");
        std::fs::create_dir_all(cache.join("424242")).unwrap();
        std::fs::write(cache.join("424242/header.jpg"), [0u8; 64]).unwrap();
        std::fs::write(cache.join("424242/library_600x900.jpg"), [0u8; 64]).unwrap();
        let icon = format!("{}.jpg", "ab".repeat(20));
        std::fs::write(cache.join("424242").join(&icon), [0u8; 8]).unwrap();
        std::fs::write(cache.join("77_header.jpg"), [0u8; 8]).unwrap();

        let roots = roots_from(Some(&home), None);
        assert_eq!(roots, vec![root.canonicalize().unwrap()]);
        let mut lib = Library::new(roots);
        assert_eq!(lib.name(424242).as_deref(), Some("Example \"Quoted\" Game"));
        assert_eq!(lib.name(1), None);
        assert_eq!(lib.icon(424242).and_then(|p| p.file_name().map(|f| f.to_string_lossy().into_owned())), Some(icon));
        assert!(lib.icon(77).is_some_and(|p| p.ends_with("77_header.jpg")), "older flat cache layout");
        assert_eq!(lib.icon(1), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn no_steam_no_roots() {
        let home = tmp("none");
        assert!(roots_from(Some(&home), Some(&home.join("data"))).is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }
}
