//! What video files are, found out ahead of time: [`Looks`]. ffprobe takes about as long for that as
//! ffmpeg for the first frames.

use std::collections::VecDeque;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::SystemTime;

use super::{Facts, look, source};

/// So many files are remembered.
const FILES: usize = 64;

/// The facts of a file as it was then.
#[derive(Clone)]
pub struct Known {
    size: u64,
    changed: SystemTime,
    facts: Facts,
}

fn stamp(file: &File) -> Option<(u64, SystemTime)> {
    let m = file.metadata().ok()?;
    Some((m.len(), m.modified().ok()?))
}

impl Known {
    /// None: the file has changed since then.
    pub fn of(self, file: &File) -> Option<Facts> {
        (stamp(file)? == (self.size, self.changed)).then_some(self.facts)
    }
}

#[derive(Default)]
struct Look {
    closed: AtomicBool,
    /// Some once it is over: None if nothing could be found out.
    found: Mutex<Option<Option<Known>>>,
}

/// Looks at one file at a time, and remembers some.
#[derive(Default)]
pub struct Looks {
    known: VecDeque<(PathBuf, Option<Known>)>,
    now: Option<(PathBuf, Arc<Look>)>,
    /// Its thread has not ended yet.
    last: Weak<Look>,
}

impl Looks {
    /// Asks for this file, and forgets a question about another one. Some once that is over; then
    /// None if nothing could be found out.
    pub fn at(&mut self, path: &Path) -> Option<Option<Known>> {
        if let Some(k) = self.known.iter().find(|k| k.0 == path) {
            return Some(k.1.clone());
        }
        if self.now.as_ref().is_some_and(|n| n.0 != path) {
            self.stop();
        }
        match &self.now {
            Some((_, look)) => {
                let found = look.found.lock().unwrap_or_else(PoisonError::into_inner).take()?;
                self.now = None;
                self.known.truncate(FILES - 1);
                self.known.push_front((path.into(), found.clone()));
                Some(found)
            }
            None if self.last.strong_count() > 0 => None,
            None => {
                let look = Arc::<Look>::default();
                let (l, file) = (look.clone(), path.to_path_buf());
                if std::thread::Builder::new().name("film-look".into()).spawn(move || l.run(&file)).is_err() {
                    return Some(None);
                }
                self.last = Arc::downgrade(&look);
                self.now = Some((path.into(), look));
                None
            }
        }
    }

    /// The answer isn't wanted any more: the program ends.
    pub fn stop(&mut self) {
        if let Some((_, look)) = self.now.take() {
            look.closed.store(true, SeqCst);
        }
    }

    /// What couldn't be read may be complete by now.
    pub fn forget_failed(&mut self) {
        self.known.retain(|k| k.1.is_some());
    }
}

impl Drop for Looks {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Look {
    fn run(&self, path: &Path) {
        let find = || {
            let file = source::open(path).ok()?;
            let (size, changed) = stamp(&file)?;
            let facts = look(&file, &|| self.closed.load(SeqCst)).ok()?;
            Some(Known { size, changed, facts })
        };
        let found = find();
        *self.found.lock().unwrap_or_else(PoisonError::into_inner) = Some(found);
    }
}
