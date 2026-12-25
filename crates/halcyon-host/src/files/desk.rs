//! Work on files that objects wait for. Each piece has a thread of its own, so that a drive that
//! doesn't answer holds up nothing else, and least of all a frame.

use std::path::PathBuf;
use std::sync::mpsc;

use glam::Vec3;

use super::preview::About;
use super::text::{Editor, disk::Origin};

/// What it was for.
#[derive(Debug)]
pub enum After {
    /// What the disk says about the files of an object.
    Facts { object: u32, files: Vec<PathBuf> },
    /// The picture in an audio file.
    Cover { object: u32, path: PathBuf },
    OpenText { object: u32, path: PathBuf, job: u64 },
    SaveText { object: u32 },
    /// A text is written, for the drag with this number.
    Stage { drag: u64 },
    /// What a transient object holds is written; it may become that.
    Write { object: u32, becomes: bool },
    /// The same as a temporary file that comes to be here.
    Loose { at: Vec3 },
    /// Files of an object went into the folder of another one.
    Put { object: u32, moved: bool, dismiss: bool },
    /// The files of a folder went somewhere without it, or back.
    Contents { object: u32, moved: bool, back: bool },
    /// A result went into the folder that its gizmo points to.
    Result { object: u32, gizmo: u32 },
    /// The last results of a gizmo were copied to where it points now.
    Copies { gizmo: u32 },
    Gun(super::gun::Work),
}

pub enum Did {
    Facts(About),
    Cover(Option<(Vec<u8>, (u32, u32))>),
    TextOpened(Result<(Editor, Origin), String>),
    TextSaved(String, Result<Origin, String>),
    /// Where it is, and the names of files that could not be put into it.
    Wrote(Result<(PathBuf, Vec<String>), String>),
    /// The new folder, what was moved into it, and the names of what was not.
    Filled(PathBuf, Vec<(PathBuf, PathBuf)>, Vec<String>),
    /// From where to where; and why not all of them.
    Placed(Vec<(PathBuf, PathBuf)>, Option<String>),
    Gun(super::gun::Done),
}

pub struct Desk {
    tx: mpsc::Sender<(After, Did)>,
    rx: mpsc::Receiver<(After, Did)>,
}

impl Desk {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx }
    }

    pub fn run(&self, after: After, work: impl FnOnce() -> Did + Send + 'static) {
        let tx = self.tx.clone();
        let work = move || drop(tx.send((after, work())));
        if let Err(e) = std::thread::Builder::new().name("file-desk".into()).spawn(work) {
            log::warn!("[files] no thread: {e}");
        }
    }

    pub fn done(&self) -> Vec<(After, Did)> {
        self.rx.try_iter().collect()
    }
}
