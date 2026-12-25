//! What the user points at while they speak to the local agent: a description, and a picture if
//! there is one. The frame thread only says what it is ([`Subject`]) or hands over the pixels;
//! reading, shrinking and encoding happen on a thread. Nothing of it is written to a file, and
//! it is never made for the cloud agents.

use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use image::{DynamicImage, ImageFormat, RgbImage, imageops::FilterType};

/// The longer side of a picture for the model, px: small text in a window can still be read.
const LONGEST: u32 = 1600;
const LONGEST_TEXT: usize = 12_000;
const LARGEST_FILE: u64 = 100 << 20;
const MOST_NAMES: usize = 150;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen {
    pub text: String,
    /// A PNG in base64.
    pub picture: Option<String>,
}

impl Seen {
    pub fn nothing() -> Self {
        Self::only("Nothing that you can see. No picture is attached.")
    }

    fn only(text: impl Into<String>) -> Self {
        Self { text: text.into(), picture: None }
    }
}

/// Filled in by a thread, waited for by the agent's worker.
#[derive(Default)]
pub struct Sight(Mutex<Option<Seen>>, Condvar);

impl std::fmt::Debug for Sight {
    /// Not what is in it.
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Sight")
    }
}

impl Sight {
    pub fn set(&self, seen: Seen) {
        if let Ok(mut s) = self.0.lock() {
            *s = Some(seen);
        }
        self.1.notify_all();
    }

    pub fn wait(&self, longest: Duration) -> Seen {
        let Ok(s) = self.0.lock() else { return Seen::nothing() };
        self.1.wait_timeout_while(s, longest, |s| s.is_none()).ok().and_then(|mut s| s.0.take()).unwrap_or_else(Seen::nothing)
    }
}

/// Something among the file objects.
#[derive(Clone, Debug, PartialEq)]
pub enum Subject {
    Files(Vec<PathBuf>),
    /// Only in memory: its name and what it says.
    Text(String, String),
    /// A folder in memory, with the files that go into it.
    Folder(String, Vec<PathBuf>),
    Gizmo(String),
    /// In the file manager: the folder it shows, and the file, folder or place under the laser.
    Page { folder: PathBuf, item: Option<PathBuf> },
}

/// Looks at a file object, on a thread.
pub fn look(subject: Subject, into: Arc<Sight>) {
    std::thread::spawn(move || into.set(describe(&subject)));
}

fn name(p: &Path) -> String {
    p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

fn names(all: &[PathBuf]) -> String {
    let mut s = all.iter().take(MOST_NAMES).map(|p| name(p)).collect::<Vec<_>>().join("\n");
    if all.len() > MOST_NAMES {
        s.push_str(&format!("\nand {} more", all.len() - MOST_NAMES));
    }
    s
}

fn describe(s: &Subject) -> Seen {
    match s {
        // With its path: the tools want one.
        Subject::Files(f) if f.len() == 1 => {
            let seen = file(&f[0]);
            Seen { text: format!("On the disk at {}: {}", f[0].display(), seen.text), ..seen }
        }
        Subject::Files(f) => Seen::only(format!("{} files. Only their names are known:\n{}", f.len(), names(f))),
        Subject::Text(n, t) => Seen::only(format!("The text \"{n}\", which says:\n{}", cut(t))),
        Subject::Folder(n, f) => Seen::only(format!("The folder \"{n}\", not saved yet, with {} files. Only their names are known:\n{}", f.len(), names(f))),
        Subject::Page { folder, item: None } => {
            let seen = file(folder);
            Seen::only(format!("The file manager, which shows the folder {}. The laser is on no file. {}", folder.display(), seen.text))
        }
        Subject::Page { folder, item: Some(item) } => {
            let seen = file(item);
            let mut text = format!("In the file manager, which shows the folder {}: {}", folder.display(), seen.text);
            // "This folder" is the one on show, though the laser is on a file in it.
            if item.is_file() && seen.text.len() < LONGEST_TEXT / 2 {
                text.push_str(&format!("\nIt is in that folder. {}", file(folder).text));
            }
            Seen { text, ..seen }
        }
        Subject::Gizmo(n) => Seen::only(format!("A tool of Halcyon called \"{n}\". No picture of it is attached.")),
    }
}

fn file(p: &Path) -> Seen {
    let n = name(p);
    let Ok(m) = p.metadata() else { return Seen::only(format!("The file \"{n}\", which can't be read.")) };
    if m.is_dir() {
        let mut all: Vec<PathBuf> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| !name(p).starts_with('.')).take(10_000).collect();
        all.sort();
        let folders = all.iter().filter(|p| p.is_dir()).count();
        let list = all.iter().take(MOST_NAMES).map(|p| if p.is_dir() { format!("{}/", name(p)) } else { name(p) }).collect::<Vec<_>>().join("\n");
        let more = if all.len() > MOST_NAMES { format!("\nand {} more", all.len() - MOST_NAMES) } else { String::new() };
        return Seen::only(format!("The folder \"{n}\" with {folders} folders and {} files. Only their names are known; those of folders end in /:\n{list}{more}", all.len() - folders));
    }
    let unread = || Seen::only(format!("The file \"{n}\", {} bytes. You can't see what is in it.", m.len()));
    if !m.is_file() || m.len() > LARGEST_FILE {
        return unread();
    }
    if let Some(picture) = image::ImageReader::open(p).ok().and_then(|r| r.with_guessed_format().ok()).filter(|r| r.format().is_some()).and_then(|r| r.decode().ok()) {
        let (w, h) = (picture.width(), picture.height());
        return Seen { text: format!("The picture \"{n}\", {w} x {h} px. It is attached."), picture: encode(picture) };
    }
    let mut start = Vec::new();
    // Four bytes at most for each letter.
    if std::fs::File::open(p).and_then(|f| f.take(LONGEST_TEXT as u64 * 4 + 4).read_to_end(&mut start)).is_err() || start.contains(&0) {
        return unread();
    }
    let text = match std::str::from_utf8(&start) {
        Ok(t) => t,
        // The last letter may be cut in two.
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&start[..e.valid_up_to()]).unwrap_or_default(),
        Err(_) => return unread(),
    };
    Seen::only(format!("The file \"{n}\", which says:\n{}", cut(text)))
}

/// A file that nobody points at, for a model that asked for it.
pub fn text_of(p: &Path) -> String {
    let seen = file(p);
    if seen.picture.is_some() { format!("The picture \"{}\". You only see it if the user points at it.", name(p)) } else { seen.text }
}

fn cut(t: &str) -> String {
    match t.char_indices().nth(LONGEST_TEXT) {
        Some((i, _)) => format!("{}\n[It goes on, but you can't see the rest.]", &t[..i]),
        None => t.to_string(),
    }
}

/// A window's pixels as they came off the graphics card.
pub struct Pixels<'a> {
    /// Four bytes each, in rows without gaps.
    pub bytes: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub bgr: bool,
    /// The window in it: x, y, width, height.
    pub rect: [f32; 4],
}

/// `at`: where in the window the laser is, 0 to 1.
pub fn window(title: Option<&str>, at: (f32, f32), p: &Pixels) -> Seen {
    let title = title.unwrap_or("without a title");
    let (x0, y0) = ((p.rect[0].max(0.0) as u32).min(p.width), (p.rect[1].max(0.0) as u32).min(p.height));
    let (w, h) = ((p.rect[2].round() as u32).min(p.width - x0), (p.rect[3].round() as u32).min(p.height - y0));
    if w == 0 || h == 0 || p.bytes.len() < p.width as usize * p.height as usize * 4 {
        return hidden(Some(title));
    }
    // Rows are copied first: this memory is slow to read byte by byte.
    let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
    let mut row = vec![0; w as usize * 4];
    for y in y0..y0 + h {
        let from = (y as usize * p.width as usize + x0 as usize) * 4;
        row.copy_from_slice(&p.bytes[from..from + w as usize * 4]);
        for px in row.chunks_exact(4) {
            rgb.extend_from_slice(&if p.bgr { [px[2], px[1], px[0]] } else { [px[0], px[1], px[2]] });
        }
    }
    let picture = RgbImage::from_raw(w, h, rgb).and_then(|i| encode(DynamicImage::ImageRgb8(i)));
    let pct = |v: f32| (v.clamp(0.0, 1.0) * 100.0).round();
    Seen { text: format!("The window \"{title}\". Its picture is attached. The laser is on the spot {} % from its left edge and {} % from its top edge.", pct(at.0), pct(at.1)), picture }
}

/// The page in that window, once it is read.
pub fn with_page(mut seen: Seen, page: Option<super::page::Page>) -> Seen {
    if let Some(p) = page {
        seen.text.push_str(&format!("\nIt shows the web page {}", p.address));
        if let Some(t) = p.text.filter(|t| !t.is_empty()) {
            seen.text.push_str(&format!(", which says, with what is scrolled out of view:\n{t}"));
        }
    }
    seen
}

pub fn hidden(title: Option<&str>) -> Seen {
    Seen::only(format!("The window \"{}\". There is no picture of it.", title.unwrap_or("without a title")))
}

fn encode(i: DynamicImage) -> Option<String> {
    let i = if i.width().max(i.height()) > LONGEST { i.resize(LONGEST, LONGEST, FilterType::Triangle) } else { i };
    let mut png = Cursor::new(Vec::new());
    i.to_rgb8().write_to(&mut png, ImageFormat::Png).ok()?;
    Some(base64(png.get_ref()))
}

fn base64(b: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i <= c.len() { LETTERS[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_is_the_usual_one() {
        assert_eq!(["", "f", "fo", "foo", "foob"].map(|s| base64(s.as_bytes())), ["", "Zg==", "Zm8=", "Zm9v", "Zm9vYg=="]);
    }

    #[test]
    fn files_folders_and_texts_are_told_apart() {
        let d = std::env::temp_dir().join(format!("halcyon-sight-{}", std::process::id()));
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("a.txt"), "Grüße").unwrap();
        std::fs::write(d.join("b.bin"), [1, 0, 2]).unwrap();
        std::fs::write(d.join(".hidden"), "x").unwrap();
        RgbImage::from_pixel(3200, 100, image::Rgb([9, 8, 7])).save(d.join("c.png")).unwrap();
        let one = |n: &str| describe(&Subject::Files(vec![d.join(n)]));
        assert!(one("a.txt").text.ends_with("Grüße") && one("a.txt").picture.is_none());
        assert!(one("b.bin").text.contains("can't see"));
        assert!(one("gone").text.contains("can't be read"));
        let c = one("c.png");
        assert!(c.text.contains("3200 x 100") && c.picture.is_some_and(|p| p.starts_with("iVBOR")));
        let all = describe(&Subject::Files(vec![d.clone()])).text;
        assert!(all.contains(&format!("at {}: The folder", d.display())), "{all}");
        assert!(all.contains("1 folders and 3 files") && all.contains("a.txt\nb.bin\nc.png\nsub/") && !all.contains(".hidden"), "{all}");
        // In the file manager: the folder, or what the laser is on in it.
        let page = |item: Option<&str>| describe(&Subject::Page { folder: d.clone(), item: item.map(|n| d.join(n)) });
        let shown = d.display().to_string();
        assert!(page(None).text.contains(&shown) && page(None).text.contains("c.png\nsub/"), "{}", page(None).text);
        assert!(page(Some("a.txt")).text.contains(&shown) && page(Some("a.txt")).text.contains("Grüße\nIt is in that folder. The folder"));
        assert!(page(Some("a.txt")).text.ends_with("c.png\nsub/") && !page(Some("sub")).text.contains("a.txt"));
        assert!(page(Some("c.png")).picture.is_some());
        std::fs::remove_dir_all(d).unwrap();
        assert!(cut(&"ä".repeat(LONGEST_TEXT + 1)).contains("goes on"));
    }

    #[test]
    fn only_the_window_is_cut_out() {
        // 4 x 2 px, the window is the right half; blue comes first.
        let bytes: Vec<u8> = (0..8).flat_map(|i| if i % 4 >= 2 { [1, 2, 3, 255] } else { [90, 90, 90, 255] }).collect();
        let s = window(Some("Editor"), (0.5, 0.25), &Pixels { bytes: &bytes, width: 4, height: 2, bgr: true, rect: [2.0, 0.0, 2.0, 2.0] });
        assert!(s.text.contains("\"Editor\"") && s.text.contains("50 %") && s.text.contains("25 %"), "{}", s.text);
        let whole = encode(DynamicImage::ImageRgb8(RgbImage::from_pixel(2, 2, image::Rgb([3, 2, 1]))));
        assert_eq!(s.picture, whole);
        assert_eq!(window(None, (0.0, 0.0), &Pixels { bytes: &[], width: 4, height: 2, bgr: false, rect: [0.0, 0.0, 4.0, 2.0] }).picture, None);
    }

    #[test]
    fn one_waits_until_it_is_there() {
        let s = Arc::new(Sight::default());
        assert_eq!(s.wait(Duration::from_millis(5)), Seen::nothing());
        look(Subject::Gizmo("Cropper".into()), s.clone());
        assert!(s.wait(Duration::from_secs(5)).text.contains("Cropper"));
    }
}
