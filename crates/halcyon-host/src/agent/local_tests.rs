//! Against a stand-in for Ollama on a port of its own.

use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;

/// Answers each request with what `reply` gives for its path and body; `slow` between the lines.
fn ollama(reply: fn(&str, &Value) -> Vec<String>, slow: Duration) -> (String, Receiver<(String, Value)>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", l.local_addr().unwrap());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let (mut s, tx) = (s.unwrap(), tx.clone());
            std::thread::spawn(move || {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let (mut first, mut length) = (String::new(), 0);
                r.read_line(&mut first).unwrap();
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    if let Some(n) = h.to_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                r.read_exact(&mut body).unwrap();
                let path = first.split(' ').nth(1).unwrap().to_string();
                let v: Value = serde_json::from_slice(&body).unwrap_or_default();
                let _ = tx.send((path.clone(), v.clone()));
                let _ = write!(s, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
                for l in reply(&path, &v) {
                    if writeln!(s, "{l}").and_then(|_| s.flush()).is_err() {
                        break;
                    }
                    std::thread::sleep(slow);
                }
            });
        }
    });
    (address, rx)
}

fn tags() -> String {
    json!({ "models": [
        { "name": "talks:7b", "capabilities": ["completion"] },
        { "name": "sees:cloud", "capabilities": ["vision"], "remote_host": "https://ollama.com" },
        { "name": "other:4b", "capabilities": ["vision"] },
        { "name": "qwen3.8:27b", "capabilities": ["vision", "tools"] },
    ] })
    .to_string()
}

fn part(t: &str, done: bool) -> String {
    json!({ "message": { "content": t }, "done": done, "prompt_eval_count": 10, "eval_count": 2 }).to_string()
}

fn usual_replies(path: &str, _: &Value) -> Vec<String> {
    match path {
        "/api/tags" => vec![tags()],
        "/api/chat" => vec![part("A ", false), part("cat.", true)],
        _ => vec!["{}".into()],
    }
}

/// Nobody carries them out.
fn calls() -> tools::Calls {
    mpsc::channel().0
}

fn start(address: String) -> (Sender<String>, Receiver<String>, Sights) {
    start_with(address, calls())
}

fn start_with(address: String, calls: tools::Calls) -> (Sender<String>, Receiver<String>, Sights) {
    let sights = Sights::default();
    let (tx, rx) = spawn_at(address, None, sights.clone(), calls, Arc::new(AtomicBool::new(true)), Vram::with(|| None)).unwrap();
    (tx, rx, sights)
}

/// The lines up to the one that ends the turn.
fn turn(rx: &Receiver<String>) -> Vec<Ev> {
    let mut all = Vec::new();
    loop {
        let l = rx.recv_timeout(Duration::from_secs(10)).expect("a line");
        all.extend(Session.on_line(&l).0);
        if matches!(all.last(), Some(Ev::Result { .. })) {
            return all;
        }
    }
}

fn chat(asked: &Receiver<(String, Value)>) -> Value {
    loop {
        let (path, v) = asked.recv_timeout(Duration::from_secs(10)).expect("a request");
        if path == "/api/chat" {
            return v;
        }
    }
}

#[test]
fn only_models_on_this_computer_that_can_see() {
    let t: Value = serde_json::from_str(&tags()).unwrap();
    assert_eq!(pick(&t, None).unwrap().name, "qwen3.8:27b");
    assert_eq!(pick(&t, Some("other:4b")).unwrap().name, "other:4b");
    assert!(pick(&t, Some("sees:cloud")).is_err());
    let none = json!({ "models": [{ "name": "sees:cloud", "capabilities": ["vision"], "remote_host": "https://ollama.com" }] });
    assert!(pick(&none, None).is_err());
    let list = models(&t);
    assert_eq!(list.iter().map(|m| (m.name.as_str(), m.sees)).collect::<Vec<_>>(), [("other:4b", true), ("qwen3.8:27b", true), ("talks:7b", false)]);
    assert_eq!(usual(&list).unwrap().name, "qwen3.8:27b");
    assert!(!on_this_computer(&json!({ "name": "big:120b-cloud" })));
}

#[test]
fn it_sees_answers_remembers_and_forgets() {
    let (address, asked) = ollama(usual_replies, Duration::ZERO);
    let (tx, rx, sights) = start(address);
    let sight = Arc::new(Sight::default());
    sight.set(Seen { text: "A picture".into(), picture: Some("AAAA".into()) });
    sights.lock().unwrap().push_back(Some(sight));
    Session.send_user("what is this").into_iter().for_each(|l| tx.send(l).unwrap());
    let evs = turn(&rx);
    assert!(evs.contains(&Ev::Growing("A cat.".into())), "{evs:?}");
    assert_eq!(evs.last(), Some(&Ev::Result { ok: true, interrupted: false, text: "A cat.".into() }));
    let v = chat(&asked);
    assert_eq!((v["model"].as_str(), v["messages"][1]["images"][0].as_str()), (Some("qwen3.8:27b"), Some("AAAA")));
    // The next question comes with the first one and its answer.
    sights.lock().unwrap().push_back(None);
    tx.send(Session.send_user("and now").remove(0)).unwrap();
    turn(&rx);
    let v = chat(&asked);
    let m = v["messages"].as_array().unwrap();
    assert_eq!((m.len(), m[2]["content"].as_str()), (4, Some("A cat.")));
    assert!(m[3]["content"].as_str().unwrap().contains("No picture"));
    // Forgotten: also by Ollama.
    tx.send(forget_line()).unwrap();
    let (path, v) = asked.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!((path.as_str(), v["keep_alive"].as_i64()), ("/api/generate", Some(0)));
    sights.lock().unwrap().push_back(None);
    tx.send(Session.send_user("who are you").remove(0)).unwrap();
    turn(&rx);
    assert_eq!(chat(&asked)["messages"].as_array().unwrap().len(), 2);
    // Switched off: the same.
    drop(tx);
    let (path, _) = std::iter::from_fn(|| asked.recv_timeout(Duration::from_secs(10)).ok()).find(|r| r.0 != "/api/tags").unwrap();
    assert_eq!(path, "/api/generate");
}

#[test]
fn it_remembers_after_its_model_had_to_leave() {
    let (address, asked) = ollama(usual_replies, Duration::ZERO);
    let vram = Vram::with(|| None);
    let sights = Sights::default();
    let (tx, rx) = spawn_at(address, None, sights, calls(), Arc::new(AtomicBool::new(true)), vram.clone()).unwrap();
    let ask = |text: &str| {
        tx.send(Session.send_user(text).remove(0)).unwrap();
        turn(&rx);
        chat(&asked)["messages"].as_array().unwrap().len()
    };
    assert_eq!(ask("what is this"), 2);
    let end = Instant::now() + Duration::from_secs(5);
    // Pictures need the room: only the model goes.
    vram.make_leave(Who::Agent);
    while vram.held(Who::Agent).is_some() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    let unloaded = std::iter::from_fn(|| asked.recv_timeout(Duration::from_secs(5)).ok()).find(|r| r.0 == "/api/generate").unwrap().1;
    assert_eq!((unloaded["model"].as_str(), unloaded["keep_alive"].as_i64()), (Some("qwen3.8:27b"), Some(0)));
    assert_eq!(ask("and now"), 4, "with the first question and its answer");
}

#[test]
fn without_room_it_says_why() {
    let (address, asked) = ollama(|path, v| if path == "/api/tags" {
        vec![json!({ "models": [{ "name": "sees:1", "capabilities": ["vision"], "size": 18u64 << 30 }] }).to_string()]
    } else { usual_replies(path, v) }, Duration::ZERO);
    let full = Vram::with(|| Some(crate::vram::Card { used: 12 << 30, total: 24 << 30, shared: 0 }));
    let (tx, rx) = spawn_at(address, None, Sights::default(), calls(), Arc::new(AtomicBool::new(true)), full).unwrap();
    tx.send(prepare_line()).unwrap();
    tx.send(Session.send_user("hello").remove(0)).unwrap();
    let evs = turn(&rx);
    assert!(matches!(evs.last(), Some(Ev::Result { ok: false, text, .. }) if text.starts_with("Insufficient VRAM: sees:1 needs")), "{evs:?}");
    assert!(asked.try_iter().all(|r| r.0 != "/api/chat"), "nothing is loaded");
}

#[test]
fn a_stop_is_heard_at_once() {
    fn long(path: &str, v: &Value) -> Vec<String> {
        if path == "/api/chat" { (0..200).map(|_| part("word ", false)).collect() } else { usual_replies(path, v) }
    }
    let (address, _asked) = ollama(long, Duration::from_millis(50));
    let (tx, rx, _) = start(address);
    tx.send(Session.send_user("tell me a story").remove(0)).unwrap();
    rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let t = Instant::now();
    tx.send(Session.interrupt().remove(0)).unwrap();
    assert!(matches!(turn(&rx).last(), Some(Ev::Result { interrupted: true, .. })));
    assert!(t.elapsed() < Duration::from_secs(1));
}

#[test]
fn without_ollama_it_says_so() {
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let (tx, rx, _) = start(format!("http://{free}"));
    tx.send(Session.send_user("hello").remove(0)).unwrap();
    assert_eq!(turn(&rx), [Ev::Result { ok: false, interrupted: false, text: NOT_RUNNING.into() }]);
}

#[test]
fn another_model_goes_on_with_the_conversation_and_one_that_is_blind_gets_no_picture() {
    let (address, asked) = ollama(usual_replies, Duration::ZERO);
    let (tx, rx, sights) = start(address);
    let ask = |text: &str| {
        let sight = Arc::new(Sight::default());
        sight.set(Seen { text: "A picture".into(), picture: Some("AAAA".into()) });
        sights.lock().unwrap().push_back(Some(sight));
        Session.send_user(text).into_iter().for_each(|l| tx.send(l).unwrap());
        assert!(matches!(turn(&rx).last(), Some(Ev::Result { ok: true, .. })));
    };
    ask("what is this");
    let v = chat(&asked);
    assert_eq!(v["model"], "qwen3.8:27b");
    assert!(v["messages"][0]["content"].as_str().unwrap().starts_with("Your name is qwen3.8:"));
    tx.send(model_line("talks:7b")).unwrap();
    ask("and now");
    // The first one leaves the card before the other one is asked.
    let next: Vec<_> = std::iter::from_fn(|| asked.recv_timeout(Duration::from_secs(10)).ok()).take(3).collect();
    assert_eq!((next[0].0.as_str(), &next[0].1["model"]), ("/api/generate", &json!("qwen3.8:27b")));
    let v = &next.iter().find(|n| n.0 == "/api/chat").unwrap().1;
    assert_eq!((v["model"].as_str(), v["messages"].as_array().unwrap().len()), (Some("talks:7b"), 4));
    assert!(v["messages"][0]["content"].as_str().unwrap().starts_with("Your name is talks:"));
    assert!(instructions("hf.co/someone/Big-Model-GGUF:Q4_K_M").starts_with("Your name is Big-Model-GGUF:"));
    assert!(!v.to_string().contains("AAAA") && v.to_string().contains("can't look at pictures"));
}

#[test]
fn the_list_of_models_comes_by_itself() {
    let (address, _asked) = ollama(usual_replies, Duration::ZERO);
    let mut m = Models { address, ..Models::default() };
    let end = Instant::now() + Duration::from_secs(10);
    let list = loop {
        if let Some(l) = m.poll() { break l }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(2));
    };
    assert_eq!(list.len(), 3);
    // Without Ollama there are none.
    let mut none = Models { address: "http://127.0.0.1:1".into(), ..Models::default() };
    while Instant::now() < end {
        if let Some(l) = none.poll() { return assert!(l.is_empty() && none.down && !m.down) }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("no answer");
}

#[test]
fn a_suggested_model_is_downloaded_and_the_reason_told_if_not() {
    use super::super::pull::Pulls;
    fn loads(path: &str, v: &Value) -> Vec<String> {
        assert_eq!(path, "/api/pull");
        let part = |digest: &str, gb: u64| json!({ "status": "pulling", "digest": digest, "total": 9, "completed": gb * 1_000_000_000 }).to_string();
        match v["model"].as_str().unwrap() {
            "gemma4:12b" => vec![json!({ "status": "pulling manifest" }).to_string(), part("a", 2), part("b", 2), part("a", 6), json!({ "status": "success" }).to_string()],
            _ => vec![part("a", 1), json!({ "error": "no space left on device" }).to_string()],
        }
    }
    let (address, asked) = ollama(loads, Duration::from_millis(20));
    let mut p = Pulls::default();
    p.address = address;
    let have = [Model { name: "hf.co/x/Qwen3.8-27B-GGUF:Q4".into(), sees: true, acts: false, size: 0 }];
    let names = |p: &Pulls| p.offers(&have).iter().map(|o| o.name).collect::<Vec<_>>();
    assert_eq!(names(&p), ["gemma4:26b", "gemma4:12b"], "not what is here already");
    assert!(p.start("somebody/else:1b").is_err());
    let run = |p: &mut Pulls, name: &str| {
        p.start(name).unwrap();
        assert!(p.start("gemma4:26b").is_err(), "one at a time");
        let (mut seen, end) = (Vec::new(), Instant::now() + Duration::from_secs(10));
        loop {
            assert!(Instant::now() < end);
            if p.poll() {
                let o = p.offers(&have).into_iter().find(|o| o.name == name).unwrap();
                match o.percent {
                    Some(n) => seen.push(n),
                    None => return (seen, o.problem),
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let (seen, problem) = run(&mut p, "gemma4:12b");
    assert!(seen.is_sorted() && seen.last() == Some(&99) && problem.is_none(), "{seen:?} {problem:?}");
    assert_eq!(run(&mut p, "gemma4:26b").1.as_deref(), Some("no space left on device"));
    assert_eq!(asked.try_iter().count(), 2);
    p.start("gemma4:12b").unwrap();
    p.stop();
    assert!(!p.poll() && p.offers(&have).iter().all(|o| o.percent.is_none() && o.problem.is_none()));
}

/// Uses the tool that the question names, with the arguments after it, and then says what came of it.
fn uses_a_tool(path: &str, v: &Value) -> Vec<String> {
    if path != "/api/chat" || v["messages"].as_array().is_none_or(|m| m.is_empty()) {
        return usual_replies(path, v);
    }
    let last = v["messages"].as_array().unwrap().last().unwrap();
    let said = last["content"].as_str().unwrap();
    if last["role"] == "tool" {
        return vec![part(&format!("Result: {said}"), true)];
    }
    assert!(v["tools"].as_array().unwrap().iter().any(|t| t["function"]["name"] == "write_file"));
    let (name, args) = said.lines().next().unwrap().split_once(' ').unwrap();
    let call = json!({ "function": { "name": name, "arguments": serde_json::from_str::<Value>(args).unwrap() } });
    vec![json!({ "message": { "content": "", "tool_calls": [call] }, "done": false }).to_string(), part("", true)]
}

#[test]
fn a_tool_is_used_and_its_result_goes_back_to_the_model() {
    let (address, asked) = ollama(uses_a_tool, Duration::ZERO);
    let (calls, desk) = mpsc::channel::<tools::Call>();
    std::thread::spawn(move || {
        for c in desk {
            let _ = c.reply.send(if c.name == "look" { Ok("a printer".into()) } else { Err("no".into()) });
        }
    });
    let (tx, rx, _) = start_with(address, calls);
    tx.send(Session.send_user("look {}").remove(0)).unwrap();
    let evs = turn(&rx);
    assert!(evs.iter().any(|e| matches!(e, Ev::Tool { summary, .. } if summary == "looking at the objects")), "{evs:?}");
    assert!(evs.iter().any(|e| matches!(e, Ev::ToolResult { error: false, .. })));
    assert!(matches!(evs.last(), Some(Ev::Result { ok: true, text, .. }) if text == "Result: a printer"), "{evs:?}");
    chat(&asked);
    let second = chat(&asked);
    let roles: Vec<_> = second["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["system", "user", "assistant", "tool"]);
    tx.send(Session.send_user("run {\"id\":1}").remove(0)).unwrap();
    assert!(matches!(turn(&rx).last(), Some(Ev::Result { text, .. }) if text == "Result: Error: no"));
}

/// Ollama's words for a call that was cut off.
fn cut_off() -> String {
    json!({ "error": "invalid arguments in call to tool \"add\": invalid character '<' looking for beginning of value\nrepair failed to produce valid JSON arguments" }).to_string()
}

#[test]
fn a_call_that_ollama_cannot_read_is_asked_for_again() {
    fn once(path: &str, v: &Value) -> Vec<String> {
        let last = v["messages"].as_array().and_then(|m| m.last()).map(|m| m["content"].as_str().unwrap_or_default().to_string());
        match last {
            Some(t) if path == "/api/chat" && t.starts_with("[Halcyon]") => vec![part("Done.", true)],
            Some(_) if path == "/api/chat" => vec![cut_off()],
            _ => usual_replies(path, v),
        }
    }
    let (address, _asked) = ollama(once, Duration::ZERO);
    let (tx, rx, _) = start(address);
    tx.send(Session.send_user("add them").remove(0)).unwrap();
    let evs = turn(&rx);
    assert!(matches!(evs.last(), Some(Ev::Result { ok: true, text, .. }) if text == "Done."), "{evs:?}");

    fn never(path: &str, v: &Value) -> Vec<String> {
        if path == "/api/chat" { vec![cut_off()] } else { usual_replies(path, v) }
    }
    let (address, asked) = ollama(never, Duration::ZERO);
    let (tx, rx, _) = start(address);
    tx.send(Session.send_user("add them").remove(0)).unwrap();
    let evs = turn(&rx);
    assert!(matches!(evs.last(), Some(Ev::Result { ok: false, text, .. }) if !text.contains("JSON")), "{evs:?}");
    assert_eq!(asked.try_iter().filter(|a| a.0 == "/api/chat" && a.1["messages"].as_array().is_some_and(|m| !m.is_empty())).count(), 1 + AGAIN);
}

#[test]
fn a_real_file_is_only_written_after_the_user_has_allowed_it() {
    let (address, _asked) = ollama(uses_a_tool, Duration::ZERO);
    let file = std::env::temp_dir().join(format!("halcyon-agent-writes-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let (tx, rx, _) = start(address);
    let question = format!("write_file {}", json!({ "path": file, "text": "hello" }));
    let ask = |answer: &dyn Fn(&str) -> Vec<String>| {
        tx.send(Session.send_user(&question).remove(0)).unwrap();
        let id = loop {
            let l = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            if let Some(Ev::Approval { request_id, summary, .. }) = Session.on_line(&l).0.pop() {
                assert!(summary.contains(file.to_str().unwrap()) && summary.contains("hello"));
                break request_id;
            }
        };
        std::thread::sleep(Duration::from_millis(60));
        assert!(!file.exists(), "nothing before the answer");
        answer(&id).into_iter().for_each(|l| tx.send(l).unwrap());
        turn(&rx).pop().unwrap()
    };
    assert!(matches!(ask(&|id| Session.answer(id, false)), Ev::Result { text, .. } if text.contains("written nothing")));
    assert!(matches!(ask(&|_| Session.interrupt()), Ev::Result { interrupted: true, .. }));
    // An answer to an older question allows nothing.
    assert!(matches!(ask(&|id| [Session.answer("local-1", true), Session.answer(id, false)].concat()), Ev::Result { text, .. } if text.contains("written nothing")));
    assert!(!file.exists());
    assert!(matches!(ask(&|id| Session.answer(id, true)), Ev::Result { text, .. } if text.contains("is written")));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello");
    std::fs::remove_file(file).unwrap();
}

/// `HALCYON_ASK="QUESTION|NEXT" cargo test -p halcyon-host the_real_model -- --ignored --nocapture`,
/// with Ollama, and `HALCYON_MODEL` for another than the usual one. Objects are made up, and no file is written: every question is answered with no.
#[test]
#[ignore]
fn the_real_model_uses_the_tools() {
    let (calls, desk) = mpsc::channel::<tools::Call>();
    std::thread::spawn(move || {
        for c in desk {
            println!("  -> {} {}", c.name, c.args);
            let _ = c.reply.send(Ok(match c.name.as_str() {
                "look" => json!({ "objects": [{ "id": 4, "kind": "gizmo", "name": "Photo printer", "held": false, "pointed_at": false }], "gizmos_to_make": [{ "id": "comfy-printer/printer", "name": "Photo printer" }] }).to_string(),
                "describe" => json!({ "id": 4, "name": "Photo printer", "inputs": [{ "id": "prompt", "name": "Prompt", "takes": "text", "is": "" }], "settings": [], "action": "Print", "missing": null }).to_string(),
                "make" => "It is object 5, beside the user. It is temporary.".into(),
                _ => "Done.".into(),
            }));
        }
    });
    let (tx, rx, _) = start_with(ADDRESS.into(), calls);
    if let Ok(m) = std::env::var("HALCYON_MODEL") {
        tx.send(model_line(&m)).unwrap();
    }
    for q in std::env::var("HALCYON_ASK").expect("HALCYON_ASK").split('|') {
        let began = Instant::now();
        println!("\n{q}");
        tx.send(Session.send_user(q).remove(0)).unwrap();
        loop {
            match Session.on_line(&rx.recv_timeout(Duration::from_secs(90)).unwrap()).0.pop() {
                Some(Ev::Tool { summary, .. }) => println!("  [{summary}]"),
                Some(Ev::Approval { request_id, summary, .. }) => {
                    println!("  asks: {summary}");
                    Session.answer(&request_id, false).into_iter().for_each(|l| tx.send(l).unwrap());
                }
                Some(Ev::Result { text, ok, .. }) => {
                    println!("  {} ms, ok {ok}: {text}", began.elapsed().as_millis());
                    break;
                }
                _ => {}
            }
        }
    }
}
