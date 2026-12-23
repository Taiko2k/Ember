//! underworldctl: command line for the host's dev control interface (org.underworld.Dev).
//!
//!   underworldctl capture [DIR]    CaptureEyes (default DIR: $XDG_RUNTIME_DIR/underworld-capture)
//!   underworldctl screenshot       Screenshot: Underworld's own view into $XDG_PICTURES_DIR/Underworld, prints the path
//!   underworldctl reload           ReloadModules
//!   underworldctl list             ListModules
//!   underworldctl toggle           Show or hide the dashboard
//!   underworldctl stats            GetStats
//!   underworldctl context          GetContext
//!   underworldctl snapshot [LABEL] SnapshotContext, prints the id
//!   underworldctl get-snapshot [ID] GetSnapshot (0 / none = latest)
//!   underworldctl aim TARGET       SetAim (--fake-aim): dock:X,Y | win:N,X,Y | default
//!   underworldctl voice ACTION [ARG]  dictate-start|dictate-stop|agent-start|agent-stop|cancel|stop|say TEXT|phrase TEXT|approve [ID]|deny [ID]|state
//!   underworldctl pads [NAME]      Controllers that the control legend shows: index | touch | generic | simple | steamvr:TYPE; none = the real ones
//!   underworldctl click [BUTTON]   Click (--fake-aim): left (default) | right

use anyhow::{Context, Result, bail};

const BUS: &str = "org.underworld.Dev";
const PATH: &str = "/org/underworld/Dev";
const IFACE: &str = "org.underworld.Dev";

fn main() {
    if let Err(e) = run() {
        eprintln!("underworldctl: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let conn = zbus::blocking::Connection::session().context("session bus")?;
    let proxy = zbus::blocking::Proxy::new(&conn, BUS, PATH, IFACE)?;
    let s = |m: &str| -> Result<String> { Ok(proxy.call::<_, _, String>(m, &()).with_context(|| format!("{m} (is underworld-host running?)"))?) };
    match args.first().map(String::as_str) {
        Some("capture") => {
            let dir = match args.get(1) {
                Some(d) => std::path::absolute(d)?,
                None => std::path::PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into())).join("underworld-capture"),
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
            let id: u64 = proxy.call("SnapshotContext", &(args.get(1).cloned().unwrap_or_else(|| "underworldctl".into()),))?;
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
        Some("voice") => {
            let a = args.get(1).context("voice ACTION [ARG]")?;
            let arg = args.get(2..).map(|r| r.join(" ")).unwrap_or_default();
            let r: String = proxy.call("Voice", &(a.as_str(), arg.as_str())).context("Voice")?;
            println!("{r}");
        }
        _ => bail!("usage: underworldctl voice ACTION [ARG] |  underworldctl capture [DIR] | screenshot | reload | list | toggle | stats | context | snapshot [LABEL] | get-snapshot [ID] | aim TARGET | pads [NAME] | click [left|right]"),
    }
    Ok(())
}
