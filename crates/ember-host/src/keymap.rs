//! The desktop's keyboard layout for the VR keyboard (FEATURES 7.5): GNOME's current input
//! source (`org.gnome.desktop.input-sources`) compiled with libxkbcommon and turned into
//! legends per evdev key code. Modules get it as the `Keymap` bus signal (JSON, see
//! [`Keymap`]); the keyboard itself sends evdev codes back (`KeyCode`), which the desktop
//! interprets with its own keymap, so a stale legend never changes what is typed.

use std::collections::BTreeMap;
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde::Serialize;
use xkbcommon::xkb;

/// Keys whose legends come from the keymap (the printable block of a 105-key board).
pub const PRINTABLE: &[u32] = &[
    41, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, // ` 1..0 - =
    16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, // q..p [ ]
    30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 43, // a..' and \ (ISO #)
    86, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, // ISO < and z../
];

/// What the keyboard module needs: legends `[base, shift, altgr]` per evdev code ("" = none).
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Keymap {
    /// The input source id, e.g. "de+nodeadkeys".
    pub source: String,
    /// Human name of the layout ("German (no dead keys)"), shown on the space bar.
    pub name: String,
    /// ISO geometry (the extra key left of Z, Enter over two rows) rather than ANSI.
    pub iso: bool,
    pub keys: BTreeMap<u32, [String; 3]>,
}

/// Compiles `layout`/`variant` (and xkb options) and reads the legends.
pub fn build(layout: &str, variant: &str, options: &str) -> Option<Keymap> {
    let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let opts = (!options.is_empty()).then(|| options.to_string());
    let km = xkb::Keymap::new_from_names(&ctx, "evdev", "pc105", layout, variant, opts, xkb::KEYMAP_COMPILE_NO_FLAGS)?;
    let shift = 1u32 << km.mod_get_index(xkb::MOD_NAME_SHIFT);
    // AltGr is ISO_Level3_Shift, which xkeyboard-config maps to Mod5.
    let level3 = 1u32 << km.mod_get_index("Mod5");
    let mut state = xkb::State::new(&km);
    let mut label = |code: u32, mods: u32| -> String {
        state.update_mask(mods, 0, 0, 0, 0, 0);
        let kc = xkb::Keycode::new(code + 8);
        let text = state.key_get_utf8(kc);
        if !text.is_empty() && !text.chars().any(char::is_control) {
            return text;
        }
        dead_key_legend(&xkb::keysym_get_name(state.key_get_one_sym(kc))).to_string()
    };
    let mut keys = BTreeMap::new();
    for &code in PRINTABLE {
        let base = label(code, 0);
        let shifted = label(code, shift);
        let alt = label(code, level3);
        let alt = if alt == base || alt == shifted { String::new() } else { alt };
        if !base.is_empty() || !shifted.is_empty() {
            keys.insert(code, [base, shifted, alt]);
        }
    }
    let name = km.layout_get_name(0).to_string();
    let source = if variant.is_empty() { layout.to_string() } else { format!("{layout}+{variant}") };
    // US-style layouts have no key left of Z; everything else gets the ISO board.
    let iso = !(layout == "us" || layout.starts_with("us(")) && keys.contains_key(&86);
    Some(Keymap { source, name, iso, keys })
}

/// A spacing character for dead keys, so their key still shows what it does.
fn dead_key_legend(keysym_name: &str) -> &'static str {
    match keysym_name.strip_prefix("dead_").unwrap_or("") {
        "grave" => "`",
        "acute" => "´",
        "circumflex" => "^",
        "tilde" => "~",
        "diaeresis" => "¨",
        "cedilla" => "¸",
        "abovering" => "°",
        "caron" => "ˇ",
        "macron" => "¯",
        "breve" => "˘",
        "doubleacute" => "˝",
        "ogonek" => "˛",
        "abovedot" => "˙",
        _ => "",
    }
}

/// The current xkb input source and options from GNOME's settings, as (layout, variant, options).
fn current_source() -> Option<(String, String, String)> {
    let get = |key: &str| -> Option<String> {
        let out = Command::new("gsettings").args(["get", "org.gnome.desktop.input-sources", key]).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    // The most recently used source is the active one; `sources` is the fallback.
    let pairs = |text: &str| -> Vec<(String, String)> {
        let q = quoted(text);
        q.chunks(2).filter(|c| c.len() == 2).map(|c| (c[0].clone(), c[1].clone())).collect()
    };
    let mut list = get("mru-sources").map(|t| pairs(&t)).unwrap_or_default();
    list.extend(get("sources").map(|t| pairs(&t)).unwrap_or_default());
    let id = list.into_iter().find(|(kind, _)| kind == "xkb").map(|(_, id)| id).unwrap_or_else(|| "us".into());
    let (layout, variant) = id.split_once('+').map(|(l, v)| (l.to_string(), v.to_string())).unwrap_or((id, String::new()));
    let options = get("xkb-options").map(|t| quoted(&t).join(",")).unwrap_or_default();
    Some((layout, variant, options))
}

/// The single-quoted strings of a GVariant text (`[('xkb', 'us'), ('xkb', 'de')]`).
fn quoted(text: &str) -> Vec<String> {
    text.split('\'').skip(1).step_by(2).map(str::to_string).collect()
}

/// Watches the desktop's input source on a thread; yields the `Keymap` JSON at start and
/// whenever the layout changes.
pub fn watch() -> Receiver<String> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new().name("keymap".into()).spawn(move || {
        let mut last: Option<(String, String, String)> = None;
        loop {
            let now = current_source();
            if now.is_some() && now != last {
                let (layout, variant, options) = now.clone().unwrap();
                match build(&layout, &variant, &options).or_else(|| build("us", "", "")) {
                    Some(k) => {
                        log::info!("[keymap] {} ({}), {} keys", k.source, k.name, k.keys.len());
                        if tx.send(serde_json::to_string(&k).unwrap_or_default()).is_err() {
                            return;
                        }
                    }
                    None => log::warn!("[keymap] could not compile {layout}+{variant}: the VR keyboard keeps its legends"),
                }
                last = now;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
    if let Err(e) = spawned {
        log::error!("[keymap] watcher thread: {e}");
    }
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn us_and_german_legends() {
        let Some(us) = build("us", "", "") else { return }; // no xkeyboard-config installed
        assert!(!us.iso);
        assert_eq!(us.keys[&16], ["q".to_string(), "Q".into(), String::new()]);
        assert_eq!(us.keys[&3][1], "@");
        let de = build("de", "", "").unwrap();
        assert!(de.iso);
        assert_eq!(de.keys[&21][0], "z"); // QWERTZ
        assert_eq!(de.keys[&16][2], "@"); // AltGr+Q
        assert_eq!(de.keys[&13][0], "´"); // a dead key keeps a legend
        assert_eq!(de.keys[&86][0], "<");
    }

    #[test]
    fn gvariant_strings() {
        assert_eq!(quoted("[('xkb', 'us'), ('xkb', 'de+nodeadkeys')]"), ["xkb", "us", "xkb", "de+nodeadkeys"]);
        assert!(quoted("@as []").is_empty());
    }
}
