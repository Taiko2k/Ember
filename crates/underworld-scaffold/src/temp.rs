//! Where results are written: `<root>/<scaffold>/<entry>`, one entry per job.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

/// How long an entry is kept after it was last used.
pub const KEEP_UNUSED: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Marks a folder as one that [`TempStore`] may delete things in.
const MARKER: &str = ".underworld-temporary";

/// The temporary files of all scaffolds, in one folder.
#[derive(Clone, Debug)]
pub struct TempStore {
    root: PathBuf,
}

/// What [`TempStore::clean_up`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cleaned {
    pub deleted: usize,
    pub kept: usize,
    /// Old, but couldn't be deleted.
    pub failed: usize,
}

impl TempStore {
    /// Opens the store, making its folder if needed. Refuses a folder that has other things in it, because old
    /// entries in it are deleted later.
    pub fn new(root: &Path) -> io::Result<Self> {
        make_folder(root)?;
        let root = root.canonicalize()?;
        let marker = root.join(MARKER);
        if marker.symlink_metadata().is_err() {
            if fs::read_dir(&root)?.next().is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "the folder for temporary files already has other files in it",
                ));
            }
            File::create(marker)?;
        }
        Ok(Self { root })
    }

    /// The folder, with symlinks resolved.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The folder of one scaffold; made if needed.
    pub(crate) fn scaffold_folder(&self, scaffold: &str) -> io::Result<PathBuf> {
        let folder = self.root.join(scaffold);
        make_folder(&folder)?;
        if !folder.symlink_metadata()?.is_dir() {
            return Err(io::Error::new(io::ErrorKind::NotADirectory, "a scaffold's temporary folder is not a folder"));
        }
        Ok(folder)
    }

    /// Makes a new folder for one job.
    pub(crate) fn job_folder(&self, scaffold: &str, job: &str) -> io::Result<PathBuf> {
        let folder = self.scaffold_folder(scaffold)?.join(job);
        DirBuilder::new().mode(0o700).create(&folder)?;
        Ok(folder)
    }

    /// Notes that the file or folder at `path` was used now, so that it is kept for another while. Does nothing
    /// for a path that isn't in the store. Quick, but touches the disk.
    pub fn used(&self, path: &Path) -> io::Result<()> {
        let Ok(inner) = path.strip_prefix(&self.root) else { return Ok(()) };
        let mut parts = inner.components();
        // A path with ".." in the first two places is refused here.
        let (Some(Component::Normal(scaffold)), Some(Component::Normal(entry))) = (parts.next(), parts.next()) else {
            return Ok(());
        };
        let folder = self.root.join(scaffold);
        if !folder.symlink_metadata()?.is_dir() {
            return Ok(());
        }
        let entry = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(folder.join(entry))?;
        entry.set_modified(SystemTime::now())
    }

    /// Deletes the entries that were not used for `unused` (normally [`KEEP_UNUSED`]). An entry counts as used
    /// when it, or anything in it, last changed, or at the last call of [`TempStore::used`]. Symlinks are
    /// deleted, never followed. May take a while: call it on a thread, for example at startup.
    pub fn clean_up(&self, unused: Duration) -> io::Result<Cleaned> {
        let now = SystemTime::now();
        let mut done = Cleaned::default();
        for scaffold in fs::read_dir(&self.root)?.flatten() {
            // `file_type` is the link's own for a symlink.
            if !scaffold.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let Ok(entries) = fs::read_dir(scaffold.path()) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                let old = last_change(&path).is_ok_and(|t| now.duration_since(t).is_ok_and(|age| age >= unused));
                if !old {
                    done.kept += 1;
                } else if remove(&path).is_ok() {
                    done.deleted += 1;
                } else {
                    done.failed += 1;
                }
            }
        }
        Ok(done)
    }
}

/// Deletes a file, a symlink itself, or a folder with all that is in it (std doesn't follow symlinks there).
pub(crate) fn remove(path: &Path) -> io::Result<()> {
    if path.symlink_metadata()?.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }
}

pub(crate) fn make_folder(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// The latest change of the entry or of anything in it.
fn last_change(path: &Path) -> io::Result<SystemTime> {
    let info = path.symlink_metadata()?;
    let mut latest = info.modified()?;
    if info.is_dir() {
        for entry in fs::read_dir(path)? {
            latest = latest.max(last_change(&entry?.path())?);
        }
    }
    Ok(latest)
}
