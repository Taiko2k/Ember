//! The files of an open folder: which of them are in view, and scrolling. No drawing in here.

use std::ops::Range;
use std::path::PathBuf;

use super::preview::{Entry, Listing};

pub const COLUMNS: usize = 5;
pub const ROWS: usize = 3;
/// The frame is never narrower than this many columns, for its title.
const LEAST: usize = 3;
/// Pictures are read for this many rows above and below those in view, and kept for `KEEP`.
const AHEAD: usize = 2;
const KEEP: usize = 12;

/// The thumbstick moves one row at once, and from here on it scrolls, s; that many rows per
/// second, more the longer it is held.
const HOLD: f32 = 0.3;
const SPEED: f32 = 5.0;
const FASTER: f32 = 7.0;
const FASTEST: f32 = 40.0;
const TAU: f32 = 0.07;

#[derive(Clone, Debug, PartialEq)]
pub enum Picture {
    /// Not read yet.
    None,
    Failed,
    /// Image id and size, px. Drawn from the frame on that `shown` is set.
    Ready { id: String, size: (u32, u32), shown: bool },
}

pub struct File {
    pub entry: Entry,
    pub picture: Picture,
}

pub struct Folder {
    pub files: Vec<File>,
    /// How many there are in all; more than are listed in a huge folder.
    pub total: usize,
    /// It could be read.
    pub readable: bool,
    /// Rows above the first one in view, and where that is going.
    scroll: f32,
    to: f32,
    /// The thumbstick: 1 down, -1 up. Set in each frame that it is pushed.
    pub drive: f32,
    held: f32,
}

impl Folder {
    pub fn new(l: Listing) -> Self {
        let files = l.entries.into_iter().map(|entry| File { entry, picture: Picture::None }).collect();
        Self { files, total: l.total, readable: l.readable, scroll: 0.0, to: 0.0, drive: 0.0, held: 0.0 }
    }

    /// Read again: stays where it was, if it is still that long.
    pub fn stay_at(&mut self, old: &Folder) {
        self.to = old.to.round().clamp(0.0, self.most());
        self.scroll = self.to;
    }

    pub fn columns(&self) -> usize {
        self.files.len().clamp(LEAST, COLUMNS)
    }

    fn all_rows(&self) -> usize {
        self.files.len().div_ceil(self.columns())
    }

    pub fn rows(&self) -> usize {
        self.all_rows().clamp(1, ROWS)
    }

    fn most(&self) -> f32 {
        self.all_rows().saturating_sub(ROWS) as f32
    }

    /// There is more than fits.
    pub fn scrolls(&self) -> bool {
        self.most() > 0.0
    }

    /// In rows, to a hundredth, so that it comes to rest.
    pub fn scroll(&self) -> f32 {
        (self.scroll * 100.0).round() / 100.0
    }

    /// One frame of scrolling. True: a push of the stick moved it.
    pub fn step(&mut self, dt: f32) -> bool {
        let drive = std::mem::take(&mut self.drive);
        let before = self.to;
        let started = drive != 0.0 && self.held == 0.0;
        if started {
            self.to = (self.to + drive.signum()).round();
        } else if drive != 0.0 && self.held > HOLD {
            self.to += drive.signum() * (SPEED + (self.held - HOLD) * FASTER).min(FASTEST) * dt;
        } else if drive == 0.0 {
            self.to = self.to.round();
        }
        self.held = if drive == 0.0 { 0.0 } else { self.held + dt.max(1e-4) };
        self.to = self.to.clamp(0.0, self.most());
        self.scroll = self.to + (self.scroll - self.to) * (-dt / TAU).exp();
        if (self.scroll - self.to).abs() < 0.004 {
            self.scroll = self.to;
        }
        started && self.to != before
    }

    fn span(&self, above: usize, below: usize) -> Range<usize> {
        let first = (self.scroll().floor() as usize).saturating_sub(above);
        let end = self.scroll().ceil() as usize + ROWS + below;
        (first * self.columns()).min(self.files.len())..(end * self.columns()).min(self.files.len())
    }

    /// The files in view, also those of a row that is only partly.
    pub fn visible(&self) -> Range<usize> {
        self.span(0, 0)
    }

    /// The files whose pictures are wanted: those in view first.
    pub fn wanted(&self) -> Vec<(usize, PathBuf)> {
        let seen = self.visible();
        let near = self.span(AHEAD, AHEAD);
        seen.clone()
            .chain(seen.end..near.end)
            .chain(near.start..seen.start)
            .filter(|&i| self.files[i].picture == Picture::None && self.files[i].entry.kind.has_picture())
            .map(|i| (i, self.files[i].entry.path.clone()))
            .collect()
    }

    /// Forgets the pictures that are far away; their image ids.
    pub fn forget(&mut self) -> Vec<String> {
        let keep = self.span(KEEP, KEEP);
        let far = self.files.iter_mut().enumerate().filter(|(i, _)| !keep.contains(i)).map(|(_, f)| f);
        far.filter_map(|f| match std::mem::replace(&mut f.picture, Picture::None) {
            Picture::Ready { id, .. } => Some(id),
            _ => None,
        })
        .collect()
    }

    pub fn pictures(&self) -> impl Iterator<Item = &String> {
        self.files.iter().filter_map(|f| if let Picture::Ready { id, .. } = &f.picture { Some(id) } else { None })
    }

    /// One more picture may be drawn: the first time costs the frame a little.
    pub fn reveal(&mut self) {
        let seen = self.visible();
        if let Some(shown) = self.files[seen].iter_mut().find_map(|f| if let Picture::Ready { shown, .. } = &mut f.picture { Some(shown).filter(|s| !**s) } else { None }) {
            *shown = true;
        }
    }

    /// "38 files"; honest about what is not listed.
    pub fn count(&self) -> String {
        let what = if self.files.iter().any(|f| f.entry.kind == super::look::Kind::Folder) { "item" } else { "file" };
        let s = if self.total == 1 { "" } else { "s" };
        if self.total > self.files.len() { format!("{} of {} {what}s", self.files.len(), self.total) } else { format!("{} {what}{s}", self.total) }
    }

    /// "6 to 20", when there is more than that.
    pub fn range(&self) -> String {
        if !self.scrolls() {
            return String::new();
        }
        let first = self.scroll().round() as usize * self.columns();
        format!("{} to {}", first + 1, (first + ROWS * self.columns()).min(self.files.len()))
    }

    /// Where the scroll bar's handle starts and how long it is, in parts of the bar.
    pub fn bar(&self) -> Option<[f32; 2]> {
        let all = self.all_rows() as f32;
        self.scrolls().then(|| {
            let long = (ROWS as f32 / all).max(0.12);
            [self.scroll() / self.most() * (1.0 - long), long]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::look::Kind;
    use super::*;

    pub fn folder(n: usize) -> Folder {
        let entries = (0..n).map(|i| Entry { path: format!("/nowhere/{i}.png").into(), name: format!("{i}.png"), kind: Kind::Image }).collect();
        Folder::new(Listing { entries, total: n, readable: true })
    }

    fn run(f: &mut Folder, drive: f32, frames: usize) {
        for _ in 0..frames {
            f.drive = drive;
            f.step(1.0 / 90.0);
        }
    }

    #[test]
    fn the_frame_fits_its_files() {
        for (n, columns, rows, scrolls) in [(0, 3, 1, false), (1, 3, 1, false), (4, 4, 1, false), (5, 5, 1, false), (6, 5, 2, false), (15, 5, 3, false), (16, 5, 3, true)] {
            let f = folder(n);
            assert_eq!((f.columns(), f.rows(), f.scrolls(), f.visible()), (columns, rows, scrolls, 0..n.min(15)), "{n}");
        }
    }

    #[test]
    fn a_flick_is_a_row_and_holding_scrolls() {
        let mut f = folder(38);
        assert_eq!(f.range(), "1 to 15");
        run(&mut f, 1.0, 6);
        assert!(f.scroll() > 0.0 && f.scroll() < 1.0, "on its way");
        assert_eq!(f.visible(), 0..20, "both rows that are partly in view");
        run(&mut f, 0.0, 60);
        assert_eq!((f.scroll(), f.range().as_str(), f.visible()), (1.0, "6 to 20", 5..20));
        run(&mut f, 1.0, 180);
        run(&mut f, 0.0, 60);
        assert_eq!((f.scroll(), f.range().as_str()), (5.0, "26 to 38"), "the end");
        assert_eq!(f.bar().map(|b| b[0] + b[1]), Some(1.0));
        run(&mut f, -1.0, 6);
        run(&mut f, 0.0, 60);
        assert_eq!(f.scroll(), 4.0);
    }

    #[test]
    fn a_big_folder_wants_few_pictures_and_says_what_it_leaves_out() {
        let mut f = folder(5000);
        f.total = 8123;
        assert_eq!(f.count(), "5000 of 8123 files");
        assert_eq!(f.wanted().len(), 25);
        run(&mut f, 1.0, 900);
        run(&mut f, 0.0, 60);
        assert!(f.scroll() > 100.0 && f.wanted().len() == 35);
        assert_eq!(f.wanted()[0].0, f.visible().start, "those in view first");
        for i in [0, f.visible().start] {
            f.files[i].picture = Picture::Ready { id: format!("cover:{i}"), size: (1, 1), shown: false };
        }
        assert_eq!(f.forget(), ["cover:0"]);
        f.reveal();
        assert!(matches!(f.files[f.visible().start].picture, Picture::Ready { shown: true, .. }));
        assert_eq!(folder(1).count(), "1 file");
    }
}
