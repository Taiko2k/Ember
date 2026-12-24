#![cfg(feature = "render")]

use halcyon_ui::Theme;
use halcyon_ui::display::{DisplayList, Fill, Image, Primitive, Radii, Rect, Rgba};
use halcyon_ui::render::{GlassView, HeadlessGpu, ImageData, ImageSource, Renderer};

struct Icons;

impl ImageSource for Icons {
    fn load(&mut self, id: &str) -> Option<ImageData> {
        (id == "test:half-red").then(|| {
            ImageData::Svg(
                br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 4">
                <rect width="4" height="4" fill="#f00" opacity=".5"/>
                </svg>"##
                    .to_vec(),
            )
        })
    }
}

#[test]
fn headless_render_blends_in_linear_light_and_intersects_rounded_clips() {
    let gpu = match HeadlessGpu::new() {
        Ok(gpu) => gpu,
        Err(error) => {
            assert!(
                std::env::var_os("HALCYON_UI_REQUIRE_VULKAN").is_none(),
                "{error}"
            );
            eprintln!("Skipping Vulkan readback: {error}");
            return;
        }
    };
    // The test owns the device/queue and keeps them alive through all draws.
    let mut renderer = unsafe { Renderer::new(gpu.ctx.clone(), vec![], Box::new(Icons)) }.unwrap();
    let env = renderer.neutral_environment();
    let mut display = DisplayList::new([32.0, 32.0], 1.0);
    let rect = Rect::new(0.0, 0.0, 32.0, 32.0);
    let fill = |color| Primitive::Rect {
        rect,
        radii: Radii::default(),
        fill: Fill::Solid(color),
        border: None,
        shadow: None,
    };
    display.prims = vec![
        fill(Rgba::new(0, 0, 0, 255)),
        Primitive::PushClip {
            rect,
            radii: Radii([12.0, 0.0, 0.0, 0.0]),
        },
        Primitive::PushClip {
            rect: Rect::new(1.0, 1.0, 30.0, 30.0),
            radii: Radii([0.0, 0.0, 12.0, 0.0]),
        },
        fill(Rgba::new(255, 255, 255, 128)),
        Primitive::PopClip,
        Primitive::PopClip,
        Primitive::Image(Image {
            id: "test:half-red".into(),
            rect: Rect::new(0.0, 24.0, 4.0, 4.0),
            tint: None,
        }),
    ];
    let mut target = renderer.create_target(32, 32).unwrap();
    renderer
        .render(&display, &mut target, env, GlassView::default())
        .unwrap();
    let data = renderer.read_target(&mut target).unwrap();
    let sample = |x: usize, y: usize| &data[(y * 32 + x) * 4..][..4];
    assert_eq!(sample(2, 2), [0, 0, 0, 255]);
    assert_eq!(sample(29, 29), [0, 0, 0, 255]);
    assert!(sample(16, 16)[..3].iter().all(|c| (186..=190).contains(c)));
    assert!(
        (186..=190).contains(&sample(0, 25)[0]),
        "{:?}",
        sample(0, 25)
    );
    assert_eq!(&sample(0, 25)[1..], &[0, 0, 255]);

    let params = Theme::default().glass("default", 0.0);
    display.prims = vec![Primitive::Glass { rect, params }];
    let gradient = [
        [0.0, 0.0, 0.0, 1.0],
        [0.7, 0.3, 0.1, 1.0],
        [0.4, 0.8, 0.3, 1.0],
        [1.0, 0.9, 0.3, 1.0],
    ];
    let gradient_env = renderer.create_environment(2, 2, &gradient).unwrap();
    renderer
        .render(&display, &mut target, env, GlassView::default())
        .unwrap();
    let neutral = renderer.read_target(&mut target).unwrap();
    renderer
        .render(&display, &mut target, gradient_env, GlassView::default())
        .unwrap();
    let lit = renderer.read_target(&mut target).unwrap();
    assert_ne!(neutral[(16 * 32 + 16) * 4], lit[(16 * 32 + 16) * 4]);

    display.prims.push(Primitive::Image(Image {
        id: "test:half-red".into(),
        rect: Rect::new(8.0, 16.0, 4.0, 4.0),
        tint: None,
    }));
    let (width, height) = Renderer::scaled_target_size(display.size, 0.55, 2);
    let mut footprint = renderer.create_target(width, height).unwrap();
    renderer.set_next_raster(0.55, 2);
    let stats = renderer
        .render(&display, &mut footprint, env, GlassView::default())
        .unwrap();
    assert_eq!(stats.icons_rasterized, 1, "icon atlas uses the output size");
    let data = renderer.read_target(&mut footprint).unwrap();
    let alpha = |x: u32, y: u32| data[((y * width + x) * 4 + 3) as usize];
    for y in 0..height {
        for x in 0..width {
            if x < 2 || y < 2 || x >= width - 2 || y >= height - 2 {
                assert_eq!(alpha(x, y), 0, "transparent border at ({x}, {y})");
            }
        }
    }
    let edge = (2..width - 2).map(|x| alpha(x, 2)).collect::<Vec<_>>();
    assert!(
        edge.iter()
            .any(|&a| a > 0 && a < alpha(width / 2, height / 2))
    );

    display.prims = vec![Primitive::Rect {
        rect,
        radii: Radii([6.6 / 0.55; 4]),
        fill: Fill::Solid(Rgba::new(255, 255, 255, 255)),
        border: None,
        shadow: None,
    }];
    renderer.set_next_raster(0.55, 2);
    renderer
        .render(&display, &mut footprint, env, GlassView::default())
        .unwrap();
    let data = renderer.read_target(&mut footprint).unwrap();
    // This pixel's centre is 0.61 px outside the 45-degree edge, but its square
    // still overlaps the shape. A fixed one-pixel ramp would give it zero coverage.
    let diagonal_alpha = data[((3 * width + 3) * 4 + 3) as usize];
    assert!(
        (1..=25).contains(&diagonal_alpha),
        "diagonal alpha: {diagonal_alpha}"
    );

    // The dock should transmit the background, with neutral reflections even
    // under a coloured sky. Sample the clear centre and the upper-left rim.
    let blue = renderer.create_environment(2, 2, &[[0.03, 0.12, 0.9, 1.0]; 4]).unwrap();
    display.prims = vec![Primitive::Glass {
        rect,
        params: Theme::default().glass("dock_disc", 0.0),
    }];
    renderer.render(&display, &mut target, blue, GlassView::default()).unwrap();
    let bubble = renderer.read_target(&mut target).unwrap();
    let pixel = |x: usize, y: usize| &bubble[(y * 32 + x) * 4..][..4];
    assert!(pixel(16, 16)[3] < 80);
    assert!(pixel(8, 2)[0] > pixel(16, 16)[0] + 50);
    for rgba in bubble.chunks_exact(4) {
        assert!(rgba[0].abs_diff(rgba[2]) <= 1);
    }
}

#[test]
fn environments_can_be_freed_and_stale_ids_are_rejected() {
    let gpu = match HeadlessGpu::new() {
        Ok(gpu) => gpu,
        Err(error) => {
            assert!(
                std::env::var_os("HALCYON_UI_REQUIRE_VULKAN").is_none(),
                "{error}"
            );
            eprintln!("Skipping Vulkan environment test: {error}");
            return;
        }
    };
    let mut renderer = unsafe { Renderer::new(gpu.ctx.clone(), vec![], Box::new(Icons)) }.unwrap();
    let neutral = renderer.neutral_environment();
    assert_eq!(renderer.environment_count(), 1);
    assert!(!renderer.destroy_environment(neutral), "the neutral map is permanent");

    let map = [[0.5, 0.4, 0.3, 1.0]; 8];
    let mut display = DisplayList::new([8.0, 8.0], 1.0);
    display.prims = vec![Primitive::Glass {
        rect: Rect::new(0.0, 0.0, 8.0, 8.0),
        params: Theme::default().glass("default", 0.0),
    }];
    let mut target = renderer.create_target(8, 8).unwrap();

    // An environment reload loop: the map count must stay flat.
    let mut current = None;
    for _ in 0..5 {
        let next = renderer.replace_environment(current, 4, 2, &map).unwrap();
        renderer
            .render(&display, &mut target, next, GlassView::default())
            .unwrap();
        if let Some(old) = current {
            assert!(
                renderer
                    .render(&display, &mut target, old, GlassView::default())
                    .is_err(),
                "a freed id must not render, even after its slot is reused"
            );
        }
        current = Some(next);
        assert_eq!(renderer.environment_count(), 2);
    }
    assert!(renderer.destroy_environment(current.unwrap()));
    assert!(!renderer.destroy_environment(current.unwrap()));
    assert_eq!(renderer.environment_count(), 1);
    renderer
        .render(&display, &mut target, neutral, GlassView::default())
        .unwrap();
}


#[cfg(feature = "embed-font")]
#[test]
fn headless_renderer_draws_japanese_fallback_outlines() {
    use halcyon_ui::{Fonts, PanelSize, Ui};

    let gpu = match HeadlessGpu::new() {
        Ok(gpu) => gpu,
        Err(error) => {
            assert!(std::env::var_os("HALCYON_UI_REQUIRE_VULKAN").is_none(), "{error}");
            eprintln!("Skipping Vulkan readback: {error}");
            return;
        }
    };
    let fonts = Fonts::embedded();
    let mut renderer = unsafe { Renderer::new(gpu.ctx.clone(), fonts.blobs().to_vec(), Box::new(Icons)) }.unwrap();
    let mut ui = Ui::new(Theme::default(), fonts, PanelSize::Fit);
    ui.label(ui.root(), "日本語", "card_row");
    let list = ui.update().unwrap();
    let (width, height) = Renderer::target_size(list);
    let mut target = renderer.create_target(width, height).unwrap();
    let stats = renderer.render(list, &mut target, renderer.neutral_environment(), GlassView::default()).unwrap();
    assert_eq!(stats.glyphs_rasterized, 3);
    let pixels = renderer.read_target(&mut target).unwrap();
    assert!(pixels.chunks_exact(4).any(|rgba| rgba[3] != 0));
}

#[test]
fn left_opacity_dims_only_the_requested_part_of_the_panel() {
    let gpu = match HeadlessGpu::new() {
        Ok(gpu) => gpu,
        Err(error) => {
            assert!(std::env::var_os("HALCYON_UI_REQUIRE_VULKAN").is_none(), "{error}");
            eprintln!("Skipping Vulkan readback: {error}");
            return;
        }
    };
    let mut renderer = unsafe { Renderer::new(gpu.ctx.clone(), vec![], Box::new(Icons)) }.unwrap();
    let env = renderer.neutral_environment();
    let mut display = DisplayList::new([32.0, 16.0], 1.0);
    display.prims.push(Primitive::Rect {
        rect: Rect::new(0.0, 0.0, 32.0, 16.0),
        radii: Radii::default(),
        fill: Fill::Solid(Rgba::new(255, 255, 255, 255)),
        border: None,
        shadow: None,
    });
    let (width, height) = Renderer::scaled_target_size(display.size, 2.0, 2);
    let mut target = renderer.create_target(width, height).unwrap();
    let alpha = |pixels: &[u8], x: u32| pixels[((8 * width + x) * 4 + 3) as usize];

    renderer.set_next_raster(2.0, 2);
    renderer.set_next_opacity(0.8);
    renderer.set_next_left_opacity(12.0, 0.15);
    renderer.render(&display, &mut target, env, GlassView::default()).unwrap();
    let pixels = renderer.read_target(&mut target).unwrap();
    // The split is at 12 logical pixels, scaled by two and offset by the two-pixel border.
    assert_eq!(alpha(&pixels, 25), 31);
    assert_eq!(alpha(&pixels, 26), 204);

    renderer.set_next_raster(2.0, 2);
    renderer.render(&display, &mut target, env, GlassView::default()).unwrap();
    let pixels = renderer.read_target(&mut target).unwrap();
    assert_eq!(alpha(&pixels, 25), 255);

    // A plate behind everything stays, without a seam: only what lies on it fades.
    let Primitive::Rect { fill, .. } = &mut display.prims[0] else { panic!() };
    *fill = Fill::Solid(Rgba::new(255, 255, 255, 51));
    display.prims.push(Primitive::Rect {
        rect: Rect::new(8.0, 0.0, 4.0, 16.0),
        radii: Radii::default(),
        fill: Fill::Solid(Rgba::new(255, 255, 255, 255)),
        border: None,
        shadow: None,
    });
    renderer.set_next_raster(2.0, 2);
    renderer.set_next_left_opacity(12.0, 0.0);
    renderer.render(&display, &mut target, env, GlassView::default()).unwrap();
    let pixels = renderer.read_target(&mut target).unwrap();
    assert_eq!([10, 22, 25, 26, 40].map(|x| alpha(&pixels, x)), [51; 5]);
}

/// Pictures by number. Of `old:`, the same as PNG files that go through the atlas like icons.
struct Album {
    pictures: Vec<(std::sync::Arc<halcyon_ui::render::Picture>, Vec<u8>)>,
}

impl Album {
    /// Red on the left and blue on the right, with some noise so that the files aren't tiny.
    fn new(sizes: &[(usize, usize)], files: bool) -> Self {
        let pictures = sizes.iter().map(|&(w, h)| {
            let mut seed = 7u32;
            let px: Vec<u8> = (0..w * h).flat_map(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let n = (seed >> 29) as u8;
                if i % w < w / 2 { [248 + n, n, n, 255] } else { [n, n, 248 + n, 255] }
            }).collect();
            let mut png = Vec::new();
            if !files {
                return (std::sync::Arc::new(halcyon_ui::render::Picture::new(w, h, px).unwrap()), png);
            }
            let mut enc = png::Encoder::new(&mut png, w as u32, h as u32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_compression(png::Compression::Fast);
            enc.write_header().unwrap().write_image_data(&px).unwrap();
            (std::sync::Arc::new(halcyon_ui::render::Picture::new(w, h, px).unwrap()), png)
        });
        Self { pictures: pictures.collect() }
    }
}

impl ImageSource for Album {
    fn load(&mut self, id: &str) -> Option<ImageData> {
        let n: usize = id.strip_prefix("old:")?.parse().ok()?;
        Some(ImageData::Png(self.pictures.get(n)?.1.clone()))
    }

    fn picture(&mut self, id: &str) -> Option<std::sync::Arc<halcyon_ui::render::Picture>> {
        self.pictures.get(id.strip_prefix("new:")?.parse::<usize>().ok()?).map(|p| p.0.clone())
    }
}

fn album(sizes: &[(usize, usize)], files: bool) -> Option<(HeadlessGpu, Renderer)> {
    let gpu = match HeadlessGpu::new() {
        Ok(gpu) => gpu,
        Err(error) => {
            assert!(std::env::var_os("HALCYON_UI_REQUIRE_VULKAN").is_none(), "{error}");
            return None;
        }
    };
    let r = unsafe { Renderer::new(gpu.ctx.clone(), vec![], Box::new(Album::new(sizes, files))) }.unwrap();
    Some((gpu, r))
}

fn image(id: String, rect: Rect, tint: Option<Rgba>) -> Primitive {
    Primitive::Image(Image { id, rect, tint })
}

#[test]
fn pictures_have_images_of_their_own_and_keep_their_place_among_the_rest() {
    let Some((_gpu, mut r)) = album(&[(400, 200), (100, 200), (64, 64), (1, 1)], false) else { return };
    let env = r.neutral_environment();
    let green = |rect| Primitive::Rect { rect, radii: Radii::default(), fill: Fill::Solid(Rgba::new(0, 255, 0, 255)), border: None, shadow: None };
    let mut dl = DisplayList::new([64.0, 64.0], 1.0);
    dl.prims = vec![
        // Wide: in the middle of its square. A box over it, and a picture over that.
        image("new:0".into(), Rect::new(0.0, 0.0, 32.0, 32.0), None),
        green(Rect::new(0.0, 12.0, 8.0, 8.0)),
        image("new:1".into(), Rect::new(0.0, 12.0, 8.0, 8.0), None),
        // Behind a box; see-through; and one that isn't there.
        image("new:2".into(), Rect::new(32.0, 0.0, 16.0, 16.0), None),
        green(Rect::new(32.0, 0.0, 16.0, 16.0)),
        image("new:2".into(), Rect::new(32.0, 32.0, 16.0, 16.0), Some(Rgba::new(255, 255, 255, 0))),
        image("new:9".into(), Rect::new(48.0, 48.0, 16.0, 16.0), None),
        Primitive::PushClip { rect: Rect::new(48.0, 0.0, 16.0, 8.0), radii: Radii::default() },
        image("new:2".into(), Rect::new(48.0, 0.0, 16.0, 16.0), None),
        Primitive::PopClip,
    ];
    let mut target = r.create_target(64, 64).unwrap();
    for round in 0..2 {
        let stats = r.render(&dl, &mut target, env, GlassView::default()).unwrap();
        assert_eq!((stats.pictures_uploaded, stats.atlas_cleared), (if round == 0 { 3 } else { 0 }, false));
        let data = r.read_target(&mut target).unwrap();
        let at = |x: usize, y: usize| <[u8; 4]>::try_from(&data[(y * 64 + x) * 4..][..4]).unwrap();
        let is = |c: [u8; 4], want: [u8; 4]| c.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 12);
        let (red, blue) = ([251, 4, 4, 255], [4, 4, 251, 255]);
        assert_eq!((at(12, 6), at(12, 26)), ([0; 4], [0; 4]), "above and below the wide one");
        assert!(is(at(12, 10), red) && is(at(24, 16), blue), "{:?} {:?}", at(12, 10), at(24, 16));
        assert_eq!([at(0, 16), at(7, 16)], [[0, 255, 0, 255]; 2], "the box beside the narrow one");
        assert!(is(at(2, 16), red) && is(at(5, 16), blue), "{:?} {:?}", at(2, 16), at(5, 16));
        assert_eq!(at(40, 8), [0, 255, 0, 255], "the box is in front");
        assert_eq!((at(40, 40), at(56, 56)), ([0; 4], [0; 4]));
        assert!(is(at(50, 4), red) && at(50, 12) == [0; 4], "cut off");
    }
}

#[test]
fn far_more_pictures_than_there_is_room_for() {
    // More than wait for the graphics card at once, and more than stay there.
    let Some((_gpu, mut r)) = album(&[(1152, 1152); 24], false) else { return };
    let env = r.neutral_environment();
    let mut target = r.create_target(48, 8).unwrap();
    let mut list = |r: &mut Renderer, which: std::ops::Range<usize>| {
        let mut dl = DisplayList::new([48.0, 8.0], 1.0);
        dl.prims = which.clone().enumerate().map(|(i, n)| image(format!("new:{n}"), Rect::new(i as f32 * 4.0, 0.0, 4.0, 4.0), None)).collect();
        let stats = r.render(&dl, &mut target, env, GlassView::default()).unwrap();
        let data = r.read_target(&mut target).unwrap();
        for i in 0..which.len() {
            assert!(data[(48 + i * 4) * 4] > 230, "picture {i} of {which:?}");
        }
        stats.pictures_uploaded
    };
    assert_eq!([list(&mut r, 0..12), list(&mut r, 0..12), list(&mut r, 12..24)], [12, 0, 12]);
    assert_eq!(list(&mut r, 14..24), 0, "the last ones are still there");
    // Two of the first ones still had room, and any two: they were all shown at the same time.
    assert!(list(&mut r, 0..12) >= 10, "the first ones had to go");
}

/// `cargo test --release -p halcyon-ui --all-features --test render -- --ignored --nocapture cost`
#[test]
#[ignore = "measures"]
fn cost_of_previews() {
    // Each file has a small and a large picture; the preview is this large on the panel.
    let sizes: Vec<_> = (0..20).flat_map(|_| [(384, 216), (1152, 648)]).collect();
    let Some((gpu, mut r)) = album(&sizes, true) else { return };
    let env = r.neutral_environment();
    println!("{}", gpu.device_name);
    for side in [672u32, 1008] {
        let mut target = r.create_target(side, side).unwrap();
        for of in ["old", "new"] {
            let (mut ms, mut cleared) = (Vec::new(), 0);
            for n in 0..sizes.len() {
                let mut dl = DisplayList::new([side as f32; 2], 1.0);
                dl.prims = vec![image(format!("{of}:{n}"), Rect::new(0.0, 0.0, side as f32, side as f32), None)];
                let t = std::time::Instant::now();
                let stats = r.render(&dl, &mut target, env, GlassView::default()).unwrap();
                ms.push(t.elapsed().as_secs_f32() * 1e3);
                cleared += usize::from(stats.atlas_cleared);
            }
            for (what, from) in [("small", 0), ("large", 1)] {
                let mut v: Vec<f32> = ms.iter().skip(from).step_by(2).copied().collect();
                v.sort_by(f32::total_cmp);
                println!("{side} px, {of}, {what}: median {:.2} ms, worst {:.2} ms; atlas cleared {cleared} times", v[v.len() / 2], v[v.len() - 1]);
            }
        }
    }
}
