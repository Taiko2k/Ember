//! Input: OpenXR actions and per-profile bindings (actions.rs), the pointer with click holds
//! and optional One Euro smoothing (pointer.rs), the B/Y gesture recogniser (gestures.rs) that
//! feeds actions (right click, dictate, agent, play-space grab), the voice hook (voice.rs), and the
//! play-space move + input blocking through libmonado (monado.rs). Ported from
//! the first prototype with the same defaults.

pub mod actions;
pub mod block;
pub mod gestures;
pub mod hints;
pub mod monado;
pub mod pointer;
pub mod swing;
pub mod voice;
