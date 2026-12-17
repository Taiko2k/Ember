//! Prepare immutable builds on a worker and publish them to the render queue.

use crate::gpu::{self, BufferMemory, Gpu, Image, PipelineDesc};
use crate::params::{self, Resolution};
use crate::shaders::{self, Compiled, ShaderId, Sources};
use crate::{
    DeviceContext, EnvConfig, GridParams, Params, Push, ReloadReport, SkyParams, bake, dither_for,
};
use ash::vk;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

/// A snapshot of the last good environment. Move it to the worker and consume it once.
pub struct ReloadWorker {
    pub(super) shared: Arc<Shared>,
    pub(super) base: Arc<Build>,
    pub(super) bake_queue: vk::Queue,
    pub(super) render_queue_lock: Arc<Mutex<()>>,
}

/// A ready-to-apply build. All GPU work for it has completed before it is returned.
/// An unused job can be dropped on either thread while the Vulkan device is still alive.
pub struct ReloadJob {
    pub(super) base: Arc<()>,
    pub(super) build: Option<Arc<Build>>,
    pub(super) report: ReloadReport,
    _shared: Arc<Shared>,
}

impl ReloadWorker {
    /// Prepare a file reload on the worker. Paths may be absolute or relative to the process
    /// working directory and are matched lexically against the configured override paths.
    pub fn prepare_reload(self, changed: &[PathBuf]) -> Result<ReloadJob, String> {
        self.prepare(changed, None)
    }

    /// Prepare a programmatic look change on the worker. This leaves the TOML file untouched.
    pub fn set_params(self, params: Params) -> Result<ReloadJob, String> {
        self.prepare(&[], Some(params))
    }

    fn prepare(self, changed: &[PathBuf], params: Option<Params>) -> Result<ReloadJob, String> {
        let shared = &self.shared;
        let mut shaders = Vec::new();
        let mut sources = self.base.sources.clone();
        let changed = changed
            .iter()
            .map(|path| normalize(path))
            .collect::<Result<Vec<_>, _>>()?;
        if !changed.is_empty()
            && let Some(dir) = &shared.cfg.shader_dir
        {
            for id in ShaderId::ALL {
                let path = dir.join(id.file_name());
                if changed.contains(&normalize(&path)?) {
                    sources.load_shader(id, &path)?;
                    shaders.push(id);
                }
            }
        }
        let params_changed = match (&shared.cfg.params_path, &params) {
            (Some(path), None) if !changed.is_empty() => changed.contains(&normalize(path)?),
            _ => false,
        };
        let params = if params_changed {
            Some(shared.load_params()?)
        } else {
            params
        };
        let base = self.base.generation.clone();
        if shaders.is_empty() && params.as_ref().is_none_or(|p| p == &self.base.primary.params) {
            return Ok(ReloadJob {
                base,
                build: None,
                report: ReloadReport::default(),
                _shared: self.shared,
            });
        }

        let same_queue = self.bake_queue == shared.render_queue;
        let gpu = Gpu::new(
            &shared.device,
            self.bake_queue,
            shared.queue_family,
            shared.mem_props,
            same_queue.then(|| self.render_queue_lock.clone()),
        )?;
        let (build, report) = shared.build(
            &gpu,
            Some(&self.base),
            sources,
            params.unwrap_or_else(|| self.base.primary.params.clone()),
            &shaders,
        )?;
        if !same_queue && (report.sky_bake.is_some() || report.grid_bake.is_some()) {
            gpu.publish(shared.render_queue, &self.render_queue_lock)?;
        }
        Ok(ReloadJob {
            base,
            build: Some(build),
            report,
            _shared: self.shared,
        })
    }
}

fn normalize(path: &Path) -> Result<PathBuf, String> {
    // Unlike canonicalize this also matches an override after it has been deleted.
    let absolute = std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut normalized = PathBuf::new();
    for part in absolute.components() {
        if part == std::path::Component::ParentDir {
            normalized.pop();
        } else {
            normalized.push(part);
        }
    }
    Ok(normalized)
}

pub(super) struct Shared {
    device: ash::Device,
    cfg: EnvConfig,
    render_queue: vk::Queue,
    queue_family: u32,
    mem_props: vk::PhysicalDeviceMemoryProperties,
    sky_format: vk::Format,
    max_dim: u32,
    set_layout: vk::DescriptorSetLayout,
    pub(super) pipe_layout: vk::PipelineLayout,
    sky_sampler: vk::Sampler,
    grid_sampler: vk::Sampler,
}

pub(super) struct Build {
    pub(super) generation: Arc<()>,
    sources: Sources,
    compiled: Compiled,
    pub(super) primary: Look,
    pub(super) afterglow: Option<Look>,
    pub(super) sky_pipe: Arc<DrawPipeline>,
    pub(super) grid_pipe: Arc<DrawPipeline>,
    grid: Arc<Image>,
}

pub(super) struct Look {
    pub(super) params: Params,
    pub(super) bindings: Arc<DrawBindings>,
    pub(super) sky: Arc<Image>,
}

impl Shared {
    pub(super) fn new(
        ctx: &DeviceContext,
        cfg: EnvConfig,
        sky_format: vk::Format,
        mem_props: vk::PhysicalDeviceMemoryProperties,
        props: &vk::PhysicalDeviceProperties,
    ) -> Result<Self, String> {
        let d = &ctx.device;
        let mut shared = Self {
            device: d.clone(),
            cfg,
            render_queue: ctx.queue,
            queue_family: ctx.queue_family_index,
            mem_props,
            sky_format,
            max_dim: props.limits.max_image_dimension2_d,
            set_layout: vk::DescriptorSetLayout::null(),
            pipe_layout: vk::PipelineLayout::null(),
            sky_sampler: vk::Sampler::null(),
            grid_sampler: vk::Sampler::null(),
        };
        unsafe {
            let bindings = [
                vk::DescriptorSetLayoutBinding::default()
                    .binding(0)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(1)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(2)
                    .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT),
            ];
            shared.set_layout = d
                .create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                    None,
                )
                .map_err(gpu::vkerr("set layout"))?;
            let ranges = [vk::PushConstantRange {
                stage_flags: vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                offset: 0,
                size: std::mem::size_of::<Push>() as u32,
            }];
            let layouts = [shared.set_layout];
            shared.pipe_layout = d
                .create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default()
                        .set_layouts(&layouts)
                        .push_constant_ranges(&ranges),
                    None,
                )
                .map_err(gpu::vkerr("pipeline layout"))?;
            shared.sky_sampler = d
                .create_sampler(
                    &vk::SamplerCreateInfo::default()
                        .mag_filter(vk::Filter::LINEAR)
                        .min_filter(vk::Filter::LINEAR)
                        .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
                        .address_mode_u(vk::SamplerAddressMode::REPEAT)
                        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .max_lod(0.0),
                    None,
                )
                .map_err(gpu::vkerr("sampler"))?;
            let aniso = shared
                .cfg
                .max_anisotropy
                .min(props.limits.max_sampler_anisotropy);
            shared.grid_sampler = d
                .create_sampler(
                    &vk::SamplerCreateInfo::default()
                        .mag_filter(vk::Filter::LINEAR)
                        .min_filter(vk::Filter::LINEAR)
                        .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
                        .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .anisotropy_enable(aniso > 1.0)
                        .max_anisotropy(aniso.max(1.0))
                        .max_lod(vk::LOD_CLAMP_NONE),
                    None,
                )
                .map_err(gpu::vkerr("sampler"))?;
        }
        Ok(shared)
    }

    pub(super) fn mtimes(&self) -> Vec<Option<SystemTime>> {
        shaders::mtimes(
            self.cfg.shader_dir.as_deref(),
            self.cfg.params_path.as_deref(),
        )
    }

    fn load_params(&self) -> Result<Params, String> {
        let Some(path) = &self.cfg.params_path else {
            return Ok(Params::default());
        };
        match std::fs::read_to_string(path) {
            Ok(text) => Params::from_toml(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Params::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub(super) fn build_from_disk(
        &self,
        gpu: &Gpu,
        old: Option<&Build>,
    ) -> Result<(Arc<Build>, ReloadReport), String> {
        let mut sources = Sources::builtin();
        if let Some(dir) = &self.cfg.shader_dir {
            for id in ShaderId::ALL {
                sources.load_shader(id, &dir.join(id.file_name()))?;
            }
        }
        self.build(gpu, old, sources, self.load_params()?, &ShaderId::ALL)
    }

    pub(super) fn build(
        &self,
        gpu: &Gpu,
        old: Option<&Build>,
        sources: Sources,
        params: Params,
        shaders: &[ShaderId],
    ) -> Result<(Arc<Build>, ReloadReport), String> {
        use ShaderId::*;
        let t = Instant::now();
        let compiled = sources.compile(shaders, old.map(|old| &old.compiled))?;
        let draw = |vert, frag, grid, previous: Option<&Arc<DrawPipeline>>| match previous {
            Some(pipe) if !shaders.contains(&vert) && !shaders.contains(&frag) => Ok(pipe.clone()),
            _ => self
                .draw_pipeline(gpu, &compiled, vert, frag, grid)
                .map(Arc::new),
        };
        let sky_pipe = draw(SkyDrawVert, SkyDrawFrag, false, old.map(|b| &b.sky_pipe))?;
        let grid_pipe = draw(GridDrawVert, GridDrawFrag, true, old.map(|b| &b.grid_pipe))?;
        let mut report = ReloadReport {
            compile: if shaders.is_empty() {
                Default::default()
            } else {
                t.elapsed()
            },
            ..ReloadReport::default()
        };

        let same_bake_shader = |b: &Build, frag| {
            [FullscreenVert, frag]
                .into_iter()
                .all(|id| sources.get(id) == b.sources.get(id))
        };
        let grid = if let Some(old) = old.filter(|b| {
            grid_bake_params(&b.primary.params.grid) == grid_bake_params(&params.grid)
                && same_bake_shader(b, GridBake)
        }) {
            old.grid.clone()
        } else {
            let t = Instant::now();
            let img = self
                .bake_grid(gpu, &compiled, &params.grid)
                .map_err(|e| format!("grid bake: {e}"))?;
            report.grid_bake = Some((t.elapsed(), img.extent));
            Arc::new(img)
        };
        let (dm, ds) = dither_for(self.cfg.color_format);
        let same_grid = old.is_some_and(|b| Arc::ptr_eq(&grid, &b.grid));
        let same_shader = old.is_some_and(|b| same_bake_shader(b, SkyBake));
        let mut look = |params: Params, previous: Option<&Look>| -> Result<Look, String> {
            let sky = match previous {
                Some(prev) if same_shader && prev.params.sky == params.sky => prev.sky.clone(),
                _ => {
                    let t = Instant::now();
                    let img = self.bake_sky(gpu, &compiled, &params.sky)
                        .map_err(|e| format!("sky bake: {e}"))?;
                    let elapsed = report.sky_bake.map_or(std::time::Duration::ZERO, |(time, _)| time) + t.elapsed();
                    report.sky_bake = Some((elapsed, img.extent));
                    Arc::new(img)
                }
            };
            let draw = params::draw_gpu(&params.grid, dm, ds);
            let bindings = match previous {
                Some(prev) if same_grid && Arc::ptr_eq(&sky, &prev.sky)
                    && draw.v == params::draw_gpu(&prev.params.grid, dm, ds).v => prev.bindings.clone(),
                _ => Arc::new(DrawBindings::new(self, gpu, &sky, &grid, &draw)?),
            };
            Ok(Look { params, bindings, sky })
        };
        let primary = look(params, old.map(|b| &b.primary))?;
        let afterglow = if self.cfg.prepare_afterglow {
            match look(primary.params.afterglow(), old.and_then(|b| b.afterglow.as_ref())) {
                Ok(dusk) => Some(dusk),
                // Don't lose a working pair on hot reload. At startup allow
                // devices with insufficient VRAM to run with the primary sky.
                Err(e) if old.is_some_and(|b| b.afterglow.is_some()) => return Err(e),
                Err(e) => {
                    log::warn!("Afterglow unavailable: {e}");
                    None
                }
            }
        } else {
            None
        };
        Ok((
            Arc::new(Build {
                generation: Arc::new(()),
                sources,
                compiled,
                primary,
                afterglow,
                sky_pipe,
                grid_pipe,
                grid,
            }),
            report,
        ))
    }

    fn draw_pipeline(
        &self,
        gpu: &Gpu,
        c: &Compiled,
        vert: ShaderId,
        frag: ShaderId,
        grid: bool,
    ) -> Result<DrawPipeline, String> {
        let has_depth = grid && self.cfg.depth_format != vk::Format::UNDEFINED;
        let desc = PipelineDesc {
            vert: c.get(vert),
            frag: c.get(frag),
            layout: self.pipe_layout,
            color_format: self.cfg.color_format,
            depth_format: self.cfg.depth_format,
            view_mask: (1 << self.cfg.view_count) - 1,
            blend: grid.then_some((vk::BlendFactor::ONE, vk::BlendFactor::ONE_MINUS_SRC_ALPHA)),
            depth_test: has_depth.then_some(if self.cfg.reverse_z {
                vk::CompareOp::GREATER_OR_EQUAL
            } else {
                vk::CompareOp::LESS_OR_EQUAL
            }),
            depth_write: has_depth,
        };
        let handle = gpu::create_pipeline(gpu, &desc)?;
        Ok(DrawPipeline {
            device: self.device.clone(),
            handle,
        })
    }

    fn sizes(&self, res: Resolution, high: vk::Extent2D, low: vk::Extent2D) -> Vec<vk::Extent2D> {
        let fits = |e: vk::Extent2D| e.width.max(e.height) <= self.max_dim;
        match res {
            Resolution::High => vec![high],
            Resolution::Low => vec![low],
            Resolution::Auto => [high, low].into_iter().filter(|&e| fits(e)).collect(),
        }
    }

    fn bake_sky(&self, gpu: &Gpu, c: &Compiled, p: &SkyParams) -> Result<Image, String> {
        let mut last = String::from("no usable size");
        for ext in self.sizes(
            p.resolution,
            vk::Extent2D {
                width: 8192,
                height: 4096,
            },
            vk::Extent2D {
                width: 4096,
                height: 4096,
            },
        ) {
            let img = match gpu.create_image(
                self.sky_format,
                ext,
                1,
                vk::ImageUsageFlags::COLOR_ATTACHMENT
                    | vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::TRANSFER_SRC,
            ) {
                Ok(i) => i,
                Err(e) => {
                    log::warn!("sky {}x{}: {e}, trying smaller", ext.width, ext.height);
                    last = e;
                    continue;
                }
            };
            let gpu_params = p.gpu(ext.width, ext.height);
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    &gpu_params as *const _ as *const u8,
                    std::mem::size_of_val(&gpu_params),
                )
            };
            let r = bake::render_fullscreen(
                gpu,
                c.get(ShaderId::FullscreenVert),
                c.get(ShaderId::SkyBake),
                bytes,
                &img,
            )
            .and_then(|_| bake::finish_image(gpu, &img));
            r?;
            return Ok(img);
        }
        Err(last)
    }

    fn bake_grid(&self, gpu: &Gpu, c: &Compiled, p: &GridParams) -> Result<Image, String> {
        let mut last = String::from("no usable size");
        for ext in self.sizes(
            p.resolution,
            vk::Extent2D {
                width: 8192,
                height: 8192,
            },
            vk::Extent2D {
                width: 5120,
                height: 5120,
            },
        ) {
            let mips = 32 - ext.width.leading_zeros();
            let img = match gpu.create_image(
                vk::Format::R8_UNORM,
                ext,
                mips,
                vk::ImageUsageFlags::COLOR_ATTACHMENT
                    | vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::TRANSFER_DST,
            ) {
                Ok(i) => i,
                Err(e) => {
                    log::warn!("grid {}^2: {e}, trying smaller", ext.width);
                    last = e;
                    continue;
                }
            };
            let gp = p.bake_gpu(ext.width);
            let bytes = unsafe {
                std::slice::from_raw_parts(&gp as *const _ as *const u8, std::mem::size_of_val(&gp))
            };
            let r = bake::render_fullscreen(
                gpu,
                c.get(ShaderId::FullscreenVert),
                c.get(ShaderId::GridBake),
                bytes,
                &img,
            )
            .and_then(|_| bake::finish_image(gpu, &img));
            r?;
            return Ok(img);
        }
        Err(last)
    }
}

fn grid_bake_params(grid: &GridParams) -> (Resolution, f32, f32, f32, f32) {
    (
        grid.resolution,
        grid.size,
        grid.cell,
        grid.line_width,
        grid.eye_height,
    )
}

impl Drop for Shared {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_sampler(self.sky_sampler, None);
            self.device.destroy_sampler(self.grid_sampler, None);
            self.device.destroy_pipeline_layout(self.pipe_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}

pub(super) struct DrawPipeline {
    device: ash::Device,
    pub(super) handle: vk::Pipeline,
}

impl Drop for DrawPipeline {
    fn drop(&mut self) {
        unsafe { self.device.destroy_pipeline(self.handle, None) };
    }
}

pub(super) struct DrawBindings {
    device: ash::Device,
    pool: vk::DescriptorPool,
    pub(super) set: vk::DescriptorSet,
    uniform: BufferMemory,
}

impl Drop for DrawBindings {
    fn drop(&mut self) {
        unsafe { self.device.destroy_descriptor_pool(self.pool, None) };
    }
}

impl DrawBindings {
    fn new(
        shared: &Shared,
        gpu: &Gpu,
        sky: &Image,
        grid: &Image,
        draw: &params::DrawGpu,
    ) -> Result<Self, String> {
        let d = &gpu.device;
        let buf = gpu.create_host_buffer(
            std::mem::size_of_val(draw) as u64,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
        )?;
        unsafe {
            std::ptr::copy_nonoverlapping(
                draw as *const _ as *const u8,
                buf.ptr,
                std::mem::size_of_val(draw),
            );
        }
        let sizes = [
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
                descriptor_count: 2,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::UNIFORM_BUFFER,
                descriptor_count: 1,
            },
        ];
        let mut bindings = Self {
            device: d.clone(),
            pool: unsafe {
                d.create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(1)
                        .pool_sizes(&sizes),
                    None,
                )
            }
            .map_err(gpu::vkerr("descriptor pool"))?,
            set: vk::DescriptorSet::null(),
            uniform: buf.unmap(),
        };
        bindings.set = unsafe {
            d.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(bindings.pool)
                    .set_layouts(&[shared.set_layout]),
            )
        }
        .map_err(gpu::vkerr("descriptor set"))?[0];

        let sky = [vk::DescriptorImageInfo {
            sampler: shared.sky_sampler,
            image_view: sky.view,
            image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        }];
        let grid = [vk::DescriptorImageInfo {
            sampler: shared.grid_sampler,
            image_view: grid.view,
            image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        }];
        let ubo = [vk::DescriptorBufferInfo {
            buffer: bindings.uniform.buffer,
            offset: 0,
            range: vk::WHOLE_SIZE,
        }];
        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(bindings.set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .image_info(&sky),
            vk::WriteDescriptorSet::default()
                .dst_set(bindings.set)
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .image_info(&grid),
            vk::WriteDescriptorSet::default()
                .dst_set(bindings.set)
                .dst_binding(2)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .buffer_info(&ubo),
        ];
        unsafe { d.update_descriptor_sets(&writes, &[]) };
        Ok(bindings)
    }
}
