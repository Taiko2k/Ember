//! The video converter: a gizmo that makes other files of videos, with the installed ffmpeg. What is
//! connected and set when it is activated goes into a queue ([`queue`]); the results come out as
//! temporary files. The originals are only read.
//!
//! The frame loop only passes messages. One thread keeps the settings and the queue, and starts
//! others for whatever takes its time ([`work`]). All converters share the queue: a headset needs
//! the processor, so there is never more than one conversion.

mod facts;
mod plan;
mod program;
mod queue;
mod settings;
mod work;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::gizmo::{Ask, Bar, Board, Design, InputDesign, Maker, STOP, Say, Takes, Value};
use super::look::Kind;
use super::preview::human;
use super::temp::Temp;
use facts::Facts;
use program::{Stop, Trouble};
use queue::Queue;
use settings::{Can, Settings};
use work::{Going, RESERVE, Shop};

pub const VIDEO: &str = "halcyon.video-converter";
const INPUT: &str = "video";

enum Event {
    Ask(Ask),
    Able(Option<Can>),
    /// What was found out about the `n`th file of an object's input, the `look`th that it had.
    Looked { object: u32, look: u64, n: usize, facts: Result<Facts, String> },
    Pictured { object: u32, look: u64, png: Vec<u8>, size: (u32, u32) },
    Going { id: u64, going: Going },
    Done { id: u64, made: Result<PathBuf, Trouble> },
    Quit,
}

pub struct Converter {
    tx: Sender<Event>,
    rx: Receiver<Say>,
    /// Ends when all is cleaned up.
    clean: Receiver<()>,
}

impl Converter {
    /// `config`: where the last settings are kept.
    pub fn new(temp: Temp, config: PathBuf) -> Self {
        Self::with_reserve(temp, config, RESERVE)
    }

    fn with_reserve(temp: Temp, config: PathBuf, reserve: u64) -> Self {
        let ((tx, events), (say, rx), (done, clean)) = (mpsc::channel(), mpsc::channel(), mpsc::channel());
        let keeper = tx.clone();
        let keep = move || {
            let shop = Shop { can: Can::default(), temp, threads: work::threads(), reserve };
            Keeper { shop, config, say, tx: keeper, ffmpeg: None, asked: false, last: None, begun: Instant::now(), looks: 0, gadgets: BTreeMap::new(), queue: Queue::new(), shown: BTreeMap::new(), running: None }.run(&events);
            drop(done);
        };
        if let Err(e) = std::thread::Builder::new().name("video-converter".into()).spawn(keep) {
            log::warn!("[convert] no thread: {e}");
        }
        Self { tx, rx, clean }
    }
}

impl Drop for Converter {
    fn drop(&mut self) {
        let _ = self.tx.send(Event::Quit);
        // Should a drive not answer, the guard of each program still ends it with us.
        let _ = self.clean.recv_timeout(Duration::from_secs(3));
    }
}

impl Maker for Converter {
    fn designs(&self) -> Vec<Design> {
        vec![Design {
            id: VIDEO.into(),
            // As long as the drawer has room for.
            label: "Convert video".into(),
            icon: "file:video".into(),
            inputs: vec![InputDesign { id: INPUT.into(), label: "Video".into(), takes: Takes::Files, kinds: vec![Kind::Video], extensions: Vec::new(), empty: None, moves: false }],
            output: true,
            run: Some("Convert".into()),
            menu: Vec::new(),
        }]
    }

    fn ask(&mut self, ask: Ask) {
        let _ = self.tx.send(Event::Ask(ask));
    }

    fn poll(&mut self) -> Option<Say> {
        self.rx.try_recv().ok()
    }
}

/// Where the last settings are kept.
pub fn config() -> PathBuf {
    let home = || Some(PathBuf::from(std::env::var_os("HOME")?).join(".config"));
    let base = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).or_else(home).unwrap_or_else(std::env::temp_dir);
    base.join("halcyon").join("video-converter.json")
}

struct Source {
    path: PathBuf,
    /// Once it is known; or why it can't be used.
    facts: Option<Result<Facts, String>>,
}

/// One converter in the room.
struct Gadget {
    settings: Settings,
    sources: Vec<Source>,
    look: u64,
    /// Ends the look at sources that are no longer connected.
    stop: Stop,
}

struct Work {
    file: File,
    name: OsString,
    facts: Option<Facts>,
    settings: Settings,
}

struct Keeper {
    shop: Shop,
    config: PathBuf,
    say: Sender<Say>,
    tx: Sender<Event>,
    /// Whether it is there, once that is known.
    ffmpeg: Option<bool>,
    asked: bool,
    last: Option<Settings>,
    begun: Instant,
    looks: u64,
    gadgets: BTreeMap<u32, Gadget>,
    queue: Queue<Option<Work>>,
    /// The bars as each gizmo has them now.
    shown: BTreeMap<u32, Vec<Bar>>,
    running: Option<JoinHandle<()>>,
}

fn thread(name: &str, work: impl FnOnce() + Send + 'static) -> Option<JoinHandle<()>> {
    std::thread::Builder::new().name(name.into()).spawn(work).inspect_err(|e| log::warn!("[convert] no thread: {e}")).ok()
}

fn file_name(p: &Path) -> String {
    p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

impl Keeper {
    fn run(mut self, events: &Receiver<Event>) {
        for e in events {
            match e {
                Event::Quit => break,
                Event::Ask(ask) => self.ask(ask),
                Event::Able(can) => {
                    self.ffmpeg = Some(can.is_some());
                    self.shop.can = can.unwrap_or_default();
                    for g in self.gadgets.values_mut() {
                        g.settings = g.settings.fitted(&self.shop.can);
                    }
                    let all: Vec<u32> = self.gadgets.keys().copied().collect();
                    for object in all {
                        // Without knowing what ffmpeg can do, HDR would have looked wrong.
                        self.look(object);
                        self.board(object);
                    }
                }
                Event::Looked { object, look, n, facts } => {
                    if let Some(s) = self.gadgets.get_mut(&object).filter(|g| g.look == look).and_then(|g| g.sources.get_mut(n)) {
                        s.facts = Some(facts);
                        self.board(object);
                    }
                }
                Event::Pictured { object, look, png, size } => {
                    if self.gadgets.get(&object).is_some_and(|g| g.look == look) {
                        self.tell(Say::Picture { object, png, size });
                    }
                }
                Event::Going { id, going } => {
                    if let Some(object) = self.queue.goes(id, going) {
                        self.bars(object);
                    }
                }
                Event::Done { id, made } => self.done(id, made),
            }
            self.begin();
        }
        self.queue.stop_all();
        self.gadgets.values().for_each(|g| g.stop.now());
        // It removes what it has written so far.
        if let Some(r) = self.running.take() {
            let _ = r.join();
        }
    }

    fn tell(&self, say: Say) {
        let _ = self.say.send(say);
    }

    fn now(&self) -> f64 {
        self.begun.elapsed().as_secs_f64()
    }

    fn ask(&mut self, ask: Ask) {
        match ask {
            Ask::Taken { object, .. } => {
                if !std::mem::replace(&mut self.asked, true) {
                    let tx = self.tx.clone();
                    thread("video-able", move || drop(tx.send(Event::Able(work::able()))));
                }
                let settings = *self.last.get_or_insert_with(|| Settings::load(&self.config));
                let settings = if self.ffmpeg == Some(true) { settings.fitted(&self.shop.can) } else { settings };
                self.gadgets.insert(object, Gadget { settings, sources: Vec::new(), look: 0, stop: Stop::default() });
                self.board(object);
            }
            Ask::Gone { object } => {
                if let Some(g) = self.gadgets.remove(&object) {
                    g.stop.now();
                }
                self.shown.remove(&object);
                self.queue.forget(object);
            }
            Ask::Input { object, value, .. } => {
                let Some(g) = self.gadgets.get_mut(&object) else { return };
                let files = if let Value::Files(f) = value { f } else { Vec::new() };
                if files.iter().eq(g.sources.iter().map(|s| &s.path)) {
                    return;
                }
                g.sources = files.into_iter().map(|path| Source { path, facts: None }).collect();
                self.tell(Say::Picture { object, png: Vec::new(), size: (0, 0) });
                self.look(object);
                self.board(object);
            }
            Ask::Choose { object, option, choice } => {
                let Some(g) = self.gadgets.get_mut(&object) else { return };
                if g.settings.choose(&option, &choice, &self.shop.can) {
                    let settings = g.settings;
                    self.last = Some(settings);
                    if let Err(e) = settings.save(&self.config) {
                        log::warn!("[convert] the settings are not saved: {e}");
                    }
                }
                self.board(object);
            }
            Ask::Run { job, object } => self.activate(job, object),
            Ask::Action { object, action } => {
                let Some(id) = action.strip_prefix(STOP).and_then(|i| i.parse().ok()) else { return };
                if let Some((object, run)) = self.queue.cancel(object, id) {
                    self.over(object, run, None);
                }
                self.bars(object);
            }
            Ask::Crop { .. } | Ask::Live { .. } | Ask::Spoken { .. } | Ask::Offers { .. } | Ask::Item { .. } | Ask::Task { .. } => {}
            Ask::Menu { job, .. } => self.tell(Say::Result { job, files: Vec::new(), text: String::new() }),
        }
    }

    /// Finds out about the files at the input, and gets a picture of the first.
    fn look(&mut self, object: u32) {
        let Some(g) = self.gadgets.get_mut(&object) else { return };
        g.stop.now();
        self.looks += 1;
        (g.look, g.stop) = (self.looks, Stop::default());
        if self.ffmpeg != Some(true) || g.sources.is_empty() {
            return;
        }
        let (look, stop, tx, can) = (g.look, g.stop.clone(), self.tx.clone(), self.shop.can.clone());
        let paths: Vec<PathBuf> = g.sources.iter().map(|s| s.path.clone()).collect();
        thread("video-look", move || {
            for (n, path) in paths.iter().enumerate() {
                let file = work::open(path);
                let facts = file.as_ref().map_err(Clone::clone).and_then(|f| work::look(f, &stop));
                if stop.asked() {
                    return;
                }
                let known = facts.map_err(|t| if let Trouble::Said(s) = t { s } else { String::new() });
                let _ = tx.send(Event::Looked { object, look, n, facts: known.clone() });
                if let (0, Ok(file), Ok(facts)) = (n, &file, &known)
                    && let Some((png, size)) = work::picture(file, facts, &can, &stop)
                {
                    let _ = tx.send(Event::Pictured { object, look, png, size });
                }
            }
        });
    }

    fn activate(&mut self, run: u64, object: u32) {
        let fail = |s: &Self, text: &str, inputs: &[&str]| s.tell(Say::Failed { job: Some(run), object, text: text.into(), inputs: inputs.iter().map(|i| (*i).into()).collect() });
        let Some(g) = self.gadgets.get(&object) else { return fail(self, "", &[]) };
        match self.ffmpeg {
            Some(true) => {}
            Some(false) => return fail(self, "ffmpeg isn't installed", &[]),
            None => return fail(self, "Just a moment", &[]),
        }
        if g.sources.is_empty() {
            return fail(self, "Connect a video first", &[INPUT]);
        }
        // Known to be in vain, a single one needs no place in the queue.
        if let ([one], Some(why)) = (&g.sources[..], self.problem(g)) {
            log::info!("[convert] {} can't be converted like this", if one.facts.is_some() { "a video" } else { "nothing" });
            return fail(self, &why, &[]);
        }
        let settings = g.settings;
        let mut lost = Vec::new();
        let new: Vec<(String, Result<Work, Trouble>)> = g.sources.iter().map(|s| {
            let facts = s.facts.clone().and_then(Result::ok);
            // It is this file from now on, whatever name it gets while it waits.
            let work = work::open(&s.path).map(|file| Work { file, name: s.path.file_name().unwrap_or_default().to_owned(), facts, settings });
            (file_name(&s.path), work)
        }).collect();
        for (label, work) in new {
            let (work, why) = match work {
                Ok(w) => (Some(w), None),
                Err(t) => (None, Some(t)),
            };
            let id = self.queue.add(object, run, label, settings.short(), work);
            if let Some(Trouble::Said(why)) = why {
                lost.push((id, why));
            }
        }
        log::info!("[convert] object {object} queues {}", settings.short());
        for (id, why) in lost {
            self.queue.end(id, Some(why));
        }
        if !self.queue.open(run) {
            fail(self, "", &[]);
        }
        self.bars(object);
    }

    fn begin(&mut self) {
        let now = self.now();
        let Some(job) = self.queue.begin(now) else { return };
        let (id, object, stop) = (job.id, job.object, job.stop.clone());
        let Some(w) = job.work.take() else { return };
        if let Some(r) = self.running.take() {
            // It has said its last word already.
            let _ = r.join();
        }
        let (shop, tx) = (self.shop.clone(), self.tx.clone());
        self.running = thread("video-convert", move || {
            let mut report = |going| drop(tx.send(Event::Going { id, going }));
            let made = shop.convert(&w.file, &w.name, w.facts, &w.settings, &stop, &mut report);
            let _ = tx.send(Event::Done { id, made });
        });
        if self.running.is_none() {
            let _ = self.tx.send(Event::Done { id, made: Err(Trouble::say("It can't be started")) });
        }
        self.bars(object);
    }

    fn done(&mut self, id: u64, made: Result<PathBuf, Trouble>) {
        let (made, why) = match made {
            Ok(file) => (Some(file), None),
            Err(Trouble::Stopped) => (None, None),
            Err(Trouble::Said(why)) => (None, Some(why)),
        };
        log::info!("[convert] job {id} {}", match (&made, &why) {
            (Some(_), _) => "is done",
            (_, Some(_)) => "failed",
            _ => "was stopped",
        });
        let failed = why.is_some();
        let Some((object, run)) = self.queue.end(id, why) else { return };
        if !self.gadgets.contains_key(&object) {
            // Finished in the moment its gizmo went.
            made.into_iter().for_each(|f| self.shop.temp.discard(f));
            return;
        }
        if failed && !self.queue.open(run) {
            // The bar says why.
            self.tell(Say::Failed { job: Some(run), object, text: String::new(), inputs: Vec::new() });
        } else {
            self.over(object, run, made);
        }
        self.bars(object);
    }

    /// One of an activation is over, with or without a result.
    fn over(&self, _object: u32, run: u64, made: Option<PathBuf>) {
        let files: Vec<PathBuf> = made.into_iter().collect();
        if !self.queue.open(run) {
            self.tell(Say::Result { job: run, files, text: String::new() });
        } else if !files.is_empty() {
            self.tell(Say::Made { job: run, files, caption: String::new() });
        }
    }

    fn bars(&mut self, object: u32) {
        if !self.gadgets.contains_key(&object) {
            return;
        }
        let bars = self.queue.bars(object, self.now());
        if self.shown.get(&object) != Some(&bars) {
            self.shown.insert(object, bars.clone());
            self.tell(Say::Queue { object, bars });
        }
    }

    /// Why nothing can come of what is connected.
    fn problem(&self, g: &Gadget) -> Option<String> {
        let mut first = None;
        for s in &g.sources {
            let why = match s.facts.as_ref()? {
                Err(why) => why.clone(),
                Ok(f) => plan::plan(f, &g.settings, &self.shop.can, self.shop.threads, 1.0).err()?,
            };
            first.get_or_insert(why);
        }
        first
    }

    /// Shows what is connected, what is set and what will come of it.
    fn board(&self, object: u32) {
        let Some(g) = self.gadgets.get(&object) else { return };
        let mut b = Board { empty: g.sources.is_empty(), outcome: g.settings.aim(), words: g.settings.words(), settings: g.settings.list(&self.shop.can, None), ..Board::default() };
        match (self.ffmpeg, &g.sources[..]) {
            (Some(false), _) => {
                (b.title, b.outcome, b.problem, b.settings) = ("Video converter".into(), "It needs ffmpeg, which isn't installed".into(), true, Vec::new());
            }
            (_, []) => {
                (b.title, b.facts) = ("Give it a video".into(), "Drop one here, or draw a line to its node".into());
            }
            (None, _) => (b.title, b.facts) = (title(&g.sources), "Reading".into()),
            (_, sources) => self.describe(g, sources, &mut b),
        }
        self.tell(Say::Board { object, board: Box::new(b) });
    }

    fn describe(&self, g: &Gadget, sources: &[Source], b: &mut Board) {
        b.title = title(sources);
        let known: Vec<&Facts> = sources.iter().filter_map(|s| s.facts.as_ref()?.as_ref().ok()).collect();
        let waits = sources.iter().any(|s| s.facts.is_none());
        let largest = known.iter().filter_map(|f| f.picture.as_ref()).map(|p| p.size).max_by_key(|(w, h)| *w.min(h));
        b.settings = g.settings.list(&self.shop.can, largest);
        if sources.len() > 1 {
            // They are not all of that size.
            b.settings.iter_mut().for_each(|s| s.picks.hints.clear());
        }
        let bytes = human(known.iter().map(|f| f.bytes).sum());
        let seconds: Option<f64> = known.iter().map(|f| f.seconds).sum();
        let lasts = seconds.map(facts::length);
        if let ([_], [f]) = (sources, &known[..]) {
            let size = f.picture.as_ref().map(|p| format!("{} × {}", p.size.0, p.size.1));
            let codec = f.picture.as_ref().map(|p| facts::codec_name(&p.codec) + if p.hdr() { " HDR" } else { "" });
            b.facts = [size, lasts, codec, Some(bytes)].into_iter().flatten().collect::<Vec<_>>().join("  ·  ");
        } else if !known.is_empty() {
            b.facts = format!("{} in all  ·  {bytes}", lasts.unwrap_or_else(|| "?".into()));
        }
        if waits {
            b.facts = "Reading".into();
            return;
        }
        b.problem = true;
        if let Some(why) = self.problem(g) {
            b.outcome = why;
            return;
        }
        let plans: Vec<_> = known.iter().filter_map(|f| plan::plan(f, &g.settings, &self.shop.can, self.shop.threads, 1.0).ok()).collect();
        (b.problem, b.ready) = (false, true);
        let name = g.settings.format.name();
        let most: Option<u64> = plans.iter().map(|p| p.most).sum();
        b.size = most.map(|m| format!("{} {}", if g.settings.format == settings::Format::Audio { "about" } else { "at most" }, human(m))).unwrap_or_default();
        b.outcome = match &plans[..] {
            [one] if sources.len() == 1 => match one.size {
                Some((w, h)) => format!("{w} × {h} {name}"),
                None => name.into(),
            },
            all => format!("{} × {name}", all.len()),
        };
        b.notes = if plans.len() < sources.len() {
            vec![format!("{} of them can't be converted", sources.len() - plans.len())]
        } else {
            plans.iter().find(|p| !p.notes.is_empty()).map(|p| p.notes.clone()).unwrap_or_default()
        };
    }
}

fn title(sources: &[Source]) -> String {
    if let [one] = sources { file_name(&one.path) } else { format!("{} videos", sources.len()) }
}

#[cfg(test)]
mod tests;
