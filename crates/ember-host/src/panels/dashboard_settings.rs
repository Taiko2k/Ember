//! Persistence for the dashboard's window-scale control. The app routes settings commands
//! here after checking the module name and Settings capability.

use std::io::{ErrorKind, Write};
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use ember_layout::quantize_window_scale;
use ember_proto::Event;

pub const WINDOW_SCALE_KEY: &str = "ember_window_scale";

fn path() -> Result<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .context("cannot locate the Ember config directory")?;
    Ok(config.join("ember").join("dashboard").join("window-scale.json"))
}

fn scale(json: &str) -> Result<f32> {
    let value = serde_json::from_str::<f32>(json).context("window scale must be a JSON number")?;
    ensure!(value.is_finite(), "window scale must be finite");
    Ok(quantize_window_scale(value))
}

/// Seed a newly loaded dashboard via the same event path as its other retained state.
pub fn load_window_scale() -> Result<Option<Event>> {
    let file = path()?;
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
    let file = path()?;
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
