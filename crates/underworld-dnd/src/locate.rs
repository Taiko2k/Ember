//! Which folder does a place in a window stand for? Nobody tells the source of a drag, so a new
//! empty folder is dropped there as a move, and then found again ([`Probe`]).
//!
//! 1. [`Probe::new`] makes the folder, with a hidden and unique name. [`Probe::path`] goes into a
//!    drag that offers nothing but [`Action::Move`](crate::Action::Move).
//! 2. [`Probe::ended`] when that drag is over; from then on the work is done by a thread.
//! 3. [`Probe::poll`], from a frame loop: the folder it landed in, or why there is none.
//!
//! On the disk it was made on, a handle that was opened before still knows its path. On another
//! one, a move is a copy and a delete, and the handle leads nowhere. Then the folder is looked for
//! by its name where a file manager can have put it: in the locations that it says its windows
//! show, in the folders inside them and above them, and in the places of its sidebar. It counts
//! only where it is really found, never by what is likely.
//!
//! The folder is removed as soon as it is found, or given up; dropping the [`Probe`] does so, too.
//! Whatever happens, only `rmdir` is used, which leaves everything alone that is not empty, on a
//! name that nothing else has. [`tidy`] does it at the next start for one that was left behind.

use std::collections::{HashMap, HashSet};
use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, Proxy, fdo::DBusProxy};
use zbus::zvariant::OwnedValue;

/// Of the folder that is dropped; 32 random hex digits follow.
const NAME: &str = ".underworld-target-";
/// Tells a copy of it on another disk, where extended attributes are kept.
const MARK: &str = "user.underworld.target";
/// An app has this long, as it may ask the user something first.
const PATIENCE: Duration = Duration::from_secs(20);
/// Looking on other disks: how long, and in how many folders inside of each location.
const SEARCH: Duration = Duration::from_secs(2);
const INSIDE: usize = 4096;
const EVERY: Duration = Duration::from_millis(15);
/// `poll` gives up by itself then, should the thread hang on a dead network drive.
const HANGS: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Nothing took the drop: no file manager, or a folder that can't be written to.
    NotTaken,
    /// It was taken, but nothing came of it.
    NoAnswer,
    /// It went to the trash.
    Trash,
    /// It was moved to somewhere that can't be told.
    NotFound,
}

pub type Answer = Result<PathBuf, Refused>;

pub struct Probe {
    /// Holds just the folder; what remains if that was moved away and never found.
    nest: PathBuf,
    path: PathBuf,
    handle: Option<File>,
    gone: Arc<AtomicBool>,
    answer: Option<Receiver<Answer>>,
    since: Option<Instant>,
}

impl Probe {
    /// `home`: a folder of our own on the disk that the user's files are on, such as
    /// `$XDG_CACHE_HOME/underworld/targets`. It is made if need be.
    pub fn new(home: &Path) -> io::Result<Self> {
        let mut random = [0u8; 16];
        File::open("/dev/urandom")?.read_exact(&mut random)?;
        let id: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let nest = home.join(format!("{}-{id}", std::process::id()));
        let path = nest.join(format!("{NAME}{id}"));
        // For the user alone.
        DirBuilder::new().recursive(true).mode(0o700).create(&path)?;
        mark(&path, id.as_bytes());
        let handle = OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open(&path)?;
        Ok(Self { nest, path, handle: Some(handle), gone: Arc::default(), answer: None, since: None })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The drag is over. `dropped`: an app took it.
    pub fn ended(&mut self, dropped: bool) {
        let Some(handle) = self.handle.take() else { return };
        let (tx, rx) = mpsc::channel();
        let hunt = Hunt { nest: self.nest.clone(), path: self.path.clone(), handle, gone: self.gone.clone() };
        (self.answer, self.since) = (Some(rx), Some(Instant::now()));
        let run = move || {
            let _ = tx.send(hunt.run(dropped, &places));
        };
        if let Err(e) = std::thread::Builder::new().name("drop-target".into()).spawn(run) {
            log::warn!("no thread to look for a drop target: {e}");
        }
    }

    /// The answer, once. Never waits.
    pub fn poll(&mut self) -> Option<Answer> {
        let got = match self.answer.as_ref()?.try_recv() {
            Ok(a) => a,
            Err(TryRecvError::Empty) if self.since.is_none_or(|t| t.elapsed() < HANGS) => return None,
            Err(TryRecvError::Empty) => Err(Refused::NoAnswer),
            Err(TryRecvError::Disconnected) => Err(Refused::NotFound),
        };
        self.answer = None;
        Some(got)
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        // A thread that is looking stops soon and cleans up by itself.
        self.gone.store(true, Ordering::Relaxed);
        if self.handle.take().is_some() {
            let _ = fs::remove_dir(&self.path);
            let _ = fs::remove_dir(&self.nest);
        }
    }
}

struct Hunt {
    nest: PathBuf,
    path: PathBuf,
    handle: File,
    gone: Arc<AtomicBool>,
}

enum Fate {
    Here,
    At(PathBuf),
    /// Deleted, which is also how a move to another disk ends.
    Deleted,
}

impl Hunt {
    fn look(&self) -> Fate {
        let Ok(it) = self.handle.metadata() else { return Fate::Deleted };
        let is_at = |p: &Path| p.symlink_metadata().is_ok_and(|m| same(&m, &it));
        if is_at(&self.path) {
            return Fate::Here;
        }
        // Checked, as the path of a deleted one has a note at its end.
        match fs::read_link(format!("/proc/self/fd/{}", self.handle.as_raw_fd())) {
            Ok(p) if is_at(&p) => Fate::At(p),
            _ => Fate::Deleted,
        }
    }

    fn run(self, dropped: bool, places: &dyn Fn() -> Places) -> Answer {
        let start = Instant::now();
        let mut fate = self.look();
        while dropped && matches!(fate, Fate::Here) && start.elapsed() < PATIENCE && !self.gone.load(Ordering::Relaxed) {
            std::thread::sleep(EVERY);
            fate = self.look();
        }
        let mut copied = false;
        if let Fate::Here = fate {
            // From now on nobody can move it any more. Unless that was just done.
            if fs::remove_dir(&self.path).is_err() {
                fate = self.look();
            } else {
                // An app may have copied it in spite of what was offered.
                copied = dropped;
            }
        }
        let found = match fate {
            Fate::At(p) => Some(p),
            Fate::Here if !copied => None,
            _ => self.search(places, if copied { Duration::ZERO } else { SEARCH }),
        };
        let answer = match &found {
            Some(p) => leave(p),
            None if !dropped => Err(Refused::NotTaken),
            None if copied => Err(Refused::NoAnswer),
            None => Err(Refused::NotFound),
        };
        // It stays as a note for `tidy` if the folder is still somewhere.
        if answer != Err(Refused::NotFound) {
            let _ = fs::remove_dir(&self.nest);
        }
        answer
    }

    fn search(&self, places: &dyn Fn() -> Places, time: Duration) -> Option<PathBuf> {
        let start = Instant::now();
        loop {
            if let Some(p) = find(self.path.file_name()?, &places()) {
                return Some(p);
            }
            // The copy is complete before the original is deleted, but a network drive may lag.
            if start.elapsed() >= time || self.gone.load(Ordering::Relaxed) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

fn same(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

/// Removes the found folder; the one it was in is the answer.
fn leave(found: &Path) -> Answer {
    let (Some(target), Some(name)) = (found.parent(), found.file_name()) else { return Err(Refused::NotFound) };
    if let Err(e) = fs::remove_dir(found) {
        // Such as somebody having put something in it.
        log::warn!("a drop target could not be cleaned up: {e}");
    }
    // The trash of any disk: a folder "files", and next to it "info" with a note on each file.
    let mut note = name.to_os_string();
    note.push(".trashinfo");
    let note = target.with_file_name("info").join(note);
    if target.file_name() == Some(OsStr::new("files")) && note.symlink_metadata().is_ok_and(|m| m.is_file()) {
        let _ = fs::remove_file(note);
        return Err(Refused::Trash);
    }
    Ok(target.into())
}

/// Where a file manager can have put something.
#[derive(Debug, Default)]
struct Places {
    /// What its windows show; a drop on an icon goes one deeper.
    shown: Vec<PathBuf>,
    /// The places in the sidebar.
    others: Vec<PathBuf>,
}

fn find(name: &OsStr, places: &Places) -> Option<PathBuf> {
    let ours = |dir: &Path| {
        let p = dir.join(name);
        is_ours(&p).then_some(p)
    };
    let mut seen = HashSet::new();
    let above = places.shown.iter().flat_map(|s| s.ancestors().skip(1)).map(Path::to_path_buf);
    let direct = places.shown.iter().cloned().chain(above).chain(places.others.iter().cloned());
    direct.filter(|d| seen.insert(d.clone())).find_map(|d| ours(&d)).or_else(|| {
        places.shown.iter().find_map(|s| {
            let inside = fs::read_dir(s).ok()?.flatten().take(INSIDE);
            // Links to folders, too: a drop on one goes to where it leads.
            inside.filter(|e| e.file_type().is_ok_and(|t| t.is_dir() || t.is_symlink())).find_map(|e| ours(&e.path()))
        })
    })
}

/// The name has 128 random bits, so nothing else is called that. Checked all the same: a folder of
/// this user, and with our mark if the disk keeps such.
fn is_ours(p: &Path) -> bool {
    let id = p.file_name().and_then(|n| n.as_bytes().strip_prefix(NAME.as_bytes()));
    let id = id.filter(|id| id.len() == 32 && id.iter().all(u8::is_ascii_hexdigit));
    // SAFETY: always succeeds.
    let me = unsafe { libc::getuid() };
    id.is_some_and(|id| p.symlink_metadata().is_ok_and(|m| m.is_dir() && m.uid() == me) && marked(p).is_none_or(|m| m == id))
}

fn c(p: &Path) -> Option<CString> {
    CString::new(p.as_os_str().as_bytes()).ok()
}

fn mark(p: &Path, id: &[u8]) {
    let (Some(p), Ok(name)) = (c(p), CString::new(MARK)) else { return };
    // SAFETY: valid strings, and a buffer with its length. Not every disk can do it.
    unsafe { libc::lsetxattr(p.as_ptr(), name.as_ptr(), id.as_ptr().cast(), id.len(), 0) };
}

fn marked(p: &Path) -> Option<Vec<u8>> {
    let (p, name) = (c(p)?, CString::new(MARK).ok()?);
    let mut buffer = vec![0u8; 64];
    // SAFETY: as above.
    let n = unsafe { libc::lgetxattr(p.as_ptr(), name.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len()) };
    buffer.truncate(usize::try_from(n).ok()?);
    Some(buffer)
}

fn places() -> Places {
    let shown = shown().unwrap_or_else(|e| {
        log::info!("the file manager doesn't say what it shows: {e}");
        Vec::new()
    });
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| Some(home.as_ref()?.join(".config")));
    let read = |name: &str| config.as_ref().and_then(|c| fs::read(c.join(name)).ok()).unwrap_or_default();
    let mut others: Vec<PathBuf> = home.iter().cloned().collect();
    others.extend(user_dirs(&String::from_utf8_lossy(&read("user-dirs.dirs")), home.as_deref()));
    // One a line: the address, and perhaps a name after a space.
    let bookmarks = read("gtk-3.0/bookmarks");
    others.extend(bookmarks.split(|b| *b == b'\n').flat_map(|l| crate::uris::parse(l.split(|b| *b == b' ').next().unwrap_or_default())));
    others.extend(mounts(&fs::read("/proc/self/mountinfo").unwrap_or_default()));
    Places { shown, others }
}

/// The locations of the file manager's windows (org.freedesktop.FileManager1, as GNOME Files has
/// it). One that doesn't run isn't started for this.
fn shown() -> zbus::Result<Vec<PathBuf>> {
    const NAME: &str = "org.freedesktop.FileManager1";
    let conn = Connection::session()?;
    if !DBusProxy::new(&conn)?.name_has_owner(NAME.try_into()?)? {
        return Ok(Vec::new());
    }
    let p = Proxy::new(&conn, NAME, "/org/freedesktop/FileManager1", "org.freedesktop.DBus.Properties")?;
    let get = |what: &str| p.call::<_, _, OwnedValue>("Get", &(NAME, what));
    let by_window = get("OpenWindowsWithLocations").and_then(|v| Ok(HashMap::<String, Vec<String>>::try_from(v)?.into_values().flatten().collect()));
    let all: Vec<String> = by_window.or_else(|_| get("OpenLocations").and_then(|v| Ok(Vec::<String>::try_from(v)?)))?;
    Ok(all.iter().flat_map(|u| crate::uris::parse(u.as_bytes())).collect())
}

/// `XDG_MUSIC_DIR="$HOME/Music"`
fn user_dirs(text: &str, home: Option<&Path>) -> Vec<PathBuf> {
    let one = |line: &str| {
        let (key, value) = line.trim().split_once('=')?;
        let value = key.starts_with("XDG_").then(|| value.trim_matches('"'))?;
        match value.strip_prefix("$HOME/") {
            Some(rest) => Some(home?.join(rest)),
            None => value.starts_with('/').then(|| value.into()),
        }
    };
    text.lines().filter_map(one).collect()
}

/// Where disks and network drives are mounted. What only the system uses is left out.
fn mounts(info: &[u8]) -> Vec<PathBuf> {
    let one = |line: &[u8]| {
        let mut words = line.split(|b| *b == b' ');
        let at = unescape(words.nth(4)?);
        let kind = words.skip_while(|w| *w != b"-").nth(1)?;
        const SYSTEM: [&[u8]; 20] = [
            b"proc", b"sysfs", b"devtmpfs", b"devpts", b"cgroup", b"cgroup2", b"pstore", b"bpf", b"tracefs", b"debugfs", b"securityfs", b"configfs", b"efivarfs",
            b"mqueue", b"hugetlbfs", b"autofs", b"binfmt_misc", b"fusectl", b"ramfs", b"nsfs",
        ];
        (!SYSTEM.contains(&kind)).then(|| PathBuf::from(OsString::from_vec(at)))
    };
    info.split(|b| *b == b'\n').filter_map(one).collect()
}

/// `\040` for a space, and so on.
fn unescape(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let octal = (s[i] == b'\\').then(|| s.get(i + 1..i + 4)).flatten().and_then(|d| u8::from_str_radix(std::str::from_utf8(d).ok()?, 8).ok());
        out.push(octal.unwrap_or(s[i]));
        i += if octal.is_some() { 4 } else { 1 };
    }
    out
}

/// Removes what an earlier run left in `home`, and looks once more for one that it lost in another
/// folder. Works on files and may take a while: not for a frame loop.
pub fn tidy(home: &Path) {
    let runs = |nest: &Path| {
        let pid = nest.file_name().and_then(OsStr::to_str).and_then(|n| n.split('-').next()?.parse::<u32>().ok());
        pid.is_none_or(|p| p == std::process::id() || Path::new(&format!("/proc/{p}")).exists())
    };
    let nests: Vec<PathBuf> = fs::read_dir(home).into_iter().flatten().flatten().map(|e| e.path()).filter(|n| !runs(n)).collect();
    tidy_with(&nests, &places);
}

fn tidy_with(nests: &[PathBuf], places: &dyn Fn() -> Places) {
    if nests.is_empty() {
        return;
    }
    let places = places();
    for nest in nests {
        let Some(id) = nest.file_name().and_then(OsStr::to_str).and_then(|n| n.split_once('-')).map(|n| n.1) else { continue };
        let name = OsString::from(format!("{NAME}{id}"));
        if fs::remove_dir(nest.join(&name)).is_ok() || find(&name, &places).is_some_and(|p| fs::remove_dir(p).is_ok()) {
            let _ = fs::remove_dir(nest);
        } else if nest.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|a| a > Duration::from_secs(30 * 86400))) {
            let _ = fs::remove_dir(nest); // Not worth looking for forever.
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("underworld-locate-test-{name}-{}", std::process::id()));
            fs::create_dir_all(d.join("home")).unwrap();
            Self(d)
        }

        fn sub(&self, name: &str) -> PathBuf {
            let d = self.0.join(name);
            fs::create_dir_all(&d).unwrap();
            d
        }

        fn probe(&self) -> Probe {
            Probe::new(&self.0.join("home")).unwrap()
        }

        fn left(&self) -> usize {
            fs::read_dir(self.0.join("home")).unwrap().count()
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn answer(p: &mut Probe) -> Answer {
        let start = Instant::now();
        loop {
            if let Some(a) = p.poll() {
                return a;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn hunt(p: &mut Probe) -> Hunt {
        Hunt { nest: p.nest.clone(), path: p.path.clone(), handle: p.handle.take().unwrap(), gone: p.gone.clone() }
    }

    fn into(p: &Probe, dir: &Path) -> PathBuf {
        dir.join(p.path().file_name().unwrap())
    }

    #[test]
    fn it_is_found_where_it_was_moved_and_removed_there() {
        let d = Dir::new("move");
        let to = d.sub("some folder");
        let mut p = d.probe();
        assert!(p.poll().is_none());
        p.ended(true);
        assert!(p.poll().is_none(), "the app takes its time");
        std::thread::sleep(Duration::from_millis(60));
        fs::rename(p.path(), into(&p, &to)).unwrap();
        assert_eq!(answer(&mut p), Ok(to.clone()));
        assert!(p.poll().is_none(), "told once");
        assert_eq!((fs::read_dir(&to).unwrap().count(), d.left()), (0, 0));
    }

    #[test]
    fn a_refused_or_cancelled_drop_leaves_nothing() {
        let d = Dir::new("refused");
        let mut p = d.probe();
        p.ended(false);
        assert_eq!(answer(&mut p), Err(Refused::NotTaken));
        assert_eq!(d.left(), 0);
        drop(d.probe());
        assert_eq!(d.left(), 0, "never dragged");
        let mut p = d.probe();
        p.ended(true);
        drop(p);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(d.left(), 0, "cancelled while waiting");
    }

    #[test]
    fn the_trash_is_no_target() {
        let d = Dir::new("trash");
        let (files, info) = (d.sub("Trash/files"), d.sub("Trash/info"));
        let mut p = d.probe();
        let note = info.join(format!("{}.trashinfo", p.path().file_name().unwrap().display()));
        fs::write(&note, "x").unwrap();
        fs::write(info.join("other.trashinfo"), "x").unwrap();
        fs::rename(p.path(), into(&p, &files)).unwrap();
        p.ended(true);
        assert_eq!(answer(&mut p), Err(Refused::Trash));
        assert_eq!((fs::read_dir(&files).unwrap().count(), fs::read_dir(&info).unwrap().count()), (0, 1), "only our note is gone");
        // An ordinary folder may have that name.
        let files = d.sub("mine/files");
        let mut p = d.probe();
        fs::rename(p.path(), into(&p, &files)).unwrap();
        p.ended(true);
        assert_eq!(answer(&mut p), Ok(files));
    }

    #[test]
    fn what_was_put_into_it_is_never_lost() {
        let d = Dir::new("full");
        let to = d.sub("to");
        let mut p = d.probe();
        let there = into(&p, &to);
        fs::rename(p.path(), &there).unwrap();
        fs::write(there.join("precious"), "x").unwrap();
        p.ended(true);
        assert_eq!(answer(&mut p), Ok(to));
        assert!(there.join("precious").exists());
    }

    /// As a move to another disk: copied, then deleted.
    #[test]
    fn a_copy_is_found_only_where_it_is() {
        let d = Dir::new("copy");
        let (shown, bookmark) = (d.sub("shown/deep"), d.sub("bookmark"));
        let sub = d.sub("shown/deep/sub");
        let list = || Places { shown: vec![shown.clone()], others: vec![bookmark.clone()] };
        for to in [&shown, &sub, &d.0.join("shown"), &bookmark] {
            let mut p = d.probe();
            let copy = into(&p, to);
            fs::create_dir(&copy).unwrap();
            fs::remove_dir(p.path()).unwrap();
            assert_eq!(hunt(&mut p).run(true, &list), Ok(to.clone()));
            assert!(!copy.exists() && d.left() == 0);
        }
        // In a place that nobody told of: not guessed, and noted for later.
        let far = d.sub("far");
        let mut p = d.probe();
        let copy = into(&p, &far);
        fs::create_dir(&copy).unwrap();
        fs::remove_dir(p.path()).unwrap();
        assert_eq!(hunt(&mut p).run(true, &list), Err(Refused::NotFound));
        assert!(copy.exists() && d.left() == 1);
        let nests = [p.nest.clone()];
        tidy_with(&nests, &list);
        assert!(copy.exists() && d.left() == 1);
        tidy_with(&nests, &|| Places { shown: vec![far.clone()], ..Places::default() });
        assert!(!copy.exists() && d.left() == 0);
    }

    #[test]
    fn only_our_own_folder_is_taken_for_it() {
        let d = Dir::new("ours");
        let p = d.probe();
        assert!(is_ours(p.path()));
        let id = "0123456789abcdef0123456789abcdef";
        let like = d.sub(&format!("{NAME}{id}"));
        assert!(is_ours(&like), "a disk without marks");
        mark(&like, b"another");
        if marked(&like).is_some() {
            assert!(!is_ours(&like));
        }
        let file = d.sub("x").join(format!("{NAME}{id}"));
        fs::write(&file, "x").unwrap();
        assert!(!is_ours(&file) && !is_ours(&d.sub(".underworld-target-1")) && !is_ours(&d.sub("Photos")));
    }

    #[test]
    fn what_an_earlier_run_left_is_removed() {
        let d = Dir::new("tidy");
        let home = d.0.join("home");
        let mut p = d.probe();
        let (nest, path) = (p.nest.clone(), p.path.clone());
        // No process has this number.
        let old = home.join(nest.file_name().unwrap().to_str().unwrap().replacen(&std::process::id().to_string(), "4194999", 1));
        p.handle = None;
        fs::rename(&nest, &old).unwrap();
        let running = d.probe();
        fs::create_dir_all(home.join("something else")).unwrap();
        tidy(&home);
        assert!(!old.exists() && !path.exists() && running.path().exists() && home.join("something else").exists());
    }

    #[test]
    fn the_places_of_the_sidebar_are_read() {
        let dirs = user_dirs("# c\nXDG_MUSIC_DIR=\"$HOME/My Music\"\nXDG_VIDEOS_DIR=\"/data/v\"\nXDG_X=\"bad\"\n", Some(Path::new("/h")));
        assert_eq!(dirs, ["/h/My Music", "/data/v"].map(PathBuf::from));
        let info = b"22 1 0:20 / /proc rw - proc proc rw\n30 1 8:1 / / rw shared:1 - ext4 /dev/a rw\n31 30 8:2 / /run/media/u/My\\040Disk rw,nosuid shared:2 master:1 - vfat /dev/b rw\n";
        assert_eq!(mounts(info), ["/", "/run/media/u/My Disk"].map(PathBuf::from));
    }
}
