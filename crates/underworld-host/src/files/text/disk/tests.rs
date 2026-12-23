use std::os::unix::fs::symlink;
use std::time::{Duration, Instant};

use super::*;

/// A folder that goes away with the test.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        Self::under(&std::env::temp_dir(), name)
    }

    fn under(folder: &Path, name: &str) -> Self {
        let p = folder.join(format!("underworld-text-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Self(fs::canonicalize(p).unwrap())
    }

    fn file(&self, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let p = self.0.join(name);
        fs::write(&p, content).unwrap();
        p
    }

    fn names(&self) -> Vec<String> {
        let mut all: Vec<_> = fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        all.sort();
        all
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mode(p: &Path, mode: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
}

fn root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

/// Without the user's state folder.
fn save_here(o: &Origin, text: &str, anyway: bool) -> Result<Origin, NotSaved> {
    save_watched(o, text, anyway, None, &mut |_| Ok(()))
}

#[test]
fn unchanged_files_come_back_byte_by_byte() {
    let d = Folder::new("same");
    for (i, content) in ["", "a", "a\n", "a\r\nb\r\n", "a\nb\r\nc", "\u{feff}a\r\n", "\u{feff}", "👩‍👧 e\u{301}\n", "a\rb\r"].iter().enumerate() {
        let p = d.file(&i.to_string(), content);
        let (mut e, o) = load(&p).unwrap();
        assert_eq!((e.view_only(), e.line(0).contains('\u{feff}')), (None, false));
        e.paste("x");
        let o = save_here(&o, &e.text(), false).unwrap();
        assert_ne!(fs::read_to_string(&p).unwrap(), *content);
        e.key(&super::super::Key::Undo);
        save_here(&o, &e.text(), false).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), *content);
    }
    assert_eq!(d.names().len(), 9, "nothing left behind");
}

#[test]
fn what_is_only_shown() {
    let d = Folder::new("shown");
    let why = |content: &[u8]| {
        let (mut e, o) = load(&d.file("a", content)).unwrap();
        assert!(!e.paste("x"));
        let not = save_here(&o, "x", true).unwrap_err();
        assert_eq!((not, fs::read(d.0.join("a")).unwrap().as_slice()), (NotSaved::ViewOnly(e.view_only().unwrap()), content));
        (e.view_only().unwrap(), e.text())
    };
    assert_eq!(why(b"ab\0c\x1b"), (ViewOnly::Binary, "ab·c·".into()));
    assert_eq!(why(b"caf\xe9\n"), (ViewOnly::NotUtf8, "caf\u{fffd}\n".into()));
    assert_eq!(why(b"\xff\xfea\0").0, ViewOnly::NotUtf8);
    assert_eq!(why(b"cut \xe2\x82").0, ViewOnly::NotUtf8, "cut in the file itself");
    let (large, start) = why("Grüße\n".repeat(LIMIT / 8 + 1).as_bytes());
    assert!(large == ViewOnly::TooLarge && start.len() <= LIMIT && start.len() > LIMIT - 9 && start.ends_with("e\n"));
    let (large, start) = why("€".repeat(LIMIT / 3 + 9).as_bytes());
    assert!(large == ViewOnly::TooLarge && start.len() > LIMIT - 3, "one line, cut within a character");
    let full = d.file("full", "x".repeat(LIMIT));
    assert_eq!(load(&full).unwrap().0.view_only(), None);
    if !root() {
        let p = d.file("read-only", "a");
        mode(&p, 0o444);
        assert_eq!(load(&p).unwrap().0.view_only(), Some(ViewOnly::ReadOnly));
        // It became so after it was opened.
        mode(&p, 0o644);
        let (_, o) = load(&p).unwrap();
        mode(&p, 0o444);
        for anyway in [false, true] {
            assert_eq!(save_here(&o, "b", anyway).unwrap_err(), NotSaved::ViewOnly(ViewOnly::ReadOnly));
        }
        assert_eq!(fs::read_to_string(&p).unwrap(), "a");
        mode(&p, 0);
        assert_eq!(load(&p).err().unwrap(), "You aren't allowed to do this here");
    }
}

#[test]
fn only_ordinary_files() {
    let d = Folder::new("odd");
    let fifo = d.0.join("fifo");
    assert_eq!(unsafe { libc::mkfifo(c_path(&fifo).unwrap().as_ptr(), 0o600) }, 0);
    let socket = d.0.join("socket");
    let _s = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let link = d.0.join("link");
    symlink(&fifo, &link).unwrap();
    let t = Instant::now();
    for p in [&fifo, &socket, &link, &d.0, Path::new("/dev/zero"), Path::new("/dev/null")] {
        assert_eq!(load(p).err().unwrap(), "This isn't an ordinary file");
    }
    assert!(load(&d.0.join("none")).is_err());
    // One takes the file's place while it is open.
    let p = d.file("a", "a");
    let (_, o) = load(&p).unwrap();
    fs::remove_file(&p).unwrap();
    fs::rename(&fifo, &p).unwrap();
    for anyway in [false, true] {
        assert!(matches!(save_here(&o, "b", anyway), Err(NotSaved::Failed(_))));
    }
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_change_by_something_else_is_noticed() {
    let d = Folder::new("changed");
    let p = d.file("a", "one");
    let (_, o) = load(&p).unwrap();
    // Same size, and the same date.
    let date = fs::metadata(&p).unwrap().modified().unwrap();
    fs::write(&p, "two").unwrap();
    File::options().write(true).open(&p).unwrap().set_modified(date).unwrap();
    assert_eq!(save_here(&o, "mine", false).unwrap_err(), NotSaved::Changed);
    assert_eq!(fs::read_to_string(&p).unwrap(), "two");
    let o = save_here(&o, "mine", true).unwrap();
    assert_eq!(fs::read_to_string(&p).unwrap(), "mine");

    // Only the date, or another file with the same text: nothing to ask about.
    File::options().write(true).open(&p).unwrap().set_modified(date).unwrap();
    let o = save_here(&o, "more", false).unwrap();
    fs::remove_file(&p).unwrap();
    fs::write(&p, "more").unwrap();
    let o = save_here(&o, "most", false).unwrap();

    fs::remove_file(&p).unwrap();
    assert_eq!(save_here(&o, "mine", false).unwrap_err(), NotSaved::Gone);
    assert!(!p.exists());
    save_here(&o, "mine", true).unwrap();
    assert_eq!(fs::read_to_string(&p).unwrap(), "mine");

    // In the last moment.
    let (_, o) = load(&p).unwrap();
    let mut meddle = |s: Step| if s == Step::Check { fs::write(&p, "theirs") } else { Ok(()) };
    assert_eq!(save_watched(&o, "x", false, None, &mut meddle).unwrap_err(), NotSaved::Changed);
    assert_eq!((fs::read_to_string(&p).unwrap().as_str(), d.names().len()), ("theirs", 1));
}

#[test]
fn links_stay_links() {
    let (d, other) = (Folder::new("link"), Folder::new("link-target"));
    let real = other.file("real", "a");
    let (link, second) = (d.0.join("link"), d.0.join("second"));
    symlink(&real, &second).unwrap();
    symlink("second", &link).unwrap();
    let (_, o) = load(&link).unwrap();
    let o = save_here(&o, "b", false).unwrap();
    assert_eq!((fs::read_to_string(&real).unwrap().as_str(), fs::read_link(&link).unwrap(), fs::read_link(&second).unwrap()), ("b", "second".into(), real.clone()));
    assert_eq!((d.names().len(), other.names().len()), (2, 1));
    // It leads elsewhere now, even if that has the same text.
    let elsewhere = other.file("elsewhere", "b");
    fs::remove_file(&second).unwrap();
    symlink(&elsewhere, &second).unwrap();
    assert_eq!(save_here(&o, "c", false).unwrap_err(), NotSaved::Changed);
    // Its file is gone: made anew there, and the link still leads to it.
    fs::remove_file(&second).unwrap();
    symlink(&real, &second).unwrap();
    fs::remove_file(&real).unwrap();
    assert_eq!(save_here(&o, "c", false).unwrap_err(), NotSaved::Gone);
    save_here(&o, "c", true).unwrap();
    assert_eq!(fs::read_to_string(&link).unwrap(), "c");
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
}

#[test]
fn permissions_and_attributes_stay() {
    // The build folder: not every temporary folder has attributes.
    let d = Folder::under(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().join("target").as_path(), "attributes");
    let p = d.file("a", "a");
    mode(&p, 0o4751);
    let f = File::open(&p).unwrap();
    let set = |name: &CStr, v: &[u8]| check(unsafe { libc::fsetxattr(f.as_raw_fd(), name.as_ptr(), v.as_ptr().cast(), v.len(), 0) } as isize);
    let supported = set(c"user.underworld.test", b"\0value").is_ok();
    // An access list, too, if there is a tool to make one.
    let acl = c"system.posix_acl_access";
    let _ = std::process::Command::new("setfacl").args(["-m", "u:65534:r"]).arg(&p).status();
    let list = attribute(&f, acl).ok();
    let (_, o) = load(&p).unwrap();
    save_here(&o, "b", false).unwrap();
    let new = File::open(&p).unwrap();
    assert_eq!(attribute(&new, acl).ok(), list);
    println!("attributes: {supported}, access list: {}", list.is_some());
    let _ = std::process::Command::new("setfacl").arg("-b").arg(&p).status();
    mode(&p, 0o4751);
    assert_ne!(new.metadata().unwrap().ino(), f.metadata().unwrap().ino(), "a new file");
    assert_eq!(new.metadata().unwrap().mode() & 0o7777, 0o4751);
    if supported {
        assert_eq!(attribute(&new, c"user.underworld.test").unwrap(), b"\0value");
    } else {
        println!("no extended attributes here");
    }
    // One of the user's groups, where there is a second one.
    let mut groups = [0; 64];
    let n = unsafe { libc::getgroups(64, groups.as_mut_ptr()) }.max(0) as usize;
    let gid = new.metadata().unwrap().gid();
    if let Some(g) = groups[..n].iter().find(|g| **g != gid) {
        std::os::unix::fs::chown(&p, None, Some(*g)).unwrap();
        let (_, o) = load(&p).unwrap();
        save_here(&o, "c", false).unwrap();
        assert_eq!(fs::metadata(&p).unwrap().gid(), *g);
    }
}

#[test]
fn hard_links_stay_together() {
    let d = Folder::new("hard");
    let p = d.file("a", "a long old text");
    fs::hard_link(&p, d.0.join("b")).unwrap();
    let (_, o) = load(&p).unwrap();
    let o = save_here(&o, "new", false).unwrap();
    assert_eq!((fs::read_to_string(d.0.join("b")).unwrap().as_str(), fs::metadata(&p).unwrap().nlink()), ("new", 2));
    save_here(&o, &"longer ".repeat(100_000), false).unwrap();
    assert_eq!((fs::metadata(d.0.join("b")).unwrap().len(), d.names().len()), (700_000, 2));
}

#[test]
fn a_folder_that_permits_no_new_files() {
    if root() {
        return;
    }
    let (d, spare) = (Folder::new("closed"), Folder::new("spare"));
    let p = d.file("a", "old");
    let (_, o) = load(&p).unwrap();
    mode(&d.0, 0o500);
    assert!(matches!(save_here(&o, "new", false), Err(NotSaved::Failed(_))), "no place for the copy: nothing is touched");
    assert_eq!(fs::read_to_string(&p).unwrap(), "old");
    let place = spare.0.join("underworld/unsaved");
    save_watched(&o, "new", false, Some(&place), &mut |_| Ok(())).unwrap();
    assert_eq!((fs::read_to_string(&p).unwrap().as_str(), d.names().len()), ("new", 1));
    assert_eq!((fs::read_dir(&place).unwrap().count(), fs::metadata(&place).unwrap().mode() & 0o777), (0, 0o700));
    assert!(write_new(&d.0, "b", "x").is_err());
}

/// Every complete text that is on disk.
fn texts(folders: &[&Folder]) -> Vec<String> {
    folders.iter().flat_map(|d| d.names().into_iter().map(|n| fs::read_to_string(d.0.join(n)).unwrap_or_default())).collect()
}

/// Stops saving at every step in turn, once with an error there and once as if the power went.
#[test]
fn interrupted_at_every_step() {
    let (old, new) = ("old ".repeat(200_000), "newer ".repeat(150_000));
    for (linked, name) in [(false, "beside"), (true, "in-place")] {
        let mut steps = 0;
        let mut kinds = Vec::new();
        for stop in 0.. {
            let (d, spare) = (Folder::new(name), Folder::new("steps-spare"));
            let p = d.file("a", &old);
            if linked {
                fs::hard_link(&p, d.0.join("b")).unwrap();
            }
            let (_, o) = load(&p).unwrap();
            let mut n = 0;
            let r = save_watched(&o, &new, false, Some(&spare.0), &mut |s| {
                assert!(texts(&[&d, &spare]).iter().any(|t| *t == old || *t == new), "nothing complete at {s:?}");
                n += 1;
                kinds.push(s);
                if n == stop + 1 { Err(ErrorKind::StorageFull.into()) } else { Ok(()) }
            });
            let now = fs::read_to_string(&p).unwrap();
            assert_eq!((d.names().len(), spare.names().len()), (1 + linked as usize, 0), "left behind at {stop}");
            match r {
                Ok(_) => assert_eq!(now, new),
                Err(NotSaved::Failed(why)) => assert_eq!((now == old, why.as_str()), (true, "The disk is full")),
                Err(e) => panic!("{e}"),
            }
            if n <= stop {
                steps = stop;
                break;
            }
        }
        kinds.dedup();
        println!("{name}: {steps} steps");
        assert!(steps >= 6 && kinds.contains(&if linked { Step::Shorten } else { Step::Rename }));
    }
}

#[test]
fn when_the_old_text_cannot_be_put_back_the_copy_stays() {
    let (d, new) = (Folder::new("kept"), "new ".repeat(200_000));
    let p = d.file("a", "old ".repeat(200_000));
    fs::hard_link(&p, d.0.join("b")).unwrap();
    let (_, o) = load(&p).unwrap();
    let mut overwritten = 0;
    let r = save_watched(&o, &new, false, None, &mut |s| {
        overwritten += (s == Step::Overwrite) as u32;
        if overwritten > 1 { Err(ErrorKind::StorageFull.into()) } else { Ok(()) }
    });
    let Err(NotSaved::Kept { copy, .. }) = r else { panic!("{r:?}") };
    assert!(fs::read_to_string(&p).unwrap() != new && fs::read_to_string(copy).unwrap() == new);
}

#[test]
fn new_files_never_replace_one() {
    let d = Folder::new("new");
    let made: Vec<_> = (0..3).map(|i| write_new(&d.0, "New Text.txt", &i.to_string()).unwrap()).collect();
    assert_eq!(d.names(), ["New Text (2).txt", "New Text (3).txt", "New Text.txt"]);
    assert_eq!(fs::read_to_string(&made[0]).unwrap(), "0");
    // A link that leads nowhere is taken, too.
    symlink("nowhere", d.0.join("x")).unwrap();
    assert_eq!(write_new(&d.0, "x", "").unwrap(), d.0.join("x (2)"));
    assert_eq!(write_new(&d.0, ".hidden", "").unwrap(), d.0.join(".hidden"));
    assert_eq!(write_new(&d.0, ".hidden", "").unwrap(), d.0.join(".hidden (2)"));
    for bad in ["", ".", "..", "a/b", "../a", "a\n"] {
        assert!(write_new(&d.0, bad, "").is_err());
    }
    assert!(write_new(&d.0, &"x".repeat(300), "").is_err() && write_new(&d.0.join("none"), "a", "").is_err());
    let before = d.names();
    for step in [Step::Create, Step::Write, Step::Flush] {
        let stop = &mut |s| if s == step { Err(ErrorKind::StorageFull.into()) } else { Ok(()) };
        assert_eq!(write_new_watched(&d.0, "y", "text", stop).unwrap_err().to_string(), "The disk is full");
    }
    assert_eq!(d.names(), before);
}

#[test]
fn a_megabyte() {
    let d = Folder::new("large");
    let text = "A line of ordinary length, with words — and ünïcode.\n".repeat(20_000);
    let p = d.file("a", &text);
    let t = Instant::now();
    let (mut e, o) = load(&p).unwrap();
    let loaded = t.elapsed();
    e.paste("x");
    let t = Instant::now();
    let copy = e.copy();
    save(&o, &copy.text, false).unwrap();
    println!("load {loaded:?}, save {:?}", t.elapsed());
    assert_eq!(fs::metadata(&p).unwrap().len() as usize, text.len() + 1);
}
