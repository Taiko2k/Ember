//! What the object menu does to files, each job on a thread of its own: open them, show them in
//! the file manager, rename one, or move them to the trash. The trash is the desktop's own (freedesktop.org
//! Trash specification, through GLib's `gio trash`); where there is none, nothing happens to the
//! file. Nothing here deletes or overwrites, and no names or paths are logged.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    /// With the default app.
    Open,
    /// In the file manager, selected.
    Show,
    Trash,
    Rename,
    NewFolder,
}

pub struct Done {
    pub object: u32,
    pub job: Job,
    /// These are in the trash now.
    pub trashed: Vec<PathBuf>,
    /// The old and the new path.
    pub renamed: Option<(PathBuf, PathBuf)>,
    /// What to tell the user, if it did not work.
    pub problem: Option<String>,
}

pub struct Actions {
    tx: mpsc::Sender<Done>,
    rx: mpsc::Receiver<Done>,
    /// Another place for the trash and its helpers' data, for the tests.
    data_home: Option<PathBuf>,
    #[cfg(test)]
    pub pages: std::cell::RefCell<Vec<String>>,
}

impl Actions {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx, data_home: None, #[cfg(test)] pages: Default::default() }
    }

    #[cfg(test)]
    pub fn with_data_home(dir: &Path) -> Self {
        Self { data_home: Some(dir.into()), ..Self::new() }
    }

    pub fn start(&self, object: u32, job: Job, files: Vec<PathBuf>) {
        let data_home = self.data_home.clone();
        self.run(object, job, move |done| match job {
            Job::Open => done.problem = open(&files).err(),
            Job::Show => done.problem = show(&files, "ShowItems").err(),
            Job::Trash => (done.trashed, done.problem) = trash(&files, data_home.as_deref()),
            Job::Rename | Job::NewFolder => {}
        });
    }

    /// A web page, in the default browser.
    pub fn page(&self, object: u32, url: String) {
        // Not on the desktop of whoever runs the tests.
        #[cfg(test)]
        self.pages.borrow_mut().push(url.clone());
        self.run(object, Job::Open, move |done| {
            if !cfg!(test) && !launched(gio("open").arg(url)) {
                done.problem = Some("The web page couldn't be opened".into());
            }
        });
    }

    /// `name` is one that [`super::name::check`] let through.
    pub fn rename(&self, object: u32, from: PathBuf, name: String) {
        self.run(object, Job::Rename, move |done| match rename(&from, &name) {
            Ok(to) => done.renamed = Some((from, to)),
            Err(e) => done.problem = Some(e.into()),
        });
    }

    /// The same for a name in this folder.
    pub fn new_folder(&self, object: u32, folder: PathBuf, name: String) {
        self.run(object, Job::NewFolder, move |done| done.problem = new_folder(&folder, &name).err().map(Into::into));
    }

    fn run(&self, object: u32, job: Job, work: impl FnOnce(&mut Done) + Send + 'static) {
        let tx = self.tx.clone();
        let nothing = move || Done { object, job, trashed: Vec::new(), renamed: None, problem: None };
        let work = move || {
            let mut done = nothing();
            work(&mut done);
            let _ = tx.send(done);
        };
        if std::thread::Builder::new().name("file-action".into()).spawn(work).is_err() {
            let _ = self.tx.send(Done { problem: Some("That didn't work".into()), ..nothing() });
        }
    }

    pub fn done(&self) -> impl Iterator<Item = Done> + '_ {
        self.rx.try_iter()
    }
}

/// `gio` with messages we can read.
fn gio(command: &str) -> Command {
    let mut c = Command::new("gio");
    c.arg(command).stdin(Stdio::null());
    c
}

fn exists(p: &Path) -> bool {
    // A link that leads nowhere is a file too.
    p.symlink_metadata().is_ok()
}

fn open(files: &[PathBuf]) -> Result<(), String> {
    if !files.iter().any(|f| exists(f)) {
        return Err("The file is no longer there".into());
    }
    let ok = launched(gio("open").args(files.iter().map(|f| halcyon_dnd::uri(f))));
    ok.then_some(()).ok_or_else(|| "No app opens this file".into())
}

fn launched(c: &mut Command) -> bool {
    // The app inherits these, and lives longer than Halcyon.
    c.stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// `org.freedesktop.FileManager1`, which GNOME's and KDE's file managers answer.
fn show(files: &[PathBuf], call: &str) -> Result<(), String> {
    if !files.iter().any(|f| exists(f)) {
        return Err("The file is no longer there".into());
    }
    let uris: Vec<String> = files.iter().map(|f| halcyon_dnd::uri(f)).collect();
    let asked = zbus::blocking::Connection::session().and_then(|bus| {
        bus.call_method(Some("org.freedesktop.FileManager1"), "/org/freedesktop/FileManager1", Some("org.freedesktop.FileManager1"), call, &(&uris[..], ""))
    });
    match asked {
        Ok(_) => Ok(()),
        Err(e) => {
            log::warn!("[files] no file manager answers: {}", if let zbus::Error::MethodError(name, ..) = &e { name.as_str() } else { "no session bus" });
            Err("No file manager answered".into())
        }
    }
}

/// Another name in the same folder, only if nothing has it: the kernel checks that and renames in
/// one step, so that no file can ever be replaced.
fn rename(from: &Path, name: &str) -> Result<PathBuf, &'static str> {
    let to = from.parent().ok_or("This can't be renamed")?.join(name);
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(|_| "This name isn't allowed");
    let (old, new) = (c(from)?, c(&to)?);
    // SAFETY: both are C strings that outlive the call.
    if unsafe { libc::renameat2(libc::AT_FDCWD, old.as_ptr(), libc::AT_FDCWD, new.as_ptr(), libc::RENAME_NOREPLACE) } == 0 {
        return Ok(to);
    }
    Err(match std::io::Error::last_os_error().raw_os_error() {
        Some(libc::EEXIST) => "This name is taken",
        Some(libc::ENOENT) => "The file is no longer there",
        Some(libc::ENAMETOOLONG) => "This name is too long",
        Some(libc::EACCES | libc::EPERM | libc::EROFS) => "You may not rename this",
        // Not every file system can do it in one step; and some refuse certain characters.
        Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP) => "This drive can't do that",
        _ => "That didn't work",
    })
}

/// Only if nothing has the name.
fn new_folder(folder: &Path, name: &str) -> Result<(), &'static str> {
    std::fs::create_dir(folder.join(name)).map_err(|e| match e.raw_os_error() {
        Some(libc::EEXIST) => "This name is taken",
        Some(libc::ENOENT | libc::ENOTDIR) => "This folder is no longer there",
        Some(libc::ENAMETOOLONG) => "This name is too long",
        Some(libc::EACCES | libc::EPERM | libc::EROFS) => "You may not make a folder here",
        Some(libc::ENOSPC | libc::EDQUOT) => "The drive is full",
        Some(libc::EINVAL) => "This drive doesn't take this name",
        _ => "That didn't work",
    })
}

/// Moves each file to the trash; those that made it, and what to say about the others.
fn trash(files: &[PathBuf], data_home: Option<&Path>) -> (Vec<PathBuf>, Option<String>) {
    let mut trashed = Vec::new();
    let mut problem = None;
    for f in files {
        if !exists(f) {
            problem = Some("The file is no longer there".into());
            continue;
        }
        let mut c = gio("trash");
        // Its messages are matched below.
        c.env("LC_ALL", "C").arg("--").arg(f);
        if let Some(d) = data_home {
            // GLib uses that one for files on the drive of the home folder.
            c.env("XDG_DATA_HOME", d).env("HOME", d);
        }
        let out = c.output();
        if out.as_ref().is_ok_and(|o| o.status.success()) && !exists(f) {
            trashed.push(f.clone());
        } else {
            problem = Some(why_not(out.ok()));
        }
    }
    if !trashed.is_empty() && problem.is_some() {
        problem = Some(format!("{} of {} files are not in the trash. They are untouched", files.len() - trashed.len(), files.len()));
    }
    (trashed, problem)
}

fn why_not(out: Option<Output>) -> String {
    let said = out.map(|o| String::from_utf8_lossy(&o.stderr).to_lowercase());
    match said.as_deref() {
        None => "The trash can't be reached. The file is untouched",
        Some(s) if s.contains("permission denied") || s.contains("read-only") => "You may not remove this file. It is untouched",
        Some(s) if s.contains("not supported") || s.contains("trash") && (s.contains("unable to find") || s.contains("system internal")) => "This drive has no trash. The file is untouched",
        Some(_) => "It can't go to the trash. The file is untouched",
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder for files and one for the trash, on the same drive.
    fn place(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("halcyon-{name}-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("data")).unwrap();
        (dir.clone(), dir.join("data"))
    }

    #[test]
    fn a_rename_never_replaces_a_file() {
        let (dir, _) = place("rename");
        for f in ["a", "b"] {
            std::fs::write(dir.join(f), f).unwrap();
        }
        std::fs::create_dir(dir.join("folder")).unwrap();
        assert_eq!(rename(&dir.join("a"), "b"), Err("This name is taken"));
        assert_eq!(rename(&dir.join("a"), "folder"), Err("This name is taken"));
        assert_eq!(rename(&dir.join("folder"), "data"), Err("This name is taken"), "an empty folder, too");
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
        assert_eq!((read("a"), read("b")), ("a".into(), "b".into()));
        assert_eq!(rename(&dir.join("a"), "c ü"), Ok(dir.join("c ü")));
        assert_eq!(read("c ü"), "a");
        assert_eq!(rename(&dir.join("folder"), "other"), Ok(dir.join("other")));
        assert_eq!(rename(&dir.join("a"), "d"), Err("The file is no longer there"));
        // Many at once for one name: one gets it, and no file is lost.
        for i in 0..16 {
            std::fs::write(dir.join(format!("r{i}")), i.to_string()).unwrap();
        }
        let won = std::thread::scope(|s| {
            let all: Vec<_> = (0..16).map(|i| s.spawn({ let dir = &dir; move || rename(&dir.join(format!("r{i}")), "same").is_ok() })).collect();
            all.into_iter().map(|t| t.join().unwrap()).filter(|w| *w).count()
        });
        assert_eq!(won, 1);
        assert_eq!((0..16).filter(|i| dir.join(format!("r{i}")).exists()).count(), 15);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_trash_keeps_the_file_and_what_cannot_go_there_stays() {
        let (dir, data) = place("trash");
        let (a, odd) = (dir.join("a.txt"), dir.join("-odd ü\nname.txt"));
        std::fs::write(&a, "kept").unwrap();
        std::fs::write(&odd, "").unwrap();
        let (gone, problem) = trash(&[a.clone(), odd.clone()], Some(&data));
        assert_eq!((gone, problem), (vec![a.clone(), odd], None));
        assert_eq!(std::fs::read_to_string(data.join("Trash/files/a.txt")).unwrap(), "kept", "it can be brought back");
        assert!(data.join("Trash/info/a.txt.trashinfo").exists());

        let (gone, problem) = trash(&[a], Some(&data));
        assert!(gone.is_empty() && problem.unwrap().contains("no longer there"));

        // A drive without a trash: shared memory is one.
        let other = PathBuf::from(format!("/dev/shm/halcyon-trash-test-{}", std::process::id()));
        if std::fs::write(&other, "x").is_ok() {
            let (gone, problem) = trash(std::slice::from_ref(&other), Some(&data));
            let left = std::fs::read_to_string(&other);
            let _ = std::fs::remove_file(&other);
            assert!(gone.is_empty() && problem.as_deref().is_some_and(|p| p.contains("no trash")), "{problem:?}");
            assert_eq!(left.unwrap(), "x");
        }

        // Of several, the rest stays.
        let b = dir.join("b.txt");
        std::fs::write(&b, "").unwrap();
        let (gone, problem) = trash(&[b.clone(), dir.join("missing")], Some(&data));
        assert_eq!(gone, [b]);
        assert!(problem.unwrap().starts_with("1 of 2 files"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
