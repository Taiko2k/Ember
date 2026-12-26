//! halcyonctl: command line for the host's dev control interface (org.halcyon.Dev).
//!
//!   halcyonctl capture [DIR]    CaptureEyes (default DIR: $XDG_RUNTIME_DIR/halcyon-capture)
//!   halcyonctl screenshot       Screenshot: Halcyon's own view into $XDG_PICTURES_DIR/Halcyon, prints the path
//!   halcyonctl reload           ReloadModules
//!   halcyonctl list             ListModules
//!   halcyonctl toggle           Show or hide the dashboard
//!   halcyonctl stats            GetStats
//!   halcyonctl context          GetContext
//!   halcyonctl snapshot [LABEL] SnapshotContext, prints the id
//!   halcyonctl get-snapshot [ID] GetSnapshot (0 / none = latest)
//!   halcyonctl aim TARGET       SetAim (--fake-aim): dock:X,Y | win:N,X,Y | default
//!   halcyonctl voice ACTION [ARG]  dictate-start|dictate-stop|agent-start|agent-stop|cancel|stop|select AGENT|say TEXT|phrase TEXT|approve [ID]|deny [ID]|state
//!   halcyonctl pads [NAME]      Controllers that the control legend shows: index | touch | generic | simple | steamvr:TYPE; none = the real ones
//!   halcyonctl over-game on|off  As if a game were in front (--headless only)
//!   halcyonctl click [BUTTON]   Click (--fake-aim): left (default) | right

use anyhow::{Context, Result, bail};

const BUS: &str = "org.halcyon.Dev";
const PATH: &str = "/org/halcyon/Dev";
const IFACE: &str = "org.halcyon.Dev";

fn main() {
    if let Err(e) = run() {
        eprintln!("halcyonctl: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let conn = zbus::blocking::Connection::session().context("session bus")?;
    let proxy = zbus::blocking::Proxy::new(&conn, BUS, PATH, IFACE)?;
    let s = |m: &str| -> Result<String> { Ok(proxy.call::<_, _, String>(m, &()).with_context(|| format!("{m} (is halcyon-host running?)"))?) };
    match args.first().map(String::as_str) {
        Some("capture") => {
            let dir = match args.get(1) {
                Some(d) => std::path::absolute(d)?,
                None => std::path::PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into())).join("halcyon-capture"),
            };
            let paths: Vec<String> = proxy.call("CaptureEyes", &(dir.display().to_string(),)).context("CaptureEyes")?;
            for p in paths {
                println!("{p}");
            }
        }
        Some("screenshot") => println!("{}", s("Screenshot")?),
        Some("reload") => println!("{}", s("ReloadModules")?),
        Some("list") => println!("{}", s("ListModules")?),
        Some("toggle") => { proxy.call_method("Toggle", &()).context("Toggle")?; }
        Some("stats") => println!("{}", s("GetStats")?),
        Some("context") => println!("{}", s("GetContext")?),
        Some("snapshot") => {
            let id: u64 = proxy.call("SnapshotContext", &(args.get(1).cloned().unwrap_or_else(|| "halcyonctl".into()),))?;
            println!("{id}");
        }
        Some("get-snapshot") => {
            let id: u64 = args.get(1).map(|a| a.parse()).transpose()?.unwrap_or(0);
            let j: String = proxy.call("GetSnapshot", &(id,))?;
            println!("{j}");
        }
        Some("aim") => {
            let t = args.get(1).context("aim TARGET")?;
            proxy.call_method("SetAim", &(t.as_str(),)).context("SetAim")?;
        }
        Some("click") => {
            let b = args.get(1).map(String::as_str).unwrap_or("left");
            proxy.call_method("Click", &(b,)).context("Click")?;
        }
        Some("pads") => {
            let name = args.get(1).map(String::as_str).unwrap_or("");
            proxy.call_method("Pads", &(name,)).context("Pads")?;
        }
        Some("over-game") => {
            let on = match args.get(1).map(String::as_str) {
                Some("on") => true,
                Some("off") => false,
                _ => bail!("over-game on|off"),
            };
            proxy.call_method("OverGame", &(on,)).context("OverGame")?;
        }
        Some("voice") => {
            let a = args.get(1).context("voice ACTION [ARG]")?;
            let arg = args.get(2..).map(|r| r.join(" ")).unwrap_or_default();
            let r: String = proxy.call("Voice", &(a.as_str(), arg.as_str())).context("Voice")?;
            println!("{r}");
        }
        _ => bail!("usage: halcyonctl voice ACTION [ARG] |  halcyonctl capture [DIR] | screenshot | reload | list | toggle | stats | context | snapshot [LABEL] | get-snapshot [ID] | aim TARGET | pads [NAME] | over-game on|off | click [left|right]"),
    }
    Ok(())
}
