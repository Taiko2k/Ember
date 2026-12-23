//! The host's own shaders (lasers layer, window filter, panels, debug composite), compiled at
//! runtime with shaderc (PLAN 6.6). The GLSL in `crates/underworld-host/shaders/` is embedded as the
//! built-in default; a file of the same name in the override directory replaces it (by default
//! the repo's shader directory itself, so editing a shader there hot-reloads it).
//!
//! Compilation runs off the frame thread (the file watcher's thread); the frame thread only
//! rebuilds pipelines from the finished SPIR-V. On any error the last good version stays in use
//! and the error text is kept for the HUD / GetStats (and, later, the VR error panel).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Built-in sources: (file name, text). Stages are the `.vert` / `.frag` files; `.glsl` files
/// are include-only.
pub const BUILTIN: &[(&str, &str)] = &[
    ("common.glsl", include_str!("../../shaders/common.glsl")),
    ("panel_curve.glsl", include_str!("../../shaders/panel_curve.glsl")),
    ("scene.vert", include_str!("../../shaders/scene.vert")),
    ("scene.frag", include_str!("../../shaders/scene.frag")),
    ("object.vert", include_str!("../../shaders/object.vert")),
    ("object.frag", include_str!("../../shaders/object.frag")),
    ("mesh.glsl", include_str!("../../shaders/mesh.glsl")),
    ("mesh.vert", include_str!("../../shaders/mesh.vert")),
    ("mesh.frag", include_str!("../../shaders/mesh.frag")),
    ("fullscreen.vert", include_str!("../../shaders/fullscreen.vert")),
    ("filter.glsl", include_str!("../../shaders/filter.glsl")),
    ("filter_h.frag", include_str!("../../shaders/filter_h.frag")),
    ("filter_v.frag", include_str!("../../shaders/filter_v.frag")),
    ("composite_quad.vert", include_str!("../../shaders/composite_quad.vert")),
    ("composite_quad.frag", include_str!("../../shaders/composite_quad.frag")),
    ("composite_layer.frag", include_str!("../../shaders/composite_layer.frag")),
];

/// The repo's shader directory (the default override directory in a dev checkout).
pub fn repo_dir() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/shaders"))
}

/// Compiled SPIR-V of every stage.
pub struct ShaderSet {
    spirv: HashMap<&'static str, Vec<u32>>,
    /// Which files came from the override directory.
    pub overridden: Vec<String>,
    pub compile_time: Duration,
}

impl ShaderSet {
    pub fn get(&self, name: &str) -> &[u32] {
        self.spirv.get(name).map(|v| v.as_slice()).unwrap_or_else(|| panic!("shader {name} not in the built-in list"))
    }
}

fn load(dir: Option<&Path>, name: &str) -> Result<(String, bool), String> {
    if let Some(d) = dir {
        let p = d.join(name);
        if p.is_file() {
            return std::fs::read_to_string(&p).map(|t| (t, true)).map_err(|e| format!("{}: {e}", p.display()));
        }
    }
    BUILTIN.iter().find(|(n, _)| *n == name).map(|(_, t)| (t.to_string(), false)).ok_or_else(|| format!("no shader named {name}"))
}

/// Compiles every stage; `dir` holds optional overrides. All errors are collected.
pub fn compile(dir: Option<&Path>) -> Result<ShaderSet, String> {
    let t = Instant::now();
    let compiler = shaderc::Compiler::new().ok_or("shaderc: no compiler")?;
    let mut opts = shaderc::CompileOptions::new().ok_or("shaderc: no options")?;
    opts.set_target_env(shaderc::TargetEnv::Vulkan, shaderc::EnvVersion::Vulkan1_3 as u32);
    opts.set_optimization_level(shaderc::OptimizationLevel::Performance);
    let inc_dir = dir.map(Path::to_path_buf);
    opts.set_include_callback(move |name, _ty, _from, _depth| {
        let (content, _) = load(inc_dir.as_deref(), name)?;
        Ok(shaderc::ResolvedInclude { resolved_name: name.to_string(), content })
    });
    let mut spirv = HashMap::new();
    let mut overridden = Vec::new();
    let mut errors = String::new();
    for (name, _) in BUILTIN {
        let kind = if name.ends_with(".vert") {
            shaderc::ShaderKind::Vertex
        } else if name.ends_with(".frag") {
            shaderc::ShaderKind::Fragment
        } else {
            continue;
        };
        let (text, over) = match load(dir, name) {
            Ok(x) => x,
            Err(e) => {
                errors.push_str(&e);
                errors.push('\n');
                continue;
            }
        };
        if over {
            overridden.push(name.to_string());
        }
        match compiler.compile_into_spirv(&text, kind, name, "main", Some(&opts)) {
            Ok(a) => {
                spirv.insert(*name, a.as_binary().to_vec());
            }
            Err(e) => errors.push_str(&format!("{e}\n")),
        }
    }
    if errors.is_empty() {
        Ok(ShaderSet { spirv, overridden, compile_time: t.elapsed() })
    } else {
        Err(errors.trim_end().to_string())
    }
}

/// Startup: overrides if they compile, else the built-ins (and the error).
pub fn compile_startup(dir: Option<&Path>) -> (ShaderSet, Option<String>) {
    match compile(dir) {
        Ok(s) => (s, None),
        Err(e) => match compile(None) {
            Ok(s) => (s, Some(e)),
            Err(e2) => panic!("built-in shaders do not compile: {e2}"),
        },
    }
}

pub fn module(d: &ash::Device, spirv: &[u32]) -> anyhow::Result<ash::vk::ShaderModule> {
    Ok(unsafe { d.create_shader_module(&ash::vk::ShaderModuleCreateInfo::default().code(spirv), None)? })
}

#[cfg(test)]
mod tests {
    #[test]
    fn builtins_compile_and_a_broken_override_is_reported() {
        let s = super::compile(None).expect("built-in shaders compile");
        assert!(!s.get("scene.vert").is_empty());
        let dir = std::env::temp_dir().join(format!("underworld-shader-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("composite_quad.frag"), "#version 460\nvoid main() { this is not glsl }\n").unwrap();
        let e = super::compile(Some(&dir)).err().expect("broken override must fail");
        assert!(e.contains("composite_quad.frag"), "{e}");
        let (set, err) = super::compile_startup(Some(&dir));
        assert!(err.is_some() && set.overridden.is_empty(), "startup falls back to the built-ins");
        let _ = std::fs::remove_dir_all(dir);
    }
}
