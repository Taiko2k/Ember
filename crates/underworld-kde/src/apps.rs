//! Installed apps: their desktop files, which one a window belongs to, the launchers pinned to
//! Plasma's task manager (Underworld's favourites) and starting one.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::access::xdg;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct App {
    /// With the `.desktop`.
    pub id: String,
    pub name: String,
    pub icon: String,
    pub exec: String,
    pub path: String,
    pub wm_class: String,
    pub terminal: bool,
    pub hidden: bool,
}

#[derive(Default)]
pub struct Apps {
    by_id: HashMap<String, App>,
    lower: HashMap<String, String>,
    classes: HashMap<String, String>,
}

/// Plasma's task manager without a change by the user.
const DEFAULT_LAUNCHERS: &str = "applications:systemsettings.desktop,applications:org.kde.discover.desktop,preferred://filemanager,preferred://browser";

fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![xdg("XDG_DATA_HOME", ".local/share")];
    let system = std::env::var("XDG_DATA_DIRS").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(system.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    for flatpak in [dirs[0].join("flatpak/exports/share"), "/var/lib/flatpak/exports/share".into()] {
        if !dirs.contains(&flatpak) {
            dirs.push(flatpak);
        }
    }
    dirs
}

/// `de_AT.UTF-8` -> `de_AT`, `de`.
fn languages() -> Vec<String> {
    let set = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty())).unwrap_or_default();
    let full = set.split(['.', '@']).next().unwrap_or("").to_string();
    let short = full.split('_').next().unwrap_or("").to_string();
    [full, short].into_iter().filter(|l| !l.is_empty()).collect()
}

/// `None`: not an application.
pub fn parse(id: &str, text: &str, languages: &[String]) -> Option<App> {
    let mut app = App { id: id.into(), ..App::default() };
    let mut names: HashMap<&str, &str> = HashMap::new();
    let mut inside = false;
    let mut kind = "";
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| inside && !line.starts_with('#')) else { continue };
        let (key, value) = (key.trim(), value.trim());
        match key {
            "Type" => kind = value,
            "Icon" => app.icon = value.into(),
            "Exec" => app.exec = value.into(),
            "Path" => app.path = value.into(),
            "StartupWMClass" => app.wm_class = value.into(),
            "Terminal" => app.terminal = value == "true",
            "NoDisplay" | "Hidden" => app.hidden |= value == "true",
            _ if key == "Name" => drop(names.insert("", value)),
            _ => {
                if let Some(l) = key.strip_prefix("Name[").and_then(|k| k.strip_suffix(']')) {
                    names.insert(l, value);
                }
            }
        }
    }
    app.name = languages.iter().map(String::as_str).chain([""]).find_map(|l| names.get(l)).copied().unwrap_or(id).to_string();
    (kind == "Application" && !app.exec.is_empty()).then_some(app)
}

/// An `Exec=` line as arguments, without its field codes.
pub fn arguments(app: &App) -> Vec<String> {
    let mut args = Vec::new();
    let mut now: Option<String> = None;
    let mut quoted = false;
    let mut chars = app.exec.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                now.get_or_insert_default();
            }
            '\\' if quoted => now.get_or_insert_default().extend(chars.next()),
            c if c.is_whitespace() && !quoted => args.extend(now.take()),
            '%' if !quoted => match chars.next() {
                Some('%') => now.get_or_insert_default().push('%'),
                Some('c') => now.get_or_insert_default().push_str(&app.name),
                Some('i') if !app.icon.is_empty() => {
                    args.extend(["--icon".into(), app.icon.clone()]);
                }
                _ => {}
            },
            c => now.get_or_insert_default().push(c),
        }
    }
    args.extend(now);
    args
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
}

impl Apps {
    pub fn load() -> Self {
        let mut apps = Self::default();
        let languages = languages();
        for dir in data_dirs() {
            apps.scan(&dir.join("applications"), "", &languages);
        }
        for app in apps.by_id.values() {
            apps.lower.insert(app.id.trim_end_matches(".desktop").to_lowercase(), app.id.clone());
            if !app.wm_class.is_empty() && !app.hidden {
                apps.classes.insert(app.wm_class.to_lowercase(), app.id.clone());
            }
        }
        apps
    }

    fn scan(&mut self, dir: &Path, prefix: &str, languages: &[String]) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
            if path.is_dir() {
                self.scan(&path, &format!("{prefix}{name}-"), languages);
            } else if name.ends_with(".desktop") {
                let id = format!("{prefix}{name}");
                // The first folder wins, also when it hides the app.
                if !self.by_id.contains_key(&id)
                    && let Some(app) = fs::read_to_string(&path).ok().and_then(|t| parse(&id, &t, languages))
                {
                    self.by_id.insert(id, app);
                }
            }
        }
    }

    pub fn get(&self, id: &str) -> Option<&App> {
        self.by_id.get(id)
    }

    /// The app of a window, by what KWin knows of it.
    pub fn of_window(&self, desktop_file: &str, class: &str, name: &str) -> Option<&App> {
        let names = [desktop_file, class, name];
        names.iter().filter(|n| !n.is_empty()).find_map(|n| {
            let n = n.trim_end_matches(".desktop");
            let low = n.to_lowercase();
            self.by_id.get(&format!("{n}.desktop"))
                .or_else(|| self.by_id.get(self.lower.get(&low)?))
                .or_else(|| self.by_id.get(self.classes.get(&low)?))
        })
    }

    /// The launchers pinned to the task manager, in order.
    pub fn favourites(&self) -> Vec<String> {
        let config = fs::read_to_string(xdg("XDG_CONFIG_HOME", ".config").join("plasma-org.kde.plasma.desktop-appletsrc")).unwrap_or_default();
        let list = pinned_launchers(&config).unwrap_or_else(|| DEFAULT_LAUNCHERS.into());
        let mut ids = Vec::new();
        for entry in list.split(',').map(str::trim) {
            // An entry can be bound to activities: `[id,id]\napplications:x.desktop`.
            let entry = entry.rsplit("\\n").next().unwrap_or(entry);
            let id = if let Some(id) = entry.strip_prefix("applications:") {
                Some(id.to_string())
            } else if let Some(kind) = entry.strip_prefix("preferred://") {
                default_app(match kind {
                    "browser" => "x-scheme-handler/https",
                    "filemanager" => "inode/directory",
                    "mailer" => "x-scheme-handler/mailto",
                    _ => continue,
                })
            } else {
                entry.strip_prefix("file://").and_then(|p| p.rsplit('/').next()).map(String::from)
            };
            if let Some(id) = id.filter(|id| self.by_id.contains_key(id) && !ids.contains(id)) {
                ids.push(id);
            }
        }
        ids
    }

    /// Starts an app on its own, so that it outlives the bridge.
    pub fn launch(&self, id: &str) -> Result<()> {
        let app = self.get(id).with_context(|| format!("unknown app {id}"))?;
        let mut args = arguments(app);
        if args.is_empty() {
            bail!("{id} has nothing to run");
        }
        if app.terminal {
            let terminal: &[&str] = if on_path("xdg-terminal-exec") { &["xdg-terminal-exec"] } else { &["konsole", "-e"] };
            args.splice(0..0, terminal.iter().map(|s| s.to_string()));
        }
        // A service of its own in systemd's eyes: ending the bridge would end its children.
        let managed = xdg("XDG_RUNTIME_DIR", "").join("systemd/private").exists() && on_path("systemd-run");
        if managed {
            let scope = ["systemd-run", "--user", "--scope", "--quiet", "--collect", "--slice=app.slice", "--"];
            args.splice(0..0, scope.iter().map(|s| s.to_string()));
        }
        let mut command = Command::new(&args[0]);
        command.args(&args[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        command.current_dir(if app.path.is_empty() { std::env::var("HOME").unwrap_or_else(|_| "/".into()) } else { app.path.clone() });
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command.spawn().with_context(|| format!("starting {id}"))?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}

/// `launchers=` of the first task manager in Plasma's applet settings.
fn pinned_launchers(config: &str) -> Option<String> {
    config.lines().find_map(|l| l.strip_prefix("launchers=")).map(String::from)
}

/// The default app of a MIME type (mimeapps.list).
fn default_app(mime: &str) -> Option<String> {
    let mut files = vec![xdg("XDG_CONFIG_HOME", ".config").join("kde-mimeapps.list"), xdg("XDG_CONFIG_HOME", ".config").join("mimeapps.list")];
    files.extend(["/etc/xdg/kde-mimeapps.list".into(), "/etc/xdg/mimeapps.list".into()]);
    files.extend(data_dirs().iter().flat_map(|d| ["kde-mimeapps.list", "mimeapps.list"].map(|f| d.join("applications").join(f))));
    files.iter().find_map(|f| default_in(&fs::read_to_string(f).ok()?, mime))
}

fn default_in(text: &str, mime: &str) -> Option<String> {
    let mut inside = false;
    text.lines().find_map(|l| {
        if l.starts_with('[') {
            inside = l.trim() == "[Default Applications]";
        }
        let (key, value) = l.split_once('=').filter(|_| inside)?;
        (key.trim() == mime).then(|| value.split(';').next().unwrap_or("").trim().to_string()).filter(|v| !v.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "[Desktop Entry]\nType=Application\nName=Files\nName[de]=Dateien\nIcon=folder\nExec=files --new \"a b\" %U\nStartupWMClass=Files\n[Desktop Action x]\nName=Other\nExec=other\n";

    #[test]
    fn reads_a_desktop_file() {
        let app = parse("files.desktop", FILE, &["de_AT".into(), "de".into()]).unwrap();
        assert_eq!((app.name.as_str(), app.icon.as_str(), app.wm_class.as_str()), ("Dateien", "folder", "Files"));
        assert_eq!(parse("files.desktop", FILE, &[]).unwrap().name, "Files");
        assert_eq!(arguments(&app), ["files", "--new", "a b"]);
        assert!(parse("x.desktop", "[Desktop Entry]\nType=Link\nExec=x\n", &[]).is_none());
    }

    #[test]
    fn exec_lines_keep_quotes_and_drop_field_codes() {
        let app = |exec: &str| App { exec: exec.into(), name: "N".into(), icon: "i".into(), ..App::default() };
        assert_eq!(arguments(&app(r#"env A=1 "/opt/My App/run" --x=%u %F"#)), ["env", "A=1", "/opt/My App/run", "--x="]);
        assert_eq!(arguments(&app(r#"sh -c "echo \"hi\" \$HOME" %i 100%%"#)), ["sh", "-c", "echo \"hi\" $HOME", "--icon", "i", "100%"]);
    }

    #[test]
    fn windows_find_their_app() {
        let mut apps = Apps::default();
        let app = parse("org.kde.Files.desktop", FILE, &[]).unwrap();
        apps.lower.insert("org.kde.files".into(), app.id.clone());
        apps.classes.insert("files".into(), app.id.clone());
        apps.by_id.insert(app.id.clone(), app);
        for (file, class) in [("org.kde.Files", ""), ("", "org.kde.files"), ("nothing", "Files")] {
            assert_eq!(apps.of_window(file, class, "").unwrap().id, "org.kde.Files.desktop", "{file} {class}");
        }
        assert!(apps.of_window("", "other", "").is_none());
    }

    #[test]
    fn reads_the_task_managers_launchers_and_default_apps() {
        let config = "[Containments][2][Applets][5][Configuration][General]\nlaunchers=applications:a.desktop,preferred://browser\n";
        assert_eq!(pinned_launchers(config).unwrap(), "applications:a.desktop,preferred://browser");
        let mime = "[Added Associations]\nx/y=no.desktop;\n[Default Applications]\nx/y=yes.desktop;b.desktop;\n";
        assert_eq!(default_in(mime, "x/y").unwrap(), "yes.desktop");
    }
}
