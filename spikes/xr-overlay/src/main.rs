//! Phase 0 spike: one XR_EXTX_overlay session on Monado showing
//!   (a) a full 3D scene in a projection layer (multiview, Vulkan 1.3 dynamic rendering,
//!       optional depth via XR_KHR_composition_layer_depth), and
//!   (b) a sharp flat panel in a quad layer composited on top of it.
//!
//! Usage: xr-overlay [--seconds N] [--toggle-every S | --no-toggle] [--no-depth]
//!                   [--dump DIR]
//!   stdin: <Enter> toggles visibility, "q<Enter>" quits.
//!   RUST_LOG=debug prints one timing line per frame; info prints a 1 s summary.

mod info;
mod panel;
mod scene;
mod vulkan;

use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use ash::vk::{self, Handle};
use glam::{Vec3, Vec4};
use openxr as xr;
use openxr::sys;
use openxr::sys::Handle as _;

use crate::scene::{FrameUniforms, Scene};

/// Scene layout in the chosen reference space (y up, floor at y = 0, user looks down -Z).
pub const CUBE_POS: Vec3 = Vec3::new(0.15, 1.35, -1.5);
const QUAD_POS: Vec3 = Vec3::new(-0.35, 1.45, -1.6);
const QUAD_SIZE: (f32, f32) = (1.0, 1.0 * panel::PANEL_H as f32 / panel::PANEL_W as f32);
const NEAR: f32 = 0.05;
const FAR: f32 = 100.0;
const VIEW_TYPE: xr::ViewConfigurationType = xr::ViewConfigurationType::PRIMARY_STEREO;

struct Args {
    seconds: Option<f32>,
    toggle_every: Option<f32>,
    no_depth: bool,
    dump: Option<PathBuf>,
}

fn parse_args() -> Result<Args> {
    let mut a = Args { seconds: None, toggle_every: Some(5.0), no_depth: false, dump: None };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--seconds" => a.seconds = Some(it.next().context("--seconds N")?.parse()?),
            "--toggle-every" => a.toggle_every = Some(it.next().context("--toggle-every S")?.parse()?),
            "--no-toggle" => a.toggle_every = None,
            "--no-depth" => a.no_depth = true,
            "--dump" => a.dump = Some(it.next().context("--dump DIR")?.into()),
            other => bail!("unknown argument {other}"),
        }
    }
    Ok(a)
}

enum Input {
    Toggle,
    Quit,
}

/// An OpenXR swapchain together with per-image Vulkan views.
struct XrSwapchain {
    handle: xr::Swapchain<xr::Vulkan>,
    images: Vec<vk::Image>,
    views: Vec<vk::ImageView>,
    extent: vk::Extent2D,
}

impl XrSwapchain {
    #[allow(clippy::too_many_arguments)]
    fn new(
        session: &xr::Session<xr::Vulkan>,
        device: &ash::Device,
        format: vk::Format,
        extent: vk::Extent2D,
        layers: u32,
        usage: xr::SwapchainUsageFlags,
        flags: xr::SwapchainCreateFlags,
        aspect: vk::ImageAspectFlags,
    ) -> Result<Self> {
        let handle = session.create_swapchain(&xr::SwapchainCreateInfo {
            create_flags: flags,
            usage_flags: usage,
            format: format.as_raw() as u32,
            sample_count: 1,
            width: extent.width,
            height: extent.height,
            face_count: 1,
            array_size: layers,
            mip_count: 1,
        })?;
        let images: Vec<vk::Image> =
            handle.enumerate_images()?.into_iter().map(vk::Image::from_raw).collect();
        let views = images
            .iter()
            .map(|&img| unsafe {
                device.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(img)
                        .view_type(if layers > 1 {
                            vk::ImageViewType::TYPE_2D_ARRAY
                        } else {
                            vk::ImageViewType::TYPE_2D
                        })
                        .format(format)
                        .subresource_range(range(aspect, layers)),
                    None,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            handle,
            images,
            views,
            extent,
        })
    }

    unsafe fn destroy_views(&self, device: &ash::Device) {
        for &v in &self.views {
            unsafe { device.destroy_image_view(v, None) };
        }
    }
}

fn range(aspect: vk::ImageAspectFlags, layers: u32) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: aspect,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: layers,
    }
}

fn pick_format(available: &[u32], wanted: &[vk::Format]) -> Option<vk::Format> {
    wanted
        .iter()
        .copied()
        .find(|f| available.contains(&(f.as_raw() as u32)))
}

/// Rolling timing statistics, printed once per second.
#[derive(Default)]
struct Stats {
    frames: u32,
    cpu_ms: Vec<f32>,
    gpu_ms: Vec<f32>,
    wait_ms: Vec<f32>,
    period_ms: f32,
    hidden_frames: u32,
}

impl Stats {
    fn summary(v: &[f32]) -> String {
        if v.is_empty() {
            return "-".into();
        }
        let min = v.iter().copied().fold(f32::MAX, f32::min);
        let max = v.iter().copied().fold(0.0, f32::max);
        let avg = v.iter().sum::<f32>() / v.len() as f32;
        format!("avg {avg:.3} min {min:.3} max {max:.3}")
    }
    fn flush(&mut self) {
        log::info!(
            "1s: {} frames ({} hidden) | display period {:.3} ms | cpu {} | gpu {} | xrWaitFrame {}",
            self.frames,
            self.hidden_frames,
            self.period_ms,
            Self::summary(&self.cpu_ms),
            Self::summary(&self.gpu_ms),
            Self::summary(&self.wait_ms),
        );
        *self = Stats::default();
    }
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = parse_args()?;

    // ---------------------------------------------------------------- OpenXR instance
    let entry = unsafe { xr::Entry::load()? };
    let ext_list = info::runtime_extensions(&entry)?;
    info::print_extensions(&ext_list);

    let available = entry.enumerate_extensions()?;
    if !available.khr_vulkan_enable2 {
        bail!("runtime lacks XR_KHR_vulkan_enable2");
    }
    if !available.extx_overlay {
        bail!("runtime lacks XR_EXTX_overlay");
    }
    let mut required = xr::ExtensionSet::default();
    required.khr_vulkan_enable2 = true;
    required.extx_overlay = true;
    let use_depth = available.khr_composition_layer_depth && !args.no_depth;
    required.khr_composition_layer_depth = use_depth;

    let instance = create_instance(&entry, &required)?;
    let system = wait_for_system(&instance)?;
    info::print_system(&instance, system)?;

    // ---------------------------------------------------------------- Vulkan via OpenXR
    let mut vkc = vulkan::VkContext::new(&instance, system)?;
    let device = vkc.device.clone();

    // ---------------------------------------------------------------- overlay session
    let (session, mut frame_waiter, mut frame_stream) = create_overlay_session(&instance, system, &vkc)?;

    // Reference space: STAGE puts the floor at y = 0. Fall back to LOCAL_FLOOR, then to
    // LOCAL shifted down by an assumed 1.6 m eye height.
    let spaces = session.enumerate_reference_spaces()?;
    log::info!("reference spaces: {spaces:?}");
    let (space_type, offset_y) = if spaces.contains(&xr::ReferenceSpaceType::STAGE) {
        (xr::ReferenceSpaceType::STAGE, 0.0)
    } else if spaces.contains(&xr::ReferenceSpaceType::LOCAL_FLOOR) {
        (xr::ReferenceSpaceType::LOCAL_FLOOR, 0.0)
    } else {
        (xr::ReferenceSpaceType::LOCAL, -1.6)
    };
    log::info!("using {space_type:?}");
    let space = session.create_reference_space(
        space_type,
        xr::Posef {
            orientation: xr::Quaternionf::IDENTITY,
            position: xr::Vector3f { x: 0.0, y: offset_y, z: 0.0 },
        },
    )?;

    // ---------------------------------------------------------------- swapchains
    let formats = session.enumerate_swapchain_formats()?;
    log::info!(
        "swapchain formats: {:?}",
        formats.iter().map(|&f| vk::Format::from_raw(f as i32)).collect::<Vec<_>>()
    );
    let color_format = pick_format(
        &formats,
        &[vk::Format::R8G8B8A8_SRGB, vk::Format::B8G8R8A8_SRGB],
    )
    .context("no sRGB color swapchain format")?;
    let depth_format = pick_format(
        &formats,
        &[vk::Format::D32_SFLOAT, vk::Format::X8_D24_UNORM_PACK32, vk::Format::D24_UNORM_S8_UINT, vk::Format::D16_UNORM],
    );
    // Depth is always needed for rendering; it is only *submitted* when use_depth.
    let depth_format = depth_format.unwrap_or(vk::Format::D32_SFLOAT);
    log::info!("color {color_format:?}, depth {depth_format:?} (submitted: {use_depth})");

    let view_cfg = instance.enumerate_view_configuration_views(system, VIEW_TYPE)?;
    assert_eq!(view_cfg.len(), 2, "expected stereo");
    let eye_extent = vk::Extent2D {
        width: view_cfg[0].recommended_image_rect_width,
        height: view_cfg[0].recommended_image_rect_height,
    };
    log::info!("eye resolution {}x{}", eye_extent.width, eye_extent.height);

    let color_sc = XrSwapchain::new(
        &session,
        &device,
        color_format,
        eye_extent,
        2,
        xr::SwapchainUsageFlags::COLOR_ATTACHMENT | xr::SwapchainUsageFlags::TRANSFER_SRC,
        xr::SwapchainCreateFlags::EMPTY,
        vk::ImageAspectFlags::COLOR,
    )?;
    // If depth is submitted it comes from an XR swapchain; otherwise from a plain image would
    // be needed. To keep the spike small we always use an XR depth swapchain.
    let depth_sc = XrSwapchain::new(
        &session,
        &device,
        depth_format,
        eye_extent,
        2,
        xr::SwapchainUsageFlags::DEPTH_STENCIL_ATTACHMENT,
        xr::SwapchainCreateFlags::EMPTY,
        vk::ImageAspectFlags::DEPTH,
    )?;
    log::info!(
        "projection swapchain: {} images, depth swapchain: {} images",
        color_sc.images.len(),
        depth_sc.images.len()
    );

    // ---------------------------------------------------------------- command recording
    let cmd_pool = unsafe {
        device.create_command_pool(
            &vk::CommandPoolCreateInfo::default()
                .queue_family_index(vkc.queue_family)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
            None,
        )?
    };
    let cmd = unsafe {
        device.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default()
                .command_pool(cmd_pool)
                .command_buffer_count(1),
        )?[0]
    };
    let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None)? };
    let query_pool = unsafe {
        device.create_query_pool(
            &vk::QueryPoolCreateInfo::default()
                .query_type(vk::QueryType::TIMESTAMP)
                .query_count(2),
            None,
        )?
    };

    // ---------------------------------------------------------------- quad panel
    let quad_sc = create_panel_swapchain(&session, &vkc, cmd, fence)?;

    let scene = Scene::new(&vkc, color_format, depth_format)?;

    // Host buffer for --dump (both eyes).
    let dump_bytes = (eye_extent.width * eye_extent.height * 4 * 2) as u64;
    let (dump_buf, dump_mem, dump_ptr) = vkc.host_buffer(dump_bytes, vk::BufferUsageFlags::TRANSFER_DST)?;
    let mut dump_pending = args.dump.clone();
    if let Some(dir) = &args.dump {
        std::fs::create_dir_all(dir)?;
        write_ppm(&dir.join("panel.ppm"), panel::PANEL_W, panel::PANEL_H, &panel::generate(), false)?;
    }

    // ---------------------------------------------------------------- stdin
    let (input_tx, input_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        while std::io::stdin().read_line(&mut line).unwrap_or(0) > 0 {
            let msg = if line.trim() == "q" { Input::Quit } else { Input::Toggle };
            if input_tx.send(msg).is_err() {
                break;
            }
            line.clear();
        }
    });

    // ---------------------------------------------------------------- main loop
    let start = Instant::now();
    let mut last_toggle = Instant::now();
    let mut last_stats = Instant::now();
    let mut stats = Stats::default();
    let mut visible = true;
    let mut running = false;
    let mut exit_requested = false;
    let mut event_buf = xr::EventDataBuffer::new();
    let mut frame_index: u64 = 0;
    let mut first_frame_logged = false;

    'main: loop {
        // ---- input / timers
        let mut quit = args.seconds.is_some_and(|s| start.elapsed().as_secs_f32() > s);
        while let Ok(msg) = input_rx.try_recv() {
            match msg {
                Input::Quit => quit = true,
                Input::Toggle => {
                    visible = !visible;
                    log::info!("visibility toggled by stdin -> {}", if visible { "shown" } else { "hidden" });
                }
            }
        }
        if let Some(every) = args.toggle_every {
            if last_toggle.elapsed().as_secs_f32() >= every {
                visible = !visible;
                last_toggle = Instant::now();
                log::info!("visibility toggled by timer -> {}", if visible { "shown" } else { "hidden" });
            }
        }
        if quit && !exit_requested {
            exit_requested = true;
            if running {
                log::info!("requesting session exit");
                session.request_exit()?;
            } else {
                break 'main;
            }
        }

        // ---- OpenXR events
        while let Some(event) = instance.poll_event(&mut event_buf)? {
            use xr::Event::*;
            match event {
                SessionStateChanged(e) => {
                    log::info!("session state -> {:?}", e.state());
                    match e.state() {
                        xr::SessionState::READY => {
                            session.begin(VIEW_TYPE)?;
                            running = true;
                        }
                        xr::SessionState::STOPPING => {
                            session.end()?;
                            running = false;
                        }
                        xr::SessionState::EXITING | xr::SessionState::LOSS_PENDING => break 'main,
                        _ => {}
                    }
                }
                MainSessionVisibilityChangedEXTX(e) => {
                    log::info!("main session visible: {} (flags {:?})", e.visible(), e.flags());
                }
                InstanceLossPending(_) => break 'main,
                EventsLost(e) => log::warn!("lost {} events", e.lost_event_count()),
                _ => {}
            }
        }
        if !running {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }

        // ---- frame
        let t_wait = Instant::now();
        let fs = frame_waiter.wait()?;
        let wait_ms = t_wait.elapsed().as_secs_f32() * 1e3;
        let t_cpu = Instant::now();
        frame_stream.begin()?;
        stats.period_ms = fs.predicted_display_period.as_nanos() as f32 / 1e6;
        frame_index += 1;
        if last_stats.elapsed() >= Duration::from_secs(1) {
            stats.flush();
            last_stats = Instant::now();
        }

        if !visible || !fs.should_render {
            // Submitting zero layers is how an overlay disappears.
            end_frame(&session, fs.predicted_display_time, &[])?;
            stats.hidden_frames += 1;
            stats.frames += 1;
            continue;
        }

        let (_flags, views) = session.locate_views(VIEW_TYPE, fs.predicted_display_time, &space)?;

        // Per-eye matrices.
        let mut u = FrameUniforms {
            view_proj: Default::default(),
            inv_view_proj: Default::default(),
            cam_pos: Default::default(),
            light_dir: Vec4::from((Vec3::new(0.4, 0.8, 0.3).normalize(), 0.0)),
            params: Vec4::new(start.elapsed().as_secs_f32(), 0.0, 0.0, 0.0),
        };
        for (i, v) in views.iter().enumerate() {
            let world_from_eye = scene::pose_to_mat(v.pose);
            let vp = scene::projection(v.fov, NEAR, FAR) * world_from_eye.inverse();
            u.view_proj[i] = vp;
            u.inv_view_proj[i] = vp.inverse();
            u.cam_pos[i] = world_from_eye.w_axis;
        }
        scene.update_uniforms(&u);

        let ci = acquire(&color_sc.handle)?;
        let di = acquire(&depth_sc.handle)?;

        unsafe {
            device.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
            device.cmd_reset_query_pool(cmd, query_pool, 0, 2);
            device.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::TOP_OF_PIPE, query_pool, 0);

            // Acquired images are in COLOR_ATTACHMENT_OPTIMAL / DEPTH_STENCIL_ATTACHMENT_OPTIMAL
            // (XR_KHR_vulkan_enable); we clear anyway so UNDEFINED discards cheaply.
            let barriers = [
                image_barrier(
                    color_sc.images[ci],
                    vk::ImageAspectFlags::COLOR,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                    vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                    vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
                ),
                image_barrier(
                    depth_sc.images[di],
                    vk::ImageAspectFlags::DEPTH,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                    vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
                    vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
                ),
            ];
            device.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&barriers));

            let color_att = [vk::RenderingAttachmentInfo::default()
                .image_view(color_sc.views[ci])
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: [0.0, 0.0, 0.0, 1.0] } })];
            let depth_att = vk::RenderingAttachmentInfo::default()
                .image_view(depth_sc.views[di])
                .image_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                // Store depth only if the compositor will read it.
                .store_op(if use_depth { vk::AttachmentStoreOp::STORE } else { vk::AttachmentStoreOp::DONT_CARE })
                .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 } });
            let rendering = vk::RenderingInfo::default()
                .render_area(vk::Rect2D { offset: vk::Offset2D::default(), extent: eye_extent })
                .layer_count(1) // ignored when view_mask != 0
                .view_mask(0b11)
                .color_attachments(&color_att)
                .depth_attachment(&depth_att);
            device.cmd_begin_rendering(cmd, &rendering);
            scene.record(&device, cmd, eye_extent, u.params.x);
            device.cmd_end_rendering(cmd);

            if dump_pending.is_some() {
                record_dump_copy(&device, cmd, color_sc.images[ci], eye_extent, dump_buf);
            }

            device.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::BOTTOM_OF_PIPE, query_pool, 1);
            device.end_command_buffer(cmd)?;

            let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
            device.queue_submit2(vkc.queue, &[vk::SubmitInfo2::default().command_buffer_infos(&cmds)], fence)?;
        }
        let cpu_ms = t_cpu.elapsed().as_secs_f32() * 1e3;

        // One frame in flight: wait for the GPU before releasing images to the runtime.
        // (Phase 1 should pipeline: release right after submit; Monado's Vulkan client
        // waits on the app's queue itself.)
        let gpu_ms = unsafe {
            device.wait_for_fences(&[fence], true, u64::MAX)?;
            device.reset_fences(&[fence])?;
            let mut ts = [0u64; 2];
            device.get_query_pool_results(query_pool, 0, &mut ts, vk::QueryResultFlags::TYPE_64)?;
            (ts[1].wrapping_sub(ts[0])) as f32 * vkc.timestamp_period / 1e6
        };

        if let Some(dir) = dump_pending.take() {
            let data = unsafe { std::slice::from_raw_parts(dump_ptr, dump_bytes as usize) };
            let bgr = color_format == vk::Format::B8G8R8A8_SRGB;
            let half = data.len() / 2;
            write_ppm(&dir.join("eye_left.ppm"), eye_extent.width, eye_extent.height, &data[..half], bgr)?;
            write_ppm(&dir.join("eye_right.ppm"), eye_extent.width, eye_extent.height, &data[half..], bgr)?;
            log::info!("dumped frame to {}", dir.display());
        }

        color_sc.handle_release()?;
        depth_sc.handle_release()?;

        // ---- composition layers (raw structs so we can chain depth info)
        let sub = |sc: &XrSwapchain, layer: u32| sys::SwapchainSubImage {
            swapchain: sc.handle.as_raw(),
            image_rect: xr::Rect2Di {
                offset: xr::Offset2Di { x: 0, y: 0 },
                extent: xr::Extent2Di { width: sc.extent.width as i32, height: sc.extent.height as i32 },
            },
            image_array_index: layer,
        };
        let depth_infos: [sys::CompositionLayerDepthInfoKHR; 2] = std::array::from_fn(|i| {
            sys::CompositionLayerDepthInfoKHR {
                ty: sys::CompositionLayerDepthInfoKHR::TYPE,
                next: ptr::null(),
                sub_image: sub(&depth_sc, i as u32),
                min_depth: 0.0,
                max_depth: 1.0,
                near_z: NEAR,
                far_z: FAR,
            }
        });
        let proj_views: [sys::CompositionLayerProjectionView; 2] = std::array::from_fn(|i| {
            sys::CompositionLayerProjectionView {
                ty: sys::CompositionLayerProjectionView::TYPE,
                next: if use_depth { &depth_infos[i] as *const _ as *const c_void } else { ptr::null() },
                pose: views[i].pose,
                fov: views[i].fov,
                sub_image: sub(&color_sc, i as u32),
            }
        });
        let projection = sys::CompositionLayerProjection {
            ty: sys::CompositionLayerProjection::TYPE,
            next: ptr::null(),
            layer_flags: xr::CompositionLayerFlags::EMPTY,
            space: space.as_raw(),
            view_count: 2,
            views: proj_views.as_ptr(),
        };
        let quad = sys::CompositionLayerQuad {
            ty: sys::CompositionLayerQuad::TYPE,
            next: ptr::null(),
            layer_flags: xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA,
            space: space.as_raw(),
            eye_visibility: xr::EyeVisibility::BOTH,
            sub_image: sub(&quad_sc, 0),
            pose: xr::Posef {
                orientation: xr::Quaternionf::IDENTITY,
                position: xr::Vector3f { x: QUAD_POS.x, y: QUAD_POS.y, z: QUAD_POS.z },
            },
            size: xr::Extent2Df { width: QUAD_SIZE.0, height: QUAD_SIZE.1 },
        };
        // Back-to-front: projection first, quad on top.
        let layers: [*const sys::CompositionLayerBaseHeader; 2] = [
            &projection as *const _ as *const _,
            &quad as *const _ as *const _,
        ];
        end_frame(&session, fs.predicted_display_time, &layers)?;

        if !first_frame_logged {
            first_frame_logged = true;
            log::info!("first frame with layers submitted OK (frame {frame_index})");
        }
        log::debug!(
            "frame {frame_index}: cpu {cpu_ms:.3} ms, gpu {gpu_ms:.3} ms, wait {wait_ms:.3} ms, period {:.3} ms",
            stats.period_ms
        );
        stats.frames += 1;
        stats.cpu_ms.push(cpu_ms);
        stats.gpu_ms.push(gpu_ms);
        stats.wait_ms.push(wait_ms);
    }

    // ---------------------------------------------------------------- teardown
    log::info!(
        "exiting after {:.1} s, {frame_index} frames; Vulkan validation: {} errors, {} warnings",
        start.elapsed().as_secs_f32(),
        vulkan::VALIDATION_ERRORS.load(std::sync::atomic::Ordering::Relaxed),
        vulkan::VALIDATION_WARNINGS.load(std::sync::atomic::Ordering::Relaxed),
    );
    unsafe {
        device.device_wait_idle()?;
        scene.destroy(&device);
        color_sc.destroy_views(&device);
        depth_sc.destroy_views(&device);
        quad_sc.destroy_views(&device);
        device.destroy_buffer(dump_buf, None);
        device.free_memory(dump_mem, None);
        device.destroy_query_pool(query_pool, None);
        device.destroy_fence(fence, None);
        device.destroy_command_pool(cmd_pool, None);
    }
    // OpenXR objects must go before the Vulkan device they were created with.
    drop((color_sc, depth_sc, quad_sc, space, frame_stream, frame_waiter, session));
    unsafe { vkc.destroy() };
    drop(instance);
    Ok(())
}

impl XrSwapchain {
    fn handle_release(&self) -> Result<()> {
        release(&self.handle)
    }
}

// The openxr crate wants `&mut Swapchain` for acquire/release; we only ever touch a swapchain
// from this thread, so use the raw entry points with a shared reference instead.
fn acquire(sc: &xr::Swapchain<xr::Vulkan>) -> Result<usize> {
    let fp = sc.instance().fp();
    let mut idx = 0u32;
    unsafe {
        info::xr_ok((fp.acquire_swapchain_image)(sc.as_raw(), ptr::null(), &mut idx))?;
        let wait = sys::SwapchainImageWaitInfo {
            ty: sys::SwapchainImageWaitInfo::TYPE,
            next: ptr::null(),
            timeout: xr::Duration::INFINITE,
        };
        info::xr_ok((fp.wait_swapchain_image)(sc.as_raw(), &wait))?;
    }
    Ok(idx as usize)
}

fn release(sc: &xr::Swapchain<xr::Vulkan>) -> Result<()> {
    let fp = sc.instance().fp();
    unsafe { info::xr_ok((fp.release_swapchain_image)(sc.as_raw(), ptr::null()))? };
    Ok(())
}

fn end_frame(
    session: &xr::Session<xr::Vulkan>,
    display_time: xr::Time,
    layers: &[*const sys::CompositionLayerBaseHeader],
) -> Result<()> {
    let info = sys::FrameEndInfo {
        ty: sys::FrameEndInfo::TYPE,
        next: ptr::null(),
        display_time,
        environment_blend_mode: xr::EnvironmentBlendMode::OPAQUE,
        layer_count: layers.len() as u32,
        layers: layers.as_ptr(),
    };
    unsafe { info::xr_ok((session.instance().fp().end_frame)(session.as_raw(), &info))? };
    Ok(())
}

fn create_instance(entry: &xr::Entry, exts: &xr::ExtensionSet) -> Result<xr::Instance> {
    // Try OpenXR 1.1 first, fall back to 1.0.
    let mut last_err = None;
    for api in [xr::Version::new(1, 1, 0), xr::Version::new(1, 0, 0)] {
        match entry.create_instance(
            &xr::ApplicationInfo {
                application_name: "underworld-xr-overlay-spike",
                application_version: 0,
                engine_name: "underworld",
                engine_version: 0,
                api_version: api,
            },
            exts,
            &[],
        ) {
            Ok(i) => {
                log::info!("XrInstance created with API {api}");
                return Ok(i);
            }
            Err(e) => {
                log::warn!("xrCreateInstance with API {api} failed: {e}");
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap().into())
}

fn wait_for_system(instance: &xr::Instance) -> Result<xr::SystemId> {
    for attempt in 0..30 {
        match instance.system(xr::FormFactor::HEAD_MOUNTED_DISPLAY) {
            Ok(s) => return Ok(s),
            Err(sys::Result::ERROR_FORM_FACTOR_UNAVAILABLE) => {
                if attempt == 0 {
                    log::warn!("HMD not available yet, waiting...");
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => return Err(e.into()),
        }
    }
    bail!("no HMD")
}

/// xrCreateSession with XrGraphicsBindingVulkan2KHR -> XrSessionCreateInfoOverlayEXTX.
fn create_overlay_session(
    instance: &xr::Instance,
    system: xr::SystemId,
    vkc: &vulkan::VkContext,
) -> Result<(xr::Session<xr::Vulkan>, xr::FrameWaiter, xr::FrameStream<xr::Vulkan>)> {
    let overlay = sys::SessionCreateInfoOverlayEXTX {
        ty: sys::SessionCreateInfoOverlayEXTX::TYPE,
        next: ptr::null(),
        create_flags: sys::OverlaySessionCreateFlagsEXTX::EMPTY,
        // 0 = closest to the main app's layers; higher numbers are composited on top.
        session_layers_placement: 0,
    };
    let binding = sys::GraphicsBindingVulkanKHR {
        ty: sys::GraphicsBindingVulkanKHR::TYPE,
        next: &overlay as *const _ as *const c_void,
        instance: vkc.instance.handle().as_raw() as _,
        physical_device: vkc.physical_device.as_raw() as _,
        device: vkc.device.handle().as_raw() as _,
        queue_family_index: vkc.queue_family,
        queue_index: 0,
    };
    let info = sys::SessionCreateInfo {
        ty: sys::SessionCreateInfo::TYPE,
        next: &binding as *const _ as *const c_void,
        create_flags: sys::SessionCreateFlags::EMPTY,
        system_id: system,
    };
    let mut handle = sys::Session::NULL;
    unsafe {
        info::xr_ok((instance.fp().create_session)(instance.as_raw(), &info, &mut handle))
            .context("xrCreateSession (overlay)")?;
        log::info!("overlay session created (placement 0)");
        Ok(xr::Session::from_raw(instance.clone(), handle, Box::new(())))
    }
}

/// Creates the quad-layer swapchain and uploads the generated panel texture once.
/// Tries XR_SWAPCHAIN_CREATE_STATIC_IMAGE_BIT first (a single image, written once).
fn create_panel_swapchain(
    session: &xr::Session<xr::Vulkan>,
    vkc: &vulkan::VkContext,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
) -> Result<XrSwapchain> {
    let device = &vkc.device;
    let formats = session.enumerate_swapchain_formats()?;
    let format = pick_format(&formats, &[vk::Format::R8G8B8A8_SRGB]).context("no RGBA8 sRGB")?;
    let extent = vk::Extent2D { width: panel::PANEL_W, height: panel::PANEL_H };
    let usage = xr::SwapchainUsageFlags::TRANSFER_DST
        | xr::SwapchainUsageFlags::SAMPLED
        | xr::SwapchainUsageFlags::COLOR_ATTACHMENT;
    let sc = match XrSwapchain::new(
        session, device, format, extent, 1, usage,
        xr::SwapchainCreateFlags::STATIC_IMAGE, vk::ImageAspectFlags::COLOR,
    ) {
        Ok(sc) => {
            log::info!("quad swapchain: STATIC_IMAGE accepted ({} image(s))", sc.images.len());
            sc
        }
        Err(e) => {
            log::warn!("STATIC_IMAGE swapchain failed ({e}); using a normal swapchain");
            XrSwapchain::new(
                session, device, format, extent, 1, usage,
                xr::SwapchainCreateFlags::EMPTY, vk::ImageAspectFlags::COLOR,
            )?
        }
    };

    let pixels = panel::generate();
    let (staging, staging_mem, ptr) =
        vkc.host_buffer(pixels.len() as u64, vk::BufferUsageFlags::TRANSFER_SRC)?;
    unsafe { ptr::copy_nonoverlapping(pixels.as_ptr(), ptr, pixels.len()) };

    // A quad layer keeps showing the last *released* image, so one acquire/copy/release is enough.
    let idx = acquire(&sc.handle)?;
    unsafe {
        device.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
        let to_dst = [image_barrier(
            sc.images[idx], vk::ImageAspectFlags::COLOR,
            vk::ImageLayout::UNDEFINED, vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_WRITE,
        )];
        device.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&to_dst));
        device.cmd_copy_buffer_to_image(
            cmd, staging, sc.images[idx], vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &[vk::BufferImageCopy {
                image_subresource: vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, base_array_layer: 0, layer_count: 1,
                },
                image_extent: vk::Extent3D { width: extent.width, height: extent.height, depth: 1 },
                ..Default::default()
            }],
        );
        // Release layout must be COLOR_ATTACHMENT_OPTIMAL (XR_KHR_vulkan_enable swapchain rules).
        let to_color = [vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .dst_access_mask(vk::AccessFlags2::MEMORY_READ)
            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .image(sc.images[idx])
            .subresource_range(range(vk::ImageAspectFlags::COLOR, 1))];
        device.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&to_color));
        device.end_command_buffer(cmd)?;
        let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
        device.queue_submit2(vkc.queue, &[vk::SubmitInfo2::default().command_buffer_infos(&cmds)], fence)?;
        device.wait_for_fences(&[fence], true, u64::MAX)?;
        device.reset_fences(&[fence])?;
        device.destroy_buffer(staging, None);
        device.free_memory(staging_mem, None);
    }
    release(&sc.handle)?;
    Ok(sc)
}

fn image_barrier(
    image: vk::Image,
    aspect: vk::ImageAspectFlags,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
    dst_stage: vk::PipelineStageFlags2,
    dst_access: vk::AccessFlags2,
) -> vk::ImageMemoryBarrier2<'static> {
    vk::ImageMemoryBarrier2::default()
        .src_stage_mask(dst_stage)
        .src_access_mask(vk::AccessFlags2::NONE)
        .dst_stage_mask(dst_stage)
        .dst_access_mask(dst_access)
        .old_layout(old)
        .new_layout(new)
        .image(image)
        .subresource_range(range(aspect, vk::REMAINING_ARRAY_LAYERS))
}

/// Copies both array layers of the rendered color image into `buf` (for --dump).
unsafe fn record_dump_copy(d: &ash::Device, cmd: vk::CommandBuffer, img: vk::Image, ext: vk::Extent2D, buf: vk::Buffer) {
    let to_src = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
        .src_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::COPY)
        .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
        .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
        .image(img)
        .subresource_range(range(vk::ImageAspectFlags::COLOR, 2))];
    let back = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COPY)
        .src_access_mask(vk::AccessFlags2::TRANSFER_READ)
        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .dst_access_mask(vk::AccessFlags2::MEMORY_READ)
        .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
        .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .image(img)
        .subresource_range(range(vk::ImageAspectFlags::COLOR, 2))];
    unsafe {
        d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&to_src));
        d.cmd_copy_image_to_buffer(
            cmd, img, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, buf,
            &[vk::BufferImageCopy {
                image_subresource: vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, base_array_layer: 0, layer_count: 2,
                },
                image_extent: vk::Extent3D { width: ext.width, height: ext.height, depth: 1 },
                ..Default::default()
            }],
        );
        d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&back));
    }
}

fn write_ppm(path: &std::path::Path, w: u32, h: u32, rgba: &[u8], bgr: bool) -> Result<()> {
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    out.reserve((w * h * 3) as usize);
    for p in rgba.chunks_exact(4).take((w * h) as usize) {
        if bgr {
            out.extend_from_slice(&[p[2], p[1], p[0]]);
        } else {
            out.extend_from_slice(&p[..3]);
        }
    }
    std::fs::write(path, out)?;
    Ok(())
}
