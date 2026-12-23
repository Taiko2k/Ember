//! The part of the host that drags files, for tests: tab-separated commands on stdin, events and
//! answers on stdout. `show`, `hide`, `arm PATH...`, `arm-move PATH...`,
//! `disarm`; `target HOME`, which arms a move that finds out what folder it is dropped on, and
//! `lose`, to die right after its drop as in a crash; and calls to the desktop bridge
//! (which only lets the window's own process raise it): `open`, `activate ID`, `lock ID`,
//! `layout`, `items`, `type TEXT`, `motion X Y`, `button true|false`, `under true|false`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use underworld_dnd::locate::{Probe, tidy};
use underworld_dnd::{Action, Event};
use zbus::blocking::{Connection, Proxy};

fn main() -> anyhow::Result<()> {
    env_logger::init();
    let target: Arc<Mutex<Option<Probe>>> = Arc::default();
    let lose = Arc::new(AtomicBool::new(false));
    let (on_drag, dies) = (target.clone(), lose.clone());
    let dnd = underworld_dnd::Dnd::connect(move |e| {
        println!("EVENT {e:?}");
        let Event::Ended { dropped } = e else { return };
        if dies.load(Ordering::Relaxed) {
            std::process::exit(9);
        }
        let Some(mut t) = on_drag.lock().unwrap().take() else { return };
        // As a frame loop does.
        std::thread::spawn(move || {
            let start = Instant::now();
            t.ended(dropped);
            loop {
                if let Some(a) = t.poll() {
                    println!("TARGET {} ms {a:?}", start.elapsed().as_millis());
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
    })?;
    let conn = Connection::session()?;
    let p = Proxy::new(&conn, "org.underworld.Bridge", "/org/underworld/Bridge", "org.underworld.Bridge1")?;
    println!("ready");
    for line in std::io::stdin().lines() {
        let line = line?;
        let words: Vec<&str> = line.split('\t').collect();
        let yes = words.get(1) == Some(&"true");
        let r: zbus::Result<()> = (|| match words[0] {
            "show" => Ok(dnd.show(true)),
            "hide" => Ok(dnd.show(false)),
            "arm" => Ok(dnd.arm(words[1..].iter().map(Into::into).collect(), Action::Copy)),
            "arm-move" => Ok(dnd.arm(words[1..].iter().map(Into::into).collect(), Action::Move)),
            "disarm" => Ok(dnd.disarm()),
            "target" => {
                let home = std::path::Path::new(words[1]);
                tidy(home);
                let t = Probe::new(home).expect("a folder to drop");
                dnd.arm(vec![t.path().into()], Action::Move);
                *target.lock().unwrap() = Some(t);
                Ok(())
            }
            "lose" => Ok(lose.store(true, Ordering::Relaxed)),
            "type" => p.call("TypeText", &(words[1],)),
            "open" => p.call::<_, _, String>("Hello", &("",)).and_then(|_| p.call::<_, _, u32>("OpenDashboard", &(1920, 1200, 1.0))).map(drop),
            "activate" => p.call("ActivateItem", &(words[1],)),
            "lock" => p.call("LockWindow", &(words[1], -1)),
            "layout" => p.call::<_, _, String>("GetLayout", &()).map(|l| println!("LAYOUT {l}")),
            "items" => p.call::<_, _, String>("ListItems", &()).map(|l| println!("ITEMS {l}")),
            "motion" => p.call("PointerMotion", &(words[1].parse::<f64>().unwrap(), words[2].parse::<f64>().unwrap())),
            "button" => p.call("PointerButton", &(1u32, yes)),
            "under" => p.call::<_, _, bool>("DragSurface", &(yes,)).map(|b| println!("UNDER {b}")),
            _ => Ok(()),
        })();
        match r {
            Ok(()) => println!("OK {}", words[0]),
            Err(e) => println!("ERROR {}: {e}", words[0]),
        }
    }
    Ok(())
}
