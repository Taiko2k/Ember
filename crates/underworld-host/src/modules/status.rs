//! Per-module status, shared between the worker thread and the dev interface (ListModules).

use serde::Serialize;
use underworld_proto::ModuleInfo;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ModuleState {
    /// No instance yet (file missing or the first load failed); retried when the file changes.
    NotLoaded,
    Running,
    /// Too many traps in a row; its last output is still drawn.
    Frozen,
}

#[derive(Clone, Debug, Serialize)]
pub struct ModuleStatus {
    pub id: u32,
    pub name: String,
    pub path: String,
    pub state: ModuleState,
    pub generation: u64,
    #[serde(skip)]
    pub info: Option<ModuleInfo>,
    pub version: String,
    pub wasm_bytes: usize,
    pub hash: u64,
    pub compile_ms: f32,
    pub swap_ms: f32,
    pub updates: u64,
    pub outputs: u64,
    pub slow_updates: u64,
    pub last_call_us: u64,
    pub max_call_us: u64,
    pub swaps: u32,
    pub swap_failures: u32,
    pub traps: u32,
    pub epoch_interrupts: u32,
    pub rollbacks: u32,
    pub last_error: Option<String>,
}

impl ModuleStatus {
    pub fn new(id: u32, name: &str, path: &str) -> Self {
        Self {
            id,
            name: name.into(),
            path: path.into(),
            state: ModuleState::NotLoaded,
            generation: 0,
            info: None,
            version: String::new(),
            wasm_bytes: 0,
            hash: 0,
            compile_ms: 0.0,
            swap_ms: 0.0,
            updates: 0,
            outputs: 0,
            slow_updates: 0,
            last_call_us: 0,
            max_call_us: 0,
            swaps: 0,
            swap_failures: 0,
            traps: 0,
            epoch_interrupts: 0,
            rollbacks: 0,
            last_error: None,
        }
    }

    /// Snapshot for serialization (fills `version` from the module info).
    pub fn snapshot(&self) -> Self {
        let mut s = self.clone();
        if let Some(i) = &s.info {
            s.version = i.version.clone();
        }
        s
    }
}
