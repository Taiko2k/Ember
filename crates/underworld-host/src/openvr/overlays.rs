//! One retained world overlay per visible panel. Keep the Vulkan layout state on
//! the chain so an overlay can be evicted and recreated without a redraw.
use super::{
    api::OverlayApi,
    math::{Params, panel_to_overlay},
};
use crate::xr::layers::Layer;
use anyhow::Result;
use ash::vk::{self, Handle};
use glam::Vec3;
use std::{
    collections::HashMap,
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub const BASE_PANELS: u32 = 100;
// Leave four pointer overlays, two dashboard handles and two spare slots.
pub const LIMIT: usize = underworld_openvr_sys::k_unMaxOverlayCount as usize - 8;
const TTL: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Panel(u64, usize),
    Beam(usize),
    Ring(usize),
    /// Slot outline, piece.
    Border(usize, usize),
}

impl Key {
    pub fn name(self) -> String {
        let id = match self {
            Self::Panel(id, 0) => format!("p{id:x}"),
            Self::Panel(id, n) => format!("p{id:x}.{n}"),
            Self::Beam(h) => format!("beam{h}"),
            Self::Ring(h) => format!("ring{h}"),
            Self::Border(s, n) => format!("border{s}.{n}"),
        };
        format!("org.underworld.host.{id}")
    }
}

#[derive(Clone, Copy)]
pub struct Texture {
    pub image: vk::Image,
    pub extent: vk::Extent2D,
    pub format: vk::Format,
}

pub struct Item<'a> {
    pub key: Key,
    pub params: Params,
    pub color: Vec3,
    pub order: u32,
    pub texture: Texture,
    pub generation: u64,
    pub exported: Option<&'a Arc<AtomicU64>>,
}

pub fn panels<'a>(layers: &[Layer<'a>]) -> Vec<Item<'a>> {
    let mut items = Vec::new();
    // Placeholder icons can reuse a chain in several slots. Give each slot a handle.
    let mut occurrences = HashMap::new();
    for l in layers {
        let Layer::Panel {
            chain,
            used,
            pos,
            rot,
            size,
            radius,
            ..
        } = l
        else {
            continue;
        };
        let image = chain.images[0];
        let n = occurrences.entry(image).or_insert(0);
        let key = Key::Panel(image.as_raw(), *n);
        *n += 1;
        items.push(Item {
            key,
            params: panel_to_overlay(*pos, *rot, *size, *radius, *used, chain.extent),
            order: BASE_PANELS + items.len() as u32,
            color: Vec3::ONE,
            texture: Texture {
                image,
                extent: chain.extent,
                format: chain.format,
            },
            generation: chain.generation,
            exported: Some(&chain.exported),
        });
    }
    if items.len() > LIMIT {
        log::warn!(
            "{} panels exceed SteamVR budget, dropping farthest",
            items.len()
        );
        items.drain(..items.len() - LIMIT);
        for (i, item) in items.iter_mut().enumerate() {
            item.order = BASE_PANELS + i as u32;
        }
    }
    items
}

struct Entry {
    handle: u64,
    lifetime: Option<Weak<AtomicU64>>,
    generation: u64,
    params: Params,
    color: Vec3,
    order: u32,
    hidden: Option<Instant>,
}

#[derive(Debug, Clone, Copy)]
pub enum Change {
    Pose(underworld_openvr_sys::HmdMatrix34_t),
    Width(f32),
    Curvature(f32),
    Bounds([f32; 4]),
    Aspect(f32),
    Order(u32),
    Color(Vec3),
    Visible(bool),
}

fn changes(
    old: Option<&Entry>,
    item: &Item,
    mut set: impl FnMut(Change) -> Result<()>,
) -> Result<(Params, Vec3)> {
    // Compare against the last values actually sent, so slow movement accumulates.
    let mut sent = old.map_or(item.params, |e| e.params);
    let mut color = old.map_or(item.color, |e| e.color);
    let p = item.params;
    let changed = |a: f32, b: f32| (a - b).abs() > 1e-5;
    if old.is_none_or(|e| {
        e.params
            .pose
            .m
            .iter()
            .flatten()
            .zip(p.pose.m.iter().flatten())
            .any(|(&a, &b)| changed(a, b))
    }) {
        set(Change::Pose(p.pose))?;
        sent.pose = p.pose;
    }
    if old.is_none_or(|e| changed(e.params.width, p.width)) {
        set(Change::Width(p.width))?;
        sent.width = p.width;
    }
    if old.is_none_or(|e| changed(e.params.curvature, p.curvature)) {
        set(Change::Curvature(p.curvature))?;
        sent.curvature = p.curvature;
    }
    if old.is_none_or(|e| {
        e.params
            .bounds
            .iter()
            .zip(p.bounds)
            .any(|(&a, b)| changed(a, b))
    }) {
        set(Change::Bounds(p.bounds))?;
        sent.bounds = p.bounds;
    }
    if old.is_none_or(|e| changed(e.params.aspect, p.aspect)) {
        set(Change::Aspect(p.aspect))?;
        sent.aspect = p.aspect;
    }
    if old.is_none_or(|e| e.order != item.order) {
        set(Change::Order(item.order))?;
    }
    if old.is_none_or(|e| !e.color.abs_diff_eq(item.color, 1e-5)) {
        set(Change::Color(item.color))?;
        color = item.color;
    }
    Ok((sent, color))
}

#[derive(Default)]
pub struct Pool(HashMap<Key, Entry>);
impl Pool {
    pub fn submit(
        &mut self,
        api: &mut impl OverlayApi,
        items: &[Item],
        hidden: bool,
        now: Instant,
    ) -> Result<()> {
        let seen = |k: &Key| items.iter().any(|i| i.key == *k);
        let mut remaining = self.0.keys().filter(|k| !seen(k)).count() + items.len();
        for (key, e) in &mut self.0 {
            if !seen(key) && e.hidden.is_none() {
                api.set(e.handle, Change::Visible(false))?;
                e.hidden = Some(now);
            }
        }
        if !hidden {
            self.0.retain(|k, e| {
                let gone = e.lifetime.as_ref().is_some_and(|w| w.strong_count() == 0);
                let expired = e.hidden.is_some_and(|t| now.duration_since(t) >= TTL);
                if gone || (!seen(k) && (expired || remaining > LIMIT + 4)) {
                    api.destroy(e.handle);
                    remaining = remaining.saturating_sub(1);
                    false
                } else {
                    true
                }
            });
        }
        let mut dirty: Vec<_> = items
            .iter()
            .filter(|i| {
                i.exported
                    .is_some_and(|s| s.load(Ordering::Relaxed) != i.generation)
            })
            .map(|i| i.texture.image)
            .collect();
        dirty.sort_unstable();
        dirty.dedup();
        if !dirty.is_empty() {
            api.transition(&dirty)?;
        }
        for item in items {
            if let Some(s) = item.exported {
                s.store(item.generation, Ordering::Relaxed);
            }
            let old = self.0.get(&item.key);
            let handle = match old {
                Some(e) => e.handle,
                None => api.create(item.key)?,
            };
            let update = (|| {
                let sent = changes(old, item, |change| api.set(handle, change))?;
                if old.is_none_or(|e| e.generation != item.generation) {
                    api.texture(handle, item.texture)?;
                }
                if old.is_none_or(|e| e.hidden.is_some()) {
                    api.set(handle, Change::Visible(true))?;
                }
                Ok::<_, anyhow::Error>(sent)
            })();
            if update.is_err() && old.is_none() {
                api.destroy(handle);
            }
            let (params, color) = update?;
            self.0.insert(
                item.key,
                Entry {
                    handle,
                    lifetime: item.exported.map(Arc::downgrade),
                    generation: item.generation,
                    params,
                    color,
                    order: item.order,
                    hidden: None,
                },
            );
        }
        Ok(())
    }
    pub fn destroy(&mut self, api: &super::api::Api) {
        for (_, e) in self.0.drain() {
            api.destroy_overlay(e.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;

    #[derive(Default)]
    struct RecordingOverlayApi(Vec<String>);
    impl OverlayApi for RecordingOverlayApi {
        fn create(&mut self, key: Key) -> Result<u64> {
            let Key::Panel(id, _) = key else {
                unreachable!()
            };
            self.0.push(format!("create {id}"));
            Ok(id)
        }
        fn set(&mut self, h: u64, change: Change) -> Result<()> {
            self.0.push(format!("{h} {change:?}"));
            Ok(())
        }
        fn transition(&mut self, images: &[vk::Image]) -> Result<()> {
            for image in images {
                self.0.push(format!("transition {}", image.as_raw()));
            }
            Ok(())
        }
        fn texture(&mut self, h: u64, _: Texture) -> Result<()> {
            self.0.push(format!("texture {h}"));
            Ok(())
        }
        fn destroy(&mut self, h: u64) {
            self.0.push(format!("destroy {h}"));
        }
    }
    fn item(id: u64, exported: &Arc<AtomicU64>) -> Item<'_> {
        let extent = vk::Extent2D {
            width: 64,
            height: 64,
        };
        Item {
            key: Key::Panel(id, 0),
            texture: Texture {
                image: vk::Image::from_raw(id),
                extent,
                format: vk::Format::R8G8B8A8_SRGB,
            },
            exported: Some(exported),
            generation: 1,
            params: panel_to_overlay(Vec3::Z, Quat::IDENTITY, (1., 1.), 0., (64, 64), extent),
            color: Vec3::ONE,
            order: BASE_PANELS,
        }
    }
    #[test]
    fn retention_and_dirty_generations() -> Result<()> {
        let mut pool = Pool::default();
        let mut api = RecordingOverlayApi::default();
        let t = Instant::now();
        let state = Arc::default();
        let mut items = [item(7, &state)];
        pool.submit(&mut api, &items, false, t)?;
        assert_eq!(api.0[0..2], ["transition 7", "create 7"]);
        assert_eq!(api.0[api.0.len() - 2..], ["texture 7", "7 Visible(true)"]);
        api.0.clear();
        pool.submit(&mut api, &items, false, t)?;
        assert!(api.0.is_empty());
        items[0].generation += 1;
        pool.submit(&mut api, &items, false, t)?;
        assert_eq!(api.0, ["transition 7", "texture 7"]);
        api.0.clear();
        pool.submit(&mut api, &[], true, t)?;
        pool.submit(&mut api, &[], true, t + TTL)?;
        assert_eq!(api.0, ["7 Visible(false)"]);
        pool.submit(&mut api, &items, false, t + TTL)?;
        assert_eq!(api.0.last().unwrap(), "7 Visible(true)");
        api.0.clear();
        pool.submit(&mut api, &[], false, t + TTL)?;
        pool.submit(&mut api, &[], false, t + TTL * 2)?;
        assert_eq!(api.0, ["7 Visible(false)", "destroy 7"]);
        api.0.clear();
        pool.submit(&mut api, &items, false, t + TTL * 2)?;
        assert_eq!(api.0[0], "create 7"); // still TRANSFER_SRC
        Ok(())
    }
    #[test]
    fn order_changes_and_recycled_images() -> Result<()> {
        let mut pool = Pool::default();
        let mut api = RecordingOverlayApi::default();
        let t = Instant::now();
        let (a, b) = (Arc::default(), Arc::default());
        let mut items = [item(1, &a), item(2, &b)];
        items[1].order += 1;
        pool.submit(&mut api, &items, false, t)?;
        api.0.clear();
        items.swap(0, 1);
        items[0].order -= 1;
        items[1].order += 1;
        pool.submit(&mut api, &items, false, t)?;
        assert_eq!(api.0, ["2 Order(100)", "1 Order(101)"]);
        drop(a);
        api.0.clear();
        pool.submit(&mut api, &[item(1, &Arc::default())], false, t)?;
        assert!(api.0.contains(&"destroy 1".into()) && api.0.contains(&"texture 1".into()));
        Ok(())
    }

    #[test]
    #[ignore = "requires a Vulkan 1.3 GPU or software ICD, no VR runtime"]
    fn vulkan_transfer_and_layer_order() -> Result<()> {
        use crate::{
            gfx::{
                device::{VALIDATION_ERRORS, VkContext},
                image::{barriers, transition},
            },
            xr::{
                layers::sort_back_to_front,
                swapchain::{Chain, Factory},
            },
        };
        let mut vk = VkContext::standalone()?;
        let extent = vk::Extent2D {
            width: 64,
            height: 64,
        };
        let make = || {
            Chain::new(
                &Factory::OpenVr,
                &vk,
                vk::Format::R8G8B8A8_SRGB,
                extent,
                1,
                true,
            )
        };
        let mut near = make()?;
        let mut far = make()?;
        let mut transfers = super::super::transfer::Transfers::new(&vk)?;
        let _lasers = super::super::lasers::Lasers::new(&vk, &mut transfers)?;
        let _borders = super::super::borders::Borders::new(&vk, &mut transfers)?;
        let mut pool = Pool::default();
        for round in 0..2 {
            let mut writes = vec![];
            for (i, c) in [&mut near, &mut far].into_iter().enumerate() {
                if round == 0 || i == 0 {
                    c.acquire()?;
                    writes.push(transition(
                        c.image(),
                        1,
                        vk::ImageLayout::UNDEFINED,
                        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                    ));
                    c.release()?;
                }
            }
            transfers.record(&vk, |d, cmd| unsafe { barriers(d, cmd, &writes) })?;
            transfers.signal(&vk)?;
            transfers.wait()?;
            let panel = |chain, z| Layer::Panel {
                chain,
                pos: Vec3::Z * z,
                rot: Quat::IDENTITY,
                used: (64, 64),
                size: (1., 1.),
                radius: 0.,
                family: 0,
                popup: false,
            };
            let mut layers = [panel(&near, -1.), panel(&far, -2.), panel(&near, -0.5)];
            sort_back_to_front(&mut layers, Vec3::ZERO);
            let items = panels(&layers);
            assert_eq!(items[0].texture.image, far.images[0]);
            assert!(items[0].order < items[1].order);
            assert_ne!(items[1].key, items[2].key);
            let mut api = RecordingOverlayApi::default();
            pool.submit(&mut api, &items, false, Instant::now())?;
            assert_eq!(
                api.0.iter().filter(|s| s.starts_with("transition")).count(),
                writes.len()
            );
            transfers.panels(&vk, &writes.iter().map(|b| b.image).collect::<Vec<_>>())?;
            transfers.signal(&vk)?;
            transfers.wait()?;
        }
        drop(transfers);
        near.destroy(&vk.device);
        far.destroy(&vk.device);
        unsafe {
            vk.destroy();
        }
        assert_eq!(VALIDATION_ERRORS.load(Ordering::Relaxed), 0);
        Ok(())
    }
}
