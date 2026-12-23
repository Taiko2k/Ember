//! The files that the gun shoots: those of one folder, one of them ready. It knows what is on its
//! way, what was sent where, and copes with files that come and go by themselves.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::super::look::Kind;

/// Where a file goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dest {
    Folder(PathBuf),
    /// A folder object that is only in memory.
    Memory(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub path: PathBuf,
    pub name: String,
    pub kind: Kind,
    pub modified: SystemTime,
}

/// The files directly in a folder, without hidden ones and folders: the newest first. None if it
/// can't be read. Looks at the disk: not for a frame loop.
pub fn load(folder: &Path) -> Option<Vec<File>> {
    let entries = std::fs::read_dir(folder).ok()?.flatten();
    let mut files: Vec<File> = entries
        .filter_map(|e| {
            let (path, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
            // Also what a link leads to. No pipes and devices.
            let meta = std::fs::metadata(&path).ok().filter(|m| m.is_file() && !name.starts_with('.'))?;
            let kind = Kind::of(&path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default());
            Some(File { path, name, kind, modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH) })
        })
        .collect();
    files.sort_by(before);
    Some(files)
}

fn before(a: &File, b: &File) -> std::cmp::Ordering {
    b.modified.cmp(&a.modified).then_with(|| a.name.cmp(&b.name))
}

struct Item {
    file: File,
    /// Copies of it are there, or on their way.
    sent: Vec<Dest>,
}

#[derive(Default)]
pub struct Magazine {
    items: Vec<Item>,
    /// The one that is ready; after the last one it is done.
    at: usize,
    /// Being moved.
    away: Vec<Item>,
    /// It has been read.
    pub known: bool,
    /// Counts what makes an older look at the folder worthless.
    pub age: u64,
}

impl Magazine {
    pub fn active(&self) -> Option<&File> {
        self.items.get(self.at).map(|i| &i.file)
    }

    /// For having its picture ready.
    pub fn after(&self) -> Option<&File> {
        self.items.get(self.at + 1).map(|i| &i.file)
    }

    /// "3 / 41"; none when it is through.
    pub fn place(&self) -> Option<(usize, usize)> {
        (self.at < self.items.len()).then_some((self.at + 1, self.items.len()))
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Files that were passed by and never sent.
    pub fn left(&self) -> usize {
        self.items.iter().filter(|i| i.sent.is_empty()).count()
    }

    /// Copies of the one that is ready were sent somewhere.
    pub fn was_sent(&self) -> bool {
        self.items.get(self.at).is_some_and(|i| !i.sent.is_empty())
    }

    pub fn was_sent_to(&self, to: &Dest) -> bool {
        self.items.get(self.at).is_some_and(|i| i.sent.contains(to))
    }

    pub fn skip(&mut self, on: bool) -> bool {
        let to = if on { self.at + 1 } else { self.at.wrapping_sub(1) };
        let ok = to <= self.items.len();
        if ok {
            self.at = to;
        }
        ok
    }

    /// The one that is ready goes, and the next one is. `to`: none if that is still being found out.
    pub fn shoot(&mut self, moved: bool, to: Option<&Dest>) -> Option<PathBuf> {
        let item = self.items.get_mut(self.at)?;
        let path = item.file.path.clone();
        if moved {
            let item = self.items.remove(self.at);
            self.away.push(item);
        } else {
            item.sent.extend(to.cloned());
            self.at += 1;
        }
        Some(path)
    }

    /// Where a copy goes is known only now. False: it has been there already.
    pub fn sent_to(&mut self, path: &Path, to: &Dest) -> bool {
        match self.items.iter_mut().find(|i| i.file.path == path) {
            Some(i) if i.sent.contains(to) => false,
            Some(i) => {
                i.sent.push(to.clone());
                true
            }
            // It went away meanwhile: the copy will say so.
            None => true,
        }
    }

    pub fn arrived(&mut self, path: &Path) {
        self.age += 1;
        self.away.retain(|i| i.file.path != path);
    }

    /// It did not get there, and is to be sent again. The one that is ready stays that, so that a
    /// quick next shot doesn't take the wrong file; only a gun that was through has it ready again.
    pub fn failed(&mut self, path: &Path, to: Option<&Dest>) {
        self.age += 1;
        let through = self.at >= self.items.len();
        let k = if let Some(k) = self.away.iter().position(|i| i.file.path == path) {
            let item = self.away.remove(k);
            let k = self.items.partition_point(|i| before(&i.file, &item.file).is_lt());
            self.items.insert(k, item);
            if k <= self.at {
                self.at += 1;
            }
            k
        } else if let Some(k) = self.items.iter().position(|i| i.file.path == path) {
            self.items[k].sent.retain(|s| Some(s) != to);
            k
        } else {
            return;
        };
        if through {
            self.at = k;
        }
    }

    /// What is in the folder now.
    pub fn refresh(&mut self, files: Vec<File>) {
        let was_empty = self.items.is_empty();
        let old = std::mem::take(&mut self.items);
        self.known = true;
        // The one that is ready, else the next one that is still there.
        let mut wanted: Vec<PathBuf> = old[self.at.min(old.len())..].iter().map(|i| i.file.path.clone()).collect();
        let mut sent: std::collections::HashMap<PathBuf, Item> = old.into_iter().map(|i| (i.file.path.clone(), i)).collect();
        let new = files.into_iter().filter(|f| !self.away.iter().any(|a| a.file.path == f.path));
        self.items = new
            .map(|file| {
                // Changed since then, it is another file.
                let sent = sent.remove(&file.path).filter(|i| i.file.modified == file.modified).map(|i| i.sent).unwrap_or_default();
                Item { file, sent }
            })
            .collect();
        let place: std::collections::HashMap<&PathBuf, usize> = self.items.iter().enumerate().map(|(k, i)| (&i.file.path, k)).collect();
        self.at = wanted.drain(..).find_map(|p| place.get(&p).copied()).unwrap_or(if was_empty { 0 } else { self.items.len() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Names from the newest to the oldest.
    fn files(names: &str) -> Vec<File> {
        names.chars().map(|c| File { path: format!("/f/{c}").into(), name: c.into(), kind: Kind::Image, modified: SystemTime::UNIX_EPOCH + Duration::from_secs(200 - c as u64) }).collect()
    }

    fn full(names: &str) -> Magazine {
        let mut m = Magazine::default();
        m.refresh(files(names));
        m
    }

    fn ready(m: &Magazine) -> &str {
        m.active().map_or("-", |f| &f.name)
    }

    fn cats() -> Dest {
        Dest::Folder("/cats".into())
    }

    #[test]
    fn skipping_goes_back_and_forth_and_ends() {
        let mut m = full("abc");
        assert!(!m.skip(false) && m.skip(true) && ready(&m) == "b");
        assert_eq!(m.place(), Some((2, 3)));
        assert!(m.skip(true) && m.skip(true) && !m.skip(true));
        assert_eq!((ready(&m), m.place(), m.left()), ("-", None, 3), "through");
        assert_eq!(m.shoot(true, Some(&cats())), None);
        assert!(m.skip(false) && ready(&m) == "c", "what was skipped can be reached");
    }

    #[test]
    fn moved_files_leave_and_the_next_one_is_there_at_once() {
        let mut m = full("abc");
        assert_eq!(m.shoot(true, Some(&cats())), Some("/f/a".into()));
        assert_eq!((ready(&m), m.place()), ("b", Some((1, 2))));
        // A look at the folder from before it arrived doesn't bring it back.
        m.refresh(files("abc"));
        assert_eq!((ready(&m), m.len()), ("b", 2));
        m.arrived(Path::new("/f/a"));
        m.refresh(files("bc"));
        assert_eq!((ready(&m), m.len()), ("b", 2));
    }

    #[test]
    fn a_failure_puts_the_file_back_but_not_in_front() {
        let mut m = full("abc");
        m.skip(true);
        m.shoot(true, None);
        assert_eq!(ready(&m), "c");
        m.failed(Path::new("/f/b"), None);
        assert_eq!((ready(&m), m.place()), ("c", Some((3, 3))));
        assert!(m.skip(false) && ready(&m) == "b");
        // Through already: there it is again.
        let mut m = full("a");
        m.shoot(true, None);
        assert_eq!(ready(&m), "-");
        m.failed(Path::new("/f/a"), None);
        assert_eq!(ready(&m), "a");
    }

    #[test]
    fn a_copy_is_marked_and_not_sent_twice_to_one_place() {
        let mut m = full("ab");
        let dogs = Dest::Memory(3);
        m.shoot(false, Some(&cats()));
        assert_eq!((ready(&m), m.place()), ("b", Some((2, 2))));
        m.skip(false);
        assert!(m.was_sent() && m.was_sent_to(&cats()) && !m.was_sent_to(&dogs));
        m.shoot(false, None);
        assert!(!m.sent_to(Path::new("/f/a"), &cats()) && m.sent_to(Path::new("/f/a"), &dogs), "known only later");
        m.skip(false);
        assert!(m.was_sent_to(&dogs));
        m.failed(Path::new("/f/a"), Some(&dogs));
        assert!(!m.was_sent_to(&dogs) && m.was_sent_to(&cats()));
        // The marks outlast another look, but not a change of the file.
        m.refresh(files("ab"));
        assert!(m.was_sent_to(&cats()));
        let mut changed = files("ab");
        changed[0].modified += Duration::from_millis(1);
        m.refresh(changed);
        assert!(!m.was_sent());
    }

    #[test]
    fn files_that_vanish_or_come_do_not_lose_the_place() {
        let mut m = full("bdf");
        m.skip(true);
        m.refresh(files("abcdef"));
        assert_eq!((ready(&m), m.place()), ("d", Some((4, 6))));
        m.refresh(files("abf"));
        assert_eq!(ready(&m), "f", "the next one that is left");
        m.refresh(files("ab"));
        assert_eq!(ready(&m), "-");
        m.refresh(files("xab"));
        assert_eq!(ready(&m), "-", "still through");
        m.refresh(Vec::new());
        m.refresh(files("n"));
        assert_eq!(ready(&m), "n", "an empty folder got something");
    }

    #[test]
    fn only_files_are_loaded_the_newest_first() {
        let dir = std::env::temp_dir().join(format!("underworld-magazine-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub.png")).unwrap();
        for (k, f) in ["old.png", ".hidden", "new.txt", "middle.jpg"].iter().enumerate() {
            std::fs::write(dir.join(f), "").unwrap();
            let age = [300, 0, 10, 60][k];
            std::fs::File::options().write(true).open(dir.join(f)).unwrap().set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
        }
        let found = load(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found.iter().map(|f| (f.name.as_str(), f.kind)).collect::<Vec<_>>(), [("new.txt", Kind::Document), ("middle.jpg", Kind::Image), ("old.png", Kind::Image)]);
        assert!(load(&dir).is_none());
    }
}
