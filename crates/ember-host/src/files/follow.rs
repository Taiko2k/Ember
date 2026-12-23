//! Finds out where another app moved a file to.
//!
//! The desktop tells the source of a drag that a move was agreed on, but neither where to nor when
//! it is done. A handle that was opened before still names the file after a rename, and the kernel
//! knows its path. To another file system a move is a copy and a delete: then the trail ends.
//!
//! The end of the drag is not the end of the move: a large file may take an hour to another drive.
//! It stays where it was until all of it is there, so nothing changes here before that.

use std::fs::{File, Metadata, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Time between two looks, s.
const EVERY: f64 = 0.2;
/// The handle is kept this long: a rename takes no time, but the app may ask something first.
const HANDLE_MAX: f64 = 600.0;
/// And after a drag that ended without a drop, as far as we were told.
const CANCELLED: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fate {
    Here,
    Moved,
    Lost,
}

struct Trail {
    /// Only names the file (`O_PATH`): nothing can be read or changed through it.
    handle: Option<File>,
    it: Metadata,
    from: PathBuf,
}

/// The files of one move, until all of them are somewhere else.
pub struct Move {
    trails: Vec<Trail>,
    next: f64,
    /// How the drag ended, and when.
    ended: Option<(bool, f64)>,
}

/// What became of one file: its new path, or `None` if it is gone without a trace.
pub type Outcome = (PathBuf, Option<PathBuf>);

fn same(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

impl Trail {
    fn new(path: &Path) -> Option<Self> {
        // A link itself is moved, not what it points to.
        let handle = OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open(path).ok()?;
        Some(Self { it: handle.metadata().ok()?, handle: Some(handle), from: path.into() })
    }

    fn look(&self) -> (Fate, Option<PathBuf>) {
        let is_at = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| same(&m, &self.it));
        if is_at(&self.from) {
            return (Fate::Here, None);
        }
        match self.handle.as_ref().and_then(|h| std::fs::read_link(format!("/proc/self/fd/{}", h.as_raw_fd())).ok()) {
            // Checked, as a deleted file has a path, too, with a note at its end.
            Some(p) if is_at(&p) => (Fate::Moved, Some(p)),
            // Saved anew by an editor: another file, but still what the object stands for.
            _ if self.from.symlink_metadata().is_ok() => (Fate::Here, None),
            _ => (Fate::Lost, None),
        }
    }
}

impl Move {
    /// Before the app hears of the files. The handles keep a drive from being ejected, so they
    /// are not held for longer than needed.
    pub fn begin(files: &[PathBuf]) -> Self {
        Self { trails: files.iter().filter_map(|f| Trail::new(f)).collect(), next: 0.0, ended: None }
    }

    /// The drag is over; the app may only start to work now.
    pub fn ended(&mut self, dropped: bool, now: f64) {
        self.ended = Some((dropped, now));
    }

    /// What has happened since the last call.
    pub fn look(&mut self, now: f64) -> Vec<Outcome> {
        if now < self.next {
            return Vec::new();
        }
        self.next = now + EVERY;
        if self.ended.is_some_and(|(_, t)| now - t > HANDLE_MAX) {
            // From now on only the end of a long copy is waited for.
            self.trails.iter_mut().for_each(|t| t.handle = None);
        }
        let mut out = Vec::new();
        self.trails.retain(|t| {
            let (fate, to) = t.look();
            if fate != Fate::Here {
                out.push((t.from.clone(), to));
            }
            fate == Fate::Here
        });
        out
    }

    pub fn over(&self, now: f64) -> bool {
        self.trails.is_empty() || self.ended.is_some_and(|(dropped, t)| !dropped && now - t > CANCELLED)
    }
}

/// `path` after `from` became `to`, if it is that file or lies in that folder.
pub fn rebased(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    Some(if rest.as_os_str().is_empty() { to.into() } else { to.join(rest) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moved_file_is_found_and_a_deleted_one_is_lost() {
        let dir = std::env::temp_dir().join(format!("ember-follow-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("to")).unwrap();
        let files = ["a (deleted)", "b", "c"].map(|n| dir.join(n));
        files.iter().for_each(|f| std::fs::write(f, "x").unwrap());
        let mut m = Move::begin(&files);
        m.ended(true, 1.0);
        assert!(m.look(1.0).is_empty() && !m.over(1.0));
        let to = dir.join("to/other name");
        std::fs::rename(&files[0], &to).unwrap();
        std::fs::remove_file(&files[1]).unwrap();
        // Something else took its place.
        std::fs::write(&files[0], "y").unwrap();
        assert!(m.look(1.1).is_empty(), "not looked again yet");
        assert_eq!(m.look(2.0), [(files[0].clone(), Some(to.clone())), (files[1].clone(), None)]);
        assert!(m.look(3.0).is_empty() && !m.over(3.0), "each is told once, and one is still there");
        // A large file on its way to another drive: gone from here only at the end.
        let later = 1.0 + 6.0 * HANDLE_MAX;
        assert!(m.look(later).is_empty() && !m.over(later) && m.trails[0].handle.is_none());
        std::fs::remove_file(&files[2]).unwrap();
        assert_eq!(m.look(later + 1.0), [(files[2].clone(), None)]);
        assert!(m.over(later + 1.0));
        std::fs::write(&files[1], "x").unwrap();
        let mut saved = Move::begin(&files[1..2]);
        std::fs::write(&files[2], "new").unwrap();
        std::fs::rename(&files[2], &files[1]).unwrap();
        assert!(saved.look(1.0).is_empty() && !saved.over(1.0), "an editor saved it");
        let mut cancelled = Move::begin(&[to]);
        cancelled.ended(false, 1.0);
        assert!(!cancelled.over(2.0) && cancelled.over(4.0));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn paths_in_a_moved_folder_follow_it() {
        let r = |p: &str| rebased(Path::new(p), Path::new("/a/b"), Path::new("/c"));
        assert_eq!((r("/a/b"), r("/a/b/d/e"), r("/a/bc")), (Some("/c".into()), Some("/c/d/e".into()), None));
    }
}
