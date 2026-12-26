//! The moving pictures of open video files: each is one image that lies on the middle sheet of its
//! object. It is made once, and a new frame is copied into it by the frame's own commands, from the
//! memory that the decoder wrote it to ([`crate::gfx::film`]). Drawn like the sheets themselves:
//! into the lasers layer, or as a layer of its own.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::Result;
use ash::vk;
use glam::{Quat, Vec2, Vec3};
use halcyon_proto::{ModuleId, PanelId};

use crate::film::Shown;
use crate::gfx::device::VkContext;
use crate::gfx::image::range;
use crate::xr::layers::Layer;
use crate::xr::swapchain::{Chain, Factory};

/// As ffmpeg writes it, whatever the swapchains have.
const FORMAT: vk::Format = vk::Format::R8G8B8A8_SRGB;

type Key = (ModuleId, PanelId);

/// Images of films that are gone stay for the next one, which is often as large: making one can cost
/// more than a frame has. So many of them, and so long.
const SPARE: usize = 2;
const SPARE_TIME: Duration = Duration::from_secs(20);

/// The large preview with its film, and what it stands in front of, are a family of their own, with an even number that no file object has.
pub const FAMILY: u64 = u64::MAX - 1;

/// A picture and where it is.
pub struct Screen {
    /// The sheet it lies on.
    pub on: Key,
    pub shown: Shown,
    pub pos: Vec3,
    pub rot: Quat,
    pub size_m: Vec2,
    /// Of the curve it lies on; 0 is flat.
    pub radius: f32,
    pub opacity: f32,
}

struct Canvas {
    chain: Chain,
    /// Of [`Factory::Local`].
    local: bool,
    screen: Screen,
    /// The frame that is in the image.
    drawn: Option<u64>,
}

#[derive(Default)]
pub struct Films {
    canvases: BTreeMap<Key, Canvas>,
    spare: Vec<(Chain, bool, Instant)>,
    /// No image could be made for one: that is said once.
    refused: bool,
}

impl Films {
    /// Follows the open films. `force`: copy all again. `local`: those of file objects are drawn
    /// into another layer.
    pub fn sync(&mut self, f: &Factory, local: bool, vkc: &VkContext, screens: Vec<Screen>, force: bool) -> Result<()> {
        let mut old = std::mem::take(&mut self.canvases);
        let now = Instant::now();
        for screen in screens {
            let local = local && screen.on.0 == crate::files::MODULE;
            let extent = vk::Extent2D { width: screen.shown.size.0, height: screen.shown.size.1 };
            let mut canvas = match old.remove(&screen.on) {
                Some(c) if c.chain.extent == extent && c.local == local => {
                    // The same number of another film is another frame.
                    let drawn = c.drawn.filter(|_| std::sync::Arc::ptr_eq(&c.screen.shown.store, &screen.shown.store));
                    Canvas { chain: c.chain, local, screen, drawn }
                }
                other => {
                    self.spare.extend(other.map(|c| (c.chain, c.local, now)));
                    let made = match self.spare.iter().position(|s| s.0.extent == extent && s.1 == local) {
                        Some(i) => Ok(self.spare.remove(i).0),
                        None => Chain::new(if local { &Factory::Local } else { f }, vkc, FORMAT, extent, 1, true),
                    };
                    match made {
                        Ok(chain) => Canvas { chain, local, screen, drawn: None },
                        Err(e) => {
                            if !std::mem::replace(&mut self.refused, true) {
                                log::warn!("[film] no image for it: {e:#}");
                            }
                            continue;
                        }
                    }
                }
            };
            if force || canvas.drawn != Some(canvas.screen.shown.serial) {
                canvas.chain.acquire()?;
            }
            self.canvases.insert(canvas.screen.on, canvas);
        }
        self.spare.extend(old.into_values().map(|c| (c.chain, c.local, now)));
        // The oldest are first. Nothing is in flight here.
        let many = self.spare.len().saturating_sub(SPARE);
        let old = self.spare.iter().take_while(|s| now - s.2 > SPARE_TIME).count().max(many);
        for (chain, ..) in self.spare.drain(..old) {
            chain.destroy(&vkc.device);
        }
        Ok(())
    }

    /// Whether [`Self::record`] has anything to do.
    pub fn has_new(&self) -> bool {
        self.canvases.values().any(|c| c.chain.acquired.is_some())
    }

    /// Copies the new frames. Outside of a render pass, before anything reads them.
    pub fn record(&mut self, d: &ash::Device, cmd: vk::CommandBuffer) {
        for c in self.canvases.values_mut().filter(|c| c.chain.acquired.is_some()) {
            let image = c.chain.image();
            let shown = &c.screen.shown;
            let (buffer, each) = shown.store.buffer();
            let barrier = |from, to, src: (vk::PipelineStageFlags2, vk::AccessFlags2), dst: (vk::PipelineStageFlags2, vk::AccessFlags2)| {
                [vk::ImageMemoryBarrier2::default()
                    .src_stage_mask(src.0)
                    .src_access_mask(src.1)
                    .dst_stage_mask(dst.0)
                    .dst_access_mask(dst.1)
                    .old_layout(from)
                    .new_layout(to)
                    .image(image)
                    .subresource_range(range(vk::ImageAspectFlags::COLOR, 1))]
            };
            use vk::{AccessFlags2 as A, ImageLayout as L, PipelineStageFlags2 as S};
            let before = barrier(L::UNDEFINED, L::TRANSFER_DST_OPTIMAL, (S::ALL_COMMANDS, A::MEMORY_WRITE), (S::COPY, A::TRANSFER_WRITE));
            // The sheets are left in this layout too.
            let after = barrier(L::TRANSFER_DST_OPTIMAL, L::COLOR_ATTACHMENT_OPTIMAL, (S::COPY, A::TRANSFER_WRITE), (S::ALL_COMMANDS, A::MEMORY_READ | A::MEMORY_WRITE));
            let region = vk::BufferImageCopy {
                buffer_offset: each * shown.place as u64,
                image_subresource: vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, base_array_layer: 0, layer_count: 1 },
                image_extent: vk::Extent3D { width: shown.size.0, height: shown.size.1, depth: 1 },
                ..Default::default()
            };
            unsafe {
                d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&before));
                d.cmd_copy_buffer_to_image(cmd, buffer, image, L::TRANSFER_DST_OPTIMAL, &[region]);
                d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&after));
            }
            c.drawn = Some(shown.serial);
        }
    }

    pub fn release(&mut self) -> Result<()> {
        for c in self.canvases.values_mut() {
            c.chain.release()?;
        }
        Ok(())
    }

    pub fn on(&self, sheet: Key) -> Option<(&Chain, &Screen)> {
        self.canvases.get(&sheet).map(|c| (&c.chain, &c.screen))
    }

    /// As a layer of its own, which can't be see-through: while its object is, it is left out.
    pub fn layer(&self, sheet: Key, family: u64, popup: bool) -> Option<Layer<'_>> {
        let (chain, s) = self.on(sheet).filter(|c| c.1.opacity >= 1.0)?;
        let used = (chain.extent.width, chain.extent.height);
        Some(Layer::Panel { chain, used, pos: s.pos, rot: s.rot, size: s.size_m.into(), radius: s.radius, family, popup })
    }

    pub fn destroy(&mut self, d: &ash::Device) {
        let used = std::mem::take(&mut self.canvases).into_values().map(|c| c.chain);
        for chain in used.chain(self.spare.drain(..).map(|s| s.0)) {
            chain.destroy(d);
        }
    }
}
