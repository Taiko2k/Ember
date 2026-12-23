//! With the installed ffmpeg, on videos that it makes itself; without one they do nothing.

use std::process::Command;

use super::super::gizmo::Doing;
use super::*;

struct Bench {
    dir: PathBuf,
    it: Option<Converter>,
    /// What it said last, of its first object.
    bars: Vec<Bar>,
    board: Board,
    picture: bool,
    results: Vec<PathBuf>,
    failed: Vec<String>,
    /// Activations that are over.
    over: Vec<u64>,
}

fn has_ffmpeg() -> bool {
    let there = ["ffmpeg", "ffprobe"].iter().all(|p| Command::new(p).arg("-version").output().is_ok());
    if !there {
        eprintln!("skipped: no ffmpeg");
    }
    there
}

impl Bench {
    fn new(name: &str, reserve: u64) -> Self {
        let dir = std::env::temp_dir().join(format!("underworld-convert-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let mut it = Converter::with_reserve(Temp::spawn(dir.join("temporary")), dir.join("config/video-converter.json"), reserve);
        it.ask(Ask::Taken { object: 1, gizmo: VIDEO.into(), tag: None });
        let mut b = Self { dir, it: Some(it), bars: Vec::new(), board: Board::default(), picture: false, results: Vec::new(), failed: Vec::new(), over: Vec::new() };
        b.until("its settings", |b| !b.board.settings.is_empty() && !b.board.settings[0].choices.is_empty());
        b
    }

    fn make(&self, name: &str, args: &str) -> PathBuf {
        let out = self.dir.join(name);
        let made = Command::new("ffmpeg").args(["-nostdin", "-v", "error", "-y"]).args(args.split(' ')).arg(&out).current_dir(&self.dir).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        out
    }

    /// With a tone.
    fn video(&self, name: &str, size: &str, seconds: u32, more: &str) -> PathBuf {
        self.make(name, &format!("-f lavfi -i testsrc2=s={size}:r=30:d={seconds} -f lavfi -i sine=440:d={seconds} -preset ultrafast{more}"))
    }

    fn ask(&mut self, ask: Ask) {
        self.it.as_mut().unwrap().ask(ask);
    }

    fn listen(&mut self) {
        while let Some(say) = self.it.as_mut().unwrap().poll() {
            match say {
                Say::Queue { bars, .. } => self.bars = bars,
                Say::Board { board, .. } => self.board = *board,
                Say::Picture { png, .. } => self.picture = !png.is_empty(),
                Say::Made { files, .. } => self.results.extend(files),
                Say::Result { job, files, .. } => {
                    self.results.extend(files);
                    self.over.push(job);
                }
                Say::Failed { job, text, .. } => {
                    self.failed.push(text);
                    self.over.extend(job);
                }
                other => panic!("{other:?}"),
            }
        }
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(120);
        loop {
            self.listen();
            if done(self) {
                return;
            }
            assert!(Instant::now() < end, "{what}: {:?} {:?} {:?}", self.board.outcome, self.bars, self.failed);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn connect(&mut self, files: &[&PathBuf]) {
        // What it said before is no answer to this.
        self.ask(Ask::Input { object: 1, input: INPUT.into(), value: Value::None });
        self.until("nothing", |b| b.board.empty);
        self.ask(Ask::Input { object: 1, input: INPUT.into(), value: Value::Files(files.iter().map(|f| (*f).clone()).collect()) });
        self.until("the facts", |b| !b.board.empty && (b.board.problem || b.board.ready));
    }

    fn choose(&mut self, option: &str, choice: &str) {
        self.ask(Ask::Choose { object: 1, option: option.into(), choice: choice.into() });
    }

    fn convert(&mut self, run: u64) -> PathBuf {
        self.ask(Ask::Run { job: run, object: 1 });
        self.until("a result", |b| b.over.contains(&run));
        assert!(self.failed.is_empty(), "{:?} {:?}", self.failed, self.bars);
        self.results.last().unwrap().clone()
    }

    /// Files in the temporary folder, and programs that run in it.
    fn left(&self) -> (Vec<PathBuf>, usize) {
        let root = self.dir.join("temporary/underworld");
        let entries = std::fs::read_dir(&root).into_iter().flatten().flatten().flat_map(|e| {
            let inside: Vec<PathBuf> = std::fs::read_dir(e.path()).into_iter().flatten().flatten().map(|f| f.path()).collect();
            if inside.is_empty() { vec![e.path()] } else { inside }
        });
        let procs = std::fs::read_dir("/proc").unwrap().flatten().filter(|p| std::fs::read_link(p.path().join("cwd")).is_ok_and(|c| c.starts_with(&self.dir)));
        (entries.collect(), procs.count())
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.it = None;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn facts(file: &Path) -> Facts {
    work::look(&work::open(file).unwrap(), &Stop::default()).unwrap()
}

fn tags(file: &Path) -> String {
    let out = Command::new("ffprobe").args(["-v", "error", "-show_format", "-show_streams"]).arg(file).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into()
}

#[test]
fn every_format_comes_out_as_it_says() {
    if !has_ffmpeg() {
        return;
    }
    let mut b = Bench::new("formats", 0);
    let clip = b.video("clip.mp4", "640x360", 2, "");
    let before = std::fs::read(&clip).unwrap();
    b.connect(&[&clip]);
    assert_eq!((b.board.title.as_str(), b.board.facts.starts_with("640 × 360  ·  0:02  ·  H.264  ·  "), b.board.ready), ("clip.mp4", true, true));
    b.until("the picture", |b| b.picture);
    let offered: Vec<String> = b.board.settings[1].choices.iter().map(|c| c.id.clone()).collect();
    for (run, (format, codec, ending)) in (1..).zip([("mp4", "h264", "clip.mp4"), ("hevc", "hevc", "clip.mp4"), ("vp9", "vp9", "clip.webm"), ("av1", "av1", "clip.webm"), ("mkv", "h264", "clip.mkv"), ("gif", "gif", "clip.gif")]) {
        if !offered.contains(&format.into()) {
            continue;
        }
        b.choose("format", format);
        b.choose("size", "480");
        let made = b.convert(run);
        let f = facts(&made);
        let p = f.picture.unwrap();
        assert_eq!((p.codec.as_str(), p.size, made.file_name().unwrap().to_str().unwrap()), (codec, (640, 360), ending), "never enlarged");
        assert!((f.seconds.unwrap() - 2.0).abs() < 0.2, "{format}: {:?}", f.seconds);
        assert_eq!(f.sound.len(), usize::from(format != "gif"));
    }
    b.choose("preset", "audio");
    let made = b.convert(20);
    let f = facts(&made);
    assert!(f.picture.is_none() && f.sound.len() == 1 && made.ends_with("clip.m4a"));
    assert_eq!(std::fs::read(&clip).unwrap(), before, "the original is only read");
    let (files, procs) = b.left();
    assert!(procs == 0 && files.len() == b.results.len() && files.iter().all(|f| b.results.contains(f)), "{files:?}");
    // The next one has the last settings.
    b.ask(Ask::Taken { object: 1, gizmo: VIDEO.into(), tag: None });
    b.until("the settings", |b| b.board.empty && b.board.settings[0].picks.chosen.as_deref() == Some("audio"));
}

#[test]
fn unusual_videos() {
    if !has_ffmpeg() {
        return;
    }
    let mut b = Bench::new("unusual", 0);
    // Turned, with a place, from a phone.
    let flat = b.video("flat.mp4", "1280x720", 1, "");
    let phone = b.make("phone.mp4", &format!("-display_rotation 90 -i {} -c copy -metadata location=+12.3+045.6/ -metadata title=Mine", flat.display()));
    assert!(tags(&phone).contains("+12.3"));
    b.connect(&[&phone]);
    b.choose("preset", "small");
    let made = b.convert(1);
    assert_eq!(facts(&made).picture.unwrap().size, (720, 1280));
    assert!(!tags(&made).contains("+12.3") && !tags(&made).contains("Mine"));
    b.choose("preset", "high");
    let made = b.convert(2);
    assert!(!tags(&made).contains("+12.3") && tags(&made).contains("Mine"), "{}", tags(&made));

    // Odd sizes, an uneven rate, no sound, no length.
    let odd = b.make("odd.mkv", "-f lavfi -i testsrc=s=321x181:r=30:d=2 -vf select='not(mod(n\\,3))+lt(n\\,20)' -fps_mode vfr -c:v ffv1 -live 1");
    b.connect(&[&odd]);
    b.choose("preset", "high");
    let f = facts(&b.convert(3));
    assert_eq!((f.picture.unwrap().size, f.sound.len()), ((320, 180), 0));
    b.choose("preset", "audio");
    b.until("why not", |b| b.board.problem);
    assert_eq!(b.board.outcome, "It has no sound");

    // Two languages with subtitles: an MKV keeps them.
    std::fs::write(b.dir.join("s.srt"), "1\n00:00:00,100 --> 00:00:01,000\nHello\n").unwrap();
    let many = b.make("many.mp4", "-f lavfi -i testsrc2=s=320x180:d=1 -f lavfi -i sine=440:d=1 -f lavfi -i sine=880:d=1 -i s.srt -map 0 -map 1 -map 2 -map 3 -c:s mov_text -shortest");
    b.connect(&[&many]);
    b.choose("format", "mkv");
    let f = facts(&b.convert(4));
    assert_eq!((f.sound.len(), f.subtitles.len()), (2, 1));
    b.choose("preset", "share");
    b.until("the notes", |b| ["Subtitles", "2 sound tracks"].iter().all(|n| b.board.notes.iter().any(|m| m.contains(n))));
    let f = facts(&b.convert(5));
    assert_eq!((f.sound.len(), f.subtitles.len()), (1, 0));

    // HDR.
    if b.board.settings[1].choices.iter().any(|c| c.id == "hevc") {
        let hdr = b.make("hdr.mp4", "-f lavfi -i testsrc2=s=320x180:d=1 -vf format=yuv420p10le -c:v libx265 -x265-params log-level=none:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc -color_primaries bt2020 -color_trc smpte2084 -colorspace bt2020nc");
        assert!(facts(&hdr).picture.unwrap().hdr());
        b.connect(&[&hdr]);
        assert!(b.board.notes.iter().any(|n| n.contains("HDR")));
        b.until("the picture", |b| b.picture);
        assert!(!facts(&b.convert(6)).picture.unwrap().hdr());
        b.choose("preset", "gif");
        b.convert(7);
    }
    // One that ends in the middle.
    let mut half = std::fs::read(b.video("whole.mkv", "640x360", 6, "")).unwrap();
    half.truncate(half.len() / 2);
    let cut = b.dir.join("cut.mkv");
    std::fs::write(&cut, half).unwrap();
    b.connect(&[&cut]);
    b.choose("preset", "small");
    b.ask(Ask::Run { job: 8, object: 1 });
    b.until("why not", |b| b.over.contains(&8));
    assert!(b.bars[0].detail.contains("damaged"), "{:?}", b.bars);
}

#[test]
fn a_limit_is_kept() {
    if !has_ffmpeg() {
        return;
    }
    let mut b = Bench::new("limit", 0);
    // Noise is the worst there is.
    let noisy = b.make("noisy.mp4", "-f lavfi -i testsrc2=s=1280x720:r=30:d=30,noise=alls=70:allf=t -f lavfi -i sine=440:d=30 -preset ultrafast -crf 24 -shortest");
    b.connect(&[&noisy]);
    b.choose("preset", "under-10");
    let made = b.convert(1);
    let size = std::fs::metadata(&made).unwrap().len();
    assert!((5_000_000..=10_000_000).contains(&size), "{size}");
    b.choose("preset", "share");
    b.until("the most", |b| b.board.size.contains("at most") && !b.board.size.contains("10.0 MB"));
    let said = b.board.size.clone();
    let size = std::fs::metadata(b.convert(2)).unwrap().len();
    let most: f64 = said.rsplit("at most ").next().unwrap().trim_end_matches(" MB").parse().unwrap();
    assert!((size as f64) < most * 1e6 * 1.01, "{size}, {said}");
}

/// Long enough to be stopped on the way.
fn long(b: &Bench, name: &str) -> PathBuf {
    b.video(name, "1920x1080", 60, "")
}

#[test]
fn a_queue_goes_on_when_some_are_cancelled_or_fail() {
    if !has_ffmpeg() {
        return;
    }
    let mut b = Bench::new("queue", 0);
    let (slow, clip, bad) = (long(&b, "slow.mp4"), b.video("clip.mov", "320x180", 1, ""), b.dir.join("bad.mp4"));
    std::fs::write(&bad, vec![7; 5000]).unwrap();
    b.ask(Ask::Run { job: 90, object: 1 });
    b.until("what is missing", |b| b.over == [90]);
    assert_eq!(b.failed.drain(..).collect::<Vec<_>>(), ["Connect a video first"]);

    b.connect(&[&slow]);
    b.ask(Ask::Run { job: 1, object: 1 });
    // Settings are those of the moment.
    b.choose("preset", "gif");
    b.connect(&[&clip]);
    b.ask(Ask::Run { job: 2, object: 1 });
    b.choose("preset", "small");
    b.ask(Ask::Run { job: 3, object: 1 });
    b.until("three bars and some progress", |b| b.bars.len() == 3 && matches!(b.bars[0].doing, Doing::Running(Some(p)) if p > 0));
    assert_eq!(b.bars.iter().map(|x| format!("{} {}", x.label, x.detail)).collect::<Vec<_>>(), ["slow.mp4 MP4, 1080p", "clip.mov GIF, 480p", "clip.mov MP4, 720p"]);
    assert!(b.left().1 > 0);
    // A source may get another name while it waits.
    std::fs::rename(&clip, b.dir.join("renamed.mov")).unwrap();
    let stop = |b: &mut Bench, i: usize| {
        let action = format!("{STOP}{}", b.bars[i].id);
        b.ask(Ask::Action { object: 1, action });
    };
    stop(&mut b, 1);
    b.until("two bars", |b| b.bars.len() == 2 && b.over.contains(&2));
    stop(&mut b, 0);
    b.until("the end", |b| b.bars.is_empty() && b.over.contains(&3));
    assert!(b.over.contains(&1) && b.failed.is_empty());
    assert_eq!(b.results.iter().map(|r| r.file_name().unwrap().to_str().unwrap()).collect::<Vec<_>>(), ["clip.mp4"]);
    assert_eq!(b.left(), (b.results.clone(), 0), "nothing else is left");

    // Several at once: each comes out by itself, and one that fails stays.
    let clip = b.dir.join("renamed.mov");
    b.connect(&[&clip, &bad, &clip]);
    assert_eq!((b.board.title.as_str(), b.board.notes.clone(), b.board.ready), ("3 videos", vec!["1 of them can't be converted".to_owned()], true));
    b.results.clear();
    b.ask(Ask::Run { job: 4, object: 1 });
    b.until("the end", |b| b.over.contains(&4));
    b.until("one bar", |b| b.bars.len() == 1);
    assert_eq!((b.results.len(), b.bars[0].doing, b.bars[0].detail.as_str()), (2, Doing::Failed, "This video can't be read"));
    stop(&mut b, 0);
    b.until("no bar", |b| b.bars.is_empty());
    // Alone it isn't even tried.
    b.connect(&[&bad]);
    b.ask(Ask::Run { job: 5, object: 1 });
    b.until("why not", |b| b.over.contains(&5));
    assert_eq!((b.failed.last().unwrap().as_str(), b.bars.len()), ("This video can't be read", 0));
}

#[test]
fn nothing_is_left_when_the_gizmo_goes_or_underworld_quits() {
    if !has_ffmpeg() {
        return;
    }
    let mut b = Bench::new("quit", 0);
    let slow = long(&b, "slow.mp4");
    let runs = |b: &Bench| matches!(b.bars.first().map(|x| x.doing), Some(Doing::Running(Some(_))));
    for quit in [false, true] {
        b.bars.clear();
        b.connect(&[&slow]);
        b.ask(Ask::Run { job: 1, object: 1 });
        b.ask(Ask::Run { job: 2, object: 1 });
        b.until("progress", runs);
        assert!(b.left().1 > 0 && !b.left().0.is_empty());
        if quit {
            b.it = None;
        } else {
            b.ask(Ask::Gone { object: 1 });
            let end = Instant::now() + Duration::from_secs(5);
            while b.left() != (Vec::new(), 0) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(10));
            }
            b.ask(Ask::Taken { object: 1, gizmo: VIDEO.into(), tag: None });
        }
        assert_eq!(b.left(), (Vec::new(), 0));
    }
}

#[test]
fn a_full_disk_is_said_before_anything_is_written() {
    if !has_ffmpeg() {
        return;
    }
    let mut b = Bench::new("full", u64::MAX);
    let clip = b.video("clip.mp4", "320x180", 1, "");
    b.connect(&[&clip]);
    b.ask(Ask::Run { job: 1, object: 1 });
    b.until("why not", |b| b.over.contains(&1));
    b.until("its bar", |b| b.bars.first().is_some_and(|x| x.doing == Doing::Failed));
    assert_eq!((b.bars[0].detail.as_str(), b.left()), ("Not enough space on the disk", (Vec::new(), 0)));
}
