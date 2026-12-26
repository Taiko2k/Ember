//! Halcyon VR environment: the baked Aurora and Afterglow skies and the floor grid.
//!
//! The skies are baked once (at startup and on hot reload) into immutable textures; per frame the
//! environment costs one fullscreen lookup per view plus one transparent quad, recorded into the
//! caller's multiview projection-layer render pass. See README.md for the integration recipe.
//!
//! Device requirements: Vulkan 1.3 with `dynamicRendering` (and `multiview` for 2 views)
//! enabled; push constants >= 160 bytes.

mod bake;
mod gpu;
mod lighting;
mod reload;
pub mod params;
mod shaders;

use ash::vk;
use glam::{Mat4, Vec3};
use gpu::Gpu;
use reload::{Build, Rebake, Shared};
use shaders::{ShaderId, Sources};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

pub use params::{GridParams, Params, SkyParams};
pub use lighting::{lighting_map, LightingMap};
pub use reload::{ReloadJob, ReloadWorker};

/// Which environment is drawn (PLAN 3.6, FEATURES 10.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvMode {
    /// Halcyon alone: sky and floor grid are drawn.
    Home,
    /// Another XR app is in front: nothing is drawn.
    OverGame,
}

/// Vulkan objects owned by the caller. `queue` is the render queue and is used exclusively
/// during startup, synchronous reload and readback. See [Env::reload_worker] for worker queue
/// rules.
#[derive(Clone)]
pub struct DeviceContext {
    pub instance: ash::Instance,
    pub physical_device: vk::PhysicalDevice,
    pub device: ash::Device,
    pub queue: vk::Queue,
    pub queue_family_index: u32,
}

#[derive(Clone, Debug)]
pub struct EnvConfig {
    /// Colour attachment format of the projection layer.
    pub color_format: vk::Format,
    /// Depth attachment format of the projection layer (`UNDEFINED` if none).
    pub depth_format: vk::Format,
    /// 1 or 2; the draw pipelines use view mask `(1 << view_count) - 1`.
    pub view_count: u32,
    /// Depth convention of the caller's projection (reverse-Z: near = 1, far = 0).
    pub reverse_z: bool,
    /// Directory with shader overrides (`sky_bake.frag`, ...). Missing files use the built-ins.
    pub shader_dir: Option<PathBuf>,
    /// TOML look parameters (see `env-params.toml`). Missing file = built-in defaults.
    pub params_path: Option<PathBuf>,
    /// Offer Afterglow beside the configured sky.
    pub prepare_afterglow: bool,
    /// Begin with Afterglow, if it is offered.
    pub start_afterglow: bool,
    /// Bake the first sky in [Env::new]. Else there is none until [Env::rebake_sky].
    pub bake_at_start: bool,
}

impl EnvConfig {
    pub fn new(color_format: vk::Format, depth_format: vk::Format) -> Self {
        Self {
            color_format,
            depth_format,
            view_count: 2,
            reverse_z: false,
            shader_dir: None,
            params_path: None,
            prepare_afterglow: false,
            start_afterglow: false,
            bake_at_start: true,
        }
    }
}

/// Per-view camera for `record_draw`, in the caller's world/stage space (y up, floor at
/// `grid.floor_y`). `view_proj` maps to Vulkan clip space (y down, depth 0..1 or reversed).
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub view_proj: Mat4,
    pub eye: Vec3,
}

/// What a (re)build did.
#[derive(Clone, Debug, Default)]
pub struct ReloadReport {
    /// Combined time of sky bakes, if any, and the last baked size.
    pub sky_bake: Option<(Duration, vk::Extent2D)>,
    /// Time spent compiling shaders and creating pipelines.
    pub compile: Duration,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Push {
    view_proj: [[f32; 16]; 2],
    eye: [[f32; 4]; 2],
}

pub struct Env {
    gpu: Gpu,
    active: Arc<Build>,
    retired: Vec<(u64, Arc<Build>)>,
    shared: Arc<Shared>,
    mode: EnvMode,
    afterglow: bool,
    rebake: Option<Rebake>,
    mtimes: Vec<Option<SystemTime>>,
    last_error: Option<String>,
    last_report: ReloadReport,
}

pub(crate) fn dither_for(format: vk::Format) -> (f32, f32) {
    use vk::Format as F;
    match format {
        F::R8G8B8A8_SRGB | F::B8G8R8A8_SRGB | F::A8B8G8R8_SRGB_PACK32 => (1.0, 255.0),
        F::R8G8B8A8_UNORM | F::B8G8R8A8_UNORM | F::A8B8G8R8_UNORM_PACK32 => (2.0, 255.0),
        F::A2B10G10R10_UNORM_PACK32 | F::A2R10G10B10_UNORM_PACK32 => (2.0, 1023.0),
        _ => (0.0, 1.0), // float formats: no dither needed
    }
}

impl Env {
    /// Create the environment and bake sky and grid. A broken override shader or params file
    /// does not fail startup: the built-ins are used and the error is kept in `last_error()`.
    pub fn new(ctx: &DeviceContext, cfg: EnvConfig) -> Result<Self, String> {
        assert!(cfg.view_count == 1 || cfg.view_count == 2, "view_count must be 1 or 2");
        let (mem_props, props) = unsafe {
            (
                ctx.instance.get_physical_device_memory_properties(ctx.physical_device),
                ctx.instance.get_physical_device_properties(ctx.physical_device),
            )
        };
        if props.limits.max_push_constants_size < std::mem::size_of::<Push>() as u32 {
            return Err(format!("need {} bytes of push constants", std::mem::size_of::<Push>()));
        }
        let fmt_ok = |f: vk::Format| {
            let p = unsafe { ctx.instance.get_physical_device_format_properties(ctx.physical_device, f) };
            p.optimal_tiling_features.contains(
                vk::FormatFeatureFlags::COLOR_ATTACHMENT
                    | vk::FormatFeatureFlags::SAMPLED_IMAGE
                    | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
            )
        };
        let sky_format = [vk::Format::B10G11R11_UFLOAT_PACK32, vk::Format::R16G16B16A16_SFLOAT]
            .into_iter()
            .find(|&f| fmt_ok(f))
            .ok_or("no float colour-attachment format for the sky")?;

        let gpu = Gpu::new(&ctx.device, ctx.queue, ctx.queue_family_index, mem_props, None)?;
        let shared = Arc::new(Shared::new(ctx, cfg, sky_format, mem_props, &props)?);
        let mtimes = shared.mtimes();
        let first = shared.build_from_disk(&gpu, None);
        let (active, last_report, last_error) = match first {
            Ok((build, report)) => (build, report, None),
            Err(e) => {
                log::error!("halcyon-env: {e}; using built-in shaders and parameters");
                let (build, report) = shared.build(&gpu, None, Sources::builtin(), Params::default(), &ShaderId::ALL)?;
                (build, report, Some(e))
            }
        };
        let afterglow = shared.starts_with_afterglow();
        Ok(Self {
            gpu, shared, active, retired: Vec::new(), mode: EnvMode::Home, afterglow, rebake: None, mtimes, last_error, last_report,
        })
    }

    pub fn set_mode(&mut self, mode: EnvMode) {
        self.mode = mode;
    }

    pub fn mode(&self) -> EnvMode {
        self.mode
    }

    pub fn has_afterglow(&self) -> bool {
        self.active.afterglow.is_some()
    }

    /// Select a sky without touching the queue. Returns the actual selection. It is seen once it is
    /// baked: see [Env::free_other_sky] and [Env::rebake_sky].
    pub fn set_afterglow(&mut self, enabled: bool) -> bool {
        self.afterglow = enabled && self.active.afterglow.is_some();
        self.afterglow
    }

    fn look(&self) -> &reload::Look {
        if self.afterglow && let Some(look) = &self.active.afterglow {
            return look;
        }
        &self.active.primary
    }

    /// The parameters of the currently displayed sky and grid.
    pub fn params(&self) -> &Params {
        &self.look().params
    }

    /// Error from the compatibility reload methods or startup.
    /// For worker reloads, report the error returned by the worker separately.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn last_report(&self) -> &ReloadReport {
        &self.last_report
    }

    /// A small, soft lighting map of the current sky (e.g. 256 x 128 for the glass material),
    /// computed on the CPU from `params().sky` in a few milliseconds: no GPU work, no queue
    /// access, callable from any thread. Stars and noise are averaged; a `sky_bake.frag`
    /// override is not reflected. See [`lighting_map`].
    pub fn lighting_map(&self, width: u32, height: u32) -> LightingMap {
        lighting::lighting_map(&self.params().sky, width, height)
    }

    /// The baked equirect sky (layout SHADER_READ_ONLY_OPTIMAL), e.g. for a blurred lighting map.
    /// None while it is freed.
    pub fn sky_image(&self) -> Option<(vk::Image, vk::ImageView, vk::Format, vk::Extent2D)> {
        let s = &self.look().baked.as_ref()?.sky;
        Some((s.image, s.view, s.format, s.extent))
    }

    /// The selected sky is there.
    pub fn has_sky(&self) -> bool {
        self.look().baked.is_some()
    }

    /// No sky is there, nor on its way.
    pub fn is_bare(&self) -> bool {
        self.rebake.is_none() && self.active.looks().all(|l| l.baked.is_none())
    }

    /// Gives the memory of the skies back, such as during a game. Nothing is drawn until
    /// [Env::rebake_sky] has made one again. `last_old_frame` as for [Env::apply_reload]; the
    /// memory is free after [Env::retire_completed].
    pub fn free_skies(&mut self, last_old_frame: u64) {
        self.rebake = None;
        if self.active.looks().any(|l| l.baked.is_some()) {
            self.keep_only(None, last_old_frame);
        }
    }

    /// Gives back the memory of the sky that isn't selected, if it is there.
    pub fn free_other_sky(&mut self, last_old_frame: u64) {
        if self.active.look(!self.afterglow).is_some_and(|l| l.baked.is_some()) {
            self.keep_only(Some(self.afterglow), last_old_frame);
        }
    }

    fn keep_only(&mut self, dusk: Option<bool>, last_old_frame: u64) {
        let less = Arc::new(self.active.with_only(dusk));
        let old = std::mem::replace(&mut self.active, less);
        self.retired.push((last_old_frame, old));
    }

    /// Bakes the selected sky on the render queue for about this long, and waits for it. True once it
    /// is there. Skies differ much in what they cost, and so do the parts of one.
    pub fn rebake_sky(&mut self, time: Duration) -> Result<bool, String> {
        if self.rebake.as_ref().is_none_or(|r| !r.is_for(&self.active, self.afterglow)) {
            self.rebake = Rebake::start(&self.shared, &self.gpu, &self.active, self.afterglow)?;
        }
        let Some(mut r) = self.rebake.take() else { return Ok(true) };
        let end = std::time::Instant::now() + time;
        let done = loop {
            // A few rows.
            if r.step(&self.gpu, 1 << 16)? {
                break true;
            }
            if std::time::Instant::now() >= end {
                break false;
            }
        };
        if done {
            // The outgoing build shares all it has with the new one.
            self.active = Arc::new(r.finish(&self.shared, &self.gpu, &self.active)?);
        } else {
            self.rebake = Some(r);
        }
        Ok(self.has_sky())
    }

    /// Re-read the shader files and the params file, recompile, and re-bake what changed.
    /// On any error the previous version stays in use and the error text is returned.
    /// This compatibility path blocks and requires exclusive access to all device queues.
    /// Prefer [Env::reload_worker] for live rendering.
    pub fn reload_shaders(&mut self) -> Result<ReloadReport, String> {
        self.mtimes = self.shared.mtimes();
        let result = self.shared.build_from_disk(&self.gpu, Some(&self.active)).and_then(|(build, report)| {
            unsafe { self.gpu.device.device_wait_idle() }.map_err(gpu::vkerr("device_wait_idle"))?;
            self.active = build;
            self.retired.clear();
            self.last_report = report.clone();
            Ok(report)
        });
        self.last_error = result.as_ref().err().cloned();
        result
    }

    /// Poll file modification times and call [Env::reload_shaders] if they changed.
    /// Prefer host file watching and [Env::reload_worker] for live rendering.
    pub fn poll_reload(&mut self) -> Option<Result<ReloadReport, String>> {
        if self.shared.mtimes() == self.mtimes {
            return None;
        }
        Some(self.reload_shaders())
    }

    /// Snapshot the active build on the frame thread and move the snapshot to a worker.
    /// Pass `None` to bake on the render queue or a dedicated queue from the same graphics family.
    ///
    /// # Safety
    /// The device must outlive the snapshot and any resulting job. While preparing, all host
    /// operations on the render queue must use `render_queue_lock`. A dedicated bake queue must
    /// belong to this device and graphics family and be reserved for this worker until it returns.
    /// Finish outstanding workers before calling the synchronous reload methods, reading the
    /// sky back, or dropping Env. Submit draws using these builds to the render queue.
    pub unsafe fn reload_worker(&self, bake_queue: Option<vk::Queue>, render_queue_lock: Arc<Mutex<()>>) -> ReloadWorker {
        ReloadWorker {
            shared: self.shared.clone(),
            base: self.active.clone(),
            bake_queue: bake_queue.unwrap_or(self.gpu.queue),
            render_queue_lock,
        }
    }

    /// Install a completed job between frames. No file I/O, queue calls or GPU waits.
    /// `last_old_frame` is the last submission serial that can reference the outgoing build,
    /// including any external use of [Env::sky_image].
    pub fn apply_reload(&mut self, job: ReloadJob, last_old_frame: u64) -> Result<ReloadReport, String> {
        if !Arc::ptr_eq(&job.base, &self.active.generation) {
            return Err("stale environment reload job".into());
        }
        if let Some(build) = job.build {
            let old = std::mem::replace(&mut self.active, build);
            self.retired.push((last_old_frame, old));
        }
        self.last_error = None;
        self.last_report = job.report.clone();
        Ok(job.report)
    }

    /// Release builds whose last use is at or before `completed_frame`. This never waits.
    ///
    /// # Safety
    /// All GPU uses through that serial must have finished, and commands referencing those
    /// builds must never be submitted again. Include external uses of [Env::sky_image].
    pub unsafe fn retire_completed(&mut self, completed_frame: u64) {
        self.retired.retain(|(last_use, _)| *last_use > completed_frame);
    }

    /// Record the sky and the floor grid. Call inside the caller's `cmd_begin_rendering` for the
    /// projection layer (view mask matching `view_count`, colour + depth attachments of the
    /// configured formats, depth cleared to "far"), before drawing any other 3D object.
    /// Sets viewport/scissor to `extent`. Draws nothing in `EnvMode::OverGame`, nor while the sky is
    /// freed.
    pub fn record_draw(&self, cmd: vk::CommandBuffer, extent: vk::Extent2D, views: &[View]) {
        if self.mode == EnvMode::OverGame || views.is_empty() {
            return;
        }
        let Some(baked) = &self.look().baked else { return };
        let v1 = views.get(1).unwrap_or(&views[0]);
        let push = Push {
            view_proj: [views[0].view_proj.to_cols_array(), v1.view_proj.to_cols_array()],
            eye: [views[0].eye.extend(1.0).to_array(), v1.eye.extend(1.0).to_array()],
        };
        let d = &self.gpu.device;
        unsafe {
            d.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport { x: 0.0, y: 0.0, width: extent.width as f32, height: extent.height as f32, min_depth: 0.0, max_depth: 1.0 }],
            );
            d.cmd_set_scissor(cmd, 0, &[vk::Rect2D { offset: vk::Offset2D::default(), extent }]);
            d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, self.shared.pipe_layout, 0, &[baked.bindings.set], &[]);
            d.cmd_push_constants(
                cmd,
                self.shared.pipe_layout,
                vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                0,
                std::slice::from_raw_parts(&push as *const _ as *const u8, std::mem::size_of::<Push>()),
            );
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.active.sky_pipe.handle);
            d.cmd_draw(cmd, 3, 1, 0, 0);
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.active.grid_pipe.handle);
            d.cmd_draw(cmd, 6, 1, 0, 0);
        }
    }

    /// Read the baked sky back as linear RGB f32, box-downscaled by `factor` (dev tooling).
    /// Call on the frame thread with exclusive queue access and no outstanding workers.
    pub fn read_sky(&self, factor: u32) -> Result<(u32, u32, Vec<f32>), String> {
        let sky = &self.look().baked.as_ref().ok_or("the sky is freed")?.sky;
        let (w, h) = (sky.extent.width, sky.extent.height);
        let bpp = if sky.format == vk::Format::R16G16B16A16_SFLOAT { 8 } else { 4 };
        let buf = self.gpu.create_host_buffer((w * h * bpp) as u64, vk::BufferUsageFlags::TRANSFER_DST)?;
        let d = &self.gpu.device;
        let r = self.gpu.submit_wait(|cmd| unsafe {
            let ro = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
            let src = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
            gpu::barrier(d, cmd, sky.image, gpu::color_range(0, 1), ro, src, vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::AccessFlags::SHADER_READ, vk::PipelineStageFlags::TRANSFER, vk::AccessFlags::TRANSFER_READ);
            d.cmd_copy_image_to_buffer(
                cmd,
                sky.image,
                src,
                buf.buffer,
                &[vk::BufferImageCopy {
                    image_subresource: vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, base_array_layer: 0, layer_count: 1 },
                    image_extent: vk::Extent3D { width: w, height: h, depth: 1 },
                    ..Default::default()
                }],
            );
            gpu::barrier(d, cmd, sky.image, gpu::color_range(0, 1), src, ro, vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::TRANSFER_READ, vk::PipelineStageFlags::FRAGMENT_SHADER, vk::AccessFlags::SHADER_READ);
        });
        r?;
        let texel = |x: u32, y: u32| -> [f32; 3] {
            let i = (y * w + x) as usize;
            unsafe {
                if bpp == 4 {
                    gpu::decode_b10g11r11(*(buf.ptr as *const u32).add(i))
                } else {
                    let p = (buf.ptr as *const u16).add(i * 4);
                    [gpu::half_to_f32(*p), gpu::half_to_f32(*p.add(1)), gpu::half_to_f32(*p.add(2))]
                }
            }
        };
        let f = factor.max(1);
        let (ow, oh) = (w / f, h / f);
        let mut out = vec![0f32; (ow * oh * 3) as usize];
        for oy in 0..oh {
            for ox in 0..ow {
                let mut acc = [0f32; 3];
                for y in 0..f {
                    for x in 0..f {
                        let t = texel(ox * f + x, oy * f + y);
                        for c in 0..3 {
                            acc[c] += t[c];
                        }
                    }
                }
                let o = ((oy * ow + ox) * 3) as usize;
                for c in 0..3 {
                    out[o + c] = acc[c] / (f * f) as f32;
                }
            }
        }
        Ok((ow, oh, out))
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // Callers quiesce queue access and finish any workers before dropping Env.
        unsafe { let _ = self.gpu.device.device_wait_idle(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_params_file_matches_builtin_defaults() {
        assert_eq!(Params::from_toml(Params::DEFAULT_TOML).unwrap(), Params::default());
    }

    #[test]
    fn afterglow_preserves_the_users_floor_and_resolution() {
        let base = Params::from_toml("[sky]\nresolution = 'low'\n[grid]\nresolution = 'high'\nfloor_y = -0.1\ngrid_opacity = 0.4").unwrap();
        let dusk = base.afterglow();
        assert!(!base.sky.clouds && dusk.sky.clouds);
        assert_eq!(dusk.sky.resolution, base.sky.resolution);
        assert_ne!(dusk.grid.color, base.grid.color);
        assert_eq!(dusk.grid, GridParams { color: dusk.grid.color, ..base.grid });
        let light = lighting_map(&dusk.sky, 256, 128);
        let sunset = light.rgba[56 * 256 + 115];
        assert!(sunset[0] > 3.0 * sunset[1] && sunset[0] > 3.0 * sunset[2]);
    }

    #[test]
    fn params_toml_round_trip() {
        let mut params = Params::default();
        params.sky.aurora[1].brightness = 0.42;
        params.sky.resolution = params::Resolution::Low;
        params.grid.floor_y = -0.1;
        assert_eq!(Params::from_toml(&toml::to_string(&params).unwrap()).unwrap(), params);
    }

    #[test]
    fn partial_params_file() {
        let p = Params::from_toml("[grid]\nopacity = 0.3\n").unwrap();
        assert_eq!(p.grid.opacity, 0.3);
        assert_eq!(p.sky, SkyParams::default());
        assert!(Params::from_toml("[grid]\nopacity_typo = 1\n").is_err());
    }

    #[test]
    fn builtin_shaders_compile() {
        Sources::builtin().compile(&ShaderId::ALL, None).unwrap();
    }
}
