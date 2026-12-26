//! Gizmos that do something: what one has (inputs, an output, an action, menu items) and what is set
//! there, and how Halcyon talks with whoever makes it work ([`Maker`]). The messages are those of the
//! contract in CONCEPT/SCAFFOLDS.md; nothing here knows what a gizmo is for.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::crop;
use super::look::Kind;
pub use super::menu::Setting;
use super::menu::{Choice, Item};
use crate::input::hints::{Button, Hints, Way};

/// How long a node flashes, s.
pub const FLASH_S: f64 = 1.2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Takes {
    /// One of a list that the maker sends.
    Choice,
    /// Typed or spoken.
    Text,
    File,
    /// One file, or an object with several.
    Files,
    Folder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputDesign {
    pub id: String,
    pub label: String,
    pub takes: Takes,
    /// Files that may be connected: of these kinds, or with these extensions (in lower case). A
    /// `File` input without any takes all files.
    pub kinds: Vec<Kind>,
    pub extensions: Vec<String>,
    /// What to say of it while nothing is in it.
    pub empty: Option<String>,
    /// It changes what it is given: a move wire fits too, and what is brought to it by hand is to be
    /// moved. It stays connected when the two part. Other inputs only read.
    pub moves: bool,
}

impl InputDesign {
    pub fn accepts(&self, kind: Kind, file: &Path) -> bool {
        let named = !self.kinds.is_empty() || !self.extensions.is_empty();
        match self.takes {
            Takes::Folder => kind == Kind::Folder,
            Takes::File | Takes::Files if !named => kind != Kind::Folder,
            _ => self.kinds.contains(&kind) || file.extension().is_some_and(|e| self.extensions.contains(&e.to_string_lossy().to_lowercase())),
        }
    }

    /// Text that is in no file.
    pub fn accepts_text(&self) -> bool {
        self.takes == Takes::Text
    }

    /// For a wire that brings something else.
    pub fn wants(&self) -> String {
        let what = match self.takes {
            Takes::Folder => "a folder".into(),
            Takes::Text => "text files".into(),
            Takes::Choice if self.extensions.is_empty() => "none: click it to choose".into(),
            _ if !self.extensions.is_empty() => self.extensions.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(" and ") + " files",
            _ => match self.kinds.first() {
                Some(k) => format!("{} files", k.name()),
                None => "files".into(),
            },
        };
        format!("{} takes {what}", self.label)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuDesign {
    pub id: String,
    pub label: String,
    /// Image id.
    pub icon: String,
}

/// What the drawer offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Design {
    pub id: String,
    pub label: String,
    /// Image id.
    pub icon: String,
    /// From top to bottom.
    pub inputs: Vec<InputDesign>,
    pub output: bool,
    /// The label of its action, if it has one.
    pub run: Option<String>,
    pub menu: Vec<MenuDesign>,
}

/// What only some gizmos have.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extra {
    /// What is said while pointing at it or holding it is for it: [`Ask::Spoken`].
    pub speak: bool,
    /// It is a 3D model: [`super::printer`].
    pub printer: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Value {
    #[default]
    None,
    Text(String),
    Files(Vec<PathBuf>),
}

/// The face of a gizmo with more to it than its inputs: a picture and what is known about what is
/// connected, and what will come of it. Its settings are in a list beside it ([`super::menu`]), and
/// a choice there says [`Ask::Choose`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Board {
    /// Nothing is connected: the title and the facts say what to do.
    pub empty: bool,
    pub title: String,
    pub facts: String,
    /// What activating it makes, or why it can't.
    pub outcome: String,
    pub problem: bool,
    /// How large that is at most.
    pub size: String,
    /// The settings in a few words.
    pub words: String,
    /// What is lost or left out.
    pub notes: Vec<String>,
    pub settings: Vec<Setting>,
    /// Activating it does something.
    pub ready: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doing {
    Waiting,
    /// Percent, if that is known.
    Running(Option<u8>),
    Failed,
}

/// One of several things that a gizmo works on. Its button says [`Ask::Action`] with [`STOP`] and
/// the id: it isn't wanted any more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bar {
    pub id: u64,
    pub label: String,
    /// What it is made into; or why it failed.
    pub detail: String,
    pub status: String,
    pub doing: Doing,
}

pub const STOP: &str = "stop:";

/// Halcyon says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    Taken { object: u32, gizmo: String, tag: Option<String> },
    Gone { object: u32 },
    Input { object: u32, input: String, value: Value },
    Choose { object: u32, option: String, choice: String },
    Run { job: u64, object: u32 },
    Action { object: u32, action: String },
    Menu { job: u64, object: u32, item: String },
    /// This is its new text, and it is to begin.
    Spoken { job: u64, object: u32, text: String },
    /// Whether an item of [`Maker::items`] that `asks` is for these files.
    Offers { number: u64, item: String, files: Vec<PathBuf> },
    /// Such an item was chosen for files, with what was chosen or entered in its second panel.
    Item { job: u64, item: String, choice: Option<String>, files: Vec<PathBuf> },
    /// What became of a [`Say::Task`].
    Task { object: u32, state: Told },
    /// What is to be done with this picture now.
    Crop { object: u32, number: u64, wish: crop::Wish },
    /// What would come of it, only to be looked at. `fine`: with all that can be seen.
    Live { object: u32, number: u64, wish: crop::Wish, fine: bool },
}

/// What became of something that an agent was asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Told {
    /// It has it now.
    Started,
    /// It has ended its turn. That may have been a question.
    Done,
    Failed,
}

/// The maker says. Every job ends with one of `Result`, `Failed`, `Open` and `Make`.
#[derive(Clone, Debug, PartialEq)]
pub enum Say {
    /// What a choice input offers now.
    Options { object: u32, input: String, choices: Vec<Choice>, chosen: Option<String> },
    /// It can't work before this input is set. Without one it is ready.
    Needs { object: u32, input: Option<String>, text: String, actions: Vec<Choice> },
    /// It asks something, and nothing else can be done with it before that. The answer is one of the
    /// actions; [`Say::Needs`] ends it.
    Question { object: u32, text: String, actions: Vec<Choice> },
    /// What can be set on it, for one without a board.
    Settings { object: u32, settings: Vec<Setting> },
    /// The answer to [`Ask::Offers`], and what the text box of the item starts with.
    Offers { number: u64, yes: bool, text: String },
    /// The user wants an agent to do this for the gizmo.
    Task { object: u32, task: String },
    /// The job of an [`Ask::Item`] is one of this gizmo from now on.
    Adopt { job: u64, object: u32 },
    Set { object: u32, input: String, value: Value },
    /// An empty text ends it.
    Progress { object: u32, fraction: Option<f32>, text: String },
    /// Its face from now on.
    Board { object: u32, board: Box<Board> },
    /// For its board, as PNG; without data there is none.
    Picture { object: u32, png: Vec<u8>, size: (u32, u32) },
    /// How what it makes looks so far, or no longer.
    Preview { object: u32, picture: Option<Developing> },
    /// All it works on, for the stack above it. The first one is next to it.
    Queue { object: u32, bars: Vec<Bar> },
    /// Temporary files, which become objects.
    Result { job: u64, files: Vec<PathBuf>, text: String },
    /// The same, of a job that goes on. `caption`: what they were made from, which stays with them.
    Made { job: u64, files: Vec<PathBuf>, caption: String },
    /// `inputs`: these are not set. Without a text, it is said elsewhere.
    Failed { job: Option<u64>, object: u32, text: String, inputs: Vec<String> },
    Open { job: u64, folder: PathBuf },
    /// A web page, for the browser.
    Page { job: u64, url: String },
    Make { job: u64, gizmo: String, tag: String },
    /// A picture to choose a part of, or none any more.
    Crop { object: u32, picture: Option<crop::Picture> },
    /// The answer to [`Ask::Live`].
    Live { object: u32, number: u64, pixels: Option<crop::Pixels> },
}

/// A picture that isn't finished.
#[derive(Clone)]
pub struct Developing(pub std::sync::Arc<halcyon_ui::render::Picture>);

impl std::fmt::Debug for Developing {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Developing({:?})", self.0.size())
    }
}

/// Each is another one.
impl PartialEq for Developing {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Who makes gizmos work. No call may wait: they come from the frame loop.
pub trait Maker {
    fn designs(&self) -> Vec<Design>;
    fn ask(&mut self, ask: Ask);
    fn poll(&mut self) -> Option<Say>;

    fn extra(&self, _gizmo: &str) -> Extra {
        Extra::default()
    }

    /// What it adds to the menu of files. The ids are unique among all makers.
    fn items(&self) -> Vec<Item> {
        Vec::new()
    }

    /// For the control legend: what the buttons do with one of its gizmos, where that differs from
    /// what its design says ([`Gizmo::hints`]). What is claimed here comes first. Only asked while
    /// a legend is out, but in each frame then.
    fn hints(&self, _object: u32, _gizmo: &str, _at: At, _out: &mut Hints) {}
}

/// Where a gizmo is for the hand that the hints are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// The laser is on it, but not on its menu or a node.
    Pointed,
    Held,
    /// It stays in the hand without the grip, until that is pressed again. No gizmo does yet.
    #[cfg_attr(not(test), allow(dead_code))]
    Locked,
}

#[derive(Clone, Debug)]
pub struct Input {
    pub design: InputDesign,
    pub value: Value,
    pub choices: Vec<Choice>,
    pub chosen: Option<String>,
    /// The object that is connected, and whether that was by bringing the two together.
    pub from: Option<(u32, bool)>,
    /// It was connected to be moved, not copied. Only for a design that `moves`.
    pub moves: bool,
    /// It flashes until then.
    pub flash: f64,
}

impl Input {
    pub fn set(&self) -> bool {
        self.value != Value::None || self.chosen.is_some()
    }

    /// A short form of what is set.
    pub fn short(&self) -> String {
        match &self.value {
            Value::Text(t) => t.split_whitespace().collect::<Vec<_>>().join(" "),
            Value::Files(f) => match &f[..] {
                [] => String::new(),
                [one] => one.file_name().unwrap_or(one.as_os_str()).to_string_lossy().into_owned(),
                more => format!("{} files", more.len()),
            },
            Value::None => self.chosen.as_ref().map(|c| self.choices.iter().find(|x| x.id == *c).map_or(c.clone(), |x| x.label.clone())).unwrap_or_default(),
        }
    }
}

/// Where results go.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Goal {
    #[default]
    Middle,
    Point(glam::Vec3),
    Object(u32),
    Folder(PathBuf),
}

pub struct Needs {
    /// None: it is a question, and no input would answer it.
    pub input: Option<usize>,
    pub text: String,
    pub actions: Vec<Choice>,
}

pub struct Gizmo {
    /// In [`super::Files::makers`].
    pub maker: usize,
    pub design: Design,
    pub extra: Extra,
    pub inputs: Vec<Input>,
    pub goal: Goal,
    pub needs: Option<Needs>,
    /// What it is doing: percent, if that is known, and a text.
    pub busy: Option<(Option<u8>, String)>,
    /// Runs that have not ended, with the hand that started each.
    pub jobs: Vec<(u64, usize)>,
    /// Results since it was taken, for lining them up.
    pub results: usize,
    /// Those of the last run.
    pub last: Vec<u32>,
    /// The picture and the frame of the crop gizmo.
    pub crop: Option<crop::Crop>,
    /// The crop gizmo's glass, with a picture or without.
    pub pane: Option<crop::Pane>,
    /// It is the sort gun.
    pub gun: Option<Box<super::gun::Gun>>,
    /// What the control legend shows.
    pub legend: Arc<crate::legend::Sheet>,
    pub board: Option<Board>,
    /// Image id and size, px.
    pub picture: Option<(String, (u32, u32))>,
    pub bars: Vec<Bar>,
    /// What can be set on one without a board.
    pub options: Vec<Setting>,
    /// It is a printer with a 3D body.
    pub machine: Option<Box<super::printer::Machine>>,
}

impl Gizmo {
    pub fn new(maker: usize, design: Design, extra: Extra) -> Self {
        let inputs = design.inputs.iter().map(|d| Input { design: d.clone(), value: Value::None, choices: Vec::new(), chosen: None, from: None, moves: false, flash: 0.0 }).collect();
        let pane = (design.id == crop::CROP).then(crop::Pane::default);
        Self { maker, design, extra, inputs, pane, goal: Goal::Middle, needs: None, busy: None, jobs: Vec::new(), results: 0, last: Vec::new(), crop: None, gun: None, legend: Default::default(), board: None, picture: None, bars: Vec::new(), options: Vec::new(), machine: None }
    }

    /// What its design says about the buttons.
    pub fn hints(&self, at: At, out: &mut Hints) {
        if at == At::Pointed {
            return;
        }
        if at == At::Locked {
            out.add(Button::Grip, Way::Press, "Put down");
        }
        if let (Some(run), None) = (self.run(), &self.needs) {
            out.press(run);
        }
    }

    /// The inputs that show, by their place.
    pub fn shown(&self) -> Vec<usize> {
        self.needs.as_ref().map_or_else(|| (0..self.inputs.len()).collect(), |n| n.input.into_iter().collect())
    }

    /// What its button says.
    pub fn run(&self) -> Option<String> {
        let run = self.design.run.clone()?;
        Some(if self.unfinished() { "Add to queue".into() } else { run })
    }

    /// What can be set on it now, in the list that its settings button opens. Without any it has no
    /// such button.
    pub fn settings(&self) -> &[Setting] {
        if let Some(c) = &self.crop {
            return c.settings();
        }
        if self.needs.is_some() {
            return &[];
        }
        self.board.as_ref().map_or(&self.options, |b| &b.settings)
    }

    /// Something in the stack isn't done.
    pub fn unfinished(&self) -> bool {
        self.bars.iter().any(|b| b.doing != Doing::Failed)
    }

    pub fn input(&self, id: &str) -> Option<usize> {
        self.inputs.iter().position(|i| i.design.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_take_what_they_name() {
        let input = |takes, kinds: &[Kind], ext: &[&str]| InputDesign { id: "i".into(), label: "In".into(), takes, kinds: kinds.to_vec(), extensions: ext.iter().map(|e| (*e).into()).collect(), empty: None, moves: false };
        let png = Path::new("/a.PNG");
        assert!(input(Takes::File, &[], &[]).accepts(Kind::Image, png) && !input(Takes::File, &[], &[]).accepts(Kind::Folder, png));
        assert!(input(Takes::File, &[Kind::Image], &[]).accepts(Kind::Image, png) && !input(Takes::File, &[Kind::Audio], &[]).accepts(Kind::Image, png));
        let text = input(Takes::Text, &[], &["txt", "md"]);
        assert!(text.accepts(Kind::Document, Path::new("/a.md")) && !text.accepts(Kind::Image, png) && text.accepts_text());
        assert!(input(Takes::Folder, &[], &[]).accepts(Kind::Folder, png) && !input(Takes::Choice, &[], &[]).accepts(Kind::Document, png));
        assert_eq!(input(Takes::Choice, &[], &["safetensors"]).wants(), "In takes .safetensors files");
    }
}
