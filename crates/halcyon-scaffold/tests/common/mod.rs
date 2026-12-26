#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use halcyon_scaffold::{Event, Folders, Root, Runner, TempStore, find};

/// A folder that is deleted at the end of the test.
pub struct Place(pub PathBuf);

impl Place {
    pub fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!("halcyon-scaffold-test-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    /// Writes a scaffold that isn't a program, only a manifest.
    pub fn manifest(&self, root: &str, folder: &str, text: &str) -> PathBuf {
        let folder = self.0.join(root).join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("scaffold.toml"), text).unwrap();
        folder
    }

    /// A runner with the fake scaffold, called `fake`, in the given mode.
    pub fn runner(&self, mode: &str) -> Runner {
        let folder = self.manifest("scaffolds", "fake", &FAKE.replace("MODE", mode));
        std::fs::write(folder.join("fake.py"), include_str!("fake.py")).unwrap();
        let found = find(&[Root { path: self.0.join("scaffolds"), builtin: true }], |_| true);
        assert!(found.problems.is_empty(), "{:?}", found.problems);
        let folders = Folders { temp: TempStore::new(&self.0.join("temp")).unwrap(), data: self.0.join("data") };
        Runner::new(found.scaffolds, folders).unwrap()
    }

    pub fn data(&self) -> PathBuf {
        self.0.join("data/fake")
    }

    /// Folders of jobs that are still there.
    pub fn job_folders(&self) -> usize {
        std::fs::read_dir(self.0.join("temp/fake")).map_or(0, Iterator::count)
    }

    /// What the fake scaffold was told, without the first message of each start.
    pub fn told(&self) -> Vec<serde_json::Value> {
        let log = std::fs::read_to_string(self.data().join("log")).unwrap_or_default();
        log.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    /// Process ids that the fake scaffold noted.
    pub fn pids(&self) -> Vec<i32> {
        let text = std::fs::read_to_string(self.data().join("pids")).unwrap_or_default();
        text.lines().map(|l| l.parse().unwrap()).collect()
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const FAKE: &str = r#"
id = "fake"
name = "Fake"
protocol = 1
run = ["python3", "fake.py", "MODE"]

[[menu]]
id = "ok"
label = "Do it"
kinds = ["image"]

[[gizmo]]
id = "printer"
label = "Printer"
run = "Print"
[[gizmo.input]]
id = "home"
label = "Home"
type = "folder"
[[gizmo.input]]
id = "model"
label = "Model"
type = "choice"
extensions = ["safetensors"]
[[gizmo.input]]
id = "prompt"
label = "Prompt"
type = "text"
extensions = ["txt"]
[[gizmo.menu]]
id = "open"
label = "Open folder"
[[gizmo.menu]]
id = "page"
label = "Open page"
"#;

/// Waits for an event that `pick` takes; others are skipped.
pub fn wait<T>(runner: &Runner, limit: f32, mut pick: impl FnMut(&Event) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs_f32(limit);
    let mut seen = Vec::new();
    while Instant::now() < end {
        match runner.poll() {
            Some(event) => match pick(&event) {
                Some(found) => return found,
                None => seen.push(event),
            },
            None => std::thread::sleep(Duration::from_millis(3)),
        }
    }
    panic!("nothing in {limit} s, only {seen:#?}");
}

/// All events until nothing happens for a while.
pub fn drain(runner: &Runner, quiet: f32) -> Vec<Event> {
    let quiet = Duration::from_secs_f32(quiet);
    let (mut events, mut last) = (Vec::new(), Instant::now());
    while last.elapsed() < quiet {
        match runner.poll() {
            Some(event) => {
                events.push(event);
                last = Instant::now();
            }
            None => std::thread::sleep(Duration::from_millis(3)),
        }
    }
    events
}

pub fn alive(pid: i32) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    stat.rsplit_once(") ").is_some_and(|(_, rest)| !rest.starts_with(['Z', 'X']))
}

pub fn eventually(limit: f32, test: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs_f32(limit);
    while Instant::now() < end {
        if test() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

pub fn png() -> Vec<PathBuf> {
    vec![Path::new("/some/where/a.png").into()]
}
