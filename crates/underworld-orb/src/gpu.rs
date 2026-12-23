use crate::{DeviceContext, OrbConfig, PUSH_BYTES, RadianceTexture, Theme};
use ash::vk;

pub(crate) const DRAW_STAGES: vk::ShaderStageFlags = vk::ShaderStageFlags::from_raw(
    vk::ShaderStageFlags::VERTEX.as_raw() | vk::ShaderStageFlags::FRAGMENT.as_raw(),
);

pub(crate) struct Shared {
    pub device: ash::Device,
    pub cfg: OrbConfig,
    layouts: [Layout; 2],
    sampler: vk::Sampler,
    memory: vk::PhysicalDeviceMemoryProperties,
}

#[derive(Clone, Copy, Default)]
struct Layout {
    pipeline: vk::PipelineLayout,
    set: vk::DescriptorSetLayout,
}

impl Shared {
    pub fn new(ctx: &DeviceContext, cfg: OrbConfig) -> Result<Self, String> {
        let props = unsafe {
            ctx.instance
                .get_physical_device_properties(ctx.physical_device)
        };
        if props.limits.max_push_constants_size < PUSH_BYTES {
            return Err(format!(
                "underworld-orb requires {PUSH_BYTES} bytes of push constants"
            ));
        }
        let mut shared = Self {
            device: ctx.device.clone(),
            cfg,
            layouts: [Layout::default(); 2],
            sampler: vk::Sampler::null(),
            memory: unsafe {
                ctx.instance
                    .get_physical_device_memory_properties(ctx.physical_device)
            },
        };
        let bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
        ];
        let d = &shared.device;
        unsafe {
            for (i, layout) in shared.layouts.iter_mut().enumerate() {
                layout.set = d
                    .create_descriptor_set_layout(
                        &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings[..=i]),
                        None,
                    )
                    .map_err(vkerr("create_descriptor_set_layout"))?;
                layout.pipeline = d
                    .create_pipeline_layout(
                        &vk::PipelineLayoutCreateInfo::default()
                            .set_layouts(&[layout.set])
                            .push_constant_ranges(&[vk::PushConstantRange {
                                stage_flags: DRAW_STAGES,
                                offset: 0,
                                size: PUSH_BYTES,
                            }]),
                        None,
                    )
                    .map_err(vkerr("create_pipeline_layout"))?;
            }
            shared.sampler = d
                .create_sampler(
                    &vk::SamplerCreateInfo::default()
                        .mag_filter(vk::Filter::LINEAR)
                        .min_filter(vk::Filter::LINEAR)
                        .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
                        .address_mode_u(vk::SamplerAddressMode::REPEAT)
                        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .max_lod(vk::LOD_CLAMP_NONE),
                    None,
                )
                .map_err(vkerr("create_sampler"))?;
        }
        Ok(shared)
    }

    pub fn bindings(
        &self,
        theme: &Theme,
        radiance: Option<RadianceTexture>,
    ) -> Result<Bindings, String> {
        let mut b = Bindings {
            device: self.device.clone(),
            pool: vk::DescriptorPool::null(),
            set: vk::DescriptorSet::null(),
            uniform: vk::Buffer::null(),
            memory: vk::DeviceMemory::null(),
        };
        let data = theme.gpu();
        let size = size_of_val(&data) as vk::DeviceSize;
        let variant = usize::from(radiance.is_some());
        let d = &self.device;
        unsafe {
            b.uniform = d
                .create_buffer(
                    &vk::BufferCreateInfo::default()
                        .size(size)
                        .usage(vk::BufferUsageFlags::UNIFORM_BUFFER),
                    None,
                )
                .map_err(vkerr("create theme buffer"))?;
            let req = d.get_buffer_memory_requirements(b.uniform);
            let flags =
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let memory_type = (0..self.memory.memory_type_count)
                .find(|&i| {
                    req.memory_type_bits & (1 << i) != 0
                        && self.memory.memory_types[i as usize]
                            .property_flags
                            .contains(flags)
                })
                .ok_or("underworld-orb needs coherent host-visible uniform memory")?;
            b.memory = d
                .allocate_memory(
                    &vk::MemoryAllocateInfo::default()
                        .allocation_size(req.size)
                        .memory_type_index(memory_type),
                    None,
                )
                .map_err(vkerr("allocate theme buffer"))?;
            d.bind_buffer_memory(b.uniform, b.memory, 0)
                .map_err(vkerr("bind theme buffer"))?;
            let mapped = d
                .map_memory(b.memory, 0, size, vk::MemoryMapFlags::empty())
                .map_err(vkerr("map theme buffer"))?;
            std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), mapped.cast(), size as usize);
            d.unmap_memory(b.memory);

            let sizes = [
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::UNIFORM_BUFFER,
                    descriptor_count: 1,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
                    descriptor_count: 1,
                },
            ];
            b.pool = d
                .create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .pool_sizes(&sizes[..=variant])
                        .max_sets(1),
                    None,
                )
                .map_err(vkerr("create_descriptor_pool"))?;
            b.set = d
                .allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(b.pool)
                        .set_layouts(&[self.layouts[variant].set]),
                )
                .map_err(vkerr("allocate_descriptor_sets"))?[0];
            let buffer = [vk::DescriptorBufferInfo::default()
                .buffer(b.uniform)
                .range(size)];
            let mut writes = vec![
                vk::WriteDescriptorSet::default()
                    .dst_set(b.set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                    .buffer_info(&buffer),
            ];
            let image;
            if let Some(texture) = radiance {
                image = [vk::DescriptorImageInfo::default()
                    .sampler(self.sampler)
                    .image_view(texture.view)
                    .image_layout(texture.layout)];
                writes.push(
                    vk::WriteDescriptorSet::default()
                        .dst_set(b.set)
                        .dst_binding(1)
                        .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                        .image_info(&image),
                );
            }
            d.update_descriptor_sets(&writes, &[]);
        }
        Ok(b)
    }

    pub fn pipeline(&self, vert: &[u32], frag: &[u32], radiance: bool) -> Result<Pipeline, String> {
        let shader_module = |code| unsafe {
            self.device
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(code), None)
                .map(|handle| ShaderModule {
                    device: &self.device,
                    handle,
                })
                .map_err(vkerr("create_shader_module"))
        };
        let vert = shader_module(vert)?;
        let frag = shader_module(frag)?;
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vert.handle)
                .name(c"main"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(frag.handle)
                .name(c"main"),
        ];
        let vertex = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_STRIP);
        let viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .line_width(1.0);
        let samples = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(true)
            .depth_compare_op(if self.cfg.reverse_z {
                vk::CompareOp::GREATER_OR_EQUAL
            } else {
                vk::CompareOp::LESS_OR_EQUAL
            });
        let attachment = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::ONE)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachment);
        let states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&states);
        let formats = [self.cfg.color_format];
        let mut rendering = vk::PipelineRenderingCreateInfo::default()
            .view_mask(self.cfg.view_mask())
            .color_attachment_formats(&formats)
            .depth_attachment_format(self.cfg.depth_format);
        let layout = self.layouts[usize::from(radiance)].pipeline;
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&rasterization)
            .multisample_state(&samples)
            .depth_stencil_state(&depth)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(layout)
            .push_next(&mut rendering);
        let result = unsafe {
            self.device
                .create_graphics_pipelines(vk::PipelineCache::null(), &[info], None)
        };
        result
            .map(|handles| Pipeline {
                device: self.device.clone(),
                handle: handles[0],
                layout,
            })
            .map_err(|(handles, e)| {
                for handle in handles {
                    unsafe { self.device.destroy_pipeline(handle, None) };
                }
                format!("create_graphics_pipelines: {e:?}")
            })
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_sampler(self.sampler, None);
            for layout in self.layouts {
                self.device.destroy_pipeline_layout(layout.pipeline, None);
                self.device.destroy_descriptor_set_layout(layout.set, None);
            }
        }
    }
}

struct ShaderModule<'a> {
    device: &'a ash::Device,
    handle: vk::ShaderModule,
}

impl Drop for ShaderModule<'_> {
    fn drop(&mut self) {
        unsafe { self.device.destroy_shader_module(self.handle, None) };
    }
}

pub(crate) struct Pipeline {
    device: ash::Device,
    pub handle: vk::Pipeline,
    pub layout: vk::PipelineLayout,
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        unsafe { self.device.destroy_pipeline(self.handle, None) };
    }
}

pub(crate) struct Bindings {
    device: ash::Device,
    pool: vk::DescriptorPool,
    pub set: vk::DescriptorSet,
    uniform: vk::Buffer,
    memory: vk::DeviceMemory,
}

impl Drop for Bindings {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device.destroy_buffer(self.uniform, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

fn vkerr(context: &str) -> impl Fn(vk::Result) -> String + '_ {
    move |error| format!("{context}: {error:?}")
}
