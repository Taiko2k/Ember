//! The part of the host that drags files, for tests: tab-separated commands on stdin, events and
//! answers on stdout. `show`, `hide`, `arm PATH...`, `arm-move PATH...`,
//! `disarm`; and calls to the desktop bridge
//! (which only lets the window's own process raise it): `open`, `activate ID`, `lock ID`,
//! `layout`, `items`, `motion X Y`, `button true|false`, `under true|false`.

use ember_dnd::Action;
use zbus::blocking::{Connection, Proxy};

fn main() -> anyhow::Result<()> {
    env_logger::init();
    let dnd = ember_dnd::Dnd::connect(|e| println!("EVENT {e:?}"))?;
    let conn = Connection::session()?;
    let p = Proxy::new(&conn, "org.ember.Bridge", "/org/ember/Bridge", "org.ember.Bridge1")?;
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
