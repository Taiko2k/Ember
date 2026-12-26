//! The photo printer as a machine: what its parts do, and how it is drawn in the headset, from any
//! side and at any moment, without one:
//! `HALCYON_GIZMO_OUT=DIR cargo test -p halcyon-host photo_printer_pictures -- --ignored`

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ash::vk;
use glam::Mat4;

use super::gizmo::{Bar, Doing, Needs, Value};
use super::menu::Choice;
use super::scaffolds::Scaffolds;
use super::tests::Rig;
use super::*;
use crate::gfx::composite::CompositeLayer;
use crate::gfx::device::VkContext;
use crate::gfx::mesh::MeshLayer;
use crate::gfx::scene::{FrameUniforms, LaserLayer, LaserScene};
use crate::gfx::shaders::{self, ShaderSet};
use crate::gfx::ui::UiGfx;
use crate::panels::module_panels::{Frames, ModulePanels};
use crate::screenshot::{HEIGHT, Rig as Shot3d, WIDTH};
use crate::xr::swapchain::Factory;

const COLOR: vk::Format = vk::Format::R8G8B8A8_SRGB;
const DEPTH: vk::Format = vk::Format::D32_SFLOAT;
/// Where the user's eyes are, and the machine.
const EYE: Vec3 = Vec3::new(0.0, 1.6, 0.0);
const PLACE: Vec3 = Vec3::new(0.0, 1.42, -0.75);

struct Camera {
    gpu: VkContext,
    shaders: ShaderSet,
    lasers: LaserLayer,
    meshes: MeshLayer,
    ui: UiGfx,
    panels: ModulePanels,
    retained: Retained,
    pool: vk::CommandPool,
    start: Instant,
    rig: Option<Shot3d>,
}

impl Camera {
    fn new(icons: &Icons) -> Self {
        let gpu = VkContext::standalone().unwrap();
        let shaders = shaders::compile(None).unwrap();
        let lasers = LaserLayer::new(&gpu, &shaders, COLOR, DEPTH).unwrap();
        let meshes = MeshLayer::new(&gpu, &shaders, &lasers, COLOR, DEPTH, &crate::files::meshes()).unwrap();
        let ui = unsafe { UiGfx::new(&gpu, icons.clone()) }.unwrap();
        let mut panels = ModulePanels::new(COLOR);
        let half = 0.2;
        let fov = openxr::Fovf { angle_left: -half, angle_right: half, angle_up: half, angle_down: -half };
        panels.set_views(vk::Extent2D { width: WIDTH, height: WIDTH }, [fov; 2]);
        panels.files_in_scene = true;
        let info = vk::CommandPoolCreateInfo::default().queue_family_index(gpu.queue_family);
        let pool = unsafe { gpu.device.create_command_pool(&info, None) }.unwrap();
        Self { gpu, shaders, lasers, meshes, ui, panels, retained: Retained::default(), pool, start: Instant::now(), rig: None }
    }

    /// One frame as in the headset, where nothing waits for what is still too small; ms of the CPU for
    /// everything about file objects, and of the GPU for drawing them.
    fn frame(&mut self, r: &mut Rig) -> [f64; 2] {
        let start = Instant::now();
        r.run(&[], 1);
        self.start += Duration::from_micros(11_111);
        let frames = Frames { anchor: None, head: Some((EYE, Quat::IDENTITY)), hands: [None, None] };
        self.panels.file_opacity = r.files.sync(&mut self.retained, EYE, r.files.now);
        self.panels.file_scale = r.files.scales();
        self.panels.sync(&Factory::Local, &self.gpu, &self.retained, &frames, &mut self.ui, false, false, true, self.start).unwrap();
        self.panels.release().unwrap();
        let (objects, models) = (self.panels.objects(EYE), r.files.models());
        let cpu = start.elapsed().as_secs_f64() * 1e3;
        let d = self.gpu.device.clone();
        let rig = self.rig.get_or_insert_with(|| Shot3d::new(&self.gpu, &self.shaders, COLOR, DEPTH).unwrap());
        let vp = crate::screenshot::view_proj(EYE, Quat::IDENTITY);
        self.lasers.update_uniforms(&FrameUniforms { view_proj: [vp; 2], cam_pos: [EYE.extend(1.0); 2] });
        // As in `shoot`.
        let ticks = unsafe {
            let queries = d.create_query_pool(&vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::TIMESTAMP).query_count(2), None).unwrap();
            let cmd = d.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(self.pool).command_buffer_count(1)).unwrap()[0];
            d.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default()).unwrap();
            d.cmd_reset_query_pool(cmd, queries, 0, 2);
            self.lasers.prepare_objects(cmd, &objects);
            d.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::BOTTOM_OF_PIPE, queries, 0);
            rig.record_passes(&d, cmd, &|| {}, &|| {
                self.lasers.record_occluders(cmd, rig.extent, &LaserScene::default());
                self.meshes.record_solid(cmd, rig.extent, &models);
                self.lasers.record_objects(cmd, rig.extent, &objects, (&self.meshes, &models)).unwrap();
            });
            d.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::BOTTOM_OF_PIPE, queries, 1);
            self.lasers.finish_objects(cmd, &objects);
            d.end_command_buffer(cmd).unwrap();
            let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
            d.queue_submit2(self.gpu.queue, &[vk::SubmitInfo2::default().command_buffer_infos(&cmds)], vk::Fence::null()).unwrap();
            d.device_wait_idle().unwrap();
            let mut ticks = [0u64; 2];
            d.get_query_pool_results(queries, 0, &mut ticks, vk::QueryResultFlags::TYPE_64).unwrap();
            d.free_command_buffers(self.pool, &[cmd]);
            d.destroy_query_pool(queries, None);
            ticks
        };
        [cpu, (ticks[1] - ticks[0]) as f64 * f64::from(self.gpu.timestamp_period) / 1e6]
    }

    /// What `from` sees when it looks at `to`, this wide there, m.
    fn shoot(&mut self, r: &mut Rig, from: Vec3, to: Vec3, wide: f32, path: &Path) {
        let frames = Frames { anchor: None, head: Some((from, Quat::IDENTITY)), hands: [None, None] };
        // Sharp ones only come after a while, so that they are not made anew too often.
        for _ in 0..3 {
            self.start += Duration::from_secs(2);
            self.panels.file_opacity = r.files.sync(&mut self.retained, r.files.eye, r.files.now);
            self.panels.file_scale = r.files.scales();
            self.panels.sync(&Factory::Local, &self.gpu, &self.retained, &frames, &mut self.ui, false, false, true, self.start).unwrap();
            self.panels.release().unwrap();
        }
        let d = self.gpu.device.clone();
        let h = (wide * 0.5 / from.distance(to)).atan();
        let v = (h.tan() * HEIGHT as f32 / WIDTH as f32).atan();
        let fov = openxr::Fovf { angle_left: -h, angle_right: h, angle_up: v, angle_down: -v };
        let vp = crate::xr::math::projection(fov, crate::xr::math::NEAR, crate::xr::math::FAR) * Mat4::look_at_rh(from, to, Vec3::Y);
        self.lasers.update_uniforms(&FrameUniforms { view_proj: [vp; 2], cam_pos: [from.extend(1.0); 2] });
        let (objects, models) = (self.panels.objects(from), r.files.models());
        let drawn = self.retained.panels.keys().filter(|k| !objects.iter().any(|o| o.panel == k.1)).collect::<Vec<_>>();
        assert!(drawn.is_empty(), "not drawn: {drawn:?}");
        let mut rig = Shot3d::new(&self.gpu, &self.shaders, COLOR, DEPTH).unwrap();
        // The device is only used here, and is done before anything is let go.
        let pixels = unsafe {
            let cmd = d.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(self.pool).command_buffer_count(1)).unwrap()[0];
            d.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default()).unwrap();
            self.lasers.prepare_objects(cmd, &objects);
            rig.record_passes(&d, cmd, &|| {}, &|| {
                self.lasers.record_occluders(cmd, rig.extent, &LaserScene::default());
                self.meshes.record_solid(cmd, rig.extent, &models);
                self.lasers.record_objects(cmd, rig.extent, &objects, (&self.meshes, &models)).unwrap();
            });
            self.lasers.finish_objects(cmd, &objects);
            let layer = CompositeLayer::Projection { image: rig.laser_color.image(), view: rig.laser_color.view(), opaque: false };
            rig.compositor.record(cmd, [vp; 2], &[layer]).unwrap();
            d.end_command_buffer(cmd).unwrap();
            let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
            d.queue_submit2(self.gpu.queue, &[vk::SubmitInfo2::default().command_buffer_infos(&cmds)], vk::Fence::null()).unwrap();
            d.device_wait_idle().unwrap();
            rig.pixels()
        };
        rig.destroy(&d);
        // A dark room, with a little light in the middle.
        let rgb = image::RgbImage::from_fn(WIDTH, HEIGHT, |x, y| {
            let p = &pixels[((y * WIDTH + x) * 4) as usize..][..4];
            let away = Vec2::new(x as f32 / WIDTH as f32 - 0.5, y as f32 / HEIGHT as f32 - 0.5).length();
            let room = [26.0, 29.0, 36.0].map(|c| c * (1.0 - 0.8 * away));
            image::Rgb([0, 1, 2].map(|i| p[i].max(if p[..3] == [0; 3] { room[i] as u8 } else { 0 })))
        });
        rgb.save(path).unwrap();
    }
}

/// A stand-in for the program of the printer: it says nothing by itself.
const QUIET: &str = r#"
import json, sys
for line in sys.stdin:
    if json.loads(line)["type"] == "start":
        print('{"type": "ready"}', flush=True)
"#;

fn printer(name: &str) -> (Rig, u32, PathBuf) {
    let root = std::env::temp_dir().join(format!("halcyon-deck-{name}-{}", std::process::id()));
    let to = root.join("comfy-printer");
    std::fs::create_dir_all(&to).unwrap();
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scaffolds/comfy-printer");
    for file in ["scaffold.toml", "printer.svg", "open-folder.svg", "open-page.svg", "regenerate.svg", "create-printer.svg"] {
        std::fs::copy(from.join(file), to.join(file)).unwrap();
    }
    std::fs::write(to.join("main.py"), QUIET).unwrap();
    let mut r = Rig::new();
    let (cache, at) = (r.files.cache.clone(), root.clone());
    let roots = move || vec![halcyon_scaffold::Root { path: at, builtin: true }];
    r.files.add_maker(Box::new(Scaffolds::with(r.files.icons.clone(), roots, cache.join("temporary"), cache.join("data"), crate::vram::shared())));
    r.until(|f| f.drawer().contains("comfy-printer/printer"));
    r.files.eye = EYE;
    let id = r.taken("comfy-printer/printer", PLACE);
    (r, id, root)
}

fn gizmo(r: &mut Rig, id: u32) -> &mut gizmo::Gizmo {
    r.files.gizmo(id).unwrap()
}

fn choice(id: &str, label: &str) -> Choice {
    Choice { id: id.into(), label: label.into(),  }
}

const WRONG: &str = "This picture's workflow doesn't show for certain which model it uses, so it can't be changed here. Take a new printer for another model, or take the picture out.";

fn shape() -> gizmo::Setting {
    let picks = super::menu::Picks { chosen: Some("square".into()), ..Default::default() };
    gizmo::Setting { id: "shape".into(), label: "Shape".into(), choices: vec![choice("square", "Square"), choice("portrait", "Portrait")], picks, ..Default::default() }
}

fn fill(r: &mut Rig, id: u32) {
    let g = gizmo(r, id);
    let at = |g: &gizmo::Gizmo, name: &str| g.input(name).unwrap();
    let (model, prompt) = (at(g, "model"), at(g, "prompt"));
    g.inputs[model].choices = ["Dreamscape XL", "Paper cut", "Wide angle"].iter().map(|n| choice(n, n)).collect();
    g.inputs[model].chosen = Some("Dreamscape XL".into());
    g.inputs[prompt].value = Value::Text("A quiet harbour at dusk, long shadows, warm light on the water".into());
    r.files.reshape(id);
}

#[test]
#[ignore = "needs a GPU, and writes pictures"]
fn photo_printer_pictures() {
    let out = PathBuf::from(std::env::var_os("HALCYON_GIZMO_OUT").expect("HALCYON_GIZMO_OUT"));
    std::fs::create_dir_all(&out).unwrap();
    let (mut r, id, root) = printer("pictures");
    let mut camera = Camera::new(&r.files.icons.clone());
    let front = r.body(id).rot * Vec3::Z;
    let middle = PLACE + Vec3::Y * 0.01;
    let from = |angle: f32, up: f32| middle + (Quat::from_rotation_y(angle) * Vec3::new(front.x, 0.0, front.z).normalize() + Vec3::Y * up) * 0.62;
    let mut shot = |r: &mut Rig, name: &str, angle: f32, up: f32, to: Vec3, wide: f32| camera.shoot(r, from(angle, up) + to, middle + to, wide, &out.join(format!("{name}.png")));
    let left = Vec3::X * -0.1;

    // Not set up.
    let environment = gizmo(&mut r, id).input("environment");
    gizmo(&mut r, id).needs = Some(Needs { input: environment, text: "Not set up yet: it needs ComfyUI. Connect its folder, or ask the agent.".into(), actions: vec![choice("agent", "Ask the agent")] });
    r.files.reshape(id);
    r.run(&[], 30);
    shot(&mut r, "10-not-set-up", 0.0, 0.2, left, 0.62);

    gizmo(&mut r, id).needs = None;
    fill(&mut r, id);
    r.run(&[], 30);
    shot(&mut r, "01-front", 0.0, 0.12, Vec3::ZERO, 0.42);
    shot(&mut r, "02-three-quarter", 0.6, 0.35, Vec3::ZERO, 0.42);
    shot(&mut r, "03-side", 1.45, 0.15, Vec3::ZERO, 0.42);

    // Each callout.
    for (n, name) in [(5, "prompt"), (6, "model"), (7, "picture"), (8, "environment")] {
        let i = gizmo(&mut r, id).input(name).unwrap();
        r.files.click_node(0, id, Node::Input(i));
        r.run(&[], 40);
        shot(&mut r, &format!("{n:02}-callout-{name}"), 0.0, 0.2, left, 0.62);
        if name == "prompt" {
            r.files.menu_key(0, id, Key::Select);
            shot(&mut r, "05-callout-prompt-edit", 0.0, 0.2, left, 0.62);
        }
        r.files.close_menu();
    }
    gizmo(&mut r, id).options = vec![shape()];
    r.files.on_part[0] = Some((id, Part::Dots));
    r.files.press(0);
    r.run(&[], 40);
    shot(&mut r, "09-callout-menu", 0.0, 0.2, left, 0.62);
    r.files.close_menu();

    // At work.
    let bar = |id: u64, label: &str, status: &str, doing| Bar { id, label: label.into(), detail: "Dreamscape XL".into(), status: status.into(), doing };
    let g = gizmo(&mut r, id);
    g.busy = Some((Some(55), "Step 11 of 20".into()));
    g.bars = vec![bar(1, "A quiet harbour at dusk", "55%", Doing::Running(Some(55))), bar(2, "A lighthouse in fog", "Waiting", Doing::Waiting), bar(3, "Paper boats on a pond", "Waiting", Doing::Waiting)];
    r.files.reshape(id);
    r.run(&[], 20);
    shot(&mut r, "04-printing", 0.0, 0.12, Vec3::ZERO, 0.42);
    for (percent, text, name) in [(Some(43), "Loading the model", "15-loading"), (None, "Waiting for graphics memory", "16-waiting")] {
        let was = gizmo(&mut r, id).busy.replace((percent, text.into()));
        shot(&mut r, name, 0.0, 0.12, Vec3::ZERO, 0.42);
        gizmo(&mut r, id).busy = was;
    }
    r.files.on_part[0] = Some((id, Part::Queue));
    r.files.press(0);
    r.run(&[], 20);
    shot(&mut r, "04-printing-with-queue", 0.0, 0.2, left, 0.62);
    r.files.on_part[0] = Some((id, Part::Queue));
    r.files.press(0);

    // Something went wrong.
    let running = std::mem::take(&mut gizmo(&mut r, id).bars);
    gizmo(&mut r, id).bars = vec![Bar { detail: WRONG.into(), ..bar(4, "A quiet harbour at dusk", "", Doing::Failed) }, running[1].clone()];
    r.files.on_part[0] = Some((id, Part::Queue));
    r.files.press(0);
    r.run(&[], 20);
    shot(&mut r, "13-failed-in-the-queue", 0.0, 0.2, left, 0.62);
    r.files.on_part[0] = Some((id, Part::Queue));
    r.files.press(0);
    let now = r.now;
    r.files.objects.get_mut(&id).unwrap().tell(WRONG, true, now, PROBLEM_S);
    r.run(&[], 20);
    shot(&mut r, "14-failed-note", 0.0, 0.2, left, 0.62);
    r.files.objects.get_mut(&id).unwrap().note = None;
    gizmo(&mut r, id).bars = running;

    // With what ComfyUI shows of it, here of the same made-up kind.
    let so_far = super::pictures::hills(128, 128);
    let so_far = halcyon_ui::render::Picture::new(128, 128, image::DynamicImage::ImageRgb8(so_far).into_rgba8().into_raw()).unwrap();
    gizmo(&mut r, id).picture = Some((r.files.icons.clone().add_picture(so_far), (128, 128)));
    shot(&mut r, "04-printing-with-preview", 0.0, 0.12, Vec3::ZERO, 0.42);

    // Launches: made-up pictures stand for those that are made.
    let g = gizmo(&mut r, id);
    (g.busy, g.bars, g.picture) = (None, Vec::new(), None);
    std::fs::create_dir_all(&r.files.cache).unwrap();
    let files: Vec<_> = (0..4).map(|k| {
        let file = r.files.cache.join(format!("made up {k}.png"));
        super::pictures::hills(512 - k * 40, 512).save(&file).unwrap();
        file
    }).collect();
    let right = Vec3::X * 0.12;
    r.files.come_out(id, 0, vec![files[0].clone()], "A quiet harbour at dusk");
    r.until(|f| f.objects.values().all(|o| !matches!(o.stuff, Stuff::Files) || o.small.is_some()));
    // The picture may have taken a while to load: from the beginning.
    let object = *r.files.objects.keys().last().unwrap();
    let now = r.now;
    r.files.objects.get_mut(&object).unwrap().body.shot.as_mut().expect("still on its way").start = now;
    gizmo(&mut r, id).machine.as_mut().unwrap().restart(now);
    let mut frame = 0;
    for (n, at) in [(1, 0.3), (2, 0.44), (3, 0.53), (4, 1.05)] {
        while f64::from(frame) / 90.0 < at {
            r.run(&[], 1);
            frame += 1;
        }
        shot(&mut r, &format!("11-launch-{n}"), 0.0, 0.2, right, 0.62);
    }
    r.files.come_out(id, 0, files[1..].to_vec(), "Paper boats on a pond");
    r.run(&[], 400);
    r.until(|f| f.objects.values().all(|o| !matches!(o.stuff, Stuff::Files) || o.small.is_some()));
    shot(&mut r, "12-dealt", 0.0, 0.2, right, 0.7);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "needs a GPU, and only measures"]
fn cost_of_the_photo_printer() {
    let (mut r, id, root) = printer("cost");
    let mut camera = Camera::new(&r.files.icons.clone());
    let mut measure = |r: &mut Rig, name: &str, change: &dyn Fn(&mut Rig, usize)| {
        let mut all = [Vec::new(), Vec::new()];
        for i in 0..600 {
            change(r, i);
            let ms = camera.frame(r);
            // The first ones make the images.
            if i >= 60 {
                all.iter_mut().zip(ms).for_each(|(all, ms)| all.push(ms));
            }
        }
        for (what, all) in ["cpu", "gpu"].iter().zip(&mut all) {
            all.sort_by(f64::total_cmp);
            println!("{name}, {what}: median {:.3} ms, 95 % {:.3} ms", all[all.len() / 2], all[all.len() * 95 / 100]);
        }
    };
    fill(&mut r, id);
    measure(&mut r, "idle", &|_, _| {});
    measure(&mut r, "at work", &|r, i| {
        // A step in every tenth of a second.
        let percent = (i / 9 % 100) as u8;
        let g = gizmo(r, id);
        g.busy = Some((Some(percent), "Step".into()));
        g.bars = (0..3).map(|k| Bar { id: k, label: "A fox".into(), detail: "Step".into(), status: format!("{percent}%"), doing: if k == 0 { Doing::Running(Some(percent)) } else { Doing::Waiting } }).collect();
    });
    std::fs::remove_dir_all(root).unwrap();
}

/// Hand 0 aims at a place of the machine, straight from the front, and presses.
fn click(r: &mut Rig, id: u32, at: [f32; 2]) -> Option<Part> {
    let b = r.body(id).clone();
    let from = (b.pos + b.rot * Vec3::new(at[0], at[1], 0.4), b.rot);
    r.files.point(0, from, 9.0).expect("something is there");
    let part = r.files.on_part[0].map(|p| p.1);
    if let Some((_, node)) = r.files.on_node[0] {
        r.files.click_node(0, id, node);
    } else {
        assert!(r.files.press(0), "{part:?}");
    }
    r.run(&[], 30);
    part
}

fn open(r: &Rig) -> Option<Option<usize>> {
    r.files.menu.as_ref().map(|m| m.1.alone)
}

fn bars(r: &mut Rig, id: u32) {
    let bar = |id: u64, doing| Bar { id, label: "A fox".into(), detail: String::new(), status: String::new(), doing };
    gizmo(r, id).bars = vec![bar(1, Doing::Running(Some(20))), bar(2, Doing::Waiting)];
}

use halcyon_models::photo_printer as at;

/// The middle of a bay, on what is in it.
fn bay(k: usize) -> [f32; 2] {
    [at::BAYS[0] + at::BAYS[1] * k as f32, at::BAYS[2] + 0.015]
}

#[test]
fn one_thing_at_a_time_is_open_beside_the_machine() {
    let (mut r, id, root) = printer("callouts");
    fill(&mut r, id);
    bars(&mut r, id);
    r.run(&[], 5);
    let input = |r: &mut Rig, name: &str| Some(gizmo(r, id).input(name));
    let queue = |r: &mut Rig| gizmo(r, id).machine.as_ref().unwrap().queue;
    for (k, name) in ["prompt", "model", "picture", "environment"].into_iter().enumerate() {
        click(&mut r, id, bay(k));
        assert_eq!(open(&r), input(&mut r, name), "{name}");
    }
    // Its cartridge is up, and a second press puts it back. The edge of a bay is enough.
    let [x, y] = bay(3);
    click(&mut r, id, [x + 0.02, y]);
    assert_eq!(open(&r), None);
    assert_eq!(click(&mut r, id, at::COUNT.0), Some(Part::Queue));
    assert!(queue(&mut r) && r.files.objects[&id].stack_above(None).is_some());
    click(&mut r, id, bay(0));
    assert!(!queue(&mut r) && open(&r).is_some());
    assert_eq!(click(&mut r, id, at::MENU.0), Some(Part::Dots));
    assert_eq!(open(&r), Some(None));
    click(&mut r, id, at::MENU.0);
    assert_eq!(open(&r), None);
    click(&mut r, id, at::COUNT.0);
    click(&mut r, id, at::COUNT.0);
    assert!(!queue(&mut r));
    // From behind there is only the machine.
    let b = r.body(id).clone();
    let behind = (b.pos + b.rot * Vec3::new(at::PRINT.0[0], at::PRINT.0[1], -0.4), b.rot * Quat::from_rotation_y(std::f32::consts::PI));
    r.files.point(0, behind, 9.0);
    assert_eq!((r.files.on_part[0], r.files.on_node[0], r.files.over[0]), (None, None, Some(id)));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_prompt_can_be_read_written_and_cleared() {
    let (mut r, id, root) = printer("prompt");
    fill(&mut r, id);
    let i = gizmo(&mut r, id).input("prompt").unwrap();
    click(&mut r, id, bay(0));
    assert!(r.files.menu.as_ref().unwrap().1.text.is_none());
    r.files.menu_key(0, id, Key::Select);
    let text = &r.files.menu.as_ref().unwrap().1.text;
    assert!(text.as_ref().unwrap().text().starts_with("A quiet harbour"));
    r.files.menu_key(0, id, Key::Select);
    assert!(open(&r).is_none() && gizmo(&mut r, id).inputs[i].set());
    click(&mut r, id, bay(0));
    r.files.menu_key(0, id, Key::Down);
    r.files.menu_key(0, id, Key::Select);
    assert!(open(&r).is_none() && !gizmo(&mut r, id).inputs[i].set());
    // With nothing in it, there is only something to write.
    click(&mut r, id, bay(0));
    assert!(r.files.menu.as_ref().unwrap().1.text.is_some());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn what_is_missing_is_said_by_itself_and_can_be_answered_there() {
    let (mut r, id, root) = printer("asks");
    let environment = gizmo(&mut r, id).input("environment");
    gizmo(&mut r, id).needs = Some(Needs { input: environment, text: "Not set up yet: it needs ComfyUI.".into(), actions: vec![choice("agent", "Ask the agent")] });
    r.files.reshape(id);
    r.run(&[], 2);
    assert!(r.files.menu.is_none());
    let [Some((side, center, _)), None] = r.files.objects[&id].beside(None) else { panic!("it is open") };
    let on = center + side.center(0).unwrap().extend(0.0);
    let b = r.body(id).clone();
    r.files.point(0, (b.pos + b.rot * (on + Vec3::Z * 0.4), b.rot), 9.0);
    assert_eq!(r.files.on_part[0], Some((id, Part::Button(0))));
    let to = r.files.objects[&id].body.place(on, EYE);
    assert!(r.files.aim_button(0, 0).unwrap().distance(to) < 1e-4);
    // Anything else that is opened takes its place.
    r.files.press_held(0);
    click(&mut r, id, at::MENU.0);
    let menu = r.files.menu.as_ref().map(|m| &m.1);
    assert!(menu.is_some() && !matches!(r.files.objects[&id].beside(menu)[0], Some((Side { content: look::Content::Asks { .. }, .. }, ..))));
    std::fs::remove_dir_all(root).unwrap();
}

/// Lets so many pictures out, and waits for them.
fn print(r: &mut Rig, id: u32, n: usize) -> Vec<Vec3> {
    let first = r.files.next;
    r.files.come_out(id, 0, (0..n).map(|k| format!("/nowhere/{first}-{k}.png").into()).collect(), "");
    r.run(&[], 90 * (n + 2));
    (first..r.files.next).map(|o| r.body(o).pos).collect()
}

#[test]
fn pictures_are_dealt_to_the_right_and_stay_as_they_were_dealt() {
    let (mut r, id, root) = printer("dealt");
    let b = r.body(id).clone();
    let on = |p: Vec3| b.rot.inverse() * (p - b.pos);
    let all = print(&mut r, id, 5);
    for (k, p) in all.iter().enumerate() {
        assert!(on(*p).x > at::HALF[0] + 0.06 && p.distance(EYE) > 0.4, "{k}: {}", on(*p));
    }
    let step = all[0].distance(all[1]);
    assert!((0.03..0.08).contains(&step) && (all[2].distance(all[3]) - step).abs() < 0.01, "{all:?}");
    assert!(all[3].distance(all[4]) > 0.15, "the fifth begins another pile");
    assert!(r.body(id).pos.distance(b.pos) < 1e-3, "the machine stays where it is");
    // One is taken away: the next one takes its place.
    let second = *r.files.objects.keys().nth(2).unwrap();
    r.files.objects.remove(&second);
    let again = print(&mut r, id, 4);
    assert!(again.iter().any(|p| p.distance(all[1]) < 0.02) || again[0].distance(all[4]) < 0.1, "{again:?}");
    let words = r.files.objects.values().filter(|o| o.dealt.is_some() && !o.covered).count();
    assert!((2..=3).contains(&words), "one of each pile: {words}");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_picture_lands_elsewhere_if_there_is_no_room() {
    let (mut r, id, root) = printer("room");
    let b = r.body(id).clone();
    let free = print(&mut r, id, 1)[0];
    let last = *r.files.objects.keys().last().unwrap();
    r.files.objects.remove(&last);
    r.real(vec!["/nowhere/in the way.txt".into()], free);
    let other = print(&mut r, id, 1)[0];
    assert!(other.distance(free) > 0.15 && other.distance(b.pos) > 0.15 && other.distance(EYE) > 0.4, "{other}");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn one_that_is_caught_is_whole_at_once() {
    let (mut r, id, root) = printer("caught");
    r.files.come_out(id, 0, vec!["/nowhere/a.png".into()], "a fox");
    let object = *r.files.objects.keys().last().unwrap();
    r.run(&[], 50);
    let b = r.body(object).clone();
    assert!(b.shot.is_some() && b.scale < 1.0 && r.files.scales().len() == SHEETS as usize);
    r.files.objects.get_mut(&object).unwrap().body.grip(0, (b.pos, Quat::IDENTITY));
    assert!(r.body(object).shot.is_none() && r.files.scales().is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn it_turns_to_the_user_only_when_its_back_is_seen() {
    let (mut r, id, root) = printer("turns");
    let rot = r.body(id).rot;
    let turn = |r: &mut Rig, angle: f32| {
        r.files.objects.get_mut(&id).unwrap().body.rot = Quat::from_rotation_y(angle) * rot;
        r.run(&[], 120);
        r.body(id).rot.angle_between(rot)
    };
    assert!((turn(&mut r, 1.2) - 1.2).abs() < 0.01, "from the side it stays");
    assert!(turn(&mut r, 2.8) < 0.1);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn where_there_are_no_models_it_is_a_sheet() {
    let (mut r, first, root) = printer("flat");
    r.files.flat_guns = true;
    let id = r.taken("comfy-printer/printer", PLACE - Vec3::X * 0.6);
    let o = &r.files.objects[&id];
    assert!(super::printer::deck(o).is_none() && o.face(r.now, &|_| Glow::Idle, None).is_some() && super::printer::flag(o).is_some());
    assert!(super::printer::deck(&r.files.objects[&first]).is_some());
    let mut retained = Retained::default();
    r.files.sync(&mut retained, EYE, r.now);
    let object = print(&mut r, id, 1)[0];
    assert!(object.distance(r.body(id).pos) > 0.1);
    std::fs::remove_dir_all(root).unwrap();
}

/// A hand 1.5 m in front of the machine, with its laser on a place of that.
fn from_afar(r: &Rig, id: u32, at: [f32; 2]) -> Pose {
    let b = r.body(id);
    (b.pos + b.rot * Vec3::new(at[0], at[1], 1.5), b.rot)
}

#[test]
fn a_folder_is_given_to_it_with_the_laser_from_afar() {
    let (mut r, id, root) = printer("afar");
    let comfy = root.join("ComfyUI");
    std::fs::create_dir_all(&comfy).unwrap();
    let i = gizmo(&mut r, id).input("environment").unwrap();
    let given = |r: &mut Rig| matches!(&gizmo(r, id).inputs[i].value, Value::Files(f) if f[..] == [comfy.clone()]);
    // On its bay, and anywhere on the front, as nothing else takes a folder.
    for (at, fits) in [(bay(3), true), ([0.0, 0.0], true), (bay(0), false)] {
        // Dragged out of the file manager with the trigger.
        let out = r.files.add(vec![comfy.clone()], Vec3::new(1.0, 1.0, 0.0), Some(EYE), State::Transient { hand: 1, tip: None }, r.now, Some((browser::PAGE, comfy.clone())));
        r.files.objects.get_mut(&out).unwrap().about.kind = Kind::Folder;
        r.files.node = Some(NodeDrag { out: Some(out), ..NodeDrag::new(1, browser::PAGE, Node::Copy, r.now) });
        let hand = from_afar(&r, id, at);
        r.files.catch_wire(1, hand, 9.0);
        r.files.released(r.now, false, Some(hand));
        assert_eq!(given(&mut r), fits, "dragged to {at:?}");
        r.files.set_input(id, i, Value::None, None);
        r.files.objects.remove(&out);

        // Held with the grip.
        let held = r.real(vec![comfy.clone()], Vec3::new(1.0, 1.0, 0.0));
        r.files.objects.get_mut(&held).unwrap().about.kind = Kind::Folder;
        r.files.hands[1] = Some(hand);
        r.files.objects.get_mut(&held).unwrap().body.hold(1, hand, object::AT_HAND, Quat::IDENTITY);
        r.files.gripping[1] = true;
        let beam = r.files.aim_held(1, hand, None);
        assert_eq!((beam.is_some(), r.files.glow(id, Node::Input(i)) == Glow::Lit), (fits, fits), "held at {at:?}");
        r.files.grip_up(1);
        assert_eq!(given(&mut r), fits, "held at {at:?}");
        assert!(r.files.objects[&held].body.holder().is_none());
        r.files.set_input(id, i, Value::None, None);
        r.files.objects.remove(&held);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_question_that_is_only_a_title_is_drawn() {
    let (mut r, id, root) = printer("title");
    let environment = gizmo(&mut r, id).input("environment");
    for text in ["ComfyUI: ", "", "Starting"] {
        gizmo(&mut r, id).needs = Some(Needs { input: environment, text: text.into(), actions: vec![choice("yes", "Yes")] });
        r.files.reshape(id);
        r.run(&[], 2);
        for (side, ..) in r.files.objects[&id].beside(None).into_iter().flatten() {
            r.files.look.side(&side);
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn its_settings_and_its_menu_are_one_list() {
    let (mut r, id, root) = printer("one-list");
    fill(&mut r, id);
    gizmo(&mut r, id).options = vec![shape()];
    r.run(&[], 5);
    click(&mut r, id, at::MENU.0);
    let labels = |r: &Rig| r.files.menu.as_ref().unwrap().1.items.iter().map(|i| i.label.clone()).collect::<Vec<_>>();
    assert_eq!(labels(&r), ["Shape", "Dismiss", "Open folder", "Open models", "Open outputs", "Open web interface"]);
    // It stays one when the settings change, and every row can be pressed.
    let mut other = shape();
    other.picks.chosen = Some("portrait".into());
    gizmo(&mut r, id).options = vec![other];
    r.files.renew_settings(id);
    assert_eq!(labels(&r).len(), 6);
    let press = |r: &mut Rig, i: usize| {
        let to = r.files.aim_menu(0, false, Some(i)).unwrap();
        r.files.point(0, super::tests::front(to), 9.0);
        assert_eq!(r.files.on_part[0], Some((id, Part::Item(i))));
        assert!(r.files.press(0));
        r.run(&[], 2);
    };
    press(&mut r, 0);
    assert!(r.files.menu.as_ref().unwrap().1.second.is_some());
    press(&mut r, 1);
    assert!(r.files.menu.is_none() && !r.body(id).real(), "dismissed");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn why_a_print_failed_is_there_in_full_and_once() {
    let (mut r, id, root) = printer("why");
    fill(&mut r, id);
    let now = r.now;
    r.files.objects.get_mut(&id).unwrap().tell(WRONG, true, now, PROBLEM_S);
    let notes = |r: &Rig| printer::beside(&r.files.objects[&id], None);
    let short = Side::note("It cracked", true, Kind::Document).half_m();
    let [None, Some((note, ..))] = notes(&r) else { panic!() };
    assert!(note.half_m().y > short.y * 2.5 && note.half_m().x > short.x);
    assert!(r.files.objects[&id].note.as_ref().unwrap().until > now + PROBLEM_S, "long enough to read it");
    // The open queue says it as well.
    gizmo(&mut r, id).bars = vec![Bar { id: 1, label: "A fox".into(), detail: WRONG.into(), status: String::new(), doing: Doing::Failed }];
    gizmo(&mut r, id).machine.as_mut().unwrap().queue = true;
    assert!(matches!(notes(&r), [None, None]));
    // An empty Graph says what it is for.
    click(&mut r, id, bay(2));
    let Some(super::menu::Panel::Shows { title, text, .. }) = r.files.menu.as_ref().unwrap().1.panel().cloned() else { panic!() };
    assert_eq!((title.as_str(), text.as_str()), ("Graph", "Drop in a picture made with ComfyUI to extract its graph."));
    std::fs::remove_dir_all(root).unwrap();
}
