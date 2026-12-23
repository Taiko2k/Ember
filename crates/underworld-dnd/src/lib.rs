//! Drag and drop between desktop windows and VR, as an ordinary Wayland client.
//!
//! It owns one transparent window, which the bridge keeps on the dashboard's monitor, below the
//! windows VR shows, and raises under the pointer when a drag leaves them (`DragSurface`). So
//! * a drag from an app ends up over this window: it learns the files, and takes them as a copy
//!   when the button is released there;
//! * a press on this window starts a drag of its own ([`Dnd::arm`]), which the pointer then
//!   carries into another app.
//!
//! The compositor does the rest, as with any two windows, on GNOME and KDE alike.

pub mod locate;
mod portal;
mod uris;
mod wl;

use std::path::PathBuf;

pub use uris::uri;
pub use wl::{Dnd, Pad};

/// The app id of the window, by which the bridges know it.
pub const APP_ID: &str = "org.underworld.DragSurface";

/// What an app may do with files that we drag into it. It is offered nothing else, so it can't do
/// the other one instead. A move is its work alone: we never delete a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Copy,
    Move,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A drag from an app is over our window. `files`: whether it can carry any.
    Entered { files: bool },
    /// What the drag over our window carries.
    Offered(Vec<PathBuf>),
    /// It left again, for another window or because it was cancelled.
    Left,
    /// The button was released over our window: the files are ours to show.
    Dropped(Vec<PathBuf>),
    /// Our own drag began.
    Started,
    /// Our own drag is over. `dropped`: an app took it.
    Ended { dropped: bool },
    /// The connection to the compositor is gone; drags don't work any more.
    Gone,
}
