mod common;

use std::fs::{File, create_dir_all, write};
use std::os::unix::fs::symlink;
use std::path::Path;
use std::time::{Duration, SystemTime};

use common::Place;
use underworld_scaffold::{KEEP_UNUSED, TempStore};

fn age(path: &Path, days: u64) {
    File::open(path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(days * 86400)).unwrap();
}

#[test]
fn deletes_only_what_is_old_and_its_own() {
    let place = Place::new();
    let store = TempStore::new(&place.0.join("temp")).unwrap();
    let root = store.root();
    let outside = place.0.join("outside");
    create_dir_all(outside.join("a")).unwrap();
    write(outside.join("a/precious"), "").unwrap();
    for name in ["old", "new", "old-with-new", "old-used"] {
        create_dir_all(root.join("s").join(name)).unwrap();
        write(root.join("s").join(name).join("file"), "").unwrap();
    }
    symlink(&outside, root.join("s/old/link")).unwrap();
    for path in ["s/old/file", "s/old", "s/old-with-new", "s/old-used/file", "s/old-used"] {
        age(&root.join(path), 8);
    }
    age(&outside.join("a/precious"), 100);
    age(&outside.join("a"), 100);
    age(&outside, 100);
    // Links in place of a scaffold's folder and of an entry.
    symlink(&outside, root.join("linked")).unwrap();
    symlink(&outside, root.join("s/link")).unwrap();
    store.used(&root.join("s/old-used/file")).unwrap();
    // The link inside is new, which would keep "old"; make it as old as the rest.
    std::process::Command::new("touch").args(["-h", "-d", "8 days ago"]).arg(root.join("s/old/link")).status().unwrap();
    age(&root.join("s/old"), 8);

    let done = store.clean_up(KEEP_UNUSED).unwrap();
    assert_eq!((done.deleted, done.failed), (1, 0));
    assert!(!root.join("s/old").exists());
    assert!(root.join("s/new").exists() && root.join("s/old-with-new").exists() && root.join("s/old-used").exists());

    // Everything goes, but only the links themselves and nothing behind them.
    store.clean_up(Duration::ZERO).unwrap();
    assert_eq!(std::fs::read_dir(root.join("s")).unwrap().count(), 0);
    assert!(outside.join("a/precious").exists());
}

#[test]
fn use_outside_the_store_does_nothing() {
    let place = Place::new();
    let store = TempStore::new(&place.0.join("temp")).unwrap();
    let file = place.0.join("file");
    write(&file, "").unwrap();
    age(&file, 8);
    let before = file.metadata().unwrap().modified().unwrap();
    store.used(&file).unwrap();
    store.used(&store.root().join("../file")).unwrap();
    assert_eq!(file.metadata().unwrap().modified().unwrap(), before);
}

#[test]
fn refuses_a_folder_with_other_things() {
    let place = Place::new();
    write(place.0.join("file"), "").unwrap();
    assert!(TempStore::new(&place.0).is_err());
    TempStore::new(&place.0.join("temp")).unwrap();
    TempStore::new(&place.0.join("temp")).unwrap();
}
