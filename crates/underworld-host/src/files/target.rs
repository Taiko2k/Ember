//! Which folder a place in a window stands for ([`underworld_dnd::locate`]), without holding up a frame:
//! the probe is made, followed and removed on a thread.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use underworld_dnd::locate::{Probe, Refused, tidy};

enum News {
    /// There is a folder to drop.
    Made(PathBuf),
    Answer(Result<PathBuf, &'static str>),
}

/// Dropping it ends the search.
pub struct Target {
    tell: mpsc::Sender<bool>,
    news: mpsc::Receiver<News>,
}

#[derive(Debug, PartialEq)]
pub enum Step {
    Wait,
    Made(PathBuf),
    /// It is this folder, or why not.
    Found(Result<PathBuf, &'static str>),
}

fn reason(r: Refused) -> &'static str {
    match r {
        Refused::NotTaken => "This window takes no files there",
        Refused::NoAnswer => "This window did nothing with it",
        Refused::Trash => "That is the trash",
        Refused::NotFound => "Underworld can't tell which folder that is",
    }
}

impl Target {
    /// `home`: a folder of Underworld's own.
    pub fn new(home: PathBuf) -> Self {
        let ((tell, told), (tx, news)) = (mpsc::channel(), mpsc::channel());
        let work = move || {
            let Ok(mut probe) = Probe::new(&home) else {
                let _ = tx.send(News::Answer(Err("Underworld can't make a folder to look with")));
                return;
            };
            let _ = tx.send(News::Made(probe.path().into()));
            // Else it was given up: the probe removes its folder.
            let Ok(dropped) = told.recv() else { return };
            probe.ended(dropped);
            loop {
                if let Some(a) = probe.poll() {
                    let _ = tx.send(News::Answer(a.map_err(reason)));
                    return;
                }
                if !matches!(told.recv_timeout(Duration::from_millis(15)), Err(mpsc::RecvTimeoutError::Timeout)) {
                    return;
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name("drop-target".into()).spawn(work) {
            log::warn!("[files] no thread to look for a folder: {e}");
        }
        Self { tell, news }
    }

    /// Its drag is over.
    pub fn ended(&self, dropped: bool) {
        let _ = self.tell.send(dropped);
    }

    pub fn step(&self) -> Step {
        match self.news.try_recv() {
            Ok(News::Made(p)) => Step::Made(p),
            Ok(News::Answer(a)) => Step::Found(a),
            Err(mpsc::TryRecvError::Empty) => Step::Wait,
            Err(mpsc::TryRecvError::Disconnected) => Step::Found(Err("Underworld can't look for the folder")),
        }
    }
}

/// Removes what an earlier run left behind.
pub fn tidy_later(home: PathBuf) {
    let _ = std::thread::Builder::new().name("drop-target".into()).spawn(move || tidy(Path::new(&home)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_finds_the_folder_and_leaves_nothing() {
        let dir = std::env::temp_dir().join(format!("underworld-target-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("to")).unwrap();
        let wait = |t: &Target| {
            let end = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                match t.step() {
                    Step::Wait if std::time::Instant::now() < end => std::thread::sleep(Duration::from_millis(2)),
                    s => return s,
                }
            }
        };
        let made = |t: &Target| if let Step::Made(p) = wait(t) { p } else { panic!() };
        let t = Target::new(dir.join("home"));
        let p = made(&t);
        t.ended(true);
        std::fs::rename(&p, dir.join("to").join(p.file_name().unwrap())).unwrap();
        assert_eq!(wait(&t), Step::Found(Ok(dir.join("to"))));
        let t = Target::new(dir.join("home"));
        made(&t);
        t.ended(false);
        assert_eq!(wait(&t), Step::Found(Err(reason(Refused::NotTaken))));
        let t = Target::new(dir.join("home"));
        let p = made(&t);
        drop(t);
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while p.exists() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(50));
        let left = |d: &str| std::fs::read_dir(dir.join(d)).unwrap().count();
        assert_eq!((left("to"), left("home")), (0, 0));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
