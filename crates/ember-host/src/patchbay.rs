//! PipeWire graph, routing commands and the desktop and VR audio profiles.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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

#[derive(Default)]
struct Backend {
    demo: Option<(Graph, Defaults)>,
}

impl Backend {
    fn dump(&self) -> Result<(Graph, Value), String> {
        if let Some((graph, _)) = &self.demo {
            return Ok((graph.clone(), Value::Null));
        }
        let raw = command("pw-dump", &[])?;
        let value: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        let objects = value.as_array().ok_or("PipeWire returned an invalid graph")?;
        Ok((graph_from_objects(objects), value))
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
        if let Some((_, defaults)) = &mut self.demo {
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
    Some(base.join("ember").join(file))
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
        let defaults = backend.defaults();
        let result = backend.dump();
        let desktop = result.ok().map(|(graph, raw)| {
            if !simulated && let Some(path) = user_file("XDG_STATE_HOME", ".local/state", "patchbay-desktop.json") {
                if let Err(e) = write_private(&path, &json!({"graph": raw, "defaults": defaults})) {
                    log::warn!("[patchbay] saving the desktop profile: {e}");
                }
            }
            (graph, defaults.clone())
        });
        let config = (!simulated)
            .then(|| user_file("XDG_CONFIG_HOME", ".config", "patchbay-profiles.json"))
            .flatten();
        let mut profiles: Profiles = config
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        profiles.saved.entry("VR".into()).or_default();
        if profiles.selected != "Desktop" && !profiles.saved.contains_key(&profiles.selected) {
            profiles.selected = "VR".into();
        }
        let last_graph = desktop.as_ref().map(|(graph, _)| graph.clone()).unwrap_or_default();
        Self {
            backend,
            desktop,
            config,
            profiles,
            last_graph,
            defaults,
            activated: false,
            pending_profile: Profile::default(),
            routes_to_restore: BTreeMap::new(),
            volumes_to_restore: BTreeMap::new(),
            changed_defaults: BTreeSet::new(),
        }
    }

    fn refresh(&mut self) -> Result<(), String> {
        let (graph, raw) = self.backend.dump()?;
        self.defaults = self.backend.defaults();
        if self.desktop.is_none() {
            if self.backend.demo.is_none()
                && let Some(path) = user_file("XDG_STATE_HOME", ".local/state", "patchbay-desktop.json")
            {
                if let Err(e) = write_private(&path, &json!({"graph": raw, "defaults": self.defaults})) {
                    log::warn!("[patchbay] saving the desktop profile: {e}");
                }
            }
            self.desktop = Some((graph.clone(), self.defaults.clone()));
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
        if let Some(link) = current {
            self.backend.disconnect(link)
        } else {
            self.backend.connect(&self.last_graph, &route)
        }
    }

    fn set_default(&mut self, kind: usize, key: &str) -> Result<(), String> {
        if self.defaults[kind].as_deref() == Some(key) {
            return Ok(());
        }
        let before = self.last_graph.route_map();
        self.backend.set_default(kind, key)?;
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
        if let Some(volume) = node.volume {
            self.volumes_to_restore.entry(key.to_string()).or_insert(volume);
        }
        self.backend.volume(node.id, value)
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
            {
                if let Err(e) = self.backend.set_default(kind, key) {
                    log::warn!("[patchbay] restoring desktop default: {e}");
                }
            }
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
            }
        }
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
}
