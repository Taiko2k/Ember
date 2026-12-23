//! Loading and saving the text of a file. For a thread: a disk can be slow. Contents, names and
//! paths are never logged.
//!
//! Saving never leaves half a file, and at every moment there is a complete text on disk, the old
//! one or the new one:
//! * As a rule the new text goes into a new file beside the old one, with its owner, permissions
//!   and extended attributes (access lists are among them), is flushed to the disk and then takes
//!   the old one's name. Links are followed first, so a link stays one.
//! * Where that would break something, the file is written in place: if it has several names (hard
//!   links; the others would keep the old text), if the folder doesn't permit new files, if the
//!   new file couldn't get the same owner or attributes, or if something is mounted on it. This
//!   passes through half a file, so before it a complete copy of the new text is flushed to the
//!   disk, beside the file or in Underworld's state folder. If writing fails, the old text is put back;
//!   if not even that is possible, the copy stays and [`NotSaved::Kept`] says where. Without a
//!   place for the copy, nothing is touched.
//!
//! A file changed by something else is found by its content: at most 2 MB have to be read, and
//! dates lie (two changes within one tick, restored dates, a `touch`). Between that look and the
//! last step, device, inode, size and times must stay the same.

use std::ffi::{CStr, CString};
use std::fmt;
use std::fs::{self, File, Metadata, OpenOptions};
use std::hash::{DefaultHasher, Hasher};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::{Editor, LIMIT, ViewOnly};

const BOM: &[u8] = b"\xef\xbb\xbf";
/// How much is shown of a file that isn't text.
const GLIMPSE: usize = 64 << 10;
/// What is written in place at once.
const CHUNK: usize = 256 << 10;

/// What an editor's text came from, to save it there again.
#[derive(Clone, Debug)]
pub struct Origin {
    /// As it was opened, perhaps through links.
    path: PathBuf,
    /// The file itself.
    target: PathBuf,
    /// Length and digest of what is on disk, as far as we know.
    content: (usize, u64),
    bom: bool,
    view_only: Option<ViewOnly>,
}

impl Origin {
    pub(in crate::files) fn rebase(&mut self, from: &Path, to: &Path) {
        for path in [&mut self.path, &mut self.target] {
            if let Some(rebased) = crate::files::follow::rebased(path, from, to) {
                *path = rebased;
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum NotSaved {
    /// Something else has changed the file since: ask, then perhaps save anyway.
    Changed,
    /// The file is gone: ask, then perhaps save anyway, which makes it anew.
    Gone,
    ViewOnly(ViewOnly),
    /// The file is as it was.
    Failed(String),
    /// The file may be damaged. The complete new text is in this file.
    Kept { why: String, copy: PathBuf },
}

impl fmt::Display for NotSaved {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            NotSaved::Changed => f.write_str("Something else has changed this file"),
            NotSaved::Gone => f.write_str("This file isn't there any more"),
            NotSaved::ViewOnly(v) => f.write_str(v.why()),
            NotSaved::Failed(why) => f.write_str(why),
            NotSaved::Kept { why, .. } => write!(f, "{why}. Your text is in a file of its own"),
        }
    }
}

fn failed(e: &io::Error) -> NotSaved {
    NotSaved::Failed(sentence(e))
}

fn sentence(e: &io::Error) -> String {
    match e.kind() {
        ErrorKind::NotFound => "This file or its folder isn't there",
        ErrorKind::PermissionDenied => "You aren't allowed to do this here",
        ErrorKind::ReadOnlyFilesystem => "This disk can only be read",
        ErrorKind::StorageFull => "The disk is full",
        ErrorKind::QuotaExceeded => "Your space on this disk is used up",
        ErrorKind::IsADirectory | ErrorKind::InvalidInput => "This isn't an ordinary file",
        ErrorKind::WouldBlock => "This file can't be read",
        ErrorKind::InvalidFilename => "This name isn't allowed here",
        _ => "The disk reports an error",
    }
    .into()
}

/// Reads a file, or says in a sentence why not.
pub fn load(path: &Path) -> Result<(Editor, Origin), String> {
    let target = fs::canonicalize(path).map_err(|e| sentence(&e))?;
    let (bytes, whole) = settled(&target).map_err(|e| sentence(&e))?;
    let bom = bytes.starts_with(BOM);
    let body = if bom { &bytes[BOM.len()..] } else { &bytes[..] };
    let (text, view_only) = match std::str::from_utf8(body) {
        _ if body.starts_with(b"\xff\xfe") || body.starts_with(b"\xfe\xff") => (glimpse(body), Some(ViewOnly::NotUtf8)),
        _ if body.contains(&0) => (glimpse(body), Some(ViewOnly::Binary)),
        Ok(t) if whole && t.len() <= LIMIT => (t.to_string(), (!writable(&target)).then_some(ViewOnly::ReadOnly)),
        Ok(t) => (beginning(t), Some(ViewOnly::TooLarge)),
        // It was only cut within a character.
        Err(e) if !whole && e.error_len().is_none() => (beginning(&String::from_utf8_lossy(&body[..e.valid_up_to()])), Some(ViewOnly::TooLarge)),
        Err(_) => (glimpse(body), Some(ViewOnly::NotUtf8)),
    };
    let origin = Origin { path: path.into(), target, content: digest(&bytes), bom, view_only };
    Ok((Editor::new(&text, view_only), origin))
}

/// Full lines, if there are any.
fn beginning(text: &str) -> String {
    let cut = &text[..text.floor_char_boundary(LIMIT)];
    cut.rfind('\n').map_or(cut, |end| &cut[..=end]).into()
}

fn glimpse(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(GLIMPSE)]);
    text.chars().map(|c| if c.is_control() && !matches!(c, '\n' | '\t') { '·' } else { c }).collect()
}

fn digest(bytes: &[u8]) -> (usize, u64) {
    let mut h = DefaultHasher::new();
    h.write(bytes);
    (bytes.len(), h.finish())
}

/// Opens an ordinary file, and never anything that blocks or acts when it is opened.
fn open(target: &Path) -> io::Result<File> {
    let ordinary = |m: Metadata| if m.is_file() { Ok(()) } else { Err(io::Error::from(ErrorKind::InvalidInput)) };
    ordinary(fs::metadata(target)?)?;
    // It may be another one by now.
    let f = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_NOFOLLOW).open(target)?;
    ordinary(f.metadata()?)?;
    Ok(f)
}

/// Up to a little more than the limit, and whether that is all.
fn read(f: &File) -> io::Result<(Vec<u8>, bool)> {
    let most = LIMIT + BOM.len();
    let mut bytes = Vec::new();
    f.take(most as u64 + 1).read_to_end(&mut bytes)?;
    let whole = bytes.len() <= most;
    bytes.truncate(most);
    Ok((bytes, whole))
}

/// Reads again if it was being written meanwhile.
fn settled(target: &Path) -> io::Result<(Vec<u8>, bool)> {
    let mut tries = 0;
    loop {
        let f = open(target)?;
        let before = f.metadata()?;
        let found = read(&f)?;
        tries += 1;
        if tries == 3 || same(&before, &f.metadata()?) {
            return Ok(found);
        }
    }
}

fn same(a: &Metadata, b: &Metadata) -> bool {
    let all = |m: &Metadata| (m.dev(), m.ino(), m.size(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec());
    all(a) == all(b)
}

fn c_path(p: &Path) -> io::Result<CString> {
    CString::new(p.as_os_str().as_bytes()).map_err(|_| ErrorKind::InvalidFilename.into())
}

/// A file that its owner has marked read-only stays as it is, although its folder would permit
/// putting another in its place.
fn writable(target: &Path) -> bool {
    c_path(target).is_ok_and(|p| unsafe { libc::faccessat(libc::AT_FDCWD, p.as_ptr(), libc::W_OK, libc::AT_EACCESS) } == 0)
}

/// What is about to happen; tests let it fail there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Create,
    Attributes,
    Write,
    Flush,
    Check,
    Rename,
    Overwrite,
    Shorten,
    FlushTarget,
    Restore,
}

type Watch<'a> = &'a mut dyn FnMut(Step) -> io::Result<()>;

/// Writes the text to the file it came from. `anyway`: also if the file has changed or is gone.
/// The answer is what to give the next time.
pub fn save(origin: &Origin, text: &str, anyway: bool) -> Result<Origin, NotSaved> {
    save_watched(origin, text, anyway, state_folder().as_deref(), &mut |_| Ok(()))
}

fn save_watched(origin: &Origin, text: &str, anyway: bool, spare: Option<&Path>, watch: Watch) -> Result<Origin, NotSaved> {
    if let Some(why) = origin.view_only {
        return Err(NotSaved::ViewOnly(why));
    }
    let bytes = [if origin.bom { BOM } else { b"" }, text.as_bytes()].concat();
    let mut now = Origin { content: digest(&bytes), ..origin.clone() };
    now.target = match fs::canonicalize(&origin.path) {
        Ok(t) if t == origin.target || anyway => t,
        Ok(_) => return Err(NotSaved::Changed),
        Err(e) if e.kind() == ErrorKind::NotFound && !anyway => return Err(NotSaved::Gone),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return match create(&origin.target, &bytes, watch) {
                Ok(()) => Ok(now),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(NotSaved::Changed),
                Err(e) => Err(failed(&e)),
            };
        }
        Err(e) => return Err(failed(&e)),
    };
    let file = open(&now.target).map_err(|e| failed(&e))?;
    let meta = file.metadata().map_err(|e| failed(&e))?;
    let (old, whole) = read(&file).map_err(|e| failed(&e))?;
    if !anyway && (!whole || digest(&old) != origin.content) {
        return Err(NotSaved::Changed);
    }
    if !writable(&now.target) {
        return Err(NotSaved::ViewOnly(ViewOnly::ReadOnly));
    }
    if whole && old == bytes {
        return Ok(now);
    }
    let job = Job { target: &now.target, file: &file, meta: &meta, bytes: &bytes, old: whole.then_some(&old[..]), anyway };
    if meta.nlink() > 1 || !job.replace(watch)? {
        job.overwrite(spare, watch)?;
    }
    Ok(now)
}

struct Job<'a> {
    target: &'a Path,
    /// Open for reading.
    file: &'a File,
    meta: &'a Metadata,
    bytes: &'a [u8],
    /// What is in the file, unless it is too much to keep.
    old: Option<&'a [u8]>,
    anyway: bool,
}

impl Job<'_> {
    /// False if it can't be done this way.
    fn replace(&self, watch: Watch) -> Result<bool, NotSaved> {
        let Some(folder) = self.target.parent() else { return Ok(false) };
        let mut new = match Temporary::new(folder, watch) {
            Ok(t) => t,
            Err(e) if refused(&e) => return Ok(false),
            Err(e) => return Err(failed(&e)),
        };
        if watch(Step::Attributes).and_then(|()| self.dress(&new.file)).is_err() {
            return Ok(false);
        }
        new.fill(self.bytes, watch).map_err(|e| failed(&e))?;
        // After the owner: changing that takes away the special bits.
        let mode = fs::Permissions::from_mode(self.meta.mode() & 0o7777);
        new.file.set_permissions(mode).and_then(|()| new.file.sync_all()).map_err(|e| failed(&e))?;
        self.check(watch)?;
        match watch(Step::Rename).and_then(|()| fs::rename(&new.path, self.target)) {
            Ok(()) => new.keep = true,
            Err(e) if refused(&e) => return Ok(false),
            Err(e) => return Err(failed(&e)),
        }
        flush_folder(folder);
        Ok(true)
    }

    /// Owner, group and extended attributes of the old file.
    fn dress(&self, new: &File) -> io::Result<()> {
        let is = new.metadata()?;
        if (is.uid(), is.gid()) != (self.meta.uid(), self.meta.gid()) {
            std::os::unix::fs::fchown(new, Some(self.meta.uid()), Some(self.meta.gid()))?;
        }
        // The system's own (security.*, trusted.*) are given by the system.
        let ours = |n: &CString| n.to_bytes().starts_with(b"user.") || n.to_bytes().starts_with(b"system.posix_acl_");
        let wanted: Vec<CString> = attributes(self.file)?.into_iter().filter(ours).collect();
        // An access list from the folder's defaults.
        for extra in attributes(new)?.iter().filter(|n| ours(n) && !wanted.contains(n)) {
            check(unsafe { libc::fremovexattr(new.as_raw_fd(), extra.as_ptr()) } as isize)?;
        }
        for name in &wanted {
            let value = attribute(self.file, name)?;
            check(unsafe { libc::fsetxattr(new.as_raw_fd(), name.as_ptr(), value.as_ptr().cast(), value.len(), 0) } as isize)?;
        }
        Ok(())
    }

    /// Nobody has written to it since we looked.
    fn check(&self, watch: Watch) -> Result<(), NotSaved> {
        watch(Step::Check).map_err(|e| failed(&e))?;
        match fs::symlink_metadata(self.target) {
            _ if self.anyway => Ok(()),
            Ok(m) if same(&m, self.meta) => Ok(()),
            Ok(_) => Err(NotSaved::Changed),
            Err(e) if e.kind() == ErrorKind::NotFound => Err(NotSaved::Gone),
            Err(e) => Err(failed(&e)),
        }
    }

    fn overwrite(&self, spare: Option<&Path>, watch: Watch) -> Result<(), NotSaved> {
        let mut copy = self.copy(spare, watch)?;
        let mut target =
            OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_NOFOLLOW).open(self.target).map_err(|e| failed(&e))?;
        let is = target.metadata().map_err(|e| failed(&e))?;
        if (is.dev(), is.ino()) != (self.meta.dev(), self.meta.ino()) {
            return Err(NotSaved::Changed);
        }
        self.check(watch)?;
        let Err(e) = put(&mut target, self.bytes, watch) else { return Ok(()) };
        let restored = self.old.is_some_and(|old| watch(Step::Restore).and_then(|()| put(&mut target, old, watch)).is_ok());
        if restored {
            return Err(failed(&e));
        }
        copy.keep = true;
        Err(NotSaved::Kept { why: sentence(&e), copy: copy.path.clone() })
    }

    /// The complete new text, safely on disk: beside the file, or else in the spare folder.
    fn copy(&self, spare: Option<&Path>, watch: Watch) -> Result<Temporary, NotSaved> {
        let mut why = None;
        for folder in self.target.parent().into_iter().chain(spare) {
            if Some(folder) == spare {
                let _ = fs::DirBuilder::new().recursive(true).mode(0o700).create(folder);
            }
            let copy = Temporary::new(folder, watch).and_then(|mut t| t.fill(self.bytes, watch).map(|()| t));
            match copy {
                Ok(t) => {
                    flush_folder(folder);
                    return Ok(t);
                }
                Err(e) => why = Some(failed(&e)),
            }
        }
        Err(why.unwrap_or_else(|| NotSaved::Failed("There is no place for a safety copy".into())))
    }
}

/// The new file isn't permitted here, but writing to the old one may be.
fn refused(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem | ErrorKind::ResourceBusy | ErrorKind::CrossesDevices)
}

/// Writes over what is there, and cuts it only when all is written.
fn put(f: &mut File, bytes: &[u8], watch: Watch) -> io::Result<()> {
    f.seek(SeekFrom::Start(0))?;
    for part in bytes.chunks(CHUNK) {
        watch(Step::Overwrite)?;
        f.write_all(part)?;
    }
    watch(Step::Shorten)?;
    f.set_len(bytes.len() as u64)?;
    watch(Step::FlushTarget)?;
    f.sync_all()
}

/// Goes away again unless it is kept.
struct Temporary {
    file: File,
    path: PathBuf,
    keep: bool,
}

impl Temporary {
    /// Only for the user's eyes until it gets the old one's permissions.
    fn new(folder: &Path, watch: Watch) -> io::Result<Self> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        watch(Step::Create)?;
        loop {
            let time = std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_nanos() as u64);
            let path = folder.join(format!(".underworld-{:x}-{:x}-{:x}.tmp", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed), time));
            match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
                Ok(file) => return Ok(Self { file, path, keep: false }),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
    }

    fn fill(&mut self, bytes: &[u8], watch: Watch) -> io::Result<()> {
        watch(Step::Write)?;
        self.file.write_all(bytes)?;
        watch(Step::Flush)?;
        self.file.sync_all()
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// So that a new name outlasts a power cut. Not every file system can; the file is written either way.
fn flush_folder(folder: &Path) {
    let _ = File::open(folder).and_then(|f| f.sync_all());
}

/// A new file, never over one that is there.
fn create(path: &Path, bytes: &[u8], watch: Watch) -> io::Result<()> {
    watch(Step::Create)?;
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let mut new = Temporary { file, path: path.into(), keep: false };
    new.fill(bytes, watch)?;
    new.keep = true;
    if let Some(folder) = path.parent() {
        flush_folder(folder);
    }
    Ok(())
}

/// A new file with this text and this name, or "Name (2).txt" and so on if that is taken.
/// [`load`] opens it from there.
pub fn write_new(folder: &Path, name: &str, text: &str) -> Result<PathBuf, NotSaved> {
    write_new_watched(folder, name, text, &mut |_| Ok(()))
}

fn write_new_watched(folder: &Path, name: &str, text: &str, watch: Watch) -> Result<PathBuf, NotSaved> {
    if matches!(name, "" | "." | "..") || name.contains('/') || name.chars().any(char::is_control) {
        return Err(NotSaved::Failed("This name isn't allowed".into()));
    }
    let (stem, extension) = name.rfind('.').filter(|d| *d > 0).map_or((name, ""), |d| name.split_at(d));
    for n in 1..10_000 {
        let path = folder.join(if n == 1 { name.to_string() } else { format!("{stem} ({n}){extension}") });
        match create(&path, text.as_bytes(), watch) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(failed(&e)),
        }
    }
    Err(NotSaved::Failed("There are too many files with this name".into()))
}

/// `$XDG_STATE_HOME/underworld/unsaved`
fn state_folder() -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    Some(set("XDG_STATE_HOME").or_else(|| Some(set("HOME")?.join(".local/state")))?.join("underworld/unsaved"))
}

fn check(result: isize) -> io::Result<usize> {
    usize::try_from(result).map_err(|_| io::Error::last_os_error())
}

/// The names of a file's extended attributes; none where the file system has none.
fn attributes(f: &File) -> io::Result<Vec<CString>> {
    let names = sized(|to, size| unsafe { libc::flistxattr(f.as_raw_fd(), to.cast(), size) });
    match names {
        Ok(n) => Ok(n.split_inclusive(|b| *b == 0).filter_map(|n| CStr::from_bytes_with_nul(n).ok().map(Into::into)).collect()),
        Err(e) if e.kind() == ErrorKind::Unsupported => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn attribute(f: &File, name: &CStr) -> io::Result<Vec<u8>> {
    sized(|to, size| unsafe { libc::fgetxattr(f.as_raw_fd(), name.as_ptr(), to.cast(), size) })
}

/// Asks for the size first, then for the content.
fn sized(get: impl Fn(*mut u8, usize) -> isize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; check(get(std::ptr::null_mut(), 0))?];
    if !bytes.is_empty() {
        let size = check(get(bytes.as_mut_ptr(), bytes.len()))?;
        bytes.truncate(size);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests;
