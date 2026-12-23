//! Files that Underworld made and that have no place of the user's yet: results of actions, and what is
//! written for a drag. `<root>/<who>/<entry>`, the layout that scaffolds use, too. An entry is
//! deleted about a week after its last use; never one that an object still shows, never anything
//! outside of the root, and links are deleted themselves, not followed. Whatever touches the disk
//! is on a thread, except for [`Temp::folder`], which is for threads.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const KEEP: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// A folder without this is not one that things are deleted in.
const MARKER: &str = ".underworld-temporary";
const OURS: &str = "underworld";

enum Ask {
    Used(Vec<PathBuf>),
    Tidy(Vec<PathBuf>),
    Discard(PathBuf),
}

#[derive(Clone)]
pub struct Temp {
    root: PathBuf,
    /// Without links in its path.
    real: Arc<OnceLock<PathBuf>>,
    tx: mpsc::Sender<Ask>,
}

impl Temp {
    pub fn spawn(root: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel();
        let real = Arc::<OnceLock<PathBuf>>::default();
        let (at, known) = (root.clone(), real.clone());
        let work = move || {
            for ask in rx {
                // Nothing was ever put there.
                if !at.exists() {
                    continue;
                }
                let Ok(root) = open(&at) else { continue };
                let _ = known.set(root.clone());
                match ask {
                    Ask::Used(files) => files.iter().for_each(|f| used(&root, f)),
                    Ask::Discard(f) => drop(entry(&root, &f).map(|e| remove(&e))),
                    Ask::Tidy(shown) => {
                        shown.iter().for_each(|f| used(&root, f));
                        let gone = tidy(&root, KEEP);
                        log::info!("[files] {gone} old temporary entries deleted");
                    }
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name("temporary-files".into()).spawn(work) {
            log::warn!("[files] temporary files are not tidied: {e}");
        }
        Self { root, real, tx }
    }

    /// It is one of these files. Doesn't look at the disk.
    pub fn holds(&self, file: &Path) -> bool {
        [Some(&self.root), self.real.get()].into_iter().flatten().any(|r| inner(r, file).is_some())
    }

    /// From now on they are kept for another week.
    pub fn used(&self, files: &[PathBuf]) {
        let ours: Vec<PathBuf> = files.iter().filter(|f| self.holds(f)).cloned().collect();
        if !ours.is_empty() {
            let _ = self.tx.send(Ask::Used(ours));
        }
    }

    /// Deletes the old ones, but none of these.
    pub fn tidy(&self, shown: Vec<PathBuf>) {
        let _ = self.tx.send(Ask::Tidy(shown));
    }

    /// Nobody needs the entry that this is in.
    pub fn discard(&self, file: PathBuf) {
        let _ = self.tx.send(Ask::Discard(file));
    }

    /// A new entry: an empty folder. Touches the disk.
    pub fn folder(&self) -> io::Result<PathBuf> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let root = open(&self.root)?;
        let _ = self.real.set(root.clone());
        let ours = root.join(OURS);
        make(&ours)?;
        if !ours.symlink_metadata()?.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
        let new = ours.join(format!("{now}-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        DirBuilder::new().mode(0o700).create(&new)?;
        Ok(new)
    }
}

fn make(folder: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(folder)
}

fn open(root: &Path) -> io::Result<PathBuf> {
    make(root)?;
    let root = root.canonicalize()?;
    let marker = root.join(MARKER);
    if marker.symlink_metadata().is_err() {
        // Looked at once more: another thread may have made it just now.
        if fs::read_dir(&root)?.next().is_some() && marker.symlink_metadata().is_err() {
            log::warn!("[files] the folder for temporary files has other things in it: it is not used");
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        File::create(marker)?;
    }
    Ok(root)
}

/// The two names below the root that make an entry.
fn inner<'a>(root: &Path, file: &'a Path) -> Option<[&'a std::ffi::OsStr; 2]> {
    let mut parts = file.strip_prefix(root).ok()?.components();
    let (Component::Normal(who), Component::Normal(entry)) = (parts.next()?, parts.next()?) else { return None };
    parts.all(|p| matches!(p, Component::Normal(_))).then_some([who, entry])
}

fn entry(root: &Path, file: &Path) -> Option<PathBuf> {
    // It may come by a path with links in it.
    let file = if file.starts_with(root) { file.to_path_buf() } else { file.parent()?.canonicalize().ok()?.join(file.file_name()?) };
    let [who, entry] = inner(root, &file)?;
    let who = root.join(who);
    who.symlink_metadata().ok()?.is_dir().then(|| who.join(entry))
}

fn used(root: &Path, file: &Path) {
    let Some(entry) = entry(root, file) else { return };
    if let Ok(f) = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(entry) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// `remove_dir_all` follows no links.
fn remove(path: &Path) -> io::Result<()> {
    if path.symlink_metadata()?.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }
}

fn changed(path: &Path) -> io::Result<SystemTime> {
    let meta = path.symlink_metadata()?;
    let mut last = meta.modified()?;
    if meta.is_dir() {
        for e in fs::read_dir(path)? {
            last = last.max(changed(&e?.path())?);
        }
    }
    Ok(last)
}

fn tidy(root: &Path, keep: Duration) -> usize {
    let now = SystemTime::now();
    let folders = |p: &Path| fs::read_dir(p).into_iter().flatten().flatten();
    let entries = folders(root).filter(|w| w.file_type().is_ok_and(|t| t.is_dir())).flat_map(|w| folders(&w.path()));
    let old = entries.map(|e| e.path()).filter(|e| changed(e).is_ok_and(|t| now.duration_since(t).is_ok_and(|age| age >= keep)));
    old.filter(|e| remove(e).is_ok()).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn age(path: &Path, days: u64) {
        File::open(path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(days * 86400)).unwrap();
    }

    #[test]
    fn only_old_ones_of_its_own_are_deleted_and_none_that_is_shown() {
        let dir = std::env::temp_dir().join(format!("underworld-temp-test-{}", std::process::id()));
        let (root, outside) = (dir.join("temporary"), dir.join("outside"));
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("precious"), "").unwrap();
        // Another way to the same place.
        std::os::unix::fs::symlink(&dir, dir.join("way")).unwrap();
        let t = Temp::spawn(root.clone());
        let [old, new, shown, by_link, cancelled] = [(); 5].map(|_| {
            let f = t.folder().unwrap().join("f");
            fs::write(&f, "").unwrap();
            f
        });
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("underworld/link")).unwrap();
        for p in [&old, &shown, &by_link] {
            age(p, 8);
            age(p.parent().unwrap(), 8);
        }
        age(&outside.join("precious"), 100);
        age(&outside, 100);
        assert!(t.holds(&old) && !t.holds(&outside.join("precious")) && !t.holds(&root.join("underworld/../../outside/precious")) && !t.holds(&root.join(MARKER)));
        let way = dir.join("way/temporary").join(by_link.strip_prefix(&root).unwrap());
        t.discard(cancelled.clone());
        t.discard(outside.join("precious"));
        t.tidy(vec![shown.clone(), way, outside.join("precious")]);
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while (old.exists() || cancelled.exists()) && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(50));
        assert!(!old.parent().unwrap().exists() && !cancelled.parent().unwrap().exists());
        assert!(new.exists() && shown.exists() && by_link.exists() && outside.join("precious").exists());
        // Links go themselves.
        tidy(&root.canonicalize().unwrap(), Duration::ZERO);
        assert!(fs::read_dir(root.join("underworld")).unwrap().count() == 0 && outside.join("precious").exists());

        // A folder that is somebody's is left alone.
        let other = Temp::spawn(outside.clone());
        assert!(other.folder().is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn many_can_begin_at_once() {
        for n in 0..200 {
            let root = std::env::temp_dir().join(format!("underworld-temp-race-{}-{n}", std::process::id()));
            let temp = Temp::spawn(root.clone());
            let all: Vec<_> = (0..4).map(|_| { let t = temp.clone(); std::thread::spawn(move || t.folder()) }).collect();
            assert!(all.into_iter().all(|t| t.join().unwrap().is_ok()));
            fs::remove_dir_all(&root).unwrap();
        }
    }
}
