//! Shader sources: built-in defaults embedded at compile time, each overridable by a file of
//! the same name in a shader directory. Compiled at runtime with shaderc so they hot-reload.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShaderId {
    FullscreenVert,
    SkyBake,
    GridBake,
    SkyDrawVert,
    SkyDrawFrag,
    GridDrawVert,
    GridDrawFrag,
}

impl ShaderId {
    pub const ALL: [ShaderId; 7] = [
        ShaderId::FullscreenVert,
        ShaderId::SkyBake,
        ShaderId::GridBake,
        ShaderId::SkyDrawVert,
        ShaderId::SkyDrawFrag,
        ShaderId::GridDrawVert,
        ShaderId::GridDrawFrag,
    ];

    pub fn file_name(self) -> &'static str {
        match self {
            ShaderId::FullscreenVert => "fullscreen.vert",
            ShaderId::SkyBake => "sky_bake.frag",
            ShaderId::GridBake => "grid_bake.frag",
            ShaderId::SkyDrawVert => "sky_draw.vert",
            ShaderId::SkyDrawFrag => "sky_draw.frag",
            ShaderId::GridDrawVert => "grid_draw.vert",
            ShaderId::GridDrawFrag => "grid_draw.frag",
        }
    }

    pub fn builtin(self) -> &'static str {
        match self {
            ShaderId::FullscreenVert => include_str!("../shaders/fullscreen.vert"),
            ShaderId::SkyBake => include_str!("../shaders/sky_bake.frag"),
            ShaderId::GridBake => include_str!("../shaders/grid_bake.frag"),
            ShaderId::SkyDrawVert => include_str!("../shaders/sky_draw.vert"),
            ShaderId::SkyDrawFrag => include_str!("../shaders/sky_draw.frag"),
            ShaderId::GridDrawVert => include_str!("../shaders/grid_draw.vert"),
            ShaderId::GridDrawFrag => include_str!("../shaders/grid_draw.frag"),
        }
    }

    fn kind(self) -> shaderc::ShaderKind {
        match self {
            ShaderId::FullscreenVert | ShaderId::SkyDrawVert | ShaderId::GridDrawVert => shaderc::ShaderKind::Vertex,
            _ => shaderc::ShaderKind::Fragment,
        }
    }
}

/// GLSL text of every shader, with where it came from.
#[derive(Clone)]
pub struct Sources {
    pub text: Vec<(ShaderId, String, Option<PathBuf>)>,
}

impl Sources {
    pub fn builtin() -> Self {
        Self { text: ShaderId::ALL.iter().map(|&id| (id, id.builtin().to_string(), None)).collect() }
    }

    pub fn load_shader(&mut self, id: ShaderId, path: &Path) -> Result<(), String> {
        let (_, text, from) = self.text.iter_mut().find(|entry| entry.0 == id).unwrap();
        match std::fs::read_to_string(path) {
            Ok(source) => {
                *text = source;
                *from = Some(path.to_owned());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                *text = id.builtin().to_owned();
                *from = None;
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
        Ok(())
    }

    pub fn get(&self, id: ShaderId) -> &str {
        &self.text.iter().find(|t| t.0 == id).unwrap().1
    }

    /// Recompile the selected stages, with all errors collected into one message.
    pub fn compile(&self, selected: &[ShaderId], previous: Option<&Compiled>) -> Result<Compiled, String> {
        let mut out = previous.cloned().unwrap_or_default();
        if selected.is_empty() {
            return Ok(out);
        }
        let compiler = shaderc::Compiler::new().ok_or("shaderc: no compiler")?;
        let mut opts = shaderc::CompileOptions::new().ok_or("shaderc: no options")?;
        opts.set_target_env(shaderc::TargetEnv::Vulkan, shaderc::EnvVersion::Vulkan1_3 as u32);
        // Keep ordinary GLSL discard compatible with devices that did not enable
        // shaderDemoteToHelperInvocation. Glslang emits demote for SPIR-V 1.6.
        opts.set_target_spirv(shaderc::SpirvVersion::V1_5);
        opts.set_optimization_level(shaderc::OptimizationLevel::Performance);
        let mut errors = String::new();
        for (id, text, from) in &self.text {
            if !selected.contains(id) {
                continue;
            }
            let name = from.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| format!("<builtin>/{}", id.file_name()));
            match compiler.compile_into_spirv(text, id.kind(), &name, "main", Some(&opts)) {
                Ok(a) => {
                    out.spirv.insert(*id, Arc::from(a.as_binary()));
                }
                Err(e) => errors.push_str(&format!("{e}\n")),
            }
        }
        if errors.is_empty() { Ok(out) } else { Err(errors.trim_end().to_string()) }
    }
}

#[derive(Clone, Default)]
pub struct Compiled {
    spirv: std::collections::HashMap<ShaderId, Arc<[u32]>>,
}

impl Compiled {
    pub fn get(&self, id: ShaderId) -> &[u32] {
        &self.spirv[&id]
    }
}

/// Modification times of the watched files (missing file = None).
pub fn mtimes(dir: Option<&Path>, params: Option<&Path>) -> Vec<Option<SystemTime>> {
    let mut v = Vec::new();
    if let Some(dir) = dir {
        for id in ShaderId::ALL {
            v.push(std::fs::metadata(dir.join(id.file_name())).and_then(|m| m.modified()).ok());
        }
    }
    if let Some(p) = params {
        v.push(std::fs::metadata(p).and_then(|m| m.modified()).ok());
    }
    v
}
