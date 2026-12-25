//! Models that are suggested for the local agent, and their download by Ollama. Nothing is loaded
//! before the user has said yes to its size on the settings page, and only what is listed here.

use std::collections::HashMap;
use std::io::BufRead;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use serde_json::{Value, json};

use super::local::{ADDRESS, Model, Ollama};

/// All of them can look at pictures.
struct Suggestion {
    name: &'static str,
    /// What is downloaded, bytes, and what it then takes of the graphics card, GB: the first two were
    /// measured, the others are estimates.
    size: u64,
    memory: u32,
}

const SUGGESTED: [Suggestion; 4] = [
    Suggestion { name: "gemma4:26b", size: 18_730_000_000, memory: 21 },
    Suggestion { name: "qwen3.8:27b", size: 17_740_000_000, memory: 19 },
    Suggestion { name: "gemma4:12b", size: 8_020_000_000, memory: 10 },
    Suggestion { name: "gemma4:e4b", size: 6_580_000_000, memory: 8 },
];

/// One of them as the settings page shows it.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Offer {
    pub name: &'static str,
    /// Of the download, GB.
    pub gb: f32,
    pub memory_gb: u32,
    /// It is on its way: so much of it is here.
    pub percent: Option<u8>,
    /// Why the last try came to nothing.
    pub problem: Option<String>,
}

enum News {
    Percent(u8),
    Over(Result<(), String>),
}

struct Pull {
    name: &'static str,
    percent: u8,
    news: Receiver<News>,
    stop: Arc<AtomicBool>,
}

impl Drop for Pull {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub struct Pulls {
    pub(super) address: String,
    now: Option<Pull>,
    problem: Option<(&'static str, String)>,
}

impl Default for Pulls {
    fn default() -> Self {
        Self { address: ADDRESS.into(), now: None, problem: None }
    }
}

impl Pulls {
    /// Those that are not here yet, also not as a build by somebody else.
    pub fn offers(&self, have: &[Model]) -> Vec<Offer> {
        let here = |s: &Suggestion| {
            let (family, size) = s.name.split_once(':').unwrap_or((s.name, ""));
            have.iter().map(|m| m.name.to_lowercase()).any(|n| n.contains(family) && n.contains(size))
        };
        let offer = |s: &Suggestion| Offer {
            name: s.name,
            gb: (s.size as f32 / 1e8).round() / 10.0,
            memory_gb: s.memory,
            percent: self.now.as_ref().filter(|p| p.name == s.name).map(|p| p.percent),
            problem: self.problem.as_ref().filter(|p| p.0 == s.name).map(|p| p.1.clone()),
        };
        SUGGESTED.iter().filter(|s| !here(s)).map(offer).collect()
    }

    /// The user has said yes to it.
    pub fn start(&mut self, name: &str) -> Result<(), String> {
        let s = SUGGESTED.iter().find(|s| s.name == name).ok_or("not a suggested model")?;
        if self.now.is_some() {
            return Err("another model is on its way".into());
        }
        let (tx, news) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (ollama, stopped, name, size) = (Ollama::new(self.address.clone()), stop.clone(), s.name, s.size);
        let load = move || {
            let result = pull(&ollama, name, size, &stopped, &mut |p| drop(tx.send(News::Percent(p))));
            let _ = tx.send(News::Over(result));
        };
        std::thread::Builder::new().name("ollama-pull".into()).spawn(load).map_err(|e| e.to_string())?;
        self.problem = None;
        self.now = Some(Pull { name, percent: 0, news, stop });
        log::info!("[agent] local: Ollama downloads {name}");
        Ok(())
    }

    /// What has come so far stays with Ollama, and a later try goes on from there.
    pub fn stop(&mut self) {
        self.now = None;
    }

    /// Once per frame: whether there is something new to show.
    pub fn poll(&mut self) -> bool {
        let Some(p) = &mut self.now else { return false };
        let mut new = false;
        loop {
            match p.news.try_recv() {
                Ok(News::Percent(n)) => (p.percent, new) = (n, true),
                Ok(News::Over(result)) => {
                    log::info!("[agent] local: the download of {} {}", p.name, if result.is_ok() { "is complete" } else { "failed" });
                    self.problem = result.err().map(|e| (p.name, e));
                    self.now = None;
                    return true;
                }
                Err(TryRecvError::Empty) => return new,
                Err(TryRecvError::Disconnected) => {
                    self.now = None;
                    return true;
                }
            }
        }
    }
}

/// Ollama stops when nobody listens any more.
fn pull(ollama: &Ollama, name: &str, size: u64, stop: &AtomicBool, tell: &mut dyn FnMut(u8)) -> Result<(), String> {
    let lines = ollama.post("/api/pull", &json!({ "model": name, "stream": true }))?;
    let (mut parts, mut last) = (HashMap::new(), 0);
    for line in lines.lines() {
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let v: Value = serde_json::from_str(&line.map_err(|_| "The download broke off. Try again: it goes on from there.")?).unwrap_or_default();
        if let Some(e) = v["error"].as_str() {
            return Err(super::event::clip(e, 160));
        }
        if v["status"] == "success" {
            return Ok(());
        }
        if let (Some(part), Some(done)) = (v["digest"].as_str(), v["completed"].as_u64()) {
            parts.insert(part.to_string(), done);
            let percent = (parts.values().sum::<u64>() * 100 / size).min(99) as u8;
            if percent != last {
                last = percent;
                tell(percent);
            }
        }
    }
    Err("The download broke off. Try again: it goes on from there.".into())
}
