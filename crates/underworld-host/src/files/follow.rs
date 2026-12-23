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
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Time between two looks.
const EVERY: Duration = Duration::from_millis(200);
/// The handle is kept this long: a rename takes no time, but the app may ask something first.
const HANDLE_MAX: Duration = Duration::from_secs(600);
/// And after a drag that ended without a drop, as far as we were told.
const CANCELLED: Duration = Duration::from_secs(2);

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

/// The files of one move, until all of them are somewhere else. A disk may take its time, or never
/// answer: all that touches it is on a thread, and every call here returns at once.
pub struct Move {
    tell: mpsc::Sender<(bool, Instant)>,
    news: mpsc::Receiver<News>,
    ready: bool,
    over: bool,
}

enum News {
    /// The handles are there: the app may hear of the files.
    Ready,
    Gone(Outcome),
}

struct Watch {
    trails: Vec<Trail>,
    /// How the drag ended, and when.
    ended: Option<(bool, Instant)>,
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
    /// Before the app hears of the files; it may once [`Self::ready`] says so. The handles keep a
    /// drive from being ejected, so they are not held for longer than needed.
    pub fn begin(files: &[PathBuf]) -> Self {
        Self::with(files, Trail::new)
    }

    fn with(files: &[PathBuf], open: impl Fn(&Path) -> Option<Trail> + Send + 'static) -> Self {
        let ((tell, told), (tx, news)) = (mpsc::channel(), mpsc::channel());
        let files = files.to_vec();
        let work = move || {
            let mut w = Watch { trails: files.iter().filter_map(|f| open(f)).collect(), ended: None };
            if tx.send(News::Ready).is_err() {
                return;
            }
            loop {
                match told.recv_timeout(EVERY) {
                    Ok(end) => w.ended = Some(end),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    // Nobody waits for it any more.
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
                if w.look(Instant::now()).into_iter().any(|o| tx.send(News::Gone(o)).is_err()) || w.over(Instant::now()) {
                    return;
                }
            }
        };
        let over = std::thread::Builder::new().name("file-moves".into()).spawn(work).is_err();
        Self { tell, news, ready: false, over }
    }

    /// The drag is over; the app may only start to work now.
    pub fn ended(&mut self, dropped: bool) {
        let _ = self.tell.send((dropped, Instant::now()));
    }

    /// What has happened since the last call.
    pub fn look(&mut self) -> Vec<Outcome> {
        let mut out = Vec::new();
        loop {
            match self.news.try_recv() {
                Ok(News::Ready) => self.ready = true,
                Ok(News::Gone(o)) => out.push(o),
                Err(mpsc::TryRecvError::Empty) => return out,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.over = true;
                    return out;
                }
            }
        }
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    pub fn over(&self) -> bool {
        self.over
    }

    /// Files on a disk that doesn't answer.
    #[cfg(test)]
    pub fn stuck(files: &[PathBuf]) -> Self {
        Self::with(files, |_| {
            std::thread::sleep(Duration::from_secs(3600));
            None
        })
    }
}

impl Watch {
    fn look(&mut self, now: Instant) -> Vec<Outcome> {
        if self.ended.is_some_and(|(_, t)| now.duration_since(t) > HANDLE_MAX) {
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

    fn over(&self, now: Instant) -> bool {
        self.trails.is_empty() || self.ended.is_some_and(|(dropped, t)| !dropped && now.duration_since(t) > CANCELLED)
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
        let dir = std::env::temp_dir().join(format!("underworld-follow-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("to")).unwrap();
        let files = ["a (deleted)", "b", "c"].map(|n| dir.join(n));
        files.iter().for_each(|f| std::fs::write(f, "x").unwrap());
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let watch = |files: &[PathBuf], dropped| Watch { trails: files.iter().filter_map(|f| Trail::new(f)).collect(), ended: Some((dropped, start)) };
        let mut m = watch(&files, true);
        assert!(m.look(at(1)).is_empty() && !m.over(at(1)));
        let to = dir.join("to/other name");
        std::fs::rename(&files[0], &to).unwrap();
        std::fs::remove_file(&files[1]).unwrap();
        // Something else took its place.
        std::fs::write(&files[0], "y").unwrap();
        assert_eq!(m.look(at(2)), [(files[0].clone(), Some(to.clone())), (files[1].clone(), None)]);
        assert!(m.look(at(3)).is_empty() && !m.over(at(3)), "each is told once, and one is still there");
        // A large file on its way to another drive: gone from here only at the end.
        assert!(m.look(at(3600)).is_empty() && !m.over(at(3600)) && m.trails[0].handle.is_none());
        std::fs::remove_file(&files[2]).unwrap();
        assert_eq!(m.look(at(3601)), [(files[2].clone(), None)]);
        assert!(m.over(at(3601)));
        std::fs::write(&files[1], "x").unwrap();
        let mut saved = watch(&files[1..2], true);
        std::fs::write(&files[2], "new").unwrap();
        std::fs::rename(&files[2], &files[1]).unwrap();
        assert!(saved.look(at(1)).is_empty() && !saved.over(at(1)), "an editor saved it");
        let cancelled = watch(&[to.clone()], false);
        assert!(!cancelled.over(at(1)) && cancelled.over(at(4)));

        // The same through the thread.
        let mut m = Move::begin(&[to.clone()]);
        let end = Instant::now() + Duration::from_secs(5);
        while !m.ready() && Instant::now() < end {
            assert!(m.look().is_empty());
        }
        m.ended(true);
        std::fs::rename(&to, &files[0]).unwrap();
        let mut found = Vec::new();
        while !m.over() && Instant::now() < end {
            found.extend(m.look());
        }
        assert_eq!(found, [(to, Some(files[0].clone()))]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_disk_that_does_not_answer_holds_up_nobody() {
        let start = Instant::now();
        let mut m = Move::stuck(&["/nowhere".into()]);
        for _ in 0..1000 {
            assert!(m.look().is_empty() && !m.ready() && !m.over());
        }
        m.ended(false);
        drop(m);
        assert!(start.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn paths_in_a_moved_folder_follow_it() {
        let r = |p: &str| rebased(Path::new(p), Path::new("/a/b"), Path::new("/c"));
        assert_eq!((r("/a/b"), r("/a/b/d/e"), r("/a/bc")), (Some("/c".into()), Some("/c/d/e".into()), None));
    }
}
