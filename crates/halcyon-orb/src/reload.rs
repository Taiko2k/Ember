//! Off-thread preparation. Orb builds never submit Vulkan queue work.

use crate::gpu::{Bindings, Pipeline, Shared};
use crate::{RadianceTexture, Theme};
use std::path::Path;
use std::sync::Arc;

const VERT: (&str, &str) = ("orb.vert", include_str!("../shaders/orb.vert"));
const FRAG: (&str, &str) = ("orb.frag", include_str!("../shaders/orb.frag"));

/// A snapshot of the last good build. Move it to a worker and consume it once.
pub struct ReloadWorker {
    pub(crate) base: Arc<Build>,
}

/// An immutable build ready to install. Unused jobs may be dropped on the worker. Clone it to
/// install it in every orb of a family ([`crate::Orb::sibling`]).
#[derive(Clone)]
pub struct ReloadJob {
    pub(crate) base: Arc<Build>,
    pub(crate) next: Option<Arc<Build>>,
}

impl ReloadWorker {
    /// Read all configured overrides. Missing files restore embedded defaults. A failed read,
    /// parse, compile or pipeline build leaves the active build untouched.
    pub fn prepare_reload(self) -> Result<ReloadJob, String> {
        let next = self.base.read_overrides()?;
        Ok(ReloadJob {
            base: self.base,
            next,
        })
    }

    /// Prepare a replacement equirect binding using the active shaders and theme.
    ///
    /// # Safety
    /// The view must be valid for the orb's Vulkan device. If applied, the caller owns its
    /// layout, synchronization and lifetime through completion of all draws using it.
    pub unsafe fn set_radiance(
        self,
        radiance: Option<RadianceTexture>,
    ) -> Result<ReloadJob, String> {
        let next = Build::prepare(
            &self.base.shared,
            self.base.theme.clone(),
            self.base.sources.clone(),
            radiance,
            Some(&self.base),
        )?;
        Ok(ReloadJob {
            base: self.base,
            next,
        })
    }
}

pub(crate) struct Build {
    pub pipeline: Arc<Pipeline>,
    pub bindings: Arc<Bindings>,
    pub theme: Theme,
    sources: Sources,
    radiance: Option<RadianceTexture>,
    // Drop the pipeline and bindings before the layouts and sampler.
    pub shared: Arc<Shared>,
}

impl Build {
    pub fn initial(shared: Arc<Shared>) -> Result<(Arc<Self>, Option<String>), String> {
        let radiance = shared.cfg.radiance;
        let configured = load(&shared)
            .and_then(|(theme, sources)| Self::prepare(&shared, theme, sources, radiance, None));
        match configured {
            Ok(build) => Ok((build.unwrap(), None)),
            Err(error) => {
                let builtin = Self::prepare(
                    &shared,
                    Theme::from_toml("")?,
                    Sources::builtin(),
                    radiance,
                    None,
                )?;
                Ok((builtin.unwrap(), Some(error)))
            }
        }
    }

    fn read_overrides(&self) -> Result<Option<Arc<Self>>, String> {
        let (theme, sources) = load(&self.shared)?;
        Self::prepare(&self.shared, theme, sources, self.radiance, Some(self))
    }

    fn prepare(
        shared: &Arc<Shared>,
        theme: Theme,
        sources: Sources,
        radiance: Option<RadianceTexture>,
        base: Option<&Build>,
    ) -> Result<Option<Arc<Self>>, String> {
        if let Some(old) = base
            && old.theme == theme
            && old.sources == sources
            && old.radiance == radiance
        {
            return Ok(None);
        }
        let pipeline = match base {
            Some(old) if sources == old.sources && radiance.is_some() == old.radiance.is_some() => {
                old.pipeline.clone()
            }
            _ => Arc::new(sources.compile(shared, radiance.is_some())?),
        };
        let bindings = match base {
            Some(old) if theme.gpu() == old.theme.gpu() && radiance == old.radiance => {
                old.bindings.clone()
            }
            _ => Arc::new(shared.bindings(&theme, radiance)?),
        };
        Ok(Some(Arc::new(Self {
            pipeline,
            bindings,
            theme,
            sources,
            radiance,
            shared: shared.clone(),
        })))
    }
}

fn load(shared: &Shared) -> Result<(Theme, Sources), String> {
    let dir = shared.cfg.shader_dir.as_deref();
    let theme = if let Some(path) = shared.cfg.theme_path.as_deref() {
        let text = read(path)?.unwrap_or_default();
        Theme::from_toml(&text).map_err(|err| format!("{}: {err}", path.display()))?
    } else {
        Theme::from_toml("")?
    };
    let source = |(name, builtin): (&str, &str)| {
        let overridden = dir.map(|d| read(&d.join(name))).transpose()?.flatten();
        Ok::<String, String>(overridden.unwrap_or_else(|| builtin.to_owned()))
    };
    Ok((
        theme,
        Sources {
            vert: source(VERT)?,
            frag: source(FRAG)?,
        },
    ))
}

fn read(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

#[derive(Clone, PartialEq)]
struct Sources {
    vert: String,
    frag: String,
}

impl Sources {
    fn builtin() -> Self {
        Self {
            vert: VERT.1.into(),
            frag: FRAG.1.into(),
        }
    }

    fn compile(&self, shared: &Shared, radiance: bool) -> Result<Pipeline, String> {
        let compiler = shaderc::Compiler::new().ok_or("shaderc: no compiler")?;
        let mut opts = shaderc::CompileOptions::new().ok_or("shaderc: no options")?;
        opts.set_target_env(
            shaderc::TargetEnv::Vulkan,
            shaderc::EnvVersion::Vulkan1_3 as u32,
        );
        // SPIR-V 1.5 keeps discard compatible with devices without demote-to-helper enabled.
        opts.set_target_spirv(shaderc::SpirvVersion::V1_5);
        opts.set_optimization_level(shaderc::OptimizationLevel::Performance);
        if radiance {
            opts.add_macro_definition("ORB_RADIANCE", Some("1"));
        }
        let compile = |source, stage, name| {
            compiler
                .compile_into_spirv(source, stage, name, "main", Some(&opts))
                .map_err(|e| e.to_string())
        };
        let vert = compile(&self.vert, shaderc::ShaderKind::Vertex, VERT.0)?;
        let frag = compile(&self.frag, shaderc::ShaderKind::Fragment, FRAG.0)?;
        shared.pipeline(vert.as_binary(), frag.as_binary(), radiance)
    }
}
