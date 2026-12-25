//! Vulkan: device, images, runtime-compiled shaders with last-good fallback, and the pipelines
//! (window filter, lasers layer, debug eye composite), plus the halcyon-ui renderer for module
//! panels (ui.rs) and its icon lookup (icons.rs).

pub mod composite;
pub mod device;
pub mod film;
pub mod filter;
pub mod icons;
pub mod image;
pub mod mesh;
pub mod orb_flat;
pub mod scene;
pub mod shaders;
pub mod ui;
