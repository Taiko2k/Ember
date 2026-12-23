//! With sound made on the spot and an output that only listens; nothing can be heard. One test
//! plays through PipeWire, on a server of its own without devices.

use std::fs;
use std::io::{BufWriter, Write};
use std::process::Command;
use std::time::Instant;

use super::ring::Feed;
use super::*;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("underworld-player-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Noise up to about 1 kHz, the same at the same time: what is heard tells where in the file it is.
fn signal(t: f64) -> f32 {
    let knot = |n: i64| {
        let mut x = (n as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x5bd1;
        x = (x ^ (x >> 31)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        ((x >> 40) as f32 / (1u32 << 23) as f32 - 1.0) * 0.5
    };
    let x = t * 1500.0;
    let (n, part) = (x.floor() as i64, (x - x.floor()) as f32);
    let s = part * part * (3.0 - 2.0 * part);
    knot(n) * (1.0 - s) + knot(n + 1) * s
}

fn wav(path: &Path, rate: u32, channels: u16, seconds: f64) {
    let frames = (rate as f64 * seconds) as u32;
    let bytes = frames * channels as u32 * 2;
    let mut f = BufWriter::new(fs::File::create(path).unwrap());
    let mut put = |b: &[u8]| f.write_all(b).unwrap();
    put(b"RIFF");
    put(&(36 + bytes).to_le_bytes());
    put(b"WAVEfmt \x10\0\0\0\x01\0");
    put(&channels.to_le_bytes());
    put(&rate.to_le_bytes());
    put(&(rate * channels as u32 * 2).to_le_bytes());
    put(&(channels * 2).to_le_bytes());
    put(b"\x10\0data");
    put(&bytes.to_le_bytes());
    for i in 0..frames {
        let s = ((signal(i as f64 / rate as f64) * 32767.0) as i16).to_le_bytes();
        (0..channels).for_each(|_| put(&s));
    }
}

fn ffmpeg(args: &[&str], from: &Path, to: &Path) -> bool {
    let done = Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y", "-i"]).arg(from).args(args).arg(to).output();
    done.is_ok_and(|o| o.status.success())
}

struct Ears(Mutex<Feed>);

impl Output for Ears {
    fn wake(&self) {}
    fn dead(&self) -> bool {
        false
    }
}

struct Rig {
    p: Player,
    ears: Arc<Mutex<Option<Arc<Ears>>>>,
}

impl Rig {
    fn new() -> Self {
        let ears = Arc::<Mutex<Option<Arc<Ears>>>>::default();
        let e = ears.clone();
        let start = move |ring| {
            let new = Arc::new(Ears(Mutex::new(Feed::new(ring))));
            *e.lock().unwrap() = Some(new.clone());
            new as Arc<dyn Output>
        };
        Self { p: Player::with(Box::new(start)), ears }
    }

    fn open(path: &Path) -> Self {
        let mut r = Self::new();
        r.p.open(path);
        r.wait(|n| n.phase != Phase::Opening);
        r
    }

    fn wait(&mut self, until: impl Fn(&Now) -> bool) -> Now {
        let t = Instant::now();
        loop {
            let n = self.p.now();
            if until(&n) {
                return n;
            }
            assert!(t.elapsed() < Duration::from_secs(20), "{n:?}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// What PipeWire would get.
    fn pull(&self, n: usize) -> Vec<Frame> {
        let mut out = vec![[0.0; 2]; n];
        let ears = self.ears.lock().unwrap().clone().unwrap();
        out.chunks_mut(256).for_each(|c| ears.0.lock().unwrap().fill(c));
        out
    }

    /// The next frames without gaps, as if the disk were fast enough for this impatience.
    fn hear(&mut self, n: usize) -> Vec<Frame> {
        let ring = self.p.engine.as_ref().unwrap().ring.clone();
        let mut out = Vec::new();
        while out.len() < n {
            self.wait(|n| ring.stored() > 10_000 || matches!(n.phase, Phase::Finished | Phase::Failed(_)) || ring.ended.load(SeqCst));
            if ring.stored() == 0 {
                break;
            }
            out.extend(self.pull((n - out.len()).min(5000)));
        }
        out
    }

    /// Up to the end; how much there was.
    fn hear_all(&mut self) -> f64 {
        let ring = self.p.engine.as_ref().unwrap().ring.clone();
        let (from, t) = (ring.read(), Instant::now());
        self.p.play();
        while self.p.now().phase == Phase::Playing {
            self.pull(4096);
            assert!(t.elapsed() < Duration::from_secs(60));
            if ring.stored() < 8192 {
                std::thread::sleep(Duration::from_micros(200));
            }
        }
        (ring.read() - from) as f64 / RATE as f64
    }

    fn seek(&mut self, to: f64) -> Duration {
        let t = Instant::now();
        self.p.seek(to);
        assert_eq!(self.p.now().position, to, "at once");
        let ring = self.p.engine.as_ref().unwrap().ring.clone();
        while self.p.now().phase != Phase::Finished && (self.p.seek.is_some() || (ring.stored() < 4096 && !ring.ended.load(SeqCst))) {
            std::thread::sleep(Duration::from_micros(200));
            assert!(t.elapsed() < Duration::from_secs(20));
        }
        t.elapsed()
    }
}

/// How much later than `at` in the file this is, ms, and how much alike.
fn lag(heard: &[Frame], at: f64) -> (f64, f64) {
    let heard: Vec<f32> = heard.iter().map(|f| f[0]).collect();
    let reach = 4000;
    let ideal: Vec<f32> = (0..heard.len() + 2 * reach).map(|i| signal(at + (i as f64 - reach as f64) / RATE as f64)).collect();
    let norm = |v: &[f32]| v.iter().map(|s| s * s).sum::<f32>().sqrt().max(1e-9);
    let mine = norm(&heard);
    let like = |shift: usize| {
        let there = &ideal[shift..shift + heard.len()];
        there.iter().zip(&heard).map(|(a, b)| a * b).sum::<f32>() / norm(there) / mine
    };
    let best = |places: std::ops::Range<usize>, step| places.step_by(step).map(|s| (like(s), s)).max_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
    // The signal changes slowly enough to find the neighbourhood first.
    let near = best(0..2 * reach, 10).1;
    let best = best(near.saturating_sub(10)..(near + 10).min(2 * reach), 1);
    ((best.1 as f64 - reach as f64) * 1000.0 / RATE as f64, best.0 as f64)
}

/// Extension, how to make it, how far off a place may be, ms.
const FORMATS: [(&str, &[&str], f64); 22] = [
    ("wav", &["-c:a", "pcm_s16le"], 0.2),
    ("24.wav", &["-c:a", "pcm_s24le"], 0.2),
    ("float.wav", &["-c:a", "pcm_f32le"], 0.2),
    ("adpcm.wav", &["-c:a", "adpcm_ms"], 0.5),
    ("aiff", &[], 0.2),
    ("flac", &[], 0.2),
    ("48.flac", &["-ar", "48000"], 0.2),
    ("8.wav", &["-ar", "8000"], 0.2),
    ("mp3", &["-b:a", "192k"], 0.2),
    ("vbr.mp3", &["-q:a", "4"], 0.2),
    // Without the note in the first frame, nothing says how much silence the encoder put first.
    ("plain.mp3", &["-b:a", "128k", "-write_xing", "0"], 27.0),
    ("ogg", &["-c:a", "libvorbis"], 0.2),
    ("oga", &["-c:a", "libvorbis", "-f", "ogg"], 0.2),
    ("flac.ogg", &["-c:a", "flac"], 0.2),
    ("opus", &[], 0.2),
    ("opus.ogg", &["-c:a", "libopus"], 0.2),
    ("m4a", &["-c:a", "aac", "-b:a", "160k"], 25.0),
    ("alac.m4a", &["-c:a", "alac"], 0.2),
    ("faststart.m4a", &["-c:a", "aac", "-b:a", "160k", "-movflags", "faststart"], 25.0),
    ("fragmented.m4a", &["-c:a", "aac", "-b:a", "160k", "-movflags", "frag_keyframe+empty_moov", "-frag_duration", "1000000"], 25.0),
    ("aac", &["-b:a", "160k"], 25.0),
    ("wma", &["-b:a", "192k"], 50.0),
];

/// A few at once.
fn each_format(test: impl Fn(&str, &[&str], f64) + Sync) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some((name, args, off)) = FORMATS.get(next.fetch_add(1, SeqCst)) {
                    test(name, args, *off);
                }
            });
        }
    });
}

#[test]
fn every_format_plays_and_seeks() {
    let d = Folder::new("formats");
    let source = d.0.join("source.wav");
    wav(&source, 44_100, 2, 12.0);
    let wrong = Mutex::new(Vec::new());
    let not = |what: String| wrong.lock().unwrap().push(what);
    each_format(|name, args, off| {
        let path = d.0.join(format!("a.{name}"));
        if !ffmpeg(args, &source, &path) {
            println!("{name}: this ffmpeg can't make it");
            return;
        }
        let mut r = Rig::open(&path);
        let n = r.p.now();
        let other = matches!(name, "opus" | "opus.ogg" | "wma" | "adpcm.wav");
        let Some(length) = n.length.filter(|_| n.phase == Phase::Paused) else {
            not(format!("{name}: {n:?}"));
            return;
        };
        r.p.play();
        let start = lag(&r.hear(9600)[2400..], 0.05);
        let mut places = Vec::new();
        let mut slowest = Duration::ZERO;
        for to in [7.3, 2.0, 11.5, 0.0, 5.0004] {
            slowest = slowest.max(r.seek(to));
            let l = lag(&r.hear(7200)[2400..], to + 0.05);
            places.push(l);
        }
        let position = r.p.now().position;
        r.seek(9.0);
        let rest = r.hear_all();
        let end = r.p.now();
        println!("{name}: {} length {:.3}{}, start {start:.1?}, places {places:.1?}, slowest seek {slowest:.0?}, last {rest:.2} s", if other { "ffmpeg," } else { "" }, length.seconds, if length.estimated { " (estimated)" } else { "" });
        let good = |l: &(f64, f64)| l.0.abs() <= off && l.1 > 0.9;
        if !(good(&start) && places.iter().all(good) && (length.seconds - 12.0).abs() < if length.estimated { 1.5 } else { 0.1 }) {
            not(name.into());
        }
        if !((rest - 3.0).abs() < 0.1 && end.phase == Phase::Finished && (end.position - 12.0).abs() < 0.1 && (position - 5.15).abs() < 0.002) {
            not(format!("{name}: end {rest} {end:?} {position}"));
        }
        if name.ends_with("mp3") || name == "opus" {
            r.p.play();
            assert_eq!(r.p.now().phase, Phase::Playing);
            while r.p.seek.is_some() {
                r.p.now();
            }
            assert!(r.hear(100).len() == 100 && r.p.now().position < 0.1, "again from the start");
        }
    });
    let wrong = wrong.into_inner().unwrap();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn an_hour() {
    let d = Folder::new("hour");
    let source = d.0.join("hour.wav");
    wav(&source, 16_000, 1, 3600.0);
    let formats: [(&str, &[&str], f64); 5] = [
        ("wav", &[], 0.2),
        ("mp3", &["-q:a", "6"], 34.0),
        ("flac", &["-compression_level", "0"], 0.2),
        ("m4a", &["-c:a", "aac", "-aac_coder", "fast"], 70.0),
        ("opus", &["-compression_level", "0"], 0.2),
    ];
    std::thread::scope(|s| {
        for (name, args, off) in formats {
            let (d, source) = (&d, &source);
            s.spawn(move || {
                let path = if name == "wav" { source.clone() } else { d.0.join(format!("a.{name}")) };
                if name != "wav" && !ffmpeg(args, source, &path) {
                    return println!("{name}: this ffmpeg can't make it");
                }
                let t = Instant::now();
                let mut r = Rig::open(&path);
                let opened = t.elapsed();
                let n = r.p.now();
                assert!((n.length.unwrap().seconds - 3600.0).abs() < 1.0, "{name}: {n:?}");
                r.p.play();
                let mut times = Vec::new();
                for to in [3500.0, 10.0, 1800.0, 3599.0] {
                    times.push(r.seek(to));
                    let l = lag(&r.hear(7200)[2400..], to + 0.05);
                    assert!(l.0.abs() <= off && l.1 > 0.85, "{name} at {to}: {l:?}");
                }
                println!("{name}, {} MB: opened in {opened:.0?}, seeks {times:.0?}", fs::metadata(&path).unwrap().len() >> 20);
                assert!(times.iter().all(|t| *t < Duration::from_secs(3)));
                r.hear_all();
                assert!((r.p.now().position - 3600.0).abs() < 1.0);
            });
        }
    });
}

#[test]
fn damaged_files_do_no_harm() {
    let d = Folder::new("damaged");
    let source = d.0.join("source.wav");
    wav(&source, 44_100, 2, 4.0);
    each_format(|name, args, _| {
        let mut seed = 77u64;
        let mut dice = |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % n
        };
        let path = d.0.join(format!("a.{name}"));
        if !ffmpeg(args, &source, &path) {
            return;
        }
        let whole = fs::read(&path).unwrap();
        let mut ends = Vec::new();
        for case in 0..8 {
            let mut bytes = whole.clone();
            match case {
                0 => bytes.truncate(whole.len() * 6 / 10),
                1 => bytes.truncate(100),
                2 => bytes.clear(),
                3 => (whole.len() / 3..whole.len() / 2).for_each(|i| bytes[i] = 0),
                // The header, with sizes that say anything.
                4 | 5 => (0..12).for_each(|_| bytes[dice(400)] = [0, 255, 127][dice(3)]),
                6 => (0..3).for_each(|_| bytes[dice(whole.len())] = dice(256) as u8),
                _ => (0..whole.len() / 300).for_each(|_| bytes[dice(whole.len())] = dice(256) as u8),
            }
            fs::write(&path, bytes).unwrap();
            let mut r = Rig::open(&path);
            r.p.play();
            r.hear(2000);
            r.p.seek(2.5);
            r.wait(|n| n.position != 2.5 || !matches!(n.phase, Phase::Playing | Phase::Paused) || n.length.is_some());
            let heard = r.hear_all();
            let n = r.p.now();
            assert!(matches!(n.phase, Phase::Finished | Phase::Failed(_)), "{name} {case}: {n:?}");
            assert!(heard < 10.0);
            ends.push(match n.phase {
                Phase::Failed(why) => why.to_string(),
                _ => format!("{heard:.1}"),
            });
        }
        println!("{name}: {ends:?}");
    });
}

#[test]
fn what_cannot_be_played_says_why() {
    let d = Folder::new("why");
    let file = |name: &str, content: &[u8]| {
        let p = d.0.join(name);
        fs::write(&p, content).unwrap();
        p
    };
    let why = |p: &Path| Rig::open(p).p.now().phase;
    assert_eq!(why(&file("a.mid", b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk")), Phase::Failed(Trouble::Midi.why()));
    assert_eq!(why(&d.0.join("none.mp3")), Phase::Failed(Trouble::Missing.why()));
    assert_eq!(why(&d.0), Phase::Failed(Trouble::NotAFile.why()));
    let unknown = if Command::new("ffprobe").output().is_ok() { Trouble::Unknown } else { Trouble::NoFfmpeg };
    assert_eq!(why(&file("text.mp3", &b"just some words\n".repeat(1000))), Phase::Failed(unknown.why()));
    assert_eq!(why(&file("empty.wav", b"")), Phase::Failed(unknown.why()));
    // Playlists could lead ffmpeg to other files, or into the network.
    file("secret.wav", b"");
    for list in ["#EXTM3U\n#EXTINF:1,\nsecret.wav\n", "ffconcat version 1.0\nfile secret.wav\n"] {
        assert!(matches!(why(&file("list.aac", list.as_bytes())), Phase::Failed(_)));
    }
    let fifo = d.0.join("fifo.mp3");
    let name = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    assert_eq!(why(&fifo), Phase::Failed(Trouble::NotAFile.why()));
}

#[test]
fn tags_and_wrong_headers() {
    let d = Folder::new("tags");
    let (source, mp3) = (d.0.join("source.wav"), d.0.join("a.mp3"));
    wav(&source, 44_100, 2, 3.0);
    // A recording that was cut off: the header knows no size.
    let mut bytes = fs::read(&source).unwrap();
    bytes[4..8].fill(255);
    bytes[40..44].fill(255);
    let cut = d.0.join("cut.wav");
    fs::write(&cut, &bytes).unwrap();
    let mut r = Rig::open(&cut);
    let l = r.p.now().length.unwrap();
    assert!(l.estimated && (l.seconds - 3.0).abs() < 0.01, "{l:?}");
    r.hear_all();
    let l = r.p.now().length.unwrap();
    assert!(!l.estimated && (l.seconds - 3.0).abs() < 0.01, "{l:?}");

    if !ffmpeg(&["-b:a", "128k", "-id3v2_version", "0"], &source, &mp3) {
        return;
    }
    // A tag of 80 MB: more than is ever read for opening.
    let size = 80usize << 20;
    let mut tagged = b"ID3\x04\0\0".to_vec();
    tagged.extend([21, 14, 7, 0].map(|s| (size >> s) as u8 & 127));
    tagged.resize(size + 10, 0);
    tagged.extend(fs::read(&mp3).unwrap());
    fs::write(&mp3, tagged).unwrap();
    let t = Instant::now();
    let mut r = Rig::open(&mp3);
    println!("80 MB tag: {:.0?}", t.elapsed());
    r.p.play();
    assert!(lag(&r.hear(7200)[2400..], 0.05).0.abs() < 0.2);
}

#[test]
fn one_at_a_time() {
    let d = Folder::new("one");
    let (a, b) = (d.0.join("a.wav"), d.0.join("b.wav"));
    wav(&a, 48_000, 2, 5.0);
    wav(&b, 22_050, 1, 2.0);
    let mut r = Rig::new();
    let empty = Now { phase: Phase::Empty, position: 0.0, length: None };
    r.p.play();
    r.p.seek(3.0);
    r.p.pause();
    assert_eq!((r.p.now(), r.p.engine.is_none()), (empty, true));
    // Wanted before it is there.
    r.p.open(&a);
    r.p.seek(2.0);
    r.p.play();
    assert_eq!(r.p.now().position, 2.0);
    r.wait(|n| n.phase == Phase::Playing);
    assert!(lag(&r.hear(7200)[2400..], 2.05).0.abs() < 0.1);
    r.p.pause();
    r.pull(1000);
    let at = r.p.now();
    assert_eq!((at.phase, r.pull(1000)), (Phase::Paused, vec![[0.0; 2]; 1000]));
    assert_eq!(r.p.now(), at);
    r.p.seek(4.0);
    r.p.seek(1.0);
    r.p.seek(f64::NAN);
    r.p.seek(3.0);
    r.wait(|_| true);
    r.seek(3.0);
    assert_eq!((r.p.now().phase, r.p.now().position), (Phase::Paused, 3.0));
    // Another one takes its place, and starts paused.
    r.p.play();
    r.hear(1000);
    r.p.open(&b);
    assert_eq!(r.p.now().position, 0.0);
    let n = r.wait(|n| n.phase != Phase::Opening);
    assert_eq!((n.phase, n.length), (Phase::Paused, Some(Length { seconds: 2.0, estimated: false })));
    // To the end and beyond.
    r.p.play();
    r.p.seek(99.0);
    assert_eq!(r.wait(|n| n.phase == Phase::Finished).position, 2.0);
    r.seek(1.0);
    assert_eq!(r.p.now().phase, Phase::Paused, "after the end, a seek doesn't start it");
    r.p.play();
    let heard = r.hear_all();
    assert!((heard - 1.0).abs() < 0.01, "{heard}");
    r.p.stop();
    assert_eq!(r.p.now(), empty);
    for _ in 0..50 {
        r.p.open(&a);
        r.p.play();
        r.p.open(&b);
    }
    r.p.stop();
    r.p.open(&b);
    assert_eq!(r.wait(|n| n.phase != Phase::Opening).length.unwrap().seconds, 2.0);
}

/// Pause, seek, another file and stop while it plays: no jump that isn't in the sound itself.
#[test]
fn no_clicks() {
    let d = Folder::new("clicks");
    let (a, b) = (d.0.join("a.wav"), d.0.join("b.wav"));
    wav(&a, 48_000, 2, 30.0);
    wav(&b, 44_100, 2, 30.0);
    let mut r = Rig::open(&a);
    let e = r.p.engine.as_ref().unwrap();
    let (ring, ears) = (e.ring.clone(), r.ears.lock().unwrap().clone().unwrap());
    ring.asleep.store(false, SeqCst);
    let ends = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop = ends.clone();
    let listener = std::thread::spawn(move || {
        let mut all = Vec::new();
        while !stop.load(SeqCst) {
            let mut part = [[0.0; 2]; 256];
            ears.0.lock().unwrap().fill(&mut part);
            all.extend(part);
            std::thread::sleep(Duration::from_millis(1));
        }
        all
    });
    let beat = || std::thread::sleep(Duration::from_millis(60));
    r.p.play();
    for i in 0..5 {
        beat();
        r.p.seek(3.0 * i as f64);
        beat();
        r.p.pause();
        beat();
        r.p.play();
        beat();
        r.p.open(if i % 2 == 0 { &b } else { &a });
        r.p.play();
    }
    beat();
    r.p.stop();
    beat();
    ends.store(true, SeqCst);
    let all = listener.join().unwrap();
    let step = |v: &mut dyn Iterator<Item = f32>| {
        let v: Vec<f32> = v.collect();
        v.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    };
    let natural = step(&mut (0..480_000).map(|i| signal(i as f64 / RATE as f64)));
    let heard = step(&mut all.iter().map(|f| f[0]));
    println!("steepest: {natural:.3} in the sound, {heard:.3} heard");
    assert!(all.iter().any(|f| f[0].abs() > 0.3) && heard <= natural + 0.01);
}

/// `cargo test -- --ignored pipewire_playback`, with `XDG_RUNTIME_DIR`, `PIPEWIRE_RUNTIME_DIR` and
/// a server of its own that has a null sink, never with the user's. It must be told so.
#[test]
#[ignore]
fn pipewire_playback() {
    assert_eq!(std::env::var("UNDERWORLD_TEST_PIPEWIRE").as_deref(), Ok("private"), "only with a server of its own");
    let d = Folder::new("pipewire");
    let a = d.0.join("a.wav");
    wav(&a, 44_100, 2, 20.0);
    let mut p = Player::new();
    p.open(&a);
    p.play();
    let sleep = |ms| std::thread::sleep(Duration::from_millis(ms));
    let t = Instant::now();
    while p.now().position == 0.0 {
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", p.now());
        sleep(1);
    }
    println!("first sound after {:.0?}", t.elapsed());
    let (from, t) = (p.now().position, Instant::now());
    sleep(2000);
    let speed = (p.now().position - from) / t.elapsed().as_secs_f64();
    println!("speed {speed:.3}");
    assert!((speed - 1.0).abs() < 0.05);
    p.seek(10.0);
    sleep(500);
    let at = p.now().position;
    assert!((10.2..10.6).contains(&at), "{at}");
    p.pause();
    sleep(4500);
    let ring = p.engine.as_ref().unwrap().ring.clone();
    assert!(ring.asleep.load(SeqCst), "the device may sleep");
    let at = p.now().position;
    p.play();
    sleep(500);
    assert!((0.3..0.6).contains(&(p.now().position - at)));
    p.seek(19.8);
    sleep(700);
    assert_eq!(p.now().phase, Phase::Finished);
    println!("kill the server now");
    let t = Instant::now();
    while !matches!(p.now().phase, Phase::Failed(_)) && t.elapsed() < Duration::from_secs(8) {
        sleep(50);
    }
    println!("{:?}", p.now().phase);
    assert_eq!(p.now().phase, Phase::Failed(NO_OUTPUT));
    p.open(&a);
    sleep(300);
    println!("{:?}", p.now().phase);
}

#[test]
fn a_scratch_is_only_a_gap() {
    let d = Folder::new("scratch");
    let source = d.0.join("source.wav");
    wav(&source, 44_100, 2, 10.0);
    each_format(|name, args, _| {
        let path = d.0.join(format!("a.{name}"));
        if !ffmpeg(args, &source, &path) {
            return;
        }
        let mut bytes = fs::read(&path).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle..middle + 40].fill(0x55);
        fs::write(&path, bytes).unwrap();
        let mut r = Rig::open(&path);
        let heard = r.hear_all();
        println!("{name}: {heard:.2} of 10 s");
        assert!(r.p.now().phase == Phase::Finished && heard > 8.5, "{name}: {heard} {:?}", r.p.now());
    });
}
