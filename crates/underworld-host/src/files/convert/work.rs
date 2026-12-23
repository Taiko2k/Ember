//! The work itself, each on a thread that may wait: finding out what ffmpeg has and what a file is,
//! a picture of it, and a whole conversion.

use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::super::temp::Temp;
use super::facts::Facts;
use super::plan::{self, CONTAINERS, INPUT, PARTIAL};
use super::program::{Run, Stop, Trouble};
use super::settings::{Can, Format, Settings};

/// So much stays free on the disk, bytes.
pub const RESERVE: u64 = 500 << 20;
/// Longer side of the picture on the gizmo, px.
const PICTURE: u32 = 480;
const TRIES: usize = 4;
const FULL: &str = "Not enough space on the disk";

/// All that a conversion needs besides the video.
#[derive(Clone)]
pub struct Shop {
    pub can: Can,
    pub temp: Temp,
    pub threads: usize,
    pub reserve: u64,
}

/// Some of the processor: a headset needs the rest.
pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get() / 4).clamp(1, 4)
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| (*p).to_owned()).collect()
}

fn ask(program: &str, args: &[String], input: Option<&File>, stop: &Stop, seconds: u64) -> Result<super::program::Said, Trouble> {
    Run { program, args, input, folder: Path::new("/"), stop, limit: Some(Duration::from_secs(seconds)), most: 8 << 20 }.go(None, &mut || Ok(()))
}

/// None: there is no ffmpeg.
pub fn able() -> Option<Can> {
    let list = |what: &str| ask("ffmpeg", &strings(&["-nostdin", "-hide_banner", what]), None, &Stop::default(), 20).ok().filter(|s| s.well).map(|s| String::from_utf8_lossy(&s.out).into_owned());
    // Both come in one package, but one may be missing all the same.
    ask("ffprobe", &strings(&["-version"]), None, &Stop::default(), 20).ok()?;
    Some(Can::new(&list("-encoders")?, &list("-filters")?))
}

/// Opened once, it is the same video under any name.
pub fn open(path: &Path) -> Result<File, Trouble> {
    use std::os::unix::fs::OpenOptionsExt;
    // A pipe would wait for its other side.
    let file = fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path).map_err(|_| Trouble::say("The video can't be opened"))?;
    if file.metadata().is_ok_and(|m| m.is_file()) { Ok(file) } else { Err(Trouble::say("This is no video file")) }
}

pub fn look(file: &File, stop: &Stop) -> Result<Facts, Trouble> {
    let bytes = file.metadata().map_or(0, |m| m.len());
    let args = strings(&["-v", "error", "-protocol_whitelist", "file", "-format_whitelist", CONTAINERS, "-show_format", "-show_streams", "-of", "json", "-i", INPUT]);
    let said = ask("ffprobe", &args, Some(file), stop, 30)?;
    let mut facts = Facts::read(&String::from_utf8_lossy(&said.out), bytes).ok_or_else(|| Trouble::say("This video can't be read"))?;
    if facts.seconds.is_none() {
        facts.seconds = measure(file, stop)?;
    }
    Ok(facts)
}

/// A recording that was cut off doesn't say how long it is: all of it is read, not decoded.
fn measure(file: &File, stop: &Stop) -> Result<Option<f64>, Trouble> {
    let args = [plan::source(1), strings(&["-map", "0", "-c", "copy", "-f", "null", "-"])].concat();
    let said = ask("ffmpeg", &args, Some(file), stop, 120)?;
    Ok(String::from_utf8_lossy(&said.out).lines().filter_map(plan::done).last().filter(|s| *s > 0.0))
}

/// A picture from near the beginning, as PNG.
pub fn picture(file: &File, facts: &Facts, can: &Can, stop: &Stop) -> Option<(Vec<u8>, (u32, u32))> {
    let p = facts.picture.as_ref()?;
    let long = p.size.0.max(p.size.1);
    let size = plan::fit(p.size, (long > PICTURE).then(|| (p.side() * PICTURE / long).max(2)));
    let filters = plan::filters(p, size, can.tone_map) + ",format=rgb24";
    // The very first one is often black. Some files can't be entered in the middle.
    [facts.seconds.unwrap_or(0.0) * 0.1, 0.0].into_iter().find_map(|at| {
        let mut args = plan::source(2);
        let i = args.iter().position(|a| a == "-i")?;
        args.splice(i..i, ["-ss".to_owned(), format!("{at:.2}")]);
        // Its progress would be in the picture.
        let from = args.iter().position(|a| a == "-progress")?;
        args.drain(from..from + 2);
        args.extend(strings(&["-map", &format!("0:{}", p.stream), "-frames:v", "1", "-vf", &filters, "-c:v", "png", "-f", "image2pipe", "pipe:1"]));
        let said = ask("ffmpeg", &args, Some(file), stop, 20).ok()?;
        (said.well && said.out.starts_with(b"\x89PNG")).then_some((said.out, size))
    })
}

/// Bytes that are free where this folder is.
fn free(folder: &Path) -> Option<u64> {
    let path = CString::new(folder.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(path.as_ptr(), &mut s) } == 0).then(|| s.f_bavail * s.f_frsize)
}

/// A folder that goes, with all that is in it, unless its result is there.
struct Place {
    folder: PathBuf,
    keep: bool,
}

impl Drop for Place {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }
}

/// The name of the source with another ending.
pub fn result_name(source: &OsStr, extension: &str) -> OsString {
    let mut stem = Path::new(source).file_stem().unwrap_or(OsStr::new("video")).as_bytes().to_vec();
    if stem.len() > 240 {
        stem.truncate(240);
        // Not in the middle of a letter.
        stem = String::from_utf8_lossy(&stem).trim_end_matches('\u{fffd}').as_bytes().to_vec();
    }
    stem.extend([b".", extension.as_bytes()].concat());
    OsString::from_vec(stem)
}

/// The first of these names that is free: "clip.mp4", "clip 2.mp4".
fn finish(folder: &Path, name: &OsStr) -> std::io::Result<PathBuf> {
    let part = folder.join(PARTIAL);
    for n in 1..1000 {
        let to = if n < 2 {
            folder.join(name)
        } else {
            let name = Path::new(name);
            let of = |s: Option<&OsStr>| s.unwrap_or_default().to_string_lossy().into_owned();
            folder.join(format!("{} {n}.{}", of(name.file_stem()), of(name.extension())))
        };
        if to.symlink_metadata().is_err() {
            return fs::rename(&part, &to).map(|()| to);
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// How far it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Going {
    /// Of all of it, if that can be said.
    On(Option<f32>),
    /// Putting the file in order.
    Finishing,
}

impl Shop {
    /// The whole way from a video to a finished file in a temporary folder of its own.
    pub fn convert(&self, file: &File, name: &OsStr, facts: Option<Facts>, settings: &Settings, stop: &Stop, report: &mut dyn FnMut(Going)) -> Result<PathBuf, Trouble> {
        let facts = match facts {
            Some(f) => f,
            None => look(file, stop)?,
        };
        let first = plan::plan(&facts, settings, &self.can, self.threads, 1.0).map_err(Trouble::Said)?;
        let mut place = Place { folder: self.temp.folder().map_err(|_| Trouble::say("There is no place for the result"))?, keep: false };
        let room = |need: u64| free(&place.folder).is_none_or(|f| f >= need.saturating_add(self.reserve));
        if !room(first.most.unwrap_or(facts.bytes)) {
            return Err(Trouble::say(FULL));
        }
        let (mut plan, mut squeeze, mut far) = (first, 1.0, 0.0f32);
        for _ in 0..TRIES {
            let mut before = 0.0;
            for step in &plan.steps {
                let mut rest = Vec::new();
                let mut last = -1.0;
                let mut heard = |part: &[u8]| {
                    rest.extend_from_slice(part);
                    let mut further = false;
                    while let Some(end) = rest.iter().position(|b| *b == b'\n') {
                        let line: Vec<u8> = rest.drain(..=end).collect();
                        let line = String::from_utf8_lossy(&line);
                        if let Some(done) = plan::done(&line) {
                            further |= done > last;
                            last = done;
                            // A second try begins anew; what is shown doesn't.
                            let of = facts.seconds.map(|s| before + step.share * (done / s.max(0.01)).min(1.0) as f32);
                            far = far.max(of.unwrap_or(0.0));
                            report(if far > 0.995 { Going::Finishing } else { Going::On(of.map(|_| far)) });
                        }
                    }
                    further
                };
                let mut look = || if room(0) { Ok(()) } else { Err(Trouble::say(FULL)) };
                let run = Run { program: "ffmpeg", args: &step.args, input: Some(file), folder: &place.folder, stop, limit: None, most: 0 };
                let said = run.go(Some(&mut heard), &mut look)?;
                if !said.well {
                    log::info!("[convert] ffmpeg gave up");
                    return Err(Trouble::say(if said.errors.contains("No space left") { FULL } else { "ffmpeg can't convert this one" }));
                }
                before += step.share;
            }
            let size = fs::metadata(place.folder.join(PARTIAL)).map_or(0, |m| m.len());
            if size == 0 {
                return Err(Trouble::say("Nothing came out"));
            }
            match plan.limit.filter(|l| size > *l) {
                None => {
                    self.check(&place.folder, &facts, settings, stop)?;
                    if stop.asked() {
                        return Err(Trouble::Stopped);
                    }
                    let done = finish(&place.folder, &result_name(name, settings.format.extension())).map_err(|_| Trouble::say("The result can't be kept"))?;
                    place.keep = true;
                    for left in fs::read_dir(&place.folder).into_iter().flatten().flatten().filter(|e| e.path() != done) {
                        let _ = fs::remove_file(left.path());
                    }
                    return Ok(done);
                }
                Some(limit) => {
                    squeeze *= (limit as f64 / size as f64 * 0.95).min(0.93);
                    plan = plan::plan(&facts, settings, &self.can, self.threads, squeeze).map_err(Trouble::Said)?;
                }
            }
        }
        Err(Trouble::say("It can't be made small enough"))
    }

    /// It is there from the beginning to the end.
    fn check(&self, folder: &Path, facts: &Facts, settings: &Settings, stop: &Stop) -> Result<(), Trouble> {
        if settings.format == Format::Gif {
            return Ok(());
        }
        let made = look(&open(&folder.join(PARTIAL))?, stop)?;
        plan::too_short(facts.seconds, made.seconds).map_or(Ok(()), |why| Err(Trouble::Said(why)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_are_named_after_their_source() {
        let name = |s: &str, e| result_name(OsStr::new(s), e).into_string().unwrap();
        assert_eq!([name("clip.mov", "mp4"), name("clip.mp4", "mp4"), name("a.b.mkv", "webm"), name("-i", "gif")], ["clip.mp4", "clip.mp4", "a.b.webm", "-i.gif"]);
        let long = name(&"ü".repeat(127), "webm");
        assert!(long.len() <= 255 && long.ends_with("ü.webm"));
    }

    #[test]
    fn a_name_that_is_taken_gets_a_number() {
        let dir = std::env::temp_dir().join(format!("underworld-convert-name-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for want in ["clip.mp4", "clip 2.mp4", "clip 3.mp4"] {
            fs::write(dir.join(PARTIAL), want).unwrap();
            assert_eq!(finish(&dir, OsStr::new("clip.mp4")).unwrap(), dir.join(want));
        }
        assert_eq!(fs::read_to_string(dir.join("clip.mp4")).unwrap(), "clip.mp4");
        fs::remove_dir_all(&dir).unwrap();
    }
}
