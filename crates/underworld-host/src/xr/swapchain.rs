//! A swapchain the renderer draws into: an OpenXR swapchain, or (for `--headless`) one local
//! image with the same interface. Acquire/release are tracked so the debug composite knows
//! which image of each layer was drawn this frame.

use anyhow::Result;
use ash::vk::{self, Handle};
use openxr as xr;
use openxr::sys;
use openxr::sys::Handle as _;

use super::instance;
use crate::gfx::device::VkContext;
use crate::gfx::image::{GpuImage, is_depth, range};

enum Backing {
    Xr(xr::Swapchain<xr::Vulkan>),
    Local(GpuImage),
}

pub struct Chain {
    backing: Backing,
    pub images: Vec<vk::Image>,
    pub views: Vec<vk::ImageView>,
    pub extent: vk::Extent2D,
    #[allow(dead_code)]
    pub format: vk::Format,
    #[allow(dead_code)]
    pub layers: u32,
    /// Index of the image acquired this frame.
    pub acquired: Option<usize>,
    /// Index of the image released last (what the compositor shows).
    pub last: Option<usize>,
    pub generation: u64,
    /// Last generation transitioned for OpenVR. A weak reference disambiguates recycled VkImage handles.
    #[cfg(feature = "openvr")]
    pub exported: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

/// Where swapchains come from.
pub enum Factory<'a> {
    Xr(&'a xr::Session<xr::Vulkan>),
    Local,
    #[cfg(feature = "openvr")]
    OpenVr,
}

impl Chain {
    pub fn new(f: &Factory, vkc: &VkContext, format: vk::Format, extent: vk::Extent2D, layers: u32, sampled: bool) -> Result<Self> {
        let depth = is_depth(format);
        let aspect = if depth { vk::ImageAspectFlags::DEPTH } else { vk::ImageAspectFlags::COLOR };
        match f {
            Factory::Xr(session) => {
                let usage = if depth {
                    xr::SwapchainUsageFlags::DEPTH_STENCIL_ATTACHMENT
                } else if sampled {
                    xr::SwapchainUsageFlags::COLOR_ATTACHMENT | xr::SwapchainUsageFlags::SAMPLED | xr::SwapchainUsageFlags::TRANSFER_SRC | xr::SwapchainUsageFlags::TRANSFER_DST
                } else {
                    xr::SwapchainUsageFlags::COLOR_ATTACHMENT | xr::SwapchainUsageFlags::TRANSFER_SRC
                };
                let handle = session.create_swapchain(&xr::SwapchainCreateInfo {
                    create_flags: xr::SwapchainCreateFlags::EMPTY,
                    usage_flags: usage,
                    format: format.as_raw() as u32,
                    sample_count: 1,
                    width: extent.width,
                    height: extent.height,
                    face_count: 1,
                    array_size: layers,
                    mip_count: 1,
                })?;
                let images: Vec<vk::Image> = handle.enumerate_images()?.into_iter().map(vk::Image::from_raw).collect();
                let views = images
                    .iter()
                    .map(|&img| unsafe {
                        vkc.device.create_image_view(
                            &vk::ImageViewCreateInfo::default()
                                .image(img)
                                .view_type(if layers > 1 { vk::ImageViewType::TYPE_2D_ARRAY } else { vk::ImageViewType::TYPE_2D })
                                .format(format)
                                .subresource_range(range(aspect, layers)),
                            None,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Self { backing: Backing::Xr(handle), images, views, extent, format, layers, acquired: None, last: None, generation: 0, #[cfg(feature = "openvr")] exported: Default::default() })
            }
            _ => {
                let usage = if depth {
                    vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
                } else {
                    vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST
                };
                let img = GpuImage::with_layers(vkc, format, extent, layers, usage)?;
                Ok(Self { images: vec![img.image], views: vec![img.view], backing: Backing::Local(img), extent, format, layers, acquired: None, last: None, generation: 0, #[cfg(feature = "openvr")] exported: Default::default() })
            }
        }
    }

    pub fn acquire(&mut self) -> Result<usize> {
        let i = match &self.backing {
            Backing::Xr(h) => instance::acquire(h)?,
            Backing::Local(_) => 0,
        };
        self.acquired = Some(i);
        Ok(i)
    }

    pub fn release(&mut self) -> Result<()> {
        if let Some(i) = self.acquired.take() {
            if let Backing::Xr(h) = &self.backing {
                instance::release(h)?;
            }
            self.last = Some(i);
            self.generation = self.generation.wrapping_add(1);
        }
        Ok(())
    }

    pub fn image(&self) -> vk::Image {
        self.images[self.acquired.expect("acquired")]
    }

    pub fn view(&self) -> vk::ImageView {
        self.views[self.acquired.expect("acquired")]
    }

    pub fn raw(&self) -> sys::Swapchain {
        match &self.backing {
            Backing::Xr(h) => h.as_raw(),
            Backing::Local(_) => sys::Swapchain::NULL,
        }
    }

    /// Destroys the views (and a local image). Nothing may be in flight.
    pub fn destroy(self, d: &ash::Device) {
        match self.backing {
            Backing::Xr(h) => {
                for v in &self.views {
                    unsafe { d.destroy_image_view(*v, None) };
                }
                drop(h);
            }
            Backing::Local(img) => unsafe { img.destroy(d) },
        }
    }
}
