//! `underworld-kde-bridge`: started by D-Bus when Underworld asks for `org.underworld.Bridge` on Plasma.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use underworld_kde::access::xdg;
use underworld_kde::bridge::{BUS, Bridge, Msg, name_owner};
use underworld_kde::wl::Kwin;
use zbus::blocking::{Connection, MessageIterator, fdo::DBusProxy};
use zbus::fdo::{RequestNameFlags, RequestNameReply};

const SCRIPT: &str = include_str!("../kwin/underworld.js");
const SCRIPT_NAME: &str = "underworld-vr-bridge";
const KWIN: &str = "org.kde.KWin";
const SCRIPTING: (&str, &str) = ("/Scripting", "org.kde.kwin.Scripting");

fn script_file() -> std::path::PathBuf {
    xdg("XDG_RUNTIME_DIR", ".cache").join("underworld/kwin-script.js")
}

const OLD_SCRIPT: Duration = Duration::from_millis(1000);

/// Loads the script into KWin from a private file. It is gone when KWin or the bridge ends.
fn load_script(bus: &Connection) -> Result<()> {
    let name = bus.unique_name().context("no bus name")?;
    let old = bus.call_method(Some(KWIN), SCRIPTING.0, Some(SCRIPTING.1), "isScriptLoaded", &(SCRIPT_NAME,));
    if old.and_then(|r| r.body().deserialize()).unwrap_or(false) {
        // The last bridge crashed. Its script is just putting the windows back.
        std::thread::sleep(OLD_SCRIPT);
        unload_script(bus);
    }
    let file = script_file();
    std::fs::create_dir_all(file.parent().context("no runtime folder")?)?;
    let _ = std::fs::remove_file(&file);
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file)?.write_all(SCRIPT.replace("@BRIDGE@", name.as_str()).as_bytes())?;
    let path = file.to_str().context("the runtime folder's path is not text")?;
    let id: i32 = bus.call_method(Some(KWIN), SCRIPTING.0, Some(SCRIPTING.1), "loadScript", &(path, SCRIPT_NAME))?.body().deserialize()?;
    if id < 0 {
        bail!("KWin did not load the script");
    }
    bus.call_method(Some(KWIN), SCRIPTING.0, Some(SCRIPTING.1), "start", &())?;
    Ok(())
}

fn unload_script(bus: &Connection) {
    // KWin has read it by now.
    let _ = std::fs::remove_file(script_file());
    let _ = bus.call_method(Some(KWIN), SCRIPTING.0, Some(SCRIPTING.1), "unloadScript", &(SCRIPT_NAME,));
}

/// SIGTERM and SIGINT put the windows back first. Before any thread: they inherit the mask.
fn watch_signals(tx: mpsc::Sender<Msg>) {
    let mut set = unsafe { std::mem::zeroed::<libc::sigset_t>() };
    unsafe {
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
    std::thread::spawn(move || {
        let mut signal = 0;
        while unsafe { libc::sigwait(&set, &mut signal) } == 0 {
            if tx.send(Msg::Quit).is_err() {
                return;
            }
        }
    });
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let (tx, rx) = mpsc::channel();
    watch_signals(tx.clone());
    let bus = Connection::session().context("no session bus")?;
    let kwin_name = name_owner(&bus, KWIN).context("KWin is not running: this bridge is for KDE Plasma")?;
    let events = tx.clone();
    let kwin = Kwin::connect(move |e| drop(events.send(Msg::Kwin(e))))?;

    let messages = MessageIterator::from(bus.clone());
    let proxy = DBusProxy::new(&bus)?;
    for rule in [
        "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged'",
        "type='signal',interface='org.freedesktop.ScreenSaver',member='ActiveChanged'",
        "type='signal',interface='org.kde.kwin.VirtualKeyboard',member='activeChanged'",
        "type='signal',interface='org.freedesktop.Notifications'",
    ] {
        proxy.add_match_rule(rule.try_into()?)?;
    }
    let calls = tx.clone();
    std::thread::Builder::new().name("bus".into()).spawn(move || {
        for m in messages.flatten() {
            if calls.send(Msg::Bus(m)).is_err() {
                return;
            }
        }
        let _ = calls.send(Msg::Quit);
    })?;
    if bus.request_name_with_flags(BUS, RequestNameFlags::DoNotQueue.into())? != RequestNameReply::PrimaryOwner {
        bail!("{BUS} is already taken");
    }
    load_script(&bus)?;
    let mut bridge = Bridge::new(bus.clone(), kwin, kwin_name, tx, rx);
    bridge.wait_for_script()?;
    log::info!("bridge ready");
    bridge.run();
    unload_script(&bus);
    log::info!("bridge ended");
    Ok(())
}
