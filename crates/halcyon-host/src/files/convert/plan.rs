//! From the settings and what a video is to what ffmpeg has to do. No programs and no files here.

use super::facts::{Facts, Picture, Ratio, length, ratio};
use super::settings::{Can, Format, Quality, Settings};

/// What it writes to, in the folder it is started in, until the file is whole.
pub const PARTIAL: &str = "partial";
const PALETTE: &str = "palette.png";
/// The open file: its name is in no process list, and is never taken for an option or an address.
pub const INPUT: &str = "file:/proc/self/fd/0";
/// Containers of pictures and sound. No playlists: those can lead to other files.
pub const CONTAINERS: &str = "matroska,mov,avi,mpeg,mpegts,mpegvideo,asf,ogg,flv,gif";
/// The part of a limit to aim for: the encoder doesn't hit its target exactly.
const MARGIN: f64 = 0.96;
/// For a limit: shorter sides, with the bits per pixel that each needs to look good.
const STEPS: [(u32, f64); 5] = [(1080, 0.05), (720, 0.05), (540, 0.045), (480, 0.045), (360, 0.04)];
/// Fewer bits per pixel than this at the smallest size are no longer decent; more than the other
/// can't be seen.
const LEAST: f64 = 0.035;
const PLENTY: f64 = 0.12;

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub args: Vec<String>,
    /// Of all the time it takes, about.
    pub share: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// Without a picture there is none.
    pub size: Option<(u32, u32)>,
    pub steps: Vec<Step>,
    /// It will not be larger, bytes; only where that is sure.
    pub most: Option<u64>,
    pub limit: Option<u64>,
    /// What is lost on the way.
    pub notes: Vec<String>,
}

fn even(v: f64) -> u32 {
    ((v / 2.0).round() as u32 * 2).max(2)
}

/// The size with the shorter side at most `side`. Even, as the encoders need it, and never larger.
pub fn fit(size: (u32, u32), side: Option<u32>) -> (u32, u32) {
    let short = size.0.min(size.1).max(1);
    let scale = side.map_or(1.0, |s| (f64::from(s) / f64::from(short)).min(1.0));
    let one = |v: u32| even(f64::from(v) * scale).min((v & !1).max(2));
    (one(size.0), one(size.1))
}

/// A steady rate for the result. The nominal one is the best guess, unless an uneven rate has made
/// it absurdly high.
pub fn steady(p: &Picture, most: u32) -> Ratio {
    let (nominal, average) = (ratio(0.0, p.nominal), ratio(0.0, p.average));
    if (1.0..=f64::from(most) + 1.0).contains(&nominal) {
        return p.nominal;
    }
    if average > f64::from(most) * 0.75 {
        return (most, 1);
    }
    let want = if average > 0.0 { average.max(29.9) } else { 30.0 };
    ([30, 50, 60, 120, 240].into_iter().find(|r| f64::from(*r) >= want - 0.1).unwrap_or(most), 1)
}

fn args(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| (*p).to_owned()).collect()
}

/// What comes before every other argument, up to the input.
pub fn source(threads: usize) -> Vec<String> {
    let t = threads.to_string();
    args(&[
        "-nostdin", "-hide_banner", "-nostats", "-v", "error", "-progress", "pipe:1", "-stats_period", "0.5", "-y", "-max_alloc", "1073741824", "-filter_threads", "2",
        "-protocol_whitelist", "file", "-format_whitelist", CONTAINERS, "-threads", &t, "-i", INPUT,
    ])
}

/// Upright pictures of this size in the colours that every player takes for granted.
pub fn filters(p: &Picture, size: (u32, u32), tone_map: bool) -> String {
    let mut out = Vec::new();
    if p.interlaced {
        out.push("bwdif=mode=send_frame:deint=interlaced".to_owned());
    }
    let scale = format!("scale={}:{}:flags=lanczos", size.0, size.1);
    if p.hdr() && tone_map {
        // Bright colours are brought into the range instead of being cut off.
        out.extend([
            scale,
            format!("zscale=tin={}:pin=bt2020:min=bt2020nc:rin=tv:t=linear:p=bt709:npl=100", p.transfer),
            "format=gbrpf32le,tonemap=hable:desat=0,zscale=t=bt709:p=bt709:m=bt709:r=tv".into(),
        ]);
    } else {
        // One that doesn't say what it has is taken for what players take it for.
        let from = match p.matrix.as_str() {
            _ if p.rgb => "",
            "bt709" => ":in_color_matrix=bt709",
            "smpte170m" | "bt470bg" => ":in_color_matrix=bt601",
            "bt2020nc" => ":in_color_matrix=bt2020",
            _ if p.side() >= 720 => ":in_color_matrix=bt709",
            _ => ":in_color_matrix=bt601",
        };
        out.push(format!("{scale}:out_color_matrix=bt709:out_range=tv{from}"));
    }
    out.push("setsar=1,format=yuv420p".into());
    out.join(",")
}

/// Bits per second that the picture never exceeds for long; with the better formats less will do.
fn ceiling(f: &Facts, p: &Picture, size: (u32, u32), rate: Ratio, s: &Settings) -> f64 {
    let bits = match s.quality {
        Quality::Low => 0.08,
        Quality::Medium => 0.14,
        Quality::High => 0.25,
    };
    let better = if s.format == Format::Hevc { 0.65 } else { 1.0 };
    // Twice the pictures don't need twice the bits.
    let rate = ratio(30.0, rate);
    let table = f64::from(size.0) * f64::from(size.1) * (rate.min(30.0) + (rate - 30.0).max(0.0) * 0.5) * bits * better;
    // Nor does it get better than it was.
    let gain = if matches!(p.codec.as_str(), "hevc" | "av1" | "vp9") && s.format != Format::Hevc { 2.0 } else { 1.3 };
    let had = f.seconds.map_or(f64::INFINITY, |t| f.bytes as f64 * 8.0 / t * gain);
    table.min(had).max(300_000.0)
}

fn colours() -> Vec<String> {
    args(&["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv"])
}

fn tags(f: &Facts, s: &Settings) -> Vec<String> {
    let odd = |k: &String| k.contains('=') || k.starts_with('-') || k.chars().any(char::is_control);
    if s.bare() || f.places.iter().any(odd) {
        return args(&["-map_metadata", "-1", "-map_chapters", "-1"]);
    }
    // An empty one is left out.
    f.places.iter().flat_map(|k| ["-metadata", "-metadata:s"].map(|o| [o.to_owned(), format!("{k}=")])).flatten().collect()
}

fn sound(f: &Facts, format: Format, bits: u32) -> Vec<String> {
    let codec = if format.extension() == "webm" { "libopus" } else { "aac" };
    let mut out = Vec::new();
    // Everything has room in an MKV; elsewhere the main one is what players take.
    let many = format == Format::Mkv;
    for t in f.sound.iter().take(if many { 32 } else { 1 }) {
        out.extend(["-map".into(), format!("0:{}", t.stream)]);
    }
    for (i, t) in f.sound.iter().take(if many { 32 } else { 1 }).enumerate() {
        let channels = if many { t.channels.min(6) } else { t.channels.min(2) };
        let bits = if channels > 2 { bits * 2 } else { bits };
        out.extend([format!("-ac:a:{i}"), channels.to_string(), format!("-b:a:{i}"), bits.to_string()]);
    }
    if out.is_empty() {
        return args(&["-an"]);
    }
    // Gaps stay gaps, so that it doesn't run ahead of the picture.
    out.extend(args(&["-c:a", codec, "-ar", "48000", "-af", "aresample=async=1:first_pts=0"]));
    out
}

/// What an MKV takes; other subtitles, and those for other formats, are left out.
fn subtitles(f: &Facts, format: Format) -> (Vec<String>, usize) {
    let codec = |c: &str| match c {
        "subrip" | "ass" | "ssa" | "webvtt" | "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" => Some("copy"),
        "mov_text" | "text" => Some("subrip"),
        _ => None,
    };
    let kept: Vec<_> = f.subtitles.iter().filter(|_| format == Format::Mkv).filter_map(|s| Some((s.0, codec(&s.1)?))).collect();
    let out = kept.iter().enumerate().flat_map(|(i, (stream, codec))| ["-map".into(), format!("0:{stream}"), format!("-c:s:{i}"), (*codec).to_owned()]);
    (out.collect(), f.subtitles.len() - kept.len())
}

fn whole(minutes: f64) -> String {
    if minutes < 1.5 { format!("{} seconds", (minutes * 60.0) as u32) } else { format!("{} minutes", minutes as u32) }
}

/// Size, rate, and bits per second for picture and sound, so that all of it stays below `limit`.
struct Tight {
    size: (u32, u32),
    rate: Ratio,
    picture: f64,
    sound: u32,
    plenty: bool,
}

fn tight(f: &Facts, p: &Picture, limit: u64) -> Result<Tight, String> {
    let seconds = f.seconds.ok_or("Its length isn't known")?.max(0.1);
    let full = steady(p, 60);
    let limit = limit as f64 * MARGIN;
    // The file itself needs some for each picture and piece of sound.
    let around = |rate: f64| rate * 128.0 + 3000.0;
    let total = (limit - 4096.0) * 8.0 / seconds - around(ratio(30.0, full));
    let least = {
        let size = fit(p.size, Some(STEPS[STEPS.len() - 1].0));
        let picture = f64::from(size.0) * f64::from(size.1) * ratio(30.0, full).clamp(15.0, 30.0) * LEAST;
        picture.max(60_000.0) + if f.sound.is_empty() { 0.0 } else { 48_000.0 }
    };
    if total < least {
        let most = limit * 8.0 / (least + around(ratio(30.0, full)));
        return Err(format!("Too long for 10 MB. About {} is the most", whole(most / 60.0)));
    }
    let sound = match total {
        _ if f.sound.is_empty() => 0,
        t if t >= 1_200_000.0 => 128_000,
        t if t >= 600_000.0 => 96_000,
        t if t >= 300_000.0 => 64_000,
        _ => 48_000,
    };
    let bits = total - f64::from(sound);
    // The largest size that looks good; at each, fewer pictures before smaller ones.
    let half = if ratio(30.0, full) > 31.0 { (full.0, full.1 * 2) } else { full };
    let mut last = (fit(p.size, None), full, 0.0);
    for (side, need) in STEPS {
        for rate in [full, half] {
            let size = fit(p.size, Some(side));
            let pixels = f64::from(size.0) * f64::from(size.1) * ratio(30.0, rate).max(15.0);
            last = (size, rate, pixels);
            if bits >= pixels * need {
                return Ok(Tight { size, rate, picture: bits.min(50e6), sound, plenty: bits > pixels * PLENTY });
            }
        }
    }
    Ok(Tight { size: last.0, rate: last.1, picture: bits, sound, plenty: false })
}

/// `squeeze`: 1, and less if a result was too large for its limit.
pub fn plan(f: &Facts, s: &Settings, can: &Can, threads: usize, squeeze: f64) -> Result<Plan, String> {
    let t = threads.to_string();
    let end = |format: &str| args(&["-dn", "-f", format, PARTIAL]);
    let bits = match s.quality {
        Quality::Low => 96_000,
        Quality::Medium => 160_000,
        Quality::High => 256_000,
    };
    let mut notes = Vec::new();
    let size_of = |bits: f64| f.seconds.map(|t| (bits * t / 8.0 * 1.03) as u64 + 50_000);
    if s.format == Format::Audio {
        if f.sound.is_empty() {
            return Err("It has no sound".into());
        }
        let args = [source(threads), sound(f, s.format, bits), args(&["-vn", "-sn"]), tags(f, s), end("ipod")].concat();
        return Ok(Plan { size: None, steps: vec![Step { args, share: 1.0 }], most: size_of(f64::from(bits)), limit: None, notes });
    }
    let p = f.picture.as_ref().ok_or("There is no picture in it")?;
    if p.hdr() {
        notes.push(if can.tone_map { "HDR becomes normal colours" } else { "HDR is lost: colours may look flat" }.to_owned());
    }
    if s.format == Format::Gif {
        let size = fit(p.size, s.size.side());
        let most = match s.quality {
            Quality::Low => 10,
            Quality::Medium => 15,
            Quality::High => 25,
        };
        let rate = steady(p, most);
        let few = format!("fps={}/{},{}", rate.0, rate.1.max(1), filters(p, size, can.tone_map));
        let stream = p.stream;
        // The colours of all of it come first: kept in memory for that, a long video would fill it.
        // The second output does nothing but tell how far it is.
        let colours = [source(threads), args(&["-map", &format!("0:{stream}"), "-vf", &format!("{few},palettegen=stats_mode=diff"), "-frames:v", "1", "-update", "1", "-f", "image2", PALETTE]),
            args(&["-map", &format!("0:{stream}"), "-c", "copy", "-f", "null", "-"])].concat();
        let graph = format!("[0:{stream}]{few}[x];[x][1:v]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle");
        let paint = [source(threads), args(&["-protocol_whitelist", "file", "-i", PALETTE, "-filter_complex", &graph, "-an", "-sn", "-loop", "0", "-map_metadata", "-1"]), end("gif")].concat();
        if f.seconds.is_some_and(|t| t > 60.0) {
            notes.push("A GIF this long gets very large".into());
        }
        return Ok(Plan { size: Some(size), steps: vec![Step { args: colours, share: 0.35 }, Step { args: paint, share: 0.65 }], most: None, limit: None, notes });
    }

    let (subs, dropped) = subtitles(f, s.format);
    if dropped > 0 {
        notes.push("Subtitles are left out".into());
    }
    if f.sound.len() > 1 && s.format != Format::Mkv {
        notes.push(format!("Only the main of {} sound tracks", f.sound.len()));
    }
    let picture = |size, rate: Ratio| args(&["-map", &format!("0:{}", p.stream), "-vf", &filters(p, size, can.tone_map), "-r", &format!("{}/{}", rate.0, rate.1.max(1)), "-fps_mode", "cfr", "-threads", &t]);
    let mp4 = || [args(&["-sn", "-movflags", "+faststart"]), end("mp4")].concat();

    if let Some(limit) = s.limit() {
        let w = tight(f, p, limit)?;
        let picture = [picture(w.size, w.rate), args(&["-c:v", "libx264", "-preset", "medium", "-profile:v", "high"]), colours()].concat();
        let sound = sound(f, s.format, w.sound);
        let of = |v: f64| (v as u64).to_string();
        let steps = if w.plenty && squeeze >= 1.0 {
            let most = of(w.picture);
            vec![Step { args: [source(threads), picture, args(&["-crf", "20", "-maxrate", &most, "-bufsize", &most]), sound, tags(f, s), mp4()].concat(), share: 1.0 }]
        } else {
            let v = (w.picture * squeeze).max(1000.0);
            let target = args(&["-b:v", &of(v), "-maxrate", &of(v * 1.5), "-bufsize", &of(v * 2.0), "-passlogfile", "pass", "-pass"]);
            let first = [source(threads), picture.clone(), target.clone(), args(&["1", "-an", "-sn", "-dn", "-f", "null", "-"])].concat();
            let second = [source(threads), picture, target, args(&["2"]), sound, tags(f, s), mp4()].concat();
            vec![Step { args: first, share: 0.35 }, Step { args: second, share: 0.65 }]
        };
        return Ok(Plan { size: Some(w.size), steps, most: Some(limit), limit: Some(limit), notes });
    }

    let size = fit(p.size, s.size.side());
    let rate = steady(p, if s.bare() { 60 } else { 240 });
    let pick = |[low, medium, high]: [&str; 3]| match s.quality {
        Quality::Low => low,
        Quality::Medium => medium,
        Quality::High => high,
    }.to_owned();
    let top = ceiling(f, p, size, rate, s);
    let bound = args(&["-maxrate", &(top as u64).to_string(), "-bufsize", &(top as u64 * 2).to_string()]);
    let (codec, bounded) = match s.format {
        Format::Hevc => {
            // It would take every core there is.
            let own = format!("log-level=error:pools={t}:frame-threads=2");
            ([args(&["-c:v", "libx265", "-preset", "fast", "-tag:v", "hvc1", "-x265-params", &own, "-crf", &pick(["30", "26", "21"])]), bound].concat(), true)
        }
        Format::Vp9 => (args(&["-c:v", "libvpx-vp9", "-b:v", "0", "-deadline", "good", "-cpu-used", "4", "-row-mt", "1", "-crf", &pick(["40", "33", "26"])]), false),
        Format::Av1 if can.encoder("libsvtav1") => (args(&["-c:v", "libsvtav1", "-preset", "8", "-svtav1-params", if threads > 2 { "lp=3" } else { "lp=2" }, "-crf", &pick(["45", "35", "27"])]), false),
        Format::Av1 => (args(&["-c:v", "libaom-av1", "-b:v", "0", "-cpu-used", "6", "-row-mt", "1", "-crf", &pick(["42", "34", "26"])]), false),
        _ => ([args(&["-c:v", "libx264", "-preset", "medium", "-profile:v", "high", "-crf", &pick(["28", "23", "18"])]), bound].concat(), true),
    };
    let container = match s.format.extension() {
        "webm" => [args(&["-sn"]), end("webm")].concat(),
        "mkv" => end("matroska"),
        _ => mp4(),
    };
    let args = [source(threads), picture(size, rate), codec, colours(), sound(f, s.format, bits), subs, tags(f, s), container].concat();
    // The buffer may be full once more at the end.
    let heard: f64 = f.sound.iter().take(if s.format == Format::Mkv { 32 } else { 1 }).map(|x| f64::from(bits) * if x.channels > 2 && s.format == Format::Mkv { 2.0 } else { 1.0 }).sum();
    let most = size_of(top + heard + ratio(30.0, rate) * 128.0 + 3000.0).map(|b| b + (top / 4.0) as u64).filter(|_| bounded);
    Ok(Plan { size: Some(size), steps: vec![Step { args, share: 1.0 }], most, limit: None, notes })
}

/// How a line of its `-progress` changes what is known: seconds that are done.
pub fn done(line: &str) -> Option<f64> {
    let v = line.trim().strip_prefix("out_time_us=")?;
    Some(v.parse::<f64>().ok()?.max(0.0) / 1e6)
}

/// "1 min left", in steps that don't flicker. `spent`: s, for this part of the work.
pub fn left(fraction: f32, spent: f64) -> Option<String> {
    if spent < 3.0 || fraction < 0.02 {
        return None;
    }
    let left = spent * (1.0 - f64::from(fraction)) / f64::from(fraction);
    Some(match left {
        s if s >= 5400.0 => format!("{:.1} h left", s / 3600.0),
        s if s >= 90.0 => format!("{:.0} min left", s / 60.0),
        s if s >= 7.0 => format!("{:.0} s left", (s / 5.0).ceil() * 5.0),
        _ => "almost done".into(),
    })
}

/// Only for a file that is broken in the middle.
pub fn too_short(before: Option<f64>, after: Option<f64>) -> Option<String> {
    let (b, a) = (before?, after?);
    (a < b * 0.9 - 1.0).then(|| format!("The video is damaged after {}", length(a)))
}

#[cfg(test)]
mod tests {
    use super::super::facts::Track;
    use super::super::facts::tests::PHONE;
    use super::super::settings::tests::{all, can};
    use super::*;

    fn set(changes: &[(&str, &str)]) -> Settings {
        let mut s = Settings::default();
        changes.iter().for_each(|(o, c)| assert!(s.choose(o, c, &all()), "{o} {c}"));
        s
    }

    fn video(size: (u32, u32), seconds: f64, bytes: u64) -> Facts {
        let mut f = Facts::read(PHONE, bytes).unwrap();
        let p = f.picture.as_mut().unwrap();
        (p.size, p.transfer, p.codec) = (size, "bt709".into(), "h264".into());
        (f.seconds, f.places, f.subtitles, f.sound) = (Some(seconds), Vec::new(), Vec::new(), vec![Track { stream: 1, channels: 2 }]);
        f
    }

    fn after<'a>(args: &'a [String], name: &str) -> &'a str {
        args.iter().position(|a| a == name).map_or("", |i| &args[i + 1])
    }

    #[test]
    fn sizes_are_even_and_never_larger() {
        assert_eq!(fit((3840, 2160), Some(1080)), (1920, 1080));
        assert_eq!(fit((2160, 3840), Some(720)), (720, 1280), "upright");
        assert_eq!(fit((640, 360), Some(1080)), (640, 360));
        assert_eq!(fit((641, 361), None), (640, 360));
        assert_eq!(fit((1279, 721), Some(720)), (1278, 720));
        assert_eq!(fit((3440, 1440), Some(480)), (1146, 480));
        assert_eq!(fit((1, 1), None), (2, 2), "the least there is");
    }

    #[test]
    fn the_rate_is_steady() {
        let p = |nominal, average| Picture { nominal, average, ..Facts::read(PHONE, 1).unwrap().picture.unwrap() };
        assert_eq!(steady(&p((30000, 1001), (30000, 1001)), 60), (30000, 1001));
        assert_eq!(steady(&p((90000, 1), (2997, 100)), 60), (30, 1), "uneven");
        assert_eq!(steady(&p((240, 1), (240, 1)), 60), (60, 1));
        assert_eq!(steady(&p((240, 1), (240, 1)), 240), (240, 1));
        assert_eq!(steady(&p((0, 0), (0, 0)), 60), (30, 1));
        assert_eq!(steady(&p((30, 1), (30, 1)), 15), (15, 1));
    }

    #[test]
    fn share_is_small_and_says_nothing_about_the_user() {
        let mut f = Facts::read(PHONE, 400_000_000).unwrap();
        let got = plan(&f, &Settings::default(), &all(), 4, 1.0).unwrap();
        let a = &got.steps[0].args;
        assert_eq!((got.size, got.steps.len(), a.last().unwrap().as_str()), (Some((1080, 1920)), 1, PARTIAL));
        assert_eq!((after(a, "-c:v"), after(a, "-c:a"), after(a, "-map_metadata"), after(a, "-movflags")), ("libx264", "aac", "-1", "+faststart"));
        assert_eq!((after(a, "-protocol_whitelist"), after(a, "-i"), after(a, "-r")), ("file", INPUT, "30/1"));
        assert!(after(a, "-vf").contains("tonemap") && a.contains(&"0:2".to_owned()) && !a.contains(&"0:1".to_owned()), "the main sound only");
        assert_eq!(got.notes.len(), 3, "{:?}", got.notes);
        assert!(got.most.unwrap() < 200_000_000);
        // High quality keeps titles, but never the place.
        let a = &plan(&f, &set(&[("preset", "high")]), &all(), 4, 1.0).unwrap().steps[0].args;
        assert!(!a.contains(&"-map_metadata".to_owned()) && a.contains(&"com.apple.quicktime.location.ISO6709=".to_owned()));
        f.places = vec!["location=x".into()];
        assert_eq!(after(&plan(&f, &set(&[("preset", "high")]), &all(), 4, 1.0).unwrap().steps[0].args, "-map_metadata"), "-1", "a name that can't be told to ffmpeg");
    }

    #[test]
    fn each_format_has_its_own() {
        let f = Facts::read(PHONE, 400_000_000).unwrap();
        let of = |format, can: &Can| plan(&f, &set(&[("format", format)]), can, 4, 1.0).unwrap();
        let args = |format| of(format, &all()).steps[0].args.clone();
        assert_eq!((after(&args("hevc"), "-c:v"), after(&args("hevc"), "-tag:v")), ("libx265", "hvc1"));
        assert_eq!((after(&args("vp9"), "-c:v"), after(&args("vp9"), "-c:a"), after(&args("vp9"), "-f")), ("libvpx-vp9", "libopus", "webm"));
        assert_eq!(after(&args("av1"), "-c:v"), "libsvtav1");
        assert_eq!(after(&of("av1", &can(&["libaom-av1", "libopus"])).steps[0].args, "-c:v"), "libaom-av1");
        let mkv = args("mkv");
        assert!(["0:1", "0:2", "0:5"].iter().all(|m| mkv.contains(&(*m).to_owned())) && after(&mkv, "-c:s:0") == "subrip", "it keeps all");
        assert_eq!((of("vp9", &all()).most, of("mkv", &all()).notes.len()), (None, 1), "nobody knows how large that gets");
        let gif = of("gif", &all());
        assert!(gif.steps.len() == 2 && gif.steps[1].args.iter().any(|a| a.contains("paletteuse")) && gif.most.is_none());
        let sound = of("audio", &all());
        assert!(sound.size.is_none() && sound.steps[0].args.contains(&"-vn".to_owned()) && sound.most.unwrap() < 4_000_000);
    }

    #[test]
    fn what_is_missing_is_said() {
        let mut f = video((1280, 720), 10.0, 9_000_000);
        f.sound.clear();
        assert_eq!(plan(&f, &set(&[("preset", "audio")]), &all(), 4, 1.0).unwrap_err(), "It has no sound");
        let a = plan(&f, &Settings::default(), &all(), 4, 1.0).unwrap();
        assert!(a.steps[0].args.contains(&"-an".to_owned()));
        f.picture = None;
        assert!(plan(&f, &Settings::default(), &all(), 4, 1.0).unwrap_err().contains("no picture"));
    }

    #[test]
    fn a_limit_decides_the_size_and_says_when_it_is_too_long() {
        let s = set(&[("preset", "under-10")]);
        let of = |seconds| plan(&video((1920, 1080), seconds, 900_000_000), &s, &all(), 4, 1.0);
        let short = of(4.0).unwrap();
        assert_eq!((short.size, short.steps.len()), (Some((1920, 1080)), 1), "room enough: quality decides");
        let some = of(60.0).unwrap();
        assert!(some.steps.len() == 2 && some.size.unwrap().1 < 1080 && some.most == Some(10_000_000));
        let bits = |p: &Plan| after(&p.steps[1].args, "-b:v").parse::<f64>().unwrap();
        assert!((bits(&some) + 96_000.0) * 60.0 / 8.0 < 10_000_000.0);
        let less = plan(&video((1920, 1080), 60.0, 900_000_000), &s, &all(), 4, 0.8).unwrap();
        assert!(bits(&less) < bits(&some));
        let long = of(3600.0).unwrap_err();
        assert!(long.starts_with("Too long for 10 MB. About ") && long.contains("minutes"), "{long}");
        let mut unknown = video((1920, 1080), 1.0, 1);
        unknown.seconds = None;
        assert!(plan(&unknown, &s, &all(), 4, 1.0).is_err());
    }

    #[test]
    fn progress_is_read_from_its_lines() {
        assert_eq!([done("out_time_us=1500000\n"), done("out_time_us=N/A"), done("frame=3"), done("out_time_us=-20")], [Some(1.5), None, None, Some(0.0)]);
        assert_eq!((left(0.5, 1.0), left(0.01, 9.0)), (None, None), "too early to say");
        assert_eq!([left(0.5, 300.0), left(0.5, 33.0), left(0.99, 60.0), left(0.1, 3600.0)].map(Option::unwrap), ["5 min left", "35 s left", "almost done", "9.0 h left"]);
        assert!(too_short(Some(100.0), Some(40.0)).is_some() && too_short(Some(100.0), Some(99.0)).is_none() && too_short(None, Some(1.0)).is_none());
    }
}
