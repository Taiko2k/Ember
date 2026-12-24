//! What sits on the dashboard: desktop windows from the stream (windows.rs, placed by
//! placement.rs) and module panels (module_panels.rs). Both produce quad layers, occluders for
//! the lasers layer, and hits. Settings persistence is in settings.rs.

pub mod border;
/// Close and minimize buttons above a window's top edge (FEATURES 4.6 to 4.8).
pub mod buttons;
pub mod failures;
/// In-headset download of the speech models (offer, progress, reload).
pub mod model_download;
#[allow(dead_code)] // Called by the app settings command and module seed paths.
pub mod dashboard_settings;
pub mod film;
pub mod module_panels;
/// Host notices on a glass panel straight ahead ("GNOME extension not found", ...).
pub mod notice;
pub mod placement;
pub mod placeholder;
pub mod resize;
/// Persistent user settings (settings.toml) and the component toggles.
pub mod settings;
/// Preferred audio output / input devices: apply, restore on exit (settings Audio tab).
pub mod audio;
pub mod stage;
pub mod window_grab;
pub mod window_controls;
pub mod window_shadow;
pub mod windows;
