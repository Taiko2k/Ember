mod common;

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::{Place, alive, drain, eventually, png, wait};
use halcyon_scaffold::{AgentState, Event, Input, JobId, Runner};
use serde_json::json;

/// How a job ended: the text of the error, `None` for a result.
fn end(runner: &Runner, job: JobId, limit: f32) -> Result<Vec<PathBuf>, String> {
    wait(runner, limit, |event| match event {
        Event::Result { job: j, files, .. } if *j == job => Some(Ok(files.clone())),
        Event::Failed { job: Some(j), text, detail, .. } if *j == job => Some(Err(format!("{text} {detail}"))),
        Event::Cancelled { job: j, .. } if *j == job => Some(Err("CANCELLED".into())),
        Event::Make { job: j, .. } if *j == job => Some(Err("MADE".into())),
        Event::Open { job: j, .. } if *j == job => Some(Err("OPENED".into())),
        _ => None,
    })
}

fn types(place: &Place) -> Vec<String> {
    place.told().iter().map(|m| m["type"].as_str().unwrap().to_owned()).collect()
}

#[test]
fn a_menu_job() {
    let place = Place::new();
    let runner = place.runner("good");
    let before = Instant::now();
    let job = runner.menu("fake", "ok", Some("one"), &png());
    assert!(before.elapsed() < Duration::from_millis(5), "a call has to return at once");
    let events = drain(&runner, 0.7);
    assert!(matches!(&events[0], Event::Started { .. }));
    assert!(matches!(&events[1], Event::Progress { fraction: Some(f), text, label, .. } if *f == 0.5 && text == "Halfway" && label == "A fox"));
    assert!(matches!(&events[2], Event::Progress { fraction: None, .. }));
    let Event::Result { files, text, caption, .. } = &events[3] else { panic!("{events:?}") };
    assert_eq!((&text[..], &caption[..]), ("A remark", "a red\nfox"));
    // Nothing is said about a job that has ended.
    assert_eq!(events.len(), 4, "{events:?}");
    let message: serde_json::Value = serde_json::from_slice(&std::fs::read(&files[0]).unwrap()).unwrap();
    assert_eq!(message["choice"], "one");
    assert_eq!(message["files"], json!(["/some/where/a.png"]));
    assert_eq!(message["job"], job.to_string());
    runner.shut_down();
    assert!(files[0].exists());
}

#[test]
fn results_are_checked() {
    let place = Place::new();
    let runner = place.runner("good");
    for item in ["outside", "dots", "link", "fifo", "nothing-there", "itself"] {
        let job = runner.menu("fake", item, None, &png());
        let error = end(&runner, job, 5.0).unwrap_err();
        assert!(error.contains("can't be used"), "{item}: {error}");
    }
    let job = runner.menu("fake", "folder", None, &png());
    assert_eq!(end(&runner, job, 5.0).unwrap().len(), 1);
    // Only the folder of the job that worked is left.
    assert_eq!(place.job_folders(), 1);
}

#[test]
fn noise_is_ignored() {
    let place = Place::new();
    let runner = place.runner("good");
    let job = runner.menu("fake", "noise", None, &png());
    assert_eq!(end(&runner, job, 5.0), Ok(vec![]));
}

#[test]
fn applies() {
    let place = Place::new();
    let runner = place.runner("good");
    let answer = |ask, limit| {
        let get = |e: &Event| match e {
            Event::Applies { ask: a, yes, text } if *a == ask => Some((*yes, text.clone())),
            _ => None,
        };
        let (yes, text) = wait(&runner, limit, get);
        assert_eq!(text, if yes { "a red\nfox" } else { "" });
        yes
    };
    assert!(answer(runner.applies("fake", "ok", &png()), 1.0));
    assert!(!answer(runner.applies("fake", "ok", &["/a.jpg".into()]), 1.0));
    let start = Instant::now();
    assert!(!answer(runner.applies("fake", "never-answers", &png()), 1.0));
    assert!((0.45..0.8).contains(&start.elapsed().as_secs_f32()), "{:?}", start.elapsed());
    assert!(!answer(runner.applies("nobody", "ok", &png()), 0.4));
}

#[test]
fn crashes_and_the_limit_on_restarts() {
    let place = Place::new();
    let runner = place.runner("good");
    // The first start and three restarts.
    for _ in 0..4 {
        let job = runner.menu("fake", "crash", None, &png());
        let error = end(&runner, job, 5.0).unwrap_err();
        assert!(error.contains("has crashed") && error.contains("exit code 3") && error.contains("the reason"), "{error}");
    }
    let job = runner.menu("fake", "ok", None, &png());
    assert!(end(&runner, job, 5.0).unwrap_err().contains("keeps crashing"));
    assert_eq!(place.job_folders(), 0);
}

#[test]
fn never_ready() {
    let place = Place::new();
    let runner = place.runner("silent");
    let job = runner.menu("fake", "ok", None, &png());
    assert!(end(&runner, job, 13.0).unwrap_err().contains("didn't start in time"));
}

#[test]
fn ends_before_it_is_ready() {
    let place = Place::new();
    let runner = place.runner("dead");
    let job = runner.menu("fake", "ok", None, &png());
    assert!(end(&runner, job, 5.0).unwrap_err().contains("has crashed"));
}

#[test]
fn cancel() {
    let place = Place::new();
    let runner = place.runner("good");
    let job = runner.menu("fake", "only-started", None, &png());
    // Not even handed over yet, so there is nothing to tell.
    runner.cancel(job);
    assert_eq!(end(&runner, job, 3.0).unwrap_err(), "CANCELLED");
    assert_eq!(place.job_folders(), 0);
    drain(&runner, 0.3);
    assert!(place.told().is_empty());
    let job = runner.menu("fake", "only-started", None, &png());
    assert!(eventually(3.0, || place.told().len() == 1));
    let start = Instant::now();
    runner.cancel(job);
    assert_eq!(end(&runner, job, 3.0).unwrap_err(), "CANCELLED");
    assert!(start.elapsed() < Duration::from_millis(100));
    // What the scaffold still says about it is dropped, but shows that the folder can go.
    assert!(drain(&runner, 0.3).is_empty());
    assert_eq!(place.job_folders(), 0);
    runner.cancel(job);
    assert_eq!(types(&place), ["menu", "cancel"]);
    let job = runner.menu("fake", "ok", None, &png());
    assert!(end(&runner, job, 3.0).is_ok());
}

#[test]
fn cancel_that_is_ignored_and_stop_that_is_ignored() {
    let place = Place::new();
    let runner = place.runner("stubborn");
    let forgotten = runner.menu("fake", "group", None, &png());
    wait(&runner, 5.0, |e| matches!(e, Event::Progress { .. }).then_some(()));
    runner.cancel(forgotten);
    assert_eq!(end(&runner, forgotten, 0.2).unwrap_err(), "CANCELLED");
    // It may still write there.
    assert_eq!(place.job_folders(), 1);

    let job = runner.menu("fake", "session", None, &png());
    wait(&runner, 5.0, |e| matches!(e, Event::Progress { .. }).then_some(()));
    let start = Instant::now();
    // This one comes while it is stopping, so it is for the next process.
    runner.stop("fake");
    let next = runner.menu("fake", "ok", None, &png());
    assert_eq!(end(&runner, job, 5.0).unwrap_err(), "CANCELLED");
    assert!((1.9..3.5).contains(&start.elapsed().as_secs_f32()), "{:?}", start.elapsed());
    assert!(place.pids().iter().all(|p| !alive(*p)));
    assert!(end(&runner, next, 5.0).is_ok());
    assert_eq!(place.job_folders(), 1);
}

#[test]
fn children_end_with_the_scaffold() {
    for (item, stop) in [("group", true), ("session", true), ("session-crash", false)] {
        let place = Place::new();
        let runner = place.runner("good");
        let job = runner.menu("fake", item, None, &png());
        assert!(eventually(5.0, || place.pids().len() == 2), "{item}");
        if stop {
            runner.stop("fake");
        }
        end(&runner, job, 5.0).unwrap_err();
        assert!(place.pids().iter().all(|p| !alive(*p)), "{item}");
    }
}

/// Not a test: the host that `children_end_with_the_host` starts and kills.
#[test]
fn host_to_be_killed() {
    let Some(place) = std::env::var_os("HALCYON_SCAFFOLD_TEST_HOST") else { return };
    let place = std::mem::ManuallyDrop::new(Place(place.into()));
    let runner = place.runner("stubborn");
    runner.menu("fake", "group", None, &png());
    runner.menu("fake", "session", None, &png());
    std::thread::sleep(Duration::from_secs(30));
}

#[test]
fn children_end_with_the_host() {
    let place = Place::new();
    let mut host = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "host_to_be_killed"])
        .env("HALCYON_SCAFFOLD_TEST_HOST", &place.0)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let started = eventually(10.0, || place.pids().len() == 4);
    let running = place.pids().iter().all(|p| alive(*p));
    host.kill().unwrap();
    host.wait().unwrap();
    assert!(started && running);
    assert!(eventually(5.0, || place.pids().iter().all(|p| !alive(*p))));
}

#[test]
fn refuses_what_it_cant_run() {
    let place = Place::new();
    let runner = place.runner("good");
    let job = runner.menu("nobody", "ok", None, &png());
    assert!(end(&runner, job, 2.0).unwrap_err().contains("no such scaffold"));
    runner.set_enabled("fake", false);
    let job = runner.menu("fake", "ok", None, &png());
    assert!(end(&runner, job, 2.0).unwrap_err().contains("not enabled"));
    runner.set_enabled("fake", true);
    use std::os::unix::ffi::OsStringExt;
    let odd = std::ffi::OsString::from_vec(b"/a\xff.png".to_vec());
    let job = runner.menu("fake", "ok", None, &[odd.into()]);
    assert!(end(&runner, job, 2.0).unwrap_err().contains("UTF-8"));
    // A run or a word for a gizmo that isn't out.
    let job = runner.run("fake", "g1");
    assert!(end(&runner, job, 2.0).unwrap_err().contains("can't take that"));
}

#[test]
fn missing_programs() {
    let place = Place::new();
    place.manifest("s", "x", "id=\"x\"\nname=\"X\"\nprotocol=1\nrun=[\"sh\"]\nneeds=[\"not-installed-1\"]");
    let found = halcyon_scaffold::find(&[halcyon_scaffold::Root { path: place.0.join("s"), builtin: true }], |_| true);
    let folders = halcyon_scaffold::Folders {
        temp: halcyon_scaffold::TempStore::new(&place.0.join("temp")).unwrap(),
        data: place.0.join("data"),
    };
    let runner = Runner::new(found.scaffolds, folders).unwrap();
    let job = runner.menu("x", "any", None, &png());
    assert!(end(&runner, job, 2.0).unwrap_err().contains("X needs not-installed-1, which is not installed."));
}

#[test]
fn a_gizmo_and_its_restart() {
    let place = Place::new();
    let runner = place.runner("good");
    runner.gizmo_taken("fake", "g1", "printer", Some("from the tag"));
    let events = drain(&runner, 0.7);
    // What it said that is not allowed is not in here.
    assert_eq!(events.len(), 4, "{events:#?}");
    assert!(matches!(&events[1], Event::Options { options, .. } if options[0].choices[0].id == "a/b.safetensors"));
    assert!(matches!(&events[2], Event::Set { input, value: Input::Text(t), .. } if input == "prompt" && t == "from the tag"));
    let Event::Needs { input: Some(input), text, actions, .. } = &events[3] else { panic!("{events:#?}") };
    assert_eq!((input.as_str(), text.as_str()), ("home", "Where is it?"));
    assert_eq!(actions.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["setup", "2", "3", "4"]);
    assert!(actions[0].label == "Agent setup" && actions[1].label.len() == 40);

    // Only what is offered now is passed on.
    runner.action("fake", "g1", "5");
    runner.action("fake", "g1", "setup");
    let events = drain(&runner, 0.3);
    assert!(matches!(&events[0], Event::Needs { input: None, actions, .. } if actions.is_empty()));
    assert!(matches!(&events[1], Event::Agent { .. }) && matches!(&events[2], Event::Question { .. }));
    runner.action("fake", "g1", "setup");
    runner.answer("fake", "q", None);
    runner.answer("fake", "q", None);
    runner.answer("fake", "never asked", None);

    runner.input("fake", "g1", "home", Input::Files(vec!["/a/folder".into()]));
    runner.input("fake", "g1", "prompt", Input::Text("a cat".into()));
    runner.input("fake", "g1", "home", Input::Text("not for a folder".into()));
    runner.input("fake", "g1", "nonsense", Input::Clear);
    runner.input("fake", "g1", "model", Input::Files(vec!["/m.safetensors".into()]));
    runner.choose("fake", "g1", "model", "a/b.safetensors");
    let events = drain(&runner, 0.3);
    let refused = events.iter().filter(|e| matches!(e, Event::Failed { .. })).count();
    // Files can only be set to what was connected.
    let sets: Vec<_> = events.iter().filter(|e| matches!(e, Event::Set { .. })).collect();
    assert_eq!((refused, events.len()), (2, 3), "{events:?}");
    let home = Input::Files(vec!["/a/folder".into()]);
    assert_eq!(sets, [&Event::Set { scaffold: "fake".into(), object: "g1".into(), input: "home".into(), value: home }]);
    assert_eq!(types(&place), ["gizmo", "action", "answer", "input", "input", "input", "choose"]);

    let job = runner.menu("fake", "crash", None, &png());
    end(&runner, job, 5.0).unwrap_err();
    let before = place.told().len();
    let job = runner.run("fake", "g1");
    let mut sets = 0;
    wait(&runner, 5.0, |e| {
        sets += usize::from(matches!(e, Event::Set { .. }));
        matches!(e, Event::Result { job: j, .. } if *j == job).then_some(())
    });
    // The tag's text would put back what was changed since.
    assert_eq!(sets, 0);
    let told: Vec<_> = place.told().split_off(before);
    assert_eq!(
        told[..4],
        [
            json!({"type": "gizmo", "object": "g1", "gizmo": "printer", "state": "taken", "tag": "from the tag"}),
            json!({"type": "choose", "object": "g1", "option": "model", "choice": "a/b.safetensors"}),
            json!({"type": "input", "object": "g1", "input": "home", "files": ["/a/folder"]}),
            json!({"type": "input", "object": "g1", "input": "prompt", "text": "a cat"}),
        ]
    );
    assert_eq!(told[4]["type"], "run");

    runner.gizmo_gone("fake", "g1");
    assert!(eventually(1.0, || place.told().last().unwrap()["state"] == "gone"));
}

#[test]
fn what_is_said_and_set_is_remembered() {
    let place = Place::new();
    let runner = place.runner("good");
    runner.gizmo_taken("fake", "g1", "printer", Some("set by the scaffold"));
    drain(&runner, 0.5);
    let job = runner.menu("fake", "crash", None, &png());
    end(&runner, job, 5.0).unwrap_err();
    let before = place.told().len();
    // A gizmo with one text input: what is said is its new text.
    runner.spoken("fake", "g1", "crash");
    drain(&runner, 0.7);
    assert_eq!(place.told()[before + 1]["text"], "crash");
    let before = place.told().len();
    runner.start("fake");
    drain(&runner, 0.5);
    let told = place.told().split_off(before);
    assert_eq!(told[1], json!({"type": "input", "object": "g1", "input": "prompt", "text": "crash"}));

    let place = Place::new();
    let runner = place.runner("good");
    runner.gizmo_taken("fake", "g1", "printer", Some("set by the scaffold"));
    drain(&runner, 0.5);
    let job = runner.menu("fake", "crash", None, &png());
    end(&runner, job, 5.0).unwrap_err();
    let before = place.told().len();
    runner.start("fake");
    drain(&runner, 0.5);
    assert_eq!(place.told().split_off(before)[1]["text"], "set by the scaffold");
}

#[test]
fn make() {
    let place = Place::new();
    let runner = place.runner("good");
    let job = runner.menu("fake", "make", None, &png());
    let events = drain(&runner, 0.5);
    let made: Vec<_> = events.iter().filter(|e| matches!(e, Event::Make { .. })).collect();
    assert_eq!(made, [&Event::Make { scaffold: "fake".into(), job, gizmo: "printer".into(), tag: "same as this".into() }]);
    // Not from something that was said.
    runner.gizmo_taken("fake", "g1", "printer", None);
    let job = runner.spoken("fake", "g1", "make-spoken");
    assert_eq!(end(&runner, job, 5.0), Ok(vec![]));
}

#[test]
fn a_gizmos_menu_and_open() {
    let place = Place::new();
    let runner = place.runner("good");
    runner.gizmo_taken("fake", "g1", "printer", None);
    let folder = place.0.join("scaffolds/fake");
    let opened = |events: Vec<Event>| -> Vec<Event> {
        events.into_iter().filter(|e| matches!(e, Event::Open { .. } | Event::Result { .. })).collect()
    };
    let job = runner.gizmo_menu("fake", "g1", "open");
    let expected = Event::Open { scaffold: "fake".into(), job, object: Some("g1".into()), folder: folder.clone() };
    assert_eq!(opened(drain(&runner, 0.5)), [expected]);
    let told = place.told().into_iter().find(|m| m["type"] == "menu").unwrap();
    assert!(told["object"] == "g1" && told["item"] == "open" && told.get("files").is_none());

    let job = runner.menu("fake", "open", None, &png());
    assert_eq!(opened(drain(&runner, 0.5)), [Event::Open { scaffold: "fake".into(), job, object: None, folder }]);
    // A web page, and nothing else that has an address.
    let job = runner.gizmo_menu("fake", "g1", "page");
    let pages: Vec<_> = drain(&runner, 0.5).into_iter().filter(|e| matches!(e, Event::Page { .. } | Event::Result { .. })).collect();
    assert_eq!(pages, [Event::Page { scaffold: "fake".into(), job, object: Some("g1".into()), url: "http://127.0.0.1:1/a?b=1".into() }]);
    // Not from something that was said, and no item or gizmo that isn't there.
    let job = runner.spoken("fake", "g1", "open-spoken");
    assert_eq!(end(&runner, job, 5.0), Ok(vec![]));
    for (object, item) in [("g1", "nonsense"), ("g2", "open")] {
        let job = runner.gizmo_menu("fake", object, item);
        assert!(end(&runner, job, 5.0).unwrap_err().contains("can't take that"));
    }
}

#[test]
fn several_runs_and_inputs_that_are_not_set() {
    let place = Place::new();
    let runner = place.runner("good");
    runner.gizmo_taken("fake", "g1", "printer", None);
    let waiting = [runner.spoken("fake", "g1", "only-started"), runner.spoken("fake", "g1", "only-started")];
    let unset = runner.spoken("fake", "g1", "unset");
    let run = runner.run("fake", "g1");
    let inputs = wait(&runner, 5.0, |e| match e {
        Event::Failed { job: Some(j), object, inputs, .. } if *j == unset => {
            assert_eq!(object.as_deref(), Some("g1"));
            Some(inputs.clone())
        }
        _ => None,
    });
    assert_eq!(inputs, ["prompt", "model"]);
    assert!(end(&runner, run, 5.0).is_ok());
    for job in waiting {
        runner.cancel(job);
        assert_eq!(end(&runner, job, 5.0).unwrap_err(), "CANCELLED");
    }
}

#[test]
fn the_agent_a_busy_gizmo_and_putting_it_away() {
    let place = Place::new();
    let runner = place.runner("good");
    runner.gizmo_taken("fake", "g1", "printer", None);
    drain(&runner, 0.5);
    // Nothing is proposed yet.
    runner.agent("fake", Some("g1"), AgentState::Started);
    runner.action("fake", "g1", "setup");
    drain(&runner, 0.3);
    runner.agent("fake", None, AgentState::Started);
    runner.agent("fake", Some("g1"), AgentState::Started);
    let events = drain(&runner, 0.3);
    let (scaffold, object) = (String::from("fake"), String::from("g1"));
    assert_eq!(
        events[..3],
        [
            Event::Busy { scaffold: scaffold.clone(), object: object.clone(), fraction: Some(0.25), text: "Setting up".into() },
            Event::Busy { scaffold: scaffold.clone(), object, fraction: None, text: String::new() },
            Event::Withdrawn { scaffold: scaffold.clone(), ask: "q".into() },
        ]
    );
    assert!(matches!(&events[3], Event::Question { ask, .. } if ask == "q2") && events.len() == 4, "{events:?}");
    // No answer to one that was withdrawn, and no news after the last.
    runner.answer("fake", "q", None);
    runner.agent("fake", Some("g1"), AgentState::Failed);
    runner.agent("fake", Some("g1"), AgentState::Done);

    let jobs = [runner.spoken("fake", "g1", "only-started"), runner.spoken("fake", "g1", "only-started")];
    let other = runner.menu("fake", "only-started", None, &png());
    assert!(eventually(3.0, || place.told().last().is_some_and(|m| m["type"] == "menu")));
    runner.gizmo_gone("fake", "g1");
    runner.answer("fake", "q2", None);
    let events = drain(&runner, 0.3);
    assert!(events.contains(&Event::Withdrawn { scaffold: scaffold.clone(), ask: "q2".into() }));
    for job in jobs {
        assert!(events.contains(&Event::Cancelled { scaffold: scaffold.clone(), job }));
    }
    assert_eq!(events.len(), 3, "{events:?}");
    let told = place.told();
    let states: Vec<_> = told.iter().filter(|m| m["type"] == "agent").map(|m| m["state"].as_str().unwrap()).collect();
    assert_eq!(states, ["started", "failed"]);
    assert_eq!(types(&place)[2..], ["agent", "agent", "spoken", "spoken", "menu", "gizmo"]);
    runner.cancel(other);
    end(&runner, other, 1.0).unwrap_err();
}

#[test]
fn what_was_shown_is_cleared_when_it_ends() {
    for crash in [true, false] {
        let place = Place::new();
        let runner = place.runner("good");
        runner.gizmo_taken("fake", "g1", "printer", None);
        runner.gizmo_taken("fake", "g2", "printer", None);
        drain(&runner, 0.5);
        runner.action("fake", "g1", "setup");
        runner.action("fake", "g2", "setup");
        drain(&runner, 0.3);
        runner.agent("fake", Some("g1"), AgentState::Done);
        drain(&runner, 0.3);
        if crash {
            runner.menu("fake", "crash", None, &png());
        } else {
            runner.stop("fake");
        }
        let mut events = drain(&runner, 0.5);
        if crash {
            assert!(matches!(events.remove(0), Event::Failed { job: Some(_), .. }));
        }
        let (scaffold, object) = (String::from("fake"), String::from("g1"));
        let withdrawn = |ask: &str| Event::Withdrawn { scaffold: "fake".into(), ask: ask.into() };
        // Nothing for the other gizmo, which is ready.
        assert_eq!(
            events,
            [
                Event::Busy { scaffold: scaffold.clone(), object: object.clone(), fraction: None, text: String::new() },
                Event::Needs { scaffold: scaffold.clone(), object, input: None, text: String::new(), actions: vec![] },
                withdrawn("q"),
                withdrawn("q3"),
                Event::Stopped { scaffold },
            ]
        );
    }
}

#[test]
fn graphics_memory_is_asked_for_and_given_back() {
    let place = Place::new();
    let runner = place.runner("good");
    let job = runner.menu("fake", "memory", None, &png());
    let ask = wait(&runner, 5.0, |e| match e {
        Event::Memory { ask, need, what, .. } => Some((ask.clone(), *need, what.clone())),
        _ => None,
    });
    assert_eq!(ask, ("m1".into(), 5 << 30, "Amodel".into()));
    runner.memory("fake", "m1", Err("no room".into()));
    wait(&runner, 5.0, |e| matches!(e, Event::Released { ask, .. } if ask == "m1").then_some(()));
    assert_eq!(end(&runner, job, 5.0).unwrap_err(), "False no room ");
    runner.free("fake");
    wait(&runner, 5.0, |e| matches!(e, Event::Freed { .. }).then_some(()));
}
