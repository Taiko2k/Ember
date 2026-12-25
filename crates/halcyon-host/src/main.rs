//! halcyon-host: the Halcyon VR dashboard host (phase 1). See README.md.

mod agent;
mod app;
mod bridge;
mod capture;
mod config;
mod context;
mod dev;
mod files;
mod film;
mod games;
mod gfx;
mod haptics;
mod input;
mod keymap;
mod legend;
mod logging;
mod media;
mod modules;
#[cfg(feature = "openvr")]
mod openvr;
mod orb;
mod pages;
mod panels;
mod patchbay;
mod runtime;
mod screenshot;
mod sound;
mod stats;
mod vram;
mod watch;
mod xr;

use std::sync::atomic::Ordering;

extern "C" fn on_signal(_: libc::c_int) {
    app::QUIT.store(true, Ordering::SeqCst);
}

fn main() {
    logging::init();
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
    }
    let r = config::parse().and_then(app::run);
    log::info!(
        "exit. Vulkan validation: {} errors, {} warnings",
        gfx::device::VALIDATION_ERRORS.load(Ordering::Relaxed),
        gfx::device::VALIDATION_WARNINGS.load(Ordering::Relaxed)
    );
    if let Err(e) = r {
        log::error!("FATAL: {e:#}");
        std::process::exit(1);
    }
}
