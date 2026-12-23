//! Hot reload watcher (PLAN 6.6): host shaders, underworld-env shaders/params and module `.wasm`
//! files. Watches directories (editors replace files by rename), debounces 150 ms, and does the
//! slow part off the frame thread: host shaders are compiled here; module files go to the
//! module loader thread; the frame thread only swaps pipelines / forwards paths.
//!
//! underworld-env is the exception: its `poll_reload` compiles and bakes on the calling thread, so
//! the frame thread calls it only when this watcher saw a change there (see README, "API
//! changes needed in underworld-env").

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use anyhow::Result;
use notify::{RecursiveMode, Watcher};

use crate::gfx::shaders::{self, ShaderSet};

pub enum Change {
    /// Host shaders recompiled (or the compile error; the last good set stays).
    Shaders(Result<ShaderSet, String>),
    /// Something under the env dir changed.
    Env,
    /// The orb's theme or shaders changed (prepared off-thread by underworld-orb).
    Orb,
    /// A module file changed.
    Module(PathBuf),
}

pub struct Watch {
    pub rx: Receiver<Change>,
    _watcher: notify::RecommendedWatcher,
}

pub fn start(shader_dir: Option<PathBuf>, env_dir: PathBuf, orb_dir: Option<PathBuf>, module_files: Vec<PathBuf>) -> Result<Watch> {
    let (raw_tx, raw_rx) = mpsc::channel::<PathBuf>();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res {
            if matches!(ev.kind, notify::EventKind::Create(_) | notify::EventKind::Modify(_) | notify::EventKind::Remove(_)) {
                for p in ev.paths {
                    let _ = raw_tx.send(p);
                }
            }
        }
    })?;
    let mut dirs: HashSet<PathBuf> = HashSet::new();
    if let Some(d) = &shader_dir {
        dirs.insert(d.clone());
    }
    let env_shaders = env_dir.join("shaders");
    dirs.insert(env_shaders.clone());
    dirs.insert(env_dir.clone());
    if let Some(o) = &orb_dir {
        dirs.insert(o.clone());
        dirs.insert(o.join("shaders"));
    }
    for f in &module_files {
        if let Some(p) = f.parent() {
            dirs.insert(p.to_path_buf());
        }
    }
    for d in &dirs {
        match watcher.watch(d, RecursiveMode::NonRecursive) {
            Ok(()) => log::info!("[watch] {}", d.display()),
            Err(e) => log::warn!("[watch] cannot watch {}: {e}", d.display()),
        }
    }
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new().name("watch".into()).spawn(move || run(raw_rx, tx, shader_dir, env_dir, orb_dir, module_files))?;
    Ok(Watch { rx, _watcher: watcher })
}

fn same(a: &Path, b: &Path) -> bool {
    a == b || (a.file_name() == b.file_name() && a.parent().and_then(|p| p.canonicalize().ok()) == b.parent().and_then(|p| p.canonicalize().ok()))
}

fn run(raw: Receiver<PathBuf>, tx: Sender<Change>, shader_dir: Option<PathBuf>, env_dir: PathBuf, orb_dir: Option<PathBuf>, modules: Vec<PathBuf>) {
    let env_shaders = env_dir.join("shaders");
    while let Ok(first) = raw.recv() {
        // Debounce: collect everything that arrives within 150 ms of the last event.
        let mut paths = vec![first];
        while let Ok(p) = raw.recv_timeout(Duration::from_millis(150)) {
            paths.push(p);
        }
        let mut shaders_changed = false;
        let mut env_changed = false;
        let mut orb_changed = false;
        let mut mods: Vec<PathBuf> = Vec::new();
        for p in &paths {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.') || name.ends_with('~') {
                continue; // editor temp files
            }
            if let Some(m) = modules.iter().find(|m| same(m, p)) {
                if !mods.contains(m) {
                    mods.push(m.clone());
                }
            } else if shader_dir.as_deref().is_some_and(|d| same(&d.join(name), p)) && (name.ends_with(".vert") || name.ends_with(".frag") || name.ends_with(".glsl")) {
                shaders_changed = true;
            } else if orb_dir.as_deref().is_some_and(|o| (same(&o.join("shaders").join(name), p) && (name.ends_with(".vert") || name.ends_with(".frag"))) || (same(&o.join(name), p) && name.ends_with(".toml"))) {
                orb_changed = true;
            } else if same(&env_shaders.join(name), p) || (same(&env_dir.join(name), p) && name.ends_with(".toml")) {
                env_changed = true;
            }
        }
        if shaders_changed {
            log::info!("[watch] host shaders changed, compiling off the frame thread");
            if tx.send(Change::Shaders(shaders::compile(shader_dir.as_deref()))).is_err() {
                return;
            }
        }
        if env_changed && tx.send(Change::Env).is_err() {
            return;
        }
        if orb_changed && tx.send(Change::Orb).is_err() {
            return;
        }
        for m in mods {
            if tx.send(Change::Module(m)).is_err() {
                return;
            }
        }
    }
}
