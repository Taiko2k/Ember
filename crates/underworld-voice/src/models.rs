//! Speech models: the known files, which one to use, and a resumable, verified downloader.
//!
//! The table below lists the whisper.cpp ggml models Underworld offers. Name, size and SHA-256 were
//! read from the Hugging Face API of the official whisper.cpp model repository
//! (`GET https://huggingface.co/api/models/ggerganov/whisper.cpp/tree/main`, field `lfs.oid` is the
//! SHA-256 of the file, `lfs.size` its byte size) and cross-checked with the `X-Linked-Size` /
//! `X-Linked-ETag` headers of a HEAD request on each `resolve/main/<file>` URL.
//!
//! The downloader runs on its own worker thread ([`Download`]); callers poll [`Download::poll`]
//! for events. Each file streams into `<name>.part` in the models directory (resuming with an
//! HTTP `Range` request if one exists), is verified against its SHA-256 and only then renamed to
//! its final name, so a half-written file is never mistaken for a model. Existing model files
//! are never touched.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::{models_dir, MODEL_FILE, PARTIAL_MODEL_FILE};

/// Where the models come from.
pub const BASE_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";

/// A known model file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelSpec {
    pub name: &'static str,
    pub bytes: u64,
    /// Lower-case hex SHA-256 of the whole file.
    pub sha256: &'static str,
}

pub const LARGE: ModelSpec = ModelSpec {
    name: MODEL_FILE, // ggml-large-v3-turbo.bin
    bytes: 1_624_555_275,
    sha256: "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69",
};
pub const MEDIUM: ModelSpec = ModelSpec {
    name: "ggml-large-v3-turbo-q5_0.bin",
    bytes: 574_041_195,
    sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
};
pub const SMALL: ModelSpec = ModelSpec {
    name: "ggml-small-q5_1.bin", // multilingual
    bytes: 190_085_487,
    sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
};
/// English-only model for live partial text (also usable as the main model, English only).
pub const PARTIAL: ModelSpec = ModelSpec {
    name: PARTIAL_MODEL_FILE, // ggml-base.en.bin
    bytes: 147_964_211,
    sha256: "a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002",
};

/// The three choices for the main (final text) model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelSize {
    Large,
    Medium,
    Small,
}

impl ModelSize {
    pub const ALL: [ModelSize; 3] = [ModelSize::Large, ModelSize::Medium, ModelSize::Small];

    pub fn spec(self) -> &'static ModelSpec {
        match self {
            ModelSize::Large => &LARGE,
            ModelSize::Medium => &MEDIUM,
            ModelSize::Small => &SMALL,
        }
    }

    /// Settings value: `large`, `medium` or `small`.
    pub fn as_str(self) -> &'static str {
        match self {
            ModelSize::Large => "large",
            ModelSize::Medium => "medium",
            ModelSize::Small => "small",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str().eq_ignore_ascii_case(s.trim()))
    }

    /// The default for a whisper backend ("hip", "vulkan", "cpu"): the biggest model that stays
    /// quick there. Unknown names count as CPU.
    pub fn default_for(backend: &str) -> Self {
        match backend {
            "hip" => ModelSize::Large,
            "vulkan" => ModelSize::Medium,
            _ => ModelSize::Small,
        }
    }

    /// The default for the backend this build was compiled with.
    pub fn default_size() -> Self {
        Self::default_for(crate::BACKEND)
    }
}

/// The spec of a model file name from the table.
pub fn spec_for_name(name: &str) -> Option<&'static ModelSpec> {
    [&LARGE, &MEDIUM, &SMALL, &PARTIAL].into_iter().find(|s| s.name == name)
}

/// The main model file to use in `dir`: the one for `preferred` if present, else another known
/// size that is present (largest first), else the path of the preferred one (not there yet).
pub fn resolve_main_model(dir: &Path, preferred: ModelSize) -> PathBuf {
    let present = |m: ModelSize| dir.join(m.spec().name).is_file();
    if present(preferred) {
        return dir.join(preferred.spec().name);
    }
    let m = ModelSize::ALL.into_iter().find(|m| present(*m)).unwrap_or(preferred);
    dir.join(m.spec().name)
}

/// The files to fetch for `size`, missing ones only, the partial model first (it is small, and
/// dictation can start on it). `want_partial` / `want_main` switch each off.
pub fn missing_in(dir: &Path, size: ModelSize, want_partial: bool, want_main: bool) -> Vec<ModelSpec> {
    let mut v = Vec::new();
    if want_partial && !dir.join(PARTIAL.name).is_file() {
        v.push(PARTIAL);
    }
    if want_main && !dir.join(size.spec().name).is_file() {
        v.push(*size.spec());
    }
    v
}

/// [`missing_in`] for the user's models directory.
pub fn missing(size: ModelSize, want_partial: bool, want_main: bool) -> Vec<ModelSpec> {
    missing_in(&models_dir(), size, want_partial, want_main)
}

// ---------------------------------------------------------------- downloading

/// One file to download.
#[derive(Clone, Debug)]
pub struct Item {
    /// File name inside the models directory.
    pub name: String,
    pub url: String,
    pub bytes: u64,
    pub sha256: String,
}

impl Item {
    pub fn from_spec(spec: &ModelSpec, base_url: &str) -> Self {
        Item { name: spec.name.to_string(), url: format!("{}/{}", base_url.trim_end_matches('/'), spec.name), bytes: spec.bytes, sha256: spec.sha256.to_string() }
    }
}

/// Where a download stands. `done` / `total` count bytes over all files of the job.
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    /// File being fetched.
    pub name: String,
    /// 0-based position of that file, and the number of files in the job.
    pub index: usize,
    pub files: usize,
    pub done: u64,
    pub total: u64,
    /// Smoothed download speed, bytes per second (0 until measured).
    pub bytes_per_sec: f64,
    /// The file is complete and being checked against its checksum.
    pub verifying: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Progress(Progress),
    /// One file is complete, verified and in place.
    FileDone { name: String },
    /// Every file is in place.
    Finished,
    /// Stopped by an error; `reason` is short and fit to show.
    Failed { reason: String },
    /// Stopped by [`Download::cancel`]; partial files are kept for a later resume.
    Cancelled,
}

/// A running download job.
pub struct Download {
    rx: Receiver<Event>,
    cancel: Arc<AtomicBool>,
}

impl Download {
    /// Starts fetching `items` one after another into `dir` on a worker thread.
    pub fn start(dir: PathBuf, items: Vec<Item>) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let c = cancel.clone();
        let spawned = std::thread::Builder::new().name("model-download".into()).spawn({
            let tx = tx.clone();
            move || run(&dir, &items, &c, &tx)
        });
        if let Err(e) = spawned {
            let _ = tx.send(Event::Failed { reason: format!("could not start the download thread: {e}") });
        }
        Download { rx, cancel }
    }

    /// Asks the worker to stop; a `Cancelled` event follows (the file in flight stays as `.part`).
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// Events since the last call (non-blocking).
    pub fn poll(&self) -> Vec<Event> {
        self.rx.try_iter().collect()
    }

    /// Blocks for the next event (tests, CLIs).
    pub fn wait(&self, timeout: Duration) -> Option<Event> {
        self.rx.recv_timeout(timeout).ok()
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        // A dropped handle must not leave a download running unseen.
        self.cancel.store(true, Ordering::SeqCst);
    }
}

/// Why a file failed, or that it was cancelled.
enum Stop {
    Cancelled,
    Failed(String),
}

fn fail<T>(s: impl Into<String>) -> Result<T, Stop> {
    Err(Stop::Failed(s.into()))
}

fn run(dir: &Path, items: &[Item], cancel: &AtomicBool, tx: &Sender<Event>) {
    let total: u64 = items.iter().map(|i| i.bytes).sum();
    let mut base = 0u64;
    let mut meter = Meter::new();
    for (index, item) in items.iter().enumerate() {
        let mut report = |done_in_file: u64, verifying: bool| {
            if let Some(bps) = meter.sample(base + done_in_file) {
                let _ = tx.send(Event::Progress(Progress { name: item.name.clone(), index, files: items.len(), done: base + done_in_file, total, bytes_per_sec: bps, verifying }));
            }
        };
        match fetch(dir, item, cancel, &mut report) {
            Ok(()) => {
                base += item.bytes;
                let _ = tx.send(Event::Progress(Progress { name: item.name.clone(), index, files: items.len(), done: base, total, bytes_per_sec: meter.speed(), verifying: false }));
                let _ = tx.send(Event::FileDone { name: item.name.clone() });
            }
            Err(Stop::Cancelled) => {
                let _ = tx.send(Event::Cancelled);
                return;
            }
            Err(Stop::Failed(reason)) => {
                log::warn!("[models] {}: {reason}", item.name);
                let _ = tx.send(Event::Failed { reason });
                return;
            }
        }
    }
    let _ = tx.send(Event::Finished);
}

/// Throttles progress events (4 a second) and smooths the speed.
struct Meter {
    last: Instant,
    last_bytes: Option<u64>,
    bps: f64,
}

impl Meter {
    fn new() -> Self {
        Meter { last: Instant::now(), last_bytes: None, bps: 0.0 }
    }

    /// `Some(speed)` when an event is due.
    fn sample(&mut self, bytes: u64) -> Option<f64> {
        let Some(prev) = self.last_bytes else {
            self.last_bytes = Some(bytes);
            self.last = Instant::now();
            return Some(self.bps);
        };
        let dt = self.last.elapsed();
        if dt < Duration::from_millis(250) {
            return None;
        }
        let inst = bytes.saturating_sub(prev) as f64 / dt.as_secs_f64();
        self.bps = if self.bps == 0.0 { inst } else { self.bps * 0.7 + inst * 0.3 };
        self.last = Instant::now();
        self.last_bytes = Some(bytes);
        Some(self.bps)
    }

    fn speed(&self) -> f64 {
        self.bps
    }
}

fn part_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.part"))
}

/// Free bytes on the file system of `dir` (`None` if unknown).
pub fn free_space(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: `c` is a valid NUL-terminated path and `st` is a properly sized out-parameter.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::statvfs(c.as_ptr(), &mut st) };
    (r == 0).then(|| (st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

fn mb(b: u64) -> u64 {
    b.div_ceil(1_000_000)
}

fn io_reason(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(libc::ENOSPC) => "the disk is full".to_string(),
        Some(libc::EDQUOT) => "disk quota exceeded".to_string(),
        Some(libc::EACCES) | Some(libc::EPERM) => "no permission to write the models folder".to_string(),
        _ => format!("file error: {e}"),
    }
}

fn net_reason(e: &ureq::Error) -> String {
    use ureq::Error as E;
    match e {
        E::StatusCode(c) => format!("the server answered HTTP {c}"),
        E::Io(io) if io.kind() == std::io::ErrorKind::TimedOut => "the connection timed out".to_string(),
        E::Timeout(_) => "the connection timed out".to_string(),
        E::HostNotFound | E::ConnectionFailed | E::Io(_) => "offline, or the server is unreachable".to_string(),
        E::Tls(_) | E::Rustls(_) | E::Pem(_) => "secure connection failed".to_string(),
        other => format!("network error: {other}"),
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_resolve(Some(Duration::from_secs(10)))
        .user_agent("underworld-voice")
        .build()
        .into()
}

/// Fetches one file into `dir`: resume, stream, verify, rename. A file already in place is left alone.
fn fetch(dir: &Path, item: &Item, cancel: &AtomicBool, report: &mut dyn FnMut(u64, bool)) -> Result<(), Stop> {
    let dest = dir.join(&item.name);
    if dest.is_file() {
        return Ok(());
    }
    fs::create_dir_all(dir).map_err(|e| Stop::Failed(io_reason(&e)))?;
    let part = part_path(dir, &item.name);
    let mut have = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if have > item.bytes {
        let _ = fs::remove_file(&part);
        have = 0;
    }
    if let Some(free) = free_space(dir) {
        let need = item.bytes - have;
        if free < need.saturating_add(16 << 20) {
            return fail(format!("not enough disk space: {} MB needed, {} MB free", mb(need), mb(free)));
        }
    }
    let ag = agent();
    let mut restarted = false;
    while have < item.bytes {
        if cancel.load(Ordering::SeqCst) {
            return Err(Stop::Cancelled);
        }
        let mut req = ag.get(&item.url);
        if have > 0 {
            req = req.header("Range", format!("bytes={have}-"));
        }
        let resp = req.call().map_err(|e| Stop::Failed(net_reason(&e)))?;
        let status = resp.status().as_u16();
        match status {
            206 => {
                let start = resp.headers().get("content-range").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("bytes ")).and_then(|v| v.split('-').next()).and_then(|v| v.trim().parse::<u64>().ok());
                if start != Some(have) {
                    return fail("the server sent the wrong part of the file");
                }
            }
            200 => {
                // The server ignored Range (or this is a fresh start): the body is the whole file.
                have = 0;
            }
            416 if !restarted => {
                // Our .part does not fit the file on the server: start over once.
                restarted = true;
                let _ = fs::remove_file(&part);
                have = 0;
                continue;
            }
            code => return fail(format!("the server answered HTTP {code}")),
        }
        let mut file = if have == 0 {
            File::create(&part)
        } else {
            OpenOptions::new().write(true).open(&part).and_then(|mut f| f.seek(SeekFrom::Start(have)).map(|_| f))
        }
        .map_err(|e| Stop::Failed(io_reason(&e)))?;
        let mut body = resp.into_body().into_reader();
        let mut buf = vec![0u8; 256 * 1024];
        report(have, false);
        loop {
            if cancel.load(Ordering::SeqCst) {
                let _ = file.flush();
                return Err(Stop::Cancelled);
            }
            let n = match body.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break, // connection lost: keep what we have, try to resume below
            };
            file.write_all(&buf[..n]).map_err(|e| Stop::Failed(io_reason(&e)))?;
            have += n as u64;
            report(have, false);
            if have >= item.bytes {
                break;
            }
        }
        file.flush().map_err(|e| Stop::Failed(io_reason(&e)))?;
        if have < item.bytes {
            // Short body: the connection dropped. The .part stays, so a retry resumes.
            return fail("the connection was lost");
        }
        if have > item.bytes {
            let _ = fs::remove_file(&part);
            return fail("the file is larger than expected");
        }
        file.sync_all().map_err(|e| Stop::Failed(io_reason(&e)))?;
    }
    // Verify.
    report(item.bytes, true);
    let digest = sha256_file(&part, cancel, &mut |n| report(n.min(item.bytes), true))?;
    if !digest.eq_ignore_ascii_case(&item.sha256) {
        let _ = fs::remove_file(&part);
        return fail("checksum mismatch: the download was corrupt and has been deleted");
    }
    fs::rename(&part, &dest).map_err(|e| Stop::Failed(io_reason(&e)))?;
    Ok(())
}

/// Lower-case hex SHA-256 of a file (cancellable).
fn sha256_file(path: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(u64)) -> Result<String, Stop> {
    let mut f = File::open(path).map_err(|e| Stop::Failed(io_reason(&e)))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut n_total = 0u64;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(Stop::Cancelled);
        }
        let n = f.read(&mut buf).map_err(|e| Stop::Failed(io_reason(&e)))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        n_total += n as u64;
        progress(n_total);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::Mutex;

    /// How the test server answers.
    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        Normal,
        IgnoreRange,
        NotFound,
        /// Sends only this many bytes of the body, then closes.
        Cut(usize),
    }

    struct Server {
        url: String,
        /// The `Range` header of each request (empty if none).
        ranges: Arc<Mutex<Vec<String>>>,
    }

    fn serve(data: Vec<u8>, mode: Mode) -> Server {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let ranges = Arc::new(Mutex::new(Vec::new()));
        let r2 = ranges.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                let mut rd = BufReader::new(s.try_clone().unwrap());
                let mut range = String::new();
                loop {
                    let mut line = String::new();
                    if rd.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        range = v.trim().to_string();
                    }
                }
                r2.lock().unwrap().push(range.clone());
                if mode == Mode::NotFound {
                    let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                let start: usize = if mode == Mode::IgnoreRange { 0 } else { range.trim_end_matches('-').parse().unwrap_or(0) };
                let body = &data[start.min(data.len())..];
                let head = if start > 0 {
                    format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", data.len() - 1, data.len(), body.len())
                } else {
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
                };
                let _ = s.write_all(head.as_bytes());
                let send = match mode {
                    Mode::Cut(n) => &body[..n.min(body.len())],
                    _ => body,
                };
                let _ = s.write_all(send);
            }
        });
        Server { url, ranges }
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("underworld-models-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn data(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 31 % 251) as u8).collect()
    }

    fn sha(d: &[u8]) -> String {
        Sha256::digest(d).iter().map(|b| format!("{b:02x}")).collect()
    }

    fn item(url: &str, d: &[u8]) -> Item {
        Item { name: "m.bin".into(), url: format!("{url}/m.bin"), bytes: d.len() as u64, sha256: sha(d) }
    }

    fn finish(dl: &Download) -> Vec<Event> {
        let mut all = Vec::new();
        while let Some(e) = dl.wait(Duration::from_secs(20)) {
            let end = matches!(e, Event::Finished | Event::Failed { .. } | Event::Cancelled);
            all.push(e);
            if end {
                break;
            }
        }
        all
    }

    #[test]
    fn downloads_verifies_and_renames() {
        let d = data(1_000_000);
        let srv = serve(d.clone(), Mode::Normal);
        let dir = tmp("ok");
        let dl = Download::start(dir.clone(), vec![item(&srv.url, &d)]);
        let ev = finish(&dl);
        assert_eq!(ev.last(), Some(&Event::Finished), "{ev:?}");
        assert!(ev.contains(&Event::FileDone { name: "m.bin".into() }));
        assert_eq!(fs::read(dir.join("m.bin")).unwrap(), d);
        assert!(!dir.join("m.bin.part").exists());
        let last = ev.iter().rev().find_map(|e| if let Event::Progress(p) = e { Some(p.clone()) } else { None }).unwrap();
        assert_eq!((last.done, last.total), (1_000_000, 1_000_000));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn resumes_from_a_part_file_with_a_range_request() {
        let d = data(700_000);
        let srv = serve(d.clone(), Mode::Normal);
        let dir = tmp("resume");
        fs::write(dir.join("m.bin.part"), &d[..300_000]).unwrap();
        let ev = finish(&Download::start(dir.clone(), vec![item(&srv.url, &d)]));
        assert_eq!(ev.last(), Some(&Event::Finished), "{ev:?}");
        assert_eq!(srv.ranges.lock().unwrap().as_slice(), ["300000-"]);
        assert_eq!(fs::read(dir.join("m.bin")).unwrap(), d);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn restarts_when_the_server_ignores_range() {
        let d = data(400_000);
        let srv = serve(d.clone(), Mode::IgnoreRange);
        let dir = tmp("norange");
        fs::write(dir.join("m.bin.part"), &d[..100_000]).unwrap();
        let ev = finish(&Download::start(dir.clone(), vec![item(&srv.url, &d)]));
        assert_eq!(ev.last(), Some(&Event::Finished), "{ev:?}");
        assert_eq!(fs::read(dir.join("m.bin")).unwrap(), d);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn checksum_mismatch_deletes_the_file_and_reports() {
        let d = data(200_000);
        let srv = serve(d.clone(), Mode::Normal);
        let dir = tmp("bad");
        let mut it = item(&srv.url, &d);
        it.sha256 = "0".repeat(64);
        let ev = finish(&Download::start(dir.clone(), vec![it]));
        match ev.last() {
            Some(Event::Failed { reason }) => assert!(reason.contains("checksum"), "{reason}"),
            o => panic!("{o:?}"),
        }
        assert!(!dir.join("m.bin").exists() && !dir.join("m.bin.part").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn http_errors_and_offline_give_short_reasons() {
        let dir = tmp("err");
        let srv = serve(Vec::new(), Mode::NotFound);
        let it = Item { name: "m.bin".into(), url: format!("{}/m.bin", srv.url), bytes: 10, sha256: "0".repeat(64) };
        match finish(&Download::start(dir.clone(), vec![it])).last() {
            Some(Event::Failed { reason }) => assert!(reason.contains("404"), "{reason}"),
            o => panic!("{o:?}"),
        }
        // Nothing listens on a just-closed port.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let it = Item { name: "m.bin".into(), url: format!("http://127.0.0.1:{port}/m.bin"), bytes: 10, sha256: "0".repeat(64) };
        match finish(&Download::start(dir.clone(), vec![it])).last() {
            Some(Event::Failed { reason }) => assert!(reason.contains("offline"), "{reason}"),
            o => panic!("{o:?}"),
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_cut_connection_keeps_the_part_file_for_resuming() {
        let d = data(600_000);
        let srv = serve(d.clone(), Mode::Cut(250_000));
        let dir = tmp("cut");
        let ev = finish(&Download::start(dir.clone(), vec![item(&srv.url, &d)]));
        assert!(matches!(ev.last(), Some(Event::Failed { .. })), "{ev:?}");
        let kept = fs::metadata(dir.join("m.bin.part")).unwrap().len();
        assert!(kept > 0 && kept < 600_000);
        assert!(!dir.join("m.bin").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cancel_stops_and_keeps_the_part() {
        // A big body the test never finishes reading.
        let d = data(60_000_000);
        let srv = serve(d.clone(), Mode::Normal);
        let dir = tmp("cancel");
        let dl = Download::start(dir.clone(), vec![item(&srv.url, &d)]);
        // wait for the first progress with bytes, then cancel
        loop {
            match dl.wait(Duration::from_secs(20)) {
                Some(Event::Progress(p)) if p.done > 0 => break,
                Some(_) => {}
                None => panic!("no progress"),
            }
        }
        dl.cancel();
        let ev = finish(&dl);
        assert_eq!(ev.last(), Some(&Event::Cancelled), "{ev:?}");
        assert!(!dir.join("m.bin").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn existing_files_are_left_alone() {
        let d = data(1000);
        let dir = tmp("keep");
        fs::write(dir.join("m.bin"), b"mine").unwrap();
        // A port nothing listens on: any request would fail the job.
        let it = Item { name: "m.bin".into(), url: "http://127.0.0.1:1/m.bin".into(), bytes: d.len() as u64, sha256: sha(&d) };
        let ev = finish(&Download::start(dir.clone(), vec![it]));
        assert_eq!(ev.last(), Some(&Event::Finished));
        assert_eq!(fs::read(dir.join("m.bin")).unwrap(), b"mine");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn two_files_report_overall_progress() {
        let a = data(300_000);
        let b = data(500_000);
        let (sa, sb) = (serve(a.clone(), Mode::Normal), serve(b.clone(), Mode::Normal));
        let dir = tmp("two");
        let mut ia = item(&sa.url, &a);
        ia.name = "a.bin".into();
        ia.url = format!("{}/a.bin", sa.url);
        let ib = item(&sb.url, &b);
        let ev = finish(&Download::start(dir.clone(), vec![ia, ib]));
        assert_eq!(ev.last(), Some(&Event::Finished), "{ev:?}");
        let firsts: Vec<_> = ev.iter().filter_map(|e| if let Event::FileDone { name } = e { Some(name.as_str()) } else { None }).collect();
        assert_eq!(firsts, ["a.bin", "m.bin"]);
        assert!(ev.iter().any(|e| matches!(e, Event::Progress(p) if p.index == 1 && p.files == 2 && p.total == 800_000)));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn defaults_per_backend() {
        assert_eq!(ModelSize::default_for("hip"), ModelSize::Large);
        assert_eq!(ModelSize::default_for("vulkan"), ModelSize::Medium);
        assert_eq!(ModelSize::default_for("cpu"), ModelSize::Small);
        assert_eq!(ModelSize::default_for("???"), ModelSize::Small);
        assert_eq!(ModelSize::parse("Medium"), Some(ModelSize::Medium));
        assert_eq!(ModelSize::parse("huge"), None);
        for s in ModelSize::ALL {
            assert_eq!(ModelSize::parse(s.as_str()), Some(s));
        }
    }

    #[test]
    fn main_model_resolution_prefers_the_choice_then_any_present() {
        let dir = tmp("resolve");
        // nothing there: the preferred one's path
        assert_eq!(resolve_main_model(&dir, ModelSize::Medium), dir.join(MEDIUM.name));
        fs::write(dir.join(SMALL.name), b"x").unwrap();
        assert_eq!(resolve_main_model(&dir, ModelSize::Large), dir.join(SMALL.name));
        fs::write(dir.join(MEDIUM.name), b"x").unwrap();
        assert_eq!(resolve_main_model(&dir, ModelSize::Large), dir.join(MEDIUM.name));
        assert_eq!(resolve_main_model(&dir, ModelSize::Small), dir.join(SMALL.name));
        fs::write(dir.join(LARGE.name), b"x").unwrap();
        assert_eq!(resolve_main_model(&dir, ModelSize::Large), dir.join(LARGE.name));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_lists_the_partial_first() {
        let dir = tmp("missing");
        let m = missing_in(&dir, ModelSize::Medium, true, true);
        assert_eq!(m.iter().map(|s| s.name).collect::<Vec<_>>(), [PARTIAL.name, MEDIUM.name]);
        fs::write(dir.join(PARTIAL.name), b"x").unwrap();
        assert_eq!(missing_in(&dir, ModelSize::Medium, true, true), [MEDIUM]);
        assert!(missing_in(&dir, ModelSize::Medium, true, false).is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn table_names_are_the_whisper_cpp_files() {
        assert_eq!(LARGE.name, "ggml-large-v3-turbo.bin");
        assert_eq!(spec_for_name("ggml-small-q5_1.bin"), Some(&SMALL));
        for s in [LARGE, MEDIUM, SMALL, PARTIAL] {
            assert_eq!(s.sha256.len(), 64);
            assert!(s.bytes > 100_000_000);
        }
    }

    #[test]
    fn free_space_is_reported() {
        assert!(free_space(&std::env::temp_dir()).is_some_and(|b| b > 0));
    }

    /// Needs the network: a 1 KiB ranged request through TLS and the Hugging Face redirect.
    /// Run with `cargo test -p underworld-voice -- --ignored network`.
    #[test]
    #[ignore]
    fn network_range_request_works_through_the_redirect() {
        let r = agent().get(format!("{BASE_URL}/{}", PARTIAL.name)).header("Range", "bytes=0-1023").call().unwrap();
        assert_eq!(r.status().as_u16(), 206);
        let mut body = Vec::new();
        r.into_body().into_reader().read_to_end(&mut body).unwrap();
        assert_eq!(body.len(), 1024);
        assert_eq!(&body[..4], b"lmgg"); // ggml magic (little-endian)
    }
}
