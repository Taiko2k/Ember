//! Headless stereo captures, Vulkan smoke checks and timestamp benchmark for underworld-orb.

mod checks;
mod images;
mod vulkan;

use anyhow::{Context, Result, anyhow, bail};
use ash::vk;
use glam::{Mat4, Vec3};
use std::path::PathBuf;
use underworld_orb::{Orb, OrbConfig, State, View};
use vulkan::{COLOR, Capture, DEPTH};

const SIZE: u32 = 2560;
const TILE: u32 = 352;
const CLOSEUP: u32 = 144;
const FOV: f32 = 100.0;
const NEAR: f32 = 0.05;
const HEAD: Vec3 = Vec3::new(0.0, 1.6, 0.0);
const CENTER: Vec3 = Vec3::new(0.0, 1.6, -1.1);

fn main() -> Result<()> {
    let mut config = OrbConfig::new(COLOR, DEPTH);
    let mut out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("preview");
    let mut validation = false;
    let mut test = false;
    let mut bench_only = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--theme" => config.theme_path = Some(args.next().context("--theme FILE")?.into()),
            "--shaders" => config.shader_dir = Some(args.next().context("--shaders DIR")?.into()),
            "--out" => out = args.next().context("--out DIR")?.into(),
            "--validation" => validation = true,
            "--test" => test = true,
            "--bench-only" => bench_only = true,
            _ => bail!("unknown argument {arg}"),
        }
    }
    let ctx = vulkan::Context::new(validation)?;
    if test {
        checks::run(&ctx)?;
        return ctx.check_validation();
    }
    let mut orb = unsafe { Orb::new(&ctx.device, config) }.map_err(|e| anyhow!(e))?;
    if let Some(err) = orb.last_error() {
        eprintln!("startup override failed, using built-ins: {err}");
    }
    orb.set_pose(Mat4::from_translation(CENTER))
        .map_err(|e| anyhow!(e))?;
    let target = ctx.target(SIZE)?;
    let views = eyes(false);
    if bench_only {
        benchmark(&ctx, &target, &mut orb, &views)?;
    } else {
        std::fs::create_dir_all(&out)?;
        render_output(&ctx, &target, &mut orb, &views, &out)?;
    }
    drop(orb);
    drop(target);
    ctx.check_validation()
}

fn render_output(
    ctx: &vulkan::Context,
    target: &vulkan::Target,
    orb: &mut Orb,
    views: &[View; 2],
    out: &std::path::Path,
) -> Result<()> {
    let full = vk::Rect2D::default().extent(target.extent);
    orb.set_time(0.0);
    for (eye, name) in ["headset-left", "headset-right"].into_iter().enumerate() {
        let fg = ctx.capture(target, orb, views, Capture::color(full, eye as u32))?;
        let rgb = images::composite(fg, &images::stars(SIZE, full));
        images::write_png(&out.join(format!("{name}.png")), SIZE, SIZE, &rgb)?;
        if eye == 0 {
            let side = SIZE / 2;
            let center = images::center_crop(&rgb, SIZE, side);
            images::write_png(&out.join("headset-left-crop.png"), side, side, &center)?;
        }
    }

    let mut area = crop(SIZE, TILE);
    let eye_x = views[0].view_proj.project_point3(CENTER).x;
    area.offset.x += (eye_x * SIZE as f32 * 0.5).round() as i32;
    let background = images::stars(SIZE, area);
    let mut clock = 0.0;
    let mut overview = Vec::with_capacity(8);
    for (name, state, times, representative) in [
        ("idle", State::Idle, [0.0, 1.15, 2.30, 3.45], 1),
        (
            "listening",
            State::Listening { level: 0.0 },
            [0.36, 0.69, 1.14, 1.74],
            0,
        ),
        ("thinking", State::Thinking, [0.42, 1.75, 3.1, 4.55], 0),
        ("working", State::Working, [0.37, 0.58, 1.12, 1.68], 1),
        (
            "waiting-approval",
            State::WaitingApproval,
            [0.34, 1.05, 1.94, 2.79],
            2,
        ),
        ("done", State::Done, [0.15, 0.25, 0.56, 1.14], 1),
        ("error", State::Error, [0.18, 0.36, 0.98, 1.72], 1),
    ] {
        let mut scene = Scene::new(orb, &mut clock, state);
        let mut tiles = Vec::new();
        for time in times {
            scene.advance(time);
            let fg = ctx.capture(target, scene.orb, views, Capture::color(area, 0))?;
            tiles.push(images::composite(fg, &background));
        }
        let sheet = images::sheet(&tiles, TILE, 2);
        images::write_png(&out.join(format!("{name}.png")), TILE * 2, TILE * 2, &sheet)?;
        let closeup = images::center_crop(&tiles[representative], TILE, CLOSEUP);
        overview.push(images::enlarge_2x(&closeup, CLOSEUP));
    }
    let side = CLOSEUP * 2;
    let empty = images::center_crop(&background, TILE, CLOSEUP);
    overview.push(images::enlarge_2x(&empty, CLOSEUP));
    let sheet = images::sheet(&overview, side, 4);
    images::write_png(&out.join("all-states.png"), side * 4, side * 2, &sheet)?;
    for (name, state, fps) in [
        ("listening", State::Listening { level: 0.0 }, 12),
        ("thinking", State::Thinking, 6),
    ] {
        let mut scene = Scene::new(orb, &mut clock, state);
        let mut frames = Vec::new();
        for i in 0..24 {
            scene.advance(0.32 + f64::from(i) / f64::from(fps));
            let fg = ctx.capture(target, scene.orb, views, Capture::color(area, 0))?;
            frames.push(images::composite(fg, &background));
        }
        images::write_animation(
            &out.join(format!("{name}-animated.png")),
            TILE,
            fps,
            &frames,
        )?;
    }
    println!(
        "wrote stereo previews, state sheets, an overview and two 24-frame animations to {}",
        out.display()
    );
    Ok(())
}

struct Scene<'a> {
    orb: &'a mut Orb,
    clock: &'a mut f64,
    start: f64,
    step: u32,
    state: State,
}

impl<'a> Scene<'a> {
    fn new(orb: &'a mut Orb, clock: &'a mut f64, state: State) -> Self {
        orb.set_state(State::Idle);
        *clock += 1.2;
        orb.set_time(*clock);
        orb.set_state(state);
        Self {
            orb,
            start: *clock,
            clock,
            step: 0,
            state,
        }
    }

    fn advance(&mut self, time: f64) {
        let target = (time * 120.0).round() as u32;
        while self.step < target {
            self.step += 1;
            let t = f64::from(self.step) / 120.0;
            *self.clock = self.start + t;
            self.orb.set_time(*self.clock);
            if matches!(self.state, State::Listening { .. }) {
                let words = (0.5 + 0.5 * (t * 8.2 - 0.85).sin()).powf(1.45);
                let syllables = 0.73 + 0.27 * (t * 21.0).sin();
                self.orb.set_state(State::Listening {
                    level: (0.08 + 0.89 * words * syllables) as f32,
                });
            }
            if self.state == State::Working && [48, 115, 170].contains(&self.step) {
                self.orb.pulse();
            }
        }
    }
}

fn benchmark(
    ctx: &vulkan::Context,
    target: &vulkan::Target,
    orb: &mut Orb,
    views: &[View; 2],
) -> Result<()> {
    orb.set_time(0.0);
    orb.set_state(State::Thinking);
    orb.set_time(0.5);
    let mut samples = [[0.0; 41]; 2];
    for i in 0..46 {
        for k in [i % 2, (i + 1) % 2] {
            let visible = k == 1;
            // Draw the same shader against the same clears. The control covers only a few pixels.
            let scale = if visible { 1.0 } else { 0.015 };
            orb.set_pose(Mat4::from_translation(CENTER) * Mat4::from_scale(Vec3::splat(scale)))
                .map_err(|e| anyhow!(e))?;
            let ms = ctx.timed(target, orb, views)?;
            if i >= 5 {
                samples[k][i - 5] = ms;
            }
        }
    }
    let [control, visible] = samples.map(|mut v| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    });
    println!(
        "2 × {SIZE}² projection pass medians: tiny control {control:.3} ms, full orb {visible:.3} ms, stereo orb draw ~{:.3} ms",
        visible - control
    );
    Ok(())
}

fn crop(size: u32, side: u32) -> vk::Rect2D {
    let offset = ((size - side) / 2) as i32;
    vk::Rect2D {
        offset: vk::Offset2D {
            x: offset,
            y: offset,
        },
        extent: vk::Extent2D {
            width: side,
            height: side,
        },
    }
}

fn eyes(reverse: bool) -> [View; 2] {
    let s = 1.0 / (FOV.to_radians() * 0.5).tan();
    let (a, b) = if reverse { (0.0, NEAR) } else { (-1.0, -NEAR) };
    let projection = Mat4::from_cols_array(&[
        s, 0.0, 0.0, 0.0, 0.0, -s, 0.0, 0.0, 0.0, 0.0, a, -1.0, 0.0, 0.0, b, 0.0,
    ]);
    [-0.032, 0.032].map(|x| {
        let eye = HEAD + Vec3::X * x;
        View {
            view_proj: projection * Mat4::from_translation(-eye),
            eye,
        }
    })
}
