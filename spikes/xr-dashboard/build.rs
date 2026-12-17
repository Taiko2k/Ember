//! Compiles the GLSL shaders to SPIR-V with `glslc` (shaderc). Phase 1 may want to
//! switch to a Rust-side compiler (naga / shaderc-rs) to drop the tool dependency.
use std::{env, path::PathBuf, process::Command};

fn main() {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=shaders");
    for name in ["scene.vert", "scene.frag", "fullscreen.vert", "filter_h.frag", "filter_v.frag"] {
        let src = PathBuf::from("shaders").join(name);
        let dst = out.join(format!("{name}.spv"));
        let status = Command::new("glslc")
            .args(["--target-env=vulkan1.3", "-O", "-Ishaders"])
            .arg(&src)
            .arg("-o")
            .arg(&dst)
            .status()
            .expect("failed to run glslc (install shaderc)");
        assert!(status.success(), "glslc failed for {name}");
    }
}
