//! OpenVR enqueues copies on our queue after the host frame fence. Signal a
//! second fence after those calls before any chain can be replaced or redrawn.
use super::overlays::Texture;
use crate::gfx::{
    device::VkContext,
    image::{GpuImage, HostBuffer, barriers, transition},
};
use anyhow::Result;
use ash::vk;

pub struct Transfers {
    device: ash::Device,
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    pending: bool,
    images: Vec<GpuImage>,
}
impl Transfers {
    pub fn new(vk: &VkContext) -> Result<Self> {
        unsafe {
            let device = vk.device.clone();
            let pool = device.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(vk.queue_family),
                None,
            )?;
            let cmd = device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .command_buffer_count(1),
            )?[0];
            let fence = device.create_fence(&vk::FenceCreateInfo::default(), None)?;
            Ok(Self {
                device,
                pool,
                cmd,
                fence,
                pending: false,
                images: vec![],
            })
        }
    }
    pub(super) fn record(
        &self,
        vk: &VkContext,
        commands: impl FnOnce(&ash::Device, vk::CommandBuffer),
    ) -> Result<()> {
        unsafe {
            self.device
                .reset_command_pool(self.pool, vk::CommandPoolResetFlags::empty())?;
            self.device.begin_command_buffer(
                self.cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            commands(&self.device, self.cmd);
            self.device.end_command_buffer(self.cmd)?;
            let info = [vk::CommandBufferSubmitInfo::default().command_buffer(self.cmd)];
            self.device.queue_submit2(
                vk.queue,
                &[vk::SubmitInfo2::default().command_buffer_infos(&info)],
                vk::Fence::null(),
            )?;
        }
        Ok(())
    }
    pub fn upload(
        &mut self,
        vk: &VkContext,
        extent: vk::Extent2D,
        pixels: &[u8],
    ) -> Result<Texture> {
        let format = vk::Format::R8G8B8A8_UNORM;
        assert_eq!(pixels.len(), (extent.width * extent.height * 4) as usize);
        let img = GpuImage::new(
            vk,
            format,
            extent,
            vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST,
        )?;
        let image = img.image;
        self.images.push(img);
        let stage = HostBuffer::new(vk, pixels.len() as u64, vk::BufferUsageFlags::TRANSFER_SRC)?;
        unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), stage.ptr, pixels.len()) };
        self.record(vk, |d, cmd| unsafe {
            let dst = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
            barriers(
                d,
                cmd,
                &[transition(image, 1, vk::ImageLayout::UNDEFINED, dst)],
            );
            let region = vk::BufferImageCopy::default()
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(vk::Extent3D {
                    width: extent.width,
                    height: extent.height,
                    depth: 1,
                });
            d.cmd_copy_buffer_to_image(cmd, stage.buffer, image, dst, &[region]);
            barriers(
                d,
                cmd,
                &[transition(
                    image,
                    1,
                    dst,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                )],
            );
        })?;
        unsafe {
            self.device.queue_wait_idle(vk.queue)?;
            stage.destroy(&self.device);
        }
        Ok(Texture {
            image,
            extent,
            format,
        })
    }
    pub fn panels(&self, vk: &VkContext, images: &[vk::Image]) -> Result<()> {
        // filter.rs and UiGfx::render discard old contents and leave COLOR_ATTACHMENT.
        // The eye compositor restores this layout after debug captures as well.
        let b: Vec<_> = images
            .iter()
            .map(|&image| {
                transition(
                    image,
                    1,
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                )
            })
            .collect();
        self.record(vk, |d, cmd| unsafe { barriers(d, cmd, &b) })
    }
    pub fn signal(&mut self, vk: &VkContext) -> Result<()> {
        unsafe {
            self.device.queue_submit2(vk.queue, &[], self.fence)?;
        }
        self.pending = true;
        Ok(())
    }
    pub fn wait(&mut self) -> Result<()> {
        if self.pending {
            unsafe {
                self.device.wait_for_fences(&[self.fence], true, u64::MAX)?;
                self.device.reset_fences(&[self.fence])?;
            }
            self.pending = false;
        }
        Ok(())
    }
}
impl Drop for Transfers {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            for image in &self.images {
                image.destroy(&self.device);
            }
            self.device.destroy_fence(self.fence, None);
            self.device.destroy_command_pool(self.pool, None);
        }
    }
}
