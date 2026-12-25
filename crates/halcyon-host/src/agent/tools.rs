//! What the local agent can do besides answering (CONCEPT/LOCAL-AGENT.md): a few general tools for
//! all objects, and for finding, reading and showing files. Those about objects are carried out by
//! the frame loop (`files/hands.rs`), the others here, on the agent's own thread. What it makes is
//! temporary. A file of the user's is only written after they have allowed just that in a bubble:
//! this is seen to here, whatever the model says.

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

/// Asked of the frame loop.
pub struct Call {
    pub name: String,
    pub args: Value,
    pub reply: Sender<Result<String, String>>,
}

pub type Calls = Sender<Call>;

const LONGEST_SEARCH: Duration = Duration::from_secs(3);
const MOST_FOUND: usize = 15;
/// Of those that have only some of the words.
const MOST_NEAR: usize = 8;
const LARGEST_TEXT: u64 = 1 << 20;

pub fn list() -> Value {
    let tool = |name: &str, what: &str, args: Value, needs: &[&str]| json!({ "type": "function", "function": { "name": name, "description": what, "parameters": { "type": "object", "properties": args, "required": needs } } });
    let s = |what: &str| json!({ "type": "string", "description": what });
    let id = |what: &str| json!({ "type": "integer", "description": what });
    let files = json!({ "type": "array", "items": { "type": "string" }, "description": "Paths of files. For many files of one folder give patterns, not each name: [\"~/Videos/*.mp4\", \"~/Videos/*.mkv\"]" });
    json!([
        tool("find", "Searches for files and folders by words in their path, also hidden ones, the nearest first.", json!({ "words": s("Such as: ollama models"), "in": s("Only in this folder, such as ~/Documents. Without it: in the home folder, then in the system") }), &["words"]),
        tool("read", "Reads a text file, or the names in a folder.", json!({ "path": s("The path") }), &["path"]),
        tool("show", "Opens a folder in the user's file manager, or the folder that a file is in.", json!({ "path": s("The path") }), &["path"]),
        tool("look", "Lists the objects that float around the user, and the gizmos that can be made.", json!({}), &[]),
        tool("describe", "One object in full: its text, files, inputs, settings and action.", json!({ "id": id("The object") }), &["id"]),
        tool("make", "Makes a temporary object beside the user: a text, a folder of files that stay where they are, or a gizmo.", json!({ "kind": s("text, folder, or a gizmo's id from look"), "name": s("Its name, for a text or folder"), "text": s("What a text says"), "files": files }), &["kind"]),
        tool("set", "Sets an input or a setting of a gizmo, or 'text', 'name' or 'files' of a temporary object.", json!({ "id": id("The object"), "what": s("Which one, by its id"), "value": s("The text or choice"), "files": files }), &["id", "what"]),
        tool("add", "Puts files into a temporary folder that is already there. What it holds stays in it.", json!({ "id": id("The folder"), "files": files }), &["id", "files"]),
        tool("connect", "Connects an object to an input of a gizmo, or puts its files into a temporary folder.", json!({ "from": id("The object"), "to": id("The gizmo or folder"), "input": s("The input's id, if there are several") }), &["from", "to"]),
        tool("run", "Starts the action of a gizmo. Its results come as new objects.", json!({ "id": id("The gizmo") }), &["id"]),
        tool("move", "Moves an object.", json!({ "id": id("The object"), "to": { "type": "string", "enum": ["here", "left", "right", "up", "down", "closer", "away"], "description": "here: before the user" } }), &["id", "to"]),
        tool("put_away", "Puts an object away. Files stay on the disk.", json!({ "id": id("The object") }), &["id"]),
        tool("write_file", "Writes a real text file on the disk, new or in place of what it says now. Only when the user has said that they want that; otherwise make a temporary text. The user is asked to allow it.", json!({ "path": s("The path"), "text": s("All of the new text") }), &["path", "text"]),
    ])
}

/// A line for the bubble.
pub fn summary(name: &str, a: &Value) -> String {
    let s = |k: &str| super::event::clip(a[k].as_str().unwrap_or_default(), 60);
    match name {
        "find" => format!("looking for {}", s("words")),
        "read" => format!("reading {}", s("path")),
        "show" => format!("showing {}", s("path")),
        "look" | "describe" => "looking at the objects".into(),
        "make" if a["name"].is_string() => format!("making {}", s("name")),
        "make" => format!("making a {}", s("kind")),
        "set" => format!("setting {}", s("what")),
        "add" => "putting files into a folder".into(),
        "connect" => "connecting objects".into(),
        "run" => "starting a gizmo".into(),
        "move" => "moving an object".into(),
        "put_away" => "putting an object away".into(),
        "write_file" => format!("writing {}", s("path")),
        _ => super::event::clip(name, 40),
    }
}

/// The files and folders that a call is about, for the agent's laser.
pub fn files(a: &Value) -> Vec<PathBuf> {
    let Ok(home) = home() else { return Vec::new() };
    let named = [&a["path"], &a["in"]].into_iter().chain(a["files"].as_array().into_iter().flatten());
    let mut all: Vec<PathBuf> = named.filter_map(Value::as_str).filter_map(|t| path(t, &home).ok()).map(|p| pattern(&p).map(|f| f.0.to_path_buf()).unwrap_or(p)).collect();
    all.dedup();
    all
}

/// And the objects.
pub fn objects(a: &Value) -> Vec<u64> {
    ["id", "from", "to"].iter().filter_map(|k| a[k].as_u64().or_else(|| a[k].as_str()?.trim().parse().ok())).collect()
}

fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute()).ok_or("there is no home folder".into())
}

/// `~` is the user's home, and so is what a relative path begins in.
pub fn path(text: &str, home: &Path) -> Result<PathBuf, String> {
    let t = text.trim();
    let p = match t.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => home.join(t),
    };
    if t.is_empty() || p.components().any(|c| c == Component::ParentDir) {
        return Err("give a whole path, without ..".into());
    }
    // Keys and passwords are nobody's business.
    if [".ssh", ".gnupg", "keyrings", ".password-store"].iter().any(|n| p.components().any(|c| c.as_os_str() == *n)) {
        return Err("that holds keys or passwords: it is not for you".into());
    }
    Ok(p)
}

/// Those done on this thread. None: it is one for the frame loop.
pub fn here(name: &str, a: &Value) -> Option<Result<String, String>> {
    let at = || home().and_then(|h| path(a["path"].as_str().ok_or("path is missing")?, &h));
    match name {
        "find" => Some(home().and_then(|h| {
            let roots = match a["in"].as_str().filter(|f| !f.trim().is_empty()) {
                Some(f) => vec![path(f, &h).and_then(|p| if p.is_dir() { Ok(p) } else { Err(format!("{} is no folder", p.display())) })?],
                None => vec![h, "/usr/share".into(), "/var/lib".into()],
            };
            find(a["words"].as_str().unwrap_or_default(), &roots)
        })),
        "read" => Some(at().and_then(|p| {
            if !p.exists() {
                return Err(format!("{} does not exist", p.display()));
            }
            Ok(super::sight::text_of(&p))
        })),
        _ => None,
    }
}

/// A folder, and a pattern for the names in it.
fn pattern(p: &Path) -> Option<(&Path, &str)> {
    let names = p.file_name()?.to_str().filter(|n| n.contains('*'))?;
    Some((p.parent()?, names))
}

/// The files in a folder with such names, hidden ones only if it asks for them.
fn matching(folder: &Path, names: &str) -> Result<Vec<PathBuf>, String> {
    let wanted: Vec<String> = match names.split_once('{').and_then(|(a, rest)| Some((a, rest.split_once('}')?))) {
        Some((a, (any, b))) => any.split(',').map(|x| format!("{a}{}{b}", x.trim())).collect(),
        None => vec![names.into()],
    };
    let wanted: Vec<String> = wanted.iter().map(|w| w.to_lowercase()).collect();
    let dir = fs::read_dir(folder).map_err(|_| format!("{} can't be read. Use find", folder.display()))?;
    let mut found: Vec<PathBuf> = dir.flatten().filter(|e| {
        let name = e.file_name().to_string_lossy().to_lowercase();
        name.starts_with('.') == names.starts_with('.') && wanted.iter().any(|w| fits(w, &name))
    }).map(|e| e.path()).collect();
    found.sort();
    if found.is_empty() { Err(format!("nothing in {} is called {names}", folder.display())) } else { Ok(found) }
}

/// `*` stands for any part of a name.
fn fits(pattern: &str, name: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else { return pattern == name };
    let Some(mut name) = name.strip_prefix(start) else { return false };
    let mut parts: Vec<&str> = rest.split('*').collect();
    let end = parts.pop().unwrap_or_default();
    for p in parts {
        let Some(at) = name.find(p) else { return false };
        name = &name[at + p.len()..];
    }
    name.ends_with(end)
}

/// Paths are made whole, and have to exist, before the frame loop gets them: it can't look at the
/// disk.
pub fn check(name: &str, a: &mut Value) -> Result<(), String> {
    let home = home()?;
    let real = |t: &str| {
        let p = path(t, &home)?;
        if p.exists() { Ok(p) } else { Err(format!("{} does not exist. Use find", p.display())) }
    };
    if name == "show" {
        let p = real(a["path"].as_str().ok_or("path is missing")?)?;
        let folder = if p.is_dir() { p.as_path() } else { p.parent().ok_or("it is in no folder")? };
        a["path"] = json!(folder);
    }
    if let Some(files) = a["files"].as_array() {
        let mut all: Vec<PathBuf> = Vec::new();
        // Of several patterns one may match nothing.
        let mut none = None;
        for t in files.iter().filter_map(Value::as_str) {
            let p = path(t, &home)?;
            match pattern(&p).filter(|_| !p.exists()) {
                Some((folder, names)) => match matching(folder, names) {
                    Ok(found) => all.extend(found),
                    Err(e) => none = Some(e),
                },
                None => all.push(real(t)?),
            }
        }
        if let Some(e) = none.filter(|_| all.is_empty()) {
            return Err(e);
        }
        let mut seen = std::collections::HashSet::new();
        all.retain(|p| seen.insert(p.clone()));
        a["files"] = json!(all);
    }
    Ok(())
}

/// With the names of a few things that are in it, if it is a folder: they tell what it is for.
fn line(p: &str) -> String {
    if !p.ends_with('/') {
        return p.into();
    }
    let Ok(dir) = fs::read_dir(p) else { return format!("{p} (can't be read)") };
    let mut names: Vec<String> = dir.flatten().take(500).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort_by_key(|n| (n.starts_with('.'), n.clone()));
    let more = if names.len() > 6 { ", ..." } else { "" };
    names.truncate(6);
    if names.is_empty() { format!("{p} (empty)") } else { format!("{p} (holds {}{more})", super::event::clip(&names.join(", "), 120)) }
}

/// The nearest ones first: folder by folder, down from each root.
fn find(words: &str, roots: &[PathBuf]) -> Result<String, String> {
    let words: Vec<String> = words.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(Into::into).collect();
    if words.is_empty() {
        return Err("words is missing".into());
    }
    let (end, mut late) = (Instant::now() + LONGEST_SEARCH, false);
    let (mut found, mut near) = (Vec::new(), Vec::new());
    let mut next: VecDeque<(PathBuf, usize)> = roots.iter().map(|r| (r.clone(), r.as_os_str().len())).collect();
    while let Some((folder, root)) = next.pop_front() {
        if Instant::now() > end || found.len() >= MOST_FOUND {
            late = Instant::now() > end;
            break;
        }
        for e in fs::read_dir(&folder).into_iter().flatten().flatten() {
            // Links are not followed.
            let (p, dir) = (e.path(), e.file_type().is_ok_and(|t| t.is_dir()));
            let name = e.file_name().to_string_lossy().to_lowercase();
            let below = p.to_string_lossy().get(root..).unwrap_or_default().to_lowercase();
            if words.iter().any(|w| name.contains(w.as_str())) {
                let line = format!("{}{}", p.display(), if dir { "/" } else { "" });
                if words.iter().all(|w| below.contains(w.as_str())) {
                    found.push(line);
                } else if near.len() < MOST_NEAR * 8 {
                    // The program's own folder may not say what is in it.
                    near.push((words.iter().position(|w| name.contains(w.as_str())), !dir, line));
                }
            }
            if dir && !matches!(name.as_str(), "node_modules" | ".git" | "target" | ".ssh" | ".gnupg" | "keyrings") {
                next.push_back((p, root));
            }
        }
    }
    found.truncate(MOST_FOUND);
    // The first word counts most, and folders before files; otherwise the nearest stay first.
    near.sort_by_key(|n| (n.0, n.1));
    let mut near: Vec<String> = near.into_iter().map(|n| n.2).collect();
    near.truncate(MOST_NEAR);
    let mut all = match found.is_empty() {
        true => format!("Nothing has all of the words{}.", if late { " that could be found in the time there was" } else { "" }),
        false => format!("With all of the words, the nearest first; folders end in /:\n{}", found.iter().map(|p| line(p)).collect::<Vec<_>>().join("\n")),
    };
    if !near.is_empty() {
        all.push_str(&format!("\nWith only some of the words:\n{}", near.iter().map(|p| line(p)).collect::<Vec<_>>().join("\n")));
    }
    Ok(all)
}

/// A real file that is to be written, as it was when the user was asked.
#[derive(Debug)]
pub struct Change {
    pub path: PathBuf,
    text: String,
    was: Option<(u64, Option<SystemTime>)>,
}

impl Change {
    pub fn new(a: &Value) -> Result<Self, String> {
        Self::at(path(a["path"].as_str().ok_or("path is missing")?, &home()?)?, a["text"].as_str().ok_or("text is missing")?)
    }

    fn at(path: PathBuf, text: &str) -> Result<Self, String> {
        // What a link leads to is what is shown and written.
        let path = if path.exists() { path.canonicalize().map_err(|e| e.to_string())? } else { path };
        let was = match fs::symlink_metadata(&path) {
            Ok(m) if !m.is_file() => return Err("that is not a file".into()),
            Ok(m) if m.len() > LARGEST_TEXT => return Err("that file is too large".into()),
            Ok(m) => {
                if fs::read_to_string(&path).is_err() {
                    return Err("that file is not a text, or can't be read".into());
                }
                Some((m.len(), m.modified().ok()))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !path.parent().is_some_and(Path::is_dir) {
                    return Err("the folder for it does not exist".into());
                }
                None
            }
            Err(e) => return Err(e.to_string()),
        };
        Ok(Self { path, text: text.into(), was })
    }

    /// What the user is asked.
    pub fn question(&self) -> String {
        let what = if self.was.is_some() { "replace all that is in the file" } else { "write a new file" };
        format!("{what} {} ({} lines): \"{}\"", self.path.display(), self.text.lines().count(), super::event::clip(&self.text, 160))
    }

    /// `kept`: gives a folder for the file as it was.
    pub fn write(&self, kept: impl FnOnce() -> Result<PathBuf, String>) -> Result<String, String> {
        let no = |e: io::Error| format!("it could not be written: {e}");
        let now = fs::symlink_metadata(&self.path).ok().map(|m| (m.len(), m.modified().ok()));
        if now != self.was {
            return Err("the file has changed since the user was asked; nothing was written".into());
        }
        if self.was.is_none() {
            let mut f = OpenOptions::new().write(true).create_new(true).open(&self.path).map_err(no)?;
            f.write_all(self.text.as_bytes()).map_err(|e| {
                let _ = fs::remove_file(&self.path);
                no(e)
            })?;
            return Ok(format!("{} is written.", self.path.display()));
        }
        let name = self.path.file_name().ok_or("it has no name")?;
        let copy = kept()?.join(name);
        fs::copy(&self.path, &copy).map_err(no)?;
        // Whole or not at all.
        let new = self.path.with_file_name(format!(".{}.halcyon-{}", name.to_string_lossy(), std::process::id()));
        let write = || {
            let mut f = OpenOptions::new().write(true).create_new(true).open(&new)?;
            f.set_permissions(fs::metadata(&self.path)?.permissions())?;
            f.write_all(self.text.as_bytes())?;
            f.sync_all()?;
            fs::rename(&new, &self.path)
        };
        write().map_err(|e| {
            let _ = fs::remove_file(&new);
            no(e)
        })?;
        Ok(format!("{} is written. As it was before, it is kept for a week at {}.", self.path.display(), copy.display()))
    }
}

/// For the frame loop: the calls that wait for it.
pub struct Desk {
    pub to: Calls,
    pub calls: Receiver<Call>,
}

impl Default for Desk {
    fn default() -> Self {
        let (to, calls) = channel();
        Self { to, calls }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("halcyon-tools-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
    }

    #[test]
    fn folders_are_found_also_hidden_ones_the_nearest_first() {
        let d = dir("find");
        for f in [".ollama/models/blobs", "deep/er/ollama/my models", "models", "deep/.ssh/ollama models"] {
            fs::create_dir_all(d.join(f)).unwrap();
        }
        let found = find("Ollama models", std::slice::from_ref(&d)).unwrap();
        let (all, some) = found.split_once("\nWith only").unwrap();
        let lines: Vec<_> = all.lines().skip(1).collect();
        assert_eq!(some.lines().nth(1), Some(format!("{}/.ollama/ (holds models)", d.display()).as_str()));
        assert_eq!(lines, [format!("{}/.ollama/models/ (holds blobs)", d.display()), format!("{}/deep/er/ollama/my models/ (empty)", d.display())]);
        let only = here("find", &json!({ "words": "models", "in": d.join("deep") })).unwrap().unwrap();
        assert!(only.contains("/deep/er/ollama/my models/") && !only.contains(".ollama/models"), "{only}");
        assert!(here("find", &json!({ "words": "models", "in": d.join("not there") })).unwrap().is_err());
        assert!(find("nowhere", &[d.clone()]).unwrap().starts_with("Nothing"));
        assert!(find(" ", &[d.clone()]).is_err());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_call_tells_which_files_and_objects_it_is_about() {
        let a = json!({ "path": "/srv/x", "files": ["/srv/a", "/srv/../b", 3], "from": 4, "to": "5", "id": "none" });
        assert_eq!(files(&a), [Path::new("/srv/x"), Path::new("/srv/a")]);
        assert_eq!(objects(&a), [4, 5]);
        assert!(objects(&json!({ "to": "left" })).is_empty());
        assert_eq!(files(&json!({ "path": "~/x" })), [home().unwrap().join("x")]);
    }

    #[test]
    fn a_pattern_stands_for_many_files() {
        let d = dir("pattern");
        for f in ["b.MP4", "a <|x|> \"1\".mp4", "c.mkv", "d.txt", ".e.mp4"] {
            fs::write(d.join(f), "").unwrap();
        }
        let get = |files: Value| {
            let mut a = json!({ "files": files });
            check("add", &mut a).map(|()| a["files"].as_array().unwrap().iter().map(|p| Path::new(p.as_str().unwrap()).file_name().unwrap().to_str().unwrap().to_string()).collect::<Vec<_>>())
        };
        let at = |n: &str| d.join(n).display().to_string();
        assert_eq!(get(json!([at("*.mp4"), at("*.avi"), at("b.MP4")])).unwrap(), ["a <|x|> \"1\".mp4", "b.MP4"]);
        assert_eq!(get(json!([at("*.{mkv, txt}")])).unwrap(), ["c.mkv", "d.txt"]);
        assert_eq!(get(json!([at("*")])).unwrap().len(), 4);
        assert!(get(json!([at("*.avi")])).unwrap_err().contains("nothing in"));
        assert!(get(json!([at("*.mp4"), at("gone.mp4")])).is_err(), "a name has to be right");
        assert_eq!(files(&json!({ "files": [at("*.mp4"), at("*.mkv")] })), std::slice::from_ref(&d), "the laser is on the folder");
        assert!(fits("a*b*c", "a-b-c") && !fits("a*b*c", "a-c") && !fits("ab*ba", "aba") && fits("*", ""));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn paths_begin_at_home_and_keys_stay_closed() {
        let h = Path::new("/h");
        assert_eq!(path("~/a b", h).unwrap(), Path::new("/h/a b"));
        assert_eq!(path("Notes", h).unwrap(), Path::new("/h/Notes"));
        assert_eq!(path("/srv/x", h).unwrap(), Path::new("/srv/x"));
        for no in ["", "~/a/../b", "~/.ssh/id", "/h/.gnupg"] {
            assert!(path(no, h).is_err(), "{no}");
        }
    }

    #[test]
    fn a_file_is_written_whole_and_what_was_there_is_kept() {
        let d = dir("write");
        let (kept, f) = (d.join("kept"), d.join("notes.txt"));
        fs::create_dir(&kept).unwrap();
        let keep = || Ok(kept.clone());
        let new = Change::at(f.clone(), "one").unwrap();
        assert!(new.question().starts_with("write a new file"));
        new.write(|| panic!("there is nothing to keep")).unwrap();
        let second = Change::at(f.clone(), "two").unwrap();
        assert!(second.question().starts_with("replace all") && second.question().contains(f.to_str().unwrap()));
        assert_eq!(fs::read_to_string(&f).unwrap(), "one", "asking writes nothing");
        second.write(keep).unwrap();
        assert_eq!((fs::read_to_string(&f).unwrap(), fs::read_to_string(kept.join("notes.txt")).unwrap()), ("two".into(), "one".into()));
        // Changed by somebody else while the user was asked.
        let third = Change::at(f.clone(), "three").unwrap();
        fs::write(&f, "theirs, longer").unwrap();
        assert!(third.write(keep).is_err());
        assert_eq!(fs::read_to_string(&f).unwrap(), "theirs, longer");
        assert!(Change::at(d.clone(), "x").is_err() && Change::at(d.join("no/where"), "x").is_err());
        fs::write(&f, [0xff, 0xfe, 0]).unwrap();
        assert!(Change::at(f, "x").is_err(), "not a text");
        fs::remove_dir_all(d).unwrap();
    }
}
