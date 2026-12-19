//! Data for the dashboard's pages (concept2 rail): host calls from the dashboard module.
//!
//! - `apps.list`: installed apps from the desktop files in the XDG data dirs (All apps page).
//! - `audio.graph`, `audio.connect {out, in}`, `audio.disconnect {out, in}`: the PipeWire
//!   graph at node level (`pw-dump`) and linking two nodes port by port by channel (`pw-link`)
//!   for the patch bay. External commands run on threads; calls return the last result at once.
//! - `system.stats`: CPU and memory (`/proc`), GPU load and VRAM (amdgpu sysfs) and
//!   temperatures (hwmon) for the system monitor.
//! - `files.list {path}`, `files.open {path}`: a folder's entries and opening a file with the
//!   desktop's default app (`gio open`); only paths inside the home folder.
//!
//! Parsers are pure and tested; nothing here writes files.

use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

// ---------------------------------------------------------------- apps

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct App {
    /// Desktop file id, e.g. `org.gnome.Console.desktop`.
    pub id: String,
    pub name: String,
}

/// The `[Desktop Entry]` group of a desktop file: a visible application, or None.
pub fn parse_desktop(id: &str, text: &str) -> Option<App> {
    let mut in_entry = false;
    let (mut name, mut kind, mut hidden) = (None, None, false);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "Name" => name = Some(v.trim().to_string()),
            "Type" => kind = Some(v.trim().to_string()),
            "NoDisplay" | "Hidden" if v.trim() == "true" => hidden = true,
            _ => {}
        }
    }
    (kind.as_deref() == Some("Application") && !hidden).then(|| App { id: id.to_string(), name: name.unwrap_or_else(|| id.trim_end_matches(".desktop").into()) })
}

fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let mut v = vec![std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"))];
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    v.extend(sys.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    v
}

/// Every visible app, sorted by name; earlier data dirs win for the same id.
pub fn installed_apps() -> Vec<App> {
    let mut seen = std::collections::HashSet::new();
    let mut apps = Vec::new();
    for d in data_dirs() {
        let Ok(rd) = std::fs::read_dir(d.join("applications")) else { continue };
        for e in rd.flatten() {
            let id = e.file_name().to_string_lossy().into_owned();
            if !id.ends_with(".desktop") || !seen.insert(id.clone()) {
                continue;
            }
            if let Some(app) = std::fs::read_to_string(e.path()).ok().and_then(|t| parse_desktop(&id, &t)) {
                apps.push(app);
            }
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

// ---------------------------------------------------------------- audio graph

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Port {
    pub id: u32,
    pub channel: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Node {
    pub id: u32,
    pub name: String,
    /// "Audio/Sink", "Stream/Output/Audio", ...
    pub class: String,
    #[serde(skip)]
    pub outs: Vec<Port>,
    #[serde(skip)]
    pub ins: Vec<Port>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Link {
    pub id: u32,
    pub out_node: u32,
    pub out_port: u32,
    pub in_node: u32,
    pub in_port: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub links: Vec<Link>,
}

/// Audio nodes, their ports and the links between them from `pw-dump` JSON.
pub fn parse_pw_dump(text: &str) -> Graph {
    let Ok(Value::Array(objs)) = serde_json::from_str::<Value>(text) else { return Graph::default() };
    let mut g = Graph::default();
    let id = |o: &Value| o["id"].as_u64().map(|v| v as u32);
    for o in &objs {
        if o["type"] == "PipeWire:Interface:Node" {
            let p = &o["info"]["props"];
            let class = p["media.class"].as_str().unwrap_or_default();
            if !class.contains("Audio") {
                continue;
            }
            let name = p["node.description"].as_str().or(p["node.nick"].as_str()).or(p["application.name"].as_str()).or(p["node.name"].as_str()).unwrap_or("?");
            if let Some(nid) = id(o) {
                g.nodes.push(Node { id: nid, name: name.to_string(), class: class.to_string(), outs: Vec::new(), ins: Vec::new() });
            }
        }
    }
    for o in &objs {
        if o["type"] == "PipeWire:Interface:Port" {
            let p = &o["info"]["props"];
            let (Some(pid), Some(nid)) = (id(o), p["node.id"].as_u64()) else { continue };
            let Some(n) = g.nodes.iter_mut().find(|n| n.id == nid as u32) else { continue };
            if p["port.monitor"].as_bool() == Some(true) {
                continue;
            }
            let port = Port { id: pid, channel: p["audio.channel"].as_str().unwrap_or("MONO").to_string() };
            match p["port.direction"].as_str() {
                Some("out") => n.outs.push(port),
                Some("in") => n.ins.push(port),
                _ => {}
            }
        } else if o["type"] == "PipeWire:Interface:Link" {
            let i = &o["info"];
            let f = |k: &str| i[k].as_u64().map(|v| v as u32);
            if let (Some(lid), Some(on), Some(op), Some(inn), Some(ip)) = (id(o), f("output-node-id"), f("output-port-id"), f("input-node-id"), f("input-port-id")) {
                g.links.push(Link { id: lid, out_node: on, out_port: op, in_node: inn, in_port: ip });
            }
        }
    }
    g.nodes.retain(|n| !n.outs.is_empty() || !n.ins.is_empty());
    g.links.retain(|l| g.nodes.iter().any(|n| n.id == l.out_node) && g.nodes.iter().any(|n| n.id == l.in_node));
    g
}

/// Port pairs that link node `out` to node `inp`: same channel, else mono to every input,
/// else in order.
pub fn port_pairs(out: &Node, inp: &Node) -> Vec<(u32, u32)> {
    let mut v = Vec::new();
    for (k, o) in out.outs.iter().enumerate() {
        let same: Vec<_> = inp.ins.iter().filter(|i| i.channel == o.channel).collect();
        if !same.is_empty() {
            v.extend(same.iter().map(|i| (o.id, i.id)));
        } else if out.outs.len() == 1 {
            v.extend(inp.ins.iter().map(|i| (o.id, i.id)));
        } else if let Some(i) = inp.ins.get(k) {
            v.push((o.id, i.id));
        }
    }
    v
}

impl Graph {
    /// For the module: outputs (nodes with output ports), inputs, and node-level links.
    pub fn to_json(&self) -> String {
        let kind = |c: &str| match c {
            "Audio/Sink" => "speaker",
            "Audio/Source" => "mic",
            c if c.starts_with("Stream/Output") => "app",
            c if c.starts_with("Stream/Input") => "recorder",
            _ => "other",
        };
        let side = |out: bool| -> Vec<Value> {
            self.nodes
                .iter()
                .filter(|n| if out { !n.outs.is_empty() } else { !n.ins.is_empty() })
                .map(|n| json!({"id": n.id, "name": n.name, "kind": kind(&n.class)}))
                .collect()
        };
        let mut pairs: Vec<(u32, u32)> = self.links.iter().map(|l| (l.out_node, l.in_node)).collect();
        pairs.sort();
        pairs.dedup();
        json!({"outputs": side(true), "inputs": side(false), "links": pairs}).to_string()
    }
}

#[derive(Default)]
struct AudioShared {
    graph: Graph,
    refreshing: bool,
}

/// The patch bay's graph, refreshed on a thread by `pw-dump`.
#[derive(Default, Clone)]
pub struct Audio(Arc<Mutex<AudioShared>>);

impl Audio {
    fn refresh(&self) {
        {
            let mut s = self.0.lock().unwrap();
            if s.refreshing {
                return;
            }
            s.refreshing = true;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            let out = std::process::Command::new("pw-dump").output();
            let g = out.ok().filter(|o| o.status.success()).map(|o| parse_pw_dump(&String::from_utf8_lossy(&o.stdout)));
            let mut s = me.0.lock().unwrap();
            if let Some(g) = g {
                s.graph = g;
            }
            s.refreshing = false;
        });
    }

    fn change(&self, args: &str, connect: bool) -> Result<String, String> {
        let v: Value = serde_json::from_str(args).map_err(|e| e.to_string())?;
        let (o, i) = (v["out"].as_u64().ok_or("missing out")? as u32, v["in"].as_u64().ok_or("missing in")? as u32);
        let g = self.0.lock().unwrap().graph.clone();
        let cmds: Vec<Vec<String>> = if connect {
            let out = g.nodes.iter().find(|n| n.id == o).ok_or("unknown output")?;
            let inp = g.nodes.iter().find(|n| n.id == i).ok_or("unknown input")?;
            port_pairs(out, inp).into_iter().map(|(a, b)| vec![a.to_string(), b.to_string()]).collect()
        } else {
            g.links.iter().filter(|l| l.out_node == o && l.in_node == i).map(|l| vec!["-d".into(), l.id.to_string()]).collect()
        };
        if cmds.is_empty() {
            return Err("nothing to change".into());
        }
        log::info!("[pages] audio {} {o} -> {i} ({} port link(s))", if connect { "connect" } else { "disconnect" }, cmds.len());
        let me = self.clone();
        std::thread::spawn(move || {
            for c in cmds {
                let _ = std::process::Command::new("pw-link").args(&c).output();
            }
            me.0.lock().unwrap().refreshing = false;
            me.refresh();
        });
        Ok(String::new())
    }
}

// ---------------------------------------------------------------- system stats

/// `cpu` totals from `/proc/stat`: (busy, total) jiffies.
pub fn cpu_times(stat: &str) -> Option<(u64, u64)> {
    let line = stat.lines().find(|l| l.starts_with("cpu "))?;
    let v: Vec<u64> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    let total: u64 = v.iter().take(8).sum();
    let idle = v.get(3)? + v.get(4).unwrap_or(&0);
    Some((total - idle, total))
}

/// (used, total) bytes from `/proc/meminfo`.
pub fn memory(meminfo: &str) -> Option<(u64, u64)> {
    let get = |k: &str| meminfo.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse::<u64>().ok());
    let total = get("MemTotal:")? * 1024;
    let avail = get("MemAvailable:")? * 1024;
    Some((total - avail, total))
}

fn read(p: &Path) -> Option<String> {
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

#[derive(Default)]
pub struct Stats {
    last_cpu: Option<(u64, u64)>,
}

impl Stats {
    pub fn sample(&mut self) -> String {
        let cpu = read(Path::new("/proc/stat")).and_then(|s| cpu_times(&s));
        let cpu_pct = match (self.last_cpu, cpu) {
            (Some((b0, t0)), Some((b1, t1))) if t1 > t0 => Some(100.0 * (b1 - b0) as f64 / (t1 - t0) as f64),
            _ => None,
        };
        self.last_cpu = cpu;
        let mem = read(Path::new("/proc/meminfo")).and_then(|s| memory(&s));
        // The first amdgpu card with load figures.
        let mut gpu = Value::Null;
        if let Ok(rd) = std::fs::read_dir("/sys/class/drm") {
            let mut cards: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("card") && !n.to_string_lossy().contains('-'))).collect();
            cards.sort();
            for c in cards {
                let d = c.join("device");
                if let Some(busy) = read(&d.join("gpu_busy_percent")).and_then(|v| v.parse::<f64>().ok()) {
                    let n = |f: &str| read(&d.join(f)).and_then(|v| v.parse::<u64>().ok());
                    gpu = json!({"busy": busy, "vram_used": n("mem_info_vram_used"), "vram_total": n("mem_info_vram_total")});
                    break;
                }
            }
        }
        let mut temps = Vec::new();
        if let Ok(rd) = std::fs::read_dir("/sys/class/hwmon") {
            let mut hw: Vec<_> = rd.flatten().map(|e| e.path()).collect();
            hw.sort();
            for h in hw {
                let name = read(&h.join("name")).unwrap_or_default();
                if let Some(t) = read(&h.join("temp1_input")).and_then(|v| v.parse::<f64>().ok()) {
                    temps.push(json!({"name": name, "c": t / 1000.0}));
                }
            }
        }
        json!({
            "cpu": cpu_pct,
            "mem_used": mem.map(|m| m.0),
            "mem_total": mem.map(|m| m.1),
            "gpu": gpu,
            "temps": temps,
        })
        .to_string()
    }
}

// ---------------------------------------------------------------- files

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// A path inside the home folder (after resolving `..` and links), or an error.
pub fn inside_home(p: &str, home: &Path) -> Result<PathBuf, String> {
    let path = if p.is_empty() { home.to_path_buf() } else { PathBuf::from(p) };
    let canon = path.canonicalize().map_err(|e| format!("{p}: {e}"))?;
    let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    if canon.starts_with(&home) { Ok(canon) } else { Err("only files in the home folder".into()) }
}

pub fn list_dir(p: &Path) -> Result<String, String> {
    let rd = std::fs::read_dir(p).map_err(|e| e.to_string())?;
    let mut v: Vec<(bool, String)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            (!name.starts_with('.')).then(|| (e.file_type().is_ok_and(|t| t.is_dir()), name))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.to_lowercase().cmp(&b.1.to_lowercase())));
    v.truncate(400);
    let entries: Vec<Value> = v.into_iter().map(|(dir, name)| json!({"name": name, "dir": dir})).collect();
    Ok(json!({"path": p.display().to_string(), "home": p == home().canonicalize().unwrap_or_else(|_| home()), "entries": entries}).to_string())
}

// ---------------------------------------------------------------- the calls

#[derive(Default)]
pub struct Pages {
    apps: Arc<Mutex<Option<Vec<App>>>>,
    loading_apps: bool,
    audio: Audio,
    stats: Stats,
}

impl Pages {
    pub fn handles(name: &str) -> bool {
        matches!(name, "apps.list" | "audio.graph" | "audio.connect" | "audio.disconnect" | "system.stats" | "files.list" | "files.open")
    }

    pub fn call(&mut self, name: &str, args: &str) -> Result<String, String> {
        match name {
            "apps.list" => {
                if let Some(a) = self.apps.lock().unwrap().as_ref() {
                    return Ok(serde_json::to_string(a).unwrap_or_default());
                }
                if !self.loading_apps {
                    self.loading_apps = true;
                    let slot = self.apps.clone();
                    std::thread::spawn(move || *slot.lock().unwrap() = Some(installed_apps()));
                }
                Err("loading".into())
            }
            "audio.graph" => {
                self.audio.refresh();
                Ok(self.audio.0.lock().unwrap().graph.to_json())
            }
            "audio.connect" => self.audio.change(args, true),
            "audio.disconnect" => self.audio.change(args, false),
            "system.stats" => Ok(self.stats.sample()),
            "files.list" | "files.open" => {
                let v: Value = serde_json::from_str(args).unwrap_or(Value::Null);
                let p = inside_home(v["path"].as_str().unwrap_or(""), &home())?;
                if name == "files.list" {
                    list_dir(&p)
                } else {
                    log::info!("[pages] opening a file with the default app");
                    std::process::Command::new("gio").arg("open").arg(&p).spawn().map_err(|e| e.to_string())?;
                    Ok(String::new())
                }
            }
            _ => Err(format!("unknown page call {name}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_files() {
        let a = parse_desktop("x.desktop", "[Desktop Entry]\nType=Application\nName=Calc\n[Desktop Action new]\nName=New\n").unwrap();
        assert_eq!(a.name, "Calc");
        assert!(parse_desktop("y.desktop", "[Desktop Entry]\nType=Application\nName=Y\nNoDisplay=true\n").is_none());
        assert!(parse_desktop("z.desktop", "[Desktop Entry]\nType=Link\nName=Z\n").is_none());
    }

    const DUMP: &str = r#"[
      {"id": 40, "type": "PipeWire:Interface:Node", "info": {"props": {"media.class": "Audio/Sink", "node.description": "Speakers"}}},
      {"id": 41, "type": "PipeWire:Interface:Node", "info": {"props": {"media.class": "Stream/Output/Audio", "application.name": "Player"}}},
      {"id": 42, "type": "PipeWire:Interface:Node", "info": {"props": {"media.class": "Video/Source", "node.name": "cam"}}},
      {"id": 50, "type": "PipeWire:Interface:Port", "info": {"props": {"node.id": 40, "port.direction": "in", "audio.channel": "FL"}}},
      {"id": 51, "type": "PipeWire:Interface:Port", "info": {"props": {"node.id": 40, "port.direction": "in", "audio.channel": "FR"}}},
      {"id": 52, "type": "PipeWire:Interface:Port", "info": {"props": {"node.id": 40, "port.direction": "out", "audio.channel": "FL", "port.monitor": true}}},
      {"id": 53, "type": "PipeWire:Interface:Port", "info": {"props": {"node.id": 41, "port.direction": "out", "audio.channel": "FL"}}},
      {"id": 54, "type": "PipeWire:Interface:Port", "info": {"props": {"node.id": 41, "port.direction": "out", "audio.channel": "FR"}}},
      {"id": 60, "type": "PipeWire:Interface:Link", "info": {"output-node-id": 41, "output-port-id": 53, "input-node-id": 40, "input-port-id": 50}}
    ]"#;

    #[test]
    fn pipewire_graph() {
        let g = parse_pw_dump(DUMP);
        assert_eq!(g.nodes.len(), 2, "video and empty nodes dropped");
        assert_eq!(g.links.len(), 1);
        let (sink, player) = (&g.nodes[0], &g.nodes[1]);
        assert!(sink.outs.is_empty(), "monitor ports ignored");
        assert_eq!(port_pairs(player, sink), vec![(53, 50), (54, 51)]);
        let mono = Node { id: 1, name: "mic".into(), class: "Audio/Source".into(), outs: vec![Port { id: 9, channel: "MONO".into() }], ins: vec![] };
        assert_eq!(port_pairs(&mono, sink), vec![(9, 50), (9, 51)]);
        let j: Value = serde_json::from_str(&g.to_json()).unwrap();
        assert_eq!(j["outputs"][0]["kind"], "app");
        assert_eq!(j["inputs"][0]["name"], "Speakers");
        assert_eq!(j["links"], json!([[41, 40]]));
    }

    #[test]
    fn proc_parsers() {
        assert_eq!(cpu_times("cpu  10 0 10 70 10 0 0 0 0 0\ncpu0 1 2"), Some((20, 100)));
        assert_eq!(memory("MemTotal: 1000 kB\nMemFree: 1 kB\nMemAvailable: 250 kB\n"), Some((750 * 1024, 1000 * 1024)));
    }

    #[test]
    fn files_stay_in_home() {
        let tmp = std::env::temp_dir();
        assert!(inside_home(tmp.to_str().unwrap(), Path::new("/nonexistent-home")).is_err());
        assert!(inside_home("/", &tmp).is_err());
        assert!(inside_home(tmp.to_str().unwrap(), &tmp).is_ok());
    }
}
