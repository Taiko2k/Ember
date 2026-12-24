//! OpenXR side: instance + overlay session, swapchains (XR or local for `--headless`), the
//! layer list submitted to xrEndFrame (and re-used by the debug composite), math helpers.

#[allow(dead_code)]
pub mod info;
pub mod instance;
pub mod layers;
pub mod math;
pub mod surface;
pub mod swapchain;
