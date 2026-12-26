//! One-off bake passes: render a fullscreen fragment shader into an image in row stripes
//! (each stripe its own submission so a slow GPU never hits a driver timeout). The stripes can be
//! spread over frames.

use crate::gpu::{barrier, color_range, create_pipeline, vkerr, Buffer, Gpu, Image, PipelineDesc};
use ash::vk;

/// Renders a fragment shader over an image, a part at a time.
pub(crate) struct Baker {
    device: ash::Device,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    view: vk::ImageView,
    _params: Buffer,
    /// Only taken at the end.
    img: Option<Image>,
    /// The rows that are done.
    y: u32,
}

impl Drop for Baker {
    fn drop(&mut self) {
        let d = &self.device;
        // Every part is waited for.
        unsafe {
            d.destroy_image_view(self.view, None);
            d.destroy_pipeline(self.pipeline, None);
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_descriptor_pool(self.pool, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}

impl Baker {
    /// `frag` over all of `img`, with `ubo` bound at set 0 binding 0.
    pub fn new(gpu: &Gpu, vert: &[u32], frag: &[u32], ubo: &[u8], img: Image) -> Result<Self, String> {
        let (image, format) = (img.image, img.format);
        let d = &gpu.device;
        let buf = gpu.create_host_buffer(ubo.len().max(16) as u64, vk::BufferUsageFlags::UNIFORM_BUFFER)?;
        unsafe { std::ptr::copy_nonoverlapping(ubo.as_ptr(), buf.ptr, ubo.len()) };
        let bi = [vk::DescriptorBufferInfo { buffer: buf.buffer, offset: 0, range: vk::WHOLE_SIZE }];
        // What there is of it is destroyed with it, whatever happens.
        let mut b = Self {
            device: d.clone(),
            set_layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            set: vk::DescriptorSet::null(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            view: vk::ImageView::null(),
            _params: buf,
            y: 0,
            img: Some(img),
        };
        unsafe {
            let bindings = [vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
            b.set_layout = d
                .create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)
                .map_err(vkerr("bake set layout"))?;
            let sizes = [vk::DescriptorPoolSize { ty: vk::DescriptorType::UNIFORM_BUFFER, descriptor_count: 1 }];
            b.pool = d
                .create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&sizes), None)
                .map_err(vkerr("bake pool"))?;
            let layouts = [b.set_layout];
            b.set = d
                .allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(b.pool).set_layouts(&layouts))
                .map_err(vkerr("bake set"))?[0];
            d.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(b.set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                    .buffer_info(&bi)],
                &[],
            );
            b.layout = d
                .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts), None)
                .map_err(vkerr("bake pipeline layout"))?;
            b.pipeline = create_pipeline(
                gpu,
                &PipelineDesc {
                    vert,
                    frag,
                    layout: b.layout,
                    color_format: format,
                    depth_format: vk::Format::UNDEFINED,
                    view_mask: 0,
                    blend: None,
                    depth_test: None,
                    depth_write: false,
                },
            )?;
            b.view = d
                .create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(format)
                        .subresource_range(color_range(0, 1)),
                    None,
                )
                .map_err(vkerr("bake view"))?;
        }
        Ok(b)
    }

    /// Draws about as many texels more, and waits for them. True once the image is complete; it is
    /// SHADER_READ_ONLY then.
    pub fn step(&mut self, gpu: &Gpu, texels: u32) -> Result<bool, String> {
        let d = &gpu.device;
        let img = self.img.as_ref().expect("taken only with the baker");
        let (w, h) = (img.extent.width, img.extent.height);
        let sh = (texels / w).max(1).min(h - self.y);
        if sh > 0 {
            gpu.submit_wait(|cmd| unsafe {
                if self.y == 0 {
                    barrier(
                        d,
                        cmd,
                        img.image,
                        color_range(0, 1),
                        vk::ImageLayout::UNDEFINED,
                        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                        vk::PipelineStageFlags::TOP_OF_PIPE,
                        vk::AccessFlags::empty(),
                        vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                        vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                    );
                }
                let area = vk::Rect2D { offset: vk::Offset2D { x: 0, y: self.y as i32 }, extent: vk::Extent2D { width: w, height: sh } };
                let att = [vk::RenderingAttachmentInfo::default()
                    .image_view(self.view)
                    .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                    .load_op(vk::AttachmentLoadOp::DONT_CARE)
                    .store_op(vk::AttachmentStoreOp::STORE)];
                d.cmd_begin_rendering(cmd, &vk::RenderingInfo::default().render_area(area).layer_count(1).color_attachments(&att));
                d.cmd_set_viewport(cmd, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: w as f32, height: h as f32, min_depth: 0.0, max_depth: 1.0 }]);
                d.cmd_set_scissor(cmd, 0, &[area]);
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
                d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[self.set], &[]);
                d.cmd_draw(cmd, 3, 1, 0, 0);
                d.cmd_end_rendering(cmd);
            })?;
            self.y += sh;
            if self.y == h {
                finish_image(gpu, img)?;
            }
        }
        Ok(self.y == h)
    }

    /// Once it is complete.
    pub fn into_image(mut self) -> Image {
        self.img.take().expect("taken only here")
    }
}

/// COLOR_ATTACHMENT_OPTIMAL -> SHADER_READ_ONLY.
fn finish_image(gpu: &Gpu, img: &Image) -> Result<(), String> {
    gpu.submit_wait(|cmd| {
        barrier(
            &gpu.device,
            cmd,
            img.image,
            color_range(0, 1),
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::AccessFlags::SHADER_READ,
        );
    })
}
