//! Offline preview: builds sample panels (launcher island, settings page) with the toolkit,
//! renders them headless with the Vulkan renderer and writes PNGs. No OpenXR.
//!
//!   ui-preview [--out DIR] [--theme FILE]...   (default: both built-in themes)

use std::path::{Path, PathBuf};
use underworld_ui::render::*;
use underworld_ui::*;

struct SystemIcons;

impl SystemIcons {
    fn desktop_icon(app: &str) -> String {
        for dir in [
            "/usr/share/applications",
            "/var/lib/flatpak/exports/share/applications",
        ] {
            let p = Path::new(dir).join(format!("{app}.desktop"));
            if let Ok(s) = std::fs::read_to_string(p) {
                if let Some(l) = s.lines().find(|l| l.starts_with("Icon=")) {
                    return l[5..].trim().to_string();
                }
            }
        }
        app.to_string()
    }

    fn find(name: &str) -> Option<ImageData> {
        if name.starts_with('/') {
            return Self::read(Path::new(name));
        }
        let sizes = [
            "scalable", "512x512", "256x256", "192x192", "128x128", "96x96", "64x64", "48x48",
        ];
        for theme in ["hicolor", "Adwaita", "AdwaitaLegacy"] {
            for sz in sizes {
                for ext in ["svg", "png"] {
                    let p =
                        PathBuf::from(format!("/usr/share/icons/{theme}/{sz}/apps/{name}.{ext}"));
                    if p.exists() {
                        return Self::read(&p);
                    }
                }
            }
        }
        for ext in ["svg", "png"] {
            let p = PathBuf::from(format!("/usr/share/pixmaps/{name}.{ext}"));
            if p.exists() {
                return Self::read(&p);
            }
        }
        None
    }

    fn read(p: &Path) -> Option<ImageData> {
        let b = std::fs::read(p).ok()?;
        Some(if p.extension()? == "svg" {
            ImageData::Svg(b)
        } else {
            ImageData::Png(b)
        })
    }
}

impl ImageSource for SystemIcons {
    fn load(&mut self, id: &str) -> Option<ImageData> {
        if let Some(app) = id.strip_prefix("app:") {
            return Self::find(&Self::desktop_icon(app));
        }
        if let Some(n) = id.strip_prefix("icon:") {
            for sub in ["status", "ui", "actions", "devices", "apps"] {
                let p = PathBuf::from(format!(
                    "/usr/share/icons/Adwaita/symbolic/{sub}/{n}-symbolic.svg"
                ));
                if p.exists() {
                    return Self::read(&p);
                }
            }
        }
        None
    }
}

// ---- sample panels --------------------------------------------------------------------------

struct App {
    id: &'static str,
    initial: &'static str,
    state: u8, // 0 not running, 1 running, 2 shown
}

fn build_launcher(ui: &mut Ui) {
    let d = |ui: &Ui, n: &str| ui.dim(n);
    let (gutter, island_h, pad_x, gap_item, gap_group) = (
        d(ui, "launcher.gutter"),
        d(ui, "launcher.island_h"),
        d(ui, "launcher.pad_x"),
        d(ui, "launcher.gap_item"),
        d(ui, "launcher.gap_group"),
    );
    let (item, icon, icon_top, pill_h, pill_gap) = (
        d(ui, "launcher.item"),
        d(ui, "launcher.icon"),
        d(ui, "launcher.icon_top"),
        d(ui, "launcher.pill_h"),
        d(ui, "launcher.pill_gap"),
    );
    let glass = ui.theme().glass("default", 0.0);
    let root = ui.root();
    let outer = ui.add(root, Div::new().pad(gutter));
    let island = ui.add(
        outer,
        Div::new()
            .row()
            .items(AlignItemsReexport::CENTER)
            .h(island_h)
            .pad_xy(pad_x, 0.0)
            .gap(gap_group)
            .glass(glass),
    );
    let apps = ui.add(
        island,
        Div::new()
            .row()
            .gap(gap_item)
            .items(AlignItemsReexport::CENTER),
    );
    let list = [
        App {
            id: "firefox",
            initial: "F",
            state: 2,
        },
        App {
            id: "org.gnome.Console",
            initial: "C",
            state: 2,
        },
        App {
            id: "org.gnome.TextEditor",
            initial: "T",
            state: 1,
        },
        App {
            id: "org.gnome.Nautilus",
            initial: "N",
            state: 0,
        },
        App {
            id: "org.gnome.Calculator",
            initial: "C",
            state: 0,
        },
    ];
    for a in list {
        let hover = ui.fill("hover_fill");
        let cell = ui.add(
            apps,
            Div::new()
                .col()
                .size(item, item)
                .items(AlignItemsReexport::CENTER)
                .pad_ltrb(0.0, icon_top, 0.0, 0.0)
                .radius(d(ui, "launcher.item_radius"))
                .hover(hover),
        );
        if a.state == 2 {
            let glow = ui.fill("shown_glow");
            ui.add(
                cell,
                Div::new()
                    .abs(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .fill(glow)
                    .radius(d(ui, "launcher.item_radius")),
            );
        }
        let icon_name = SystemIcons::desktop_icon(a.id);
        if SystemIcons::find(&icon_name).is_some() {
            ui.icon(cell, &format!("app:{}", a.id), icon, None);
        } else {
            let tile = ui.add(
                cell,
                Div::new()
                    .size(icon, icon)
                    .center()
                    .fill(ui.fill("tile_bg"))
                    .radius(ui.dim("radius.sm")),
            );
            ui.label(tile, a.initial, "app_initial");
        }
        if a.state > 0 {
            let (w, col) = if a.state == 2 {
                (d(ui, "launcher.pill_w_shown"), ui.fill("accent"))
            } else {
                (d(ui, "launcher.pill_w"), ui.fill("muted"))
            };
            ui.add(
                cell,
                Div::new()
                    .w(w)
                    .h(pill_h)
                    .margin_ltrb(0.0, pill_gap, 0.0, 0.0)
                    .fill(col)
                    .radius(d(ui, "launcher.pill_radius")),
            );
        }
    }
    let sep = ui.fill("separator");
    ui.add(
        island,
        Div::new()
            .size(d(ui, "launcher.sep_w"), d(ui, "launcher.sep_h"))
            .margin_xy(d(ui, "launcher.sep_margin"), 0.0)
            .fill(sep),
    );
    let button = d(ui, "launcher.underworld_button");
    let disc_size = d(ui, "launcher.underworld_disc");
    let btn = ui.button(
        island,
        Div::new()
            .size(button, button)
            .radius(d(ui, "launcher.item_radius")),
    );
    let disc = ui.add(
        btn,
        Div::new()
            .size(disc_size, disc_size)
            .center()
            .radius(d(ui, "launcher.underworld_radius"))
            .fill(ui.fill("launcher_underworld")),
    );
    ui.icon(
        disc,
        "icon:underworld",
        d(ui, "launcher.underworld_icon"),
        Some("text"),
    );
    let clock_box = ui.add(
        island,
        Div::new().pad_ltrb(
            d(ui, "launcher.clock_pad_l"),
            0.0,
            d(ui, "launcher.clock_pad_r"),
            0.0,
        ),
    );
    ui.label(clock_box, "21:47", "clock");
}

fn device_row(ui: &mut Ui, list: Id, name: &str, selected: bool) -> Id {
    let (rh, dot) = (ui.dim("row.h"), ui.dim("dot.size"));
    let sel = ui.fill("selected_fill");
    let hover = ui.fill("hover_fill");
    let mut d = Div::new()
        .row()
        .items(AlignItemsReexport::CENTER)
        .h(rh)
        .w_pct(1.0)
        .pad_xy(ui.dim("settings.row_pad"), 0.0)
        .gap(ui.dim("space.md"))
        .radius(ui.dim("radius.md"))
        .hover(hover);
    if selected {
        d = d.fill(sel);
    }
    let row = ui.add(list, d);
    let dc = ui.fill(if selected { "accent" } else { "dot_off" });
    ui.add(
        row,
        Div::new()
            .size(dot, dot)
            .radius(ui.dim("dot.radius"))
            .fill(dc)
            .no_shrink(),
    );
    ui.label(row, name, if selected { "label_selected" } else { "label" });
    row
}

fn audio_column(
    ui: &mut Ui,
    parent: Id,
    title: &str,
    icon: &str,
    vol: f32,
    muted: bool,
    devices: &[&str],
) {
    let col_w = ui.dim("settings.col_w");
    let col = ui.add(parent, Div::new().col().w(col_w).gap(ui.dim("space.lg")));
    let head = ui.add(
        col,
        Div::new()
            .row()
            .items(AlignItemsReexport::CENTER)
            .gap(ui.dim("space.md")),
    );
    ui.icon(
        head,
        icon,
        ui.dim("icon.sm"),
        Some(if muted { "accent" } else { "icon" }),
    );
    ui.label(head, title, "heading");
    ui.add(head, Div::new().grow(1.0));
    ui.switch(head, !muted);
    let line = ui.add(
        col,
        Div::new()
            .row()
            .items(AlignItemsReexport::CENTER)
            .gap(ui.dim("space.md")),
    );
    ui.slider(line, 0.0, 100.0, 1.0, vol);
    ui.label(line, &format!("{}%", vol as i32), "readout");
    ui.label(col, "Device", "label");
    let (_, content) = ui.scroll_list(
        col,
        Div::new()
            .w_pct(1.0)
            .h(ui.dim("settings.list_h"))
            .fill(ui.fill("list_bg"))
            .radius(ui.dim("radius.md")),
    );
    let list_gap = ui.dim("space.xs");
    ui.set_style(content, |s| s.gap = gap_size(list_gap));
    for (i, d) in devices.iter().enumerate() {
        device_row(ui, content, &underworld_ui::shorten(d, 36), i == 0);
    }
}

fn build_settings(ui: &mut Ui) {
    let d = |ui: &Ui, n: &str| ui.dim(n);
    let glass = ui.theme().glass("panel", 1.0);
    let root = ui.root();
    let panel = ui.add(
        root,
        Div::new()
            .row()
            .w(d(ui, "settings.width"))
            .h(d(ui, "settings.height"))
            .glass(glass)
            .clip(),
    );
    let page = ui.add(
        panel,
        Div::new()
            .col()
            .w(d(ui, "settings.page_w"))
            .pad(d(ui, "settings.pad"))
            .gap(d(ui, "space.md")),
    );
    ui.label(page, "Audio", "title");
    ui.label(
        page,
        "Underworld restores your desktop audio devices when you exit.",
        "subtitle",
    );
    let rule = ui.fill("separator");
    ui.add(
        page,
        Div::new()
            .h(d(ui, "border.hair"))
            .w_pct(1.0)
            .fill(rule)
            .margin_xy(0.0, d(ui, "space.sm")),
    );
    let cols = ui.add(page, Div::new().row().gap(d(ui, "settings.columns_gap")));
    audio_column(
        ui,
        cols,
        "Speakers",
        "icon:volume",
        62.0,
        false,
        &[
            "Desktop default",
            "Built-in Audio Analog Stereo",
            "HDMI / DisplayPort 2",
            "Valve Index HMD Audio",
            "USB-C Headset (Realtek)",
            "Bluetooth: WH-1000XM5 Headphones",
        ],
    );
    audio_column(
        ui,
        cols,
        "Microphone",
        "icon:microphone",
        35.0,
        true,
        &[
            "Desktop default",
            "Built-in Audio Analog Stereo",
            "Valve Index HMD Microphone",
            "USB-C Headset (Realtek)",
        ],
    );
    let divider = ui.fill("separator");
    ui.add(
        panel,
        Div::new().w(d(ui, "border.hair")).h_pct(1.0).fill(divider),
    );
    let tint = ui.fill("sidebar_tint");
    let tabs = ui.add(
        panel,
        Div::new()
            .col()
            .w(d(ui, "settings.tabs_w"))
            .pad(d(ui, "settings.tab_pad"))
            .gap(d(ui, "space.xs"))
            .fill(tint),
    );
    let hd = ui.add(
        tabs,
        Div::new()
            .row()
            .items(AlignItemsReexport::CENTER)
            .gap(d(ui, "space.md"))
            .pad_xy(d(ui, "space.sm"), d(ui, "space.md")),
    );
    ui.icon(hd, "icon:underworld", d(ui, "settings.logo"), Some("text"));
    ui.label(hd, "Underworld", "title_small");
    for (i, (ic, name)) in [
        ("icon:volume", "Audio"),
        ("icon:settings", "General"),
        ("icon:controller", "Controls"),
        ("icon:weather-clear-night", "Environment"),
        ("icon:info", "About"),
    ]
    .iter()
    .enumerate()
    {
        let sel = i == 0;
        let hv = ui.fill("hover_fill_strong");
        let mut dv = Div::new()
            .row()
            .items(AlignItemsReexport::CENTER)
            .h(d(ui, "settings.tab_h"))
            .pad_xy(d(ui, "space.md"), 0.0)
            .gap(d(ui, "space.md"))
            .radius(d(ui, "radius.md"))
            .hover(hv);
        if sel {
            dv = dv.fill(ui.fill("selected_fill"));
        }
        let row = ui.add(tabs, dv);
        if sel {
            let bar = ui.fill("accent");
            ui.add(
                row,
                Div::new()
                    .abs(Some(0.0), Some(d(ui, "settings.selection_top")), None, None)
                    .size(d(ui, "settings.selection_w"), d(ui, "settings.selection_h"))
                    .fill(bar)
                    .radius(d(ui, "settings.selection_radius")),
            );
        }
        ui.icon(
            row,
            ic,
            d(ui, "icon.sm"),
            Some(if sel { "accent" } else { "tab_icon" }),
        );
        ui.label(row, name, if sel { "tab_selected" } else { "tab" });
    }
}

// ---- backdrop + env + output -----------------------------------------------------------------

fn hash(x: u32, y: u32) -> f32 {
    let mut h = x.wrapping_mul(0x9E3779B1) ^ y.wrapping_mul(0x85EBCA77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B3C6D);
    h ^= h >> 12;
    (h & 0xffff) as f32 / 65535.0
}

fn enc(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let v = if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (v * 255.0 + 0.5) as u8
}
fn dec(b: u8) -> f32 {
    let c = b as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Dark VR-ish backdrop (or a light one) in linear RGB, like the reference: stars, a floor grid
/// with an amber pool, a bluish glow top right.
fn backdrop(w: u32, h: u32, light: bool) -> Vec<[f32; 3]> {
    let mut o = vec![[0.0; 3]; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
            let mut c = if light {
                let t = fy;
                [
                    0.55 + 0.25 * (1.0 - t),
                    0.68 + 0.2 * (1.0 - t),
                    0.78 + 0.15 * (1.0 - t),
                ]
            } else {
                let g = (-(((fx - 0.8) * 4.0).powi(2) + ((fy - 0.15) * 5.0).powi(2))).exp();
                [0.0024 + 0.012 * g, 0.0027 + 0.012 * g, 0.0033 + 0.025 * g]
            };
            let horizon = 0.625;
            if fy > horizon {
                let t = (fy - horizon) / (1.0 - horizon);
                let cell_x = (w as f32 * 0.048).max(8.0);
                let cell_y = (h as f32 * 0.075).max(8.0);
                let gx = (x as f32 + 0.5 * w as f32) % cell_x;
                let gy = (y as f32 - horizon * h as f32) % cell_y;
                let line = (1.1 - gx.min(gy)).clamp(0.0, 1.0);
                let a = if light { 0.10 } else { 0.017 } * (1.0 - 0.5 * t);
                let amber = (-(((fx - 0.34) * 8.5).powi(2) + ((fy - 0.82) * 5.4).powi(2))).exp();
                if light {
                    c = [c[0] - line * a, c[1] - line * a, c[2] - line * a];
                    c[0] += 0.10 * amber;
                } else {
                    c = [
                        c[0] + line * a + 0.067 * amber,
                        c[1] + line * a + 0.037 * amber,
                        c[2] + line * a + 0.015 * amber,
                    ];
                }
            }
            if !light && hash(x / 4, y / 4) > 0.9992 && (x % 4 < 2) && (y % 4 < 2) {
                c = [0.6, 0.6, 0.65];
            }
            o[(y * w + x) as usize] = c;
        }
    }
    o
}

/// Test environment: a low-contrast blurred "sky": dark with a warm horizon pool below and a
/// cool glow up high. (Stands in for the host's baked 256x128 lighting map, FEATURES 9.8.)
fn make_env(light: bool) -> (u32, u32, Vec<[f32; 4]>) {
    let (w, h) = (256u32, 128u32);
    let mut v = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let lat = 0.5 - (y as f32 + 0.5) / h as f32; // +0.5 up
            let lon = (x as f32 + 0.5) / w as f32 - 0.5;
            let c = if light {
                let up = (lat * 2.0).max(0.0);
                [0.55 + 0.3 * up, 0.62 + 0.3 * up, 0.7 + 0.25 * up, 1.0]
            } else {
                let floor = (-lat * 3.0).clamp(0.0, 1.0);
                let warm = (-(lon * lon * 20.0 + (lat + 0.15).powi(2) * 30.0)).exp();
                let cool = (-((lon - 0.3).powi(2) * 16.0 + (lat - 0.25).powi(2) * 30.0)).exp();
                [
                    0.03 + 0.10 * warm + 0.03 * floor + 0.02 * cool,
                    0.03 + 0.065 * warm + 0.03 * floor + 0.03 * cool,
                    0.04 + 0.03 * warm + 0.04 * floor + 0.07 * cool,
                    1.0,
                ]
            };
            v.push(c);
        }
    }
    (w, h, v)
}

fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) {
    let f = std::fs::File::create(path).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(f), w, h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    e.write_header().unwrap().write_image_data(rgba).unwrap();
}

fn main() {
    let mut out = PathBuf::from("crates/underworld-ui/preview");
    let mut themes: Vec<(String, Theme)> = vec![];
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                out = PathBuf::from(&args[i + 1]);
                i += 1;
            }
            "--theme" => {
                let (t, err) = Theme::load_file(Path::new(&args[i + 1]));
                if let Some(e) = err {
                    eprintln!("theme error: {e}");
                }
                let stem = Path::new(&args[i + 1])
                    .file_stem()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                themes.push((stem, t));
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    if themes.is_empty() {
        themes.push(("graphite".into(), Theme::default()));
        themes.push((
            "frosted".into(),
            Theme::default()
                .parse_over(underworld_ui::theme::FROSTED_THEME_TOML)
                .unwrap(),
        ));
    }
    std::fs::create_dir_all(&out).unwrap();

    let gpu = HeadlessGpu::new().expect("vulkan");
    println!("GPU: {}", gpu.device_name);
    for (tname, theme) in themes {
        let light = theme.color("bg").0[0] > 128;
        let fonts = Fonts::embedded();
        // This tool keeps the device alive and has exclusive access to its queue.
        let mut r = unsafe {
            Renderer::new(
                gpu.ctx.clone(),
                fonts.blobs().to_vec(),
                Box::new(SystemIcons),
            )
        }
        .expect("renderer");
        let (ew, eh, ed) = make_env(light);
        let env = r.create_environment(ew, eh, &ed).unwrap();
        let mut ui = Ui::new(theme, fonts, PanelSize::Fit);
        for panel in ["launcher", "settings"] {
            ui.clear();
            match panel {
                "launcher" => build_launcher(&mut ui),
                _ => {
                    build_settings(&mut ui);
                }
            }
            let t = std::time::Instant::now();
            if panel == "settings" {
                ui.pointer_move(300.0, 480.0);
            }
            let dl = ui.update().expect("display list").clone();
            let ui_ms = t.elapsed().as_secs_f32() * 1000.0;
            let bytes = underworld_proto::encode(&dl).unwrap();
            let (w, h) = Renderer::target_size(&dl);
            let mut target = r.create_target(w, h).unwrap();
            let view = GlassView {
                panel_metres: dl.size.map(|px| px * 0.001),
                ..GlassView::default()
            };
            let cold = r.render(&dl, &mut target, env, view).unwrap();
            let n = 30;
            let mut gpu_ms = 0.0;
            let mut build_ms = 0.0;
            for _ in 0..n {
                let s = r.render(&dl, &mut target, env, view).unwrap();
                gpu_ms += s.gpu_ms;
                build_ms += s.build_ms;
            }
            let px = r.read_target(&mut target).unwrap();
            // composite over a backdrop, in linear light
            // Use the reference's canvas size around the launcher. Keep the panel at its
            // actual supersampled size, centred independently of the backdrop.
            let (cw, ch) = if panel == "launcher" {
                (w.max(2000), h.max(600))
            } else {
                (w, h)
            };
            let mut bg = backdrop(cw, ch, light);
            let inset_x = (cw - w) / 2;
            let inset_y = (ch - h) / 2;
            for y in 0..h {
                for x in 0..w {
                    let i = ((y * w + x) * 4) as usize;
                    let pixel = &mut bg[((y + inset_y) * cw + x + inset_x) as usize];
                    let a = f32::from(px[i + 3]) / 255.0;
                    for c in 0..3 {
                        pixel[c] = dec(px[i + c]) + (1.0 - a) * pixel[c];
                    }
                }
            }
            let img: Vec<u8> = bg
                .into_iter()
                .flat_map(|[r, g, b]| [enc(r), enc(g), enc(b), 255])
                .collect();
            let path = out.join(format!("{panel}-{tname}.png"));
            write_png(&path, cw, ch, &img);
            println!(
                "{panel:9} {tname:9} {w}x{h}px  ui(layout+paint) {ui_ms:.2} ms | cold render: build {:.2} ms gpu {:.2} ms ({} glyphs, {} icons rasterized) | warm x{n}: build {:.3} ms gpu {:.3} ms | {} instances, display list {} B | {}",
                cold.build_ms,
                cold.gpu_ms,
                cold.glyphs_rasterized,
                cold.icons_rasterized,
                build_ms / n as f32,
                gpu_ms / n as f32,
                cold.instances,
                bytes.len(),
                path.display()
            );
        }
    }
}
