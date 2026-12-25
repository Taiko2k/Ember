//! What the controls do, in a few words, for the control legend.
//!
//! A module may say this for its panels: the host call [`SET_CALL`] with [`SetHints`] as JSON
//! replaces what it said about that panel before, at any time, such as when the laser comes to
//! another widget. Every module is granted the
//! `hints` capability that this needs. It is a call by name and not a message of the ABI, so
//! that modules that don't know of it go on working; for their panels the legend says "Click" and
//! "Scroll".

use alloc::borrow::Cow;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

pub const SET_CALL: &str = "hints.set";

/// By what it is, not by its name on some controller.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    Trigger,
    Grip,
    Stick,
    /// A, or X on the left Touch controller. Where nothing else has it, it clicks like the trigger.
    A,
    /// B, or Y on the left Touch controller.
    B,
    /// The menu or system button that shows and hides Halcyon.
    Menu,
}

/// How a button is used.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Way {
    Press,
    Hold,
    /// Tapped, then pressed again and held.
    DoubleHold,
    /// It is down now, and this is for letting go.
    Release,
    // The stick.
    Up,
    Down,
    /// Pulled back and kept there.
    HoldDown,
    Left,
    Right,
    UpDown,
    LeftRight,
    /// Tapped twice.
    Double,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Hint {
    pub button: Button,
    pub way: Way,
    /// One to three words, at most 14 characters. Empty: the button is taken, but does nothing.
    pub text: Cow<'static, str>,
}

impl Hint {
    pub const fn new(button: Button, way: Way, text: &'static str) -> Self {
        Self { button, way, text: Cow::Borrowed(text) }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SetHints {
    /// The number of one of its [`crate::PanelId`]s.
    pub panel: u32,
    pub hints: Vec<Hint>,
}
