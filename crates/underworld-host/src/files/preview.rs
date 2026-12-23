//! What a file object shows of its file: name, size, kind and a picture. Pictures come from the
//! desktop's thumbnail cache or are decoded here (PNG and JPEG), on a thread of their own. They
//! stay in memory; names and paths are never logged.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, mpsc};

use super::look::Kind;
use crate::media::cover;

/// Longest side of the picture on an object, and of the full picture, px.
const SMALL: usize = 384;
const FULL: usize = 960;
const ENTRY: usize = 192;
/// So many files of a folder are listed.
const MAX_ENTRIES: usize = 5000;
/// Largest picture file that is read, and its longest side.
const MAX_BYTES: u64 = 64 << 20;
const MAX_SIDE: usize = 10_000;

/// What an object says about its files.
#[derive(Clone, Debug, PartialEq)]
pub struct About {
    pub kind: Kind,
    /// "PNG", "Folder", "3 files".
    pub label: String,
    pub name: String,
    pub size: String,
}

pub(super) fn extension(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

pub(super) fn human(bytes: u64) -> String {
    let (mut v, mut unit) = (bytes as f64, "bytes");
    for next in ["kB", "MB", "GB", "TB"] {
        if v < 1000.0 {
            break;
        }
        v /= 1000.0;
        unit = next;
    }
    if unit == "bytes" || v >= 100.0 { format!("{v:.0} {unit}") } else { format!("{v:.1} {unit}") }
}

/// What the names tell. `was`: what is known about them already, as from another name.
pub fn at_first(files: &[PathBuf], was: Option<&About>) -> About {
    let folder = files.len() == 1 && was.is_some_and(|w| w.kind == Kind::Folder);
    let mut about = tell(files, folder, None);
    if let Some(w) = was.filter(|_| files.len() == 1) {
        about.size = w.size.clone();
    }
    about
}

/// Looks at the disk, which may take its time: not for a frame loop.
pub fn about(files: &[PathBuf]) -> About {
    let meta = files.first().and_then(|f| std::fs::metadata(f).ok());
    tell(files, meta.as_ref().is_some_and(|m| m.is_dir()), meta.filter(|m| m.is_file()).map(|m| m.len()))
}

fn tell(files: &[PathBuf], folder: bool, bytes: Option<u64>) -> About {
    let Some(first) = files.first() else { return About { kind: Kind::Document, label: "File".into(), name: String::new(), size: String::new() } };
    let name = first.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into());
    let ext = extension(first);
    let kind = if folder { Kind::Folder } else { Kind::of(&ext) };
    if files.len() > 1 {
        return About { kind, label: format!("{} files", files.len()), name, size: format!("and {} more", files.len() - 1) };
    }
    let label = match ext.to_uppercase() {
        _ if folder => "Folder".into(),
        e if (1..=5).contains(&e.chars().count()) => e,
        _ => "File".into(),
    };
    About { kind, label, name, size: bytes.map(human).unwrap_or_default() }
}

/// What to read for an object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Small,
    Full,
    /// The small picture of the file at this place in the folder.
    Entry(usize),
    /// The files in the folder.
    List,
}

pub enum Found {
    Picture { png: Vec<u8>, size: (u32, u32) },
    /// No picture can be made of it.
    Nothing,
    List(Listing),
}

/// What is in a folder.
#[derive(Debug, PartialEq)]
pub struct Listing {
    pub entries: Vec<Entry>,
    /// Also those beyond [`MAX_ENTRIES`].
    pub total: usize,
    pub readable: bool,
}

/// A file in a folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub kind: Kind,
}

/// The files and folders in a folder, without hidden ones: folders first, then by name.
fn list(folder: &Path, most: usize) -> Listing {
    let Ok(dir) = std::fs::read_dir(folder) else { return Listing { entries: Vec::new(), total: 0, readable: false } };
    let mut names = dir.flatten().map(|e| (e.path(), e.file_name().to_string_lossy().into_owned())).filter(|e| !e.1.starts_with('.'));
    let mut entries: Vec<Entry> = names
        .by_ref()
        .take(most)
        .map(|(path, name)| {
            let kind = if path.is_dir() { Kind::Folder } else { Kind::of(&extension(&path)) };
            Entry { path, name, kind }
        })
        .collect();
    let total = entries.len() + names.count();
    entries.sort_by_cached_key(|e| (e.kind != Kind::Folder, e.name.to_lowercase()));
    Listing { entries, total, readable: true }
}

type Jobs = (Mutex<Option<VecDeque<(u32, PathBuf, What)>>>, Condvar);

/// The thread that reads pictures.
pub struct Loader {
    /// `None` ends the thread.
    jobs: Arc<Jobs>,
    rx: mpsc::Receiver<(u32, PathBuf, What, Found)>,
}

impl Loader {
    pub fn spawn() -> Self {
        let jobs: Arc<Jobs> = Arc::new((Mutex::new(Some(VecDeque::new())), Condvar::new()));
        let (done, rx) = mpsc::channel();
        let queue = jobs.clone();
        let _ = std::thread::Builder::new().name("file-previews".into()).spawn(move || {
            loop {
                let (object, path, what) = {
                    let mut q = queue.0.lock().unwrap();
                    loop {
                        match q.as_mut().map(VecDeque::pop_front) {
                            None => return,
                            Some(Some(job)) => break job,
                            Some(None) => q = queue.1.wait(q).unwrap(),
                        }
                    }
                };
                let found = match what {
                    What::List => Found::List(list(&path, MAX_ENTRIES)),
                    _ => load(&path, what).map_or(Found::Nothing, |(png, size)| Found::Picture { png, size }),
                };
                if done.send((object, path, what, found)).is_err() {
                    return;
                }
            }
        });
        Self { jobs, rx }
    }

    /// Before the pictures of files in folders.
    pub fn ask(&self, object: u32, path: &Path, what: What) {
        if let Some(q) = self.jobs.0.lock().unwrap().as_mut() {
            let at = q.iter().position(|j| matches!(j.2, What::Entry(_))).unwrap_or(q.len());
            q.insert(at, (object, path.into(), what));
        }
        self.jobs.1.notify_one();
    }

    /// The small pictures of these files, before all else, in place of others that this object still
    /// waits for.
    pub fn only(&self, object: u32, files: impl DoubleEndedIterator<Item = PathBuf>) {
        if let Some(q) = self.jobs.0.lock().unwrap().as_mut() {
            q.retain(|j| j.0 != object);
            files.rev().for_each(|path| q.push_front((object, path, What::Small)));
        }
        self.jobs.1.notify_one();
    }

    /// The pictures a folder wants now, in this order, in place of those it wanted before.
    pub fn want(&self, object: u32, entries: Vec<(usize, PathBuf)>) {
        if let Some(q) = self.jobs.0.lock().unwrap().as_mut() {
            q.retain(|j| j.0 != object || !matches!(j.2, What::Entry(_)));
            q.extend(entries.into_iter().map(|(i, path)| (object, path, What::Entry(i))));
        }
        self.jobs.1.notify_one();
    }

    /// Nothing that was asked for an object is wanted any more.
    pub fn forget(&self, object: u32) {
        if let Some(q) = self.jobs.0.lock().unwrap().as_mut() {
            q.retain(|j| j.0 != object);
        }
    }

    pub fn ready(&self) -> impl Iterator<Item = (u32, PathBuf, What, Found)> + '_ {
        self.rx.try_iter()
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        *self.jobs.0.lock().unwrap() = None;
        self.jobs.1.notify_one();
    }
}

type Pixels = (usize, usize, Vec<u8>);

fn load(path: &Path, what: What) -> Option<(Vec<u8>, (u32, u32))> {
    let own = || matches!(extension(path).as_str(), "png" | "jpg" | "jpeg" | "jpe" | "jfif").then(|| decode_file(path)).flatten();
    let (w, h, px) = if what == What::Full { own().or_else(|| thumbnail(path)) } else { thumbnail(path).or_else(own) }?;
    let (w, h, px) = shrink(w, h, px, match what {
        What::Full => FULL,
        What::Entry(_) => ENTRY,
        _ => SMALL,
    });
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    enc.write_header().ok()?.write_image_data(&px).ok()?;
    Some((out, (w as u32, h as u32)))
}

fn decode_file(path: &Path) -> Option<Pixels> {
    let meta = std::fs::metadata(path).ok()?;
    // A pipe or device would block forever.
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let (w, h, px) = cover::decode(&bytes, MAX_SIDE)?;
    Some(turn(w, h, px, orientation(&bytes)))
}

/// The desktop's own thumbnail of a file, if it is not older than the file
/// (freedesktop.org Thumbnail Managing Standard).
fn thumbnail(path: &Path) -> Option<Pixels> {
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))?;
    let name = format!("{}.png", md5_hex(underworld_dnd::uri(path).as_bytes()));
    let changed = std::fs::metadata(path).ok()?.modified().ok()?;
    ["x-large", "large", "xx-large", "normal"].iter().find_map(|size| {
        let thumb = cache.join("thumbnails").join(size).join(&name);
        let made = std::fs::metadata(&thumb).ok()?.modified().ok()?;
        (made >= changed).then(|| decode_file(&thumb)).flatten()
    })
}

/// Makes the longer side at most `max` px; each pixel is the average of those it covers.
fn shrink(w: usize, h: usize, px: Vec<u8>, max: usize) -> Pixels {
    let long = w.max(h);
    if long <= max {
        return (w, h, px);
    }
    let (nw, nh) = ((w * max / long).max(1), (h * max / long).max(1));
    let mut out = Vec::with_capacity(nw * nh * 4);
    for y in 0..nh {
        let ys = y * h / nh..((y + 1) * h / nh).max(y * h / nh + 1);
        for x in 0..nw {
            let xs = x * w / nw..((x + 1) * w / nw).max(x * w / nw + 1);
            let mut sum = [0u32; 4];
            for sy in ys.clone() {
                for p in px[(sy * w + xs.start) * 4..(sy * w + xs.end) * 4].chunks_exact(4) {
                    for (s, v) in sum.iter_mut().zip(p) {
                        *s += *v as u32;
                    }
                }
            }
            let n = (xs.len() * ys.len()) as u32;
            out.extend(sum.map(|s| (s / n) as u8));
        }
    }
    (nw, nh, out)
}

/// The EXIF orientation of a JPEG (1 = upright): cameras store how the picture has to be turned.
fn orientation(jpeg: &[u8]) -> u16 {
    fn find(b: &[u8]) -> Option<u16> {
        let mut at = 2;
        // Segments: FF, marker, length (2 bytes, includes itself), data.
        while b.get(..2)? == [0xFF, 0xD8] && *b.get(at)? == 0xFF {
            let (marker, len) = (*b.get(at + 1)?, u16::from_be_bytes([*b.get(at + 2)?, *b.get(at + 3)?]) as usize);
            let data = b.get(at + 4..at + 2 + len)?;
            if let (0xE1, Some(tiff)) = (marker, data.strip_prefix(b"Exif\0\0")) {
                let little = tiff.starts_with(b"II");
                let u16_at = |i: usize| tiff.get(i..i + 2).map(|v| if little { u16::from_le_bytes([v[0], v[1]]) } else { u16::from_be_bytes([v[0], v[1]]) });
                let ifd = tiff.get(4..8).map(|v| if little { u32::from_le_bytes(v.try_into().unwrap()) } else { u32::from_be_bytes(v.try_into().unwrap()) })? as usize;
                return (0..u16_at(ifd)? as usize).map(|i| ifd + 2 + i * 12).find(|e| u16_at(*e) == Some(0x0112)).and_then(|e| u16_at(e + 8));
            }
            if marker == 0xDA {
                return None;
            }
            at += 2 + len;
        }
        None
    }
    find(jpeg).filter(|o| (1..=8).contains(o)).unwrap_or(1)
}

fn turn(w: usize, h: usize, px: Vec<u8>, orientation: u16) -> Pixels {
    if orientation == 1 {
        return (w, h, px);
    }
    let (nw, nh) = if orientation >= 5 { (h, w) } else { (w, h) };
    let mut out = Vec::with_capacity(px.len());
    for y in 0..nh {
        for x in 0..nw {
            let (sx, sy) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            let at = (sy * w + sx) * 4;
            out.extend_from_slice(&px[at..at + 4]);
        }
    }
    (nw, nh, out)
}

/// MD5 (RFC 1321): only names the files of the thumbnail cache.
fn md5_hex(data: &[u8]) -> String {
    const TURNS: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
    let mut state = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend((data.len() as u64 * 8).to_le_bytes());
    for block in msg.chunks_exact(64) {
        let word = |i: usize| u32::from_le_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let k = (((i + 1) as f64).sin().abs() * 4294967296.0) as u32;
            let sum = a.wrapping_add(f).wrapping_add(k).wrapping_add(word(g));
            (a, d, c, b) = (d, c, b, b.wrapping_add(sum.rotate_left(TURNS[i / 16][i % 4])));
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d]) {
            *s = s.wrapping_add(v);
        }
    }
    state.iter().flat_map(|s| s.to_le_bytes()).map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_of_the_rfc() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"message digest"), "f96b697d7cb7938d525a2f31aaf161d0");
        assert_eq!(md5_hex(&b"1234567890".repeat(8)), "57edf4a22be3c955ac49da2e2107b67a");
    }

    #[test]
    fn names_and_sizes() {
        let of = |p: &[&str]| about(&p.iter().map(PathBuf::from).collect::<Vec<_>>());
        let one = of(&["/nowhere/Ridge.PNG"]);
        assert_eq!((one.label.as_str(), one.name.as_str(), one.kind), ("PNG", "Ridge.PNG", Kind::Image));
        assert_eq!(of(&["/nowhere/README"]).label, "File");
        assert_eq!(of(&["/nowhere/a.verylongext"]).label, "File");
        let many = of(&["/nowhere/a.txt", "/nowhere/b.txt", "/nowhere/c.txt"]);
        assert_eq!((many.label.as_str(), many.size.as_str()), ("3 files", "and 2 more"));
        assert_eq!(about(&[std::env::temp_dir()]).label, "Folder");
        assert_eq!([human(12), human(8_140_000), human(812_000_000)], ["12 bytes", "8.1 MB", "812 MB"]);
    }

    #[test]
    fn a_folder_lists_folders_first_and_no_hidden_files() {
        let dir = std::env::temp_dir().join(format!("underworld-list-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("zoo")).unwrap();
        for f in ["b.png", "A.txt", ".hidden"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        let found = list(&dir, 9);
        let few = list(&dir, 2);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((few.entries.len(), few.total, found.total), (2, 3, 3), "it says that there are more");
        assert_eq!(found.entries.iter().map(|e| (e.name.as_str(), e.kind)).collect::<Vec<_>>(), [("zoo", Kind::Folder), ("A.txt", Kind::Document), ("b.png", Kind::Image)]);
        assert!(!list(&dir, 9).readable);
    }

    #[test]
    fn shrinking_averages_and_keeps_the_shape() {
        let px: Vec<u8> = (0..8).flat_map(|i| [if i % 2 == 0 { 0 } else { 200 }, 0, 0, 255]).collect();
        assert_eq!(shrink(4, 2, px.clone(), 2), (2, 1, vec![100, 0, 0, 255, 100, 0, 0, 255]));
        assert_eq!(shrink(4, 2, px.clone(), 4), (4, 2, px));
    }

    #[test]
    fn camera_pictures_are_turned_upright() {
        // 2x1: red, green. Orientation 6: turn a quarter clockwise, so red is on top.
        let px = vec![255, 0, 0, 255, 0, 255, 0, 255];
        assert_eq!(turn(2, 1, px.clone(), 6), (1, 2, px.clone()));
        assert_eq!(turn(2, 1, px.clone(), 8), (1, 2, vec![0, 255, 0, 255, 255, 0, 0, 255]));
        let exif = [&b"\xFF\xD8\xFF\xE1\x00\x22Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0"[..], &[0; 4], b"\xFF\xDA\0\x02"].concat();
        assert_eq!(orientation(&exif), 6);
        assert_eq!(orientation(b"\xFF\xD8\xFF\xDA\0\x02"), 1);
        assert_eq!(orientation(b"\x89PNG"), 1);
    }
}
