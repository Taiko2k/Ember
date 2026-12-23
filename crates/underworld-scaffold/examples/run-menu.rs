//! Runs one menu job of a scaffold from the command line and prints what happens.
//!
//!     cargo run -p underworld-scaffold --example run-menu -- [--temp FOLDER] ROOT SCAFFOLD ITEM CHOICE FILE...
//!
//! `ROOT` is a folder with scaffolds, such as `scaffolds`; `CHOICE` is `-` for none. Results stay in a folder
//! under the system's temporary folder, or in the one given. Shows the scaffold's stderr with RUST_LOG=debug.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use underworld_scaffold::{Event, Folders, Root, Runner, TempStore, find};

fn main() -> ExitCode {
    env_logger::init();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut temp = std::env::temp_dir().join(format!("underworld-run-menu-{}", std::process::id()));
    if args.len() > 1 && args[0] == "--temp" {
        temp = PathBuf::from(args.remove(1));
        args.remove(0);
    }
    let [root, scaffold, item, choice, files @ ..] = args.as_slice() else {
        eprintln!("usage: run-menu [--temp FOLDER] ROOT SCAFFOLD ITEM CHOICE|- FILE...");
        return ExitCode::from(2);
    };
    match run(&temp, root, scaffold, item, choice, files) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run(temp: &Path, root: &str, scaffold: &str, item: &str, choice: &str, files: &[String]) -> std::io::Result<bool> {
    let found = find(&[Root { path: root.into(), builtin: true }], |_| true);
    for problem in &found.problems {
        eprintln!("{}: {}", problem.folder.display(), problem.text);
    }
    let files = files.iter().map(std::path::absolute).collect::<Result<Vec<_>, _>>()?;
    let folders = Folders { temp: TempStore::new(&temp.join("results"))?, data: temp.join("data") };
    let runner = Runner::new(found.scaffolds, folders)?;
    let job = runner.menu(scaffold, item, (choice != "-").then_some(choice), &files);
    let good = loop {
        match runner.poll() {
            Some(Event::Progress { fraction: Some(f), text, .. }) => println!("{:3.0} % {text}", f * 100.0),
            Some(Event::Progress { text, .. }) => println!("  ... {text}"),
            Some(Event::Result { files, text, .. }) => {
                files.iter().for_each(|f| println!("{}", f.display()));
                if !text.is_empty() {
                    println!("{text}");
                }
                break true;
            }
            Some(Event::Failed { job: failed, text, detail, .. }) => {
                eprintln!("{text}\n{detail}");
                if failed == Some(job) {
                    break false;
                }
            }
            Some(Event::Make { gizmo, .. }) => {
                println!("makes the gizmo {gizmo}");
                break true;
            }
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(11)),
        }
    };
    runner.shut_down();
    Ok(good)
}
