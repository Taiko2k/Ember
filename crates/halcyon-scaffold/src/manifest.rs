//! Finding scaffolds and checking their `scaffold.toml`.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

/// The only protocol version there is so far.
pub(crate) const PROTOCOL: u32 = 1;
const MAX_MANIFEST: u64 = 256 * 1024;

/// A folder that holds scaffolds, each in a folder of its own.
#[derive(Clone, Debug)]
pub struct Root {
    pub path: PathBuf,
    /// Ships with Halcyon. List built-in roots first: an id that was already found is never replaced.
    pub builtin: bool,
}

/// One choice of a menu item's second panel, or of a gizmo's option.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Choice {
    pub id: String,
    pub label: String,
}

/// An item for the object menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    pub id: String,
    pub label: String,
    /// Absolute path of an SVG inside the scaffold's folder.
    pub icon: Option<PathBuf>,
    /// Kinds of file it applies to, such as `video`.
    pub kinds: Vec<String>,
    /// Extensions it applies to, lower case and without the dot.
    pub extensions: Vec<String>,
    /// Ask with [`crate::Runner::applies`] before showing it.
    pub ask: bool,
    /// Title of the second panel.
    pub title: Option<String>,
    /// The second panel; empty when choosing the item is enough.
    pub choices: Vec<Choice>,
    /// The second panel is a text box, and this is the label of its button. What it starts with comes with the
    /// answer to `ask`; what is entered is given to [`crate::Runner::menu`] as the choice.
    pub text: Option<String>,
}

impl MenuItem {
    /// Whether the item is for this file: its kind or its extension is one of those listed.
    pub fn matches(&self, kind: &str, file: &Path) -> bool {
        fits(&self.kinds, &self.extensions, kind, file)
    }
}

fn fits(kinds: &[String], extensions: &[String], kind: &str, file: &Path) -> bool {
    kinds.iter().any(|k| k == kind)
        || file
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| extensions.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// A thing for the gizmo drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gizmo {
    pub id: String,
    pub label: String,
    /// Absolute path of an SVG inside the scaffold's folder.
    pub icon: Option<PathBuf>,
    /// Can be spoken to while it is held.
    pub speak: bool,
    /// Has an output node.
    pub output: bool,
    /// Label of the action that starts it, if it has one.
    pub run: Option<String>,
    /// Its input nodes, from top to bottom.
    pub inputs: Vec<GizmoInput>,
    /// Items for its own menu, after Halcyon's.
    pub menu: Vec<GizmoMenuItem>,
    /// Typical uses in plain words, for an agent. It is advice: it allows nothing, and calls nothing.
    pub guide: Option<String>,
    /// One of Halcyon's 3D models that it looks like. Halcyon ignores one it doesn't have.
    pub body: Option<String>,
}

/// Longest guide, characters.
const MAX_GUIDE: usize = 2000;

/// An item for the menu of a gizmo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GizmoMenuItem {
    pub id: String,
    pub label: String,
    /// Absolute path of an SVG inside the scaffold's folder.
    pub icon: Option<PathBuf>,
}

/// What an input node takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputType {
    /// One of a list, which the scaffold sends as an option with the id of the input.
    Choice,
    /// Text that is typed or spoken.
    Text,
    /// Files only.
    File,
    /// A folder.
    Folder,
}

/// An input node of a gizmo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GizmoInput {
    pub id: String,
    pub label: String,
    pub takes: InputType,
    /// Kinds of file that may be connected, such as `image`.
    pub kinds: Vec<String>,
    /// Extensions that may be connected, lower case and without the dot.
    pub extensions: Vec<String>,
    /// What to say of it while nothing is in it.
    pub empty: Option<String>,
}

impl GizmoInput {
    /// Whether this file or folder (kind `folder`) may be connected. A file input that names no kinds or
    /// extensions takes any file.
    pub fn accepts(&self, kind: &str, file: &Path) -> bool {
        match self.takes {
            InputType::Folder => kind == "folder",
            InputType::File if !self.names_files() => kind != "folder",
            _ => fits(&self.kinds, &self.extensions, kind, file),
        }
    }

    pub(crate) fn names_files(&self) -> bool {
        !self.kinds.is_empty() || !self.extensions.is_empty()
    }
}

/// A scaffold whose `scaffold.toml` is in order.
#[derive(Clone, Debug)]
pub struct Scaffold {
    pub id: String,
    pub name: String,
    /// Its folder, with symlinks resolved.
    pub folder: PathBuf,
    pub builtin: bool,
    /// As decided by the caller; a disabled one is never run.
    pub enabled: bool,
    /// Program and arguments. The program is a name to look up in `PATH`, or an absolute path in the folder.
    pub run: Vec<String>,
    /// Programs that have to be installed.
    pub needs: Vec<String>,
    /// The ones that were not, when it was found. [`crate::Runner`] looks again before it starts one.
    pub missing: Vec<String>,
    /// Hosts it says it talks to; shown to the user, not enforced.
    pub network: Vec<String>,
    pub menu: Vec<MenuItem>,
    pub gizmos: Vec<Gizmo>,
}

/// Why a folder was not taken as a scaffold.
#[derive(Clone, Debug)]
pub struct Problem {
    pub folder: PathBuf,
    /// For the user to read.
    pub text: String,
}

/// What [`find`] found.
#[derive(Clone, Debug, Default)]
pub struct Found {
    pub scaffolds: Vec<Scaffold>,
    pub problems: Vec<Problem>,
}

/// Looks for scaffolds in `roots`, in that order; within a root they are sorted by id.
///
/// A root that doesn't exist is skipped, and so are files, folders without a `scaffold.toml` and hidden
/// folders. A scaffold with a mistake becomes a [`Problem`] and the others are still found. `enabled` decides
/// for each one (it is given with `enabled` set to `builtin`, the suggested answer). Reads files: call it at
/// startup or on a thread, not from a render loop.
pub fn find(roots: &[Root], enabled: impl Fn(&Scaffold) -> bool) -> Found {
    let mut found = Found::default();
    let mut ids = HashSet::new();
    for root in roots {
        let entries = match std::fs::read_dir(&root.path) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                found.problems.push(Problem { folder: root.path.clone(), text: format!("can't be read: {e}") });
                continue;
            }
        };
        let mut folders: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| !e.file_name().as_encoded_bytes().starts_with(b"."))
            .map(|e| e.path())
            .filter(|p| p.join("scaffold.toml").symlink_metadata().is_ok())
            .collect();
        folders.sort();
        for folder in folders {
            let result = load(&folder, root.builtin).and_then(|s| {
                if ids.contains(&s.id) { Err(format!("there already is a scaffold with the id \"{}\"", s.id)) } else { Ok(s) }
            });
            match result {
                Ok(mut scaffold) => {
                    ids.insert(scaffold.id.clone());
                    scaffold.enabled = enabled(&scaffold);
                    found.scaffolds.push(scaffold);
                }
                Err(text) => found.problems.push(Problem { folder, text }),
            }
        }
    }
    found
}

#[derive(Deserialize)]
struct RawScaffold {
    id: String,
    name: String,
    run: Vec<String>,
    #[serde(default)]
    needs: Vec<String>,
    #[serde(default)]
    network: Vec<String>,
    #[serde(default)]
    menu: Vec<RawMenu>,
    #[serde(default)]
    gizmo: Vec<RawGizmo>,
}

#[derive(Deserialize)]
struct RawMenu {
    id: String,
    label: String,
    icon: Option<String>,
    #[serde(default)]
    kinds: Vec<String>,
    #[serde(default)]
    extensions: Vec<String>,
    #[serde(default)]
    ask: bool,
    title: Option<String>,
    #[serde(default)]
    choices: Vec<Choice>,
    text: Option<String>,
}

#[derive(Deserialize)]
struct RawGizmo {
    id: String,
    label: String,
    icon: Option<String>,
    #[serde(default)]
    speak: bool,
    #[serde(default)]
    output: bool,
    run: Option<String>,
    #[serde(default)]
    input: Vec<RawInput>,
    #[serde(default)]
    menu: Vec<RawGizmoMenu>,
    guide: Option<String>,
    body: Option<String>,
}

#[derive(Deserialize)]
struct RawGizmoMenu {
    id: String,
    label: String,
    icon: Option<String>,
}

#[derive(Deserialize)]
struct RawInput {
    id: String,
    label: String,
    #[serde(rename = "type")]
    takes: InputType,
    #[serde(default)]
    kinds: Vec<String>,
    #[serde(default)]
    extensions: Vec<String>,
    empty: Option<String>,
}

/// The longest text of an empty input.
const MAX_EMPTY: usize = 130;

fn load(folder: &Path, builtin: bool) -> Result<Scaffold, String> {
    let folder_name = folder.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
    let folder = folder.canonicalize().map_err(|e| format!("the folder can't be read: {e}"))?;
    let file = inside(&folder, "scaffold.toml", "scaffold.toml")?;
    let size = file.metadata().map_err(|e| format!("scaffold.toml can't be read: {e}"))?.len();
    if size > MAX_MANIFEST {
        return Err("scaffold.toml is too large".into());
    }
    let text = std::fs::read_to_string(&file).map_err(|e| format!("scaffold.toml can't be read: {e}"))?;
    // The version comes first: a later one may have other fields.
    let table: toml::Table = text.parse().map_err(|e| format!("scaffold.toml: {e}"))?;
    match table.get("protocol").and_then(|p| p.as_integer()) {
        Some(p) if p == i64::from(PROTOCOL) => {}
        Some(p) => return Err(format!("it uses protocol {p}, but this Halcyon only knows {PROTOCOL}")),
        None => return Err(format!("scaffold.toml: `protocol = {PROTOCOL}` is missing")),
    }
    let raw: RawScaffold = toml::from_str(&text).map_err(|e| format!("scaffold.toml: {e}"))?;

    safe_name(&raw.id, "id")?;
    if raw.id != folder_name {
        return Err(format!("its id is \"{}\", but its folder is called \"{folder_name}\"; they have to be the same", raw.id));
    }
    label(&raw.name, "name")?;
    let mut run = raw.run;
    let program = run.first_mut().ok_or("`run` is empty")?;
    if program.is_empty() {
        return Err("`run` has no program".into());
    }
    if program.contains('/') {
        let path = inside(&folder, program, "the program in `run`")?;
        *program = path.to_str().ok_or("the path of the program in `run` is not valid UTF-8")?.to_owned();
    }
    if run.iter().any(|a| a.contains('\0')) {
        return Err("`run` contains a zero character".into());
    }
    for name in &raw.needs {
        if name.is_empty() || name.contains(['/', '\0']) {
            return Err(format!("`needs` lists programs by name only, not {name:?}"));
        }
    }

    let mut menu = Vec::new();
    unique(raw.menu.iter().map(|m| &m.id), "menu item")?;
    for m in raw.menu {
        let what = format!("menu item \"{}\"", m.id);
        label(&m.label, &format!("the label of {what}"))?;
        if let Some(title) = &m.title {
            label(title, &format!("the title of {what}"))?;
        }
        if m.kinds.is_empty() && m.extensions.is_empty() {
            return Err(format!("{what} needs `kinds` or `extensions`"));
        }
        let extensions = file_types(&m.kinds, &m.extensions, &what)?;
        unique(m.choices.iter().map(|c| &c.id), &format!("choice of {what}"))?;
        for c in &m.choices {
            label(&c.label, &format!("the label of choice \"{}\"", c.id))?;
        }
        if let Some(text) = &m.text {
            label(text, &format!("the `text` label of {what}"))?;
            if !m.choices.is_empty() {
                return Err(format!("{what} can't have both `text` and `choices`"));
            }
        }
        menu.push(MenuItem {
            icon: icon(&folder, m.icon.as_deref(), &what)?,
            id: m.id,
            label: m.label,
            kinds: m.kinds,
            extensions,
            ask: m.ask,
            title: m.title,
            choices: m.choices,
            text: m.text,
        });
    }

    let mut gizmos = Vec::new();
    unique(raw.gizmo.iter().map(|g| &g.id), "gizmo")?;
    for g in raw.gizmo {
        let what = format!("gizmo \"{}\"", g.id);
        label(&g.label, &format!("the label of {what}"))?;
        if let Some(run) = &g.run {
            label(run, &format!("the `run` label of {what}"))?;
        }
        if g.guide.as_ref().is_some_and(|t| t.trim().is_empty() || t.chars().count() > MAX_GUIDE || t.chars().any(|c| c.is_control() && c != '\n')) {
            return Err(format!("the `guide` of {what} has to be a text of at most {MAX_GUIDE} characters"));
        }
        if let Some(body) = &g.body {
            safe_name(body, &format!("the body of {what}"))?;
        }
        unique(g.input.iter().map(|i| &i.id), &format!("input of {what}"))?;
        let mut inputs = Vec::new();
        for i in g.input {
            let input = format!("input \"{}\" of {what}", i.id);
            label(&i.label, &format!("the label of {input}"))?;
            if i.takes == InputType::Folder && !(i.kinds.is_empty() && i.extensions.is_empty()) {
                return Err(format!("{input} takes a folder, so it can't have `kinds` or `extensions`"));
            }
            if let Some(empty) = &i.empty
                && (empty.trim().is_empty() || empty.chars().count() > MAX_EMPTY || empty.chars().any(char::is_control))
            {
                return Err(format!("`empty` of {input} has to be one line of up to {MAX_EMPTY} characters"));
            }
            inputs.push(GizmoInput {
                empty: i.empty,
                extensions: file_types(&i.kinds, &i.extensions, &input)?,
                id: i.id,
                label: i.label,
                takes: i.takes,
                kinds: i.kinds,
            });
        }
        unique(g.menu.iter().map(|m| &m.id), &format!("menu item of {what}"))?;
        let mut items = Vec::new();
        for m in g.menu {
            let item = format!("menu item \"{}\" of {what}", m.id);
            label(&m.label, &format!("the label of {item}"))?;
            items.push(GizmoMenuItem { icon: icon(&folder, m.icon.as_deref(), &item)?, id: m.id, label: m.label });
        }
        gizmos.push(Gizmo {
            icon: icon(&folder, g.icon.as_deref(), &what)?,
            id: g.id,
            label: g.label,
            speak: g.speak,
            output: g.output,
            run: g.run,
            inputs,
            menu: items,
            guide: g.guide.map(|t| t.trim().to_owned()),
            body: g.body,
        });
    }

    Ok(Scaffold {
        missing: missing(&run, &raw.needs),
        id: raw.id,
        name: raw.name,
        folder,
        builtin,
        enabled: builtin,
        run,
        needs: raw.needs,
        network: raw.network,
        menu,
        gizmos,
    })
}

/// Ids end up in file names, so only a small set of characters is allowed.
fn safe_name(id: &str, what: &str) -> Result<(), String> {
    let ok = (1..=64).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && id.as_bytes()[0].is_ascii_alphanumeric();
    if ok {
        Ok(())
    } else {
        Err(format!("{what}: {id:?} is not allowed; use a-z, 0-9, - and _, starting with a letter or digit, at most 64"))
    }
}

fn label(text: &str, what: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        Err(format!("{what} is empty"))
    } else if text.chars().count() > 80 {
        Err(format!("{what} is longer than 80 characters"))
    } else if text.chars().any(char::is_control) {
        Err(format!("{what} contains control characters"))
    } else {
        Ok(())
    }
}

/// Checks kinds and extensions, and returns the extensions in lower case and without a dot.
fn file_types(kinds: &[String], extensions: &[String], what: &str) -> Result<Vec<String>, String> {
    for kind in kinds {
        safe_name(kind, &format!("a kind of {what}"))?;
    }
    let extensions: Vec<_> = extensions.iter().map(|e| e.trim_start_matches('.').to_ascii_lowercase()).collect();
    if extensions.iter().any(|e| e.is_empty() || e.contains(['/', '.'])) {
        return Err(format!("{what} has an extension that isn't one"));
    }
    Ok(extensions)
}

fn unique<'a>(ids: impl Iterator<Item = &'a String>, what: &str) -> Result<(), String> {
    let mut seen = HashSet::new();
    for id in ids {
        safe_name(id, &format!("the id of a {what}"))?;
        if !seen.insert(id) {
            return Err(format!("there are two of {what} \"{id}\""));
        }
    }
    Ok(())
}

fn icon(folder: &Path, icon: Option<&str>, what: &str) -> Result<Option<PathBuf>, String> {
    let Some(icon) = icon else { return Ok(None) };
    if !icon.to_ascii_lowercase().ends_with(".svg") {
        return Err(format!("the icon of {what} is not an SVG"));
    }
    inside(folder, icon, &format!("the icon of {what}")).map(Some)
}

/// Resolves a path from a manifest: an existing file that is in `folder`, also after following symlinks.
fn inside(folder: &Path, path: &str, what: &str) -> Result<PathBuf, String> {
    let relative = Path::new(path);
    if !relative.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
        return Err(format!("{what} has to be in the scaffold's folder, but is {path:?}"));
    }
    let full = folder.join(relative).canonicalize().map_err(|e| format!("{what} ({path:?}) can't be read: {e}"))?;
    if !full.starts_with(folder) {
        return Err(format!("{what} ({path:?}) leads out of the scaffold's folder"));
    }
    if !full.is_file() {
        return Err(format!("{what} ({path:?}) is not a file"));
    }
    Ok(full)
}

/// Which of the needed programs, and the one it is run with, are not in `PATH`.
pub(crate) fn missing(run: &[String], needs: &[String]) -> Vec<String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut missing: Vec<String> = Vec::new();
    for name in run.iter().take(1).chain(needs) {
        let there = if name.contains('/') {
            executable(Path::new(name))
        } else {
            std::env::split_paths(&path).any(|dir| executable(&dir.join(name)))
        };
        if !there && !missing.contains(name) {
            missing.push(name.clone());
        }
    }
    missing
}

fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}
