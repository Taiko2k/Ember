//! Per-buffer import cache and frame preparation (sync semaphores), ported from the spike's
//! main loop. Imports happen once per PipeWire buffer (keyed by its serial).

use std::collections::HashMap;
use std::time::Instant;

use anyhow::Result;
use ash::vk;

use super::dmabuf::{ImportedImage, Importer, PixFmt};
use super::stream::{self, Capture, Frame};
use crate::gfx::image::GpuImage;

pub struct Cached {
    pub img: ImportedImage,
    pub acquire: Option<vk::Semaphore>,
    pub release: Option<vk::Semaphore>,
}

#[derive(Default, Clone, Copy)]
pub struct ImportStats {
    pub imports: u32,
    pub imports_total: u64,
}

/// Our copy of the latest frame, only the part that holds the picture: the filter's source
/// (kept so a footprint change can refilter without waiting for a new frame).
pub struct StreamCopy {
    pub img: GpuImage,
    pub fmt: PixFmt,
}

/// What a submitted frame still has to clean up after its fence.
pub struct InFlightCopy {
    pub frame: Frame,
    pub temp_sem: Option<vk::Semaphore>,
}

pub type Cache = HashMap<u64, Cached>;

pub fn drop_cached(importer: &Importer, c: Cached) {
    importer.destroy_image(c.img);
    if let Some(s) = c.acquire {
        importer.destroy_semaphore(s);
    }
    if let Some(s) = c.release {
        importer.destroy_semaphore(s);
    }
}

pub type Prepared = (Vec<vk::SemaphoreSubmitInfo<'static>>, Vec<vk::SemaphoreSubmitInfo<'static>>, Option<vk::Semaphore>);

/// Imports (once per buffer) and sets up sync for a frame. Returns None if the buffer went
/// away meanwhile. All access to buffer memory happens under the `live` lock; the fds are ours.
pub fn prepare_frame(
    importer: &Importer,
    capture: &Capture,
    cache: &mut HashMap<u64, Cached>,
    f: &Frame,
    stats: &mut ImportStats,
    implicit_warned: &mut bool,
) -> Result<Option<Prepared>> {
    let miss = !cache.contains_key(&f.serial);
    if capture.shared.live.lock().unwrap().get(&f.pwb) != Some(&f.serial) {
        return Ok(None);
    }
    if miss {
        let t = Instant::now();
        let img = importer.import_dmabuf(f.neg.fmt.vk(), f.neg.width, f.neg.height, f.neg.modifier, &f.planes)?;
        let (acquire, release) = match &f.sync {
            Some(s) => (Some(importer.import_timeline(s.acquire_fd)?), Some(importer.import_timeline(s.release_fd)?)),
            None => (None, None),
        };
        log::info!(
            "imported buffer #{} ({}x{}, {} plane(s), disjoint={}, {} sync) in {:.3} ms",
            f.serial,
            f.neg.width,
            f.neg.height,
            f.planes.len(),
            img.disjoint,
            if acquire.is_some() { "explicit" } else { "implicit" },
            t.elapsed().as_secs_f64() * 1e3
        );
        cache.insert(f.serial, Cached { img, acquire, release });
        stats.imports += 1;
        stats.imports_total += 1;
    }
    let c = &cache[&f.serial];
    let mut waits = Vec::new();
    let mut signals = Vec::new();
    let mut temp = None;
    match (&f.sync, c.acquire, c.release) {
        (Some(s), Some(acq), Some(rel)) => {
            waits.push(vk::SemaphoreSubmitInfo::default().semaphore(acq).value(s.acquire_point).stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS));
            signals.push(vk::SemaphoreSubmitInfo::default().semaphore(rel).value(s.release_point).stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS));
        }
        _ => {
            if importer.sync_file_import_ok {
                match importer.implicit_wait_semaphore(f.planes[0].fd) {
                    Ok(sem) => {
                        waits.push(vk::SemaphoreSubmitInfo::default().semaphore(sem).stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS));
                        temp = Some(sem);
                    }
                    Err(e) if !*implicit_warned => {
                        *implicit_warned = true;
                        log::warn!("implicit sync unavailable ({e:#}); copying without waiting");
                    }
                    Err(_) => {}
                }
            }
        }
    }
    // Promise the release point (explicit sync) under the lock, re-checking liveness.
    {
        let live = capture.shared.live.lock().unwrap();
        if live.get(&f.pwb) != Some(&f.serial) {
            if let Some(s) = temp {
                importer.destroy_semaphore(s);
            }
            return Ok(None);
        }
        if let (Some(s), Some(_)) = (&f.sync, c.release) {
            unsafe { stream::promise_release(s.timeline_meta) };
        }
    }
    Ok(Some((waits, signals, temp)))
}

