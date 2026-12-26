//! env-preview: headless Vulkan (no OpenXR). Bakes the environment and writes preview PNGs to
//! $XDG_CACHE_HOME/halcyon/env-preview/, then measures the per-frame draw cost with GPU timestamps.
//!
//! Usage: env-preview [--afterglow] [--params FILE] [--shaders DIR] [--out DIR] [--low] [--validation]
//!                    [--write-params FILE] [--test-reload] [--lighting]
//!
//! `--lighting` writes nothing: it times `Env::lighting_map` against the `read_sky` readback
//! and prints how far the CPU map is from the box-filtered bake.

use anyhow::{anyhow, bail, Context, Result};
use ash::vk;
use glam::{Mat4, Vec3};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use halcyon_env::{DeviceContext, Env, EnvConfig, EnvMode, View};

const COLOR: vk::Format = vk::Format::R8G8B8A8_SRGB;
const DEPTH: vk::Format = vk::Format::D32_SFLOAT;
/// What the host spends on a sky per frame.
const SLICE: std::time::Duration = std::time::Duration::from_millis(4);

struct Target {
    image: vk::Image,
    view: vk::ImageView,
    depth: vk::Image,
    depth_view: vk::ImageView,
    mem: Vec<vk::DeviceMemory>,
    size: u32,
}

struct Ctx {
    _entry: ash::Entry,
    instance: ash::Instance,
    pdev: vk::PhysicalDevice,
    device: ash::Device,
    queue: vk::Queue,
    bake_queue: Option<vk::Queue>,
    timeline: bool,
    queue_lock: Arc<Mutex<()>>,
    qfi: u32,
    pool: vk::CommandPool,
    mem_props: vk::PhysicalDeviceMemoryProperties,
    ts_period: f32,
    validation: Option<(ash::ext::debug_utils::Instance, vk::DebugUtilsMessengerEXT, Box<AtomicUsize>)>,
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let mut args = std::env::args().skip(1);
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .context("set XDG_CACHE_HOME or HOME")?.join("halcyon/env-preview");
    let mut out = cache.clone();
    let mut params: Option<PathBuf> = None;
    let mut shaders: Option<PathBuf> = None;
    let mut validation = false;
    let mut low = false;
    let mut afterglow = false;
    let mut test_reload = false;
    let mut lighting = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--params" => params = Some(args.next().context("--params FILE")?.into()),
            "--shaders" => shaders = Some(args.next().context("--shaders DIR")?.into()),
            "--out" => out = args.next().context("--out DIR")?.into(),
            "--validation" => validation = true,
            "--low" => low = true,
            "--afterglow" => afterglow = true,
            "--test-reload" => test_reload = true,
            "--lighting" => lighting = true,
            "--write-params" => {
                let p: PathBuf = args.next().context("--write-params FILE")?.into();
                std::fs::write(&p, halcyon_env::params::Params::DEFAULT_TOML)?;
                println!("wrote {}", p.display());
                return Ok(());
            }
            _ => bail!("unknown argument {a}"),
        }
    }
    if !test_reload && !lighting {
        std::fs::create_dir_all(&out)?;
    }
    if low || test_reload {
        std::fs::create_dir_all(&cache)?;
    }
    if low {
        // Force the fallback sizes through a temporary params file layered on the given one.
        let base = params.as_ref().map(std::fs::read_to_string).transpose()?.unwrap_or_default();
        let mut doc: toml::Table = toml::from_str(&base)?;
        for k in ["sky"] {
            let t = doc.entry(k).or_insert(toml::Value::Table(Default::default()));
            t.as_table_mut().unwrap().insert("resolution".into(), "low".into());
        }
        let p = cache.join(format!("halcyon-env-low-{}.toml", std::process::id()));
        std::fs::write(&p, toml::to_string(&doc)?)?;
        params = Some(p);
    }

    let reload_dir = cache.join(format!("halcyon-env-reload-{}", std::process::id()));
    if test_reload {
        // Scratch override dir + params file the reload test can break and fix.
        std::fs::create_dir_all(&reload_dir)?;
        let p = reload_dir.join("env-params.toml");
        std::fs::write(&p, params.as_ref().map(std::fs::read_to_string).transpose()?.unwrap_or_default())?;
        params = Some(p);
        shaders = Some(reload_dir.clone());
    }
    let ctx = Ctx::new(validation, test_reload)?;
    let mut cfg = EnvConfig::new(COLOR, DEPTH);
    cfg.prepare_afterglow = afterglow || test_reload;
    cfg.start_afterglow = afterglow && !test_reload;
    cfg.params_path = params;
    cfg.shader_dir = shaders;
    let t = std::time::Instant::now();
    let dev = DeviceContext {
        instance: ctx.instance.clone(),
        physical_device: ctx.pdev,
        device: ctx.device.clone(),
        queue: ctx.queue,
        queue_family_index: ctx.qfi,
    };
    let mut env = Env::new(&dev, cfg).map_err(|e| anyhow!(e))?;
    let r = env.last_report().clone();
    println!("Env::new total {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
    println!("  shader compile + pipelines: {:.0} ms", r.compile.as_secs_f64() * 1e3);
    if let Some((d, e)) = r.sky_bake {
        println!("  sky bake {}x{}: {:.0} ms", e.width, e.height, d.as_secs_f64() * 1e3);
    }
    if let Some(e) = env.last_error() {
        println!("  startup error (fell back to built-ins): {e}");
    }

    if afterglow && !test_reload {
        anyhow::ensure!(env.set_afterglow(true), "Afterglow unavailable");
    }

    if lighting {
        let result = compare_lighting(&env);
        drop(env);
        return result.and(ctx.destroy());
    }

    if test_reload {
        // As with SteamVR: no sky at all.
        let mut none = EnvConfig::new(COLOR, DEPTH);
        none.bake_at_start = false;
        let bare = Env::new(&dev, none).map_err(|e| anyhow!(e))?;
        anyhow::ensure!(bare.is_bare() && bare.last_report().sky_bake.is_none(), "a sky that nobody asked for");
        drop(bare);
        println!("started without a sky");
        let result = test_hot_reload(&ctx, &mut env, &reload_dir);
        let _ = std::fs::remove_dir_all(&reload_dir);
        drop(env);
        let validation_result = ctx.destroy();
        return result.and(validation_result);
    }

    // (a) equirect
    let (w, h, rgb) = env.read_sky(4).map_err(|e| anyhow!(e))?;
    let px: Vec<u8> = rgb.iter().enumerate().map(|(i, &v)| encode_srgb(v, i)).collect();
    write_png(&out.join("sky-equirect.png"), w, h, png::ColorType::Rgb, &px)?;
    println!("wrote sky-equirect.png ({w}x{h})");

    // (b) perspective renders at 2048^2, ~100 deg FOV
    let target = ctx.target(2048)?;
    let glow = env.params().sky.glow_azimuth;
    let aurora = env.params().sky.aurora[0].azimuth;
    let shots = if env.params().sky.clouds {
        [
            ("view-horizon.png", 0.0, 0.0),
            ("view-floor.png", glow, -30.0),
            ("view-afterglow.png", glow, 12.0),
        ]
    } else {
        [
            ("view-horizon.png", glow + 30.0, 0.0),
            ("view-floor.png", glow + 30.0, -30.0),
            ("view-aurora.png", aurora + 10.0, 8.0),
        ]
    };
    for (name, yaw, pitch) in shots {
        let views = eye_views(yaw, pitch, 100.0);
        ctx.render(&env, &target, &views, None)?;
        let px = ctx.read_layer0(&target)?;
        write_png(&out.join(name), 2048, 2048, png::ColorType::Rgba, &px)?;
        println!("wrote {name}");
    }

    // Mode check: OverGame draws nothing.
    env.set_mode(EnvMode::OverGame);
    ctx.render(&env, &target, &eye_views(0.0, 0.0, 100.0), None)?;
    let px = ctx.read_layer0(&target)?;
    println!("OverGame draws nothing: {}", px.iter().all(|&b| b == 0));
    env.set_mode(EnvMode::Home);

    // Draw cost at 2560^2 per eye, multiview.
    let big = ctx.target(2560)?;
    let views = eye_views(glow + 30.0, -10.0, 104.0);
    let mut with_env = Vec::new();
    let mut without = Vec::new();
    for i in 0..120 {
        env.set_mode(if i % 2 == 0 { EnvMode::Home } else { EnvMode::OverGame });
        let ms = ctx.render_timed(&env, &big, &views)?;
        if i >= 20 {
            if i % 2 == 0 { with_env.push(ms) } else { without.push(ms) }
        }
    }
    env.set_mode(EnvMode::Home);
    let med = |v: &mut Vec<f64>| { v.sort_by(f64::total_cmp); v[v.len() / 2] };
    let (a, b) = (med(&mut with_env), med(&mut without));
    println!(
        "projection pass 2x2560^2 multiview (clear colour+depth): with env {a:.3} ms, without {b:.3} ms -> env draw ~{:.3} ms",
        a - b
    );

    ctx.destroy_target(big);
    ctx.destroy_target(target);
    drop(env);
    ctx.destroy()
}

fn sky_of(env: &Env) -> Option<vk::Image> {
    env.sky_image().map(|s| s.0)
}

fn test_hot_reload(ctx: &Ctx, env: &mut Env, dir: &Path) -> Result<()> {
    let target = ctx.target(128)?;
    let views = eye_views(0.0, 0.0, 100.0);
    let result = (|| {
        ctx.render(env, &target, &views, None)?;
        let before = ctx.read_layer0(&target)?;
        let primary = env.params().clone();
        // Only the selected sky is there: a switch is black until the other is baked.
        let bake = |env: &mut Env| -> Result<(u32, std::time::Duration)> {
            let (mut parts, mut slowest) = (0, std::time::Duration::ZERO);
            loop {
                let t = std::time::Instant::now();
                let done = env.rebake_sky(SLICE).map_err(anyhow::Error::msg)?;
                slowest = slowest.max(t.elapsed());
                parts += 1;
                if done {
                    return Ok((parts, slowest));
                }
            }
        };
        anyhow::ensure!(env.set_afterglow(true) && env.params() == &primary.afterglow() && !env.has_sky());
        env.free_other_sky(0);
        unsafe { env.retire_completed(0) };
        ctx.render(env, &target, &views, None)?;
        anyhow::ensure!(ctx.read_layer0(&target)?.iter().all(|b| *b == 0), "a sky that isn't there is drawn");
        let (dusk_parts, dusk_slowest) = bake(env)?;
        ctx.render(env, &target, &views, None)?;
        let dusk = ctx.read_layer0(&target)?;
        anyhow::ensure!(dusk != before && dusk.iter().any(|b| *b != 0), "sky selection did not change the view");

        // A change of mind while the first is baked again.
        env.set_afterglow(false);
        env.free_other_sky(0);
        anyhow::ensure!(!env.rebake_sky(SLICE).map_err(anyhow::Error::msg)?);
        env.set_afterglow(true);
        anyhow::ensure!(!env.rebake_sky(SLICE).map_err(anyhow::Error::msg)?);
        env.set_afterglow(false);
        let (parts, slowest) = bake(env)?;
        env.free_other_sky(0);
        unsafe { env.retire_completed(0) };
        ctx.render(env, &target, &views, None)?;
        anyhow::ensure!(env.has_sky() && ctx.read_layer0(&target)? == before, "the sky came back different");

        // Without any, a reload bakes none either.
        env.free_skies(0);
        unsafe { env.retire_completed(0) };
        let report = env.reload_shaders().map_err(anyhow::Error::msg)?;
        anyhow::ensure!(env.is_bare() && report.sky_bake.is_none());
        bake(env)?;
        ctx.render(env, &target, &views, None)?;
        anyhow::ensure!(ctx.read_layer0(&target)? == before);
        println!("rebaked: Aurora in {parts} parts, the slowest {:.1} ms; Afterglow in {dusk_parts}, {:.1} ms", slowest.as_secs_f64() * 1e3, dusk_slowest.as_secs_f64() * 1e3);
        let old_sky = sky_of(env);

        let sky = dir.join("sky_bake.frag");
        std::fs::write(&sky, "#version 450\nvoid main() { this is not glsl }\n")?;
        let worker = unsafe { env.reload_worker(None, ctx.queue_lock.clone()) };
        let callback = std::thread::spawn({
            let sky = sky.clone();
            move || worker.prepare_reload(&[sky])
        });
        let Err(error) = callback.join().expect("reload thread panicked") else {
            bail!("expected a worker compile failure");
        };
        anyhow::ensure!(error.contains("sky_bake.frag"));
        anyhow::ensure!(sky_of(env) == old_sky);
        anyhow::ensure!(env.poll_reload().transpose().is_err() && env.last_error().is_some());
        anyhow::ensure!(sky_of(env) == old_sky);

        // Change the sky drastically. Keeping an invalid draw override on disk verifies
        // that a sky-only batch uses the last good draw stage from its snapshot.
        let draw = dir.join("sky_draw.frag");
        std::fs::write(&draw, "broken draw shader")?;
        std::fs::write(&sky, "#version 450\nlayout(location=0) out vec4 color;\nvoid main() { color = vec4(0.3, 0.0, 0.0, 1.0); }\n")?;
        let worker = unsafe { env.reload_worker(None, ctx.queue_lock.clone()) };
        let (job, mut serial) = std::thread::scope(|scope| -> Result<_> {
            let callback = scope.spawn(|| worker.prepare_reload(std::slice::from_ref(&sky)));
            let mut frames = 0;
            loop {
                ctx.render(env, &target, &views, None)?;
                frames += 1;
                if callback.is_finished() {
                    break;
                }
            }
            anyhow::ensure!(ctx.read_layer0(&target)? == before);
            println!("submitted {frames} draws with the old sky while preparing");
            Ok((callback.join().expect("reload thread panicked").map_err(anyhow::Error::msg)?, frames + 2))
        })?;

        // On devices with timeline semaphores, keep the old submission pending until after apply.
        let gate = if ctx.timeline {
            let mut kind = vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
            Some(unsafe { ctx.device.create_semaphore(&vk::SemaphoreCreateInfo::default().push_next(&mut kind), None) }?)
        } else {
            None
        };
        let (cmd, fence) = ctx.submit_frame_wait(gate, |cmd| ctx.record_pass(cmd, env, &target, &views, None))?;
        let applied = env.apply_reload(job, serial);
        unsafe {
            env.retire_completed(serial - 1);
            if let Some(gate) = gate {
                ctx.device.signal_semaphore(&vk::SemaphoreSignalInfo::default().semaphore(gate).value(1))?;
            }
        }
        ctx.finish_frame(cmd, fence)?;
        if let Some(gate) = gate {
            unsafe { ctx.device.destroy_semaphore(gate, None) };
        }
        anyhow::ensure!(ctx.read_layer0(&target)? == before, "old submission picked up the replacement build");
        unsafe { env.retire_completed(serial) };
        let report = applied.map_err(anyhow::Error::msg)?;
        anyhow::ensure!(report.sky_bake.is_some());
        anyhow::ensure!(sky_of(env) != old_sky);
        ctx.render(env, &target, &views, None)?;
        serial += 1;
        anyhow::ensure!(ctx.read_layer0(&target)? != before, "reloaded draw pixels did not change");

        // A grid-only parameter change replaces only the draw uniform.
        let stable_sky = sky_of(env);
        let floor_views = eye_views(0.0, -45.0, 100.0);
        ctx.render(env, &target, &floor_views, None)?;
        serial += 1;
        let old_floor = ctx.read_layer0(&target)?;
        let worker = unsafe { env.reload_worker(ctx.bake_queue, ctx.queue_lock.clone()) };
        let stale_worker = unsafe { env.reload_worker(None, ctx.queue_lock.clone()) };
        let stale = std::thread::spawn(move || stale_worker.prepare_reload(&[]))
            .join().expect("reload thread panicked").map_err(anyhow::Error::msg)?;
        let mut params = env.params().clone();
        params.grid.cell *= 1.5;
        let job = std::thread::scope(|scope| -> Result<_> {
            let callback = scope.spawn(|| worker.set_params(params.clone()));
            while !callback.is_finished() {
                ctx.render(env, &target, &views, None)?;
                serial += 1;
            }
            callback.join().expect("reload thread panicked").map_err(anyhow::Error::msg)
        })?;
        let report = env.apply_reload(job, serial).map_err(anyhow::Error::msg)?;
        unsafe { env.retire_completed(serial) };
        anyhow::ensure!(report.sky_bake.is_none() && report.compile.is_zero());
        anyhow::ensure!(env.apply_reload(stale, serial).is_err());
        anyhow::ensure!(env.params() == &params && sky_of(env) == stable_sky);
        ctx.render(env, &target, &floor_views, None)?;
        serial += 1;
        anyhow::ensure!(ctx.read_layer0(&target)? != old_floor, "reloaded grid pixels did not change");

        std::fs::write(&draw, include_str!("../../shaders/sky_draw.frag"))?;
        let worker = unsafe { env.reload_worker(None, ctx.queue_lock.clone()) };
        let job = std::thread::spawn(move || worker.prepare_reload(&[draw]))
            .join().expect("reload thread panicked").map_err(anyhow::Error::msg)?;
        let report = env.apply_reload(job, serial).map_err(anyhow::Error::msg)?;
        unsafe { env.retire_completed(serial) };
        anyhow::ensure!(report.sky_bake.is_none() && sky_of(env) == stable_sky);

        let file = dir.join("env-params.toml");
        std::fs::write(&file, "[grid]\nopacity_typo = 0.6\n")?;
        let worker = unsafe { env.reload_worker(None, ctx.queue_lock.clone()) };
        let failed = std::thread::scope(|scope| {
            scope.spawn(|| worker.prepare_reload(std::slice::from_ref(&file))).join()
        }).expect("reload thread panicked");
        anyhow::ensure!(matches!(failed, Err(error) if error.contains("opacity_typo")));
        anyhow::ensure!(env.params() == &params);

        let mut changed = params.clone();
        changed.grid.opacity = 0.6;
        std::fs::write(&file, toml::to_string(&changed)?)?;
        let worker = unsafe { env.reload_worker(None, ctx.queue_lock.clone()) };
        let job = std::thread::spawn(move || worker.prepare_reload(&[file]))
            .join().expect("reload thread panicked").map_err(anyhow::Error::msg)?;
        let report = env.apply_reload(job, serial).map_err(anyhow::Error::msg)?;
        unsafe { env.retire_completed(serial) };
        anyhow::ensure!(report.compile.is_zero() && report.sky_bake.is_none());
        anyhow::ensure!(env.params() == &changed);
        println!("reload checks passed (sky pixels changed, grid params and draw-only reload applied)");
        Ok(())
    })();
    ctx.destroy_target(target);
    result
}

/// Two eyes 64 mm apart at 1.6 m, yaw (deg, + = right) / pitch (deg, + = up), symmetric FOV.
fn eye_views(yaw: f32, pitch: f32, fov: f32) -> [View; 2] {
    let rot = Mat4::from_rotation_y(-yaw.to_radians()) * Mat4::from_rotation_x(pitch.to_radians());
    let head = Vec3::new(0.0, 1.6, 0.0);
    let proj = {
        // Vulkan clip: y down, depth 0..1, far at infinity.
        let t = (fov.to_radians() * 0.5).tan();
        let near = 0.05;
        Mat4::from_cols_array(&[
            1.0 / t, 0.0, 0.0, 0.0, //
            0.0, -1.0 / t, 0.0, 0.0, //
            0.0, 0.0, -1.0, -1.0, //
            0.0, 0.0, -near, 0.0,
        ])
    };
    let mk = |dx: f32| {
        let eye = head + rot.transform_vector3(Vec3::new(dx, 0.0, 0.0));
        let world_from_eye = Mat4::from_translation(eye) * rot;
        View { view_proj: proj * world_from_eye.inverse(), eye }
    };
    [mk(-0.032), mk(0.032)]
}

fn encode_srgb(v: f32, i: usize) -> u8 {
    let v = v.max(0.0);
    let s = if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    // Tiny hash dither so dark gradients do not band in the PNG.
    let n = ((i as u32).wrapping_mul(2654435761) >> 8) as f32 / 16777216.0 - 0.5;
    (s * 255.0 + 0.5 + n).clamp(0.0, 255.0) as u8
}

fn write_png(path: &std::path::Path, w: u32, h: u32, ct: png::ColorType, data: &[u8]) -> Result<()> {
    let f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(f, w, h);
    enc.set_color(ct);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    enc.write_header()?.write_image_data(data)?;
    Ok(())
}

impl Ctx {
    fn new(validation: bool, test_reload: bool) -> Result<Self> {
        unsafe {
            let entry = ash::Entry::load()?;
            let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3).application_name(c"env-preview");
            let validation_name = c"VK_LAYER_KHRONOS_validation";
            let available = entry.enumerate_instance_layer_properties()?
                .iter().any(|layer| layer.layer_name_as_c_str() == Ok(validation_name));
            let validation = validation || (test_reload && available);
            if test_reload && !validation {
                println!("VK_LAYER_KHRONOS_validation unavailable");
            }
            let layers = [validation_name.as_ptr()];
            let extensions = [ash::ext::debug_utils::NAME.as_ptr(), ash::ext::validation_features::NAME.as_ptr()];
            let mut errors = Box::new(AtomicUsize::new(0));
            let mut debug_info = vk::DebugUtilsMessengerCreateInfoEXT::default()
                .message_severity(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR)
                .message_type(vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION | vk::DebugUtilsMessageTypeFlagsEXT::GENERAL)
                .pfn_user_callback(Some(validation_message))
                .user_data((&mut *errors as *mut AtomicUsize).cast());
            let enabled = [vk::ValidationFeatureEnableEXT::SYNCHRONIZATION_VALIDATION];
            let mut features = vk::ValidationFeaturesEXT::default().enabled_validation_features(&enabled);
            let mut ici = vk::InstanceCreateInfo::default().application_info(&app);
            if validation {
                ici = ici.enabled_layer_names(&layers).enabled_extension_names(&extensions)
                    .push_next(&mut features).push_next(&mut debug_info);
            }
            let instance = entry.create_instance(&ici, None)?;
            let validation = if validation {
                let utils = ash::ext::debug_utils::Instance::new(&entry, &instance);
                debug_info.p_next = std::ptr::null();
                let messenger = utils.create_debug_utils_messenger(&debug_info, None)?;
                Some((utils, messenger, errors))
            } else {
                None
            };
            let pdevs = instance.enumerate_physical_devices()?;
            let pdev = *pdevs
                .iter()
                .max_by_key(|&&p| {
                    let t = instance.get_physical_device_properties(p).device_type;
                    (t == vk::PhysicalDeviceType::DISCRETE_GPU) as u8 * 2 + (t == vk::PhysicalDeviceType::INTEGRATED_GPU) as u8
                })
                .ok_or_else(|| anyhow!("no Vulkan device"))?;
            let props = instance.get_physical_device_properties(pdev);
            println!("device: {:?}", props.device_name_as_c_str()?);
            let families = instance.get_physical_device_queue_family_properties(pdev);
            let qfi = families.iter()
                .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS) && q.timestamp_valid_bits > 0)
                .ok_or_else(|| anyhow!("no graphics queue"))? as u32;
            let queue_count = if test_reload { families[qfi as usize].queue_count.min(2) as usize } else { 1 };
            let priorities = [1.0; 2];
            let qci = [vk::DeviceQueueCreateInfo::default().queue_family_index(qfi).queue_priorities(&priorities[..queue_count])];
            let mut timeline_features = vk::PhysicalDeviceTimelineSemaphoreFeatures::default();
            instance.get_physical_device_features2(
                pdev, &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut timeline_features),
            );
            let timeline = test_reload && timeline_features.timeline_semaphore == vk::TRUE;
            timeline_features.timeline_semaphore = timeline.into();
            let mut f13 = vk::PhysicalDeviceVulkan13Features::default().dynamic_rendering(true);
            let mut f11 = vk::PhysicalDeviceVulkan11Features::default().multiview(true);
            let dci = vk::DeviceCreateInfo::default()
                .queue_create_infos(&qci)
                .push_next(&mut f13)
                .push_next(&mut timeline_features)
                .push_next(&mut f11);
            let device = instance.create_device(pdev, &dci, None)?;
            let queue = device.get_device_queue(qfi, 0);
            let pool = device.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(qfi).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )?;
            let mem_props = instance.get_physical_device_memory_properties(pdev);
            let bake_queue = (queue_count == 2).then(|| device.get_device_queue(qfi, 1));
            if test_reload {
                println!("testing shared graphics queue; dedicated graphics queue available: {}", bake_queue.is_some());
            }
            Ok(Ctx { _entry: entry, instance, pdev, device, queue, bake_queue, timeline, queue_lock: Arc::new(Mutex::new(())),
                qfi, pool, mem_props, ts_period: props.limits.timestamp_period, validation })

        }
    }

    fn alloc(&self, req: vk::MemoryRequirements, flags: vk::MemoryPropertyFlags) -> Result<vk::DeviceMemory> {
        let ty = (0..self.mem_props.memory_type_count)
            .find(|&i| req.memory_type_bits & (1 << i) != 0 && self.mem_props.memory_types[i as usize].property_flags.contains(flags))
            .ok_or_else(|| anyhow!("no memory type"))?;
        Ok(unsafe { self.device.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(ty), None)? })
    }

    fn layered_image(&self, format: vk::Format, size: u32, usage: vk::ImageUsageFlags, aspect: vk::ImageAspectFlags) -> Result<(vk::Image, vk::ImageView, vk::DeviceMemory)> {
        unsafe {
            let image = self.device.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(format)
                    .extent(vk::Extent3D { width: size, height: size, depth: 1 })
                    .mip_levels(1)
                    .array_layers(2)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(usage),
                None,
            )?;
            let mem = self.alloc(self.device.get_image_memory_requirements(image), vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
            self.device.bind_image_memory(image, mem, 0)?;
            let view = self.device.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D_ARRAY)
                    .format(format)
                    .subresource_range(vk::ImageSubresourceRange { aspect_mask: aspect, base_mip_level: 0, level_count: 1, base_array_layer: 0, layer_count: 2 }),
                None,
            )?;
            Ok((image, view, mem))
        }
    }

    fn target(&self, size: u32) -> Result<Target> {
        let (image, view, m1) = self.layered_image(
            COLOR,
            size,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
            vk::ImageAspectFlags::COLOR,
        )?;
        let (depth, depth_view, m2) = self.layered_image(DEPTH, size, vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT, vk::ImageAspectFlags::DEPTH)?;
        Ok(Target { image, view, depth, depth_view, mem: vec![m1, m2], size })
    }

    fn destroy_target(&self, t: Target) {
        unsafe {
            self.device.destroy_image_view(t.view, None);
            self.device.destroy_image_view(t.depth_view, None);
            self.device.destroy_image(t.image, None);
            self.device.destroy_image(t.depth, None);
            for m in t.mem {
                self.device.free_memory(m, None);
            }
        }
    }

    fn submit_frame_wait(
        &self, wait: Option<vk::Semaphore>, f: impl FnOnce(vk::CommandBuffer),
    ) -> Result<(vk::CommandBuffer, vk::Fence)> {
        unsafe {
            let cmd = self.device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default().command_pool(self.pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(1),
            )?[0];
            self.device.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
            f(cmd);
            self.device.end_command_buffer(cmd)?;
            let fence = self.device.create_fence(&vk::FenceCreateInfo::default(), None)?;
            let cmds = [cmd];
            let mut submission = vk::SubmitInfo::default().command_buffers(&cmds);
            let mut timeline = vk::TimelineSemaphoreSubmitInfo::default().wait_semaphore_values(&[1]);
            if wait.is_some() {
                submission = submission.wait_semaphores(wait.as_slice())
                    .wait_dst_stage_mask(&[vk::PipelineStageFlags::ALL_COMMANDS])
                    .push_next(&mut timeline);
            }
            {
                let _guard = self.queue_lock.lock().unwrap();
                self.device.queue_submit(self.queue, &[submission], fence)?;
            }
            Ok((cmd, fence))
        }
    }

    fn finish_frame(&self, cmd: vk::CommandBuffer, fence: vk::Fence) -> Result<()> {
        unsafe {
            self.device.wait_for_fences(&[fence], true, u64::MAX)?;
            self.device.destroy_fence(fence, None);
            self.device.free_command_buffers(self.pool, &[cmd]);
        }
        Ok(())
    }

    fn one_shot(&self, f: impl FnOnce(vk::CommandBuffer)) -> Result<()> {
        let (cmd, fence) = self.submit_frame_wait(None, f)?;
        self.finish_frame(cmd, fence)
    }

    /// The projection-layer pass as an app would record it: clear colour (alpha 0) and depth
    /// (far), the environment first, then (here: nothing) the app's 3D objects.
    fn record_pass(&self, cmd: vk::CommandBuffer, env: &Env, t: &Target, views: &[View; 2], q: Option<(vk::QueryPool, u32)>) {
        let d = &self.device;
        unsafe {
            let bar = |img, aspect, old, new, ss, sa, ds, da| {
                let b = vk::ImageMemoryBarrier::default()
                    .image(img)
                    .old_layout(old)
                    .new_layout(new)
                    .src_access_mask(sa)
                    .dst_access_mask(da)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .subresource_range(vk::ImageSubresourceRange { aspect_mask: aspect, base_mip_level: 0, level_count: 1, base_array_layer: 0, layer_count: 2 });
                d.cmd_pipeline_barrier(cmd, ss, ds, vk::DependencyFlags::empty(), &[], &[], &[b]);
            };
            bar(t.image, vk::ImageAspectFlags::COLOR, vk::ImageLayout::UNDEFINED, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                vk::PipelineStageFlags::TOP_OF_PIPE | vk::PipelineStageFlags::TRANSFER, vk::AccessFlags::empty(),
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT, vk::AccessFlags::COLOR_ATTACHMENT_WRITE);
            bar(t.depth, vk::ImageAspectFlags::DEPTH, vk::ImageLayout::UNDEFINED, vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
                vk::PipelineStageFlags::TOP_OF_PIPE | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS, vk::AccessFlags::empty(),
                vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS, vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE);
            if let Some((pool, base)) = q {
                d.cmd_write_timestamp(cmd, vk::PipelineStageFlags::TOP_OF_PIPE, pool, base);
            }
            let ext = vk::Extent2D { width: t.size, height: t.size };
            let color = [vk::RenderingAttachmentInfo::default()
                .image_view(t.view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: [0.0; 4] } })];
            let depth = vk::RenderingAttachmentInfo::default()
                .image_view(t.depth_view)
                .image_layout(vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 } });
            d.cmd_begin_rendering(
                cmd,
                &vk::RenderingInfo::default()
                    .render_area(vk::Rect2D { offset: vk::Offset2D::default(), extent: ext })
                    .layer_count(1)
                    .view_mask(0b11)
                    .color_attachments(&color)
                    .depth_attachment(&depth),
            );
            env.record_draw(cmd, ext, views);
            d.cmd_end_rendering(cmd);
            if let Some((pool, base)) = q {
                d.cmd_write_timestamp(cmd, vk::PipelineStageFlags::BOTTOM_OF_PIPE, pool, base + 1);
            }
            bar(t.image, vk::ImageAspectFlags::COLOR, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT, vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                vk::PipelineStageFlags::TRANSFER, vk::AccessFlags::TRANSFER_READ);
        }
    }

    fn render(&self, env: &Env, t: &Target, views: &[View; 2], q: Option<(vk::QueryPool, u32)>) -> Result<()> {
        self.one_shot(|cmd| self.record_pass(cmd, env, t, views, q))
    }

    /// GPU ms of the whole projection pass (layout transitions, clears, env draw).
    fn render_timed(&self, env: &Env, t: &Target, views: &[View; 2]) -> Result<f64> {
        unsafe {
            let pool = self.device.create_query_pool(&vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::TIMESTAMP).query_count(2), None)?;
            self.one_shot(|cmd| {
                self.device.cmd_reset_query_pool(cmd, pool, 0, 2);
                self.record_pass(cmd, env, t, views, Some((pool, 0)));
            })?;
            let mut ts = [0u64; 2];
            self.device.get_query_pool_results(pool, 0, &mut ts, vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT)?;
            self.device.destroy_query_pool(pool, None);
            Ok(ts[1].wrapping_sub(ts[0]) as f64 * self.ts_period as f64 * 1e-6)
        }
    }

    fn read_layer0(&self, t: &Target) -> Result<Vec<u8>> {
        unsafe {
            let size = (t.size * t.size * 4) as u64;
            let buf = self.device.create_buffer(&vk::BufferCreateInfo::default().size(size).usage(vk::BufferUsageFlags::TRANSFER_DST), None)?;
            let mem = self.alloc(
                self.device.get_buffer_memory_requirements(buf),
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )?;
            self.device.bind_buffer_memory(buf, mem, 0)?;
            self.one_shot(|cmd| {
                self.device.cmd_copy_image_to_buffer(
                    cmd,
                    t.image,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    buf,
                    &[vk::BufferImageCopy {
                        image_subresource: vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, base_array_layer: 0, layer_count: 1 },
                        image_extent: vk::Extent3D { width: t.size, height: t.size, depth: 1 },
                        ..Default::default()
                    }],
                )
            })?;
            let p = self.device.map_memory(mem, 0, size, vk::MemoryMapFlags::empty())? as *const u8;
            let v = std::slice::from_raw_parts(p, size as usize).to_vec();
            self.device.unmap_memory(mem);
            self.device.destroy_buffer(buf, None);
            self.device.free_memory(mem, None);
            Ok(v)
        }
    }

    fn destroy(self) -> Result<()> {
        let mut errors = 0;
        unsafe {
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_device(None);
            if let Some((utils, messenger, _)) = &self.validation {
                utils.destroy_debug_utils_messenger(*messenger, None);
            }
            self.instance.destroy_instance(None);
            if let Some((_, _, count)) = &self.validation {
                errors = count.load(Ordering::Relaxed);
            }
        }
        anyhow::ensure!(errors == 0, "{errors} Vulkan validation errors");
        Ok(())
    }
}

unsafe extern "system" fn validation_message(
    _: vk::DebugUtilsMessageSeverityFlagsEXT,
    _: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    user: *mut std::ffi::c_void,
) -> vk::Bool32 {
    unsafe {
        (&*user.cast::<AtomicUsize>()).fetch_add(1, Ordering::Relaxed);
        eprintln!("Vulkan validation: {}", std::ffi::CStr::from_ptr((*data).p_message).to_string_lossy());
    }
    vk::FALSE
}

/// Time the CPU lighting map against the GPU readback path and compare the two at 256 x 128.
fn compare_lighting(env: &Env) -> Result<()> {
    let (w, h) = (256u32, 128u32);
    let t = std::time::Instant::now();
    let cpu = env.lighting_map(w, h);
    let cpu_ms = t.elapsed().as_secs_f64() * 1e3;
    let sky_w = env.sky_image().context("no sky")?.3.width;
    let t = std::time::Instant::now();
    let (rw, rh, rgb) = env.read_sky(sky_w / w).map_err(|e| anyhow!(e))?;
    let read_ms = t.elapsed().as_secs_f64() * 1e3;
    anyhow::ensure!((rw, rh) == (w, h), "readback is {rw}x{rh}, expected {w}x{h}");
    println!("lighting_map {w}x{h}: {cpu_ms:.1} ms; read_sky({}) of the {sky_w}-wide sky: {read_ms:.0} ms", sky_w / w);
    // Compare solid-angle weighted means per band of elevation, and a blurred per-texel error.
    let lum = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let bands = [("above 30 deg", 30.0f32, 90.0f32), ("0..30 deg", 0.0, 30.0), ("below horizon", -90.0, 0.0)];
    for (name, lo, hi) in bands {
        let (mut a, mut b, mut wsum) = ([0f64; 3], [0f64; 3], 0f64);
        for y in 0..h {
            let el = 90.0 - (y as f32 + 0.5) * 180.0 / h as f32;
            if el < lo || el >= hi {
                continue;
            }
            let wgt = el.to_radians().cos() as f64;
            for x in 0..w {
                let i = (y * w + x) as usize;
                for c in 0..3 {
                    a[c] += cpu.rgba[i][c] as f64 * wgt;
                    b[c] += rgb[i * 3 + c] as f64 * wgt;
                }
                wsum += wgt;
            }
        }
        let (a, b) = (a.map(|v| (v / wsum) as f32), b.map(|v| (v / wsum) as f32));
        println!("  {name:>14}: cpu {:.5?}  bake {:.5?}  luminance ratio {:.2}", a, b, lum(a) / lum(b).max(1e-9));
    }
    // Per-region error on an 8 x 8 texel grid (about 11 deg cells): glass sees soft light.
    let (mut err, mut worst, mut n) = (0f32, 0f32, 0f32);
    for cy in 0..h / 8 {
        for cx in 0..w / 8 {
            let (mut a, mut b) = (0f32, 0f32);
            for y in cy * 8..cy * 8 + 8 {
                for x in cx * 8..cx * 8 + 8 {
                    let i = (y * w + x) as usize;
                    a += lum([cpu.rgba[i][0], cpu.rgba[i][1], cpu.rgba[i][2]]);
                    b += lum([rgb[i * 3], rgb[i * 3 + 1], rgb[i * 3 + 2]]);
                }
            }
            let e = (a - b).abs() / b.max(1e-9);
            err += e;
            worst = worst.max(e);
            n += 1.0;
        }
    }
    println!("  8x8-texel cells: mean luminance error {:.1}%, worst {:.1}%", 100.0 * err / n, 100.0 * worst);
    Ok(())
}
