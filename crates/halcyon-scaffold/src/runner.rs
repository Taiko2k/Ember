//! Runs scaffolds: one thread keeps track of all of them, and callers only exchange messages with it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::manifest::{GizmoInput, InputType, PROTOCOL, Scaffold, missing};
use crate::process::{Process, Report, describe};
use crate::protocol::{Action, Field, FromScaffold, GizmoOption, tidy};
use crate::temp::{TempStore, make_folder, remove};

/// An address that may be given to the browser: nothing that starts an app or opens a file.
fn is_page(url: &str) -> bool {
    let rest = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://"));
    rest.is_some_and(|r| !r.is_empty() && !r.starts_with('/')) && url.len() <= 2000 && url.chars().all(|c| c.is_ascii_graphic())
}

const APPLIES_LIMIT: Duration = Duration::from_millis(500);
const READY_LIMIT: Duration = Duration::from_secs(10);
const STOP_LIMIT: Duration = Duration::from_secs(2);
/// How long a scaffold may leave its input unread.
const UNREAD_LIMIT: Duration = Duration::from_secs(10);
/// How long after a restart `set` may not replace an input that was sent again, see `Object::replayed`.
const REPLAY_TIME: Duration = Duration::from_secs(2);
const RESTARTS: usize = 3;
const RESTARTS_IN: Duration = Duration::from_secs(60);
const MAX_FILES: usize = 1000;
/// Longest text of a `set`, in bytes.
const MAX_SET: usize = 64 * 1024;
/// Longest tag of a `make`, in bytes.
const MAX_TAG: usize = 4 * 1024;
/// Longest caption of a result, and text for a text box, in characters.
const MAX_CAPTION: usize = 16 * 1024;
/// Most buttons of a `needs`.
const MAX_ACTIONS: usize = 4;

/// A piece of work given to a scaffold. Not used again after a restart of Halcyon either.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(u64);

/// A question to a scaffold whether a menu item applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AskId(u64);

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "job-{}", self.0)
    }
}

impl fmt::Display for AskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ask-{}", self.0)
    }
}

fn number(id: &str, prefix: &str) -> Option<u64> {
    id.strip_prefix(prefix)?.parse().ok()
}

/// What is put into an input of a gizmo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Text(String),
    /// Files, or a folder, that were connected. The scaffold only reads them, again at every run.
    Files(Vec<PathBuf>),
    /// Nothing any more.
    Clear,
}

/// What became of a task that a scaffold proposed for the agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentState {
    Declined,
    Started,
    Done,
    Failed,
}

/// Where scaffolds may write.
#[derive(Clone, Debug)]
pub struct Folders {
    /// Results; each scaffold gets a folder in it, and each job one in that.
    pub temp: TempStore,
    /// What scaffolds keep; each gets a folder in it.
    pub data: PathBuf,
}

/// Something that happened. Every job ends with exactly one of `Result`, `Make`, `Open`, `Failed` and
/// `Cancelled`. Objects are the ids the caller gave them.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The answer to [`Runner::applies`]; always comes, at the latest after half a second. `text` is what the text
    /// box of the item starts with, if it has one.
    Applies { ask: AskId, yes: bool, text: String },
    /// `fraction` is from 0 to 1, or `None` if not known. `label` says what is made; it may be empty.
    Progress { scaffold: String, job: JobId, object: Option<String>, fraction: Option<f32>, text: String, label: String, preview: Option<PathBuf> },
    /// The gizmo itself is busy, such as with starting a server. An empty `text` ends that.
    Busy { scaffold: String, object: String, fraction: Option<f32>, text: String },
    /// The files are checked: they exist and are in the temporary folder. `text` is a remark for the user, and
    /// mostly empty. `caption` is what they were made from, to be shown with them; it may be empty, too.
    Result { scaffold: String, job: JobId, object: Option<String>, files: Vec<PathBuf>, text: String, caption: String },
    /// Put a new gizmo of this scaffold into the space, and call [`Runner::gizmo_taken`] with the tag.
    Make { scaffold: String, job: JobId, gizmo: String, tag: String },
    /// Show this folder in the file manager. It exists, but can be anywhere.
    Open { scaffold: String, job: JobId, object: Option<String>, folder: PathBuf },
    /// Show this web page in the browser. It is http or https.
    Page { scaffold: String, job: JobId, object: Option<String>, url: String },
    /// `text` is for the user, `detail` for the agent if the user asks it. Without a job it is about the
    /// scaffold or the object. `inputs` are the inputs of the object that have to be set first; if there are
    /// any, show those nodes instead of an ordinary error.
    Failed {
        scaffold: String,
        job: Option<JobId>,
        object: Option<String>,
        text: String,
        detail: String,
        inputs: Vec<String>,
    },
    Cancelled { scaffold: String, job: JobId },
    /// The options of a gizmo; replaces the earlier ones. One with the id of a choice input belongs there.
    Options { scaffold: String, object: String, options: Vec<GizmoOption> },
    /// What an input holds now, to be shown. Don't send it back. Files are ones that were connected to it before.
    Set { scaffold: String, object: String, input: String, value: Input },
    /// The gizmo can't work before this input is set; show only that, the text and the actions as buttons
    /// ([`Runner::action`]). Without an input it is ready. Replaces the earlier one.
    Needs { scaffold: String, object: String, input: Option<String>, text: String, actions: Vec<Action> },
    /// A small form; answer with [`Runner::answer`].
    Question {
        scaffold: String,
        ask: String,
        object: Option<String>,
        title: String,
        fields: Vec<Field>,
        actions: Vec<Action>,
    },
    /// This question no longer matters: close it, and don't answer.
    Withdrawn { scaffold: String, ask: String },
    /// A task proposed for the agent. Nothing may start before the user agrees. Tell what became of it with
    /// [`Runner::agent`]; the object is one that is out, or none.
    Agent { scaffold: String, object: Option<String>, task: String },
    /// It wants to have a model loaded onto the graphics card; answer with [`Runner::memory`].
    Memory { scaffold: String, ask: String, need: u64, what: String },
    /// What it had asked for with this `ask` isn't used any more, or not wanted any more. The model may still be there.
    Released { scaffold: String, ask: String },
    /// After [`Runner::free`]: its models are off the card.
    Freed { scaffold: String },
    /// The process has started and is ready.
    Started { scaffold: String },
    /// The process is gone, as asked or not. Before this, its jobs have ended and what it was showing was
    /// cleared with `Busy`, `Needs` and `Withdrawn`; its options are out of date. A `Needs` without an input
    /// that comes this way doesn't mean that the gizmo works.
    Stopped { scaffold: String },
}

/// Runs scaffolds and talks to them.
///
/// Every call returns at once; read what happens with [`Runner::poll`]. A scaffold is started by the first call
/// that needs it. Dropping the runner ends all of them without waiting; [`Runner::shut_down`] waits, so that
/// they can tidy up. Everything a scaffold started ends with it, also a server of its own.
///
/// Gizmos that are out are remembered with their inputs and choices, and a scaffold that has to be started
/// again is told about them by itself.
pub struct Runner {
    calls: Sender<Message>,
    events: Receiver<Event>,
    next_id: AtomicU64,
    thread: Option<JoinHandle<()>>,
}

impl Runner {
    /// Takes the scaffolds from [`crate::find`]. Starts a thread but no scaffold.
    pub fn new(scaffolds: Vec<Scaffold>, folders: Folders) -> io::Result<Self> {
        let (calls, inbox) = mpsc::channel();
        let (outbox, events) = mpsc::channel();
        let manager = Manager {
            units: scaffolds.into_iter().map(|s| (s.id.clone(), Unit::new(s))).collect(),
            folders,
            jobs: HashMap::new(),
            asks: HashMap::new(),
            forgotten: HashMap::new(),
            inbox,
            to_self: calls.clone(),
            events: outbox,
            generation: 0,
            quitting: false,
        };
        let thread = std::thread::Builder::new().name("scaffolds".into()).spawn(move || manager.run())?;
        // Job ids name folders that outlive Halcyon, so they start from the clock and not from 0.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        Ok(Self { calls, events, next_id: AtomicU64::new(now * 1000), thread: Some(thread) })
    }

    /// The next event, if there is one. Call it until there is none, once a frame.
    pub fn poll(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    /// Starts a scaffold before it is needed.
    pub fn start(&self, scaffold: &str) {
        self.call(scaffold, Call::Start);
    }

    /// Stops a scaffold: it is asked to, and killed after two seconds. Its jobs end as cancelled.
    pub fn stop(&self, scaffold: &str) {
        self.call(scaffold, Call::Stop);
    }

    /// Allows a scaffold to run, or stops it and refuses to run it.
    pub fn set_enabled(&self, scaffold: &str, enabled: bool) {
        self.call(scaffold, Call::Enable(enabled));
    }

    /// Asks whether a menu item with `ask` set applies to these files.
    pub fn applies(&self, scaffold: &str, item: &str, files: &[PathBuf]) -> AskId {
        let ask = AskId(self.id());
        let by = Instant::now() + APPLIES_LIMIT;
        self.call(scaffold, Call::Applies { ask, by, item: item.into(), files: files.into() });
        ask
    }

    /// A menu item was chosen, with one of its choices if it has any.
    pub fn menu(&self, scaffold: &str, item: &str, choice: Option<&str>, files: &[PathBuf]) -> JobId {
        let job = JobId(self.id());
        self.call(scaffold, Call::Menu { job, item: item.into(), choice: choice.map(Into::into), files: files.into() });
        job
    }

    /// An item of a gizmo's own menu was chosen.
    pub fn gizmo_menu(&self, scaffold: &str, object: &str, item: &str) -> JobId {
        let job = JobId(self.id());
        self.call(scaffold, Call::GizmoMenu { job, object: object.into(), item: item.into() });
        job
    }

    /// A gizmo was taken out of the drawer, or put into the space for an [`Event::Make`], whose tag is then
    /// given. `object` is any id of the caller's that is unique among the gizmos of the scaffold.
    pub fn gizmo_taken(&self, scaffold: &str, object: &str, gizmo: &str, tag: Option<&str>) {
        let tag = tag.map(Into::into);
        self.call(scaffold, Call::Taken { object: object.into(), gizmo: gizmo.into(), tag });
    }

    /// A gizmo was put away for good. Its jobs end as cancelled, and its questions are withdrawn.
    pub fn gizmo_gone(&self, scaffold: &str, object: &str) {
        self.call(scaffold, Call::Gone { object: object.into() });
    }

    /// Something was put into an input of a gizmo, or taken out of it.
    pub fn input(&self, scaffold: &str, object: &str, input: &str, value: Input) {
        self.call(scaffold, Call::Input { object: object.into(), input: input.into(), value });
    }

    /// Another choice was made in the options of a gizmo, or in an input that takes a choice.
    pub fn choose(&self, scaffold: &str, object: &str, option: &str, choice: &str) {
        self.call(scaffold, Call::Choose { object: object.into(), option: option.into(), choice: choice.into() });
    }

    /// A button of [`Event::Needs`] was pressed. Ignored if the gizmo no longer offers it.
    pub fn action(&self, scaffold: &str, object: &str, action: &str) {
        self.call(scaffold, Call::Action { object: object.into(), action: action.into() });
    }

    /// Starts a gizmo with its inputs as they are. Several runs of one gizmo may be open at once.
    pub fn run(&self, scaffold: &str, object: &str) -> JobId {
        let job = JobId(self.id());
        self.call(scaffold, Call::Run { job, object: object.into() });
        job
    }

    /// Something was said to a gizmo. If it has a single text input, this is its new text and a run in one.
    pub fn spoken(&self, scaffold: &str, object: &str, text: &str) -> JobId {
        let job = JobId(self.id());
        self.call(scaffold, Call::Spoken { job, object: object.into(), text: text.into() });
        job
    }

    /// Answers a question; `None` if the user cancelled it. The button that was pressed is the value `action`.
    pub fn answer(&self, scaffold: &str, ask: &str, values: Option<BTreeMap<String, String>>) {
        self.call(scaffold, Call::Answer { ask: ask.into(), values });
    }

    /// Tells what became of the task proposed with the last [`Event::Agent`] for this object. Ignored when there
    /// is none, or it was declined, done or failed before.
    pub fn agent(&self, scaffold: &str, object: Option<&str>, state: AgentState) {
        self.call(scaffold, Call::Agent { object: object.map(Into::into), state });
    }

    /// Answers [`Event::Memory`]; `Err` says to the user why there is no room.
    pub fn memory(&self, scaffold: &str, ask: &str, answer: Result<(), String>) {
        self.call(scaffold, Call::Memory { ask: ask.into(), no: answer.err() });
    }

    /// Asks it to take its models off the graphics card. Only one that runs hears it.
    pub fn free(&self, scaffold: &str) {
        self.call(scaffold, Call::Free);
    }

    /// Cancels a job. It ends with `Cancelled` right away, unless it has ended already.
    pub fn cancel(&self, job: JobId) {
        let _ = self.calls.send(Message::Cancel(job));
    }

    /// Stops all scaffolds and waits for that, for a few seconds at most.
    pub fn shut_down(mut self) {
        let _ = self.calls.send(Message::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    fn id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn call(&self, scaffold: &str, call: Call) {
        let _ = self.calls.send(Message::Call(scaffold.into(), call));
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = self.calls.send(Message::Quit);
    }
}

enum Message {
    Call(String, Call),
    Cancel(JobId),
    From { scaffold: String, generation: u64, report: Report },
    Quit,
}

enum Call {
    Start,
    Stop,
    Enable(bool),
    Applies { ask: AskId, by: Instant, item: String, files: Vec<PathBuf> },
    Menu { job: JobId, item: String, choice: Option<String>, files: Vec<PathBuf> },
    GizmoMenu { job: JobId, object: String, item: String },
    Taken { object: String, gizmo: String, tag: Option<String> },
    Gone { object: String },
    Input { object: String, input: String, value: Input },
    Choose { object: String, option: String, choice: String },
    Action { object: String, action: String },
    Run { job: JobId, object: String },
    Spoken { job: JobId, object: String, text: String },
    Answer { ask: String, values: Option<BTreeMap<String, String>> },
    Agent { object: Option<String>, state: AgentState },
    Memory { ask: String, no: Option<String> },
    Free,
}

struct Job {
    scaffold: String,
    /// The process that has it; `None` while it waits for the next one.
    generation: Option<u64>,
    object: Option<String>,
    folder: PathBuf,
    /// A menu item that the user chose, so it may `make` a gizmo or `open` a folder.
    menu: bool,
}

/// A gizmo that is out.
struct Object {
    gizmo: String,
    tag: Option<String>,
    /// The last thing put into each input; cleared ones are not in here.
    inputs: BTreeMap<String, Input>,
    choices: BTreeMap<String, String>,
    /// All files that were ever connected to each input.
    connected: BTreeMap<String, BTreeSet<PathBuf>>,
    /// Ids of the actions it offers now.
    actions: Vec<String>,
    /// The caller was told that it is busy, or that it needs something, and not yet that this is over.
    busy: bool,
    needs: bool,
    /// The inputs that were sent again after a restart, and until when a `set` for them is taken for an answer to
    /// the tag, given before they were read. It would put back what the user has changed since.
    replayed: Option<(Instant, BTreeSet<String>)>,
}

impl Object {
    fn new(gizmo: &str, tag: Option<&String>) -> Self {
        Self {
            gizmo: gizmo.into(),
            tag: tag.cloned(),
            inputs: BTreeMap::new(),
            choices: BTreeMap::new(),
            connected: BTreeMap::new(),
            actions: Vec::new(),
            busy: false,
            needs: false,
            replayed: None,
        }
    }

    /// Remembers what an input holds now.
    fn hold(&mut self, input: &str, value: Input) {
        if let Some((_, inputs)) = &mut self.replayed {
            inputs.remove(input);
        }
        // A file connected to a choice input stands in for the choice.
        self.choices.remove(input);
        match value {
            Input::Clear => self.inputs.remove(input),
            value => self.inputs.insert(input.into(), value),
        };
    }

    /// The messages that bring a new process up to date.
    fn messages(&self, id: &str) -> Vec<Value> {
        let mut taken = json!({"type": "gizmo", "object": id, "gizmo": self.gizmo, "state": "taken"});
        if let Some(tag) = &self.tag {
            taken["tag"] = json!(tag);
        }
        let inputs = self.inputs.iter().map(|(input, value)| input_message(id, input, value));
        let choices = self.choices.iter().map(|(option, choice)| choose_message(id, option, choice));
        std::iter::once(taken).chain(choices).chain(inputs).collect()
    }
}

fn input_message(object: &str, input: &str, value: &Input) -> Value {
    let mut message = json!({"type": "input", "object": object, "input": input});
    match value {
        Input::Text(text) => message["text"] = json!(text),
        // Only paths that are valid UTF-8 are remembered.
        Input::Files(files) => message["files"] = json!(files.iter().map(|f| f.to_string_lossy()).collect::<Vec<_>>()),
        Input::Clear => {}
    }
    message
}

fn choose_message(object: &str, option: &str, choice: &str) -> Value {
    json!({"type": "choose", "object": object, "option": option, "choice": choice})
}

struct Unit {
    scaffold: Scaffold,
    process: Option<Running>,
    /// Lines for the next moment it is ready. Never about the state of gizmos: that is in `objects`.
    queue: Vec<(Option<JobId>, String)>,
    objects: BTreeMap<String, Object>,
    /// Questions without an answer, and what they are about.
    questions: BTreeMap<String, Option<String>>,
    /// Objects, or none, with a task proposed for the agent.
    agents: BTreeSet<Option<String>>,
    /// Needed again while it was stopping.
    wanted: bool,
    /// The last end was a crash, so the next start is a restart.
    crashed: bool,
    /// When it was started again after a crash.
    restarts: Vec<Instant>,
}

struct Running {
    process: Process,
    generation: u64,
    temp: PathBuf,
    ready: bool,
    /// When it is killed: not ready, or not stopped by then.
    limit: Option<Instant>,
    /// Asked to stop, so its end is no crash.
    stopping: bool,
    /// Why it was killed, for the user.
    killed: Option<String>,
    unread: usize,
    /// Since when its input has been waiting to be read.
    unread_since: Option<Instant>,
}

impl Running {
    fn send(&mut self, message: &Value) {
        self.send_line(message.to_string());
    }

    fn send_line(&mut self, line: String) {
        self.unread += 1;
        self.unread_since.get_or_insert_with(Instant::now);
        self.process.send(line);
    }

    fn kill(&mut self, why: &str) {
        self.killed.get_or_insert_with(|| why.into());
        self.limit = None;
        self.unread_since = None;
        self.process.kill();
    }
}

impl Unit {
    fn new(scaffold: Scaffold) -> Self {
        Self {
            scaffold,
            process: None,
            queue: Vec::new(),
            objects: BTreeMap::new(),
            questions: BTreeMap::new(),
            agents: BTreeSet::new(),
            wanted: false,
            crashed: false,
            restarts: Vec::new(),
        }
    }

    /// The process, if messages can go to it right now.
    fn ready(&mut self) -> Option<&mut Running> {
        self.process.as_mut().filter(|p| p.ready && !p.stopping)
    }

    /// Sends now, or as soon as the scaffold is ready. Returns the process that gets it, if there is one.
    fn send(&mut self, job: Option<JobId>, message: &Value) -> Option<u64> {
        if let Some(p) = self.ready() {
            p.send(message);
            return Some(p.generation);
        }
        self.queue.push((job, message.to_string()));
        self.process.as_ref().filter(|p| !p.stopping).map(|p| p.generation)
    }

    /// The declared input of a gizmo that is out.
    fn input(&self, object: &str, input: &str) -> Option<&GizmoInput> {
        let gizmo = &self.objects.get(object)?.gizmo;
        self.scaffold.gizmos.iter().find(|g| g.id == *gizmo)?.inputs.iter().find(|i| i.id == input)
    }

    /// Remembers what a gizmo was given. `false` if it isn't something this gizmo can be given.
    fn remember(&mut self, call: &Call) -> bool {
        match call {
            Call::Taken { object, gizmo, tag } => {
                if !self.scaffold.gizmos.iter().any(|g| g.id == *gizmo) {
                    return false;
                }
                self.objects.insert(object.clone(), Object::new(gizmo, tag.as_ref()));
            }
            Call::Input { object, input, value } => {
                let fits = self.input(object, input).is_some_and(|i| match value {
                    Input::Text(_) => i.takes == InputType::Text,
                    // Which files are fine is up to the caller, who knows their kind.
                    Input::Files(files) => {
                        let takes_files = matches!(i.takes, InputType::File | InputType::Folder) || i.names_files();
                        takes_files && texts(files).is_some()
                    }
                    Input::Clear => true,
                });
                let Some(state) = self.objects.get_mut(object).filter(|_| fits) else { return false };
                if let Input::Files(files) = value {
                    state.connected.entry(input.clone()).or_default().extend(files.iter().cloned());
                }
                state.hold(input, value.clone());
            }
            Call::Choose { object, option, choice } => {
                let Some(state) = self.objects.get_mut(object) else { return false };
                state.inputs.remove(option);
                state.choices.insert(option.clone(), choice.clone());
            }
            Call::GizmoMenu { object, item, .. } => {
                let gizmo = self.objects.get(object).and_then(|o| self.scaffold.gizmos.iter().find(|g| g.id == o.gizmo));
                return gizmo.is_some_and(|g| g.menu.iter().any(|m| m.id == *item));
            }
            Call::Run { object, .. } => return self.objects.contains_key(object),
            Call::Spoken { object, text, .. } => {
                let Some(state) = self.objects.get_mut(object) else { return false };
                let gizmo = self.scaffold.gizmos.iter().find(|g| g.id == state.gizmo);
                let mut inputs = gizmo.iter().flat_map(|g| &g.inputs).filter(|i| i.takes == InputType::Text);
                if let (Some(only), None) = (inputs.next(), inputs.next()) {
                    state.inputs.insert(only.id.clone(), Input::Text(text.clone()));
                }
            }
            _ => {}
        }
        true
    }
}

struct Manager {
    units: HashMap<String, Unit>,
    folders: Folders,
    jobs: HashMap<JobId, Job>,
    asks: HashMap<AskId, Instant>,
    /// Cancelled jobs that a process may still be busy with, and their folders.
    forgotten: HashMap<JobId, (u64, PathBuf)>,
    inbox: Receiver<Message>,
    to_self: Sender<Message>,
    events: Sender<Event>,
    generation: u64,
    quitting: bool,
}

/// Why something can't be done: for the user, and details.
type Refusal = (String, String);

impl Manager {
    fn run(mut self) {
        while !(self.quitting && self.units.values().all(|u| u.process.is_none())) {
            let message = match self.next_limit() {
                Some(at) => match self.inbox.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(message) => Some(message),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
                None => match self.inbox.recv() {
                    Ok(message) => Some(message),
                    Err(_) => return,
                },
            };
            match message {
                Some(Message::Call(id, call)) if !self.quitting => {
                    if let Err(why) = self.call(&id, &call) {
                        self.refuse(&id, call, why);
                    }
                }
                Some(Message::Cancel(job)) => self.cancel(job),
                Some(Message::From { scaffold, generation, report }) => self.report(&scaffold, generation, report),
                Some(Message::Quit) => {
                    self.quitting = true;
                    let ids: Vec<_> = self.units.keys().cloned().collect();
                    for id in ids {
                        self.stop(&id);
                    }
                }
                Some(Message::Call(..)) | None => {}
            }
            self.check_limits();
        }
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn next_limit(&self) -> Option<Instant> {
        let processes = self.units.values().filter_map(|u| u.process.as_ref());
        processes
            .flat_map(|p| [p.limit, p.unread_since.map(|t| t + UNREAD_LIMIT)])
            .flatten()
            .chain(self.asks.values().copied())
            .min()
    }

    fn check_limits(&mut self) {
        let now = Instant::now();
        let late: Vec<_> = self.asks.iter().filter(|(_, by)| **by <= now).map(|(ask, _)| *ask).collect();
        for ask in late {
            self.answer_ask(ask, false, String::new());
        }
        for (id, unit) in &mut self.units {
            let Some(p) = &mut unit.process else { continue };
            if p.limit.is_some_and(|t| t <= now) {
                log::warn!("scaffold {id}: killed, it did not {} in time", if p.stopping { "stop" } else { "start" });
                p.kill("It didn't start in time.");
            } else if p.unread_since.is_some_and(|t| t + UNREAD_LIMIT <= now) {
                log::warn!("scaffold {id}: killed, it no longer reads its messages");
                p.kill("It stopped responding.");
            }
        }
    }

    fn jobs_where(&self, test: impl Fn(&Job) -> bool) -> Vec<JobId> {
        self.jobs.iter().filter(|(_, job)| test(job)).map(|(id, _)| *id).collect()
    }

    /// Carries out a call. An error is passed on to the caller by `refuse`.
    fn call(&mut self, id: &str, call: &Call) -> Result<(), Refusal> {
        let unit = self.units.get_mut(id).ok_or_else(|| plain("There is no such scaffold."))?;
        // These don't start anything.
        match call {
            Call::Stop => {
                self.stop(id);
                return Ok(());
            }
            Call::Enable(enabled) => {
                unit.scaffold.enabled = *enabled;
                if !enabled {
                    self.stop(id);
                }
                return Ok(());
            }
            Call::Gone { object } => {
                let Some(state) = unit.objects.remove(object) else { return Ok(()) };
                if let Some(p) = unit.ready() {
                    p.send(&json!({"type": "gizmo", "object": object, "gizmo": state.gizmo, "state": "gone"}));
                }
                let about = Some(object.clone());
                unit.agents.remove(&about);
                let (closed, open) = std::mem::take(&mut unit.questions).into_iter().partition(|(_, o)| *o == about);
                unit.questions = open;
                let closed: BTreeMap<_, _> = closed;
                for ask in closed.into_keys() {
                    self.emit(Event::Withdrawn { scaffold: id.into(), ask });
                }
                for job in self.jobs_where(|j| j.scaffold == id && j.object == about) {
                    self.forget_job(job);
                }
                return Ok(());
            }
            Call::Action { object, action } => {
                if !unit.objects.get(object).is_some_and(|o| o.actions.contains(action)) {
                    log::debug!("scaffold {id}: an action that is no longer offered was pressed");
                } else if let Some(p) = unit.ready() {
                    p.send(&json!({"type": "action", "object": object, "action": action}));
                }
                return Ok(());
            }
            Call::Answer { ask, values } => {
                if unit.questions.remove(ask).is_none() {
                    log::debug!("scaffold {id}: an answer to a question that is no longer open");
                } else if let Some(p) = unit.ready() {
                    p.send(&json!({"type": "answer", "ask": ask, "values": values}));
                }
                return Ok(());
            }
            Call::Memory { ask, no } => {
                if let Some(p) = unit.ready() {
                    p.send(&json!({"type": "memory", "ask": ask, "ok": no.is_none(), "text": no.as_deref().unwrap_or_default()}));
                }
                return Ok(());
            }
            Call::Free => {
                if let Some(p) = unit.ready() {
                    p.send(&json!({"type": "free"}));
                }
                return Ok(());
            }
            Call::Agent { object, state } => {
                if !unit.agents.contains(object) {
                    log::debug!("scaffold {id}: news about a task for the agent that is no longer open");
                    return Ok(());
                }
                let state = match state {
                    AgentState::Declined => "declined",
                    AgentState::Started => "started",
                    AgentState::Done => "done",
                    AgentState::Failed => "failed",
                };
                if state != "started" {
                    unit.agents.remove(object);
                }
                if let Some(p) = unit.ready() {
                    p.send(&json!({"type": "agent", "object": object, "state": state}));
                }
                return Ok(());
            }
            _ => {}
        }
        // Remembered even if it can't start now: the next process is told.
        if !unit.remember(call) {
            log::warn!("scaffold {id}: a call for a gizmo or input it doesn't have");
            return Err(plain("This gizmo can't take that."));
        }
        match &unit.process {
            None => self.launch(id)?,
            Some(p) if p.stopping => {
                if !unit.scaffold.enabled {
                    return Err(plain(&format!("{} is not enabled.", unit.scaffold.name)));
                }
                unit.wanted = true;
            }
            Some(_) => {}
        }
        let Some(unit) = self.units.get_mut(id) else { return Ok(()) };
        match call {
            Call::Applies { ask, by, item, files } => {
                let files = texts(files).ok_or_else(|| plain(""))?;
                self.asks.insert(*ask, *by);
                unit.send(None, &json!({"type": "applies", "ask": ask.to_string(), "item": item, "files": files}));
            }
            Call::Menu { job, item, choice, files } => {
                let files = texts(files).ok_or_else(|| plain("The file's name is not valid UTF-8. Rename it first."))?;
                let message = json!({"type": "menu", "item": item, "choice": choice, "files": files});
                self.give(id, *job, None, true, message)?;
            }
            Call::GizmoMenu { job, object, item } => {
                let message = json!({"type": "menu", "item": item, "choice": null, "object": object});
                self.give(id, *job, Some(object), true, message)?;
            }
            Call::Run { job, object } => {
                self.give(id, *job, Some(object), false, json!({"type": "run", "object": object}))?;
            }
            Call::Spoken { job, object, text } => {
                self.give(id, *job, Some(object), false, json!({"type": "spoken", "object": object, "text": text}))?;
            }
            // The state of a gizmo only goes to a process that is ready; others get all of it when they are.
            Call::Taken { object, .. } => {
                let messages = unit.objects.get(object).map(|o| o.messages(object)).unwrap_or_default();
                if let Some(p) = unit.ready() {
                    messages.iter().for_each(|m| p.send(m));
                }
            }
            Call::Input { object, input, value } => {
                if let Some(p) = unit.ready() {
                    p.send(&input_message(object, input, value));
                }
            }
            Call::Choose { object, option, choice } => {
                if let Some(p) = unit.ready() {
                    p.send(&choose_message(object, option, choice));
                }
            }
            Call::Start
            | Call::Stop
            | Call::Enable(_)
            | Call::Gone { .. }
            | Call::Action { .. }
            | Call::Agent { .. }
            | Call::Memory { .. }
            | Call::Free
            | Call::Answer { .. } => {}
        }
        Ok(())
    }

    /// Hands a job to a scaffold, with a folder of its own for the results.
    fn give(
        &mut self,
        id: &str,
        job: JobId,
        object: Option<&String>,
        menu: bool,
        mut message: Value,
    ) -> Result<(), Refusal> {
        let folder = self.folders.temp.job_folder(id, &job.to_string());
        let folder = folder.map_err(|e| ("There is no place for the result.".to_owned(), e.to_string()))?;
        message["job"] = json!(job.to_string());
        message["temp"] = json!(folder.to_string_lossy());
        let Some(unit) = self.units.get_mut(id) else { return Ok(()) };
        let generation = unit.send(Some(job), &message);
        let object = object.cloned();
        self.jobs.insert(job, Job { scaffold: id.into(), generation, object, folder, menu });
        Ok(())
    }

    /// Tells the caller that a call can't be carried out.
    fn refuse(&mut self, id: &str, call: Call, why: Refusal) {
        let (job, object) = match call {
            Call::Applies { ask, .. } => return self.emit(Event::Applies { ask, yes: false, text: String::new() }),
            Call::Menu { job, .. } => (Some(job), None),
            Call::Run { job, object } | Call::Spoken { job, object, .. } | Call::GizmoMenu { job, object, .. } => (Some(job), Some(object)),
            Call::Taken { object, .. } | Call::Choose { object, .. } | Call::Input { object, .. } => (None, Some(object)),
            Call::Start => (None, None),
            Call::Stop
            | Call::Enable(_)
            | Call::Gone { .. }
            | Call::Action { .. }
            | Call::Agent { .. }
            | Call::Memory { .. }
            | Call::Free
            | Call::Answer { .. } => return,
        };
        self.emit(failed(id, job, object, why));
    }

    /// Starts the process of a scaffold that has none.
    fn launch(&mut self, id: &str) -> Result<(), Refusal> {
        let unit = self.units.get_mut(id).ok_or_else(|| plain("There is no such scaffold."))?;
        let name = unit.scaffold.name.clone();
        if !unit.scaffold.enabled {
            return Err(plain(&format!("{name} is not enabled.")));
        }
        let missing = missing(&unit.scaffold.run, &unit.scaffold.needs);
        if !missing.is_empty() {
            let is = if missing.len() == 1 { "is" } else { "are" };
            return Err(plain(&format!("{name} needs {}, which {is} not installed.", missing.join(" and "))));
        }
        if unit.crashed {
            let now = Instant::now();
            unit.restarts.retain(|t| now.duration_since(*t) < RESTARTS_IN);
            if unit.restarts.len() >= RESTARTS {
                return Err(plain(&format!("{name} keeps crashing. Try again in a minute.")));
            }
            unit.restarts.push(now);
        }
        let no_folder = |e: io::Error| ("A folder it needs can't be made.".to_owned(), e.to_string());
        let temp = self.folders.temp.scaffold_folder(id).map_err(no_folder)?;
        let data = self.folders.data.join(id);
        make_folder(&data).map_err(no_folder)?;

        self.generation += 1;
        let generation = self.generation;
        let (to_self, scaffold) = (self.to_self.clone(), id.to_owned());
        let process = Process::start(&unit.scaffold, move |report| {
            let _ = to_self.send(Message::From { scaffold: scaffold.clone(), generation, report });
        })
        .map_err(|e| {
            unit.crashed = true;
            (format!("{name} couldn't be started."), e.to_string())
        })?;
        log::info!("scaffold {id}: started");
        let mut running = Running {
            process,
            generation,
            temp: temp.clone(),
            ready: false,
            limit: Some(Instant::now() + READY_LIMIT),
            stopping: false,
            killed: None,
            unread: 0,
            unread_since: None,
        };
        running.send(&json!({
            "type": "start", "protocol": PROTOCOL, "settings": {},
            "temp": temp.to_string_lossy(), "data": data.to_string_lossy(),
        }));
        unit.process = Some(running);
        unit.crashed = false;
        unit.wanted = false;
        for job in self.jobs.values_mut().filter(|j| j.scaffold == id && j.generation.is_none()) {
            job.generation = Some(generation);
        }
        Ok(())
    }

    fn stop(&mut self, id: &str) {
        let Some(unit) = self.units.get_mut(id) else { return };
        // What has not reached a process yet never will.
        unit.queue.clear();
        unit.wanted = false;
        if let Some(p) = &mut unit.process
            && !p.stopping
        {
            p.stopping = true;
            p.limit = p.killed.is_none().then(|| Instant::now() + STOP_LIMIT);
            p.send(&json!({"type": "stop"}));
            p.process.close_input();
        }
        for job in self.jobs_where(|j| j.scaffold == id && j.generation.is_none()) {
            self.end_job(job, None);
        }
    }

    fn cancel(&mut self, id: JobId) {
        let Some(job) = self.jobs.get(&id) else { return };
        let scaffold = job.scaffold.clone();
        // One that only waits for the process is never handed over.
        let handed_over = self.units.get(&scaffold).is_some_and(|u| u.queue.iter().all(|(job, _)| *job != Some(id)));
        self.forget_job(id);
        if handed_over && let Some(p) = self.units.get_mut(&scaffold).and_then(Unit::ready) {
            p.send(&json!({"type": "cancel", "job": id.to_string()}));
        }
    }

    /// Ends a job as cancelled, although the scaffold may still be busy with it. Its folder is deleted when the
    /// scaffold says that it has ended, or with the process.
    fn forget_job(&mut self, id: JobId) {
        let Some(job) = self.jobs.get(&id) else { return };
        let Some(unit) = self.units.get_mut(&job.scaffold) else { return };
        let waiting = unit.queue.len();
        unit.queue.retain(|(job, _)| *job != Some(id));
        if unit.queue.len() == waiting
            && let Some(generation) = job.generation
        {
            self.forgotten.insert(id, (generation, job.folder.clone()));
            let Some(job) = self.jobs.remove(&id) else { return };
            return self.emit(Event::Cancelled { scaffold: job.scaffold, job: id });
        }
        self.end_job(id, None);
    }

    /// Deletes what a cancelled job left, once it is known to have ended. Whether it was one.
    fn tidy_forgotten(&mut self, job: &str) -> bool {
        let left = number(job, "job-").and_then(|id| self.forgotten.remove(&JobId(id)));
        if let Some((_, folder)) = &left {
            let _ = remove(folder);
        }
        left.is_some()
    }

    /// Ends a job, with an event of its own or else as cancelled, and deletes its folder if nothing in it is
    /// needed.
    fn end_job(&mut self, id: JobId, event: Option<Event>) {
        let Some(job) = self.jobs.remove(&id) else { return };
        let event = event.unwrap_or(Event::Cancelled { scaffold: job.scaffold, job: id });
        if !matches!(&event, Event::Result { files, .. } if !files.is_empty()) {
            let _ = remove(&job.folder);
        }
        self.emit(event);
    }

    fn answer_ask(&mut self, ask: AskId, yes: bool, text: String) {
        if self.asks.remove(&ask).is_some() {
            self.emit(Event::Applies { ask, yes, text });
        }
    }

    fn report(&mut self, id: &str, generation: u64, report: Report) {
        let Some(unit) = self.units.get_mut(id) else { return };
        let Some(p) = unit.process.as_mut().filter(|p| p.generation == generation) else { return };
        match report {
            Report::Written => {
                p.unread = p.unread.saturating_sub(1);
                p.unread_since = (p.unread > 0 && p.killed.is_none()).then(Instant::now);
            }
            Report::Said(message) => self.said(id, generation, message),
            Report::Ended { how, errors } => {
                self.ended(id, generation, &describe(how), how.is_some_and(|h| h.success()), &errors);
            }
        }
    }

    fn ended(&mut self, id: &str, generation: u64, how: &str, success: bool, errors: &str) {
        let mine = self.jobs_where(|j| j.generation == Some(generation));
        let Some(unit) = self.units.get_mut(id) else { return };
        let Some(p) = unit.process.take() else { return };
        // Ending by itself is fine when there is nothing to do.
        let crashed = !p.stopping && !(success && p.ready && mine.is_empty() && unit.objects.is_empty());
        unit.crashed = crashed;
        // The next process reports again what applies then, and only this one could use an answer.
        let mut over = Vec::new();
        for (object, state) in &mut unit.objects {
            let (scaffold, object) = (id.to_owned(), object.clone());
            state.actions.clear();
            if std::mem::take(&mut state.busy) {
                let (scaffold, object) = (scaffold.clone(), object.clone());
                over.push(Event::Busy { scaffold, object, fraction: None, text: String::new() });
            }
            if std::mem::take(&mut state.needs) {
                over.push(Event::Needs { scaffold, object, input: None, text: String::new(), actions: Vec::new() });
            }
        }
        let questions = std::mem::take(&mut unit.questions).into_keys();
        over.extend(questions.map(|ask| Event::Withdrawn { scaffold: id.into(), ask }));
        unit.agents.clear();
        if crashed {
            log::warn!("scaffold {id}: ended unexpectedly ({how})");
            unit.queue.clear();
        } else {
            log::info!("scaffold {id}: stopped");
        }
        let name = &unit.scaffold.name;
        let text = match p.killed {
            Some(why) => format!("{name} was stopped. {why}"),
            None => format!("{name} has crashed."),
        };
        let why = (text, format!("The process ended with {how}.\n{errors}"));
        if crashed && mine.is_empty() {
            self.emit(failed(id, None, None, why.clone()));
        }
        for job in mine {
            if p.stopping {
                self.end_job(job, None);
            } else {
                self.fail_job(id, job, &why);
            }
        }
        self.forgotten.retain(|_, (of, folder)| {
            if *of == generation {
                let _ = remove(folder);
            }
            *of != generation
        });
        over.into_iter().for_each(|event| self.emit(event));
        self.emit(Event::Stopped { scaffold: id.into() });

        // Calls that came while it was stopping wait for a new process.
        if self.units.get(id).is_some_and(|u| u.wanted)
            && let Err(why) = self.launch(id)
        {
            if let Some(unit) = self.units.get_mut(id) {
                unit.queue.clear();
                unit.wanted = false;
            }
            for job in self.jobs_where(|j| j.scaffold == id && j.generation.is_none()) {
                self.fail_job(id, job, &why);
            }
        }
    }

    fn fail_job(&mut self, id: &str, job: JobId, why: &Refusal) {
        let object = self.jobs.get(&job).and_then(|j| j.object.clone());
        self.end_job(job, Some(failed(id, Some(job), object, why.clone())));
    }

    /// A job that this process was given and that has not ended, and its object.
    fn known(&self, generation: u64, job: &str) -> Option<(JobId, Option<String>)> {
        let id = JobId(number(job, "job-")?);
        let job = self.jobs.get(&id).filter(|j| j.generation == Some(generation))?;
        Some((id, job.object.clone()))
    }

    fn said(&mut self, id: &str, generation: u64, message: FromScaffold) {
        let scaffold = id.to_owned();
        let Some(unit) = self.units.get_mut(id) else { return };
        match message {
            FromScaffold::Ready => {
                let Some(p) = unit.process.as_mut().filter(|p| !p.ready) else { return };
                p.ready = true;
                if p.stopping {
                    return;
                }
                p.limit = None;
                for (object, state) in &mut unit.objects {
                    state.messages(object).iter().for_each(|m| p.send(m));
                    state.replayed = Some((Instant::now() + REPLAY_TIME, state.inputs.keys().cloned().collect()));
                }
                unit.queue.drain(..).for_each(|(_, line)| p.send_line(line));
                self.emit(Event::Started { scaffold });
            }
            FromScaffold::Applies { ask, yes, text } => {
                if let Some(ask) = number(&ask, "ask-").map(AskId) {
                    let in_time = self.asks.get(&ask).is_some_and(|by| Instant::now() <= *by);
                    self.answer_ask(ask, yes && in_time, tidy(&text, MAX_CAPTION));
                }
            }
            FromScaffold::Progress { job, object, fraction, text, label, preview } => {
                let (fraction, text) = (fraction.map(|f| f.clamp(0.0, 1.0) as f32), tidy(&text, 300));
                match (job, object) {
                    (Some(job), object) => {
                        // Not worth a complaint: it may have been taken away already.
                        let temp = unit.process.as_ref().map(|p| p.temp.clone());
                        let preview = preview.zip(temp).and_then(|(p, temp)| check_files(&temp, &[p]).ok()?.pop());
                        if let Some((job, own)) = self.known(generation, &job) {
                            self.emit(Event::Progress { scaffold, job, object: object.or(own), fraction, text, label: tidy(&label, 200), preview });
                        }
                    }
                    (None, Some(object)) => {
                        if let Some(state) = unit.objects.get_mut(&object) {
                            state.busy = !text.is_empty();
                            self.emit(Event::Busy { scaffold, object, fraction, text });
                        }
                    }
                    (None, _) => {}
                }
            }
            FromScaffold::Result { job, object, files, text, caption } => {
                let Some(temp) = unit.process.as_ref().map(|p| p.temp.clone()) else { return };
                if self.tidy_forgotten(&job) {
                    return;
                }
                let Some((job, own)) = self.known(generation, &job) else { return };
                let object = object.or(own);
                let event = match check_files(&temp, &files) {
                    Ok(files) => Event::Result { scaffold, job, object, files, text: tidy(&text, 300), caption: tidy(&caption, MAX_CAPTION) },
                    Err(detail) => {
                        log::warn!("scaffold {id}: refused a result");
                        failed(id, Some(job), object, ("The result can't be used.".into(), detail))
                    }
                };
                self.end_job(job, Some(event));
            }
            FromScaffold::Error { job, object, text, detail, inputs } => {
                let (text, detail) = (tidy(&text, 300), tidy(&detail, 16_000));
                let (job, own) = match job {
                    Some(job) if self.tidy_forgotten(&job) => return,
                    Some(job) => match self.known(generation, &job) {
                        Some((job, own)) => (Some(job), own),
                        None => return,
                    },
                    None => (None, None),
                };
                let object = object.or(own);
                // Only inputs that the gizmo has, each once.
                let mut unset: Vec<String> = Vec::new();
                if let (Some(object), Some(unit)) = (&object, self.units.get(id)) {
                    for input in inputs {
                        if unit.input(object, &input).is_some() && !unset.contains(&input) {
                            unset.push(input);
                        }
                    }
                }
                let event = Event::Failed { scaffold, job, object, text, detail, inputs: unset };
                match job {
                    Some(job) => self.end_job(job, Some(event)),
                    None => self.emit(event),
                }
            }
            FromScaffold::Make { job, gizmo, tag } => {
                let declared = unit.scaffold.gizmos.iter().any(|g| g.id == gizmo);
                if self.tidy_forgotten(&job) {
                    return;
                }
                let from_menu = |job: &JobId| self.jobs.get(job).is_some_and(|j| j.menu);
                match self.known(generation, &job) {
                    Some((job, _)) if declared && tag.len() <= MAX_TAG && from_menu(&job) => {
                        self.end_job(job, Some(Event::Make { scaffold, job, gizmo, tag }));
                    }
                    _ => log::warn!("scaffold {id}: ignored a `make` that isn't allowed"),
                }
            }
            FromScaffold::Open { job, folder, url } => {
                if self.tidy_forgotten(&job) {
                    return;
                }
                let folder = folder.map(PathBuf::from).filter(|f| f.is_absolute() && f.is_dir());
                let url = url.filter(|u| is_page(u));
                let from_menu = |job: &JobId| self.jobs.get(job).is_some_and(|j| j.menu);
                match (self.known(generation, &job).filter(|j| from_menu(&j.0)), folder, url) {
                    (Some((job, object)), Some(folder), None) => {
                        self.end_job(job, Some(Event::Open { scaffold, job, object, folder }));
                    }
                    (Some((job, object)), None, Some(url)) => {
                        self.end_job(job, Some(Event::Page { scaffold, job, object, url }));
                    }
                    _ => log::warn!("scaffold {id}: ignored an `open` that isn't allowed"),
                }
            }
            FromScaffold::Set { object, input, text, files } => {
                let is_text = unit.input(&object, &input).map(|i| i.takes == InputType::Text);
                let value = unit.objects.get(&object).and_then(|state| match (text, files) {
                    (Some(text), None) if is_text == Some(true) && text.len() <= MAX_SET => {
                        let text: String = text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect();
                        Some(if text.is_empty() { Input::Clear } else { Input::Text(text) })
                    }
                    // Only what the user had connected there: a scaffold can't put other files into the space.
                    (None, Some(files)) if is_text.is_some() => {
                        let files: Vec<_> = files.into_iter().map(PathBuf::from).collect();
                        let known = state.connected.get(&input);
                        let all_known = files.iter().all(|f| known.is_some_and(|k| k.contains(f)));
                        all_known.then_some(if files.is_empty() { Input::Clear } else { Input::Files(files) })
                    }
                    _ => None,
                });
                let (Some(value), Some(state)) = (value, unit.objects.get_mut(&object)) else {
                    return log::warn!("scaffold {id}: ignored a `set` that isn't allowed");
                };
                if state.replayed.as_ref().is_some_and(|(t, inputs)| Instant::now() < *t && inputs.contains(&input)) {
                    return log::debug!("scaffold {id}: ignored a `set` that is older than the input");
                }
                state.hold(&input, value.clone());
                self.emit(Event::Set { scaffold, object, input, value });
            }
            FromScaffold::Needs { object, input, text, actions } => {
                let declared = input.as_ref().is_none_or(|i| unit.input(&object, i).is_some());
                let Some(state) = unit.objects.get_mut(&object).filter(|_| declared) else {
                    return log::warn!("scaffold {id}: ignored a `needs` that isn't allowed");
                };
                // One that is ready has nothing to press.
                let actions = if input.is_some() { tidy_actions(actions) } else { Vec::new() };
                state.needs = input.is_some();
                state.actions = actions.iter().map(|a| a.id.clone()).collect();
                self.emit(Event::Needs { scaffold, object, input, text: tidy(&text, 300), actions });
            }
            FromScaffold::Options { object, options } => {
                if unit.objects.contains_key(&object) {
                    self.emit(Event::Options { scaffold, object, options });
                }
            }
            FromScaffold::Question { ask, object, title, fields, actions } => {
                if object.as_ref().is_some_and(|o| !unit.objects.contains_key(o)) {
                    return log::debug!("scaffold {id}: ignored a question about a gizmo that is gone");
                }
                unit.questions.insert(ask.clone(), object.clone());
                self.emit(Event::Question { scaffold, ask, object, title: tidy(&title, 300), fields, actions });
            }
            FromScaffold::Withdraw { ask } => {
                if unit.questions.remove(&ask).is_some() {
                    self.emit(Event::Withdrawn { scaffold, ask });
                }
            }
            FromScaffold::Agent { object, task } => {
                if object.as_ref().is_some_and(|o| !unit.objects.contains_key(o)) {
                    return log::debug!("scaffold {id}: ignored a task about a gizmo that is gone");
                }
                unit.agents.insert(object.clone());
                self.emit(Event::Agent { scaffold, object, task: tidy(&task, 16_000) });
            }
            FromScaffold::Memory { ask, need, what } => self.emit(Event::Memory { scaffold, ask, need, what: tidy(&what, 80) }),
            FromScaffold::Release { ask } => self.emit(Event::Released { scaffold, ask }),
            FromScaffold::Freed => self.emit(Event::Freed { scaffold }),
            FromScaffold::Unknown => {}
        }
    }
}

fn plain(text: &str) -> Refusal {
    (text.into(), String::new())
}

fn failed(id: &str, job: Option<JobId>, object: Option<String>, (text, detail): Refusal) -> Event {
    Event::Failed { scaffold: id.into(), job, object, text, detail, inputs: Vec::new() }
}

/// The first few actions that have an id and a label, with labels that fit on a button.
fn tidy_actions(actions: Vec<Action>) -> Vec<Action> {
    let mut kept: Vec<Action> = Vec::new();
    for action in actions {
        let label = tidy(&action.label, 40).replace('\n', " ");
        let fine = !action.id.is_empty() && action.id.len() <= 64 && !label.trim().is_empty();
        if fine && kept.len() < MAX_ACTIONS && kept.iter().all(|k| k.id != action.id) {
            kept.push(Action { id: action.id, label });
        }
    }
    kept
}

/// Paths as text; `None` if one is not valid UTF-8, which JSON can't carry.
fn texts(files: &[PathBuf]) -> Option<Vec<&str>> {
    files.iter().map(|f| f.to_str()).collect()
}

/// Files or folders inside `temp`, which has its own symlinks resolved already.
fn check_files(temp: &Path, files: &[String]) -> Result<Vec<PathBuf>, String> {
    if files.len() > MAX_FILES {
        return Err(format!("The result has more than {MAX_FILES} files."));
    }
    let check = |file: &String| {
        let path = Path::new(file);
        if !path.is_absolute() {
            return Err("A path in the result is not absolute.".into());
        }
        let real = path.canonicalize().map_err(|e| format!("A file of the result can't be found: {e}"))?;
        if real == temp || !real.starts_with(temp) {
            return Err("A file of the result is not in the scaffold's temporary folder.".into());
        }
        let info = real.symlink_metadata().map_err(|e| format!("A file of the result can't be read: {e}"))?;
        if info.is_file() || info.is_dir() { Ok(real) } else { Err("The result is neither a file nor a folder.".into()) }
    };
    files.iter().map(check).collect()
}
