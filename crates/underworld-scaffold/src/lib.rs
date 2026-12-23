//! Scaffolds: folders that add menu items and gizmos to Underworld, each run as a child process of its own.
//!
//! - [`find`] looks for scaffolds in the given roots and checks each `scaffold.toml`.
//! - [`Runner`] starts them when needed and speaks the protocol (JSON lines over stdin and stdout). Its calls
//!   never wait, so a render loop can make them; what comes back is read with [`Runner::poll`].
//! - [`TempStore`] holds the folders that results are written to, and deletes the ones not used for a while.
//!
//! No graphics and no knowledge of the host. A scaffold is not sandboxed: it runs with the user's rights.

mod manifest;
mod marks;
mod process;
mod protocol;
mod runner;
mod temp;

pub use manifest::{Choice, Found, Gizmo, GizmoInput, GizmoMenuItem, InputType, MenuItem, Problem, Root, Scaffold, find};
pub use protocol::{Action, Field, GizmoOption};
pub use runner::{AgentState, AskId, Event, Folders, Input, JobId, Runner};
pub use temp::{Cleaned, KEEP_UNUSED, TempStore};
