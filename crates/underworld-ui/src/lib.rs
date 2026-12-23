//! Underworld UI toolkit. Compiles for wasm32-unknown-unknown (module side: layout, text shaping,
//! hit testing, display list) and native; the Vulkan renderer (feature `render`) is host side.

pub use underworld_proto::display;
mod motion;
pub mod text;
pub mod theme;
pub mod ui;

#[cfg(feature = "render")]
pub mod render;

pub use text::Fonts;
pub use theme::{TextStyle, Theme};
pub use ui::{AlignItemsReexport, Div, Event, Id, PanelSize, Ui, gap_size, shorten};
