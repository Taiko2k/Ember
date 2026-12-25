//! The web page in a browser window: its address, and for the local agent also what it says. Read
//! over AT-SPI, the desktop's accessibility bus, which Firefox and the browsers built on Chromium
//! speak when it is switched on as they start. Only the page under the laser is read, only while
//! the user asks an agent about it. Text in password fields never is, and nothing is kept.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Value};

/// Letters.
const LONGEST: usize = 10_000;
/// For everything, so that the answer does not wait for a slow page.
const PATIENCE: Duration = Duration::from_millis(2500);
/// For one answer of a program.
const CALL: Duration = Duration::from_millis(400);
/// So many parts of a browser's window are looked at to find the page.
const FURNITURE: usize = 800;

/// Numbers of AT-SPI.
mod role {
    pub const PASSWORD: u32 = 40;
    pub const CELL: u32 = 56;
    pub const LINK: u32 = 88;
    pub const PAGE: u32 = 95;
    pub const STATIC: u32 = 116;
}
const SHOWING: u32 = 25;

/// What stands in a text for a part of its own.
const PART: char = '\u{fffc}';

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub address: String,
    pub text: Option<String>,
}

/// Filled in by a thread. Its `Debug` doesn't say what is in it.
#[derive(Clone, Default)]
pub struct Reading(Arc<Mutex<Option<Option<Page>>>>);

impl std::fmt::Debug for Reading {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Reading")
    }
}

impl Reading {
    /// Begins to read the page in the window with this title. The text only for the local agent.
    pub fn begin(title: &str, text: bool) -> Self {
        let (r, title) = (Self::default(), title.to_string());
        let into = r.clone();
        std::thread::spawn(move || {
            let began = Instant::now();
            let page = match Bus::open() {
                Ok(bus) => read(&bus, &title, text, began + PATIENCE),
                Err(e) => {
                    log::info!("[agent] no accessibility bus: {e}");
                    None
                }
            };
            // Neither the address nor the text is for the log.
            log::info!("[agent] {} in {} ms", if page.is_some() { "a web page was read" } else { "the window has no web page that can be read" }, began.elapsed().as_millis());
            into.set(page);
        });
        r
    }

    fn set(&self, page: Option<Page>) {
        if let Ok(mut p) = self.0.lock() {
            *p = Some(page);
        }
    }

    /// What there is so far; never waits.
    pub fn page(&self) -> Option<Page> {
        self.0.lock().ok()?.clone().flatten()
    }

    /// Not for the frame thread.
    pub fn wait(&self) -> Option<Page> {
        let end = Instant::now() + PATIENCE + CALL;
        while Instant::now() < end && self.0.lock().is_ok_and(|p| p.is_none()) {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.page()
    }
}

/// The address as it may go to an agent in the cloud: no files of this computer, no pages of the
/// browser itself, no name and password.
pub fn public_address(address: &str) -> Option<String> {
    let (scheme, rest) = address.split_once("://").filter(|(s, _)| matches!(*s, "http" | "https"))?;
    let (host, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let host = host.rsplit('@').next()?;
    (!host.is_empty()).then(|| format!("{scheme}://{host}{path}"))
}

/// What programs say about their windows.
trait Tree {
    type Node: Clone;
    fn programs(&self) -> Vec<Self::Node>;
    fn children(&self, n: &Self::Node) -> Vec<Self::Node>;
    fn role(&self, n: &Self::Node) -> u32;
    fn name(&self, n: &Self::Node) -> String;
    fn showing(&self, n: &Self::Node) -> bool;
    fn text(&self, n: &Self::Node) -> String;
    fn address(&self, n: &Self::Node) -> Option<String>;
}

fn read<T: Tree>(t: &T, title: &str, text: bool, end: Instant) -> Option<Page> {
    let late = || Instant::now() > end;
    let windows = t.programs().into_iter().take_while(|_| !late()).flat_map(|p| t.children(&p)).filter(|w| t.name(w) == title);
    for window in windows {
        // The page of the tab in front: the others don't show.
        let (mut next, mut at) = (vec![window], 0);
        while at < next.len().min(FURNITURE) && !late() {
            let n = next[at].clone();
            at += 1;
            if at > 1 && !t.showing(&n) {
                continue;
            }
            if t.role(&n) == role::PAGE {
                if let Some(address) = t.address(&n).filter(|a| !a.is_empty()) {
                    // Firefox only begins to load a page's text when it is first asked for, and its
                    // first answers are empty: the second reading has them.
                    let whole = || {
                        let mut all = String::new();
                        write(t, &n, &mut all, &late, 0);
                        all
                    };
                    let text = text.then(|| [whole(), whole()]).map(|[a, b]| tidy(if b.len() >= a.len() { &b } else { &a }));
                    return Some(Page { address, text });
                }
                continue;
            }
            next.extend(t.children(&n));
        }
    }
    None
}

/// A text with the parts of its own where they stand in it.
fn write<T: Tree>(t: &T, n: &T::Node, out: &mut String, late: &dyn Fn() -> bool, depth: usize) {
    // Four bytes at most for each letter: `tidy` counts them.
    if late() || depth > 200 || out.len() > LONGEST * 4 {
        return;
    }
    let role = t.role(n);
    if role == role::PASSWORD {
        return;
    }
    let inline = matches!(role, role::LINK | role::STATIC);
    if !inline {
        out.push(if role == role::CELL { ' ' } else { '\n' });
    }
    let text = t.text(n);
    let plain = !text.chars().all(|c| c == PART || c.is_whitespace());
    // Some browsers list the letters of a text once more as parts of it.
    let mut parts = t.children(n).into_iter().filter(|c| !plain || t.role(c) != role::STATIC);
    for c in text.chars() {
        if c != PART {
            out.push(c);
        } else if let Some(p) = parts.next() {
            write(t, &p, out, late, depth + 1);
        }
    }
    parts.for_each(|p| write(t, &p, out, late, depth + 1));
    if text.is_empty() && role == role::STATIC {
        out.push_str(&t.name(n));
    }
    if !inline {
        out.push(if role == role::CELL { ' ' } else { '\n' });
    }
}

fn tidy(t: &str) -> String {
    let lines = t.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty());
    let all = lines.collect::<Vec<_>>().join("\n");
    match all.char_indices().nth(LONGEST) {
        Some((i, _)) => format!("{}\n[The page goes on, but you can't see the rest.]", &all[..i]),
        None => all,
    }
}

/// The accessibility bus.
struct Bus(Connection);

type Node = (String, OwnedObjectPath);

const ROOT: &str = "/org/a11y/atspi/accessible/root";
const PART_OF: &str = "org.a11y.atspi.Accessible";

impl Bus {
    fn open() -> zbus::Result<Self> {
        let session = Builder::session()?.method_timeout(CALL).build()?;
        let address: String = session.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.a11y.Bus"), "GetAddress", &())?.body().deserialize()?;
        Ok(Self(Builder::address(address.as_str())?.method_timeout(CALL).build()?))
    }

    fn ask<A: serde::Serialize + DynamicType, R: serde::de::DeserializeOwned + zbus::zvariant::Type>(&self, n: &Node, what: &str, call: &str, args: &A) -> Option<R> {
        self.0.call_method(Some(n.0.as_str()), n.1.as_str(), Some(what), call, args).ok()?.body().deserialize().ok()
    }
}

impl Tree for Bus {
    type Node = Node;

    fn programs(&self) -> Vec<Node> {
        OwnedObjectPath::try_from(ROOT).map(|root| self.children(&("org.a11y.atspi.Registry".into(), root))).unwrap_or_default()
    }

    fn children(&self, n: &Node) -> Vec<Node> {
        self.ask(n, PART_OF, "GetChildren", &()).unwrap_or_default()
    }

    fn role(&self, n: &Node) -> u32 {
        self.ask(n, PART_OF, "GetRole", &()).unwrap_or_default()
    }

    fn name(&self, n: &Node) -> String {
        let v: Option<OwnedValue> = self.ask(n, "org.freedesktop.DBus.Properties", "Get", &(PART_OF, "Name"));
        v.and_then(|v| String::try_from(v).ok()).unwrap_or_default()
    }

    fn showing(&self, n: &Node) -> bool {
        let s: Vec<u32> = self.ask(n, PART_OF, "GetState", &()).unwrap_or_default();
        s.get(SHOWING as usize / 32).is_some_and(|bits| bits >> (SHOWING % 32) & 1 == 1)
    }

    fn text(&self, n: &Node) -> String {
        self.ask(n, "org.a11y.atspi.Text", "GetText", &(0i32, -1i32)).unwrap_or_default()
    }

    fn address(&self, n: &Node) -> Option<String> {
        ["DocURL", "URI"].iter().find_map(|k| self.ask::<_, String>(n, "org.a11y.atspi.Document", "GetAttributeValue", k).filter(|a| !a.is_empty()))
    }
}

/// Browsers only speak on that bus while the desktop says that somebody listens. It says so while
/// an agent is on, and afterwards again what it said before.
#[derive(Default)]
pub struct Listening {
    asked: bool,
    /// The desktop has it off in its settings, where the switch is kept, too.
    restore: Arc<Mutex<bool>>,
}

const STATUS: &str = "org.a11y.Status";

fn switch(on: bool) -> zbus::Result<()> {
    let bus = Builder::session()?.method_timeout(CALL).build()?;
    bus.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.freedesktop.DBus.Properties"), "Set", &(STATUS, "IsEnabled", Value::from(on))).map(drop)
}

impl Listening {
    /// An agent is on.
    pub fn begin(&mut self) {
        if std::mem::replace(&mut self.asked, true) {
            return;
        }
        let restore = self.restore.clone();
        std::thread::spawn(move || {
            // Before it is switched: this is what it goes back to.
            let saved = std::process::Command::new("gsettings").args(["get", "org.gnome.desktop.interface", "toolkit-accessibility"]).output();
            let off = saved.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "false");
            // Held until it is done, so that the end of Halcyon waits for it.
            let Ok(mut r) = restore.lock() else { return };
            match switch(true) {
                Ok(()) => *r = off,
                Err(e) => log::info!("[agent] web pages can't be read: {e}"),
            }
        });
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        if self.restore.lock().is_ok_and(|r| *r) {
            let _ = switch(false);
        }
    }
}

#[cfg(test)]
#[path = "page_tests.rs"]
mod tests;
