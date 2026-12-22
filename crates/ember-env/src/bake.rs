//! One-off bake passes: render a fullscreen fragment shader into an image in row stripes
//! (each stripe its own submission so a slow GPU never hits a driver timeout).

use crate::gpu::{barrier, color_range, create_pipeline, vkerr, Gpu, Image, PipelineDesc};
use ash::vk;

/// Render `frag` over `img` with `ubo` bound at set 0 binding 0.
/// Leaves it in COLOR_ATTACHMENT_OPTIMAL.
pub(crate) fn render_fullscreen(gpu: &Gpu, vert: &[u32], frag: &[u32], ubo: &[u8], img: &Image) -> Result<(), String> {
    let d = &gpu.device;
    let buf = gpu.create_host_buffer(ubo.len().max(16) as u64, vk::BufferUsageFlags::UNIFORM_BUFFER)?;
    unsafe { std::ptr::copy_nonoverlapping(ubo.as_ptr(), buf.ptr, ubo.len()) };

    // Everything created below is destroyed at the end, whatever happens.
    let mut set_layout = vk::DescriptorSetLayout::null();
    let mut pool = vk::DescriptorPool::null();
    let mut layout = vk::PipelineLayout::null();
    let mut pipeline = vk::Pipeline::null();
    let mut view = vk::ImageView::null();

    let result = (|| -> Result<(), String> {
        unsafe {
            let bindings = [vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
            set_layout = d
                .create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)
                .map_err(vkerr("bake set layout"))?;
            let sizes = [vk::DescriptorPoolSize { ty: vk::DescriptorType::UNIFORM_BUFFER, descriptor_count: 1 }];
            pool = d
                .create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&sizes), None)
                .map_err(vkerr("bake pool"))?;
            let layouts = [set_layout];
            let set = d
                .allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&layouts))
                .map_err(vkerr("bake set"))?[0];
            let bi = [vk::DescriptorBufferInfo { buffer: buf.buffer, offset: 0, range: vk::WHOLE_SIZE }];
            d.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                    .buffer_info(&bi)],
                &[],
            );
            layout = d
                .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts), None)
                .map_err(vkerr("bake pipeline layout"))?;
            pipeline = create_pipeline(
                gpu,
                &PipelineDesc {
                    vert,
                    frag,
                    layout,
                    color_format: img.format,
                    depth_format: vk::Format::UNDEFINED,
                    view_mask: 0,
                    blend: None,
                    depth_test: None,
                    depth_write: false,
                },
            )?;
            view = d
                .create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(img.image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(img.format)
                        .subresource_range(color_range(0, 1)),
                    None,
                )
                .map_err(vkerr("bake view"))?;

            let (w, h) = (img.extent.width, img.extent.height);
            // Let render submissions interleave with smaller stripes on a shared queue.
            let stripe_texels = if gpu.shares_queue() { 1 << 18 } else { 4 << 20 };
            let rows = (stripe_texels / w).clamp(1, h);
            let mut y = 0;
            while y < h {
                let sh = rows.min(h - y);
                let first = y == 0;
                gpu.submit_wait(|cmd| {
                    if first {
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
                    let area = vk::Rect2D { offset: vk::Offset2D { x: 0, y: y as i32 }, extent: vk::Extent2D { width: w, height: sh } };
                    let att = [vk::RenderingAttachmentInfo::default()
                        .image_view(view)
                        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                        .load_op(vk::AttachmentLoadOp::DONT_CARE)
                        .store_op(vk::AttachmentStoreOp::STORE)];
                    d.cmd_begin_rendering(cmd, &vk::RenderingInfo::default().render_area(area).layer_count(1).color_attachments(&att));
                    d.cmd_set_viewport(cmd, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: w as f32, height: h as f32, min_depth: 0.0, max_depth: 1.0 }]);
                    d.cmd_set_scissor(cmd, 0, &[area]);
                    d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
                    d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, layout, 0, &[set], &[]);
                    d.cmd_draw(cmd, 3, 1, 0, 0);
                    d.cmd_end_rendering(cmd);
                })?;
                y += sh;
            }
            Ok(())
        }
    })();

    unsafe {
        d.destroy_image_view(view, None);
        d.destroy_pipeline(pipeline, None);
        d.destroy_pipeline_layout(layout, None);
        d.destroy_descriptor_pool(pool, None);
        d.destroy_descriptor_set_layout(set_layout, None);
    }
    result
}

/// COLOR_ATTACHMENT_OPTIMAL -> SHADER_READ_ONLY.
pub(crate) fn finish_image(gpu: &Gpu, img: &Image) -> Result<(), String> {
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
