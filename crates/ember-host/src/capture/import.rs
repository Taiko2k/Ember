//! Per-buffer import cache and frame preparation (sync semaphores), ported from the spike's
//! main loop. Imports happen once per PipeWire buffer (keyed by its serial).

use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Instant;

use anyhow::{Result, bail};
use ash::vk;

use super::dmabuf::{DmaBufPlane, ImportedImage, Importer, PixFmt};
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

/// Our copy of the latest stream frame: the filter's source (kept so a footprint change can
/// refilter without waiting for a new frame).
pub struct StreamCopy {
    pub received_us: u64,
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

fn dup(fd: i32) -> Result<OwnedFd> {
    let d = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if d < 0 {
        bail!("dup: {}", std::io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(d) })
}

pub type Prepared = (Vec<vk::SemaphoreSubmitInfo<'static>>, Vec<vk::SemaphoreSubmitInfo<'static>>, Option<vk::Semaphore>);

/// Imports (once per buffer) and sets up sync for a frame. Returns None if the buffer went
/// away meanwhile. All access to buffer memory/fds happens under the `live` lock.
pub fn prepare_frame(
    importer: &Importer,
    capture: &Capture,
    cache: &mut HashMap<u64, Cached>,
    f: &Frame,
    stats: &mut ImportStats,
    implicit_warned: &mut bool,
) -> Result<Option<Prepared>> {
    let miss = !cache.contains_key(&f.serial);
    // Dup what we need while the buffer is guaranteed alive.
    let (plane_fds, sync_fds) = {
        let live = capture.shared.live.lock().unwrap();
        if live.get(&f.pwb) != Some(&f.serial) {
            return Ok(None);
        }
        let planes = f.planes.iter().map(|p| dup(p.fd)).collect::<Result<Vec<_>>>()?;
        let sync = match (&f.sync, miss) {
            (Some(s), true) => Some((dup(s.acquire_fd)?, dup(s.release_fd)?)),
            _ => None,
        };
        (planes, sync)
    };
    if miss {
        let planes: Vec<DmaBufPlane> = f
            .planes
            .iter()
            .zip(&plane_fds)
            .map(|(p, fd)| DmaBufPlane { fd: fd.as_raw_fd(), offset: p.offset, stride: p.stride })
            .collect();
        let t = Instant::now();
        let img = importer.import_dmabuf(f.neg.fmt.vk(), f.neg.width, f.neg.height, f.neg.modifier, &planes)?;
        let (acquire, release) = match &sync_fds {
            Some((a, r)) => (Some(importer.import_timeline(a.as_raw_fd())?), Some(importer.import_timeline(r.as_raw_fd())?)),
            None => (None, None),
        };
        log::info!(
            "imported buffer #{} ({}x{}, {} plane(s), disjoint={}, {} sync) in {:.3} ms",
            f.serial,
            f.neg.width,
            f.neg.height,
            planes.len(),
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
                match importer.implicit_wait_semaphore(plane_fds[0].as_raw_fd()) {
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

