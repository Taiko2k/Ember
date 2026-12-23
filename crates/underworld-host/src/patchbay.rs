//! PipeWire graph, routing commands and the desktop and VR audio profiles.
//!
//! The desktop's state is noted at startup and put back on exit. While Underworld has something
//! changed, `$XDG_STATE_HOME/underworld/patchbay-recovery.json` holds the original values and what
//! Underworld set ([`Recovery`]); one found at startup is left from a crash, or from a device that was away at exit.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::panels::audio::{RunError, Runner, Slot};

// ---------------------------------------------------------------- audio graph

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Port {
    pub id: u32,
    pub channel: String,
    key: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Node {
    pub id: u32,
    pub name: String,
    key: String,
    active: bool,
    volume: Option<u16>,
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
#[cfg(test)]
fn parse_pw_dump(text: &str) -> Graph {
    let Ok(Value::Array(objects)) = serde_json::from_str::<Value>(text) else {
        return Graph::default();
    };
    graph_from_objects(&objects)
}

fn graph_from_objects(objs: &[Value]) -> Graph {
    let mut g = Graph::default();
    let id = |o: &Value| o["id"].as_u64().map(|v| v as u32);
    for o in objs {
        if o["type"] == "PipeWire:Interface:Node" {
            let p = &o["info"]["props"];
            let class = p["media.class"].as_str().unwrap_or_default();
            if !class.contains("Audio") {
                continue;
            }
            let name = p["node.description"]
                .as_str()
                .or(p["node.nick"].as_str())
                .or(p["application.name"].as_str())
                .or(p["node.name"].as_str())
                .unwrap_or("?");
            if let Some(nid) = id(o) {
                let info = &o["info"];
                let volume = info["params"]["Props"].as_array().into_iter().flatten().find_map(|p| {
                    let channels = p["channelVolumes"].as_array();
                    let v = channels
                        .and_then(|c| c.iter().filter_map(Value::as_f64).reduce(f64::max))
                        .or_else(|| p["volume"].as_f64())?;
                    Some((v.cbrt() * 100.0).round().clamp(0.0, 150.0) as u16)
                });
                let mut key = p["node.name"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("#{nid}"));
                if class.starts_with("Stream/") {
                    if let Some(role) = p["media.role"].as_str() {
                        key.push_str(&format!("/{role}"));
                    }
                    if let Some(media) = p["media.name"].as_str() {
                        key.push_str(&format!("/{media}"));
                    }
                }
                g.nodes.push(Node {
                    id: nid,
                    name: name.to_string(),
                    class: class.to_string(),
                    key,
                    active: info["state"].as_str() == Some("running"),
                    volume,
                    outs: Vec::new(),
                    ins: Vec::new(),
                });
            }
        }
    }
    let mut counts = BTreeMap::new();
    for node in &g.nodes {
        *counts.entry(node.key.clone()).or_insert(0) += 1;
    }
    for node in &mut g.nodes {
        if counts[&node.key] > 1 {
            node.key.push_str(&format!("#{}", node.id));
        }
    }
    for o in objs {
        if o["type"] == "PipeWire:Interface:Port" {
            let p = &o["info"]["props"];
            let (Some(pid), Some(nid)) = (id(o), p["node.id"].as_u64()) else {
                continue;
            };
            let Some(n) = g.nodes.iter_mut().find(|n| n.id == nid as u32) else {
                continue;
            };
            if p["port.monitor"].as_bool() == Some(true) {
                continue;
            }
            let channel = p["audio.channel"].as_str().unwrap_or("MONO").to_string();
            let key = p["port.name"].as_str().unwrap_or(&channel).to_string();
            let port = Port { id: pid, channel, key };
            match p["port.direction"].as_str() {
                Some("out") => n.outs.push(port),
                Some("in") => n.ins.push(port),
                _ => {}
            }
        } else if o["type"] == "PipeWire:Interface:Link" {
            let i = &o["info"];
            let f = |k: &str| i[k].as_u64().map(|v| v as u32);
            if let (Some(lid), Some(on), Some(op), Some(inn), Some(ip)) = (
                id(o),
                f("output-node-id"),
                f("output-port-id"),
                f("input-node-id"),
                f("input-port-id"),
            ) {
                g.links.push(Link {
                    id: lid,
                    out_node: on,
                    out_port: op,
                    in_node: inn,
                    in_port: ip,
                });
            }
        }
    }
    g.nodes.retain(|n| !n.outs.is_empty() || !n.ins.is_empty());
    g.links.retain(|l| {
        g.nodes
            .iter()
            .any(|n| n.id == l.out_node && n.outs.iter().any(|p| p.id == l.out_port))
            && g.nodes
                .iter()
                .any(|n| n.id == l.in_node && n.ins.iter().any(|p| p.id == l.in_port))
    });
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

#[cfg(test)]
mod tests {
    use super::*;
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
        let mono = Node {
            id: 1,
            name: "mic".into(),
            key: "mic".into(),
            active: true,
            volume: None,
            class: "Audio/Source".into(),
            outs: vec![Port {
                id: 9,
                channel: "MONO".into(),
                key: "mono".into(),
            }],
            ins: vec![],
        };
        assert_eq!(port_pairs(&mono, sink), vec![(9, 50), (9, 51)]);
        let j: Value = serde_json::from_str(&g.to_json(&Default::default(), "VR", &[], None)).unwrap();
        assert_eq!(j["nodes"][1]["kind"], "app");
        assert_eq!(j["nodes"][0]["name"], "Speakers");
        assert_eq!(j["links"], json!([[41, 40]]));
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
struct Endpoint {
    node: String,
    port: String,
}

type Route = (Endpoint, Endpoint);
type Defaults = [Option<String>; 2];

impl Graph {
    fn node(&self, id: u32) -> Option<&Node> {
        self.nodes.iter().find(|node| node.id == id)
    }

    fn endpoint(&self, node: u32, port: u32, output: bool) -> Option<Endpoint> {
        let node = self.node(node)?;
        let ports = if output { &node.outs } else { &node.ins };
        let port = ports.iter().find(|p| p.id == port)?;
        Some(Endpoint {
            node: node.key.clone(),
            port: port.key.clone(),
        })
    }

    fn port_id(&self, endpoint: &Endpoint, output: bool) -> Option<u32> {
        let mut matches = self
            .nodes
            .iter()
            .filter(|node| node.key == endpoint.node)
            .flat_map(|node| if output { &node.outs } else { &node.ins })
            .filter(|port| port.key == endpoint.port);
        let id = matches.next()?.id;
        matches.next().is_none().then_some(id)
    }

    fn route_map(&self) -> BTreeMap<Route, u32> {
        self.links
            .iter()
            .filter_map(|link| {
                Some((
                    (
                        self.endpoint(link.out_node, link.out_port, true)?,
                        self.endpoint(link.in_node, link.in_port, false)?,
                    ),
                    link.id,
                ))
            })
            .collect()
    }

    fn to_json(&self, defaults: &Defaults, active_profile: &str, profiles: &[String], error: Option<&str>) -> String {
        let nodes: Vec<_> = self
            .nodes
            .iter()
            .map(|n| {
                let kind = match n.class.as_str() {
                    c if c.starts_with("Audio/Sink") => "speaker",
                    c if c.starts_with("Audio/Source") => "mic",
                    c if c.starts_with("Stream/Output") => "app",
                    c if c.starts_with("Stream/Input") => "recorder",
                    _ => "other",
                };
                json!({
                    "id": n.id, "name": n.name, "key": n.key, "kind": kind, "volume": n.volume,
                    "ins": n.ins.len(), "outs": n.outs.len(),
                    "active": n.active || defaults.iter().flatten().any(|key| key == &n.key)
                        || self.links.iter().any(|link| link.out_node == n.id || link.in_node == n.id),
                })
            })
            .collect();
        let default_ids = defaults.each_ref().map(|key| {
            let key = key.as_ref()?;
            Some(self.nodes.iter().find(|n| &n.key == key)?.id)
        });
        let links: BTreeSet<_> = self.links.iter().map(|l| (l.out_node, l.in_node)).collect();
        json!({"nodes": nodes, "links": links, "defaults": default_ids, "profile": active_profile, "profiles": profiles, "error": error}).to_string()
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Profile {
    routes: Vec<(Route, bool)>,
    defaults: Defaults,
    volumes: BTreeMap<String, u16>,
}

#[derive(Deserialize, Serialize)]
#[serde(default)]
struct Profiles {
    selected: String,
    saved: BTreeMap<String, Profile>,
}

impl Default for Profiles {
    fn default() -> Self {
        Self {
            selected: "VR".into(),
            saved: BTreeMap::from([("VR".into(), Profile::default())]),
        }
    }
}

/// One value Underworld changed: the desktop's own, and what Underworld made it.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
struct Change<T> {
    original: T,
    set: T,
}

/// What Underworld has changed and not yet put back. Written before each change is made.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
struct Recovery {
    defaults: [Option<Change<String>>; 2],
    volumes: BTreeMap<String, Change<u16>>,
    /// Whether each route was, and is now, connected.
    routes: Vec<(Route, Change<bool>)>,
}

impl Recovery {
    fn is_empty(&self) -> bool {
        self.defaults.iter().all(Option::is_none) && self.volumes.is_empty() && self.routes.is_empty()
    }

    /// Takes over a default the settings page's recovery could not restore (`slot`).
    fn adopt(&mut self, kind: usize, slot: &Slot) {
        let (Some(noted), Some(set)) = (&slot.noted, &slot.set) else { return };
        match &mut self.defaults[kind] {
            // The settings page had replaced the patch bay's own choice.
            Some(change) if change.set == *noted => change.set = set.clone(),
            Some(_) => {}
            none => {
                *none = Some(Change {
                    original: noted.clone(),
                    set: set.clone(),
                })
            }
        }
    }
}

/// `pactl` with the time limit of [`command`], for recovery on the startup path.
struct TimedPactl;

impl Runner for TimedPactl {
    fn run(&mut self, args: &[&str]) -> Result<String, RunError> {
        command("pactl", args).map_err(RunError::Failed)
    }
}

#[derive(Default)]
struct Backend {
    demo: Option<(Graph, Defaults)>,
}

impl Backend {
    fn dump(&self) -> Result<Graph, String> {
        if let Some((graph, _)) = &self.demo {
            return Ok(graph.clone());
        }
        let raw = command("pw-dump", &[])?;
        let value: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        let objects = value.as_array().ok_or("PipeWire returned an invalid graph")?;
        Ok(graph_from_objects(objects))
    }

    fn defaults(&self) -> Defaults {
        if let Some((_, defaults)) = &self.demo {
            return defaults.clone();
        }
        ["get-default-sink", "get-default-source"].map(|method| {
            command("pactl", &[method])
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
    }

    fn set_default(&mut self, kind: usize, key: &str) -> Result<(), String> {
        if let Some((graph, defaults)) = &mut self.demo {
            if !graph.nodes.iter().any(|n| n.key == key) {
                return Err("No such entity".into());
            }
            defaults[kind] = Some(key.to_string());
        } else {
            command("pactl", &[["set-default-sink", "set-default-source"][kind], key])?;
        }
        Ok(())
    }

    fn volume(&mut self, node: u32, volume: u16) -> Result<(), String> {
        if let Some((graph, _)) = &mut self.demo {
            if let Some(n) = graph.nodes.iter_mut().find(|n| n.id == node) {
                n.volume = Some(volume);
            }
        } else {
            command("wpctl", &["set-volume", &node.to_string(), &format!("{volume}%")])?;
        }
        Ok(())
    }

    fn connect(&mut self, graph: &Graph, route: &Route) -> Result<(), String> {
        let Some(out) = graph.port_id(&route.0, true) else {
            return Ok(());
        };
        let Some(inp) = graph.port_id(&route.1, false) else {
            return Ok(());
        };
        if let Some((graph, _)) = &mut self.demo {
            let out_node = graph.nodes.iter().find(|n| n.outs.iter().any(|p| p.id == out)).unwrap().id;
            let in_node = graph.nodes.iter().find(|n| n.ins.iter().any(|p| p.id == inp)).unwrap().id;
            let id = graph.links.iter().map(|l| l.id).max().unwrap_or(1000) + 1;
            graph.links.push(Link {
                id,
                out_node,
                in_node,
                out_port: out,
                in_port: inp,
            });
        } else {
            command("pw-link", &["-L", &out.to_string(), &inp.to_string()])?;
        }
        Ok(())
    }

    fn disconnect(&mut self, id: u32) -> Result<(), String> {
        if let Some((graph, _)) = &mut self.demo {
            graph.links.retain(|link| link.id != id);
        } else {
            command("pw-link", &["-d", &id.to_string()])?;
        }
        Ok(())
    }
}

fn command(program: &str, args: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new("timeout")
        .args(["2s", program])
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if !output.status.success() {
        return Err(format!("{program}: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    String::from_utf8(output.stdout).map_err(|e| e.to_string())
}

fn write_private(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        serde_json::to_writer(&mut file, value)?;
        file.flush()?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

fn user_file(variable: &str, fallback: &str, file: &str) -> Option<PathBuf> {
    let base = std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(fallback)))?;
    Some(base.join("underworld").join(file))
}

enum Request {
    Refresh,
    Profile(String),
    AddProfile,
    Route(u32, u32, bool),
    Default(usize, u32),
    Volume(u32, u16),
    Shutdown(mpsc::Sender<()>),
}

struct Session {
    backend: Backend,
    desktop: Option<(Graph, Defaults)>,
    config: Option<PathBuf>,
    recovery_file: Option<PathBuf>,
    recovery: Recovery,
    /// A crashed session's changes, until the desktop's state can be read.
    crashed: Option<Recovery>,
    profiles: Profiles,
    activated: bool,
    pending_profile: Profile,
    routes_to_restore: BTreeMap<Route, bool>,
    volumes_to_restore: BTreeMap<String, u16>,
    changed_defaults: BTreeSet<usize>,
    last_graph: Graph,
    defaults: Defaults,
}

impl Session {
    fn new(simulated: bool) -> Self {
        let backend = Backend {
            demo: simulated.then(demo),
        };
        if simulated {
            return Self::open(backend, None, None, None);
        }
        Self::open(
            backend,
            user_file("XDG_CONFIG_HOME", ".config", "patchbay-profiles.json"),
            user_file("XDG_STATE_HOME", ".local/state", "patchbay-recovery.json"),
            // The settings page's changes go first: each notes what it replaced, down to the
            // default the patch bay had set.
            crate::panels::audio::recover_session(TimedPactl, crate::panels::audio::session_file_path()),
        )
    }

    /// `settings`: what the settings page's crash recovery could not restore, if it ran.
    fn open(backend: Backend, config: Option<PathBuf>, recovery_file: Option<PathBuf>, settings: Option<[Slot; 2]>) -> Self {
        let mut crashed = recovery_file
            .as_ref()
            .and_then(|path| Some((path, std::fs::read(path).ok()?)))
            .and_then(|(path, bytes)| {
                serde_json::from_slice::<Recovery>(&bytes)
                    .map_err(|e| log::warn!("[patchbay] ignoring an unreadable {}: {e}", path.display()))
                    .ok()
            });
        if let Some(slots) = &settings {
            let crashed = crashed.get_or_insert_default();
            for (kind, slot) in slots.iter().enumerate() {
                crashed.adopt(kind, slot);
            }
        }
        let mut profiles: Profiles = config
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        profiles.saved.entry("VR".into()).or_default();
        if profiles.selected != "Desktop" && !profiles.saved.contains_key(&profiles.selected) {
            profiles.selected = "VR".into();
        }
        let mut session = Self {
            backend,
            desktop: None,
            config,
            recovery_file,
            recovery: Recovery::default(),
            crashed,
            profiles,
            last_graph: Graph::default(),
            defaults: Defaults::default(),
            activated: false,
            pending_profile: Profile::default(),
            routes_to_restore: BTreeMap::new(),
            volumes_to_restore: BTreeMap::new(),
            changed_defaults: BTreeSet::new(),
        };
        if let Err(e) = session.refresh() {
            log::warn!("[patchbay] cannot read the graph at startup: {e}");
        }
        session
    }

    /// Undoes what a crashed session left changed, where it is still as Underworld set it. What
    /// cannot be undone yet (a missing device) is carried over to this session's exit.
    fn recover(&mut self, crashed: Recovery) -> Result<(), String> {
        log::info!("[patchbay] undoing audio changes an earlier session left behind");
        for (kind, change) in crashed.defaults.into_iter().enumerate() {
            let Some(change) = change else { continue };
            let current = self.defaults[kind].as_ref();
            let set_is_gone = !self.last_graph.nodes.iter().any(|n| n.key == change.set);
            let undo = match current {
                None => false,
                Some(now) if *now == change.set => true,
                // Only standing in while Underworld's device is unplugged: choose it for good.
                Some(now) if *now == change.original && set_is_gone => true,
                Some(_) => continue, // chosen since the crash
            };
            if undo {
                match self.backend.set_default(kind, &change.original) {
                    Ok(()) => continue,
                    Err(e) => log::warn!("[patchbay] recovering a desktop default: {e}"),
                }
            }
            self.recovery.defaults[kind] = Some(change);
        }
        for (key, change) in crashed.volumes {
            let node = self.last_graph.nodes.iter().find(|n| n.key == key);
            let failed = match node {
                Some(node) if node.volume.is_some_and(|v| v.abs_diff(change.set) <= 1) => {
                    self.backend.volume(node.id, change.original).is_err()
                }
                Some(_) => false,
                // Keys with an object id in them mean nothing after PipeWire restarts.
                None => !key.contains('#'),
            };
            if failed {
                self.volumes_to_restore.insert(key.clone(), change.original);
                self.recovery.volumes.insert(key, change);
            }
        }
        // Setting a default moves streams, so look at the links afterwards.
        self.settle();
        self.last_graph = self.backend.dump()?;
        let links = self.last_graph.route_map();
        for (route, change) in crashed.routes {
            let link = links.get(&route);
            if link.is_some() != change.set || change.set == change.original {
                continue;
            }
            // `connect` does nothing when an end no longer exists.
            let result = match link {
                Some(&link) => self.backend.disconnect(link),
                None => self.backend.connect(&self.last_graph, &route),
            };
            if let Err(e) = result {
                log::warn!("[patchbay] recovering a desktop connection: {e}");
                self.routes_to_restore.insert(route.clone(), change.original);
                self.recovery.routes.push((route, change));
            }
        }
        Ok(())
    }

    /// Gives the session manager time to move streams to a new default.
    fn settle(&self) {
        if self.backend.demo.is_none() {
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// Notes the desktop's own state, after undoing a crashed session's changes.
    fn note_desktop(&mut self) -> Result<(), String> {
        if let Some(crashed) = self.crashed.take() {
            if let Err(e) = self.recover(crashed.clone()) {
                self.crashed = Some(crashed);
                self.recovery = Recovery::default();
                return Err(e);
            }
            self.last_graph = self.backend.dump()?;
            self.defaults = self.backend.defaults();
            self.save_recovery();
        }
        let mut defaults = self.defaults.clone();
        for (default, change) in defaults.iter_mut().zip(&self.recovery.defaults) {
            if let Some(change) = change {
                *default = Some(change.original.clone());
            }
        }
        self.desktop = Some((self.last_graph.clone(), defaults));
        Ok(())
    }

    /// The recovery file exists exactly while something is left to put back.
    fn save_recovery(&self) {
        let Some(path) = &self.recovery_file else { return };
        let result = if self.recovery.is_empty() {
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        } else {
            write_private(path, &self.recovery)
        };
        if let Err(e) = result {
            log::warn!("[patchbay] saving the recovery file: {e}");
        }
    }

    /// Records a change on disk, makes it, and forgets it again if it failed.
    fn recorded(
        &mut self,
        record: impl FnOnce(&mut Recovery),
        change: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        let before = self.recovery.clone();
        record(&mut self.recovery);
        let recorded = self.recovery != before;
        if recorded {
            self.save_recovery();
        }
        let result = change(self);
        if result.is_err() && recorded {
            self.recovery = before;
            self.save_recovery();
        }
        result
    }

    fn refresh(&mut self) -> Result<(), String> {
        let graph = self.backend.dump()?;
        self.defaults = self.backend.defaults();
        if self.desktop.is_none() {
            self.last_graph = graph;
            return self.note_desktop();
        }
        if self.activated
            && let Some(profile) = self.profiles.saved.get(&self.profiles.selected)
        {
            for (route, desired) in &profile.routes {
                let resolve = |g: &Graph| Some((g.port_id(&route.0, true)?, g.port_id(&route.1, false)?));
                let ports = resolve(&graph);
                if ports.is_some()
                    && ports != resolve(&self.last_graph)
                    && !self.pending_profile.routes.iter().any(|(pending, _)| pending == route)
                {
                    self.pending_profile.routes.push((route.clone(), *desired));
                }
            }
        }
        self.last_graph = graph;
        Ok(())
    }

    fn route(&mut self, route: Route, connected: bool) -> Result<(), String> {
        let current = self.last_graph.route_map().get(&route).copied();
        if current.is_some() == connected {
            return Ok(());
        }
        if self.last_graph.port_id(&route.0, true).is_none() || self.last_graph.port_id(&route.1, false).is_none() {
            return Ok(());
        }
        let baseline = self.desktop.as_ref().map_or(current.is_some(), |(graph, _)| {
            if graph.port_id(&route.0, true).is_some() && graph.port_id(&route.1, false).is_some() {
                graph.route_map().contains_key(&route)
            } else {
                current.is_some()
            }
        });
        self.routes_to_restore.entry(route.clone()).or_insert(baseline);
        let original = self.routes_to_restore[&route];
        self.recorded(
            |recovery| {
                recovery.routes.retain(|(old, _)| *old != route);
                if original != connected {
                    recovery.routes.push((route.clone(), Change { original, set: connected }));
                }
            },
            |session| match current {
                Some(link) => session.backend.disconnect(link),
                None => session.backend.connect(&session.last_graph, &route),
            },
        )
    }

    fn set_default(&mut self, kind: usize, key: &str) -> Result<(), String> {
        if self.defaults[kind].as_deref() == Some(key) {
            return Ok(());
        }
        let before = self.last_graph.route_map();
        let original = self.desktop.as_ref().and_then(|(_, defaults)| defaults[kind].clone());
        self.recorded(
            |recovery| {
                recovery.defaults[kind] = original.filter(|original| original != key).map(|original| Change {
                    original,
                    set: key.to_string(),
                });
            },
            |session| session.backend.set_default(kind, key),
        )?;
        self.changed_defaults.insert(kind);
        self.refresh()?;
        let after = self.last_graph.route_map();
        // WirePlumber may move streams when a default device changes.
        for route in before.keys().chain(after.keys()) {
            if before.contains_key(route) != after.contains_key(route) {
                self.routes_to_restore
                    .entry(route.clone())
                    .or_insert_with(|| before.contains_key(route));
            }
        }
        Ok(())
    }

    fn set_volume(&mut self, key: &str, value: u16) -> Result<(), String> {
        let Some(node) = self.last_graph.nodes.iter().find(|n| n.key == key) else {
            return Ok(());
        };
        let id = node.id;
        if let Some(volume) = node.volume {
            self.volumes_to_restore.entry(key.to_string()).or_insert(volume);
        }
        let original = self.volumes_to_restore.get(key).copied();
        self.recorded(
            |recovery| {
                if let Some(original) = original {
                    recovery.volumes.insert(key.to_string(), Change { original, set: value });
                }
            },
            |session| session.backend.volume(id, value),
        )
    }

    fn restore(&mut self) {
        if self.desktop.is_none() {
            return;
        }
        if let Err(error) = self.refresh() {
            log::warn!("[patchbay] cannot read the graph for desktop restoration: {error}");
            return;
        }
        let defaults = self
            .desktop
            .as_ref()
            .map(|(_, defaults)| defaults.clone())
            .unwrap_or_default();
        let changed_defaults = std::mem::take(&mut self.changed_defaults);
        for (kind, key) in defaults.iter().enumerate() {
            if let Some(key) = key
                && self.defaults[kind].as_ref() != Some(key)
                && let Err(e) = self.backend.set_default(kind, key)
            {
                log::warn!("[patchbay] restoring desktop default: {e}");
                continue;
            }
            self.recovery.defaults[kind] = None;
        }
        if !changed_defaults.is_empty() || self.defaults != defaults {
            let _ = self.refresh();
        }
        let mut routes = std::mem::take(&mut self.routes_to_restore);
        let current = self.last_graph.route_map();
        if let Some((desktop, _)) = &self.desktop {
            let original = desktop.route_map();
            for route in original.keys() {
                routes.insert(route.clone(), true);
            }
            // Nodes that appeared after startup can keep the session manager's links. Restore
            // the original topology between ports that were present in the desktop snapshot.
            for route in current.keys() {
                if desktop.port_id(&route.0, true).is_some() && desktop.port_id(&route.1, false).is_some() {
                    routes.insert(route.clone(), original.contains_key(route));
                }
            }
        }
        for (route, connected) in routes {
            let result = match (current.get(&route), connected) {
                (Some(&link), false) => self.backend.disconnect(link),
                (None, true) => self.backend.connect(&self.last_graph, &route),
                _ => Ok(()),
            };
            if let Err(e) = result {
                self.routes_to_restore.insert(route, connected);
                log::warn!("[patchbay] restoring desktop connection: {e}");
            }
        }
        for (key, volume) in std::mem::take(&mut self.volumes_to_restore) {
            if let Some(node) = self.last_graph.nodes.iter().find(|node| node.key == key) {
                if let Err(e) = self.backend.volume(node.id, volume) {
                    self.volumes_to_restore.insert(key, volume);
                    log::warn!("[patchbay] restoring desktop volume: {e}");
                }
            } else if !key.contains('#') {
                self.volumes_to_restore.insert(key, volume); // unplugged or closed for now
            }
        }
        // Whatever is still to be restored stays on disk for the next start.
        self.recovery.volumes.retain(|key, _| self.volumes_to_restore.contains_key(key));
        self.recovery.routes.retain(|(route, _)| self.routes_to_restore.contains_key(route));
        self.save_recovery();
    }

    fn apply_profile(&mut self) -> Result<(), String> {
        self.pending_profile = self.profiles.saved.get(&self.profiles.selected).cloned().unwrap_or_default();
        self.apply_pending()
    }

    fn waiting_for_nodes(&self) -> bool {
        self.pending_profile.defaults.iter().any(Option::is_some)
            || !self.pending_profile.routes.is_empty()
            || !self.pending_profile.volumes.is_empty()
    }

    fn apply_pending(&mut self) -> Result<(), String> {
        let queued = std::mem::take(&mut self.pending_profile);
        let mut error = None;
        for (kind, key) in queued.defaults.into_iter().enumerate() {
            let Some(key) = key else { continue };
            if self.last_graph.nodes.iter().any(|n| n.key == key) {
                if let Err(e) = self.set_default(kind, &key) {
                    error = Some(e);
                }
            } else {
                self.pending_profile.defaults[kind] = Some(key);
            }
        }
        for (route, connected) in queued.routes {
            if self.last_graph.port_id(&route.0, true).is_some() && self.last_graph.port_id(&route.1, false).is_some() {
                if let Err(e) = self.route(route, connected) {
                    error = Some(e);
                }
            } else {
                self.pending_profile.routes.push((route, connected));
            }
        }
        for (key, value) in queued.volumes {
            if self.last_graph.nodes.iter().any(|n| n.key == key) {
                if let Err(e) = self.set_volume(&key, value) {
                    error = Some(e);
                }
            } else {
                self.pending_profile.volumes.insert(key, value);
            }
        }
        error.map_or(Ok(()), Err)
    }

    fn run(&mut self, request: Request) -> Result<(), String> {
        self.refresh()?;
        match request {
            Request::Refresh => {
                if !self.activated {
                    self.activated = true;
                    self.apply_profile()?;
                    self.refresh()?;
                } else if self.waiting_for_nodes() {
                    self.apply_pending()?;
                    self.refresh()?;
                }
                return Ok(());
            }
            Request::Profile(name) => {
                if name != "Desktop" && !self.profiles.saved.contains_key(&name) {
                    return Err("Unknown audio profile".into());
                }
                if self.profiles.selected != name {
                    self.restore();
                    self.refresh()?;
                    self.profiles.selected = name;
                    self.activated = true;
                    self.save()?;
                    self.apply_profile()?;
                }
                return self.refresh();
            }
            Request::AddProfile => {
                let index = (1..)
                    .find(|i| !self.profiles.saved.contains_key(&format!("Profile {i}")))
                    .unwrap();
                let name = format!("Profile {index}");
                let source = self.profiles.saved.get(&self.profiles.selected).cloned().unwrap_or_default();
                self.profiles.saved.insert(name.clone(), source);
                self.profiles.selected = name;
                self.activated = true;
                return self.save();
            }
            Request::Shutdown(_) => unreachable!(),
            _ if self.profiles.selected == "Desktop" => return Err("Choose a saved profile to edit routing".into()),
            Request::Route(out, inp, connect) => {
                if out == inp {
                    return Err("Choose a different input node".into());
                }
                let output = self.last_graph.node(out).ok_or("Output is no longer available")?;
                let input = self.last_graph.node(inp).ok_or("Input is no longer available")?;
                let pairs = if connect {
                    port_pairs(output, input)
                } else {
                    self.last_graph
                        .links
                        .iter()
                        .filter(|l| l.out_node == out && l.in_node == inp)
                        .map(|l| (l.out_port, l.in_port))
                        .collect()
                };
                let routes: Vec<_> = pairs
                    .into_iter()
                    .filter_map(|(a, b)| {
                        Some((
                            self.last_graph.endpoint(out, a, true)?,
                            self.last_graph.endpoint(inp, b, false)?,
                        ))
                    })
                    .collect();
                if routes.is_empty() {
                    return Err("No matching audio ports".into());
                }
                // Save successfully changed channels even if another channel fails.
                let mut error = None;
                for route in routes {
                    match self.route(route.clone(), connect) {
                        Ok(()) => {
                            let profile = self.profiles.saved.get_mut(&self.profiles.selected).unwrap();
                            profile.routes.retain(|(old, _)| old != &route);
                            profile.routes.push((route, connect));
                        }
                        Err(e) => error = Some(e),
                    }
                }
                self.save()?;
                self.refresh()?;
                return error.map_or(Ok(()), Err);
            }
            Request::Default(kind, id) => {
                let node = self.last_graph.node(id).ok_or("Device is no longer available")?;
                if !node.class.starts_with(["Audio/Sink", "Audio/Source"][kind]) {
                    return Err("Choose a compatible default device".into());
                }
                let key = node.key.clone();
                self.set_default(kind, &key)?;
                self.profiles.saved.get_mut(&self.profiles.selected).unwrap().defaults[kind] = Some(key);
            }
            Request::Volume(id, value) => {
                let key = self.last_graph.node(id).ok_or("Node is no longer available")?.key.clone();
                self.set_volume(&key, value)?;
                self.profiles
                    .saved
                    .get_mut(&self.profiles.selected)
                    .unwrap()
                    .volumes
                    .insert(key, value);
            }
        }
        self.save()?;
        self.refresh()
    }

    fn json(&self, error: Option<&str>) -> String {
        let profiles: Vec<_> = ["VR", "Desktop"]
            .into_iter()
            .map(str::to_string)
            .chain(self.profiles.saved.keys().filter(|key| key.as_str() != "VR").cloned())
            .collect();
        self.last_graph
            .to_json(&self.defaults, &self.profiles.selected, &profiles, error)
    }

    fn save(&self) -> Result<(), String> {
        self.config
            .as_ref()
            .map_or(Ok(()), |path| write_private(path, &self.profiles).map_err(|e| e.to_string()))
    }
}

struct Published {
    graph: String,
    polling: bool,
}

#[derive(Default)]
pub struct Audio {
    worker: Option<mpsc::Sender<Request>>,
    output: Option<Arc<Mutex<Published>>>,
    pub starts_on_desktop: bool,
}

impl Audio {
    pub fn start(simulated: bool) -> Self {
        // Take this snapshot before the separate audio preference worker sets any defaults.
        let mut session = Session::new(simulated);
        let starts_on_desktop = session.profiles.selected == "Desktop";
        let output = Arc::new(Mutex::new(Published {
            graph: session.json(None),
            polling: false,
        }));
        let (worker, requests) = mpsc::channel();
        let publish = output.clone();
        std::thread::spawn(move || {
            let mut last_error = None;
            loop {
                let has_saved_links = session
                    .profiles
                    .saved
                    .get(&session.profiles.selected)
                    .is_some_and(|profile| !profile.routes.is_empty());
                let request = if session.waiting_for_nodes() || (session.activated && has_saved_links) {
                    match requests.recv_timeout(Duration::from_secs(2)) {
                        Ok(request) => request,
                        Err(mpsc::RecvTimeoutError::Timeout) => Request::Refresh,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    let Ok(request) = requests.recv() else { break };
                    request
                };
                if let Request::Shutdown(done) = request {
                    session.restore();
                    let _ = done.send(());
                    return;
                }
                let refresh = matches!(request, Request::Refresh);
                match session.run(request) {
                    Ok(()) if !refresh => last_error = None,
                    Err(error) => last_error = Some(error),
                    _ => {}
                }
                let mut publish = publish.lock().unwrap();
                publish.graph = session.json(last_error.as_deref());
                if refresh {
                    publish.polling = false;
                }
            }
            session.restore();
        });
        Self {
            worker: Some(worker),
            output: Some(output),
            starts_on_desktop,
        }
    }

    pub fn activate_profile(&self) {
        if let Some(worker) = &self.worker {
            let _ = worker.send(Request::Refresh);
        }
    }

    pub fn handles(name: &str) -> bool {
        matches!(
            name,
            "audio.graph"
                | "audio.profile"
                | "audio.add_profile"
                | "audio.connect"
                | "audio.disconnect"
                | "audio.default"
                | "audio.node_volume"
        )
    }

    pub fn call(&self, name: &str, args: &str) -> Result<String, String> {
        let worker = self.worker.as_ref().ok_or("Audio routing unavailable")?;
        if name == "audio.graph" {
            let mut output = self.output.as_ref().unwrap().lock().unwrap();
            if !output.polling {
                worker.send(Request::Refresh).map_err(|e| e.to_string())?;
                output.polling = true;
            }
            return Ok(output.graph.clone());
        }
        let args: Value = serde_json::from_str(args).map_err(|e| e.to_string())?;
        let id = |key: &str| {
            args[key]
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| format!("Invalid {key}"))
        };
        let request = match name {
            "audio.profile" => Request::Profile(args["name"].as_str().ok_or("Invalid profile")?.to_string()),
            "audio.add_profile" => Request::AddProfile,
            "audio.connect" | "audio.disconnect" => Request::Route(id("out")?, id("in")?, name == "audio.connect"),
            "audio.default" => Request::Default(
                usize::from(args["input"].as_bool().ok_or("Invalid default device kind")?),
                id("id")?,
            ),
            "audio.node_volume" => Request::Volume(id("id")?, id("volume")?.min(100) as u16),
            _ => return Err("Unknown audio request".into()),
        };
        worker.send(request).map_err(|e| e.to_string())?;
        Ok(String::new())
    }

    pub fn shutdown(&mut self) {
        if let Some(worker) = self.worker.take() {
            let (done, wait) = mpsc::channel();
            if worker.send(Request::Shutdown(done)).is_ok() && wait.recv_timeout(Duration::from_secs(8)).is_err() {
                log::warn!("[patchbay] desktop restoration did not finish before exit");
            }
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn demo() -> (Graph, Defaults) {
    let mut nodes = vec![];
    for (id, name, class, inputs, outputs, mono, volume) in [
        (1, "Firefox", "Stream/Output/Audio", false, true, false, 80),
        (2, "Spotify", "Stream/Output/Audio", false, true, false, 65),
        (3, "Headset mic", "Audio/Source", false, true, true, 90),
        (4, "Equalizer", "Audio/Filter", true, true, false, 100),
        (5, "Headset", "Audio/Sink", true, false, false, 72),
        (6, "Desktop speakers", "Audio/Sink", true, false, false, 50),
        (7, "Voice chat", "Stream/Input/Audio", true, false, true, 85),
        (8, "USB microphone", "Audio/Source", false, true, true, 75),
        (9, "HDMI display", "Audio/Sink", true, false, false, 50),
    ] {
        let ports = |dir| {
            let channels = if mono { &["MONO"][..] } else { &["FL", "FR"][..] };
            channels
                .iter()
                .enumerate()
                .map(|(i, channel)| Port {
                    id: id * 10 + dir + i as u32,
                    channel: (*channel).into(),
                    key: (*channel).into(),
                })
                .collect()
        };
        nodes.push(Node {
            id,
            name: name.into(),
            key: name.into(),
            class: class.into(),
            active: id <= 7,
            volume: Some(volume),
            ins: if inputs { ports(0) } else { vec![] },
            outs: if outputs { ports(2) } else { vec![] },
        });
    }
    let mut links = Vec::new();
    for (out_node, in_node) in [(1, 4), (4, 5), (2, 6), (3, 7)] {
        for (out_port, in_port) in port_pairs(&nodes[out_node as usize - 1], &nodes[in_node as usize - 1]) {
            links.push(Link {
                id: 1000 + links.len() as u32,
                out_node,
                out_port,
                in_node,
                in_port,
            });
        }
    }
    (Graph { nodes, links }, [Some("Headset".into()), Some("Headset mic".into())])
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    fn linked(g: &Graph, from: u32, to: u32) -> bool {
        g.links.iter().any(|l| l.out_node == from && l.in_node == to)
    }

    #[test]
    fn profile_round_trip_switches_live_routes_and_restores_startup_desktop() {
        let mut session = Session::new(true);
        session.run(Request::Refresh).unwrap();
        session.run(Request::Route(1, 6, true)).unwrap();
        assert!(linked(&session.last_graph, 1, 4));
        assert!(linked(&session.last_graph, 1, 6), "the source can feed multiple targets");
        session.run(Request::Default(0, 6)).unwrap();
        session.run(Request::AddProfile).unwrap();
        assert_eq!(session.profiles.selected, "Profile 1");
        session.run(Request::Route(1, 6, false)).unwrap();
        session.run(Request::Profile("VR".into())).unwrap();
        assert!(linked(&session.last_graph, 1, 6));
        session.run(Request::Profile("Desktop".into())).unwrap();
        assert!(!linked(&session.last_graph, 1, 6));
        assert_eq!(session.defaults[0].as_deref(), Some("Headset"));
        session.run(Request::Profile("Profile 1".into())).unwrap();
        assert!(!linked(&session.last_graph, 1, 6));
        assert_eq!(session.defaults[0].as_deref(), Some("Desktop speakers"));
        let saved = serde_json::to_string(&session.profiles).unwrap();
        session.restore();
        session.refresh().unwrap();
        assert_eq!(session.defaults[0].as_deref(), Some("Headset"));

        let mut next = Session::new(true);
        next.profiles = serde_json::from_str(&saved).unwrap();
        next.run(Request::Refresh).unwrap();
        assert_eq!(next.profiles.selected, "Profile 1");
        assert_eq!(next.defaults[0].as_deref(), Some("Desktop speakers"));
        next.run(Request::Profile("Desktop".into())).unwrap();

        let mut desktop_last = Session::new(true);
        desktop_last.profiles = next.profiles;
        desktop_last.run(Request::Refresh).unwrap();
        assert_eq!(desktop_last.defaults[0].as_deref(), Some("Headset"));
        assert!(desktop_last.routes_to_restore.is_empty());
    }

    #[test]
    fn saved_link_waits_for_a_new_node_and_restores_it_when_available() {
        let mut session = Session::new(true);
        session.run(Request::Route(1, 6, true)).unwrap();
        let saved = session.profiles;
        let mut next = Session::new(true);
        next.profiles = saved;
        let graph = &mut next.backend.demo.as_mut().unwrap().0;
        let source = graph.nodes.remove(0);
        graph.links.retain(|link| link.out_node != 1);
        next.desktop = Some((graph.clone(), next.defaults.clone()));
        next.run(Request::Refresh).unwrap();
        assert!(next.waiting_for_nodes());
        next.backend.demo.as_mut().unwrap().0.nodes.push(source);
        next.run(Request::Refresh).unwrap();
        assert!(linked(&next.last_graph, 1, 6));
        assert!(!next.waiting_for_nodes());
        next.restore();
        next.refresh().unwrap();
        assert!(!linked(&next.last_graph, 1, 6));
    }

    struct Files(PathBuf);

    impl Files {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("underworld-patchbay-test-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }
        fn recovery(&self) -> PathBuf {
            self.0.join("patchbay-recovery.json")
        }
        /// Starts a session on `backend` as it was left.
        fn open(&self, backend: Backend) -> Session {
            Session::open(backend, None, Some(self.recovery()), None)
        }
        fn first(&self) -> Session {
            self.open(Backend { demo: Some(demo()) })
        }
    }

    impl Drop for Files {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn volume(g: &Graph, key: &str) -> Option<u16> {
        g.nodes.iter().find(|n| n.key == key)?.volume
    }

    fn remove_node(backend: &mut Backend, key: &str) -> Node {
        let graph = &mut backend.demo.as_mut().unwrap().0;
        let i = graph.nodes.iter().position(|n| n.key == key).unwrap();
        let node = graph.nodes.remove(i);
        graph.links.retain(|l| l.out_node != node.id && l.in_node != node.id);
        node
    }

    #[test]
    fn a_clean_exit_leaves_no_recovery_file() {
        let files = Files::new("clean");
        let mut session = files.first();
        assert!(!files.recovery().exists());
        session.run(Request::Default(0, 6)).unwrap();
        session.run(Request::Volume(1, 30)).unwrap();
        session.run(Request::Route(1, 6, true)).unwrap();
        assert!(files.recovery().exists());
        session.restore();
        assert!(!files.recovery().exists());
    }

    #[test]
    fn the_start_after_a_crash_restores_the_desktop_first() {
        let files = Files::new("crash");
        let mut session = files.first();
        session.run(Request::Default(0, 9)).unwrap();
        session.run(Request::Default(0, 6)).unwrap();
        session.run(Request::Volume(1, 30)).unwrap();
        session.run(Request::Route(1, 6, true)).unwrap();
        session.run(Request::Route(2, 6, false)).unwrap();
        // The process dies here: no restore.
        let mut next = files.open(session.backend);
        let (graph, defaults) = next.desktop.as_ref().unwrap();
        assert_eq!(defaults[0].as_deref(), Some("Headset"));
        assert_eq!(next.defaults[0].as_deref(), Some("Headset"));
        assert_eq!(volume(graph, "Firefox"), Some(80));
        assert!(!linked(graph, 1, 6) && linked(graph, 2, 6));
        assert!(!files.recovery().exists());
        // The new session's own changes end at the same desktop.
        next.run(Request::Default(0, 6)).unwrap();
        next.restore();
        next.refresh().unwrap();
        assert_eq!(next.defaults[0].as_deref(), Some("Headset"));
    }

    #[test]
    fn choices_made_after_the_crash_stand() {
        let files = Files::new("since");
        let mut session = files.first();
        session.run(Request::Default(0, 6)).unwrap();
        session.run(Request::Volume(1, 30)).unwrap();
        let mut backend = session.backend;
        backend.set_default(0, "HDMI display").unwrap();
        backend.volume(1, 55).unwrap();
        let next = files.open(backend);
        let (graph, defaults) = next.desktop.as_ref().unwrap();
        assert_eq!(defaults[0].as_deref(), Some("HDMI display"));
        assert_eq!(volume(graph, "Firefox"), Some(55));
        assert!(!files.recovery().exists());
    }

    #[test]
    fn a_missing_original_device_is_remembered_until_it_returns() {
        let files = Files::new("missing");
        let mut session = files.first();
        session.run(Request::Default(0, 6)).unwrap();
        session.run(Request::Volume(5, 20)).unwrap();
        let mut backend = session.backend;
        let mut headset = remove_node(&mut backend, "Headset");
        let mut next = files.open(backend);
        assert_eq!(next.desktop.as_ref().unwrap().1[0].as_deref(), Some("Headset"));
        // Still away at exit: kept for the next start.
        next.restore();
        assert!(files.recovery().exists());
        let mut last = files.open(next.backend);
        headset.volume = Some(20);
        last.backend.demo.as_mut().unwrap().0.nodes.push(headset);
        last.restore();
        last.refresh().unwrap();
        assert_eq!(last.defaults[0].as_deref(), Some("Headset"));
        assert_eq!(volume(&last.last_graph, "Headset"), Some(72));
        assert!(!files.recovery().exists());
    }

    /// `pactl` on a demo backend, for the settings page's side of recovery.
    struct DemoPactl<'a>(&'a mut Backend);

    impl Runner for DemoPactl<'_> {
        fn run(&mut self, args: &[&str]) -> Result<String, RunError> {
            let kind = usize::from(args[0].ends_with("source"));
            match args {
                [_] => Ok(self.0.defaults()[kind].clone().unwrap_or_default()),
                [_, key] => self.0.set_default(kind, key).map(|()| String::new()).map_err(RunError::Failed),
                _ => Err(RunError::Failed("unexpected".into())),
            }
        }
    }

    #[test]
    fn both_audio_systems_unwind_to_the_desktop_default() {
        // (patch bay's choice, settings page's note and choice, the default at the crash)
        for (name, bay, noted, set, now) in [
            ("bay-last", Some(6), "Headset", "HDMI display", "Desktop speakers"),
            ("page-last", Some(6), "Desktop speakers", "HDMI display", "HDMI display"),
            ("page-only", None, "Headset", "HDMI display", "HDMI display"),
        ] {
            for unplugged in [false, true] {
                let files = Files::new(&format!("{name}-{unplugged}"));
                let mut session = files.first();
                if let Some(id) = bay {
                    session.run(Request::Default(0, id)).unwrap();
                }
                let mut backend = session.backend;
                backend.set_default(0, now).unwrap();
                let page = files.0.join("audio-session.json");
                write_private(&page, &json!({"output": {"noted": noted, "set": set}, "input": {}})).unwrap();
                if unplugged {
                    remove_node(&mut backend, "Headset");
                }
                let slots = crate::panels::audio::recover_session(DemoPactl(&mut backend), Some(page.clone()));
                assert!(slots.is_some() && !page.exists());
                let next = Session::open(backend, None, Some(files.recovery()), slots);
                assert_eq!(next.desktop.as_ref().unwrap().1[0].as_deref(), Some("Headset"), "{name} {unplugged}");
                assert_eq!(files.recovery().exists(), unplugged, "{name}");
            }
        }
    }
}
