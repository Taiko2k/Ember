//! Persistence for the dashboard's VR window size and GNOME UI scale.

use std::io::{ErrorKind, Write};
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use underworld_layout::quantize_window_scale;
use underworld_proto::Event;

pub const WINDOW_SCALE_KEY: &str = "underworld_window_scale";

fn path(name: &str) -> Result<PathBuf> {
    Ok(folder()?.join("dashboard").join(name))
}

/// Where the settings of Underworld are.
pub fn folder() -> Result<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .context("cannot locate the Underworld config directory")?;
    Ok(config.join("underworld"))
}

fn scale(json: &str) -> Result<f32> {
    let value = serde_json::from_str::<f32>(json).context("window scale must be a JSON number")?;
    ensure!(value.is_finite(), "window scale must be finite");
    Ok(quantize_window_scale(value))
}

/// Seed a newly loaded dashboard via the same event path as its other retained state.
pub fn load_window_scale() -> Result<Option<Event>> {
    let file = path("window-scale.json")?;
    match std::fs::read_to_string(&file) {
        Ok(json) => Ok(Some(Event::BusSignal {
            name: WINDOW_SCALE_KEY.into(),
            body: scale(&json)?.to_string(),
        })),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", file.display())),
    }
}

/// Save the dashboard's window-scale value after its guest-side debounce.
pub fn save_window_scale(json: &str) -> Result<()> {
    let value = scale(json)?;
    save(path("window-scale.json")?, value)
}

pub fn load_ui_scale() -> Result<Option<f64>> {
    match std::fs::read_to_string(path("ui-scale.json")?) {
        Ok(json) => {
            let value = serde_json::from_str::<f64>(&json)?;
            ensure!((1.0..=4.0).contains(&value), "invalid UI scale");
            Ok(Some(value))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn save_ui_scale(value: f64) -> Result<()> {
    save(path("ui-scale.json")?, value)
}

pub fn save(file: PathBuf, value: impl std::fmt::Display) -> Result<()> {
    std::fs::create_dir_all(file.parent().unwrap())?;
    let temporary = file.with_extension(format!("tmp-{}", std::process::id()));
    let saved = (|| {
        let mut out = std::fs::File::create(&temporary)?;
        writeln!(out, "{value}")?;
        out.sync_all()?;
        std::fs::rename(&temporary, &file)
    })();
    if saved.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    saved.with_context(|| format!("saving {}", file.display()))
}
