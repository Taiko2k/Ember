//! Data for the dashboard's pages (concept2 rail): host calls from the dashboard module.
//!
//! - `apps.list`: installed apps from the desktop files in the XDG data dirs (All apps page).
//! - `audio.graph`, `audio.connect {out, in}`, `audio.disconnect {out, in}`: the PipeWire
//!   graph at node level (`pw-dump`) and linking two nodes port by port by channel (`pw-link`)
//!   for the patch bay. External commands run on threads; calls return the last result at once.
//! - `system.stats`: CPU and memory (`/proc`), GPU load and VRAM (amdgpu sysfs) and
//!   temperatures (hwmon) for the system monitor.
//! - `files.list {path}`, `files.open {path}`: a folder's entries and opening a file with the
//!   desktop's default app (`gio open`); only paths inside the home folder.
//!
//! The audio worker and its profile state live in `patchbay.rs`.

use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

// ---------------------------------------------------------------- apps

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct App {
    /// Desktop file id, e.g. `org.gnome.Console.desktop`.
    pub id: String,
    pub name: String,
}

/// The `[Desktop Entry]` group of a desktop file: a visible application, or None.
pub fn parse_desktop(id: &str, text: &str) -> Option<App> {
    let mut in_entry = false;
    let (mut name, mut kind, mut hidden) = (None, None, false);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "Name" => name = Some(v.trim().to_string()),
            "Type" => kind = Some(v.trim().to_string()),
            "NoDisplay" | "Hidden" if v.trim() == "true" => hidden = true,
            _ => {}
        }
    }
    (kind.as_deref() == Some("Application") && !hidden).then(|| App { id: id.to_string(), name: name.unwrap_or_else(|| id.trim_end_matches(".desktop").into()) })
}

fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let mut v = vec![std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"))];
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    v.extend(sys.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    v
}

/// Every visible app, sorted by name; earlier data dirs win for the same id.
pub fn installed_apps() -> Vec<App> {
    let mut seen = std::collections::HashSet::new();
    let mut apps = Vec::new();
    for d in data_dirs() {
        let Ok(rd) = std::fs::read_dir(d.join("applications")) else { continue };
        for e in rd.flatten() {
            let id = e.file_name().to_string_lossy().into_owned();
            if !id.ends_with(".desktop") || !seen.insert(id.clone()) {
                continue;
            }
            if let Some(app) = std::fs::read_to_string(e.path()).ok().and_then(|t| parse_desktop(&id, &t)) {
                apps.push(app);
            }
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

// ---------------------------------------------------------------- system stats

/// `cpu` totals from `/proc/stat`: (busy, total) jiffies.
pub fn cpu_times(stat: &str) -> Option<(u64, u64)> {
    let line = stat.lines().find(|l| l.starts_with("cpu "))?;
    let v: Vec<u64> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    let total: u64 = v.iter().take(8).sum();
    let idle = v.get(3)? + v.get(4).unwrap_or(&0);
    Some((total - idle, total))
}

/// (used, total) bytes from `/proc/meminfo`.
pub fn memory(meminfo: &str) -> Option<(u64, u64)> {
    let get = |k: &str| meminfo.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse::<u64>().ok());
    let total = get("MemTotal:")? * 1024;
    let avail = get("MemAvailable:")? * 1024;
    Some((total - avail, total))
}

fn read(p: &Path) -> Option<String> {
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

#[derive(Default)]
pub struct Stats {
    last_cpu: Option<(u64, u64)>,
}

impl Stats {
    pub fn sample(&mut self) -> String {
        let cpu = read(Path::new("/proc/stat")).and_then(|s| cpu_times(&s));
        let cpu_pct = match (self.last_cpu, cpu) {
            (Some((b0, t0)), Some((b1, t1))) if t1 > t0 => Some(100.0 * (b1 - b0) as f64 / (t1 - t0) as f64),
            _ => None,
        };
        self.last_cpu = cpu;
        let mem = read(Path::new("/proc/meminfo")).and_then(|s| memory(&s));
        // The first amdgpu card with load figures.
        let mut gpu = Value::Null;
        if let Ok(rd) = std::fs::read_dir("/sys/class/drm") {
            let mut cards: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("card") && !n.to_string_lossy().contains('-'))).collect();
            cards.sort();
            for c in cards {
                let d = c.join("device");
                if let Some(busy) = read(&d.join("gpu_busy_percent")).and_then(|v| v.parse::<f64>().ok()) {
                    let n = |f: &str| read(&d.join(f)).and_then(|v| v.parse::<u64>().ok());
                    gpu = json!({"busy": busy, "vram_used": n("mem_info_vram_used"), "vram_total": n("mem_info_vram_total")});
                    break;
                }
            }
        }
        let mut temps = Vec::new();
        if let Ok(rd) = std::fs::read_dir("/sys/class/hwmon") {
            let mut hw: Vec<_> = rd.flatten().map(|e| e.path()).collect();
            hw.sort();
            for h in hw {
                let name = read(&h.join("name")).unwrap_or_default();
                if let Some(t) = read(&h.join("temp1_input")).and_then(|v| v.parse::<f64>().ok()) {
                    temps.push(json!({"name": name, "c": t / 1000.0}));
                }
            }
        }
        json!({
            "cpu": cpu_pct,
            "mem_used": mem.map(|m| m.0),
            "mem_total": mem.map(|m| m.1),
            "gpu": gpu,
            "temps": temps,
        })
        .to_string()
    }
}

// ---------------------------------------------------------------- files

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// A path inside the home folder (after resolving `..` and links), or an error.
pub fn inside_home(p: &str, home: &Path) -> Result<PathBuf, String> {
    let path = if p.is_empty() { home.to_path_buf() } else { PathBuf::from(p) };
    let canon = path.canonicalize().map_err(|e| format!("{p}: {e}"))?;
    let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    if canon.starts_with(&home) { Ok(canon) } else { Err("only files in the home folder".into()) }
}

pub fn list_dir(p: &Path) -> Result<String, String> {
    let rd = std::fs::read_dir(p).map_err(|e| e.to_string())?;
    let mut v: Vec<(bool, String)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            (!name.starts_with('.')).then(|| (e.file_type().is_ok_and(|t| t.is_dir()), name))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.to_lowercase().cmp(&b.1.to_lowercase())));
    v.truncate(400);
    let entries: Vec<Value> = v.into_iter().map(|(dir, name)| json!({"name": name, "dir": dir})).collect();
    Ok(json!({"path": p.display().to_string(), "home": p == home().canonicalize().unwrap_or_else(|_| home()), "entries": entries}).to_string())
}

// ---------------------------------------------------------------- the calls

#[derive(Default)]
pub struct Pages {
    apps: Arc<Mutex<Option<Vec<App>>>>,
    loading_apps: bool,
    audio: crate::patchbay::Audio,
    stats: Stats,
}

impl Pages {
    pub fn new(simulated: bool) -> Self {
        Self { audio: crate::patchbay::Audio::start(simulated), ..Self::default() }
    }

    pub fn starts_on_desktop(&self) -> bool {
        self.audio.starts_on_desktop
    }

    pub fn activate_profile(&self) {
        self.audio.activate_profile();
    }

    pub fn shutdown(&mut self) {
        self.audio.shutdown();
    }

    pub fn handles(name: &str) -> bool {
        crate::patchbay::Audio::handles(name) || matches!(name, "apps.list" | "system.stats" | "files.list" | "files.open")
    }

    pub fn call(&mut self, name: &str, args: &str) -> Result<String, String> {
        match name {
            "apps.list" => {
                if let Some(a) = self.apps.lock().unwrap().as_ref() {
                    return Ok(serde_json::to_string(a).unwrap_or_default());
                }
                if !self.loading_apps {
                    self.loading_apps = true;
                    let slot = self.apps.clone();
                    std::thread::spawn(move || *slot.lock().unwrap() = Some(installed_apps()));
                }
                Err("loading".into())
            }
            name if crate::patchbay::Audio::handles(name) => self.audio.call(name, args),
            "system.stats" => Ok(self.stats.sample()),
            "files.list" | "files.open" => {
                let v: Value = serde_json::from_str(args).unwrap_or(Value::Null);
                let p = inside_home(v["path"].as_str().unwrap_or(""), &home())?;
                if name == "files.list" {
                    list_dir(&p)
                } else {
                    log::info!("[pages] opening a file with the default app");
                    std::process::Command::new("gio").arg("open").arg(&p).spawn().map_err(|e| e.to_string())?;
                    Ok(String::new())
                }
            }
            _ => Err(format!("unknown page call {name}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_files() {
        let a = parse_desktop("x.desktop", "[Desktop Entry]\nType=Application\nName=Calc\n[Desktop Action new]\nName=New\n").unwrap();
        assert_eq!(a.name, "Calc");
        assert!(parse_desktop("y.desktop", "[Desktop Entry]\nType=Application\nName=Y\nNoDisplay=true\n").is_none());
        assert!(parse_desktop("z.desktop", "[Desktop Entry]\nType=Link\nName=Z\n").is_none());
    }

    #[test]
    fn proc_parsers() {
        assert_eq!(cpu_times("cpu  10 0 10 70 10 0 0 0 0 0\ncpu0 1 2"), Some((20, 100)));
        assert_eq!(memory("MemTotal: 1000 kB\nMemFree: 1 kB\nMemAvailable: 250 kB\n"), Some((750 * 1024, 1000 * 1024)));
    }

    #[test]
    fn files_stay_in_home() {
        let tmp = std::env::temp_dir();
        assert!(inside_home(tmp.to_str().unwrap(), Path::new("/nonexistent-home")).is_err());
        assert!(inside_home("/", &tmp).is_err());
        assert!(inside_home(tmp.to_str().unwrap(), &tmp).is_ok());
    }
}
