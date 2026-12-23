//! With films that ffmpeg makes on the spot. Without ffmpeg they are skipped.

use std::process::Command;
use std::time::Duration;

use super::*;

pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("underworld-film-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    /// None without ffmpeg, or if it can't make this.
    pub fn make(&self, name: &str, args: &str) -> Option<PathBuf> {
        let to = self.0.join(name);
        let done = Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y"]).args(args.split_whitespace()).arg(&to).current_dir(&self.0).output().ok()?;
        if !done.status.success() {
            println!("skipped: {name}: {}", String::from_utf8_lossy(&done.stderr));
        }
        done.status.success().then_some(to)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn wait(what: &str, mut until: impl FnMut() -> bool) {
    let t = Instant::now();
    while !until() {
        assert!(t.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn open(path: &Path) -> Film {
    let f = Film::open(path, in_memory(), LARGEST);
    wait("opens", || f.gathered());
    f
}

/// The first and the last pixel.
fn pixels(f: &Film) -> [[u8; 4]; 2] {
    let s = f.shown().unwrap();
    let last = s.size.0 as usize * s.size.1 as usize * 4 - 4;
    [0, last].map(|at| unsafe { std::ptr::read(s.store.place(s.place).add(at).cast()) })
}

pub fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// Its brightness tells the second: 20 for each.
const STEPS: &str = "-f lavfi -i color=black:s=64x64:r=25:d=6,format=gray,geq=lum='20*floor(T)+20' -c:v ffv1 -pix_fmt gray";

#[test]
fn each_time_has_its_frame_also_after_a_seek() {
    let d = Folder::new("times");
    let Some(p) = d.make("a.mkv", STEPS) else { return };
    let mut f = open(&p);
    let facts = f.facts().unwrap();
    assert_eq!((facts.size, facts.rate, facts.sound, facts.seconds), (Some((64, 64)), (25, 1), false, Some(6.0)));
    let level = |f: &Film| (pixels(f)[0][0] as f64 / 255.0 * 220.0 / 20.0).round() as i32;
    let mut last = 0;
    let mut t = 0.0;
    while t < 1.5 {
        wait("goes on", || !f.shared.lock().ready.is_empty());
        f.pick(t);
        let now = level(&f);
        assert!(now >= last);
        last = now;
        t += 0.02;
    }
    let (a, b) = (level(&f), pixels(&f)[0]);
    assert_eq!(b[3], 255, "nothing shines through");
    f.seek(4.5);
    assert!(!f.settled());
    wait("settles", || f.settled());
    f.pick(4.5);
    assert!(level(&f) > a + 1, "{} after {a}", level(&f));
    f.seek(5.9);
    wait("ends", || f.shared.lock().ended);
    f.pick(7.0);
    assert!(f.over() && f.trouble().is_none());
    // Back from the end.
    f.seek(0.0);
    wait("settles", || f.settled());
    f.pick(0.0);
    assert!(level(&f) < a && !f.over());
}

#[test]
fn a_slow_loop_drops_frames_and_a_paused_film_waits_in_little_memory() {
    let d = Folder::new("drops");
    let Some(p) = d.make("a.mkv", STEPS) else { return };
    let mut f = open(&p);
    for i in 0..10 {
        wait("goes on", || f.shared.lock().free.is_empty());
        f.pick(i as f64 * 0.12);
    }
    assert!((15..30).contains(&f.dropped()), "{}", f.dropped());
    let pid = f.pid().unwrap();
    wait("full", || f.shared.lock().free.is_empty());
    std::thread::sleep(Duration::from_millis(100));
    assert!(alive(pid) && f.shared.lock().ready.len() < PLACES);
    assert!(!f.late(9.0), "there are some left");
}

#[test]
fn no_program_stays_behind() {
    let d = Folder::new("ends");
    let Some(p) = d.make("a.mkv", STEPS) else { return };
    let mut f = open(&p);
    let mut pids = vec![f.pid().unwrap()];
    for i in 0..10 {
        f.seek(i as f64 * 0.3);
        if i % 3 == 0 {
            wait("settles", || f.settled());
            pids.extend(f.pid());
        }
    }
    wait("settles", || f.settled());
    pids.extend(f.pid());
    drop(f);
    wait("all have ended", || !pids.iter().any(|p| alive(*p)));
}

#[test]
fn frames_come_upright_with_square_pixels() {
    let d = Folder::new("shapes");
    let Some(p) = d.make("a.mp4", "-f lavfi -i testsrc2=s=320x180:r=30:d=1 -c:v mpeg4") else { return };
    let turned = d.make("turned.mp4", &format!("-display_rotation 90 -i {} -c copy", p.display())).unwrap();
    assert_eq!(open(&turned).facts().unwrap().size, Some((180, 320)));
    let wide = d.make("wide.mkv", "-f lavfi -i testsrc2=s=720x576:r=25:d=1,setsar=64/45 -c:v ffv1").unwrap();
    assert_eq!(open(&wide).facts().unwrap().size, Some((1024, 576)));
    let large = d.make("large.mp4", "-f lavfi -i testsrc2=s=2560x1440:r=5:d=1 -c:v mpeg4").unwrap();
    assert_eq!(open(&large).facts().unwrap().size, Some((1280, 720)));
    let tiny = d.make("tiny.mkv", "-f lavfi -i testsrc2=s=2x2:r=5:d=1 -c:v ffv1").unwrap();
    let mut f = open(&tiny);
    f.pick(0.0);
    assert_eq!(f.shown().unwrap().size, (2, 2));
}

#[test]
fn odd_files_say_what_is_wrong() {
    let d = Folder::new("odd");
    let Some(p) = d.make("a.mp4", "-f lavfi -i testsrc2=s=320x180:r=30:d=2 -c:v mpeg4") else { return };
    let trouble = |p: &Path| {
        let f = Film::open(p, in_memory(), LARGEST);
        wait("says something", || f.gathered());
        f.trouble()
    };
    let bytes = std::fs::read(&p).unwrap();
    let write = |name: &str, b: &[u8]| {
        let p = d.0.join(name);
        std::fs::write(&p, b).unwrap();
        p
    };
    // Its table is at the end.
    assert_eq!(trouble(&write("cut.mp4", &bytes[..bytes.len() / 2])), Some(Trouble::Damaged));
    assert_eq!(trouble(&write("empty.mp4", b"")), Some(Trouble::Damaged));
    assert_eq!(trouble(&write("noise.mp4", &[7; 5000])), Some(Trouble::Damaged));
    assert_eq!(trouble(&d.0.join("none.mp4")), Some(Trouble::Missing));
    assert_eq!(trouble(&d.0), Some(Trouble::NotAFile));
    // A list of other files is not opened.
    let list = write("list.mp4", format!("ffconcat version 1.0\nfile {}\n", p.display()).as_bytes());
    assert_eq!(trouble(&list), Some(Trouble::Unknown));
    let web = write("web.mp4", b"#EXTM3U\n#EXTINF:1,\nhttp://127.0.0.1:9/a.ts\n");
    assert!(trouble(&web).is_some());
    // It is gone while it plays: what is open stays open.
    let mut f = open(&p);
    std::fs::remove_file(&p).unwrap();
    f.seek(1.0);
    wait("settles", || f.settled());
    f.pick(1.0);
    assert!(f.trouble().is_none() && f.shown().is_some());
}

#[test]
fn uneven_frames_keep_their_times() {
    let d = Folder::new("uneven");
    // Second 0 to 1 has 25 frames, then one each half second.
    let args = "-f lavfi -i color=black:s=64x64:r=50:d=4,format=gray,geq=lum='20*floor(T)+20',select='if(lt(t,1),not(mod(n,2)),not(mod(n,25)))' -fps_mode passthrough -c:v ffv1 -pix_fmt gray";
    let Some(p) = d.make("a.mkv", args) else { return };
    let mut f = open(&p);
    assert!(f.facts().unwrap().rate.0 >= 50);
    let mut levels = Vec::new();
    for i in 0..75 {
        let t = i as f64 * 0.05;
        wait("goes on", || f.shared.lock().ready.back().is_some_and(|r| r.0 >= t) || f.shared.lock().ended || { f.pick(t - 0.03); false });
        f.pick(t);
        levels.push((t, pixels(&f)[0][0]));
    }
    for w in levels.windows(2).filter(|w| w[0].1 != w[1].1) {
        assert!((w[1].0 - w[1].0.round()).abs() < 0.06, "changes at {}", w[1].0);
    }
    assert_ne!(levels[0].1, levels[74].1);
}

#[test]
fn rates_are_even() {
    let r = |a, b| steady(Some(a), Some(b));
    assert_eq!(r((25, 1), (25, 1)), (25, 1));
    assert_eq!(r((60000, 1001), (60000, 1001)), (60000, 1001));
    assert_eq!(r((120, 1), (120, 1)), (120, 2));
    assert_eq!(r((90000, 1), (247, 10)), (60, 1));
    assert_eq!(steady(None, None), (60, 1));
}
