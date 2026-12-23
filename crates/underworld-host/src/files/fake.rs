//! Gizmos for tests only: in the unit tests, and in the drawer with the feature `test-gizmo`.
//! "Test mill" takes an image, words and a size, and makes a text file for each run.

use std::path::PathBuf;
use std::sync::mpsc;

use super::gizmo::{Ask, Design, InputDesign, Maker, MenuDesign, Say, Takes, Value};
use super::look::Kind;
use super::menu::Choice;
use super::temp::Temp;

pub const MILL: &str = "test.mill";
/// Shows nothing but what it needs until it has a folder.
pub const NEEDY: &str = "test.needy";

pub struct Fake {
    temp: Temp,
    tx: mpsc::Sender<Say>,
    rx: mpsc::Receiver<Say>,
    /// Object, gizmo, words.
    objects: Vec<(u32, String, String)>,
    /// All it was asked, for the unit tests.
    pub heard: mpsc::Sender<Ask>,
}

fn choice(id: &str) -> Choice {
    Choice { id: id.into(), label: format!("Size {id}") }
}

impl Fake {
    pub fn new(temp: Temp) -> (Self, mpsc::Receiver<Ask>) {
        let ((tx, rx), (heard, asks)) = (mpsc::channel(), mpsc::channel());
        (Self { temp, tx, rx, objects: Vec::new(), heard }, asks)
    }
}

impl Maker for Fake {
    fn designs(&self) -> Vec<Design> {
        let input = |id: &str, label: &str, takes, kinds: &[Kind], extensions: &[&str]| InputDesign { id: id.into(), label: label.into(), takes, kinds: kinds.to_vec(), extensions: extensions.iter().map(|e| (*e).into()).collect(), moves: false };
        let mill = Design {
            id: MILL.into(),
            label: "Test mill".into(),
            icon: "file:archive".into(),
            inputs: vec![input("image", "Image", Takes::File, &[Kind::Image], &[]), input("words", "Words", Takes::Text, &[], &["txt"]), input("size", "Size", Takes::Choice, &[], &[])],
            output: true,
            run: Some("Grind".into()),
            menu: vec![MenuDesign { id: "folder".into(), label: "Open folder".into(), icon: "file:folder-small".into() }, MenuDesign { id: "again".into(), label: "Another one".into(), icon: "file:copy".into() }],
        };
        let home = input("home", "Mill folder", Takes::Folder, &[], &[]);
        vec![mill.clone(), Design { id: NEEDY.into(), label: "Needy mill".into(), inputs: [vec![home], mill.inputs.clone()].concat(), ..mill }]
    }

    fn ask(&mut self, ask: Ask) {
        let _ = self.heard.send(ask.clone());
        let say = |s| drop(self.tx.send(s));
        match ask {
            Ask::Taken { object, gizmo, .. } => {
                if gizmo == NEEDY {
                    say(Say::Needs { object, input: Some("home".into()), text: "Point it at the folder of a mill".into(), actions: vec![Choice { id: "agent".into(), label: "Agent setup".into() }] });
                }
                say(Say::Options { object, input: "size".into(), choices: vec![choice("1"), choice("2")], chosen: Some("1".into()) });
                self.objects.push((object, gizmo, String::new()));
            }
            Ask::Input { object, input, value } => match (input.as_str(), value) {
                ("words", Value::Text(t)) => self.objects.iter_mut().filter(|o| o.0 == object).for_each(|o| o.2 = t.clone()),
                ("words", Value::Files(_)) => self.objects.iter_mut().filter(|o| o.0 == object).for_each(|o| o.2 = "from a file".into()),
                ("words", Value::None) => self.objects.iter_mut().filter(|o| o.0 == object).for_each(|o| o.2.clear()),
                ("home", Value::Files(_)) => say(Say::Needs { object, input: None, text: String::new(), actions: Vec::new() }),
                _ => {}
            },
            Ask::Run { job, object } => {
                let words = self.objects.iter().find(|o| o.0 == object).map(|o| o.2.clone()).unwrap_or_default();
                if words.is_empty() {
                    return say(Say::Failed { job: Some(job), object, text: "Nothing to grind".into(), inputs: vec!["words".into()] });
                }
                say(Say::Progress { object, fraction: Some(0.4), text: "Grinding".into() });
                let (tx, temp) = (self.tx.clone(), self.temp.clone());
                std::thread::spawn(move || {
                    let made = temp.folder().and_then(|f| {
                        let file = f.join("flour.txt");
                        std::fs::write(&file, words).map(|()| file)
                    });
                    let _ = tx.send(match made {
                        Ok(f) => Say::Result { job, files: vec![f], text: String::new() },
                        Err(_) => Say::Failed { job: Some(job), object, text: "No room".into(), inputs: Vec::new() },
                    });
                });
            }
            Ask::Menu { job, item, .. } if item == "folder" => say(Say::Open { job, folder: std::env::var_os("TEST_TMP").map_or_else(std::env::temp_dir, PathBuf::from) }),
            Ask::Menu { job, .. } => say(Say::Make { job, gizmo: MILL.into(), tag: "copy".into() }),
            Ask::Action { object, .. } => {
                say(Say::Set { object, input: "words".into(), value: Value::Text("set up".into()) });
                say(Say::Progress { object, fraction: None, text: "The agent was asked".into() });
            }
            Ask::Choose { .. } | Ask::Gone { .. } => {}
        }
    }

    fn poll(&mut self) -> Option<Say> {
        self.rx.try_recv().ok()
    }
}
