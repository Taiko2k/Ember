//! To look at gizmos straight on, in their full size, without a headset:
//! `HALCYON_GIZMO_OUT=DIR HALCYON_GIZMO_VIDEO=FILE cargo test -p halcyon-host gizmo_pictures -- --ignored`

use std::path::{Path, PathBuf};

use halcyon_proto::display::{DisplayList, Fill, GlyphRun, Image, Primitive, Radii, Rect, Rgba, Stop};
use halcyon_ui::Fonts;
use halcyon_ui::render::{GlassView, HeadlessGpu, ImageSource, Renderer};

use super::gizmo::{Bar, Doing, Value};
use super::tests::Rig;
use super::*;

/// Px of the drawing for an em.
const PX: f32 = 10.0;

fn moved(p: Primitive, by: Vec2) -> Primitive {
    let to = |r: Rect| Rect::new(r.x + by.x, r.y + by.y, r.w, r.h);
    match p {
        Primitive::Rect { rect, radii, fill, border, shadow } => Primitive::Rect { rect: to(rect), radii, fill, border, shadow },
        Primitive::Text(run) => Primitive::Text(GlyphRun { origin: [run.origin[0] + by.x, run.origin[1] + by.y], ..run }),
        Primitive::Image(i) => Primitive::Image(Image { rect: to(i.rect), ..i }),
        Primitive::PushClip { rect, radii } => Primitive::PushClip { rect: to(rect), radii },
        Primitive::Line { from, to, width, color } => Primitive::Line { from: [from[0] + by.x, from[1] + by.y], to: [to[0] + by.x, to[1] + by.y], width, color },
        other => other,
    }
}

/// All panels of an object as the middle of its sheet is at `middle`, seen from the front.
fn put(r: &mut Rig, id: u32, middle: Vec2, out: &mut Vec<Primitive>) {
    let mut retained = Retained::default();
    let eye = r.files.eye;
    for o in r.files.objects.values_mut() {
        (o.drawn, o.beside, o.stack, o.flag, o.deck) = (None, [None, None], None, None, None);
    }
    r.files.sync(&mut retained, eye, r.now + 1.0);
    let body = r.body(id).clone();
    let turned = body.shown_rot(eye).inverse();
    let mut panels: Vec<_> = retained.panels.iter().filter(|(k, _)| k.0 == MODULE && k.1.0 / PANELS == id).collect();
    panels.sort_by_key(|(k, _)| k.1.0);
    for (_, p) in panels {
        let Placement::Stage(pose) = p.desc.placement else { continue };
        let at = turned * (Vec3::from(pose.pos) - body.pos) / EM * PX;
        // The sheets behind each other, as from a little to the upper right.
        let depth = at.z / (GAP_EM * PX);
        let list = &p.desc.display;
        let corner = middle + Vec2::new(at.x, -at.y) + Vec2::new(2.4, -4.6) * depth.min(0.0) - Vec2::from(list.size) * 0.5;
        out.extend(list.prims.iter().cloned().map(|p| moved(p, corner)));
    }
}

fn ground(size: Vec2) -> Primitive {
    let stops = [(0.0, Rgba::new(23, 27, 35, 255)), (1.0, Rgba::new(12, 15, 21, 255))].map(|(at, color)| Stop { at, color }).to_vec();
    Primitive::Rect { rect: Rect::new(0.0, 0.0, size.x, size.y), radii: Radii::default(), fill: Fill::Linear { from: [0.0, 0.0], to: [0.0, 1.0], stops }, border: None, shadow: None }
}

fn save(prims: Vec<Primitive>, size: Vec2, icons: &Icons, path: &Path) {
    let mut list = DisplayList::new(size.to_array(), 2.0);
    (list.prims, list.font_table_hash) = (prims, Some(Fonts::embedded().table_info().hash));
    let gpu = HeadlessGpu::new().unwrap();
    // The device outlives the renderer, and nothing else uses its queue.
    let mut r = unsafe { Renderer::new(gpu.ctx.clone(), Fonts::embedded().blobs().to_vec(), Box::new(icons.clone())) }.unwrap();
    let env = r.neutral_environment();
    let (w, h) = Renderer::target_size(&list);
    let mut target = r.create_target(w, h).unwrap();
    r.render(&list, &mut target, env, GlassView::default()).unwrap();
    let pixels = r.read_target(&mut target).unwrap();
    let mut png = png::Encoder::new(std::fs::File::create(path).unwrap(), w, h);
    png.set_color(png::ColorType::Rgba);
    png.write_header().unwrap().write_image_data(&pixels).unwrap();
}

fn from(name: &str) -> PathBuf {
    std::env::var_os(name).unwrap_or_else(|| panic!("{name}")).into()
}

#[test]
#[ignore = "needs a GPU and ffmpeg, and writes pictures"]
fn converter_gizmo_pictures() {
    let (out, video) = (from("HALCYON_GIZMO_OUT"), from("HALCYON_GIZMO_VIDEO"));
    let mut r = Rig::new();
    let config = r.files.cache.join("settings.json");
    r.files.add_maker(Box::new(convert::Converter::new(r.files.temp.clone(), config)));
    let id = r.taken(convert::VIDEO, Vec3::new(0.0, 1.2, -1.0));
    let gizmo = |f: &Files| if let Stuff::Gizmo(g) = &f.objects[&id].stuff { (g.board.clone().unwrap_or_default(), g.picture.is_some()) } else { panic!() };
    r.until(|f| gizmo(f).0.settings.first().is_some_and(|s| !s.choices.is_empty()));
    let icons = r.files.icons.clone();
    let shot = |r: &mut Rig, name: &str, size: Vec2, middle: Vec2| {
        let mut prims = vec![ground(size)];
        put(r, id, middle, &mut prims);
        save(prims, size, &icons, &out.join(format!("converter-{name}.png")));
    };
    // The same pieces as in the concept, where the middle of the sheet is 150, 142.5 from its corner.
    let (small, wide) = (Vec2::new(400.0, 420.0), Vec2::new(780.0, 420.0));
    let middle = Vec2::new(200.0, 182.5);
    shot(&mut r, "empty", small, middle);
    r.files.set_input(id, 0, Value::Files(vec![video]), None);
    r.until(|f| gizmo(f).0.ready && gizmo(f).1);
    shot(&mut r, "closed", small, middle);
    r.files.open_settings(0, id, false);
    for key in [Key::Down, Key::Down, Key::Select, Key::Down] {
        r.files.menu_key(0, id, key);
    }
    shot(&mut r, "size", wide, middle);
    for (keys, name) in [(&[Key::Left, Key::Up, Key::Up, Key::Select, Key::Down][..], "preset"), (&[Key::Left, Key::Down, Key::Down, Key::Down, Key::Down], "more")] {
        keys.iter().for_each(|k| r.files.menu_key(0, id, *k));
        shot(&mut r, name, wide, middle);
    }
    for _ in 0..4 {
        r.files.menu_key(0, id, Key::Up);
    }
    let bar = |id: u64, label: &str, detail: &str, status: &str, doing| Bar { id, label: label.into(), detail: detail.into(), status: status.into(), doing };
    if let Stuff::Gizmo(g) = &mut r.files.objects.get_mut(&id).unwrap().stuff {
        g.bars = vec![
            bar(1, "harbour at dusk.mov", "MP4, 1080p", "62%  ·  9 s left", Doing::Running(Some(62))),
            bar(2, "birds.mp4", "This video is damaged", "", Doing::Failed),
            bar(3, "market stalls.mkv", "MP4, 720p", "Waiting", Doing::Waiting),
            bar(4, "harbour at dusk.mov", "GIF, 480p", "Waiting", Doing::Waiting),
        ];
    }
    shot(&mut r, "run", Vec2::new(780.0, 640.0), Vec2::new(200.0, 400.0));
}

#[test]
#[ignore = "needs a GPU, and writes pictures"]
fn folder_gizmo_pictures() {
    let out = from("HALCYON_GIZMO_OUT");
    let (mut r, dir) = super::tests::open_folder("folder-pictures", 14);
    let icons = r.files.icons.clone();
    let mut prims = vec![ground(Vec2::new(1000.0, 560.0))];
    r.files.node = None;
    r.files.on_node = [None; 2];
    let open = r.body(1).half / EM * PX;
    put(&mut r, 1, Vec2::new(60.0, 60.0) + open, &mut prims);
    r.files.objects.get_mut(&1).unwrap().expanded = false;
    r.files.objects.get_mut(&1).unwrap().reshape();
    put(&mut r, 1, Vec2::new(780.0, 180.0), &mut prims);
    r.files.on_node[0] = Some((1, Node::Contents));
    put(&mut r, 1, Vec2::new(780.0, 420.0), &mut prims);
    save(prims, Vec2::new(1000.0, 560.0), &icons, &out.join("folder.png"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A made-up view over hills: bright and dark parts, and something to see everywhere.
pub(super) fn hills(w: u32, h: u32) -> image::RgbImage {
    let (wf, hf) = (w as f32, h as f32);
    let mix = |a: [f32; 3], b: [f32; 3], t: f32| [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t.clamp(0.0, 1.0));
    let ridge = |x: f32, k: f32| 0.42 + 0.13 * k + 0.05 * (x * (5.0 + k * 3.0) + k * 1.7).sin() + 0.02 * (x * (17.0 + k * 5.0) + k).sin();
    image::RgbImage::from_fn(w, h, |px, py| {
        // Repeated, not stretched, in very long ones.
        let (x, y) = if w > h * 3 { (px as f32 / hf, py as f32 / hf) } else { (px as f32 / wf, py as f32 / wf.min(hf * 1.5) % 1.0) };
        let mut c = mix([58.0, 96.0, 160.0], [250.0, 196.0, 142.0], y * 2.1);
        let sun = (x % 2.0 - 0.68).hypot(y - 0.27);
        c = mix(c, [255.0, 240.0, 205.0], (0.075 - sun) * 90.0);
        for k in 0..4 {
            if y > ridge(x, k as f32) {
                let deep = k as f32 / 3.0;
                c = mix([126.0, 128.0, 150.0], [24.0, 52.0, 46.0], deep);
                c = mix(c, [235.0, 170.0, 90.0], if (x * 61.0 + y * 13.0).sin() * (y * 83.0).sin() > 0.93 { 0.5 * deep } else { 0.0 });
            }
        }
        image::Rgb(c.map(|v| v as u8))
    })
}

#[test]
#[ignore = "needs a GPU, and writes pictures"]
fn cropper_gizmo_pictures() {
    use super::crop::{CROP, CONTROLS, Control, Cropper, Turn};
    let out = from("HALCYON_GIZMO_OUT");
    let size = Vec2::new(720.0, 640.0);
    let shot = |r: &mut Rig, id: u32, name: &str| {
        // Everything that comes and goes has done so.
        r.run(&[], 40);
        let mut prims = vec![ground(size)];
        put(r, id, size * 0.5, &mut prims);
        save(prims, size, &r.files.icons.clone(), &out.join(format!("cropper-{name}.png")));
    };
    let press = |r: &mut Rig, id: u32, control| r.files.press_button(0, id, CONTROLS.iter().position(|c| *c == control).unwrap());
    for (name, w, h) in [("photo", 4000, 3000), ("wide", 6000, 500), ("tall", 700, 5000), ("small", 48, 40)] {
        let mut r = Rig::new();
        r.files.add_maker(Box::new(Cropper::new(r.files.temp.clone(), None)));
        std::fs::create_dir_all(&r.files.cache).unwrap();
        let file = r.files.cache.join(format!("evening {name}.jpg"));
        hills(w, h).save(&file).unwrap();
        let id = r.taken(CROP, Vec3::new(0.0, 1.4, -0.8));
        if name == "photo" {
            shot(&mut r, id, "empty");
        }
        r.files.set_input(id, 0, Value::Files(vec![file]), None);
        r.until(|f| f.has_crop(id));
        r.run(&[], 300);
        shot(&mut r, id, &format!("{name}-idle"));
        let hand = (r.body(id).pos + Vec3::Z * 0.1, Quat::IDENTITY);
        r.files.objects.get_mut(&id).unwrap().body.grip(0, hand);
        shot(&mut r, id, &format!("{name}-held"));
        r.files.pull_corner(id, [0.22, 0.12]);
        shot(&mut r, id, &format!("{name}-pulling"));
        r.files.drop_handle(1);
        shot(&mut r, id, &format!("{name}-cropped"));
        if name != "photo" {
            continue;
        }
        r.files.open_settings(0, id, false);
        r.files.menu_key(0, id, Key::Select);
        shot(&mut r, id, "photo-settings");
        r.files.close_menu();
        press(&mut r, id, Control::Turn(Turn::RIGHT));
        shot(&mut r, id, "photo-turned");
        press(&mut r, id, Control::Switch);
        shot(&mut r, id, "photo-off");
        if let Stuff::Gizmo(g) = &mut r.files.objects.get_mut(&id).unwrap().stuff {
            g.busy = Some((None, "Converting".into()));
        }
        shot(&mut r, id, "photo-busy");
    }
}

/// Only with `--release` it says something.
#[test]
#[ignore = "needs a GPU, and only measures"]
fn cost_of_the_live_preview() {
    use super::crop::{CROP, Cropper};
    let ms = |t: &mut Vec<f64>| {
        t.sort_by(f64::total_cmp);
        format!("median {:.3} ms, 99 % {:.3} ms, most {:.3} ms, of {}", t[t.len() / 2], t[t.len() * 99 / 100], t[t.len() - 1], t.len())
    };
    let mut r = Rig::new();
    r.files.add_maker(Box::new(Cropper::new(r.files.temp.clone(), None)));
    std::fs::create_dir_all(&r.files.cache).unwrap();
    let file = r.files.cache.join("large.jpg");
    hills(6000, 4000).save(&file).unwrap();
    let id = r.taken(CROP, Vec3::new(0.0, 1.4, -0.8));
    r.files.set_input(id, 0, Value::Files(vec![file]), None);
    r.until(|f| f.has_crop(id));
    let mut images = Vec::new();
    for seen in [false, true] {
        r.files.show_large(seen);
        let mut times = Vec::new();
        for i in 0..900 {
            // To and fro, in every frame a little.
            let to = 0.0005 * (i % 300).min(300 - i % 300) as f32;
            r.files.pull_corner(id, [to, to]);
            let start = std::time::Instant::now();
            r.run(&[], 1);
            r.files.frame_page();
            for (_, json) in r.files.page_signals() {
                let json: serde_json::Value = serde_json::from_str(&json).unwrap();
                images.extend(json["image"]["id"].as_str().map(str::to_owned));
            }
            times.push(start.elapsed().as_secs_f64() * 1e3);
            std::thread::sleep(std::time::Duration::from_millis(11).saturating_sub(start.elapsed()));
        }
        println!("frame, live preview {seen}: {}", ms(&mut times));
    }
    images.dedup();
    println!("{} updates in {:.1} s", images.len(), 900.0 / 90.0);

    // Drawn as large as in the dashboard, each time another one.
    let mut icons = r.files.icons.clone();
    images.retain(|i| icons.picture(i).is_some());
    let gpu = HeadlessGpu::new().unwrap();
    // The device outlives the renderer, and nothing else uses its queue.
    let mut draw = unsafe { Renderer::new(gpu.ctx.clone(), Fonts::embedded().blobs().to_vec(), Box::new(icons.clone())) }.unwrap();
    let env = draw.neutral_environment();
    let pixels = icons.picture(&images[0]).unwrap();
    let (w, h) = pixels.size().into();
    let mut target = None;
    let (mut new, mut same) = (Vec::new(), Vec::new());
    for i in 0..60 {
        let id = icons.add_picture(pixels.clone());
        for times in [&mut new, &mut same] {
            let mut list = DisplayList::new([722.0, 802.0], 2.0);
            list.font_table_hash = Some(Fonts::embedded().table_info().hash);
            list.prims = vec![ground(Vec2::new(722.0, 802.0)), Primitive::Image(Image { id: id.clone(), rect: Rect::new(25.0, 18.0, 672.0, 552.0), tint: None })];
            let (tw, th) = Renderer::target_size(&list);
            let target = target.get_or_insert_with(|| draw.create_target(tw, th).unwrap());
            let start = std::time::Instant::now();
            draw.render(&list, target, env, GlassView::default()).unwrap();
            if i > 5 {
                times.push(start.elapsed().as_secs_f64() * 1e3);
            }
        }
        icons.drop_cover(&id);
    }
    println!("drawing the panel with a new image of {w} x {h}: {}", ms(&mut new));
    println!("the same panel again: {}", ms(&mut same));
}
