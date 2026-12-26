//! Gizmos of scaffolds, with a real program behind them: a small kiln in Python that speaks the
//! protocol, and at the end the photo printer itself.

use std::path::{Path, PathBuf};

use glam::Vec3;
use halcyon_scaffold::Root;

use super::errands::Task;
use super::gizmo::{Doing, Gizmo};
use super::menu::{Chosen, Panel};
use super::scaffolds::Scaffolds;
use super::tests::Rig;
use super::{Files, Stuff};
use crate::gfx::icons::Icons;

const MANIFEST: &str = r#"
id = "kiln"
name = "Kiln"
protocol = 1
run = ["python3", "-B", "main.py"]
needs = ["python3"]

[[gizmo]]
id = "kiln"
label = "Kiln"
speak = true
output = true
run = "Fire"
guide = "To fire a pot, describe it."
body = "photo-printer"

[[gizmo.input]]
id = "clay"
label = "Clay"
type = "text"
extensions = ["txt"]

[[gizmo.input]]
id = "home"
label = "Home"
type = "folder"

[[gizmo.menu]]
id = "page"
label = "Open page"
[[gizmo.menu]]
id = "folder"
label = "Open folder"

[[menu]]
id = "glaze"
label = "Glaze"
extensions = ["pot"]
ask = true
text = "Fire again"
"#;

const PROGRAM: &str = r#"
import json, os, sys
def say(kind, **more):
    print(json.dumps({"type": kind, **more}), flush=True)
out = None
def fire(job, words, name="pot", **more):
    path = os.path.join(out, name + ".pot")
    with open(path, "w") as f:
        f.write(words)
    say("result", job=job, files=[path], caption=words, **more)
for line in sys.stdin:
    m = json.loads(line)
    kind, o = m["type"], m.get("object")
    if kind == "start":
        out = m["temp"]
        os.makedirs(out, exist_ok=True)
        say("ready")
    elif kind == "gizmo" and m["state"] == "taken":
        say("needs", object=o)
        say("options", object=o, options=[{"id": "heat", "label": "Heat", "choices": [{"id": "low", "label": "Low"}, {"id": "high", "label": "High"}], "chosen": "low"}])
    elif kind == "choose":
        say("set", object=o, input="clay", text="heat " + m["choice"])
    elif kind == "spoken":
        words = m["text"]
        if words == "break":
            say("error", job=m["job"], object=o, text="It cracked", detail="too hot")
        elif words == "cold":
            say("needs", object=o, input="home", text="There is no fire", actions=[{"id": "help", "label": "Ask the agent"}])
            say("error", job=m["job"], object=o, text="There is no fire", detail="", inputs=["home"])
        elif words == "wait":
            say("progress", job=m["job"], object=o, fraction=0.5, text="Step 1 of 2", label="a slow pot")
        elif words.startswith("show "):
            seen = os.path.join(out, "seen")
            with open(words[5:], "rb") as a, open(seen, "wb") as b:
                b.write(a.read())
            say("progress", job=m["job"], object=o, fraction=0.5, preview=seen)
        elif words == "room":
            say("memory", ask="a1", need=5 << 30, what="Glaze")
            say("progress", job=m["job"], object=o, fraction=None, text="Waiting")
        elif words == "ask":
            say("question", ask="q", object=o, title="Really?", fields=[], actions=[{"id": "yes", "label": "Yes"}, {"id": "no", "label": "No"}])
            say("progress", job=m["job"], object=o, fraction=None, text="Asking")
        else:
            fire(m["job"], words, object=o)
    elif kind == "memory":
        say("set", object="1", input="clay", text=f"room {m['ok']}")
    elif kind == "free":
        say("freed")
    elif kind == "answer":
        say("set", object="1", input="clay", text=json.dumps(m["values"]))
    elif kind == "cancel":
        say("cancelled", job=m["job"])
    elif kind == "action":
        say("agent", object=o, task="Light the fire")
    elif kind == "agent":
        say("set", object=o, input="clay", text="agent " + m["state"])
    elif kind == "applies":
        with open(m["files"][0]) as f:
            words = f.read()
        say("applies", ask=m["ask"], yes=words != "plain", text=words)
    elif kind == "menu" and m["item"] == "folder":
        say("open", job=m["job"], folder=out)
    elif kind == "menu" and m["item"] == "page":
        say("open", job=m["job"], url="http://127.0.0.1:1")
    elif kind == "menu":
        fire(m["job"], m["choice"], "again")
    elif kind == "stop":
        break
"#;

fn with(root: PathBuf) -> Rig {
    let mut r = Rig::new();
    let cache = r.files.cache.clone();
    let roots = move || vec![Root { path: root, builtin: true }];
    r.files.add_maker(Box::new(Scaffolds::with(Icons::default(), roots, cache.join("temporary"), cache.join("data"), crate::vram::shared())));
    r
}

/// A kiln that stands there, as object 1.
fn kiln() -> (Rig, u32) {
    static KILNS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = KILNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("halcyon-kilns-{}-{n}", std::process::id()));
    std::fs::create_dir_all(root.join("kiln")).unwrap();
    std::fs::write(root.join("kiln/scaffold.toml"), MANIFEST).unwrap();
    std::fs::write(root.join("kiln/main.py"), PROGRAM).unwrap();
    let mut r = with(root);
    r.until(|f| f.drawer().contains("kiln/kiln"));
    let id = r.taken("kiln/kiln", Vec3::new(0.0, 1.2, -1.0));
    assert_eq!(id, 1);
    r.until(|f| !gizmo(f, id).options.is_empty());
    (r, id)
}

fn gizmo(f: &Files, id: u32) -> &Gizmo {
    let Stuff::Gizmo(g) = &f.objects[&id].stuff else { panic!("no gizmo") };
    g
}

fn clay(f: &Files, id: u32) -> String {
    gizmo(f, id).inputs[0].short()
}

fn pots(f: &Files) -> Vec<u32> {
    f.objects.iter().filter(|(_, o)| matches!(o.stuff, Stuff::Files)).map(|(id, _)| *id).collect()
}

#[test]
fn what_is_said_to_a_gizmo_is_made_at_once_and_stays_on_the_result() {
    let (mut r, id) = kiln();
    assert!(gizmo(&r.files, id).extra.printer && gizmo(&r.files, id).needs.is_none());
    r.files.tell_gizmo(id, 1, " a blue pot ").unwrap();
    r.until(|f| pots(f).len() == 1);
    let pot = pots(&r.files)[0];
    assert_eq!(r.files.objects[&pot].caption.as_deref(), Some("a blue pot"));
    // It is shot out of the slot, to the right and never towards the face, and then stands beside the machine.
    let (machine, eye) = (r.body(id).clone(), Vec3::new(0.0, 1.6, 0.0));
    let start = r.body(pot).shot.as_ref().unwrap().start;
    let mut last = None;
    while r.body(pot).shot.is_some() {
        r.run(&[], 1);
        let (b, t) = (r.body(pot), r.now - start);
        let at = machine.rot.inverse() * (b.pos - machine.pos);
        if t < 0.4 {
            assert!(at.x < 0.06 && b.scale < 0.8, "still inside: {t} {at}");
        }
        if b.shot.is_some() {
            assert!(b.ray(eye, (b.pos - eye).normalize()).is_none(), "nothing takes it on its way");
        }
        assert!(at.z < 0.1 && b.pos.distance(eye) > 0.8, "{t} {at}");
        last = Some((t, at));
    }
    assert!(last.is_some_and(|(t, at)| (0.95..1.1).contains(&t) && at.x > 0.2), "{last:?}");
    r.run(&[], 100);
    assert!(r.files.objects[&pot].stack_above(None).is_some(), "the words stand above it");
    let body = r.body(pot);
    assert!(body.scale == 1.0 && body.state == super::object::State::Resting);
    // Its setting goes to it.
    assert_eq!(gizmo(&r.files, id).options[0].label, "Heat");
}

#[test]
fn a_model_gets_room_and_leaves_when_it_is_told_to() {
    use crate::vram::{Who, shared};
    let (mut r, id) = kiln();
    r.files.tell_gizmo(id, 1, "room").unwrap();
    r.until(|f| clay(f, id) == "room True");
    assert_eq!(shared().held(Who::Pictures).as_deref(), Some("Glaze"));
    shared().make_leave(Who::Pictures);
    r.until(|_| shared().held(Who::Pictures).is_none());
}

#[test]
fn a_picture_is_seen_while_it_is_made() {
    let (mut r, id) = kiln();
    std::fs::create_dir_all(&r.files.cache).unwrap();
    let file = r.files.cache.join("so far.jpg");
    super::pictures::hills(96, 64).save(&file).unwrap();
    r.files.tell_gizmo(id, 1, &format!("show {}", file.display())).unwrap();
    r.until(|f| gizmo(f, id).picture.is_some());
    let (image, size) = gizmo(&r.files, id).picture.clone().unwrap();
    assert!(size == (96, 64) && halcyon_ui::render::ImageSource::picture(&mut r.files.icons.clone(), &image).is_some());
    // It ends with its job.
    let (maker, bar) = (gizmo(&r.files, id).maker, gizmo(&r.files, id).bars[0].id);
    r.files.makers[maker].ask(super::gizmo::Ask::Action { object: id, action: format!("{}{bar}", super::gizmo::STOP) });
    r.until(|f| gizmo(f, id).picture.is_none());
    assert!(halcyon_ui::render::ImageSource::picture(&mut r.files.icons.clone(), &image).is_none());
}

#[test]
fn work_is_a_queue_that_can_be_taken_out() {
    let (mut r, id) = kiln();
    r.files.tell_gizmo(id, 1, "wait").unwrap();
    r.files.tell_gizmo(id, 1, "wait").unwrap();
    r.until(|f| gizmo(f, id).bars.len() == 2 && gizmo(f, id).bars.iter().all(|b| b.label == "a slow pot"));
    assert_eq!(super::printer::Flag::of(gizmo(&r.files, id)), super::printer::Flag::Queue(2));
    let models = r.files.models();
    assert!(models.len() > 5, "a body, a bolt, the light in the tube, and what is in the bays");
    assert!(models.iter().all(|m| m.mesh < super::meshes().len()));
    let bar = gizmo(&r.files, id).bars[0].clone();
    assert_eq!((bar.detail.as_str(), bar.status.as_str(), bar.doing), ("Step 1 of 2", "50%", Doing::Running(Some(50))));
    let maker = gizmo(&r.files, id).maker;
    r.files.makers[maker].ask(super::gizmo::Ask::Action { object: id, action: format!("{}{}", super::gizmo::STOP, bar.id) });
    r.until(|f| gizmo(f, id).bars.len() == 1);
    assert_ne!(gizmo(&r.files, id).bars[0].id, bar.id);
}

fn press(r: &mut Rig, id: u32, action: &str) {
    let maker = gizmo(&r.files, id).maker;
    r.files.makers[maker].ask(super::gizmo::Ask::Action { object: id, action: action.into() });
}

fn asks(f: &Files, id: u32) -> Vec<String> {
    gizmo(f, id).needs.iter().flat_map(|n| n.actions.iter().map(|a| a.label.clone())).collect()
}

#[test]
fn the_agent_is_only_asked_after_a_yes() {
    let (mut r, id) = kiln();
    // Something went wrong: the user is asked whether the agent should look at it.
    r.files.tell_gizmo(id, 1, "break").unwrap();
    r.until(|f| asks(f, id) == ["Ask the agent", "Not now"]);
    assert_eq!(gizmo(&r.files, id).needs.as_ref().unwrap().text, "It cracked");
    assert_eq!(gizmo(&r.files, id).bars[0].doing, Doing::Failed);
    assert!(r.files.tasks.is_empty());
    press(&mut r, id, "agent:no");
    r.until(|f| gizmo(f, id).needs.is_none());
    assert!(r.files.tasks.is_empty());
    r.files.tell_gizmo(id, 1, "break").unwrap();
    r.until(|f| asks(f, id).len() == 2);
    press(&mut r, id, "agent:yes");
    r.until(|f| f.tasks.len() == 1);
    let Task { object, task, .. } = r.files.tasks.remove(0);
    assert!(object == id && task.contains("It cracked") && task.contains("too hot") && task.contains("Ask me before"));
    // A button that says so is a yes.
    r.files.tell_gizmo(id, 1, "cold").unwrap();
    r.until(|f| asks(f, id) == ["Ask the agent"]);
    assert_eq!(r.files.tell_gizmo(id, 1, "a pot"), Err("There is no fire".into()));
    press(&mut r, id, "help");
    r.until(|f| f.tasks.len() == 1);
    assert_eq!(r.files.tasks[0].task, "Light the fire");
    // Without an agent it is told so.
    r.files.tend_agent(&mut Default::default());
    r.until(|f| clay(f, id) == "agent failed");
}

#[test]
fn a_task_goes_to_the_agent_once_it_is_free() {
    use crate::agent::team::Team;
    use crate::agent::{Agent, AgentCfg, Backend, BubbleKind};
    let (mut r, id) = kiln();
    let script = r.files.cache.join("agent.jsonl");
    std::fs::write(&script, "{\"_delay_ms\":100}\n{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"Which one?\"}\n").unwrap();
    let cfg = |backend| AgentCfg { backend, effort: None, fake: Some(script.clone()), binary: None, cwd: ".".into(), allowed_tools: String::new(), model: None };
    let mut team = Team::default();
    team.sync([Backend::Claude, Backend::Codex].into_iter().collect(), Backend::Claude, |b| Agent::new(cfg(b)));
    r.files.tell_gizmo(id, 1, "cold").unwrap();
    r.until(|f| asks(f, id) == ["Ask the agent"]);
    press(&mut r, id, "help");
    r.until(|f| f.tasks.len() == 1);
    team.get_mut(Backend::Claude).unwrap().busy = true;
    r.files.tend_agent(&mut team);
    assert_eq!(r.files.tasks.len(), 1, "it has something else to do");
    team.get_mut(Backend::Claude).unwrap().busy = false;
    r.files.tend_agent(&mut team);
    assert!(r.files.tasks.is_empty() && !team.engaged(Backend::Codex));
    let agent = team.get(Backend::Claude).filter(|a| a.busy).unwrap();
    assert_eq!((agent.bubbles[0].kind, agent.bubbles[0].text.as_str()), (BubbleKind::User, "Light the fire"));
    r.until(|f| clay(f, id) == "agent started");
    // Another one that is chosen meanwhile makes no difference to this task.
    assert!(team.select(Backend::Codex));
    for _ in 0..200 {
        team.poll(std::time::Instant::now(), |_, _, _| {});
        r.files.tend_agent(&mut team);
        r.run(&[], 1);
        if clay(&r.files, id) == "agent done" {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("it was not told");
}

#[test]
fn a_question_is_answered_on_the_gizmo() {
    let (mut r, id) = kiln();
    r.files.tell_gizmo(id, 1, "ask").unwrap();
    r.until(|f| asks(f, id) == ["Yes", "No"]);
    press(&mut r, id, "yes");
    r.until(|f| clay(f, id).contains("yes"));
    assert!(gizmo(&r.files, id).needs.is_none());
}

#[test]
fn a_result_can_be_changed_and_made_again() {
    let (mut r, id) = kiln();
    r.files.tell_gizmo(id, 1, "a blue pot").unwrap();
    r.until(|f| pots(f).len() == 1);
    let pot = pots(&r.files)[0];
    r.files.open_menu(0, pot);
    r.until(|f| f.file_items(pot).iter().any(|i| i.id == "kiln/glaze"));
    let item = r.files.file_items(pot).into_iter().find(|i| i.id == "kiln/glaze").unwrap();
    assert!(matches!(&item.panel, Some(Panel::Text { start: Some(s), confirm, .. }) if s == "a blue pot" && confirm == "Fire again"));
    assert!(r.files.menu.as_ref().unwrap().1.items.iter().any(|i| i.id == "kiln/glaze"), "it has come into the open menu");
    r.files.menu = None;
    r.files.begin_errand(0, pot, Chosen { item: item.id, source: item.source, choice: Some("a red pot".into()) });
    r.until(|f| pots(f).len() == 2);
    let new = pots(&r.files)[1];
    assert_eq!(r.files.objects[&new].caption.as_deref(), Some("a red pot"));
    assert!(r.files.errands.is_empty());
    // A file that it isn't for has no such item.
    let plain = r.files.cache.join("plain.pot");
    std::fs::write(&plain, "plain").unwrap();
    let plain = r.real(vec![plain], Vec3::new(1.0, 1.2, -1.0));
    r.files.ask_offers(plain);
    r.until(|f| f.offers_open() == 0);
    assert!(!r.files.file_items(plain).iter().any(|i| i.id == "kiln/glaze"));
}

#[test]
fn its_folder_opens_on_the_dashboard() {
    let (mut r, id) = kiln();
    r.files.jobs += 1;
    let (job, maker) = (r.files.jobs, gizmo(&r.files, id).maker);
    r.files.gizmo(id).unwrap().jobs.push((job, 0));
    r.files.makers[maker].ask(super::gizmo::Ask::Menu { job, object: id, item: "folder".into() });
    r.until(|f| gizmo(f, id).jobs.is_empty());
    assert!(r.files.page_signals().iter().any(|s| s.0 == super::browser::OPEN_SIGNAL));
    assert!(r.files.page_signals().is_empty(), "once");
}

#[test]
fn its_web_page_opens_in_the_browser() {
    let (mut r, id) = kiln();
    r.files.jobs += 1;
    let (job, maker) = (r.files.jobs, gizmo(&r.files, id).maker);
    r.files.gizmo(id).unwrap().jobs.push((job, 0));
    r.files.makers[maker].ask(super::gizmo::Ask::Menu { job, object: id, item: "page".into() });
    r.until(|f| gizmo(f, id).jobs.is_empty());
    assert_eq!(*r.files.actions.pages.borrow(), ["http://127.0.0.1:1"]);
    assert_eq!(r.files.objects[&id].note.as_ref().unwrap().text, "Opening in your browser");
}

#[test]
fn a_task_is_not_passed_on_by_the_local_agent() {
    use crate::agent::team::Team;
    use crate::agent::{Agent, AgentCfg, Backend};
    let (mut r, id) = kiln();
    let mut team = Team::default();
    let cfg = |backend| AgentCfg { backend, effort: None, fake: Some("none".into()), binary: None, cwd: ".".into(), allowed_tools: String::new(), model: None };
    team.sync([Backend::Local, Backend::Codex].into_iter().collect(), Backend::Local, |b| Agent::new(cfg(b)));
    r.files.tell_gizmo(id, 1, "cold").unwrap();
    r.until(|f| asks(f, id) == ["Ask the agent"]);
    press(&mut r, id, "help");
    r.until(|f| f.tasks.len() == 1);
    r.files.tend_agent(&mut team);
    r.until(|f| clay(f, id) == "agent failed");
    assert!(r.files.tasks.is_empty() && !team.engaged(Backend::Codex) && !team.engaged(Backend::Local));
}

/// The printer as it is without a ComfyUI. Whether there is one on this computer makes no difference:
/// it is told another port.
#[test]
fn the_photo_printer_is_in_the_drawer_and_says_that_it_is_not_set_up() {
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let root = std::env::temp_dir().join(format!("halcyon-printer-{}", std::process::id()));
    let to = root.join("comfy-printer");
    std::fs::create_dir_all(&root).unwrap();
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scaffolds/comfy-printer");
    assert!(std::process::Command::new("cp").arg("-r").args([&from, &to]).status().unwrap().success());
    let manifest = std::fs::read_to_string(to.join("scaffold.toml")).unwrap();
    let program = format!("run = [\"env\", \"HALCYON_COMFY_PORT={free}\", \"python3\", \"main.py\"]");
    std::fs::write(to.join("scaffold.toml"), manifest.replace("run = [\"python3\", \"main.py\"]", &program)).unwrap();
    let mut r = with(root.clone());
    r.until(|f| f.drawer().contains("comfy-printer/printer"));
    let id = r.taken("comfy-printer/printer", Vec3::new(0.0, 1.2, -1.0));
    let extra = &gizmo(&r.files, id).extra;
    assert!(extra.speak && extra.printer);
    r.until(|f| asks(f, id) == ["Ask the agent"]);
    let needs = gizmo(&r.files, id).needs.as_ref().unwrap();
    assert_eq!(super::printer::Flag::of(gizmo(&r.files, id)), super::printer::Flag::Asks);
    assert!(needs.input.is_some_and(|i| gizmo(&r.files, id).design.inputs[i].id == "environment") && needs.text.contains("Not set up"), "{}", needs.text);
    press(&mut r, id, "agent-setup");
    r.until(|f| f.tasks.len() == 1);
    assert!(r.files.tasks[0].task.contains("point the printer at an installation"));
    drop(r);
    std::fs::remove_dir_all(root).unwrap();
}
