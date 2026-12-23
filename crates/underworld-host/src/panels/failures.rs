//! Text of the headset notices for silent failures that are not voice or agent ones: the
//! dashboard module is not built, window capture fails. Plain functions, tested without a headset.

use super::notice::Notice;
use crate::modules::status::{ModuleState, ModuleStatus};

pub const DASHBOARD_KEY: &str = "dashboard-missing";
pub const CAPTURE_KEY: &str = "capture";

/// `Some` while the dashboard module has no running instance because its file is missing or
/// failed to load (a load in progress, with no error yet, shows nothing).
pub fn dashboard_notice(st: &ModuleStatus) -> Option<Notice> {
    if st.name != "dashboard" || st.state != ModuleState::NotLoaded {
        return None;
    }
    let missing = !std::path::Path::new(&st.path).is_file();
    (missing || st.last_error.is_some()).then(|| Notice::new("Dashboard not built", "Run tools/build-host.sh, then restart Underworld."))
}

/// Window capture failed; `reason` is the first line of the error, cut short.
pub fn capture_notice(reason: &str) -> Notice {
    let line = reason.lines().next().unwrap_or("").trim();
    let short: String = line.chars().take(120).collect();
    let body = if short.is_empty() { "Underworld will try again.".to_string() } else { format!("{short}. Underworld will try again.") };
    Notice::new("Window capture failed", body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(path: &str, state: ModuleState, err: Option<&str>) -> ModuleStatus {
        let mut s = ModuleStatus::new(0, "dashboard", path);
        s.state = state;
        s.last_error = err.map(str::to_string);
        s
    }

    #[test]
    fn dashboard_notice_cases() {
        assert!(dashboard_notice(&st("/nonexistent/underworld_mod_dashboard.wasm", ModuleState::NotLoaded, None)).is_some());
        assert!(dashboard_notice(&st("Cargo.toml", ModuleState::NotLoaded, Some("bad wasm"))).is_some());
        assert!(dashboard_notice(&st("Cargo.toml", ModuleState::NotLoaded, None)).is_none(), "still loading");
        assert!(dashboard_notice(&st("/nonexistent", ModuleState::Running, None)).is_none());
        let mut other = st("/nonexistent", ModuleState::NotLoaded, None);
        other.name = "agent".into();
        assert!(dashboard_notice(&other).is_none());
    }

    #[test]
    fn capture_notice_is_short() {
        let n = capture_notice("pipewire stream: no more input formats\nmore");
        assert_eq!(n.title, "Window capture failed");
        assert_eq!(n.body, "pipewire stream: no more input formats. Underworld will try again.");
        assert_eq!(capture_notice("").body, "Underworld will try again.");
    }
}
