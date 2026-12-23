use super::{
    CENTER, COLOR, DEPTH, crop, eyes,
    vulkan::{Capture, Context, Plane},
};
use anyhow::{Result, anyhow, ensure};
use glam::{Mat4, Vec3};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use underworld_orb::{Orb, OrbConfig, State};

pub fn run(ctx: &Context) -> Result<()> {
    depth(ctx, false)?;
    depth(ctx, true)?;
    reload(ctx)?;
    println!(
        "verified stereo silhouettes, analytic coverage, standard/reverse Z, occlusion, and reload rollback"
    );
    Ok(())
}

fn depth(ctx: &Context, reverse: bool) -> Result<()> {
    let mut config = OrbConfig::new(COLOR, DEPTH);
    config.reverse_z = reverse;
    let mut orb = unsafe { Orb::new(&ctx.device, config) }.map_err(|e| anyhow!(e))?;
    ensure!(
        orb.last_error().is_none(),
        "unexpected shader startup fallback"
    );
    orb.set_pose(Mat4::from_translation(CENTER))
        .map_err(|e| anyhow!(e))?;
    let target = ctx.target(512)?;
    let views = eyes(reverse);
    let area = crop(512, 96);
    let far = if reverse { 0.0 } else { 1.0 };
    let near = if reverse { 0.99 } else { 0.01 };
    let mut centers = Vec::new();
    for (eye, view) in views.iter().enumerate() {
        let shot = Capture {
            clear_depth: far,
            ..Capture::color(area, eye as u32)
        };
        let pixels = ctx.capture(&target, &orb, &views, shot)?;
        let depth = ctx.capture(
            &target,
            &orb,
            &views,
            Capture {
                plane: Plane::Depth,
                ..shot
            },
        )?;
        let side = area.extent.width as usize;
        let mut coverage = 0.0;
        let mut weighted_x = 0.0;
        let mut touched_edge = false;
        for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
            let alpha = pixel[3];
            let weight = f32::from(alpha) / 255.0;
            coverage += weight;
            weighted_x += weight * (i % side) as f32;
            touched_edge |= (12..200).contains(&alpha);
        }
        ensure!(
            coverage > 350.0 && touched_edge,
            "eye {eye} lacks a visible antialiased orb"
        );
        centers.push(weighted_x / coverage);
        let x = centers[eye].round() as usize;
        let y = side / 2;
        let p = (y * side + x) * 4;
        let measured = f32::from_ne_bytes(depth[p..p + 4].try_into()?);
        let ndc =
            |pixel: usize, offset: i32| (pixel as f32 + offset as f32 + 0.5) * (2.0 / 512.0) - 1.0;
        let world = view.view_proj.inverse().project_point3(Vec3::new(
            ndc(x, area.offset.x),
            ndc(y, area.offset.y),
            0.5,
        ));
        let hit = orb
            .hit_test(view.eye, world - view.eye)
            .ok_or_else(|| anyhow!("ray missed eye {eye} interior"))?;
        let expected = view.view_proj.project_point3(hit.position).z;
        ensure!(
            (measured - expected).abs() < 2e-5,
            "eye {eye} depth {measured} != {expected}"
        );
        ensure!(
            f32::from_ne_bytes(depth[..4].try_into()?) == far,
            "orb wrote depth outside its silhouette"
        );
        let occluded = ctx.capture(
            &target,
            &orb,
            &views,
            Capture {
                clear_depth: near,
                ..shot
            },
        )?;
        ensure!(
            occluded.iter().all(|&x| x == 0),
            "near depth failed to occlude eye {eye}"
        );
    }
    ensure!(
        centers[0] - centers[1] > 10.0,
        "stereo eyes did not project separately: {centers:?}"
    );
    Ok(())
}

fn reload(ctx: &Context) -> Result<()> {
    let dir = Scratch::new()?;
    let theme = dir.0.join("orb-theme.toml");
    let frag = dir.0.join("orb.frag");
    // The test texture is declared before the Orb so it outlives all active and retired builds.
    let (_image, test_sky) = ctx.test_radiance()?;
    std::fs::write(&theme, "[cloud]\nradius = 2.0\n")?;
    let mut config = OrbConfig::new(COLOR, DEPTH);
    config.theme_path = Some(theme.clone());
    config.shader_dir = Some(dir.0.clone());
    let mut orb = unsafe { Orb::new(&ctx.device, config) }.map_err(|e| anyhow!(e))?;
    ensure!(
        orb.last_error().is_some(),
        "startup did not report the bad theme"
    );
    orb.set_pose(Mat4::from_translation(CENTER))
        .map_err(|e| anyhow!(e))?;
    orb.set_time(0.0);
    let target = ctx.target(512)?;
    let views = eyes(false);
    let capture = |orb: &Orb| ctx.capture(&target, orb, &views, Capture::color(crop(512, 96), 0));
    let baseline = capture(&orb)?;
    let prepare = || orb.reload_worker().prepare_reload().map_err(|e| anyhow!(e));
    ensure!(prepare().is_err(), "reload accepted a broken theme");
    ensure!(
        capture(&orb)? == baseline,
        "failed reload changed visible pixels"
    );

    std::fs::write(&theme, "[cloud]\nband_contrast = 0.0\n")?;
    let stale = prepare()?;
    let worker = orb.reload_worker();
    let job = std::thread::spawn(move || worker.prepare_reload());
    ensure!(
        capture(&orb)? == baseline,
        "preparation changed the active frame"
    );
    let job = job
        .join()
        .map_err(|_| anyhow!("reload worker panicked"))?
        .map_err(|e| anyhow!(e))?;
    ensure!(
        orb.apply_reload(job, 1).map_err(|e| anyhow!(e))?,
        "no theme swap"
    );
    ensure!(
        orb.apply_reload(stale, 1).is_err(),
        "stale job overwrote a newer theme"
    );
    let themed = capture(&orb)?;
    ensure!(themed != baseline, "theme swap did not change pixels");

    std::fs::write(&frag, "#version 450\n invalid shader")?;
    ensure!(
        orb.reload_worker().prepare_reload().is_err(),
        "invalid GLSL was accepted"
    );
    ensure!(
        capture(&orb)? == themed,
        "invalid shader changed visible pixels"
    );
    let source = include_str!("../../../shaders/orb.frag");
    let changed = source.replace(
        "color = vec4(linear * opacity, opacity);",
        "color = vec4(vec3(0.24, 0.09, 0.18) * opacity, opacity);",
    );
    ensure!(
        changed != source,
        "shader test patch must match built-in source"
    );
    std::fs::write(&frag, changed)?;
    let job = orb
        .reload_worker()
        .prepare_reload()
        .map_err(|e| anyhow!(e))?;
    orb.apply_reload(job, 2).map_err(|e| anyhow!(e))?;
    ensure!(
        capture(&orb)? != themed,
        "shader swap did not change pixels"
    );

    std::fs::remove_file(&frag)?;
    std::fs::remove_file(&theme)?;
    let job = orb
        .reload_worker()
        .prepare_reload()
        .map_err(|e| anyhow!(e))?;
    orb.apply_reload(job, 3).map_err(|e| anyhow!(e))?;
    ensure!(
        capture(&orb)? == baseline,
        "deleting overrides did not restore the default image"
    );
    let job =
        unsafe { orb.reload_worker().set_radiance(Some(test_sky)) }.map_err(|e| anyhow!(e))?;
    orb.apply_reload(job, 4).map_err(|e| anyhow!(e))?;
    ensure!(
        capture(&orb)? != baseline,
        "bound equirect radiance did not change pixels"
    );
    let job = unsafe { orb.reload_worker().set_radiance(None) }.map_err(|e| anyhow!(e))?;
    orb.apply_reload(job, 5).map_err(|e| anyhow!(e))?;
    unsafe { orb.retire_completed(5) };
    ensure!(
        capture(&orb)? == baseline,
        "clearing radiance did not restore the gradient"
    );

    orb.set_state(State::Done);
    orb.set_time(5.0);
    ensure!(orb.state() == State::Idle, "Done persisted after its flash");
    Ok(())
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> std::io::Result<Self> {
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "underworld-orb-test-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
