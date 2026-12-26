//! What the dashboard is drawn from: one stream per window, and the virtual monitor's own
//! stream. The monitor's stream keeps the monitor alive and supplies menus, which are always on
//! top there and too short-lived for streams of their own.
//!
//! Every feed keeps a copy of its latest picture, because a window that stands still sends one
//! frame and then nothing. All of this runs on the frame thread, while no GPU work is pending.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use anyhow::Result;
use ash::vk;
use halcyon_layout::ExtCapture;

use super::dmabuf::Importer;
use super::import::{self, Cache, ImportStats, InFlightCopy, Prepared, StreamCopy};
use super::stream::{Capture, Event, Modifiers};
use crate::gfx::device::VkContext;
use crate::gfx::image::GpuImage;

/// `ExtCapture::node` of what is cut out of the monitor's stream.
pub const MONITOR: u32 = 0;

pub struct Feed {
    capture: Capture,
    cache: Cache,
    copy: Option<StreamCopy>,
    /// The size of the stream's buffers: no picture is larger.
    room: (f32, f32),
    implicit_warned: bool,
    /// The copy changes in this frame.
    fresh: bool,
    paused: bool,
}

/// A picture to draw a window from.
#[derive(Clone, Copy, Debug)]
pub struct Picture {
    pub image: vk::Image,
    /// Its bytes are B, G, R, A.
    pub bgr: bool,
    pub view: vk::ImageView,
    pub extent: vk::Extent2D,
    /// The window in the picture, px.
    pub rect: [f32; 4],
    /// New since the last frame.
    pub fresh: bool,
}

pub struct Feeds {
    importer: Importer,
    modifiers: Arc<Modifiers>,
    monitor: Feed,
    windows: HashMap<u32, Feed>,
    /// Streams that failed, not to be started again for the same node.
    failed: HashSet<u32>,
    stats: ImportStats,
}

/// A frame being copied by this frame's submission.
pub struct Pending {
    node: u32,
    copy: InFlightCopy,
}

impl Feed {
    fn start(node: u32, size: Option<(u32, u32)>, modifiers: &Arc<Modifiers>, importer: &Importer) -> Result<Self> {
        let capture = Capture::start(node, size, modifiers.clone(), importer.opaque_fd_timeline_ok)?;
        Ok(Self { capture, cache: Cache::new(), copy: None, room: (0.0, 0.0), implicit_warned: false, fresh: false, paused: false })
    }

    /// Drops the imports of buffers that are gone; the error, if the stream failed.
    fn events(&mut self, importer: &Importer) -> Option<String> {
        let mut error = None;
        while let Ok(ev) = self.capture.events.try_recv() {
            match ev {
                Event::Format(n) => log::debug!("[stream] format {}x{} {:?}", n.width, n.height, n.fmt),
                Event::Forget(serial) => {
                    if let Some(c) = self.cache.remove(&serial) {
                        import::drop_cached(importer, c);
                    }
                }
                Event::StreamError(e) => error = Some(e),
            }
        }
        error
    }

    fn take(&mut self, vkc: &VkContext, importer: &Importer, stats: &mut ImportStats) -> Result<Option<(InFlightCopy, Prepared)>> {
        self.fresh = false;
        let Some(frame) = self.capture.take_frame() else { return Ok(None) };
        let prepared = match import::prepare_frame(importer, &self.capture, &mut self.cache, &frame, stats, &mut self.implicit_warned) {
            Ok(Some(p)) => p,
            Ok(None) => {
                self.capture.release(&frame);
                return Ok(None);
            }
            Err(e) => {
                self.capture.release(&frame);
                log::error!("[stream] frame: {e:#}");
                return Ok(None);
            }
        };
        let extent = vk::Extent2D { width: frame.crop[2], height: frame.crop[3] };
        if self.copy.as_ref().is_none_or(|c| c.fmt != frame.neg.fmt || c.img.extent != extent) {
            if let Some(old) = self.copy.take() {
                unsafe { old.img.destroy(&vkc.device) };
            }
            let usage = vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC;
            let img = GpuImage::new(vkc, frame.neg.fmt.vk(), extent, usage)?;
            self.copy = Some(StreamCopy { img, fmt: frame.neg.fmt });
        }
        self.room = (frame.neg.width as f32, frame.neg.height as f32);
        self.fresh = true;
        let temp_sem = prepared.2;
        Ok(Some((InFlightCopy { frame, temp_sem }, prepared)))
    }

    fn destroy(mut self, importer: &Importer, d: &ash::Device) {
        self.capture.stop_later();
        for (_, c) in self.cache.drain() {
            import::drop_cached(importer, c);
        }
        if let Some(c) = self.copy.take() {
            unsafe { c.img.destroy(d) };
        }
    }
}

impl Feeds {
    /// Connects to the virtual monitor's stream; `size` becomes the monitor's size.
    pub fn new(importer: Importer, modifiers: Modifiers, node: u32, size: (u32, u32)) -> Result<Self> {
        let modifiers = Arc::new(modifiers);
        let monitor = Feed::start(node, Some(size), &modifiers, &importer)?;
        Ok(Self { importer, modifiers, monitor, windows: HashMap::new(), failed: HashSet::new(), stats: ImportStats::default() })
    }

    /// Follows the layout: starts the streams it names and drops the others.
    pub fn follow(&mut self, nodes: &HashSet<u32>, d: &ash::Device) {
        let gone: Vec<u32> = self.windows.keys().filter(|n| !nodes.contains(n)).copied().collect();
        for node in gone {
            self.windows.remove(&node).unwrap().destroy(&self.importer, d);
        }
        self.failed.retain(|n| nodes.contains(n));
        for &node in nodes {
            if node == MONITOR || self.windows.contains_key(&node) || self.failed.contains(&node) {
                continue;
            }
            match Feed::start(node, None, &self.modifiers, &self.importer) {
                Ok(f) => {
                    self.windows.insert(node, f);
                }
                Err(e) => {
                    log::error!("[stream] window stream {node}: {e:#}");
                    self.failed.insert(node);
                }
            }
        }
    }

    /// Handles stream events; returns the errors. A window stream that failed is dropped.
    pub fn poll(&mut self, d: &ash::Device) -> Vec<String> {
        let mut errors: Vec<String> = self.monitor.events(&self.importer).into_iter().collect();
        let mut broken = Vec::new();
        for (node, f) in &mut self.windows {
            if let Some(e) = f.events(&self.importer) {
                errors.push(e);
                broken.push(*node);
            }
        }
        for node in broken {
            self.windows.remove(&node).unwrap().destroy(&self.importer, d);
            self.failed.insert(node);
        }
        errors
    }

    /// Whether the desktop may stop sending pictures, as nobody sees them. A stream without a picture
    /// yet still gets its first. Call every frame.
    pub fn rest(&mut self, on: bool) {
        for f in std::iter::once(&mut self.monitor).chain(self.windows.values_mut()) {
            let pause = on && f.copy.is_some();
            if pause != f.paused {
                f.paused = pause;
                f.capture.set_active(!pause);
            }
        }
    }

    /// Takes the newest frame of every stream. Pass the result to `record`, wait for and signal
    /// the semaphores with the submission, then `finish`.
    pub fn take_frames(&mut self, vkc: &VkContext) -> Result<(Vec<Pending>, Vec<vk::SemaphoreSubmitInfo<'static>>, Vec<vk::SemaphoreSubmitInfo<'static>>)> {
        let (mut pending, mut waits, mut signals) = (Vec::new(), Vec::new(), Vec::new());
        for (node, f) in std::iter::once((MONITOR, &mut self.monitor)).chain(self.windows.iter_mut().map(|(n, f)| (*n, f))) {
            if let Some((copy, p)) = f.take(vkc, &self.importer, &mut self.stats)? {
                pending.push(Pending { node, copy });
                waits.extend(p.0);
                signals.extend(p.1);
            }
        }
        Ok((pending, waits, signals))
    }

    fn feed(&self, node: u32) -> Option<&Feed> {
        if node == MONITOR { Some(&self.monitor) } else { self.windows.get(&node) }
    }

    pub unsafe fn record(&self, d: &ash::Device, cmd: vk::CommandBuffer, pending: &[Pending]) {
        for p in pending {
            let f = self.feed(p.node).expect("feeds only change between frames");
            let dst = f.copy.as_ref().expect("made with the frame").img.image;
            self.importer.record_copy(cmd, &f.cache[&p.copy.frame.serial].img, p.copy.frame.crop, dst);
            unsafe { crate::gfx::filter::copy_to_sampled(d, cmd, dst) };
        }
    }

    /// After the submission's fence: gives the buffers back.
    pub fn finish(&mut self, pending: Vec<Pending>) {
        for p in pending {
            if let Some(f) = self.feed(p.node) {
                f.capture.release(&p.copy.frame);
            }
            if let Some(sem) = p.copy.temp_sem {
                self.importer.destroy_semaphore(sem);
            }
        }
    }

    /// The picture of a window `size` logical px large. `monitor_px`: the size the monitor's
    /// stream should have (it still shows the old layout while it changes size). `ui_scale`: the
    /// monitor's scale.
    pub fn source(&self, capture: &ExtCapture, size: (f64, f64), monitor_px: Option<(f32, f32)>, ui_scale: f32) -> Option<Picture> {
        let feed = self.feed(capture.node)?;
        let copy = feed.copy.as_ref()?;
        let img = &copy.img;
        let have = (img.extent.width as f32, img.extent.height as f32);
        if capture.node == MONITOR && monitor_px.is_some_and(|m| (m.0 - have.0).abs() > 4.0 || (m.1 - have.1).abs() > 4.0) {
            return None;
        }
        Some(Picture { image: img.image, bgr: copy.fmt.is_bgr(), view: img.view, extent: img.extent, rect: rect_at(capture, size, have, px_per_unit(capture, have, feed.room, ui_scale))?, fresh: feed.fresh })
    }

    /// Frames received, frames superseded, imports, for the statistics.
    pub fn counts(&self) -> (u64, u64, u64) {
        let all = || std::iter::once(&self.monitor).chain(self.windows.values()).map(|f| &f.capture.shared);
        (all().map(|s| s.frames_received.load(Ordering::Relaxed)).sum(), all().map(|s| s.superseded.load(Ordering::Relaxed)).sum(), self.stats.imports_total)
    }

    pub fn destroy(mut self, d: &ash::Device) {
        self.monitor.capture.stop();
        self.monitor.destroy(&self.importer, d);
        for (_, f) in self.windows.drain() {
            f.destroy(&self.importer, d);
        }
    }
}

/// Where a window lies in a picture of `have` px that shows `capture`'s whole area.
pub fn rect_in(capture: &ExtCapture, size: (f64, f64), have: (f32, f32)) -> Option<[f32; 4]> {
    rect_at(capture, size, have, (have.0 / capture.width, have.1 / capture.height))
}

fn rect_at(capture: &ExtCapture, size: (f64, f64), have: (f32, f32), (sx, sy): (f32, f32)) -> Option<[f32; 4]> {
    if capture.width <= 0.0 || capture.height <= 0.0 {
        return None;
    }
    let x0 = (capture.x * sx).clamp(0.0, have.0);
    let y0 = (capture.y * sy).clamp(0.0, have.1);
    let x1 = ((capture.x + size.0 as f32) * sx).clamp(0.0, have.0);
    let y1 = ((capture.y + size.1 as f32) * sy).clamp(0.0, have.1);
    (x1 - x0 >= 1.0 && y1 - y0 >= 1.0).then_some([x0, y0, x1 - x0, y1 - y0])
}

/// How many px of a picture show one logical px. The two directions scale on their own: just
/// after a resize, picture and layout can disagree for a frame, and a slight stretch is better
/// than a hole.
///
/// GNOME cuts a picture larger than the stream's buffers (`room`) at the right and the bottom, and
/// gives the size of what is left. The scale then comes from the direction that was not cut, or
/// from the two scales clients draw at: `ui_scale`, or the next whole number (Firefox, X11).
fn px_per_unit(capture: &ExtCapture, have: (f32, f32), room: (f32, f32), ui_scale: f32) -> (f32, f32) {
    /// More than a shadow missing: the picture is of another size, not cut.
    const MOST_CUT: f32 = 1.1;
    let (sx, sy) = (have.0 / capture.width, have.1 / capture.height);
    let (full_x, full_y) = (have.0 >= room.0, have.1 >= room.1);
    let seen = sx.max(sy);
    let whole = match (full_x, full_y) {
        (false, false) => None,
        (true, false) => Some(sy),
        (false, true) => Some(sx),
        // 0.01: sizes are rounded to whole px.
        (true, true) => [ui_scale, ui_scale.ceil()].into_iter().find(|s| *s >= seen - 0.01),
    };
    let fix = |s: f32, full: bool| whole.filter(|w| full && *w > s && *w <= s * MOST_CUT).unwrap_or(s);
    (fix(sx, full_x), fix(sy, full_y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_found_inside_its_shadow_at_the_clients_own_scale() {
        // The numbers GNOME gives for a 1510x838 window at 250%.
        let c = ExtCapture { node: 7, x: 14.0, y: 12.0, width: 1538.0, height: 867.2 };
        let r = rect_in(&c, (1510.0, 838.0), (3845.0, 2168.0)).unwrap();
        for (a, b) in r.iter().zip([35.0, 30.0, 3775.0, 2095.0]) {
            assert!((a - b).abs() < 0.1, "{r:?}");
        }
        // An X11 window: no shadow in the buffer, 3 px per unit.
        let c = ExtCapture { node: 7, x: 0.0, y: 0.0, width: 1510.0, height: 838.0 };
        assert_eq!(rect_in(&c, (1510.0, 838.0), (4530.0, 2514.0)), Some([0.0, 0.0, 4530.0, 2514.0]));
    }

    #[test]
    fn a_picture_cut_to_the_streams_size_keeps_the_clients_scale() {
        let rect = |c: &ExtCapture, size, have, room| rect_at(c, size, have, px_per_unit(c, have, room, 2.5)).unwrap();
        let room = (4608.0, 2592.0);
        // Firefox draws at 3 px per unit: 4686x2670 with its shadow, of which GNOME gives 4608x2592.
        let c = ExtCapture { node: 7, x: 26.0, y: 23.0, width: 1562.0, height: 890.0 };
        assert_eq!(rect(&c, (1510.0, 838.0), room, room), [78.0, 69.0, 4530.0, 2514.0]);
        // Cut in one direction only.
        let c = ExtCapture { height: 852.0, ..c };
        assert_eq!(rect(&c, (1510.0, 800.0), (4608.0, 2556.0), room), [78.0, 69.0, 4530.0, 2400.0]);
        // A GTK 4 window whose shadow is cut at 2.5 px per unit.
        let c = ExtCapture { node: 7, x: 14.0, y: 12.0, width: 1850.0, height: 1040.0 };
        assert_eq!(rect(&c, (1822.0, 1011.0), room, room), [35.0, 30.0, 4555.0, 2527.5]);
    }

    #[test]
    fn a_picture_that_just_fills_its_stream_is_not_cut() {
        // Desktops whose streams are as large as the window, at the monitor's scale and at 1.
        let c = ExtCapture { node: 7, x: 0.0, y: 0.0, width: 1510.0, height: 838.0 };
        for have in [(3775.0, 2095.0), (1510.0, 838.0)] {
            assert_eq!(px_per_unit(&c, have, have, 2.5), (have.0 / 1510.0, have.1 / 838.0));
        }
    }

    #[test]
    fn a_menu_over_the_monitors_edge_is_cut_off_there() {
        let c = ExtCapture { node: MONITOR, x: 1500.0, y: -10.0, width: 1536.0, height: 864.0 };
        assert_eq!(rect_in(&c, (100.0, 50.0), (3840.0, 2160.0)), Some([3750.0, 0.0, 90.0, 100.0]));
        assert_eq!(rect_in(&ExtCapture { x: 1600.0, ..c }, (100.0, 50.0), (3840.0, 2160.0)), None);
    }
}
