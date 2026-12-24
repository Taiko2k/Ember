//! Photographs, thumbnails and covers: decoded already, on whatever thread that suits, and each in an
//! image of its own with mip levels. The graphics card scales them, so showing one costs the frame
//! no more than a copy, and they can't push the letters and icons out of the atlas.

use super::*;

/// Longest side, px.
const LARGEST: usize = 2048;
/// Images stay for so many bytes, and so many of them; those that were drawn last.
const KEEP: u64 = 96 << 20;
pub(super) const MOST: usize = 256;
/// One is taken a little sharper than the mip levels would have it.
const SHARPER: f32 = 0.4;

/// A decoded picture. RGBA8; the colours are premultiplied in linear light and encoded as sRGB, as
/// the renderer's images hold them.
pub struct Picture {
    size: [u32; 2],
    rgba: Vec<u8>,
}

impl Picture {
    /// From straight sRGB. Much too large ones are halved.
    pub fn new(mut w: usize, mut h: usize, mut rgba: Vec<u8>) -> Option<Self> {
        if w == 0 || h == 0 || rgba.len() != w.checked_mul(h)?.checked_mul(4)? {
            return None;
        }
        while w.max(h) > LARGEST {
            (w, h, rgba) = halve(w, h, &rgba);
        }
        for p in rgba.chunks_exact_mut(4).filter(|p| p[3] < 255) {
            let alpha = f32::from(p[3]) / 255.0;
            for c in &mut p[..3] {
                *c = (lin_to_srgb(srgb_to_lin(f32::from(*c) / 255.0) * alpha) * 255.0).round() as u8;
            }
        }
        Some(Self { size: [w as u32, h as u32], rgba })
    }

    pub fn from_png(png: &[u8]) -> Option<Self> {
        let (w, h, rgba) = icons::decode_png(png)?;
        Self::new(w as usize, h as usize, rgba)
    }

    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    fn levels(&self) -> u32 {
        self.size[0].max(self.size[1]).ilog2() + 1
    }
}

fn halve(w: usize, h: usize, px: &[u8]) -> (usize, usize, Vec<u8>) {
    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
    let mut out = Vec::with_capacity(nw * nh * 4);
    for y in 0..nh {
        for x in 0..nw {
            for c in 0..4 {
                let at = |dx: usize, dy: usize| u32::from(px[((y * 2 + dy).min(h - 1) * w + (x * 2 + dx).min(w - 1)) * 4 + c]);
                out.push(((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1)) / 4) as u8);
            }
        }
    }
    (nw, nh, out)
}

fn lin_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

/// On the graphics card.
pub(super) struct Held {
    pub img: Img,
    pub set: vk::DescriptorSet,
    size: [u32; 2],
    bytes: u64,
    /// The last display list that showed it.
    used: u64,
}

/// Where a picture goes in a square of this size, px: from its corner, how large, and the mip level.
pub(super) fn fit([w, h]: [u32; 2], side: f32) -> ([f32; 2], [f32; 2], f32) {
    let scale = side / w.max(h) as f32;
    let size = [w, h].map(|v| (v as f32 * scale).round().max(1.0));
    (size.map(|v| ((side - v) * 0.5).round()), size, (-scale.log2() - SHARPER).max(0.0))
}

impl Renderer {
    /// The size of a picture that is ready to be drawn. None: it is not a picture, but an icon.
    pub(super) fn hold(&mut self, id: &str, stats: &mut RenderStats) -> Res<Option<[u32; 2]>> {
        if let Some(p) = self.pictures.get_mut(id) {
            p.used = self.lists;
            return Ok(Some(p.size));
        }
        let Some(p) = self.source.picture(id) else { return Ok(None) };
        self.make_room(p.rgba.len() as u64 * 4 / 3);
        let held = self.upload(&p)?;
        stats.pictures_uploaded += 1;
        self.pictures.insert(id.to_owned(), held);
        Ok(Some(p.size))
    }

    /// Those that are no longer to be had go first, then those that nothing has shown for the longest
    /// time. What this display list shows stays.
    fn make_room(&mut self, bytes: u64) {
        let mut all: u64 = bytes + self.pictures.values().map(|p| p.bytes).sum::<u64>();
        while all > KEEP || self.pictures.len() >= MOST {
            let (source, lists) = (&mut self.source, self.lists);
            let Some(id) = self.pictures.iter().filter(|p| p.1.used != lists).min_by_key(|p| (source.picture(p.0).is_some(), p.1.used)).map(|p| p.0.clone()) else { return };
            let p = self.pictures.remove(&id).unwrap();
            all -= p.bytes;
            self.picture_uploads.retain(|u| u.image != p.img.image);
            // Every display list has been waited for.
            unsafe { self.free_picture(p) };
        }
    }

    pub(super) unsafe fn free_picture(&self, p: Held) {
        unsafe {
            let _ = self.ctx.device.free_descriptor_sets(self.picture_pool, &[p.set]);
            self.free_image(&p.img);
        }
    }

    pub(super) unsafe fn free_image(&self, i: &Img) {
        unsafe {
            self.ctx.device.destroy_image_view(i.view, None);
            self.ctx.device.destroy_image(i.image, None);
            self.ctx.device.free_memory(i.memory, None);
        }
    }

    /// Its set for [`Self::picture_layout`].
    pub(super) fn picture_set(&self, view: vk::ImageView) -> Res<vk::DescriptorSet> {
        let layouts = [self.picture_layout];
        let info = vk::DescriptorSetAllocateInfo::default().descriptor_pool(self.picture_pool).set_layouts(&layouts);
        let set = unsafe { self.ctx.device.allocate_descriptor_sets(&info) }.map_err(vk_err("picture set"))?[0];
        let image = [vk::DescriptorImageInfo::default().sampler(self.picture_sampler).image_view(view).image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let write = vk::WriteDescriptorSet::default().dst_set(set).dst_binding(0).descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).image_info(&image);
        unsafe { self.ctx.device.update_descriptor_sets(&[write], &[]) };
        Ok(set)
    }

    /// The pixels wait in memory of their own until the next commands go to the graphics card.
    fn upload(&mut self, p: &Picture) -> Res<Held> {
        let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC;
        let img = self.make_image_levels(vk::Format::R8G8B8A8_SRGB, p.size[0], p.size[1], p.levels(), usage)?;
        let set = match self.picture_set(img.view) {
            Ok(set) => set,
            Err(e) => {
                unsafe { self.free_image(&img) };
                return Err(e);
            }
        };
        let held = Held { img, set, size: p.size, bytes: p.rgba.len() as u64 * 4 / 3, used: self.lists };
        if self.picture_bytes + p.rgba.len() > PICTURE_STAGING {
            self.flush_pictures()?;
        }
        unsafe { std::ptr::copy_nonoverlapping(p.rgba.as_ptr(), self.picture_staging.ptr.add(self.picture_bytes), p.rgba.len()) };
        self.picture_uploads.push(Fresh { image: held.img.image, size: p.size, levels: p.levels(), from: self.picture_bytes as u64 });
        self.picture_bytes += p.rgba.len();
        Ok(held)
    }

    /// Not even one display list's fit into the memory at once.
    fn flush_pictures(&mut self) -> Res<()> {
        let done = self.submit_wait(|cmd| self.record_pictures(cmd));
        self.pictures_sent();
        done
    }

    pub(super) fn pictures_sent(&mut self) {
        self.picture_uploads.clear();
        self.picture_bytes = 0;
    }

    /// Copies the new ones, and makes each level from the one before.
    pub(super) fn record_pictures(&self, cmd: vk::CommandBuffer) {
        use vk::{AccessFlags as A, ImageLayout as L, PipelineStageFlags as S};
        let d = &self.ctx.device;
        let layers = |level| vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: level, base_array_layer: 0, layer_count: 1 };
        for u in &self.picture_uploads {
            let turn = |first, count, old, new, (from, before): (S, A), (to, after): (S, A)| {
                let b = vk::ImageMemoryBarrier::default()
                    .image(u.image)
                    .subresource_range(vk::ImageSubresourceRange { base_mip_level: first, level_count: count, ..range() })
                    .old_layout(old)
                    .new_layout(new)
                    .src_access_mask(before)
                    .dst_access_mask(after)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED);
                unsafe { d.cmd_pipeline_barrier(cmd, from, to, vk::DependencyFlags::empty(), &[], &[], &[b]) };
            };
            let copy = vk::BufferImageCopy::default().buffer_offset(u.from).image_subresource(layers(0)).image_extent(vk::Extent3D { width: u.size[0], height: u.size[1], depth: 1 });
            turn(0, u.levels, L::UNDEFINED, L::TRANSFER_DST_OPTIMAL, (S::TOP_OF_PIPE, A::empty()), (S::TRANSFER, A::TRANSFER_WRITE));
            unsafe { d.cmd_copy_buffer_to_image(cmd, self.picture_staging.buffer, u.image, L::TRANSFER_DST_OPTIMAL, &[copy]) };
            let corner = |level: u32| vk::Offset3D { x: (u.size[0] >> level).max(1) as i32, y: (u.size[1] >> level).max(1) as i32, z: 1 };
            for level in 1..u.levels {
                turn(level - 1, 1, L::TRANSFER_DST_OPTIMAL, L::TRANSFER_SRC_OPTIMAL, (S::TRANSFER, A::TRANSFER_WRITE), (S::TRANSFER, A::TRANSFER_READ));
                let blit = vk::ImageBlit { src_subresource: layers(level - 1), src_offsets: [vk::Offset3D::default(), corner(level - 1)], dst_subresource: layers(level), dst_offsets: [vk::Offset3D::default(), corner(level)] };
                unsafe { d.cmd_blit_image(cmd, u.image, L::TRANSFER_SRC_OPTIMAL, u.image, L::TRANSFER_DST_OPTIMAL, &[blit], vk::Filter::LINEAR) };
            }
            let read = (S::FRAGMENT_SHADER, A::SHADER_READ);
            if u.levels > 1 {
                turn(0, u.levels - 1, L::TRANSFER_SRC_OPTIMAL, L::SHADER_READ_ONLY_OPTIMAL, (S::TRANSFER, A::TRANSFER_READ), read);
            }
            turn(u.levels - 1, 1, L::TRANSFER_DST_OPTIMAL, L::SHADER_READ_ONLY_OPTIMAL, (S::TRANSFER, A::TRANSFER_WRITE), read);
        }
    }
}

/// Waits for the next commands.
pub(super) struct Fresh {
    image: vk::Image,
    size: [u32; 2],
    levels: u32,
    from: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_checked_premultiplied_and_not_too_large() {
        assert!(Picture::new(2, 2, vec![0; 15]).is_none() && Picture::new(0, 2, vec![]).is_none());
        let p = Picture::new(2, 1, vec![255, 128, 0, 255, 255, 255, 255, 128]).unwrap();
        assert_eq!(p.rgba[..4], [255, 128, 0, 255]);
        assert_eq!(p.rgba[4..], [188, 188, 188, 128], "half as bright in linear light");
        let p = Picture::new(5000, 3, [9, 9, 9, 255].repeat(15000)).unwrap();
        assert_eq!((p.size, p.levels()), ([1250, 1], 11));
        assert!(p.rgba.chunks(4).all(|p| p == [9, 9, 9, 255]));
    }

    #[test]
    fn it_fits_into_the_middle_of_its_square() {
        assert_eq!(fit([200, 100], 400.0), ([0.0, 100.0], [400.0, 200.0], 0.0));
        let (at, size, level) = fit([400, 800], 100.0);
        assert_eq!((at, size), ([25.0, 0.0], [50.0, 100.0]));
        assert!((level - (3.0 - SHARPER)).abs() < 1e-5);
    }
}
