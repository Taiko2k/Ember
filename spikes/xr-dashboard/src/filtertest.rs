//! `--filter-test`: offline comparison of the downsampling kernels, no XR session.
//!
//! Sources: an in-code test pattern at the stream's size (Adwaita Sans text at GNOME scale 2,
//! 1-px line gratings, anti-aliased diagonals, a zone plate), plus optionally a PNG
//! (`--filter-png FILE`) and one frame of a Mutter RecordVirtual monitor (`--direct`; the
//! session is stopped afterwards and the absence of a Meta-* monitor is checked).
//! Each source is filtered with every kernel at three footprint scales on a standalone Vulkan
//! device. Written to `spikes/xr-dashboard/captures/filter/`:
//!   - `<src>_s<scale>_<kernel>.png`: the full filtered swapchain content (over dark grey),
//!     only for mitchell and bilinear (to keep the folder small);
//!   - `<src>_s<scale>_sheet.png`: the same crop for every kernel, enlarged with nearest
//!     neighbour, labelled;
//!   - `metrics.txt`: per kernel and scale, GPU time and a shimmer proxy (see `metrics`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use anyhow::{Context, Result, bail};
use ash::vk;

use crate::dmabuf::{Importer, PixFmt};
use crate::filter::{Downsampler, GpuImage, Job, Kernel};
use crate::vulkan::VkContext;
use crate::xr_util;

const OUT_FORMAT: vk::Format = vk::Format::R8G8B8A8_SRGB;
const BORDER: u32 = 2;
/// Footprint scales (swapchain px per stream px): 1/2.7 = Bigscreen Beyond at 1 m without
/// oversampling, 0.5 = the default (x1.25 oversampling), 0.75 = leaning in to ~0.65 m.
const SCALES: [f32; 3] = [1.0 / 2.7, 0.5, 0.75];
const PHASES: usize = 8;

pub fn out_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("captures").join("filter")
}

struct Src {
    name: String,
    img: GpuImage,
    bgr: bool,
    /// Crop for the comparison sheet, in stream px (x, y, w, h).
    crop: [f32; 4],
}

pub fn run(size: (u32, u32), png: Option<&Path>, capture: Option<(u32, u32)>, radius_logical: f32, scale_factor: f64) -> Result<()> {
    let dir = out_dir();
    std::fs::create_dir_all(&dir)?;
    let mut vkc = VkContext::standalone()?;
    let result = run_inner(&vkc, &dir, size, png, capture, radius_logical, scale_factor);
    unsafe {
        let _ = vkc.device.device_wait_idle();
    }
    unsafe { vkc.destroy() };
    log::info!(
        "[filter-test] Vulkan validation: {} errors, {} warnings",
        crate::vulkan::VALIDATION_ERRORS.load(std::sync::atomic::Ordering::Relaxed),
        crate::vulkan::VALIDATION_WARNINGS.load(std::sync::atomic::Ordering::Relaxed)
    );
    result
}

fn run_inner(vkc: &VkContext, dir: &Path, size: (u32, u32), png: Option<&Path>, capture: Option<(u32, u32)>, radius_logical: f32, scale_factor: f64) -> Result<()> {
    let d = &vkc.device;
    let pool = unsafe {
        d.create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(vkc.queue_family).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER), None)?
    };
    let cmd = unsafe { d.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(1))?[0] };
    let fence = unsafe { d.create_fence(&vk::FenceCreateInfo::default(), None)? };
    let qp = unsafe { d.create_query_pool(&vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::TIMESTAMP).query_count(2), None)? };
    let gpu = Gpu { vkc, cmd, fence, qp };

    let mut sources = Vec::new();
    let (w, h) = size;
    log::info!("[filter-test] drawing the test pattern {w}x{h}");
    let pat = test_pattern(w, h)?;
    std::thread::spawn({
        let p = dir.join("pattern_source.png");
        let data = pat.clone();
        move || {
            let _ = xr_util::write_png(&p, w, h, false, &data);
        }
    });
    sources.push(Src { name: "pattern".into(), img: gpu.upload(w, h, &pat)?, bgr: false, crop: [40.0, 30.0, 1560.0, 878.0] });
    if let Some(p) = png {
        let (pw, ph, px) = load_png(p)?;
        let name = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "png".into());
        let crop = [0.0, 0.0, (pw as f32 * 0.4).round(), (ph as f32 * 0.4).round()];
        sources.push(Src { name: format!("png-{name}"), img: gpu.upload(pw, ph, &px)?, bgr: false, crop });
    }
    if let Some(csize) = capture {
        match capture_frame(&gpu, csize) {
            Ok((img, bgr)) => {
                let crop = [0.0, 0.0, (img.extent.width as f32 * 0.4).round(), (img.extent.height as f32 * 0.4).round()];
                sources.push(Src { name: "capture".into(), img, bgr, crop });
            }
            Err(e) => log::error!("[filter-test] capture failed: {e:#}"),
        }
    }

    let mut ds = Downsampler::new(vkc, OUT_FORMAT)?;
    let mut report = String::new();
    report.push_str("# xr-dashboard --filter-test: kernels x footprint scales\n");
    report.push_str("# gpu_ms: both passes for the whole source (one timestamp pair, mean of 5 runs)\n");
    report.push_str("# energy: mean squared neighbour difference of the output (sRGB luma, x1e3): detail kept\n");
    report.push_str(&format!("# shimmer: (max-min)/mean of that energy over {PHASES} sub-pixel phases (0..1 output px, diagonal);\n"));
    report.push_str("#          how much the picture changes when it moves by a fraction of a pixel (lower = steadier)\n");
    report.push_str("# local: the same per 16x16 output-px block, (max-min)/mean over the phases, averaged over the\n");
    report.push_str("#        blocks weighted by their energy: twinkling of text and lines as the head moves (lower = steadier)\n");
    report.push_str(&format!("# corner radius {radius_logical} logical px (x{scale_factor} stream px), border {BORDER} px\n\n"));
    for src in &sources {
        ds.set_source(src.img.view, src.img.extent);
        report.push_str(&format!("{} ({}x{})\n{:>10} {:>8} {:>8} {:>9} {:>8} {:>8}\n", src.name, src.img.extent.width, src.img.extent.height, "kernel", "scale", "gpu_ms", "energy", "shimmer", "local"));
        for &s in &SCALES {
            let mut sheet: Vec<(Kernel, Vec<u8>, u32, u32)> = Vec::new();
            for k in Kernel::ALL {
                let (gpu_ms, out, ow, oh) = gpu.filter(&mut ds, src, s, k, (0.0, 0.0), radius_logical * scale_factor as f32, true)?;
                let mut energies = Vec::new();
                let mut blocks: Vec<Vec<f64>> = Vec::new();
                for p in 0..PHASES {
                    let ph = p as f32 / PHASES as f32 / s; // fraction of an output px, in stream px
                    let (_, o, ww, hh) = gpu.filter(&mut ds, src, s, k, (ph, ph), 0.0, false)?;
                    energies.push(energy(&o, ww, hh));
                    blocks.push(block_energy(&o, ww, hh));
                }
                let mean = energies.iter().sum::<f64>() / energies.len() as f64;
                let max = energies.iter().copied().fold(f64::MIN, f64::max);
                let min = energies.iter().copied().fold(f64::MAX, f64::min);
                let local = local_shimmer(&blocks);
                let line = format!("{:>10} {:>8.3} {:>8.3} {:>9.3} {:>8.4} {:>8.4}\n", k.name(), s, gpu_ms, mean * 1e3, (max - min) / mean, local);
                log::info!("[filter-test] {} {}", src.name, line.trim_end());
                report.push_str(&line);
                if matches!(k, Kernel::Mitchell | Kernel::Bilinear) {
                    let path = dir.join(format!("{}_s{:.2}_{}.png", src.name, s, k.name()));
                    let rgb = over_grey(&out, ow, oh, src.bgr);
                    std::thread::spawn(move || {
                        let _ = write_rgb(&path, ow, oh, &rgb);
                    });
                }
                sheet.push((k, out, ow, oh));
            }
            write_sheet(dir, src, s, &sheet)?;
        }
        report.push('\n');
    }
    std::fs::write(dir.join("metrics.txt"), &report)?;
    log::info!("[filter-test] wrote {}", dir.join("metrics.txt").display());
    print!("{report}");
    unsafe {
        d.device_wait_idle()?;
        ds.destroy();
        for s in &sources {
            s.img.destroy(d);
        }
        d.destroy_query_pool(qp, None);
        d.destroy_fence(fence, None);
        d.destroy_command_pool(pool, None);
    }
    std::thread::sleep(Duration::from_millis(300)); // PNG writer threads
    Ok(())
}

struct Gpu<'a> {
    vkc: &'a VkContext,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    qp: vk::QueryPool,
}

impl Gpu<'_> {
    fn submit(&self, waits: &[vk::SemaphoreSubmitInfo], signals: &[vk::SemaphoreSubmitInfo]) -> Result<()> {
        let d = &self.vkc.device;
        unsafe {
            d.end_command_buffer(self.cmd)?;
            let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(self.cmd)];
            d.queue_submit2(self.vkc.queue, &[vk::SubmitInfo2::default().wait_semaphore_infos(waits).command_buffer_infos(&cmds).signal_semaphore_infos(signals)], self.fence)?;
            d.wait_for_fences(&[self.fence], true, u64::MAX)?;
            d.reset_fences(&[self.fence])?;
        }
        Ok(())
    }

    fn begin(&self) -> Result<()> {
        unsafe {
            self.vkc.device.begin_command_buffer(self.cmd, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
        }
        Ok(())
    }

    /// RGBA8 sRGB bytes -> a sampled image (R8G8B8A8_UNORM, like the stream copy).
    fn upload(&self, w: u32, h: u32, px: &[u8]) -> Result<GpuImage> {
        let d = &self.vkc.device;
        let ext = vk::Extent2D { width: w, height: h };
        let img = GpuImage::new(self.vkc, vk::Format::R8G8B8A8_UNORM, ext, vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED)?;
        let (buf, mem, ptr) = self.vkc.host_buffer(px.len() as u64, vk::BufferUsageFlags::TRANSFER_SRC)?;
        unsafe { std::ptr::copy_nonoverlapping(px.as_ptr(), ptr, px.len()) };
        self.begin()?;
        unsafe {
            let range = xr_util::range(vk::ImageAspectFlags::COLOR, 1);
            let b = [vk::ImageMemoryBarrier2::default()
                .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .image(img.image)
                .subresource_range(range)];
            d.cmd_pipeline_barrier2(self.cmd, &vk::DependencyInfo::default().image_memory_barriers(&b));
            d.cmd_copy_buffer_to_image(
                self.cmd, buf, img.image, vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[vk::BufferImageCopy {
                    image_subresource: vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, base_array_layer: 0, layer_count: 1 },
                    image_extent: vk::Extent3D { width: w, height: h, depth: 1 },
                    ..Default::default()
                }],
            );
            let b = [vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COPY)
                .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::FRAGMENT_SHADER)
                .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ)
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                .image(img.image)
                .subresource_range(range)];
            d.cmd_pipeline_barrier2(self.cmd, &vk::DependencyInfo::default().image_memory_barriers(&b));
        }
        self.submit(&[], &[])?;
        unsafe {
            d.destroy_buffer(buf, None);
            d.free_memory(mem, None);
        }
        Ok(img)
    }

    /// Filters the whole source at scale `s` and reads the result back (RGBA, premultiplied,
    /// sRGB-encoded). Returns (gpu ms, bytes, width, height).
    #[allow(clippy::too_many_arguments)]
    fn filter(&self, ds: &mut Downsampler, src: &Src, s: f32, k: Kernel, phase: (f32, f32), radius: f32, timed: bool) -> Result<(f32, Vec<u8>, u32, u32)> {
        let d = &self.vkc.device;
        let (sw, sh) = (src.img.extent.width, src.img.extent.height);
        let out = (((sw as f32) * s).round() as u32, ((sh as f32) * s).round() as u32);
        let ext = vk::Extent2D { width: out.0 + 2 * BORDER, height: out.1 + 2 * BORDER };
        let target = GpuImage::new(self.vkc, OUT_FORMAT, ext, vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC)?;
        let job = Job {
            rect: [0.0, 0.0, sw as f32, sh as f32],
            out,
            border: BORDER,
            radius: radius * s,
            kernel: k,
            phase,
            target: target.image,
            target_view: target.view,
            target_extent: ext,
        };
        ds.prepare(self.vkc, &[job])?;
        let bytes = ext.width as u64 * ext.height as u64 * 4;
        let (buf, mem, ptr) = self.vkc.host_buffer(bytes, vk::BufferUsageFlags::TRANSFER_DST)?;
        let runs = if timed { 5 } else { 1 };
        let mut total = 0.0;
        for _ in 0..runs {
            self.begin()?;
            unsafe {
                d.cmd_reset_query_pool(self.cmd, self.qp, 0, 2);
                d.cmd_write_timestamp2(self.cmd, vk::PipelineStageFlags2::TOP_OF_PIPE, self.qp, 0);
                ds.record(self.cmd, &[job]);
                d.cmd_write_timestamp2(self.cmd, vk::PipelineStageFlags2::BOTTOM_OF_PIPE, self.qp, 1);
                xr_util::record_readback_2d(d, self.cmd, target.image, ext, buf);
            }
            self.submit(&[], &[])?;
            let mut ts = [0u64; 2];
            unsafe { d.get_query_pool_results(self.qp, 0, &mut ts, vk::QueryResultFlags::TYPE_64)? };
            total += ts[1].wrapping_sub(ts[0]) as f32 * self.vkc.timestamp_period / 1e6;
        }
        let data = unsafe { std::slice::from_raw_parts(ptr, bytes as usize) }.to_vec();
        unsafe {
            d.destroy_buffer(buf, None);
            d.free_memory(mem, None);
            target.destroy(d);
        }
        Ok((total / runs as f32, data, ext.width, ext.height))
    }
}

/// One frame of a Mutter RecordVirtual monitor, imported and copied into a sampled image.
fn capture_frame(gpu: &Gpu, size: (u32, u32)) -> Result<(GpuImage, bool)> {
    let vkc = gpu.vkc;
    let conn = zbus::blocking::Connection::session()?;
    let before = crate::mutter::current_connectors(&conn).unwrap_or_default();
    let importer = Importer::new(vkc);
    let mut modifiers = HashMap::new();
    for f in PixFmt::ALL {
        modifiers.insert(f, importer.importable_modifiers(f.vk(), size));
    }
    let monitor = crate::mutter::DirectMonitor::create(&conn, crate::mutter::CursorMode::Hidden)?;
    let result = (|| -> Result<(GpuImage, bool)> {
        let mut capture = crate::capture::Capture::start(monitor.node_id, size, modifiers, importer.opaque_fd_timeline_ok)?;
        let mut cache: HashMap<u64, crate::Cached> = HashMap::new();
        let mut stats = crate::Stats::default();
        let mut warned = false;
        let t0 = Instant::now();
        let res = loop {
            if t0.elapsed() > Duration::from_secs(8) {
                break Err(anyhow::anyhow!("no stream frame within 8 s"));
            }
            while let Ok(ev) = capture.events.try_recv() {
                if let crate::capture::Event::Forget(s) = ev {
                    if let Some(c) = cache.remove(&s) {
                        crate::drop_cached(&importer, c);
                    }
                }
            }
            let Some(frame) = capture.take_frame() else {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            let Some((waits, signals, temp)) = crate::prepare_frame(&importer, &capture, &mut cache, &frame, &mut stats, &mut warned)? else {
                capture.release(&frame);
                continue;
            };
            let ext = vk::Extent2D { width: frame.neg.width, height: frame.neg.height };
            let img = GpuImage::new(vkc, frame.neg.fmt.vk(), ext, vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::COLOR_ATTACHMENT)?;
            gpu.begin()?;
            unsafe {
                importer.record_copy(gpu.cmd, &cache[&frame.serial].img, img.image);
                crate::filter::copy_to_sampled(&vkc.device, gpu.cmd, img.image);
            }
            gpu.submit(&waits, &signals)?;
            capture.release(&frame);
            if let Some(s) = temp {
                importer.destroy_semaphore(s);
            }
            log::info!("[filter-test] captured {}x{} {:?}", ext.width, ext.height, frame.neg.fmt);
            break Ok((img, frame.neg.fmt.is_bgr()));
        };
        capture.stop();
        for (_, c) in cache.drain() {
            crate::drop_cached(&importer, c);
        }
        res
    })();
    if let Err(e) = monitor.stop() {
        log::error!("[filter-test] Session.Stop: {e:#}");
    }
    std::thread::sleep(Duration::from_millis(500));
    let after = crate::mutter::current_connectors(&conn).unwrap_or_default();
    let leaked: Vec<_> = after.iter().filter(|c| !before.contains(c)).collect();
    if leaked.is_empty() && !after.iter().any(|c| c.starts_with("Meta-")) {
        log::info!("[filter-test] cleanup OK: no Meta-* monitor left (connectors {after:?})");
    } else {
        log::error!("[filter-test] virtual monitor still present: {after:?}");
    }
    result
}

// ---------------------------------------------------------------- metrics and PNGs

fn srgb_dec(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn srgb_enc(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let v = if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (v * 255.0 + 0.5) as u8
}

/// Mean squared difference between horizontal and vertical neighbours of the sRGB luma
/// (0..1), inside the content (border excluded).
fn energy(px: &[u8], w: u32, h: u32) -> f64 {
    let (w, h) = (w as usize, h as usize);
    let b = BORDER as usize + 1;
    let luma = |x: usize, y: usize| {
        let i = (y * w + x) * 4;
        (0.2126 * px[i] as f64 + 0.7152 * px[i + 1] as f64 + 0.0722 * px[i + 2] as f64) / 255.0
    };
    let mut sum = 0.0;
    let mut n = 0u64;
    for y in b..h - b {
        for x in b..w - b {
            let c = luma(x, y);
            sum += (c - luma(x + 1, y)).powi(2) + (c - luma(x, y + 1)).powi(2);
            n += 1;
        }
    }
    sum / n.max(1) as f64
}

const BLOCK: usize = 16;

/// Gradient energy per 16x16 block (same measure as `energy`).
fn block_energy(px: &[u8], w: u32, h: u32) -> Vec<f64> {
    let (w, h) = (w as usize, h as usize);
    let b = BORDER as usize + 1;
    let luma = |x: usize, y: usize| {
        let i = (y * w + x) * 4;
        (0.2126 * px[i] as f64 + 0.7152 * px[i + 1] as f64 + 0.0722 * px[i + 2] as f64) / 255.0
    };
    let (bw, bh) = ((w - 2 * b) / BLOCK, (h - 2 * b) / BLOCK);
    let mut out = vec![0.0; bw * bh];
    for by in 0..bh {
        for bx in 0..bw {
            let mut sum = 0.0;
            for y in 0..BLOCK {
                for x in 0..BLOCK {
                    let (xx, yy) = (b + bx * BLOCK + x, b + by * BLOCK + y);
                    let c = luma(xx, yy);
                    sum += (c - luma(xx + 1, yy)).powi(2) + (c - luma(xx, yy + 1)).powi(2);
                }
            }
            out[by * bw + bx] = sum / (BLOCK * BLOCK) as f64;
        }
    }
    out
}

fn local_shimmer(phases: &[Vec<f64>]) -> f64 {
    let n = phases[0].len();
    let (mut num, mut den) = (0.0, 0.0);
    for i in 0..n {
        let v: Vec<f64> = phases.iter().map(|p| p[i]).collect();
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        if mean < 1e-5 {
            continue; // flat block
        }
        let max = v.iter().copied().fold(f64::MIN, f64::max);
        let min = v.iter().copied().fold(f64::MAX, f64::min);
        num += max - min;
        den += mean;
    }
    if den > 0.0 { num / den } else { 0.0 }
}

/// Premultiplied sRGB RGBA -> RGB over a dark grey (composited in linear light).
fn over_grey(px: &[u8], w: u32, h: u32, bgr: bool) -> Vec<u8> {
    let bg = srgb_dec(40);
    let mut out = Vec::with_capacity((w * h * 3) as usize);
    for p in px.chunks_exact(4) {
        let a = p[3] as f32 / 255.0;
        let ch = if bgr { [p[2], p[1], p[0]] } else { [p[0], p[1], p[2]] };
        for c in ch {
            out.push(srgb_enc(srgb_dec(c) + bg * (1.0 - a)));
        }
    }
    out
}

fn write_rgb(path: &Path, w: u32, h: u32, rgb: &[u8]) -> Result<()> {
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(rgb)?;
    Ok(())
}

/// The crop of every kernel, enlarged (nearest) to about 900 px wide, in a 2 x 3 grid with labels.
fn write_sheet(dir: &Path, src: &Src, s: f32, outs: &[(Kernel, Vec<u8>, u32, u32)]) -> Result<()> {
    let font_data = std::fs::read(FONT).context(FONT)?;
    let font = FontRef::try_from_slice(&font_data)?;
    let [cx, cy, cw, ch] = src.crop;
    let (ox, oy) = ((cx * s) as u32 + BORDER, (cy * s) as u32 + BORDER);
    let (ow, oh) = ((cw * s) as u32, (ch * s) as u32);
    let zoom = (1100.0 / ow as f32).ceil().max(1.0) as u32;
    let (tw, th) = (ow * zoom, oh * zoom + 40);
    let cols = 2u32;
    let rows = (outs.len() as u32).div_ceil(cols);
    let (sw, sh) = (tw * cols + 10 * (cols - 1), th * rows + 10 * (rows - 1));
    let mut sheet = vec![0u8; (sw * sh * 4) as usize];
    for (i, (k, px, w, h)) in outs.iter().enumerate() {
        let rgb = over_grey(px, *w, *h, src.bgr);
        let (gx, gy) = ((i as u32 % cols) * (tw + 10), (i as u32 / cols) * (th + 10));
        for y in 0..oh * zoom {
            for x in 0..ow * zoom {
                let (sx, sy) = ((ox + x / zoom).min(w - 1), (oy + y / zoom).min(h - 1));
                let si = ((sy * w + sx) * 3) as usize;
                let di = (((gy + 40 + y) * sw + gx + x) * 4) as usize;
                sheet[di..di + 3].copy_from_slice(&rgb[si..si + 3]);
                sheet[di + 3] = 255;
            }
        }
        let label = format!("{}  (scale {:.2}, {}x nearest zoom)", k.name(), s, zoom);
        draw_text(&mut sheet, sw, sh, &font, 26.0, gx as f32 + 8.0, gy as f32 + 30.0, &label, [255, 255, 255]);
    }
    let path = dir.join(format!("{}_s{:.2}_sheet.png", src.name, s));
    xr_util::write_png(&path, sw, sh, false, &sheet)?;
    log::info!("[filter-test] wrote {}", path.display());
    Ok(())
}

fn load_png(path: &Path) -> Result<(u32, u32, Vec<u8>)> {
    let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).with_context(|| path.display().to_string())?));
    let mut reader = dec.read_info()?;
    let mut buf = vec![0; reader.output_buffer_size().context("png size")?];
    let info = reader.next_frame(&mut buf)?;
    if info.bit_depth != png::BitDepth::Eight {
        bail!("only 8-bit PNGs");
    }
    let n = (info.width * info.height) as usize;
    let px = match info.color_type {
        png::ColorType::Rgba => buf[..n * 4].to_vec(),
        png::ColorType::Rgb => buf[..n * 3].chunks_exact(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        png::ColorType::Grayscale => buf[..n].iter().flat_map(|&g| [g, g, g, 255]).collect(),
        t => bail!("unsupported PNG colour type {t:?}"),
    };
    Ok((info.width, info.height, px))
}

// ---------------------------------------------------------------- test pattern

const FONT: &str = "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf";

/// Grey-scale coverage text, blended in sRGB space (as GNOME's text renderer does).
#[allow(clippy::too_many_arguments)]
fn draw_text(px: &mut [u8], w: u32, h: u32, font: &FontRef, size: f32, x0: f32, baseline: f32, text: &str, color: [u8; 3]) {
    let sf = font.as_scaled(PxScale::from(size));
    let mut x = x0;
    let mut prev = None;
    for c in text.chars() {
        let id = sf.glyph_id(c);
        if let Some(p) = prev {
            x += sf.kern(p, id);
        }
        let g = id.with_scale_and_position(PxScale::from(size), ab_glyph::point(x, baseline));
        x += sf.h_advance(id);
        prev = Some(id);
        if let Some(og) = font.outline_glyph(g) {
            let b = og.px_bounds();
            og.draw(|gx, gy, cov| {
                let (xx, yy) = (b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32);
                if xx < 0 || yy < 0 || xx >= w as i32 || yy >= h as i32 {
                    return;
                }
                let i = ((yy as u32 * w + xx as u32) * 4) as usize;
                let a = cov.clamp(0.0, 1.0);
                for k in 0..3 {
                    px[i + k] = (px[i + k] as f32 * (1.0 - a) + color[k] as f32 * a).round() as u8;
                }
            });
        }
    }
}

fn fill(px: &mut [u8], w: u32, r: [u32; 4], c: [u8; 3]) {
    for y in r[1]..r[1] + r[3] {
        for x in r[0]..r[0] + r[2] {
            let i = ((y * w + x) * 4) as usize;
            px[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
}

/// Anti-aliased line of width `lw` px from a to b (coverage by distance), sRGB blend.
fn line(px: &mut [u8], w: u32, h: u32, a: (f32, f32), b: (f32, f32), lw: f32, c: [u8; 3]) {
    let (minx, maxx) = (a.0.min(b.0) - lw - 1.0, a.0.max(b.0) + lw + 1.0);
    let (miny, maxy) = (a.1.min(b.1) - lw - 1.0, a.1.max(b.1) + lw + 1.0);
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    for y in (miny.max(0.0) as u32)..(maxy.min(h as f32 - 1.0) as u32) {
        for x in (minx.max(0.0) as u32)..(maxx.min(w as f32 - 1.0) as u32) {
            let (px_, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let t = (((px_ - a.0) * dx + (py - a.1) * dy) / len2).clamp(0.0, 1.0);
            let (qx, qy) = (a.0 + t * dx - px_, a.1 + t * dy - py);
            let dist = (qx * qx + qy * qy).sqrt();
            let cov = (lw * 0.5 + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let i = ((y * w + x) * 4) as usize;
                for k in 0..3 {
                    px[i + k] = (px[i + k] as f32 * (1.0 - cov) + c[k] as f32 * cov).round() as u8;
                }
            }
        }
    }
}

/// The text-heavy test pattern at stream resolution (GNOME scale 2: 1 logical px = 2 px).
pub fn test_pattern(w: u32, h: u32) -> Result<Vec<u8>> {
    let font_data = std::fs::read(FONT).with_context(|| format!("{FONT} (Adwaita Sans)"))?;
    let font = FontRef::try_from_slice(&font_data)?;
    let mut px = vec![0u8; (w * h * 4) as usize];
    let (hw, hh) = (w / 2, h / 2);
    let light = [250, 250, 250];
    let ink = [30, 30, 30];
    let dark = [36, 36, 36];
    let paper = [225, 225, 225];
    fill(&mut px, w, [0, 0, hw, hh], light);
    fill(&mut px, w, [hw, 0, w - hw, hh], dark);
    fill(&mut px, w, [0, hh, w, h - hh], [255, 255, 255]);
    let text = "The quick brown fox jumps over the lazy dog 0123456789 Documents Downloads";
    let text2 = "illegible: Illl1|  rn m  cl d  vv w  .,;:  ~/.config/ember  Ctrl+Shift+T  WAVE";
    // Small to large: GNOME's 11 pt UI font is ~14.7 logical px = 29 px at scale 2.
    let mut y = 70.0;
    for size in [20.0, 24.0, 29.0, 36.0] {
        for t in [text, text2] {
            draw_text(&mut px, w, h, &font, size, 60.0, y, t, ink);
            draw_text(&mut px, w, h, &font, size, hw as f32 + 60.0, y, t, paper);
            y += size * 1.5;
        }
    }
    // Line gratings (1-px and 2-px lines at periods 2..8) on the light half.
    let gy = (y + 20.0) as u32;
    let mut x = 60u32;
    for (lw, period) in [(1u32, 2u32), (1, 3), (1, 4), (1, 6), (2, 4), (2, 8)] {
        // vertical lines
        for k in 0..(160 / period) {
            fill(&mut px, w, [x + k * period, gy, lw, 160], ink);
        }
        // horizontal lines below
        for k in 0..(160 / period) {
            fill(&mut px, w, [x, gy + 180 + k * period, 160, lw], ink);
        }
        x += 200;
    }
    // Diagonals, 1 px wide, 5..85 degrees.
    let (ox, oy) = (x as f32 + 40.0, gy as f32 + 340.0);
    for deg in [5.0f32, 15.0, 30.0, 45.0, 60.0, 75.0, 85.0] {
        let r = deg.to_radians();
        line(&mut px, w, h, (ox, oy), (ox + 330.0 * r.cos(), oy - 330.0 * r.sin()), 1.0, ink);
    }
    // Same text on the dark half next to a list view with 1-px separators.
    for i in 0..12u32 {
        let yy = gy + i * 56;
        if yy + 56 >= hh {
            break;
        }
        fill(&mut px, w, [hw + 60, yy + 55, 1800, 1], [70, 70, 70]);
        draw_text(&mut px, w, h, &font, 29.0, hw as f32 + 80.0, yy as f32 + 38.0, &format!("Folder {i:02}   4 items   12:3{} PM", i % 10), paper);
    }
    // Bottom half: zone plate (all frequencies and orientations up to Nyquist).
    let zr = (hh - 80) as f32 / 2.0;
    let (zx, zy) = (60.0 + zr, hh as f32 + 40.0 + zr);
    let k = std::f32::consts::PI / (2.0 * zr); // phase = k r^2: frequency reaches 0.5 cycles/px at r = zr
    for yy in (zy - zr) as u32..(zy + zr) as u32 {
        for xx in (zx - zr) as u32..(zx + zr) as u32 {
            let (dx, dy) = (xx as f32 + 0.5 - zx, yy as f32 + 0.5 - zy);
            let r2 = dx * dx + dy * dy;
            if r2 > zr * zr {
                continue;
            }
            let v = 0.5 + 0.5 * (k * r2).cos();
            let b = srgb_enc(v);
            let i = ((yy * w + xx) * 4) as usize;
            px[i..i + 3].copy_from_slice(&[b, b, b]);
        }
    }
    // Bottom right: a file-manager-like grid of labels.
    let (bx, by) = (zx + zr + 120.0, hh as f32 + 100.0);
    for row in 0..6 {
        for col in 0..6 {
            let x = bx + col as f32 * 420.0;
            let yy = by + row as f32 * 210.0;
            if x + 400.0 > w as f32 || yy + 200.0 > h as f32 {
                continue;
            }
            fill(&mut px, w, [x as u32 + 120, yy as u32, 120, 100], [53, 132, 228]);
            draw_text(&mut px, w, h, &font, 26.0, x + 60.0, yy + 150.0, &format!("project-{row}{col}.txt"), ink);
        }
    }
    Ok(px)
}
