//! Reads a picture for the crop gizmo and writes what that is set to make of it, at full resolution.
//! The original is only read. All of it is for threads. No names or paths are logged.
//!
//! Pixels are written upright and with the picture's colour profile, but without its other data: the
//! time, the camera and above all the place don't go along unnoticed. An exact copy, and a JPEG that
//! is packed as it is, keep everything, as the file does.

use std::fs::{File, Metadata, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read as _, Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use image::codecs::gif::GifDecoder;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngDecoder, PngEncoder};
use image::codecs::webp::{WebPDecoder, WebPEncoder};
use image::metadata::Orientation;
use halcyon_ui::render::Picture;
use image::{AnimationDecoder, DynamicImage, GenericImageView, ImageDecoder, ImageEncoder, ImageError, ImageFormat, ImageReader, Limits};

use super::super::make::{GONE, why};
use super::super::temp::Temp;
use super::area::{Area, Turn};
use super::jxl::Tools;
use super::wish::{Facts, Format, Way, Wish};

/// What can be read, for the object menu.
pub const EXTENSIONS: [&str; 9] = ["png", "jpg", "jpeg", "jpe", "jfif", "webp", "jxl", "gif", "bmp"];

/// Largest file that is read, and most memory for its pixels.
const MAX_FILE: u64 = 512 << 20;
const MAX_MEMORY: u64 = 640 << 20;
/// Longer side of the picture on the gizmo, px.
const SHOWN: u32 = 960;
/// The live result comes from a copy in memory with at most this longer side, px.
const KEPT: u32 = 4096;
/// Longer side of the live result, px: while a handle is pulled, and once it is let go.
const LIVE: [u32; 2] = [768, 1152];
/// The same as of the scaffold for converting images.
const QUALITY: u8 = 92;
/// A file name has at most 255 bytes: room for what is done, a number and the extension.
const STEM: usize = 220;

const TOO_LARGE: &str = "This picture is too large to crop";
const DAMAGED: &str = "This picture is damaged";
const UNKNOWN: &str = "This kind of picture can't be cropped";
const CHANGED: &str = "The picture has changed. Look at it again";
const NOT_WRITTEN: &str = "The result could not be written";

/// Tells whether a path still leads to the same, unchanged file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp([i64; 5]);

impl Stamp {
    fn new(m: &Metadata) -> Self {
        Self([m.dev() as i64, m.ino() as i64, m.size() as i64, m.mtime(), m.mtime_nsec()])
    }

    pub fn of(path: &Path) -> Option<Self> {
        Some(Self::new(&std::fs::metadata(path).ok()?))
    }
}

/// What the work on files needs besides the files.
pub struct Desk<'a> {
    pub temp: &'a Temp,
    pub tools: &'a Tools,
    /// Nobody waits any more.
    pub gone: &'a AtomicBool,
}

impl Desk<'_> {
    fn work(&self) -> Result<Work, String> {
        Ok(Work(self.temp.folder().map_err(|e| why(&e))?, self.temp.clone()))
    }
}

/// A folder for what is needed on the way.
struct Work(PathBuf, Temp);

impl Drop for Work {
    fn drop(&mut self) {
        self.1.discard(std::mem::take(&mut self.0));
    }
}

pub struct Opened {
    pub stamp: Stamp,
    /// As it is seen, px.
    pub size: [u32; 2],
    /// For the gizmo, turned in each way of [`Turn::ALL`]: so nobody has to wait when it is turned.
    pub shown: Vec<Pixels>,
    pub source: Source,
    pub facts: Facts,
}

/// Decoded, for the renderer.
#[derive(Clone)]
pub struct Pixels(pub Arc<Picture>);

impl Pixels {
    fn new(image: DynamicImage) -> Option<Self> {
        let image = image.into_rgba8();
        let (w, h) = image.dimensions();
        Some(Self(Arc::new(Picture::new(w as usize, h as usize, image.into_raw())?)))
    }

    pub fn size(&self) -> (u32, u32) {
        self.0.size().into()
    }
}

impl std::fmt::Debug for Pixels {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Pixels({:?})", self.size())
    }
}

impl PartialEq for Pixels {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// The upright picture in memory, to see at once what a wish makes of it.
pub struct Source {
    /// Of the real picture, px.
    size: [u32; 2],
    /// Each one has half the size of the one before.
    levels: Vec<DynamicImage>,
}

impl Source {
    fn new(image: DynamicImage, size: [u32; 2]) -> Self {
        let mut levels = vec![image];
        while let Some(l) = levels.last().filter(|l| l.width().max(l.height()) > 2 * LIVE[0]) {
            levels.push(l.thumbnail_exact((l.width() / 2).max(1), (l.height() / 2).max(1)));
        }
        Self { size, levels }
    }

    /// What [`cut`] would write, no larger than it is shown. `fine`: nobody pulls at it now.
    pub fn live(&self, wish: &Wish, fine: bool) -> Option<Pixels> {
        let seen = wish.turn.size(self.size);
        let area = wish.part.unwrap_or(Area::all(seen));
        if !area.within(seen) {
            return None;
        }
        let (a, most) = (area.stored(seen, wish.turn), LIVE[usize::from(fine)]);
        let share = |l: &DynamicImage| [f64::from(l.width()) / f64::from(self.size[0]), f64::from(l.height()) / f64::from(self.size[1])];
        // The smallest one that has enough of it.
        let enough = |l: &&DynamicImage| f64::from(a.w) * share(l)[0] >= f64::from(most) || f64::from(a.h) * share(l)[1] >= f64::from(most);
        let level = self.levels.iter().rev().find(enough).unwrap_or(&self.levels[0]);
        let one = |from: u32, long: u32, share: f64, size: u32| {
            let from = ((f64::from(from) * share).round() as u32).min(size - 1);
            (from, ((f64::from(long) * share).round() as u32).clamp(1, size - from))
        };
        let [sx, sy] = share(level);
        let ((x, w), (y, h)) = (one(a.x, a.w, sx, level.width()), one(a.y, a.h, sy, level.height()));
        let part = level.crop_imm(x, y, w, h);
        Pixels::new(finished(smaller(part, most), wish.turn, wish.format))
    }
}

struct Read {
    image: DynamicImage,
    turn: Turn,
    profile: Option<Vec<u8>>,
    moving: bool,
}

fn reason(e: ImageError) -> String {
    match e {
        ImageError::Limits(_) => TOO_LARGE.into(),
        ImageError::IoError(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => DAMAGED.into(),
        ImageError::IoError(e) => why(&e),
        ImageError::Unsupported(_) => UNKNOWN.into(),
        _ => DAMAGED.into(),
    }
}

fn file(path: &Path) -> Result<(BufReader<File>, Stamp), String> {
    // A pipe or device would block forever.
    let meta = std::fs::metadata(path).map_err(|e| why(&e))?;
    if !meta.is_file() {
        return Err("This is not a picture".into());
    }
    if meta.len() > MAX_FILE {
        return Err(TOO_LARGE.into());
    }
    let file = File::open(path).map_err(|e| if e.kind() == std::io::ErrorKind::PermissionDenied { "You may not read this file".into() } else { why(&e) })?;
    let stamp = Stamp::new(&file.metadata().map_err(|e| why(&e))?);
    Ok((BufReader::new(file), stamp))
}

/// By its content, not its name. None: another one that may be read, but isn't written.
fn format(path: &Path) -> Result<Option<Format>, String> {
    let mut head = Vec::new();
    file(path)?.0.take(16).read_to_end(&mut head).map_err(|e| why(&e))?;
    let is = |start: &[u8]| head.starts_with(start);
    Ok(match () {
        () if is(b"\x89PNG\r\n\x1a\n") => Some(Format::Png),
        () if is(b"\xff\xd8\xff") => Some(Format::Jpeg),
        () if is(b"RIFF") && head.get(8..12) == Some(b"WEBP") => Some(Format::WebP),
        () if is(b"\xff\x0a") || is(b"\0\0\0\x0cJXL \r\n\x87\n") => Some(Format::Jxl),
        () => None,
    })
}

fn read(path: &Path, own: Option<Format>, desk: &Desk) -> Result<Read, String> {
    if own != Some(Format::Jxl) {
        return decode(path);
    }
    let work = desk.work()?;
    let decoded = desk.tools.decode(path, &work.0, desk.gone)?;
    // It has turned it already.
    Ok(Read { turn: Turn::NONE, ..decode(&decoded)? })
}

fn decode(path: &Path) -> Result<Read, String> {
    let mut reader = ImageReader::new(file(path)?.0).with_guessed_format().map_err(|e| why(&e))?;
    let format = reader.format().ok_or(UNKNOWN)?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_MEMORY);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(reason)?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 {
        return Err(DAMAGED.into());
    }
    if decoder.total_bytes() > MAX_MEMORY {
        return Err(TOO_LARGE.into());
    }
    // A picture without them, or with broken ones, is still a picture.
    let turn = decoder.orientation().map_or(Turn::NONE, |o| Turn::from_exif(o.to_exif()));
    let profile = decoder.icc_profile().ok().flatten();
    let image = DynamicImage::from_decoder(decoder).map_err(reason)?;
    Ok(Read { image, turn, profile, moving: moves(path, format) })
}

fn moves(path: &Path, format: ImageFormat) -> bool {
    fn many<R: BufRead + Seek>(from: R, format: ImageFormat) -> Option<bool> {
        Some(match format {
            ImageFormat::Png => PngDecoder::new(from).ok()?.is_apng().ok()?,
            ImageFormat::WebP => WebPDecoder::new(from).ok()?.has_animation(),
            ImageFormat::Gif => GifDecoder::new(from).ok()?.into_frames().take(2).filter(Result::is_ok).count() > 1,
            _ => false,
        })
    }
    file(path).ok().and_then(|f| many(f.0, format)).unwrap_or(false)
}

/// Decoders are strangers' code on strangers' files: one that gives up doesn't end the thread.
fn guarded<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| Err(DAMAGED.into()))
}

fn smaller(image: DynamicImage, most: u32) -> DynamicImage {
    if image.width().max(image.height()) > most { image.thumbnail(most, most) } else { image }
}

/// The part that is kept, as it is written.
fn finished(part: DynamicImage, turn: Turn, format: Format) -> DynamicImage {
    let part = turned(part, turn);
    match format {
        Format::Jpeg => opaque(part),
        Format::WebP => eight(part),
        Format::Png | Format::Jxl => part,
    }
}

fn turned(mut image: DynamicImage, turn: Turn) -> DynamicImage {
    if let Some(o) = Orientation::from_exif(turn.exif()) {
        image.apply_orientation(o);
    }
    image
}

/// Something shows through.
fn is_clear(image: &DynamicImage) -> bool {
    match image {
        DynamicImage::ImageLumaA8(i) => i.pixels().any(|p| p.0[1] < u8::MAX),
        DynamicImage::ImageRgba8(i) => i.pixels().any(|p| p.0[3] < u8::MAX),
        DynamicImage::ImageLumaA16(i) => i.pixels().any(|p| p.0[1] < u16::MAX),
        DynamicImage::ImageRgba16(i) => i.pixels().any(|p| p.0[3] < u16::MAX),
        _ => false,
    }
}

pub fn open(path: &Path, desk: &Desk) -> Result<Opened, String> {
    guarded(|| {
        let stamp = file(path)?.1;
        let own = format(path)?;
        let r = read(path, own, desk)?;
        let (w, h) = r.image.dimensions();
        let clear = is_clear(&r.image);
        let kept = smaller(r.image, KEPT);
        let kept = turned(if clear { kept.into_rgba8().into() } else { kept.into_rgb8().into() }, r.turn);
        let small = if w.max(h) > SHOWN { kept.thumbnail(SHOWN, SHOWN) } else { kept.clone() };
        let shown = Turn::ALL.into_iter().map(|t| Pixels::new(turned(small.clone(), t))).collect::<Option<_>>().ok_or(DAMAGED)?;
        let size = r.turn.size([w, h]);
        let own = own.filter(|f| *f != Format::Jxl || desk.tools.can_write());
        Ok(Opened { stamp, size, shown, source: Source::new(kept, size), facts: Facts { own, clear, moving: r.moving } })
    })
}

/// "photo.jpg" becomes "photo crop.jpg".
fn name(path: &Path, suffix: &str, extension: &str) -> String {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let mut stem = stem.strip_suffix(suffix).unwrap_or(&stem);
    while stem.len() > STEM {
        stem = &stem[..stem.char_indices().next_back().map_or(0, |c| c.0)];
    }
    format!("{stem}{suffix}.{extension}")
}

/// What the file will be called that a wish makes of this one.
pub fn result_name(path: &Path, wish: &Wish) -> String {
    name(path, wish.suffix(), &extension(path, wish.format))
}

/// The extension it has, if that is one of the format, else the usual one.
fn extension(path: &Path, format: Format) -> String {
    let own = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    if format.extensions().contains(&own.to_lowercase().as_str()) { own } else { format.extensions()[0].into() }
}

/// The profile says what the numbers of a pixel mean; one for ink doesn't fit pixels of light.
fn fits(profile: &[u8], image: &DynamicImage) -> bool {
    profile.get(16..20) == Some(if image.color().has_color() { b"RGB " } else { b"GRAY" })
}

/// In numbers of 8 bits, for the formats that have no others.
fn eight(image: DynamicImage) -> DynamicImage {
    let color = image.color();
    match (color.has_color(), color.has_alpha()) {
        (true, true) => image.into_rgba8().into(),
        (true, false) => image.into_rgb8().into(),
        (false, true) => image.into_luma_alpha8().into(),
        (false, false) => image.into_luma8().into(),
    }
}

/// On white.
fn opaque(image: DynamicImage) -> DynamicImage {
    let over = |v: u8, a: u8| ((u32::from(v) * u32::from(a) + 255 * (255 - u32::from(a)) + 127) / 255) as u8;
    match eight(image) {
        DynamicImage::ImageRgba8(mut i) => {
            i.pixels_mut().for_each(|p| p.0 = [over(p.0[0], p.0[3]), over(p.0[1], p.0[3]), over(p.0[2], p.0[3]), 255]);
            DynamicImage::from(i).into_rgb8().into()
        }
        DynamicImage::ImageLumaA8(mut i) => {
            i.pixels_mut().for_each(|p| p.0 = [over(p.0[0], p.0[1]), 255]);
            DynamicImage::from(i).into_luma8().into()
        }
        other => other,
    }
}

fn encode(image: &DynamicImage, format: Format, profile: Option<Vec<u8>>, to: &mut impl Write) -> Result<(), ImageError> {
    fn with<E: ImageEncoder>(mut e: E, image: &DynamicImage, profile: Option<Vec<u8>>) -> Result<(), ImageError> {
        if let Some(p) = profile.filter(|p| fits(p, image)) {
            // A format that can't hold one goes without.
            let _ = e.set_icc_profile(p);
        }
        image.write_with_encoder(e)
    }
    match format {
        Format::Jpeg => with(JpegEncoder::new_with_quality(to, QUALITY), image, profile),
        Format::WebP => with(WebPEncoder::new_lossless(to), image, profile),
        Format::Png => with(PngEncoder::new(to), image, profile),
        // On its way to the program.
        Format::Jxl => with(PngEncoder::new_with_quality(to, CompressionType::Fast, FilterType::Sub), image, profile),
    }
}

fn write(image: &DynamicImage, format: Format, profile: Option<Vec<u8>>, to: &Path) -> Result<(), String> {
    let mut out = BufWriter::new(OpenOptions::new().write(true).create_new(true).open(to).map_err(|e| why(&e))?);
    encode(image, format, profile, &mut out).map_err(|e| if let ImageError::IoError(e) = e { why(&e) } else { NOT_WRITTEN.into() })?;
    out.flush().map_err(|e| why(&e))
}

/// Carries out the wish; a new temporary file. `stamp`: the picture that it was made for.
/// Returns the file, and what the user should know.
pub fn cut(path: &Path, stamp: Stamp, wish: &Wish, desk: &Desk) -> Result<(PathBuf, String), String> {
    let unchanged = || if file(path)?.1 == stamp { Ok(()) } else { Err(CHANGED.to_owned()) };
    unchanged()?;
    let own = format(path)?;
    let work = desk.work()?;
    let named = || Ok::<_, String>(desk.temp.folder().map_err(|e| why(&e))?.join(name(path, wish.suffix(), &extension(path, wish.format))));
    let place = |made: PathBuf| {
        let to = named()?;
        std::fs::rename(made, &to).map_err(|e| why(&e))?;
        Ok::<_, String>(to)
    };
    let mut note = "";
    match wish.way(own) {
        Way::Copy => {
            let made = work.0.join("copy");
            let mut out = OpenOptions::new().write(true).create_new(true).open(&made).map_err(|e| why(&e))?;
            std::io::copy(&mut file(path)?.0, &mut out).map_err(|e| why(&e))?;
            // Not half of the old one and half of a new one.
            unchanged()?;
            return Ok((place(made)?, String::new()));
        }
        Way::Pack => match desk.tools.pack(path, &work.0, desk.gone)? {
            Some(made) => return Ok((place(made)?, String::new())),
            None => note = "This JPEG couldn't be kept exactly. It was compressed again",
        },
        Way::Unpack => {
            if let Some(made) = desk.tools.unpack(path, &work.0, desk.gone)? {
                return Ok((place(made)?, String::new()));
            }
        }
        Way::Pixels => {}
    }
    let (image, profile) = guarded(|| {
        let Read { image, turn, profile, .. } = read(path, own, desk)?;
        let turn = turn.then(wish.turn);
        let (w, h) = image.dimensions();
        let size = turn.size([w, h]);
        let area = wish.part.unwrap_or(Area::all(size));
        if !area.within(size) {
            return Err(CHANGED.into());
        }
        let a = area.stored(size, turn);
        let part = if area == Area::all(size) { image } else { image.crop_imm(a.x, a.y, a.w, a.h) };
        Ok((finished(part, turn, wish.format), profile))
    })?;
    let most = match wish.format {
        Format::Jpeg => 65_535,
        Format::WebP => 16_383,
        Format::Png | Format::Jxl => u32::MAX,
    };
    if image.width().max(image.height()) > most {
        return Err(format!("This is too large for {}", wish.format.label()));
    }
    let made = work.0.join("made");
    // What is gone now is not the picture.
    guarded(|| write(&image, wish.format, profile, &made)).map_err(|e| if e == GONE || e == DAMAGED { NOT_WRITTEN.into() } else { e })?;
    drop(image);
    // Half of a result never gets a name.
    let made = if wish.format == Format::Jxl { desk.tools.encode(&made, &work.0, desk.gone)? } else { made };
    Ok((place(made)?, note.into()))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use image::{Luma, Rgb, RgbImage, Rgba, RgbaImage};

    pub struct Place(pub PathBuf, pub Temp);

    impl Place {
        pub fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("halcyon-crop-{name}-test-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir.clone(), Temp::spawn(dir.join("cache")))
        }

        pub fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let p = self.0.join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        }

        fn desk<T>(&self, tools: &Tools, work: impl FnOnce(&Desk) -> T) -> T {
            work(&Desk { temp: &self.1, tools, gone: &AtomicBool::new(false) })
        }

        fn open(&self, path: &Path) -> Result<Opened, String> {
            self.desk(&Tools::installed(), |d| open(path, d))
        }

        fn make(&self, path: &Path, wish: Wish) -> Result<(PathBuf, String), String> {
            self.desk(&Tools::installed(), |d| cut(path, Stamp::of(path).unwrap(), &wish, d))
        }

        /// A part, in the format it has, else PNG.
        fn cut(&self, path: &Path, area: Area) -> Result<(PathBuf, String), String> {
            let own = format(path).unwrap().unwrap_or(Format::Png);
            self.make(path, Wish { part: Some(area), turn: Turn::NONE, format: own })
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub fn png(image: &DynamicImage) -> Vec<u8> {
        let mut out = Vec::new();
        image.write_with_encoder(PngEncoder::new(&mut out)).unwrap();
        out
    }

    /// An opaque one.
    fn seen_as(p: &Pixels) -> RgbImage {
        let (w, h) = p.size();
        DynamicImage::from(RgbaImage::from_raw(w, h, p.0.rgba().to_vec()).unwrap()).into_rgb8()
    }

    /// Each pixel tells where it is, and how clear.
    fn marked(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| Rgba([x as u8, y as u8, 77, (x * 5 + y * 3) as u8]))
    }

    /// A JPEG that a camera held sideways would write: `seen` is how it looks upright.
    fn camera(seen: &RgbImage, orientation: u8) -> Vec<u8> {
        // Back to how it is stored: the turn the other way.
        let mut stored = DynamicImage::ImageRgb8(seen.clone());
        stored = turned(stored, Turn::from_exif(orientation).back());
        let mut out = Vec::new();
        let mut e = JpegEncoder::new_with_quality(&mut out, 100);
        let exif = [&b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0"[..], &[orientation], &[0; 6]].concat();
        e.set_exif_metadata(exif).unwrap();
        stored.write_with_encoder(e).unwrap();
        out
    }

    #[test]
    fn a_png_keeps_every_pixel_and_its_transparency() {
        let t = Place::new("alpha");
        let all = marked(40, 30);
        let path = t.write("a photo.png", &png(&all.clone().into()));
        let (out, note) = t.cut(&path, Area { x: 7, y: 5, w: 20, h: 11 }).unwrap();
        assert_eq!((out.file_name().unwrap().to_str().unwrap(), note.as_str()), ("a photo crop.png", ""));
        assert!(t.1.holds(&out));
        let got = image::open(&out).unwrap();
        assert_eq!(got.color(), image::ColorType::Rgba8);
        let got = got.into_rgba8();
        assert_eq!(got.dimensions(), (20, 11));
        assert!(got.enumerate_pixels().all(|(x, y, p)| p == all.get_pixel(x + 7, y + 5)));
        assert_eq!(image::open(&path).unwrap().into_rgba8(), all, "the original is as it was");
        // Deeper colours stay, too.
        let deep = image::ImageBuffer::<Luma<u16>, _>::from_fn(20, 20, |x, y| Luma([(x * 3000 + y) as u16]));
        let path = t.write("deep.png", &png(&deep.clone().into()));
        let got = image::open(t.cut(&path, Area { x: 2, y: 3, w: 9, h: 8 }).unwrap().0).unwrap();
        assert_eq!(got.color(), image::ColorType::L16);
        assert_eq!(got.into_luma16().get_pixel(1, 1), deep.get_pixel(3, 4));
    }

    #[test]
    fn a_turned_jpeg_is_cut_as_it_is_seen_and_comes_out_upright() {
        let t = Place::new("turned");
        // Four plain quarters, in the blocks of a JPEG, so that little is lost.
        let color = |x: u32, y: u32| match (x >= 48, y >= 32) {
            (false, false) => [250, 10, 10],
            (true, false) => [10, 250, 10],
            (false, true) => [10, 10, 250],
            (true, true) => [250, 250, 10],
        };
        let seen = RgbImage::from_fn(96, 64, |x, y| Rgb(color(x, y)));
        for o in 1..=8 {
            let path = t.write(&format!("turned{o}.JPG"), &camera(&seen, o));
            let shown = t.open(&path).unwrap();
            assert_eq!((shown.size, shown.shown[0].size()), ([96, 64], (96, 64)), "{o}");
            let area = Area { x: 40, y: 16, w: 32, h: 40 };
            let (out, _) = t.cut(&path, area).unwrap();
            assert_eq!(out.file_name().unwrap().to_str().unwrap(), format!("turned{o} crop.JPG"));
            let mut d = ImageReader::open(&out).unwrap().with_guessed_format().unwrap().into_decoder().unwrap();
            assert_eq!(d.orientation().unwrap(), Orientation::NoTransforms, "it is not turned twice");
            let got = DynamicImage::from_decoder(d).unwrap().into_rgb8();
            assert_eq!(got.dimensions(), (32, 40), "{o}");
            let preview = seen_as(&shown.shown[0]);
            for (x, y) in [(2, 2), (29, 2), (2, 37), (29, 37)] {
                let want = color(x + 40, y + 16);
                for p in [got.get_pixel(x, y), preview.get_pixel(x + 40, y + 16)] {
                    assert!(p.0.iter().zip(want).all(|(a, b)| a.abs_diff(b) < 14), "{o} at {x},{y}: {p:?}, not {want:?}");
                }
            }
        }
    }

    #[test]
    fn formats_that_are_not_written_become_png_and_moving_ones_are_known() {
        let t = Place::new("formats");
        let frame = |c: u8| image::Frame::new(RgbaImage::from_pixel(20, 20, Rgba([c, 0, 0, 255])));
        let mut gif = Vec::new();
        image::codecs::gif::GifEncoder::new(&mut gif).encode_frames([frame(255), frame(0)]).unwrap();
        let gif = t.write("wave.gif", &gif);
        assert!(t.open(&gif).unwrap().facts.moving);
        let (out, note) = t.cut(&gif, Area { x: 0, y: 0, w: 9, h: 9 }).unwrap();
        assert_eq!((out.file_name().unwrap().to_str().unwrap(), note.as_str()), ("wave crop.png", ""));
        assert_eq!(image::open(&out).unwrap().into_rgba8().get_pixel(3, 3).0, [255, 0, 0, 255], "the first one");

        let mut webp = Vec::new();
        DynamicImage::from(marked(20, 20)).write_with_encoder(WebPEncoder::new_lossless(&mut webp)).unwrap();
        let webp = t.write("w.webp", &webp);
        assert!(!t.open(&webp).unwrap().facts.moving);
        let out = t.cut(&webp, Area { x: 4, y: 4, w: 9, h: 9 }).unwrap().0;
        assert_eq!(out.extension().unwrap(), "webp");
        assert_eq!(image::open(&out).unwrap().into_rgba8().get_pixel(1, 1), marked(20, 20).get_pixel(5, 5));
        // By what it is, not by what it is called.
        let wrong = t.write("wrong.jpg", &png(&marked(20, 20).into()));
        assert_eq!(t.cut(&wrong, Area { x: 0, y: 0, w: 9, h: 9 }).unwrap().0.file_name().unwrap(), "wrong crop.png");
    }

    #[test]
    fn the_colour_profile_stays_if_it_fits() {
        let t = Place::new("profile");
        let of = |kind: &[u8; 4]| [&[0; 16][..], kind, &[7; 200]].concat();
        for (kind, stays) in [(b"RGB ", true), (b"CMYK", false)] {
            let mut bytes = Vec::new();
            let mut e = PngEncoder::new(&mut bytes);
            e.set_icc_profile(of(kind)).unwrap();
            DynamicImage::from(marked(20, 20)).write_with_encoder(e).unwrap();
            let out = t.cut(&t.write("p.png", &bytes), Area { x: 0, y: 0, w: 9, h: 9 }).unwrap().0;
            let got = ImageReader::open(out).unwrap().into_decoder().unwrap().icc_profile().unwrap();
            assert_eq!(got, stays.then(|| of(kind)));
        }
    }

    #[test]
    fn what_cannot_be_cropped_says_why_and_leaves_nothing_behind() {
        let t = Place::new("bad");
        let why = |p: &Path| t.open(p).err().unwrap();
        assert_eq!(why(&t.0.join("missing.png")), GONE);
        assert_eq!(why(&t.0), "This is not a picture");
        assert_eq!(why(&t.write("text.png", b"hello")), UNKNOWN);
        let good = png(&marked(64, 64).into());
        assert_eq!(why(&t.write("half.png", &good[..good.len() / 2])), DAMAGED);
        // It claims to be 60000 px a side.
        let mut huge = good[..good.len()].to_vec();
        huge[16..24].copy_from_slice(&[0, 0, 0xEA, 0x60, 0, 0, 0xEA, 0x60]);
        let crc = crc(&huge[12..29]);
        huge[29..33].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(why(&t.write("huge.png", &huge)), TOO_LARGE);

        // Another picture is there now.
        let path = t.write("a.png", &good);
        let stamp = Stamp::of(&path).unwrap();
        t.write("a.png", &png(&marked(64, 65).into()));
        let all = Wish { part: Some(Area::all([64, 64])), turn: Turn::NONE, format: Format::Png };
        let again = || t.desk(&Tools::installed(), |d| cut(&path, stamp, &all, d)).unwrap_err();
        assert_eq!(again(), CHANGED);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(again(), GONE);
        assert!(!t.0.join("cache").exists(), "nothing was begun");
    }

    /// Of a PNG chunk.
    fn crc(data: &[u8]) -> u32 {
        !data.iter().fold(!0, |c, b| (0..8).fold(c ^ u32::from(*b), |c, _| if c & 1 == 1 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 }))
    }

    #[test]
    fn names_say_that_it_is_a_crop_once_and_are_not_too_long() {
        assert_eq!(name(Path::new("/a/photo.of.me.png"), " crop", "png"), "photo.of.me crop.png");
        assert_eq!(name(Path::new("/a/photo crop.png"), " crop", "png"), "photo crop.png");
        let long = name(Path::new(&format!("/a/{}.png", "ü".repeat(125))), " crop", "png");
        assert!(long.len() < 240 && long.starts_with("üü") && long.ends_with("ü crop.png"));
    }

    fn wish(turn: Turn, format: Format) -> Wish {
        Wish { part: None, turn, format }
    }

    /// What a result looks like, also of a JXL.
    fn look(t: &Place, path: &Path) -> DynamicImage {
        let r = t.desk(&Tools::installed(), |d| read(path, format(path).unwrap(), d)).unwrap();
        assert_eq!(r.turn, Turn::NONE);
        r.image
    }

    #[test]
    fn with_nothing_to_do_it_is_the_same_file() {
        let t = Place::new("copy");
        let plain = RgbImage::from_fn(64, 48, |x, y| Rgb([x as u8, y as u8, 9]));
        for (name, bytes, format) in [("a.png", png(&marked(20, 20).into()), Format::Png), ("side.jpeg", camera(&plain, 6), Format::Jpeg)] {
            let path = t.write(name, &bytes);
            let (out, note) = t.make(&path, wish(Turn::NONE, format)).unwrap();
            assert_eq!((std::fs::read(&out).unwrap(), out.file_name().unwrap().to_str().unwrap(), note.as_str()), (bytes, name, ""));
            assert!(out != path && t.1.holds(&out));
        }
    }

    #[test]
    fn each_format_is_written_and_read_again() {
        let t = Place::new("each");
        let all = marked(60, 40);
        let path = t.write("photo.png", &png(&all.clone().into()));
        assert!(t.open(&path).unwrap().facts.clear);
        let area = Area { x: 10, y: 5, w: 30, h: 20 };
        for f in Format::ALL {
            if f == Format::Jxl && !(Tools::installed().can_write() && t.desk(&Tools::installed(), |d| d.tools.need("djxl").is_ok())) {
                eprintln!("skipped: no cjxl and djxl");
                continue;
            }
            let (out, _) = t.make(&path, Wish { part: Some(area), ..wish(Turn::RIGHT, f) }).unwrap();
            assert_eq!(out.file_name().unwrap().to_str().unwrap(), format!("photo crop.{}", f.extensions()[0]));
            assert_eq!(format(&out).unwrap(), Some(f));
            let got = look(&t, &out);
            assert_eq!((got.dimensions(), got.color().has_alpha()), ((30, 20), f != Format::Jpeg), "{f:?}");
            let want = turned(all.clone().into(), Turn::RIGHT).crop_imm(area.x, area.y, area.w, area.h);
            if f == Format::Png || f == Format::WebP {
                assert_eq!(got.into_rgba8(), want.into_rgba8());
            } else if f == Format::Jxl {
                let off = got.into_rgba8().pixels().zip(want.into_rgba8().pixels()).map(|(a, b)| a.0[3].abs_diff(b.0[3])).max();
                assert!(off <= Some(2), "it is as clear as before: {off:?}");
            }
        }
        // JPEG: what is clear is white, not black.
        let clear = t.write("clear.png", &png(&RgbaImage::from_pixel(16, 16, Rgba([0, 0, 0, 0])).into()));
        let out = t.make(&clear, wish(Turn::NONE, Format::Jpeg)).unwrap().0;
        assert_eq!(out.file_name().unwrap(), "clear.jpg");
        assert!(image::open(out).unwrap().into_rgb8().pixels().all(|p| p.0.iter().all(|v| *v > 252)));
    }

    #[test]
    fn a_jpeg_goes_into_a_jxl_and_comes_out_the_same() {
        let t = Place::new("pack");
        if !Tools::installed().can_write() || t.desk(&Tools::installed(), |d| d.tools.need("djxl").is_err()) {
            return eprintln!("skipped: no cjxl and djxl");
        }
        let seen = RgbImage::from_fn(96, 64, |x, y| Rgb([(x * 2) as u8, (y * 3) as u8, 40]));
        let bytes = camera(&seen, 6);
        let path = t.write("photo.jpg", &bytes);
        let (jxl, note) = t.make(&path, wish(Turn::NONE, Format::Jxl)).unwrap();
        assert_eq!((jxl.file_name().unwrap().to_str().unwrap(), note.as_str()), ("photo.jxl", ""));
        let opened = t.open(&jxl).unwrap();
        assert_eq!((opened.size, opened.facts.own), ([96, 64], Some(Format::Jxl)), "upright, and turned only once");
        let back = t.make(&jxl, wish(Turn::NONE, Format::Jpeg)).unwrap().0;
        assert_eq!(std::fs::read(back).unwrap(), bytes);
        // One that was never a JPEG becomes one of its pixels.
        let other = t.write("other.png", &png(&DynamicImage::from(seen)));
        let other = t.make(&other, wish(Turn::NONE, Format::Jxl)).unwrap().0;
        let out = t.make(&other, wish(Turn::NONE, Format::Jpeg)).unwrap().0;
        assert_eq!(image::open(out).unwrap().dimensions(), (96, 64));
    }

    #[test]
    fn turning_adds_to_what_the_camera_did() {
        let t = Place::new("both");
        let seen = RgbImage::from_fn(96, 64, |x, _| Rgb(if x < 48 { [250, 10, 10] } else { [10, 10, 250] }));
        for o in 1..=8 {
            let path = t.write(&format!("p{o}.jpg"), &camera(&seen, o));
            let out = t.make(&path, wish(Turn::RIGHT, Format::Png)).unwrap().0;
            assert_eq!(out.file_name().unwrap().to_str().unwrap(), format!("p{o} rotated.png"));
            let got = image::open(out).unwrap().into_rgb8();
            assert_eq!(got.dimensions(), (64, 96));
            // A quarter to the right: what was left is above.
            assert!(got.get_pixel(30, 10).0[0] > 200 && got.get_pixel(30, 85).0[2] > 200, "{o}");
            let shown = t.open(&path).unwrap().shown;
            let one = seen_as(&shown[usize::from(Turn::RIGHT.exif()) - 1]);
            assert!(one.dimensions() == (64, 96) && one.get_pixel(30, 10).0[0] > 200, "the gizmo shows the same");
        }
    }

    #[test]
    fn the_live_result_is_the_same_as_the_written_one() {
        let t = Place::new("live-same");
        let path = t.write("photo.png", &png(&RgbaImage::from_fn(60, 40, |x, y| Rgba([x as u8 * 3, y as u8 * 4, 77, 250 - x as u8])).into()));
        let source = t.open(&path).unwrap().source;
        let near = |a: &Pixels, b: &Pixels, off: u8| a.size() == b.size() && a.0.rgba().iter().zip(b.0.rgba()).all(|(a, b)| a.abs_diff(*b) <= off);
        // Every way to turn and flip it.
        for turn in Turn::ALL {
            let seen = turn.size([60, 40]);
            for part in [None, Some(Area { x: 3, y: 7, w: seen[0] - 11, h: seen[1] - 13 })] {
                for (format, off) in [(Format::Png, 0), (Format::WebP, 0), (Format::Jpeg, 9)] {
                    if part.is_none() && turn == Turn::NONE && format == Format::Png {
                        continue;
                    }
                    let wish = Wish { part, turn, format };
                    let written = Pixels::new(look(&t, &t.make(&path, wish).unwrap().0)).unwrap();
                    assert!(near(&source.live(&wish, false).unwrap(), &written, off), "{wish:?}");
                }
            }
        }
        assert!(source.live(&Wish { part: Some(Area::all([60, 41])), turn: Turn::NONE, format: Format::Png }, true).is_none());
    }

    #[test]
    fn the_live_result_of_a_large_picture_is_small_but_not_blurred() {
        // Larger than the copy in memory: four quarters, and one bright column.
        let (w, h) = (6000, 3000);
        let color = |x: u32, y: u32| if x == 1000 { Rgb([255; 3]) } else { Rgb([(x * 2 / w) as u8 * 200, (y * 2 / h) as u8 * 200, 40]) };
        let t = Place::new("live-large");
        let path = t.write("large.png", &png(&RgbImage::from_fn(w, h, color).into()));
        let source = t.open(&path).unwrap().source;
        assert!(source.levels[0].width() == KEPT && source.levels.last().unwrap().width() <= 2 * LIVE[0]);
        let wish = |part| Wish { part: Some(part), turn: Turn::RIGHT, format: Format::Png };
        // All of it, turned to the right: what was below is left.
        let all = source.live(&wish(Area::all([h, w])), false).unwrap();
        assert_eq!(all.size(), (LIVE[0] / 2, LIVE[0]));
        let px = |p: &Pixels, x: u32, y: u32| p.0.rgba()[((y * p.size().0 + x) * 4) as usize..][..3].to_vec();
        assert_eq!([px(&all, 5, 5), px(&all, 380, 5), px(&all, 5, 760)], [[0, 200, 40], [0, 0, 40], [200, 200, 40]]);
        // A small part comes from the largest copy.
        let part = source.live(&wish(Area { x: 100, y: 700, w: 300, h: 600 }), true).unwrap();
        assert_eq!(part.size(), (205, 410));
        assert!((0..410).any(|y| px(&part, 9, y)[2] > 120), "the column can still be seen");
    }

    #[test]
    fn without_the_encoder_there_is_no_jxl_and_nothing_else_instead() {
        let t = Place::new("missing");
        let path = t.write("a.png", &png(&marked(20, 20).into()));
        let no = Tools::none();
        assert!(!no.can_write());
        let tried = t.desk(&no, |d| cut(&path, Stamp::of(&path).unwrap(), &wish(Turn::NONE, Format::Jxl), d));
        assert_eq!(tried.unwrap_err(), "JXL needs cjxl, which is not installed");
        let jxl = t.write("a.jxl", b"\xff\x0a rest");
        assert_eq!(t.desk(&no, |d| open(&jxl, d)).err().unwrap(), "JXL needs djxl, which is not installed");
        if t.desk(&Tools::installed(), |d| d.tools.need("djxl").is_ok()) {
            assert_eq!(t.open(&jxl).err().unwrap(), DAMAGED);
        }
    }
}
